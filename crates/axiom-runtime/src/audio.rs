//! Bounded audio events and prepared PCM cues, and the native output: one worker thread mixes
//! cues and the `audio.spatial` voices (`audio_mix::Mixer`) into a WinMM wave-out stream. Device
//! I/O only runs in the native host; headless runs never open a device.
use crate::audio_mix::{ClipTable, Mixer, SharedVoices, VoiceParams, MAX_VOICES};
use crate::audio_reverb::Room;
use crate::audio_stream::{Streamer, Streams};
use crate::world::{ActionMap, RuntimeRegistry, RuntimeState, RuntimeSystem};
use anyhow::{ensure, Result};
use axiom_core::{
    audio::{AudioLibrary, Tone, OUTPUT_RATE, SAMPLE_RATE},
    SystemDescriptor,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    any::Any,
    collections::{BTreeMap, VecDeque},
    sync::{
        atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering},
        mpsc, Arc,
    },
};

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Event {
    pub seq: u64,
    tick: u64,
    cue: String,
}
#[derive(Clone, Default)]
pub(crate) struct Events {
    /// Mono PCM per cue at `SAMPLE_RATE`.
    pub waves: BTreeMap<String, Arc<[i16]>>,
    pub recent: VecDeque<Event>,
    sequence: u64,
    /// Identity of this cue stream: a new `audio.events` system (another world, or the system
    /// scheduled again) restarts `sequence`, so the output resets its cursor when this changes.
    stream: u64,
    restored_through: u64,
}
/// A process-unique stream identity (never 0) for cue and one-shot serials.
pub(crate) fn next_stream() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}
impl Events {
    pub fn emit(&mut self, tick: u64, cue: &str) {
        if !self.waves.contains_key(cue) {
            return;
        }
        self.sequence += 1;
        self.recent.push_back(Event {
            seq: self.sequence,
            tick,
            cue: cue.into(),
        });
        if self.recent.len() > 64 {
            self.recent.pop_front();
        }
    }
    pub fn observation(&self) -> Value {
        json!({"emitted":self.sequence,"recent":self.recent.iter().rev().take(8).collect::<Vec<_>>()})
    }
}
pub(crate) fn register(registry: &mut RuntimeRegistry) {
    // The `audio` capability, `audio.library`, the source/listener components and the
    // `audio.spatial` descriptor are core types (axiom_core::audio); this adds the cue system.
    registry.authoring.systems.insert(
        "audio.events".into(),
        SystemDescriptor {
            id: "audio.events".into(),
            capability: "audio".into(),
            phase: 40,
            after: vec![],
            reads: vec!["audio.library".into()],
            writes: vec!["audio.events".into()],
        },
    );
    registry.factories.insert("audio.events".into(), |state| {
        let lib: AudioLibrary = state.compiled.source.resource("audio.library")?;
        state.audio.waves = lib
            .cues
            .iter()
            .map(|(id, t)| (id.clone(), wave(t).into()))
            .collect();
        state.audio.stream = next_stream();
        Ok(Box::new(AudioSystem))
    });
}
struct AudioSystem;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct SavedCues {
    sequence: u64,
    recent: VecDeque<Event>,
}

impl RuntimeSystem for AudioSystem {
    fn checkpoint_supported(&self) -> bool {
        true
    }
    fn save_state(&self, state: &RuntimeState) -> Option<Result<Value>> {
        Some(
            serde_json::to_value(SavedCues {
                sequence: state.audio.sequence,
                recent: state.audio.recent.clone(),
            })
            .map_err(Into::into),
        )
    }
    fn load_state(&mut self, state: &mut RuntimeState, value: &Value) -> Result<()> {
        let saved: SavedCues = serde_json::from_value(value.clone())?;
        ensure!(
            saved.recent.len() as u64 == saved.sequence.min(64),
            "invalid checkpoint audio cue count"
        );
        let first = saved.sequence - saved.recent.len() as u64;
        for (i, event) in saved.recent.iter().enumerate() {
            ensure!(
                event.seq == first + i as u64 + 1
                    && event.tick <= state.tick
                    && state.audio.waves.contains_key(&event.cue),
                "invalid checkpoint audio cue {}",
                event.cue
            );
        }
        state.audio.sequence = saved.sequence;
        state.audio.recent = saved.recent;
        state.audio.restored_through = saved.sequence;
        Ok(())
    }
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn step(&mut self, _: &mut RuntimeState, _: &ActionMap) {}
    fn transfer(
        &mut self,
        _: &dyn RuntimeSystem,
        previous: &RuntimeState,
        next: &mut RuntimeState,
    ) -> Result<()> {
        if previous.compiled.source.id == next.compiled.source.id {
            next.audio.recent = previous.audio.recent.clone();
            next.audio.sequence = previous.audio.sequence;
            next.audio.stream = previous.audio.stream;
            next.audio.restored_through = previous.audio.restored_through;
        }
        Ok(())
    }
}
fn wave(tone: &Tone) -> Vec<i16> {
    let samples = tone.duration_ms * SAMPLE_RATE / 1000;
    (0..samples)
        .map(|i| {
            let t = i as f32 / SAMPLE_RATE as f32;
            let envelope = (i as f32 / 60.0).min(1.0) * (1.0 - i as f32 / samples as f32).powi(2);
            let sample = (std::f32::consts::TAU * tone.frequency * t * (1.0 - t * 1.8)).sin()
                * tone.gain
                * envelope;
            (sample * 32767.0) as i16
        })
        .collect()
}

/// Main thread -> audio thread (and back, for buffers whose last reference must not be
/// dropped on the audio thread).
enum Message {
    Clips(Arc<ClipTable>),
    Cue(Arc<[i16]>),
    /// A short one-shot that ended in the simulation, started whole (`Mixer::play_shot`).
    Shot(VoiceParams),
}

/// Device buffers in flight and their size: 4 x 1024 frames = 85 ms at 48 kHz.
const BUFFERS: usize = 4;
const BUFFER_FRAMES: usize = 1024;

const DEVICE_STARTING: u32 = 0;
const DEVICE_OPEN: u32 = 1;
const DEVICE_UNAVAILABLE: u32 = 2;
const DEVICE_DISABLED: u32 = 3;

/// Counters shared with the audio thread (atomics only).
#[derive(Default)]
struct Shared {
    voices: SharedVoices,
    streams: Arc<Streams>,
    /// The listener's room: seconds, level and damping as f32 bits. Not read as one: a buffer
    /// with a part of the next room's values does not matter.
    room: [AtomicU32; 3],
    stop: AtomicBool,
    device: AtomicU32,
    /// Device error code when unavailable.
    error: AtomicU32,
    buffers: AtomicU64,
    /// Wake-ups that found every buffer already played (the stream ran dry).
    underruns: AtomicU64,
    mix_us_max: AtomicU64,
    clipped: AtomicU64,
    voices_mixed: AtomicU32,
    cues: AtomicU64,
    shots: AtomicU64,
    late_frees: AtomicU64,
    write_errors: AtomicU64,
    /// Player volumes (`audio.master`, `audio.music`, `audio.sfx`) as f32 bits.
    master: AtomicU32,
    music: AtomicU32,
    sfx: AtomicU32,
}

pub(crate) struct Output {
    sender: Option<mpsc::SyncSender<Message>>,
    garbage: Option<mpsc::Receiver<Message>>,
    worker: Option<std::thread::JoinHandle<()>>,
    /// Decodes streamed clips; started with the first clip table that has one.
    streamer: Option<std::thread::JoinHandle<()>>,
    shared: Arc<Shared>,
    session: String,
    /// Cue stream (`Events::stream`) and the last cue sequence taken from it.
    stream: u64,
    last: u64,
    /// One-shot stream (`AudioSpatialSystem::stream`) and the last shot serial taken from it.
    shot_stream: u64,
    shot_last: u64,
    table: Option<Arc<ClipTable>>,
    silent: [VoiceParams; MAX_VOICES],
    dropped: u64,
}
impl Output {
    pub fn new() -> Self {
        Self::with_device(cfg!(windows))
    }
    /// `device: false` never opens an audio device (headless hosts, tests); every update is
    /// still accepted and counted.
    pub fn with_device(device: bool) -> Self {
        let shared = Arc::new(Shared::default());
        for gain in [&shared.master, &shared.music, &shared.sfx] {
            gain.store(1.0f32.to_bits(), Ordering::Relaxed);
        }
        let (sender, receiver) = mpsc::sync_channel::<Message>(16);
        let (bin, garbage) = mpsc::sync_channel::<Message>(64);
        let worker = if device {
            let shared = shared.clone();
            std::thread::Builder::new()
                .name("axiom-audio".into())
                .spawn(move || device_loop(&shared, &receiver, &bin))
                .ok()
        } else {
            shared.device.store(DEVICE_DISABLED, Ordering::Relaxed);
            None
        };
        Self {
            sender: Some(sender),
            garbage: Some(garbage),
            worker,
            streamer: None,
            shared,
            session: String::new(),
            stream: 0,
            last: 0,
            shot_stream: 0,
            shot_last: 0,
            table: None,
            silent: [VoiceParams::default(); MAX_VOICES],
            dropped: 0,
        }
    }
    /// Queues a message without blocking; false when the audio thread is not running or its
    /// queue is full.
    fn send(&self, message: Message) -> bool {
        self.shared.device.load(Ordering::Relaxed) <= DEVICE_OPEN
            && self
                .sender
                .as_ref()
                .is_some_and(|s| s.try_send(message).is_ok())
    }
    /// Once per frame on the main thread: new cues, the clip table when it changed and the
    /// latest voice block (`spatial`; silence while `enabled` is false). Never blocks.
    pub fn update(
        &mut self,
        events: &Events,
        session: &str,
        enabled: bool,
        spatial: Option<&crate::spatial_audio::AudioSpatialSystem>,
    ) {
        if let Some(bin) = &self.garbage {
            while bin.try_recv().is_ok() {}
        }
        // Cue sequences restart with every new stream (another world on the same host session,
        // or `audio.events` scheduled again), not only with a new session.
        if self.session != session || self.stream != events.stream {
            self.session = session.into();
            self.stream = events.stream;
            self.last = events.restored_through;
        }
        let fresh: Vec<Arc<[i16]>> = events
            .recent
            .iter()
            .filter(|e| e.seq > self.last)
            .filter_map(|e| events.waves.get(&e.cue).cloned())
            .collect();
        if let Some(last) = events.recent.back() {
            self.last = self.last.max(last.seq);
        }
        if enabled {
            for wave in fresh {
                if !self.send(Message::Cue(wave)) {
                    self.dropped += 1;
                }
            }
        }
        // Short one-shots that ended since the last frame: sent whole, since this frame's
        // voice block (published below) no longer holds them. The mixer skips any whose
        // start it already took from an earlier voice block.
        if let Some(s) = spatial {
            if self.shot_stream != s.stream() {
                self.shot_stream = s.stream();
                self.shot_last = s.restored_shots_through();
            }
            for (serial, shot) in s.shots(self.shot_last) {
                self.shot_last = serial;
                if enabled && !self.send(Message::Shot(*shot)) {
                    self.dropped += 1;
                }
            }
        }
        // Remembered only once queued, so a full queue retries on the next frame. Without
        // audio.spatial an empty table replaces the old one, which releases its PCM for the
        // clip cache.
        let table = match spatial {
            Some(s) => Some(s.clip_table().clone()),
            None if self.table.as_ref().is_some_and(|t| !t.is_empty()) => {
                Some(Arc::new(ClipTable::new(vec![])))
            }
            None => None,
        };
        if let Some(table) = table {
            if !self.table.as_ref().is_some_and(|t| Arc::ptr_eq(t, &table))
                && self.send(Message::Clips(table.clone()))
            {
                self.stream_from(&table);
                self.table = Some(table);
            }
        }
        let voices = match spatial {
            Some(s) if enabled => s.voices(),
            _ => &self.silent,
        };
        self.shared.voices.publish(voices);
        let room = spatial.map(|s| s.room()).unwrap_or_default();
        for (atom, value) in (self.shared.room.iter()).zip([room.seconds, room.level, room.damping])
        {
            atom.store(value.to_bits(), Ordering::Relaxed);
        }
    }
    /// Hands `table` to the stream worker, which is started when it is first needed.
    fn stream_from(&mut self, table: &Arc<ClipTable>) {
        if self.streamer.is_none() && !table.has_streams() {
            return;
        }
        *self
            .shared
            .streams
            .table
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(table.clone());
        if self.streamer.is_none() {
            let shared = self.shared.clone();
            self.streamer = std::thread::Builder::new()
                .name("axiom-audio-stream".into())
                .spawn(move || stream_loop(&shared))
                .ok();
        }
    }
    /// Player volumes 0..1 (`audio.master`, `audio.music`, `audio.sfx`); the audio thread
    /// ramps to them.
    pub fn set_volumes(&self, master: f32, music: f32, sfx: f32) {
        for (atom, gain) in [
            (&self.shared.master, master),
            (&self.shared.music, music),
            (&self.shared.sfx, sfx),
        ] {
            atom.store(gain.clamp(0.0, 1.0).to_bits(), Ordering::Relaxed);
        }
    }

    /// The music and sound-effect volumes the audio thread mixes with.
    pub fn buses(&self) -> (f32, f32) {
        let gain = |g: &AtomicU32| f32::from_bits(g.load(Ordering::Relaxed));
        (gain(&self.shared.music), gain(&self.shared.sfx))
    }

    /// The master volume the audio thread mixes with.
    pub fn master(&self) -> f32 {
        f32::from_bits(self.shared.master.load(Ordering::Relaxed))
    }

    pub fn observation(&self) -> Value {
        let s = &self.shared;
        let device = match s.device.load(Ordering::Relaxed) {
            DEVICE_STARTING => "starting".to_owned(),
            DEVICE_OPEN => "open".to_owned(),
            DEVICE_DISABLED => "disabled".to_owned(),
            _ => format!("unavailable (error {})", s.error.load(Ordering::Relaxed)),
        };
        json!({"backend":if cfg!(windows){"winmm_waveout"}else{"unavailable"},
            "device":device,"master":self.master(),"music":self.buses().0,"sfx":self.buses().1,"rate":OUTPUT_RATE,"streams":s.streams.observation(),"buffer_frames":BUFFER_FRAMES,"buffers":BUFFERS,
            "rendered":s.buffers.load(Ordering::Relaxed),"underruns":s.underruns.load(Ordering::Relaxed),
            "mix_us_max":s.mix_us_max.load(Ordering::Relaxed),"voices_mixed":s.voices_mixed.load(Ordering::Relaxed),
            "clipped_samples":s.clipped.load(Ordering::Relaxed),"played":s.cues.load(Ordering::Relaxed),"shots_played":s.shots.load(Ordering::Relaxed),
            "late_frees":s.late_frees.load(Ordering::Relaxed),"write_errors":s.write_errors.load(Ordering::Relaxed),"dropped":self.dropped})
    }
}
impl Drop for Output {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Relaxed);
        self.sender.take();
        // Both loops wake at least every 50 ms; a stuck driver must not hang shutdown.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        for worker in [self.worker.take(), self.streamer.take()]
            .into_iter()
            .flatten()
        {
            while !worker.is_finished() && std::time::Instant::now() < deadline {
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            if worker.is_finished() {
                let _ = worker.join();
            }
        }
    }
}

/// The stream worker: decodes ahead of the playing streams until `stop`, asleep while their
/// rings are full enough.
fn stream_loop(shared: &Shared) {
    let mut streamer = Streamer::new(shared.streams.clone());
    let mut voices = [VoiceParams::default(); MAX_VOICES];
    while !shared.stop.load(Ordering::Relaxed) {
        shared.voices.read(&mut voices);
        let table = shared
            .streams
            .table
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        let more = table.is_some_and(|t| streamer.pump(&t, &voices, std::time::Instant::now()));
        if !more {
            let rest = if streamer.idle() { 50 } else { 10 };
            std::thread::sleep(std::time::Duration::from_millis(rest));
        }
    }
}

/// Applies pending messages to the mixer and returns displaced buffers to the main thread
/// (dropped here only when that queue is full, counted as late frees).
fn accept(
    shared: &Shared,
    mixer: &mut Mixer,
    inbox: &mpsc::Receiver<Message>,
    bin: &mpsc::SyncSender<Message>,
) {
    let give_back = |m: Message| {
        if bin.try_send(m).is_err() {
            shared.late_frees.fetch_add(1, Ordering::Relaxed);
        }
    };
    while let Ok(message) = inbox.try_recv() {
        match message {
            Message::Clips(table) => {
                if let Some(old) = mixer.set_clips(table) {
                    give_back(Message::Clips(old));
                }
            }
            Message::Cue(pcm) => {
                if let Some(old) = mixer.play_cue(pcm) {
                    give_back(Message::Cue(old));
                }
            }
            Message::Shot(shot) => mixer.play_shot(&shot),
        }
    }
    while let Some(done) = mixer.take_finished_cue() {
        give_back(Message::Cue(done));
    }
}

/// Mixes one buffer (no allocation, no lock) and records its cost.
fn mix(shared: &Shared, mixer: &mut Mixer, out: &mut [i16]) {
    let started = std::time::Instant::now();
    let mut voices = [VoiceParams::default(); MAX_VOICES];
    if shared.voices.read(&mut voices) {
        mixer.set_params(&voices);
    }
    let gain = |g: &AtomicU32| f32::from_bits(g.load(Ordering::Relaxed));
    let [seconds, level, damping] = [0, 1, 2].map(|k| gain(&shared.room[k]));
    mixer.set_room(Room {
        seconds,
        level,
        damping,
    });
    mixer.set_master(gain(&shared.master));
    mixer.set_buses(gain(&shared.music), gain(&shared.sfx));
    mixer.render(out);
    shared
        .mix_us_max
        .fetch_max(started.elapsed().as_micros() as u64, Ordering::Relaxed);
    shared.buffers.fetch_add(1, Ordering::Relaxed);
    shared
        .voices_mixed
        .store(mixer.stats.voices, Ordering::Relaxed);
    shared
        .clipped
        .store(mixer.stats.clipped_samples, Ordering::Relaxed);
    shared
        .cues
        .store(mixer.stats.cues_started, Ordering::Relaxed);
    shared
        .shots
        .store(mixer.stats.shots_started, Ordering::Relaxed);
}

#[cfg(windows)]
#[allow(non_snake_case, clippy::upper_case_acronyms)]
mod winmm {
    use std::ffi::c_void;
    #[repr(C, packed(1))]
    pub struct WAVEFORMATEX {
        pub wFormatTag: u16,
        pub nChannels: u16,
        pub nSamplesPerSec: u32,
        pub nAvgBytesPerSec: u32,
        pub nBlockAlign: u16,
        pub wBitsPerSample: u16,
        pub cbSize: u16,
    }
    #[repr(C)]
    pub struct WAVEHDR {
        pub lpData: *mut u8,
        pub dwBufferLength: u32,
        pub dwBytesRecorded: u32,
        pub dwUser: usize,
        pub dwFlags: u32,
        pub dwLoops: u32,
        pub lpNext: *mut WAVEHDR,
        pub reserved: usize,
    }
    pub const WAVE_MAPPER: u32 = u32::MAX;
    pub const CALLBACK_EVENT: u32 = 0x0005_0000;
    pub const WHDR_DONE: u32 = 1;
    #[link(name = "winmm")]
    unsafe extern "system" {
        pub fn waveOutOpen(
            out: *mut *mut c_void,
            device: u32,
            format: *const WAVEFORMATEX,
            callback: usize,
            instance: usize,
            flags: u32,
        ) -> u32;
        pub fn waveOutPrepareHeader(out: *mut c_void, header: *mut WAVEHDR, size: u32) -> u32;
        pub fn waveOutUnprepareHeader(out: *mut c_void, header: *mut WAVEHDR, size: u32) -> u32;
        pub fn waveOutWrite(out: *mut c_void, header: *mut WAVEHDR, size: u32) -> u32;
        pub fn waveOutReset(out: *mut c_void) -> u32;
        pub fn waveOutClose(out: *mut c_void) -> u32;
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        pub fn CreateEventW(
            attributes: *mut c_void,
            manual_reset: i32,
            initial: i32,
            name: *const u16,
        ) -> *mut c_void;
        pub fn WaitForSingleObject(handle: *mut c_void, millis: u32) -> u32;
        pub fn CloseHandle(handle: *mut c_void) -> i32;
    }
}

/// Opens the default wave-out device and keeps `BUFFERS` mixed buffers queued until `stop`.
/// The only wait is on the device's buffer-done event (at most 50 ms, so `stop` is noticed).
#[cfg(windows)]
fn device_loop(shared: &Shared, inbox: &mpsc::Receiver<Message>, bin: &mpsc::SyncSender<Message>) {
    use winmm::*;
    let size = std::mem::size_of::<WAVEHDR>() as u32;
    let unavailable = |code: u32| {
        shared.error.store(code, Ordering::Relaxed);
        shared.device.store(DEVICE_UNAVAILABLE, Ordering::Relaxed);
    };
    // SAFETY: plain Win32 calls; every handle and header is released below on all paths, and
    // the buffers outlive the device (reset + unprepare before they are dropped).
    unsafe {
        let event = CreateEventW(std::ptr::null_mut(), 0, 0, std::ptr::null());
        if event.is_null() {
            unavailable(u32::MAX);
            return;
        }
        let format = WAVEFORMATEX {
            wFormatTag: 1,
            nChannels: 2,
            nSamplesPerSec: OUTPUT_RATE,
            nAvgBytesPerSec: OUTPUT_RATE * 4,
            nBlockAlign: 4,
            wBitsPerSample: 16,
            cbSize: 0,
        };
        let mut device = std::ptr::null_mut();
        let code = waveOutOpen(
            &mut device,
            WAVE_MAPPER,
            &format,
            event as usize,
            0,
            CALLBACK_EVENT,
        );
        if code != 0 {
            CloseHandle(event);
            unavailable(code);
            return;
        }
        shared.device.store(DEVICE_OPEN, Ordering::Relaxed);
        let mut mixer = Mixer::new(shared.streams.clone());
        let mut buffers: Vec<Box<[i16; BUFFER_FRAMES * 2]>> = (0..BUFFERS)
            .map(|_| Box::new([0; BUFFER_FRAMES * 2]))
            .collect();
        let mut headers: Vec<WAVEHDR> = buffers
            .iter_mut()
            .map(|b| WAVEHDR {
                lpData: b.as_mut_ptr().cast(),
                dwBufferLength: (BUFFER_FRAMES * 4) as u32,
                dwBytesRecorded: 0,
                dwUser: 0,
                dwFlags: 0,
                dwLoops: 0,
                lpNext: std::ptr::null_mut(),
                reserved: 0,
            })
            .collect();
        // The driver writes `dwFlags` of queued headers on its own thread: they are read and
        // written only through raw pointers (volatile), never through references.
        let hp = headers.as_mut_ptr();
        let flags = |k: usize| std::ptr::addr_of_mut!((*hp.add(k)).dwFlags);
        let mut prepared = 0;
        for k in 0..BUFFERS {
            let code = waveOutPrepareHeader(device, hp.add(k), size);
            if code != 0 {
                unavailable(code);
                break;
            }
            prepared += 1;
            // Prepared but not yet written: mark done so the loop fills it first.
            flags(k).write_volatile(flags(k).read_volatile() | WHDR_DONE);
        }
        let mut started = false;
        while prepared == BUFFERS && !shared.stop.load(Ordering::Relaxed) {
            accept(shared, &mut mixer, inbox, bin);
            let done = (0..BUFFERS)
                .filter(|&k| flags(k).read_volatile() & WHDR_DONE != 0)
                .count();
            if started && done == BUFFERS {
                shared.underruns.fetch_add(1, Ordering::Relaxed);
            }
            for (k, b) in buffers.iter_mut().enumerate() {
                if flags(k).read_volatile() & WHDR_DONE != 0 {
                    mix(shared, &mut mixer, &mut b[..]);
                    flags(k).write_volatile(flags(k).read_volatile() & !WHDR_DONE);
                    let code = waveOutWrite(device, hp.add(k), size);
                    if code != 0 {
                        // Not queued: refilled (re-mixed) on the next wake-up; observe shows it.
                        flags(k).write_volatile(flags(k).read_volatile() | WHDR_DONE);
                        shared.error.store(code, Ordering::Relaxed);
                        shared.write_errors.fetch_add(1, Ordering::Relaxed);
                    }
                }
            }
            started = true;
            WaitForSingleObject(event, 50);
        }
        waveOutReset(device);
        for k in 0..prepared {
            waveOutUnprepareHeader(device, hp.add(k), size);
        }
        waveOutClose(device);
        CloseHandle(event);
    }
}
#[cfg(not(windows))]
fn device_loop(shared: &Shared, _: &mpsc::Receiver<Message>, _: &mpsc::SyncSender<Message>) {
    shared.device.store(DEVICE_UNAVAILABLE, Ordering::Relaxed);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn output_without_a_device_accepts_updates_and_reports_disabled() {
        let mut out = Output::with_device(false);
        let mut events = Events::default();
        events.waves.insert("pop".into(), vec![1i16; 8].into());
        events.emit(1, "pop");
        out.update(&events, "s1", true, None);
        let o = out.observation();
        assert_eq!(o["device"], "disabled");
        assert_eq!(o["rendered"], 0);
        assert_eq!(o["dropped"], 1, "the cue had nowhere to go");
        drop(out);
    }

    #[test]
    fn the_stream_worker_plays_published_voices_and_ends_with_the_output() {
        let bytes = std::fs::read(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../content/audio-lab/sounds/song.ogg"
        ))
        .unwrap();
        let source = crate::audio_file::StreamSource::new(bytes, 1.0).unwrap();
        let data = crate::audio_mix::ClipData::Stream(Arc::new(source));
        let mut out = Output::with_device(false);
        out.stream_from(&Arc::new(ClipTable::new(vec![])));
        assert!(out.streamer.is_none(), "no stream, no worker");
        out.stream_from(&Arc::new(ClipTable::new(vec![(1, data)])));
        let mut block = [VoiceParams::default(); MAX_VOICES];
        block[0] = VoiceParams {
            clip: 1,
            token: 5,
            pitch: 1.0,
            ..VoiceParams::default()
        };
        out.shared.voices.publish(&block);
        let ready = || {
            out.shared
                .streams
                .hold(5)
                .is_some_and(|r| r.available > 10_000)
        };
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while !ready() {
            assert!(std::time::Instant::now() < deadline, "nothing was decoded");
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert_eq!(out.observation()["streams"]["playing"], 1);
        let shared = Arc::downgrade(&out.shared);
        drop(out);
        assert!(shared.upgrade().is_none(), "the worker has ended");
    }

    #[test]
    fn a_new_cue_stream_on_the_same_session_is_not_skipped() {
        // `dropped` counts every cue the output took (no device): it shows which were seen.
        let mut out = Output::with_device(false);
        let stream = |n: usize| {
            let mut e = Events {
                stream: next_stream(),
                ..Events::default()
            };
            e.waves.insert("pop".into(), vec![1i16; 8].into());
            for tick in 0..n {
                e.emit(tick as u64, "pop");
            }
            e
        };
        out.update(&stream(3), "s1", true, None);
        assert_eq!(out.observation()["dropped"], 3);
        // Another world on the same host session: its sequence restarts at 1.
        let b = stream(1);
        out.update(&b, "s1", true, None);
        assert_eq!(out.observation()["dropped"], 4, "world B's first cue");
        out.update(&b, "s1", true, None);
        assert_eq!(out.observation()["dropped"], 4, "taken once");
    }
}
