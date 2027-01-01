//! File clips that are decoded while they play (`FileQuality::Stream`): a worker thread decodes
//! each playing stream into a ring, and the mixer on the audio thread reads the ring.
//!
//! The audio thread never decodes, allocates or waits here. A ring belongs to the playback whose
//! voice token it carries: the worker hands it to another one only after it cleared the token and
//! saw the mixer out of the ring (`busy`), so the mixer never reads frames of another sound.
use crate::{
    audio_file::{StreamReader, StreamSource},
    audio_mix::{ClipData, ClipTable, VoiceParams, MAX_VOICES},
};
use axiom_core::audio::MAX_STREAMS;
use serde_json::{json, Value};
use std::{
    sync::{
        atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering},
        Arc, Mutex, OnceLock,
    },
    time::{Duration, Instant},
};

/// Frames of one ring: 1.37 s at 48 kHz (a power of two, 4 bytes per frame).
pub(crate) const RING_FRAMES: u32 = 65_536;
/// How long a ring stays with a playback whose voice has gone: the mixer still fades it out, and
/// a short pause continues without another seek.
const LINGER: Duration = Duration::from_millis(200);

/// Decoded frames of one playing stream (one producer: the worker; one consumer: the mixer).
#[derive(Default)]
pub(crate) struct Ring {
    /// Voice token it plays (0 = nobody's).
    token: AtomicU32,
    /// The mixer is reading it.
    busy: AtomicBool,
    rate: AtomicU32,
    /// Frames written and read (wrapping).
    head: AtomicU32,
    tail: AtomicU32,
    /// Nothing more will be written.
    ended: AtomicBool,
    frames: OnceLock<Box<[AtomicU32]>>,
}

impl Ring {
    fn free(&self) -> u32 {
        RING_FRAMES
            - self
                .head
                .load(Ordering::Relaxed)
                .wrapping_sub(self.tail.load(Ordering::Acquire))
    }
    /// Appends up to the free space; returns how many were taken.
    fn write(&self, frames: &[[i16; 2]]) -> usize {
        let Some(slots) = self.frames.get() else {
            return 0;
        };
        let n = frames.len().min(self.free() as usize);
        let head = self.head.load(Ordering::Relaxed);
        for (k, [l, r]) in frames[..n].iter().enumerate() {
            let at = head.wrapping_add(k as u32) % RING_FRAMES;
            slots[at as usize].store(
                u32::from(*l as u16) | (u32::from(*r as u16) << 16),
                Ordering::Relaxed,
            );
        }
        self.head
            .store(head.wrapping_add(n as u32), Ordering::Release);
        n
    }
}

/// The mixer's hold on a ring for one buffer.
pub(crate) struct Held<'a> {
    ring: &'a Ring,
    slots: &'a [AtomicU32],
    pub rate: u32,
    pub ended: bool,
    tail: u32,
    /// Frames that can be read.
    pub available: u32,
}

impl Held<'_> {
    /// Frame `k` of the available ones.
    pub fn frame(&self, k: u32) -> [f32; 2] {
        let v =
            self.slots[(self.tail.wrapping_add(k) % RING_FRAMES) as usize].load(Ordering::Relaxed);
        [
            f32::from(v as u16 as i16),
            f32::from((v >> 16) as u16 as i16),
        ]
    }
    /// Gives the first `n` frames back to the worker.
    pub fn consume(&self, n: u32) {
        self.ring
            .tail
            .store(self.tail.wrapping_add(n), Ordering::Release);
    }
}
impl Drop for Held<'_> {
    fn drop(&mut self) {
        self.ring.busy.store(false, Ordering::SeqCst);
    }
}

/// The rings and counters shared by the worker, the mixer and the main thread.
#[derive(Default)]
pub struct Streams {
    rings: [Ring; MAX_STREAMS],
    /// The clip table the worker reads (the audio thread never touches it).
    pub(crate) table: Mutex<Option<Arc<ClipTable>>>,
    opened: AtomicU64,
    errors: AtomicU64,
    playing: AtomicU32,
    waiting: AtomicU32,
    /// Buffers in which a playing stream had not enough frames.
    pub(crate) underruns: AtomicU64,
}

impl Streams {
    /// The ring that plays `token`, held until the result is dropped.
    pub(crate) fn hold(&self, token: u32) -> Option<Held<'_>> {
        let ring = self
            .rings
            .iter()
            .find(|r| token != 0 && r.token.load(Ordering::Relaxed) == token)?;
        ring.busy.store(true, Ordering::SeqCst);
        // Looked at again after `busy`: the worker clears the token first and then looks at
        // `busy`, so at least one of the two sees the other.
        if ring.token.load(Ordering::SeqCst) != token {
            ring.busy.store(false, Ordering::SeqCst);
            return None;
        }
        // `ended` before `head`: what it announces is then included in `available`.
        let ended = ring.ended.load(Ordering::Acquire);
        let tail = ring.tail.load(Ordering::Relaxed);
        let held = Held {
            ring,
            slots: ring.frames.get().map_or(&[], |f| &f[..]),
            rate: ring.rate.load(Ordering::Relaxed),
            ended,
            tail,
            available: ring.head.load(Ordering::Acquire).wrapping_sub(tail),
        };
        Some(held)
    }

    pub(crate) fn observation(&self) -> Value {
        let n = |a: &AtomicU64| a.load(Ordering::Relaxed);
        json!({"playing":self.playing.load(Ordering::Relaxed),"waiting":self.waiting.load(Ordering::Relaxed),
            "max":MAX_STREAMS,"opened":n(&self.opened),"underruns":n(&self.underruns),"errors":n(&self.errors)})
    }
}

/// The worker's side of one ring.
#[derive(Default)]
struct Slot {
    token: u32,
    source: Option<Arc<StreamSource>>,
    /// `None` once the sound has ended or failed.
    reader: Option<StreamReader>,
    looping: bool,
    /// Decoded frames that did not fit yet, and how many of them are written.
    pending: Vec<[i16; 2]>,
    written: usize,
    /// Since when no voice plays it.
    unused: Option<Instant>,
}

/// Decodes the streams the published voices play. One owner (the worker thread, or a test).
pub struct Streamer {
    streams: Arc<Streams>,
    slots: [Slot; MAX_STREAMS],
}

impl Streamer {
    pub fn new(streams: Arc<Streams>) -> Self {
        Self {
            streams,
            slots: Default::default(),
        }
    }

    /// Gives rings to new stream playbacks among `voices`, takes them from finished ones and
    /// decodes one block for each ring with room. True when more could be decoded at once.
    pub fn pump(
        &mut self,
        table: &ClipTable,
        voices: &[VoiceParams; MAX_VOICES],
        now: Instant,
    ) -> bool {
        for (slot, ring) in self.slots.iter_mut().zip(&self.streams.rings) {
            if slot.token == 0 {
                continue;
            }
            if voices.iter().any(|v| v.active() && v.token == slot.token) {
                slot.unused = None;
            } else if now.saturating_duration_since(*slot.unused.get_or_insert(now)) >= LINGER {
                ring.token.store(0, Ordering::SeqCst);
                // At most the rest of one buffer's mixing.
                while ring.busy.load(Ordering::SeqCst) {
                    std::thread::yield_now();
                }
                *slot = Slot::default();
            }
        }
        let mut waiting = 0;
        for v in voices.iter().filter(|v| v.active()) {
            let Some(ClipData::Stream(source)) = table.get(v.clip) else {
                continue;
            };
            if self.slots.iter().any(|s| s.token == v.token) {
                continue;
            }
            let free = self.slots.iter().position(|s| s.token == 0);
            match free {
                Some(k) => self.start(k, source, v),
                None => waiting += 1,
            }
        }
        let mut more = false;
        for k in 0..MAX_STREAMS {
            more |= self.fill(k);
        }
        let playing = self.slots.iter().filter(|s| s.token != 0).count();
        self.streams
            .playing
            .store(playing as u32, Ordering::Relaxed);
        self.streams.waiting.store(waiting, Ordering::Relaxed);
        more
    }

    fn start(&mut self, k: usize, source: &Arc<StreamSource>, v: &VoiceParams) {
        let frame = (f64::from(v.offset.max(0.0)) * f64::from(source.rate)) as u64;
        let frame = if v.looping {
            frame % source.frames
        } else {
            frame
        };
        let reader = StreamReader::open(source, frame);
        self.streams.opened.fetch_add(1, Ordering::Relaxed);
        if reader.is_err() {
            self.streams.errors.fetch_add(1, Ordering::Relaxed);
        }
        self.slots[k] = Slot {
            token: v.token,
            source: Some(source.clone()),
            reader: reader.ok(),
            looping: v.looping,
            // The mixer interpolates between four frames, one of them before the position.
            pending: vec![[0; 2]],
            written: 0,
            unused: None,
        };
        let ring = &self.streams.rings[k];
        ring.frames
            .get_or_init(|| (0..RING_FRAMES).map(|_| AtomicU32::new(0)).collect());
        ring.rate.store(source.rate, Ordering::Relaxed);
        ring.head.store(0, Ordering::Relaxed);
        ring.tail.store(0, Ordering::Relaxed);
        ring.ended.store(false, Ordering::Relaxed);
        // Publishes all of the above to the mixer.
        ring.token.store(v.token, Ordering::SeqCst);
    }

    /// Writes what is pending and decodes one more block; true when there is room for another.
    fn fill(&mut self, k: usize) -> bool {
        let (slot, ring) = (&mut self.slots[k], &self.streams.rings[k]);
        if slot.token == 0 || ring.ended.load(Ordering::Relaxed) {
            return false;
        }
        slot.written += ring.write(&slot.pending[slot.written..]);
        if slot.written < slot.pending.len() {
            return false;
        }
        slot.pending.clear();
        slot.written = 0;
        let Some(reader) = &mut slot.reader else {
            // Everything is written, with the two frames the interpolation looks ahead.
            ring.ended.store(true, Ordering::Release);
            return false;
        };
        let failed = match reader.read(&mut slot.pending) {
            Ok(true) => false,
            Ok(false) if slot.looping => {
                match slot.source.as_ref().map(|s| StreamReader::open(s, 0)) {
                    Some(Ok(again)) => {
                        slot.reader = Some(again);
                        false
                    }
                    _ => true,
                }
            }
            Ok(false) => {
                slot.reader = None;
                false
            }
            Err(_) => true,
        };
        if failed {
            slot.reader = None;
            self.streams.errors.fetch_add(1, Ordering::Relaxed);
        }
        if slot.reader.is_none() {
            slot.pending.extend([[0; 2]; 2]);
        }
        ring.free() > RING_FRAMES / 4
    }

    /// No stream plays.
    pub fn idle(&self) -> bool {
        self.slots.iter().all(|s| s.token == 0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio_mix::Mixer;

    fn song() -> Vec<u8> {
        std::fs::read(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../content/audio-lab/sounds/song.ogg"
        ))
        .unwrap()
    }
    /// Clip 1: the song streamed; clip 2: the same decoded whole.
    fn table() -> Arc<ClipTable> {
        let whole = crate::audio_file::decode(&song(), 1.0, true).unwrap();
        let stream = StreamSource::new(song(), 1.0).unwrap();
        Arc::new(ClipTable::new(vec![
            (1, ClipData::Stream(Arc::new(stream))),
            (
                2,
                ClipData::Pcm {
                    samples: whole.pcm.into(),
                    channels: whole.pcm_channels,
                    rate: whole.pcm_rate,
                },
            ),
        ]))
    }
    fn voice(clip: u64, token: u32, offset: f32) -> VoiceParams {
        VoiceParams {
            clip,
            token,
            offset,
            pitch: 1.0,
            left: 1.0,
            right: 1.0,
            looping: true,
            music: true,
            flat: true,
            cutoff: 0.0,
        }
    }
    fn block(voices: &[VoiceParams]) -> [VoiceParams; MAX_VOICES] {
        let mut out = [VoiceParams::default(); MAX_VOICES];
        out[..voices.len()].copy_from_slice(voices);
        out
    }

    struct Rig {
        table: Arc<ClipTable>,
        streams: Arc<Streams>,
        streamer: Streamer,
        mixer: Mixer,
        now: Instant,
    }
    impl Rig {
        fn new() -> Self {
            let (table, streams) = (table(), Arc::new(Streams::default()));
            let mut mixer = Mixer::new(streams.clone());
            mixer.set_clips(table.clone());
            Self {
                streamer: Streamer::new(streams.clone()),
                table,
                streams,
                mixer,
                now: Instant::now(),
            }
        }
        fn pump(&mut self, voices: &[VoiceParams]) {
            while self.streamer.pump(&self.table, &block(voices), self.now) {}
        }
        /// `buffers` buffers of 1024 frames; the worker keeps up when `pumped`.
        fn play(&mut self, voices: &[VoiceParams], buffers: usize, pumped: bool) -> Vec<i16> {
            let mut all = vec![];
            let mut out = vec![0i16; 2_048];
            self.mixer.set_params(&block(voices));
            for _ in 0..buffers {
                if pumped {
                    self.pump(voices);
                }
                self.mixer.render(&mut out);
                self.now += Duration::from_millis(21);
                all.extend_from_slice(&out);
            }
            all
        }
        fn count(&self, name: &str) -> u64 {
            self.streams.observation()[name].as_u64().unwrap()
        }
    }

    #[test]
    fn a_stream_sounds_like_the_whole_clip_across_its_loop() {
        // From 10.5 s: the 12 s song comes round after 1.5 s.
        for (pitch, buffers) in [(1.0, 150), (1.25, 120)] {
            let at = |clip| VoiceParams {
                pitch,
                ..voice(clip, clip as u32, 10.5)
            };
            let mut rig = Rig::new();
            let streamed = rig.play(&[at(1)], buffers, true);
            let whole = Rig::new().play(&[at(2)], buffers, true);
            let mut worst = 0;
            for (i, (a, b)) in streamed.iter().zip(&whole).enumerate() {
                // At the start the ring has silence, not the frame before the position.
                if i > 4 {
                    worst = worst.max(a.abs_diff(*b));
                }
            }
            assert!(worst <= 3, "pitch {pitch}: {worst}");
            assert!(whole.iter().any(|s| *s > 10_000));
            assert_eq!((rig.count("underruns"), rig.count("errors")), (0, 0));
            assert_eq!(rig.count("opened"), 1);
        }
    }

    #[test]
    fn a_stream_that_does_not_loop_ends_with_the_clip() {
        let mut rig = Rig::new();
        let once = |clip| VoiceParams {
            looping: false,
            ..voice(clip, clip as u32, 11.9)
        };
        let streamed = rig.play(&[once(1)], 8, true);
        let whole = Rig::new().play(&[once(2)], 8, true);
        // 0.1 s = 4800 frames are left.
        let last = |s: &[i16]| s.iter().rposition(|x| *x != 0).unwrap() / 2;
        assert!(last(&whole).abs_diff(4_800) < 60, "{}", last(&whole));
        assert_eq!(last(&streamed), last(&whole));
        assert_eq!(rig.mixer.stats.voices, 0, "over, though still published");
        assert_eq!(rig.count("underruns"), 0);
    }

    #[test]
    fn a_dry_ring_is_silent_and_recovers() {
        let mut rig = Rig::new();
        let v = [voice(1, 9, 0.0)];
        assert!(rig.play(&v, 2, false).iter().all(|s| *s == 0), "not opened");
        assert_eq!(rig.count("underruns"), 0, "waiting to start is no underrun");
        rig.pump(&v);
        let dry = rig.play(&v, 80, false);
        assert_eq!(rig.count("underruns"), 1);
        assert!(dry[..2_048 * 40].iter().any(|s| *s > 10_000));
        assert!(dry[2_048 * 70..].iter().all(|s| *s == 0));
        let again = rig.play(&v, 4, true);
        assert!(again[2_048 * 2..].iter().any(|s| *s > 10_000));
    }

    #[test]
    fn rings_are_given_back_and_further_streams_wait() {
        let mut rig = Rig::new();
        let all: Vec<VoiceParams> = (1..=5).map(|k| voice(1, k, k as f32)).collect();
        rig.play(&all, 2, true);
        assert_eq!((rig.count("playing"), rig.count("waiting")), (4, 1));
        assert_eq!(rig.mixer.stats.voices, 4);
        // Voice 2 stops: it fades out of its own ring first, then the fifth gets that ring.
        let mut fewer = all.clone();
        fewer[1] = VoiceParams::default();
        rig.play(&fewer, 2, true);
        assert_eq!((rig.count("playing"), rig.count("waiting")), (4, 1));
        rig.play(&fewer, 14, true);
        assert_eq!((rig.count("playing"), rig.count("waiting")), (4, 0));
        assert_eq!((rig.mixer.stats.voices, rig.count("opened")), (4, 5));
        // A short pause continues in the same ring.
        rig.play(&[], 3, true);
        rig.play(&fewer, 3, true);
        assert_eq!((rig.mixer.stats.voices, rig.count("opened")), (4, 5));
        rig.play(&[], 20, true);
        assert!(rig.streamer.idle() && rig.count("playing") == 0);
    }

    #[test]
    fn a_ring_in_use_is_not_handed_over() {
        let mut rig = Rig::new();
        rig.pump(&[voice(1, 7, 0.0)]);
        let held = rig.streams.hold(7).unwrap();
        assert!(held.available > 40_000 && rig.streams.hold(8).is_none());
        let (table, streams, now) = (rig.table.clone(), rig.streams.clone(), rig.now);
        let worker = std::thread::spawn(move || {
            rig.streamer.pump(&table, &block(&[]), now);
            rig.streamer.pump(&table, &block(&[]), now + LINGER);
            rig.streamer.idle()
        });
        std::thread::sleep(Duration::from_millis(50));
        assert!(!worker.is_finished(), "it waits for the mixer");
        assert!(streams.hold(7).is_none(), "but nobody gets in again");
        // That `hold` cleared `busy` on its way out only if it set it: still one reader here.
        drop(held);
        assert!(worker.join().unwrap());
    }
}
