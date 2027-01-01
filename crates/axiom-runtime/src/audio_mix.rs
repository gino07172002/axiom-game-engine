//! Real-time side of positional audio: the fixed voice-parameter block the simulation publishes
//! (a sequence lock over atomics, so neither side ever waits), the clip table, and the mixer the
//! audio thread runs per device buffer.
//!
//! The mixer owns only fixed-size state allocated when it is created. `render` never allocates,
//! frees or locks: voices read PCM through `Arc`s it already holds; replaced clip tables and
//! finished cue buffers are handed back to the caller (`set_clips`, `play_cue`,
//! `take_finished_cue`) so the last reference is dropped on the main thread, not here. Streamed
//! clips are read from rings another thread fills (`audio_stream`).
use crate::{
    audio_file::StreamSource,
    audio_reverb::{Echo, Room},
    audio_stream::Streams,
};
use axiom_core::audio::{OUTPUT_RATE, SAMPLE_RATE};
use std::sync::{
    atomic::{fence, AtomicU32, Ordering},
    Arc,
};

/// Positional voices mixed at once (sources beyond it are virtual; see `audio.spatial`).
pub const MAX_VOICES: usize = 32;
/// Simultaneous `audio.events` tone cues; a new cue replaces the oldest when all are busy.
pub const CUE_VOICES: usize = 8;
/// Simultaneous short one-shots started whole (`play_shot`); a new one replaces the oldest.
pub const SHOT_VOICES: usize = 8;
/// Largest `render` request in frames (stereo pairs).
pub const MAX_FRAMES: usize = 1024;
/// Recently started tokens remembered per path, so a one-shot sounds once whether its start
/// arrives through the voice block, `play_shot`, or both.
const TOKEN_RING: usize = 64;

/// Fixed ring of recent tokens (no allocation).
#[derive(Clone, Copy)]
struct Tokens {
    ring: [u32; TOKEN_RING],
    at: usize,
}
impl Default for Tokens {
    fn default() -> Self {
        Self {
            ring: [0; TOKEN_RING],
            at: 0,
        }
    }
}
impl Tokens {
    fn push(&mut self, token: u32) {
        self.ring[self.at] = token;
        self.at = (self.at + 1) % TOKEN_RING;
    }
    fn contains(&self, token: u32) -> bool {
        token != 0 && self.ring.contains(&token)
    }
}
/// A stream starts to sound (and sounds again after it ran dry) with this much of it decoded.
const PREBUFFER_SECONDS: f32 = 0.1;

/// What one voice should play, computed by the simulation each fixed step.
#[derive(Clone, Copy, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VoiceParams {
    /// Content hash of the clip (`ClipTable` key); 0 = silent voice.
    pub clip: u64,
    /// Changes whenever the source (re)starts; a new token restarts the voice at `offset`.
    pub token: u32,
    /// Seconds into the clip where a (re)started voice begins (the simulation's play time).
    pub offset: f32,
    pub pitch: f32,
    pub left: f32,
    pub right: f32,
    pub looping: bool,
    /// Follows the music volume (else the sound-effect volume).
    pub music: bool,
    /// A 2D sound: a stereo clip keeps its sides (else its mono mix is panned).
    #[serde(default)]
    pub flat: bool,
    /// Low-pass of a muffled sound in Hz; 0 = none.
    #[serde(default)]
    pub cutoff: f32,
}

impl VoiceParams {
    pub fn active(&self) -> bool {
        self.clip != 0
    }
}

const WORDS: usize = 9;

/// Single-writer, single-reader sequence lock over the voice block. The writer never waits;
/// the reader retries a bounded number of times and otherwise keeps its previous copy.
pub struct SharedVoices {
    seq: AtomicU32,
    words: [[AtomicU32; WORDS]; MAX_VOICES],
}

impl Default for SharedVoices {
    fn default() -> Self {
        Self {
            seq: AtomicU32::new(0),
            words: std::array::from_fn(|_| std::array::from_fn(|_| AtomicU32::new(0))),
        }
    }
}

impl SharedVoices {
    /// Publishes a whole block (one writer only: the main thread).
    pub fn publish(&self, voices: &[VoiceParams; MAX_VOICES]) {
        self.seq.fetch_add(1, Ordering::Relaxed);
        fence(Ordering::Release);
        for (w, v) in self.words.iter().zip(voices) {
            let values = [
                v.clip as u32,
                (v.clip >> 32) as u32,
                v.token,
                v.offset.to_bits(),
                v.pitch.to_bits(),
                v.left.to_bits(),
                v.right.to_bits(),
                u32::from(v.looping) | (u32::from(v.music) << 1) | (u32::from(v.flat) << 2),
                v.cutoff.to_bits(),
            ];
            for (a, x) in w.iter().zip(values) {
                a.store(x, Ordering::Relaxed);
            }
        }
        self.seq.fetch_add(1, Ordering::Release);
    }

    /// Copies a consistent block into `out`; false (and `out` untouched) when the writer was
    /// busy for both attempts.
    pub fn read(&self, out: &mut [VoiceParams; MAX_VOICES]) -> bool {
        for _ in 0..2 {
            let before = self.seq.load(Ordering::Acquire);
            if before % 2 == 1 {
                std::hint::spin_loop();
                continue;
            }
            let mut copy = [VoiceParams::default(); MAX_VOICES];
            for (w, v) in self.words.iter().zip(copy.iter_mut()) {
                let x: [u32; WORDS] = std::array::from_fn(|k| w[k].load(Ordering::Relaxed));
                *v = VoiceParams {
                    clip: u64::from(x[0]) | (u64::from(x[1]) << 32),
                    token: x[2],
                    offset: f32::from_bits(x[3]),
                    pitch: f32::from_bits(x[4]),
                    left: f32::from_bits(x[5]),
                    right: f32::from_bits(x[6]),
                    looping: x[7] & 1 != 0,
                    music: x[7] & 2 != 0,
                    flat: x[7] & 4 != 0,
                    cutoff: f32::from_bits(x[8]),
                };
            }
            fence(Ordering::Acquire);
            if self.seq.load(Ordering::Relaxed) == before {
                *out = copy;
                return true;
            }
        }
        false
    }
}

/// The sound of one clip.
#[derive(Clone)]
pub enum ClipData {
    /// Decoded whole: interleaved samples of 1 or 2 `channels`.
    Pcm {
        samples: Arc<[i16]>,
        channels: u16,
        rate: u32,
    },
    /// Decoded while it plays.
    Stream(Arc<StreamSource>),
}

impl ClipData {
    /// Mono PCM at the rate of procedural clips.
    pub fn mono(samples: Vec<i16>) -> Self {
        Self::Pcm {
            samples: samples.into(),
            channels: 1,
            rate: SAMPLE_RATE,
        }
    }
    /// Bytes held (of a stream: the encoded file).
    pub fn bytes(&self) -> usize {
        match self {
            Self::Pcm { samples, .. } => samples.len() * 2,
            Self::Stream(s) => s.bytes(),
        }
    }
    pub fn seconds(&self) -> f64 {
        match self {
            Self::Pcm {
                samples,
                channels,
                rate,
            } => (samples.len() / usize::from(*channels)) as f64 / f64::from(*rate),
            Self::Stream(s) => s.seconds(),
        }
    }
    /// Whether anything besides this value holds the sound.
    pub(crate) fn shared(&self) -> bool {
        match self {
            Self::Pcm { samples, .. } => Arc::strong_count(samples) > 1,
            Self::Stream(s) => Arc::strong_count(s) > 1,
        }
    }
}

/// Clips by content hash (sorted for binary search).
pub struct ClipTable {
    entries: Vec<(u64, ClipData)>,
}

impl ClipTable {
    pub fn new(mut entries: Vec<(u64, ClipData)>) -> Self {
        entries.sort_by_key(|e| e.0);
        entries.dedup_by_key(|e| e.0);
        Self { entries }
    }
    pub fn get(&self, clip: u64) -> Option<&ClipData> {
        self.entries
            .binary_search_by_key(&clip, |e| e.0)
            .ok()
            .map(|i| &self.entries[i].1)
    }
    pub fn has_streams(&self) -> bool {
        self.entries
            .iter()
            .any(|e| matches!(e.1, ClipData::Stream(_)))
    }
    pub fn len(&self) -> usize {
        self.entries.len()
    }
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
    /// Bytes referenced (shared with the clip cache).
    pub fn bytes(&self) -> usize {
        self.entries.iter().map(|e| e.1.bytes()).sum()
    }
}

#[derive(Clone, Copy, Default)]
struct MixVoice {
    token: u32,
    clip: u64,
    pitch: f32,
    looping: bool,
    /// Position in the clip's own frames; of a stream only the fraction past the ring's tail.
    pos: f64,
    left: f32,
    right: f32,
    live: bool,
    music: bool,
    flat: bool,
    /// A stream that waits for decoded frames.
    waiting: bool,
    /// The low-pass: how far it opens (1 = no filter) and its two stages per side.
    open: f32,
    low: [[f32; 2]; 2],
}

/// How far the one-pole low-pass of `cutoff` Hz opens (0 = none: fully).
fn opening(cutoff: f32) -> f32 {
    if cutoff <= 0.0 {
        return 1.0;
    }
    1.0 - (-std::f32::consts::TAU * cutoff / OUTPUT_RATE as f32).exp()
}

impl MixVoice {
    /// Adds one clip frame to `out`.
    fn add(&self, [l, r]: [f32; 2], (gl, gr): (f32, f32), out: &mut [f32; 2]) {
        const UNIT: f32 = 1.0 / 32768.0;
        let (l, r) = if self.flat {
            (l, r)
        } else {
            let mono = (l + r) * 0.5;
            (mono, mono)
        };
        out[0] += l * UNIT * gl;
        out[1] += r * UNIT * gr;
    }

    /// Filters what the voice made in this buffer, moving to `open` across it.
    fn muffle(&mut self, sound: &mut [f32], open: f32) {
        if self.open >= 1.0 && open >= 1.0 {
            return;
        }
        let step = (open - self.open) / (sound.len() / 2).max(1) as f32;
        for frame in sound.as_chunks_mut::<2>().0 {
            self.open += step;
            for (x, low) in frame.iter_mut().zip(&mut self.low) {
                // A trace of a signal keeps silence off the slow denormal numbers.
                low[0] += self.open * (*x + 1e-20 - low[0]);
                low[1] += self.open * (low[0] - low[1]);
                *x = low[1];
            }
        }
        self.open = open;
    }
}

/// The cue sample that sounds at output frame `at` of the cue.
fn cue_frame(at: usize) -> f64 {
    at as f64 * f64::from(SAMPLE_RATE) / f64::from(OUTPUT_RATE)
}

/// Counters of the mixer (read by the audio thread's owner).
#[derive(Clone, Copy, Debug, Default)]
pub struct MixStats {
    pub renders: u64,
    /// Voices that produced sound in the last render.
    pub voices: u32,
    pub clipped_samples: u64,
    pub cues_started: u64,
    /// One-shots started whole by `play_shot`.
    pub shots_started: u64,
    /// `play_shot` calls for a token the voice block had already started (played once).
    pub shots_skipped: u64,
}

pub struct Mixer {
    table: Option<Arc<ClipTable>>,
    params: [VoiceParams; MAX_VOICES],
    voices: [MixVoice; MAX_VOICES],
    streams: Arc<Streams>,
    /// Mono PCM at [`SAMPLE_RATE`] and the output frames played of it.
    cues: [(Option<Arc<[i16]>>, usize); CUE_VOICES],
    next_cue: usize,
    shots: [MixVoice; SHOT_VOICES],
    next_shot: usize,
    voiced_tokens: Tokens,
    shot_tokens: Tokens,
    scratch: Box<[f32; 2 * MAX_FRAMES]>,
    /// Music voices mix here (their own volume), sound effects and cues in `scratch`.
    music_scratch: Box<[f32; 2 * MAX_FRAMES]>,
    /// One voice, before it is filtered and added.
    voice_scratch: Box<[f32; 2 * MAX_FRAMES]>,
    /// What the room echoes: the spatial voices, mono, with the volume of their bus.
    send: Box<[f32; MAX_FRAMES]>,
    echo: Echo,
    room: Room,
    /// Master / music / sound-effect gains now and the ones they ramp to across the next
    /// buffer (player settings).
    master: f32,
    master_target: f32,
    music: f32,
    music_target: f32,
    sfx: f32,
    sfx_target: f32,
    pub stats: MixStats,
}

impl Default for Mixer {
    fn default() -> Self {
        Self::new(Arc::default())
    }
}

impl Mixer {
    /// A mixer that reads streamed clips from `streams`.
    pub fn new(streams: Arc<Streams>) -> Self {
        Self {
            streams,
            table: None,
            params: [VoiceParams::default(); MAX_VOICES],
            voices: [MixVoice::default(); MAX_VOICES],
            cues: std::array::from_fn(|_| (None, 0)),
            next_cue: 0,
            shots: [MixVoice::default(); SHOT_VOICES],
            next_shot: 0,
            voiced_tokens: Tokens::default(),
            shot_tokens: Tokens::default(),
            scratch: Box::new([0.0; 2 * MAX_FRAMES]),
            music_scratch: Box::new([0.0; 2 * MAX_FRAMES]),
            voice_scratch: Box::new([0.0; 2 * MAX_FRAMES]),
            send: Box::new([0.0; MAX_FRAMES]),
            echo: Echo::default(),
            room: Room::default(),
            master: 1.0,
            master_target: 1.0,
            music: 1.0,
            music_target: 1.0,
            sfx: 1.0,
            sfx_target: 1.0,
            stats: MixStats::default(),
        }
    }
}

/// The value `t` (0..1) of the way from `p[1]` to `p[2]` on a cubic through the four frames
/// (Catmull-Rom; exactly `p[1]` at 0).
fn between(p: [[f32; 2]; 4], t: f32) -> [f32; 2] {
    std::array::from_fn(|c| {
        let [a, b, d, e] = p.map(|f| f[c]);
        b + 0.5 * t * (d - a + t * (2.0 * a - 5.0 * b + 4.0 * d - e + t * (3.0 * (b - d) + e - a)))
    })
}

/// Adds `v` (ramping its gains to `target` across the buffer) into `mix`; ends it at the clip
/// end unless it loops.
fn mix_voice(
    v: &mut MixVoice,
    (samples, channels, rate): (&[i16], usize, u32),
    mix: &mut [f32],
    target: (f32, f32),
) {
    let frames = mix.len() / 2;
    let len = samples.len() / channels;
    let step = f64::from(v.pitch.max(0.0)) * f64::from(rate) / f64::from(OUTPUT_RATE);
    let (dl, dr) = (
        (target.0 - v.left) / frames.max(1) as f32,
        (target.1 - v.right) / frames.max(1) as f32,
    );
    let (mut gl, mut gr) = (v.left, v.right);
    let frame_at = |i: usize| {
        let at = i * channels;
        [
            f32::from(samples[at]),
            f32::from(samples[at + channels - 1]),
        ]
    };
    // Frames before the start and after the end: the other end of a loop, else silence.
    let around = |i: isize| {
        if (0..len as isize).contains(&i) {
            frame_at(i as usize)
        } else if v.looping {
            frame_at(i.rem_euclid(len as isize) as usize)
        } else {
            [0.0; 2]
        }
    };
    let (mut pos, mut live) = (v.pos, true);
    for out in mix.as_chunks_mut::<2>().0.iter_mut() {
        gl += dl;
        gr += dr;
        let i = pos as usize;
        if i >= len {
            live = false;
            break;
        }
        let frac = (pos - i as f64) as f32;
        let s = if i >= 1 && i + 2 < len {
            between(std::array::from_fn(|k| frame_at(i + k - 1)), frac)
        } else {
            between(
                std::array::from_fn(|k| around(i as isize + k as isize - 1)),
                frac,
            )
        };
        v.add(s, (gl, gr), out);
        pos += step;
        if pos >= len as f64 && v.looping {
            // Modulo, not one subtraction: a clip shorter than the step (a one-frame WAV at
            // pitch 4) would otherwise stay past the end and fall silent.
            pos %= len as f64;
        }
    }
    v.pos = pos;
    v.live &= live;
    (v.left, v.right) = target;
}

/// [`mix_voice`] for a streamed clip: reads the ring of the voice's token. Silent until the
/// ring has enough, and again after it ran dry. True when it made a sound.
fn mix_stream(v: &mut MixVoice, streams: &Streams, mix: &mut [f32], target: (f32, f32)) -> bool {
    let Some(ring) = streams.hold(v.token) else {
        // Not opened yet, or all rings are taken.
        v.waiting = true;
        (v.left, v.right) = (0.0, 0.0);
        return false;
    };
    if v.waiting {
        if !ring.ended && (ring.available as f32) < ring.rate as f32 * PREBUFFER_SECONDS {
            return false;
        }
        v.waiting = false;
    }
    let frames = mix.len() / 2;
    let step = f64::from(v.pitch.max(0.0)) * f64::from(ring.rate) / f64::from(OUTPUT_RATE);
    let (dl, dr) = (
        (target.0 - v.left) / frames.max(1) as f32,
        (target.1 - v.right) / frames.max(1) as f32,
    );
    let (mut gl, mut gr) = (v.left, v.right);
    let mut pos = v.pos;
    for out in mix.as_chunks_mut::<2>().0.iter_mut() {
        gl += dl;
        gr += dr;
        // The ring begins one frame before the position.
        let i = pos as u32;
        if i + 4 > ring.available {
            if ring.ended {
                v.live = false;
            } else {
                streams
                    .underruns
                    .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                v.waiting = true;
            }
            break;
        }
        let s = between(
            std::array::from_fn(|k| ring.frame(i + k as u32)),
            (pos - f64::from(i)) as f32,
        );
        v.add(s, (gl, gr), out);
        pos += step;
    }
    // A step may pass more than is there when the ring runs dry.
    let used = (pos as u32).min(ring.available);
    ring.consume(used);
    v.pos = pos - f64::from(used);
    (v.left, v.right) = if v.waiting { (0.0, 0.0) } else { target };
    true
}

/// Mixes a voice whose clip is `data`; true when it made a sound.
fn mix_clip(
    v: &mut MixVoice,
    data: &ClipData,
    streams: &Streams,
    mix: &mut [f32],
    target: (f32, f32),
) -> bool {
    match data {
        ClipData::Pcm {
            samples,
            channels,
            rate,
        } => {
            mix_voice(v, (samples, usize::from(*channels), *rate), mix, target);
            true
        }
        ClipData::Stream(_) => mix_stream(v, streams, mix, target),
    }
}

/// Where playback begins in `data`: `(position, inside the clip)` (see [`MixVoice::pos`]).
fn start_at(data: Option<&ClipData>, offset: f32, looping: bool) -> (f64, bool) {
    match data {
        Some(ClipData::Pcm {
            samples,
            channels,
            rate,
        }) => {
            let len = (samples.len() / usize::from(*channels)) as f64;
            let mut pos = f64::from(offset.max(0.0)) * f64::from(*rate);
            if looping {
                pos %= len;
            }
            (pos, pos < len)
        }
        // The worker seeks; the ring begins at the offset.
        Some(ClipData::Stream(_)) => (0.0, true),
        None => (0.0, false),
    }
}

impl Mixer {
    /// The master gain (0..1) the next buffer ramps to.
    pub fn set_master(&mut self, gain: f32) {
        self.master_target = gain.clamp(0.0, 1.0);
    }
    /// The music and sound-effect gains (0..1) the next buffer ramps to.
    pub fn set_buses(&mut self, music: f32, sfx: f32) {
        self.music_target = music.clamp(0.0, 1.0);
        self.sfx_target = sfx.clamp(0.0, 1.0);
    }
    /// The room whose echo the next buffer has.
    pub fn set_room(&mut self, room: Room) {
        self.room = room;
    }
    /// Replaces the voice block (from `SharedVoices::read` or a test).
    pub fn set_params(&mut self, params: &[VoiceParams; MAX_VOICES]) {
        self.params = *params;
    }
    /// Installs a clip table, returning the previous one for the caller to drop elsewhere.
    pub fn set_clips(&mut self, table: Arc<ClipTable>) -> Option<Arc<ClipTable>> {
        self.table.replace(table)
    }
    /// Starts a cue (mono, played on both channels), returning the buffer it displaced.
    pub fn play_cue(&mut self, pcm: Arc<[i16]>) -> Option<Arc<[i16]>> {
        let slot = (0..CUE_VOICES)
            .map(|k| (self.next_cue + k) % CUE_VOICES)
            .find(|&k| {
                self.cues[k]
                    .0
                    .as_ref()
                    .is_none_or(|p| cue_frame(self.cues[k].1) >= p.len() as f64)
            })
            .unwrap_or(self.next_cue);
        self.next_cue = (slot + 1) % CUE_VOICES;
        self.stats.cues_started += 1;
        let old = self.cues[slot].0.replace(pcm);
        self.cues[slot].1 = 0;
        old
    }
    /// Starts a short one-shot whole (at its offset, fixed gains, to the clip end) unless the
    /// voice block already started that token; a later voice block holding the token does not
    /// start it again. With every shot voice busy the oldest is replaced.
    pub fn play_shot(&mut self, p: &VoiceParams) {
        if !p.active()
            || p.looping
            || self.voiced_tokens.contains(p.token)
            || self.shot_tokens.contains(p.token)
        {
            self.stats.shots_skipped += 1;
            return;
        }
        let slot = (0..SHOT_VOICES)
            .map(|k| (self.next_shot + k) % SHOT_VOICES)
            .find(|&k| !self.shots[k].live)
            .unwrap_or(self.next_shot);
        self.next_shot = (slot + 1) % SHOT_VOICES;
        self.shot_tokens.push(p.token);
        self.stats.shots_started += 1;
        let data = self.table.as_deref().and_then(|t| t.get(p.clip));
        let (pos, live) = start_at(data, p.offset, false);
        self.shots[slot] = MixVoice {
            token: p.token,
            clip: p.clip,
            pitch: p.pitch,
            looping: false,
            pos,
            left: p.left,
            right: p.right,
            live,
            music: p.music,
            flat: p.flat,
            waiting: false,
            open: opening(p.cutoff),
            low: Default::default(),
        };
    }
    /// A finished cue buffer to drop off the audio thread (call until `None`).
    pub fn take_finished_cue(&mut self) -> Option<Arc<[i16]>> {
        self.cues
            .iter_mut()
            .find(|(p, at)| p.as_ref().is_some_and(|p| cue_frame(*at) >= p.len() as f64))
            .and_then(|(p, _)| p.take())
    }

    /// Mixes `out.len() / 2` stereo frames (interleaved L R, 16-bit) at [`OUTPUT_RATE`]. Gains
    /// ramp linearly across the buffer from the previous to the new parameters; a voice whose
    /// token changes first fades its old sound out for one buffer, then starts at its offset.
    pub fn render(&mut self, out: &mut [i16]) {
        let frames = (out.len() / 2).min(MAX_FRAMES);
        let mix = &mut self.scratch[..frames * 2];
        mix.fill(0.0);
        let music = &mut self.music_scratch[..frames * 2];
        music.fill(0.0);
        let echoes = self.echo.on(&self.room);
        let send = &mut self.send[..frames];
        send.fill(0.0);
        let one = &mut self.voice_scratch[..frames * 2];
        let (music_gain, sfx_gain) = (self.music_target, self.sfx_target);
        // Adds the voice in `one`, filtered, to its bus and to what the room echoes.
        let mut add = |v: &mut MixVoice, one: &mut [f32], open: f32| {
            v.muffle(one, open);
            let (bus, gain) = if v.music {
                (&mut *music, music_gain)
            } else {
                (&mut *mix, sfx_gain)
            };
            for (b, x) in bus.iter_mut().zip(one.iter()) {
                *b += x;
            }
            if echoes && !v.flat {
                for (s, x) in send.iter_mut().zip(one.as_chunks::<2>().0) {
                    // Equal power panning: the centre has 0.7071 on both sides.
                    *s += (x[0] + x[1]) * std::f32::consts::FRAC_1_SQRT_2 * gain;
                }
            }
        };
        let mut voiced = 0;
        let table = self.table.as_deref();
        for (p, v) in self.params.iter().zip(self.voices.iter_mut()) {
            let wants = p.active() && table.is_some_and(|t| t.get(p.clip).is_some());
            let mut target = (0.0, 0.0);
            if !wants && !v.live {
                // Forget the token: the same source may get this voice back later and must
                // then start again from its offset.
                v.token = 0;
                continue;
            }
            if wants && (v.token != p.token || v.clip != p.clip) {
                if !(v.live && v.left.max(v.right) > 1e-3) {
                    let data = table.and_then(|t| t.get(p.clip));
                    let (pos, inside) = start_at(data, p.offset, p.looping);
                    // A one-shot `play_shot` already started whole is not started twice.
                    let shot = !p.looping && self.shot_tokens.contains(p.token);
                    if !shot {
                        self.voiced_tokens.push(p.token);
                    }
                    *v = MixVoice {
                        token: p.token,
                        clip: p.clip,
                        pitch: p.pitch,
                        looping: p.looping,
                        pos,
                        left: 0.0,
                        right: 0.0,
                        live: inside && !shot,
                        music: p.music,
                        flat: p.flat,
                        waiting: matches!(data, Some(ClipData::Stream(_))),
                        open: opening(p.cutoff),
                        low: Default::default(),
                    };
                    target = (p.left, p.right);
                }
            } else if wants {
                v.pitch = p.pitch;
                v.looping = p.looping;
                v.music = p.music;
                v.flat = p.flat;
                target = (p.left, p.right);
            }
            if !v.live {
                continue;
            }
            let Some(data) = table.and_then(|t| t.get(v.clip)) else {
                v.live = false;
                continue;
            };
            one.fill(0.0);
            voiced += u32::from(mix_clip(v, data, &self.streams, one, target));
            let open = if wants { opening(p.cutoff) } else { v.open };
            add(v, one, open);
            if !wants {
                // Faded out across this buffer.
                v.live = false;
                v.token = 0;
            }
        }
        for v in self.shots.iter_mut().filter(|v| v.live) {
            match table.and_then(|t| t.get(v.clip)) {
                Some(data) => {
                    one.fill(0.0);
                    let gains = (v.left, v.right);
                    mix_clip(v, data, &self.streams, one, gains);
                    add(v, one, v.open);
                }
                None => v.live = false,
            }
        }
        for (pcm, at) in &mut self.cues {
            let Some(pcm) = pcm else { continue };
            let sample = |i: usize| pcm.get(i).map_or(0.0, |&s| f32::from(s));
            for frame in mix.as_chunks_mut::<2>().0.iter_mut() {
                let pos = cue_frame(*at);
                let i = pos as usize;
                if i >= pcm.len() {
                    break;
                }
                // Cues are short tones of at most 4 kHz: a straight line is enough.
                let s = sample(i) + (sample(i + 1) - sample(i)) * (pos - i as f64) as f32;
                let s = s * (1.0 / 32768.0);
                frame[0] += s;
                frame[1] += s;
                *at += 1;
            }
        }
        // The voice buffer is free again: the echo.
        let wet = &mut self.voice_scratch[..frames * 2];
        wet.fill(0.0);
        if echoes {
            self.echo.render(&self.room, send, wet);
        }
        // Player volumes, each ramped across the buffer so a change never clicks:
        // (sound effects + music + echo) x master.
        let n = frames.max(1) as f32;
        let ramp = |from: f32, to: f32| (from, (to - from) / n);
        let (m0, dm) = ramp(self.master, self.master_target);
        let (u0, du) = ramp(self.music, self.music_target);
        let (s0, ds) = ramp(self.sfx, self.sfx_target);
        let buses = mix.iter().zip(music.iter()).zip(wet.iter());
        for (i, (o, ((m, u), w))) in out.iter_mut().zip(buses).enumerate() {
            let f = (i / 2) as f32;
            let x = m * (s0 + ds * f) + u * (u0 + du * f) + w;
            let x = (x * (m0 + dm * f) * 32768.0).round();
            if !(-32768.0..=32767.0).contains(&x) {
                self.stats.clipped_samples += 1;
            }
            *o = x.clamp(-32768.0, 32767.0) as i16;
        }
        out[frames * 2..].fill(0);
        self.master = self.master_target;
        self.music = self.music_target;
        self.sfx = self.sfx_target;
        self.stats.voices = voiced;
        self.stats.renders += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn table(samples: Vec<i16>) -> Arc<ClipTable> {
        // At the output rate, so that one clip frame is one output frame.
        let data = ClipData::Pcm {
            samples: samples.into(),
            channels: 1,
            rate: OUTPUT_RATE,
        };
        Arc::new(ClipTable::new(vec![(7, data)]))
    }
    fn voice(left: f32, right: f32, token: u32) -> VoiceParams {
        VoiceParams {
            clip: 7,
            token,
            offset: 0.0,
            pitch: 1.0,
            left,
            right,
            looping: true,
            music: false,
            flat: false,
            cutoff: 0.0,
        }
    }

    /// Loudness of a tone of `hz` played with `change` applied to its voice, in `room`, after
    /// half a second.
    fn loudness(hz: f32, room: Room, change: impl Fn(&mut VoiceParams)) -> f32 {
        let mut m = Mixer::default();
        m.set_clips(table(
            (0..48_000)
                .map(|i| {
                    let x = std::f32::consts::TAU * hz * i as f32 / 48_000.0;
                    (x.sin() * 8_000.0) as i16
                })
                .collect(),
        ));
        let mut p = [VoiceParams::default(); MAX_VOICES];
        p[0] = voice(0.5, 0.5, 1);
        change(&mut p[0]);
        m.set_params(&p);
        m.set_room(room);
        let mut out = vec![0i16; 2_048];
        for _ in 0..24 {
            m.render(&mut out);
        }
        (out.iter().map(|s| f32::from(*s).powi(2)).sum::<f32>() / 2_048.0).sqrt()
    }

    #[test]
    fn a_muffled_voice_loses_its_high_tones() {
        let level = |hz, cutoff| loudness(hz, Room::default(), |v| v.cutoff = cutoff);
        let kept = |hz, cutoff| level(hz, cutoff) / level(hz, 0.0);
        assert!(kept(100.0, 500.0) > 0.9, "{}", kept(100.0, 500.0));
        assert!(kept(4_000.0, 500.0) < 0.05, "{}", kept(4_000.0, 500.0));
        assert!(kept(4_000.0, 20_000.0) > 0.9);
        // Also one that already sounds: every other sample up, then down.
        let mut m = Mixer::default();
        m.set_clips(table(
            (0..4_096).map(|i| [8_000, -8_000][i / 2 % 2]).collect(),
        ));
        let mut p = [VoiceParams::default(); MAX_VOICES];
        p[0] = voice(1.0, 1.0, 1);
        let mut out = vec![0i16; 2_048];
        for (cutoff, most) in [(0.0, 9_999), (500.0, 200), (0.0, 9_999)] {
            p[0].cutoff = cutoff;
            m.set_params(&p);
            for _ in 0..3 {
                m.render(&mut out);
            }
            let peak = out.iter().map(|s| s.unsigned_abs()).max().unwrap();
            assert!(
                peak <= most && (most < 999 || peak > 5_000),
                "{cutoff}: {peak}"
            );
        }
    }

    #[test]
    fn the_low_pass_moves_without_a_jump() {
        let mut m = Mixer::default();
        m.set_clips(table(vec![10_000; 4_096]));
        let mut p = [VoiceParams::default(); MAX_VOICES];
        p[0] = voice(1.0, 1.0, 1);
        let mut last = 0i16;
        let mut out = vec![0i16; 2 * 512];
        for cutoff in [0.0, 0.0, 500.0, 500.0, 5_000.0, 0.0, 0.0] {
            p[0].cutoff = cutoff;
            m.set_params(&p);
            m.render(&mut out);
            if m.stats.renders > 1 {
                for s in out.iter().step_by(2) {
                    assert!(s.abs_diff(last) < 600, "{cutoff}: {last} -> {s}");
                    last = *s;
                }
            }
            last = out[1_022];
        }
        assert_eq!(last, 10_000);
    }

    #[test]
    fn only_spatial_voices_echo_and_with_their_bus_volume() {
        let hall = Room {
            seconds: 1.0,
            level: 1.0,
            damping: 0.0,
        };
        let same = |v: &mut VoiceParams| v.flat = true;
        let dry = loudness(440.0, Room::default(), same);
        assert_eq!(loudness(440.0, hall, same), dry);
        let wet = loudness(440.0, hall, |_| {});
        assert!((wet - dry).abs() > dry * 0.05, "{dry} {wet}");
        // A click in the hall sounds on; with the volume of its bus at 0 it does not.
        for (sfx, rings) in [(1.0, true), (0.0, false)] {
            let mut m = Mixer::default();
            m.set_clips(table(vec![20_000; 64]));
            m.set_room(hall);
            m.set_buses(1.0, sfx);
            let mut p = [VoiceParams::default(); MAX_VOICES];
            p[0] = VoiceParams {
                looping: false,
                ..voice(1.0, 1.0, 1)
            };
            m.set_params(&p);
            let mut out = vec![0i16; 2_048];
            for _ in 0..8 {
                m.render(&mut out);
            }
            assert_eq!(out.iter().any(|s| *s != 0), rings, "{sfx}");
        }
    }

    /// Plan S2: music voices follow the music volume, sound effects the sfx volume, both
    /// times the master volume; each change ramps across one buffer.
    #[test]
    fn music_and_sound_effect_voices_follow_their_own_volume() {
        let render = |music: f32, sfx: f32| -> (i16, i16) {
            let mut m = Mixer::default();
            m.set_clips(table(vec![10_000; 4096]));
            let mut block = [VoiceParams::default(); MAX_VOICES];
            block[0] = voice(0.5, 0.5, 1);
            block[1] = VoiceParams {
                music: true,
                ..voice(0.25, 0.25, 2)
            };
            m.set_params(&block);
            m.set_buses(music, sfx);
            let mut out = vec![0i16; 512];
            for _ in 0..3 {
                m.render(&mut out);
            }
            (out[0], out[511])
        };
        let both = render(1.0, 1.0);
        let sfx_only = render(0.0, 1.0);
        let music_only = render(1.0, 0.0);
        // 10000 x 0.5 (sfx voice) and 10000 x 0.25 (music voice).
        assert_eq!(sfx_only, (5000, 5000), "{sfx_only:?}");
        assert_eq!(music_only, (2500, 2500), "{music_only:?}");
        assert_eq!(both, (7500, 7500), "{both:?}");
        assert_eq!(render(0.0, 0.0), (0, 0));
    }

    #[test]
    fn the_music_flag_survives_the_voice_block() {
        let shared = SharedVoices::default();
        let mut block = [VoiceParams::default(); MAX_VOICES];
        block[1] = VoiceParams {
            music: true,
            looping: false,
            ..voice(0.3, 0.3, 4)
        };
        shared.publish(&block);
        let mut out = [VoiceParams::default(); MAX_VOICES];
        assert!(shared.read(&mut out));
        assert!(out[1].music && !out[1].looping);
    }

    /// A tone of `hz` in `channels` at `rate`, played flat: output frames with upward zero
    /// crossings per second, left and right.
    #[test]
    fn clips_of_any_rate_keep_their_pitch_and_a_flat_stereo_clip_its_sides() {
        let play = |rate: u32, pitch: f32, flat: bool| -> ([f32; 2], [i16; 2]) {
            let tone = |hz: f32, i: usize| {
                ((std::f32::consts::TAU * hz * i as f32 / rate as f32).sin() * 16_000.0) as i16
            };
            let samples: Vec<i16> = (0..rate as usize * 2)
                .flat_map(|i| [tone(400.0, i), tone(1_000.0, i)])
                .collect();
            let mut m = Mixer::default();
            m.set_clips(Arc::new(ClipTable::new(vec![(
                7,
                ClipData::Pcm {
                    samples: samples.into(),
                    channels: 2,
                    rate,
                },
            )])));
            let mut p = [VoiceParams::default(); MAX_VOICES];
            p[0] = VoiceParams {
                pitch,
                flat,
                ..voice(1.0, 1.0, 1)
            };
            m.set_params(&p);
            let (mut all, mut out) = (vec![], vec![0i16; 1_000]);
            for _ in 0..49 {
                m.render(&mut out);
                all.extend_from_slice(&out);
            }
            // The first buffer fades in.
            let side = |k: usize| -> Vec<i16> {
                all[1_000..].iter().skip(k).step_by(2).copied().collect()
            };
            let hz = |s: &[i16]| {
                let ups = s.windows(2).filter(|w| w[0] < 0 && w[1] >= 0).count();
                ups as f32 * OUTPUT_RATE as f32 / s.len() as f32
            };
            let peak = |s: &[i16]| s.iter().copied().max().unwrap();
            let (l, r) = (side(0), side(1));
            ([hz(&l), hz(&r)], [peak(&l), peak(&r)])
        };
        for rate in [22_050, 44_100, 48_000] {
            for pitch in [1.0, 1.5] {
                let ([l, r], peaks) = play(rate, pitch, true);
                assert!((l - 400.0 * pitch).abs() < 6.0, "{rate} {pitch}: {l}");
                assert!((r - 1_000.0 * pitch).abs() < 6.0, "{rate} {pitch}: {r}");
                assert!(peaks.iter().all(|p| p.abs_diff(16_000) < 250), "{peaks:?}");
            }
        }
        // Panned: the mono mix of both sides on each ear.
        let ([l, r], peaks) = play(48_000, 1.0, false);
        assert!(
            l == r && peaks[0] == peaks[1] && peaks[0] < 16_001,
            "{l} {r}"
        );
        assert!(peaks[0] > 14_000, "both tones together: {peaks:?}");
    }

    #[test]
    fn the_flat_flag_survives_the_voice_block() {
        let shared = SharedVoices::default();
        let mut block = [VoiceParams::default(); MAX_VOICES];
        block[1] = VoiceParams {
            flat: true,
            cutoff: 750.0,
            ..voice(0.3, 0.3, 4)
        };
        shared.publish(&block);
        let mut out = [VoiceParams::default(); MAX_VOICES];
        assert!(shared.read(&mut out));
        assert!(out == block && !out[0].flat);
    }

    #[test]
    fn seqlock_round_trips_a_block() {
        let shared = SharedVoices::default();
        let mut block = [VoiceParams::default(); MAX_VOICES];
        block[3] = voice(0.25, 0.75, 9);
        block[3].clip = u64::MAX - 5;
        block[3].offset = 1.5;
        shared.publish(&block);
        let mut out = [VoiceParams::default(); MAX_VOICES];
        assert!(shared.read(&mut out));
        assert_eq!(out, block);
    }

    #[test]
    fn gains_ramp_in_pan_and_reach_the_target() {
        let mut m = Mixer::default();
        assert!(m.set_clips(table(vec![10_000; 4096])).is_none());
        let mut p = [VoiceParams::default(); MAX_VOICES];
        p[0] = voice(1.0, 0.0, 1);
        m.set_params(&p);
        let mut out = vec![0i16; 2 * 256];
        m.render(&mut out);
        // Ramp from silence: the first frame is quiet, the last is at full gain; right is silent.
        assert!(out[0] < 100 && out[510] > 9_900, "{} {}", out[0], out[510]);
        assert!(out.iter().skip(1).step_by(2).all(|&r| r == 0));
        m.render(&mut out);
        assert!(out.chunks(2).all(|f| f[0] > 9_990 && f[1] == 0));
        assert_eq!(m.stats.voices, 1);
        // Pan to the right: left fades out across one buffer.
        p[0] = voice(0.0, 1.0, 1);
        m.set_params(&p);
        m.render(&mut out);
        assert!(out[0] > 9_000 && out[510] < 100 && out[511] > 9_900);
    }

    #[test]
    fn one_shots_end_and_tokens_restart_after_a_fade() {
        let mut m = Mixer::default();
        m.set_clips(table(vec![8_000; 300]));
        let mut p = [VoiceParams::default(); MAX_VOICES];
        p[0] = VoiceParams {
            looping: false,
            ..voice(1.0, 1.0, 1)
        };
        m.set_params(&p);
        let mut out = vec![0i16; 2 * 256];
        m.render(&mut out);
        m.render(&mut out);
        // 300 samples: the second buffer holds the last 44 frames, then silence.
        assert!(out[2 * 43] > 7_900 && out[2 * 44] == 0 && out[511] == 0);
        m.render(&mut out);
        assert!(
            out.iter().all(|&s| s == 0),
            "an ended one-shot stays silent"
        );
        assert_eq!(m.stats.voices, 0);
        // A new token restarts it.
        p[0].token = 2;
        m.set_params(&p);
        m.render(&mut out);
        assert!(out[510] > 7_900);
    }

    #[test]
    fn silent_voices_fade_out_then_stop_and_cues_mix_in() {
        let mut m = Mixer::default();
        m.set_clips(table(vec![10_000; 4096]));
        let mut p = [VoiceParams::default(); MAX_VOICES];
        p[5] = voice(0.5, 0.5, 3);
        m.set_params(&p);
        let mut out = vec![0i16; 2 * 128];
        m.render(&mut out);
        m.render(&mut out);
        p[5] = VoiceParams::default();
        m.set_params(&p);
        m.render(&mut out);
        assert!(out[0] > 4_000 && out[254] < 100, "faded out");
        m.render(&mut out);
        assert!(out.iter().all(|&s| s == 0));
        assert!(m.play_cue(vec![1_000i16; 10].into()).is_none());
        m.render(&mut out);
        assert_eq!(&out[..4], &[1_000, 1_000, 1_000, 1_000]);
        // 10 samples at 22,050 Hz are 21.8 frames at 48 kHz.
        assert!(out[2 * 18] == 1_000 && out[2 * 22] == 0, "{out:?}");
        assert!(m.take_finished_cue().is_some());
        assert!(m.take_finished_cue().is_none());
    }

    #[test]
    fn a_voice_given_back_to_the_same_source_starts_again() {
        // The simulation frees a voice (stolen) and later gives the same slot back to the same
        // source with the same token: it must sound again, not stay silent.
        let mut m = Mixer::default();
        m.set_clips(table(vec![10_000; 4096]));
        let mut p = [VoiceParams::default(); MAX_VOICES];
        p[2] = voice(1.0, 1.0, 4);
        let mut out = vec![0i16; 2 * 128];
        for params in [p, p, [VoiceParams::default(); MAX_VOICES]] {
            m.set_params(&params);
            m.render(&mut out);
        }
        m.set_params(&[VoiceParams::default(); MAX_VOICES]);
        m.render(&mut out);
        assert!(out.iter().all(|&s| s == 0));
        m.set_params(&p);
        m.render(&mut out);
        assert!(out[254] > 9_900, "{}", out[254]);
    }

    #[test]
    fn a_one_shot_sounds_once_through_either_path() {
        let shot = VoiceParams {
            looping: false,
            ..voice(1.0, 1.0, 9)
        };
        let mut out = vec![0i16; 2 * 64];
        // Shot first: a later voice block with the same token does not start it again.
        let mut m = Mixer::default();
        m.set_clips(table(vec![10_000; 100]));
        m.play_shot(&shot);
        let mut p = [VoiceParams::default(); MAX_VOICES];
        p[0] = shot;
        m.set_params(&p);
        m.render(&mut out);
        assert!(out.iter().all(|&s| s == 10_000), "single, not doubled");
        assert_eq!((m.stats.shots_started, m.stats.voices), (1, 0));
        m.render(&mut out);
        assert!(out[..2 * 36].iter().all(|&s| s == 10_000) && out[2 * 36] == 0);
        // Voice block first: the shot is skipped.
        let mut m = Mixer::default();
        m.set_clips(table(vec![10_000; 100]));
        m.set_params(&p);
        m.render(&mut out);
        m.play_shot(&shot);
        assert_eq!((m.stats.shots_started, m.stats.shots_skipped), (0, 1));
    }

    #[test]
    fn a_one_sample_loop_at_high_pitch_keeps_playing() {
        let mut m = Mixer::default();
        m.set_clips(table(vec![10_000]));
        let mut p = [VoiceParams::default(); MAX_VOICES];
        p[0] = VoiceParams {
            pitch: 4.0,
            ..voice(1.0, 1.0, 1)
        };
        m.set_params(&p);
        let mut out = vec![0i16; 2 * 128];
        m.render(&mut out);
        m.render(&mut out);
        assert!(
            out.iter().all(|&s| s > 9_900),
            "the loop must keep sounding in the second buffer: {:?}",
            &out[..8]
        );
        assert_eq!(m.stats.voices, 1);
    }

    #[test]
    fn unknown_clips_are_silent_and_loud_mixes_clamp() {
        let mut m = Mixer::default();
        let mut p = [VoiceParams::default(); MAX_VOICES];
        p[0] = voice(1.0, 1.0, 1);
        m.set_params(&p);
        let mut out = vec![1i16; 64];
        m.render(&mut out);
        assert!(out.iter().all(|&s| s == 0), "no table yet");
        m.set_clips(table(vec![30_000; 4096]));
        for v in p.iter_mut() {
            *v = voice(1.0, 1.0, 1);
        }
        m.set_params(&p);
        m.render(&mut out);
        m.render(&mut out);
        assert!(out.iter().all(|&s| s == 32767));
        assert!(m.stats.clipped_samples > 0);
    }
}
