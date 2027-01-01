//! `audio.spatial`: runtime side of `audio.source` / `audio.listener` (see `axiom_core::audio`).
//!
//! Built once per runtime: every clip a source uses is rendered to PCM through a process-wide
//! cache keyed by the clip definition's content hash (bounded memory, explicit error when the
//! budget is exceeded), and sources become typed rows. Each fixed step advances play time
//! (one-shots stop at the clip end), computes distance gain and constant-power pan against the
//! listener (the authored `audio.listener`, else the first enabled active camera), and gives the
//! [`MAX_VOICES`] voices to the audible sources with the highest priority, then nearest, then
//! authored order. A voiced source keeps its voice slot while it stays selected. The result is a
//! fixed `[VoiceParams; MAX_VOICES]` block the host publishes to the audio thread; a steady step
//! does not allocate. Everything is also in `observe` (`audio`), so headless runs can check what
//! a listener would hear.
use crate::audio_file::StreamSource;
use crate::audio_mix::{ClipData, ClipTable, VoiceParams, MAX_VOICES};
use crate::audio_reverb::Room;
use crate::interact::Sight;
use crate::world::*;
use anyhow::{bail, ensure, Context, Result};
use axiom_core::audio::{
    attenuation, muffled, pan, pan_gains, AudioClip, AudioLibrary, AudioListener, AudioSource,
    AudioZone, ClipFile, FileQuality, ListenerForward, MAX_FILE_BYTES, MAX_LIBRARY_SAMPLES,
    MAX_STREAMS,
};
use glam::{Mat4, Vec3};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    any::Any,
    collections::BTreeMap,
    io::Read,
    sync::{
        atomic::{AtomicU32, Ordering},
        Arc, Mutex,
    },
};

/// Rendered clip PCM and encoded streams kept across runtime rebuilds (all runtimes of the process together).
pub const CLIP_CACHE_BYTES: usize = 32 << 20;
/// Gain below which a playing source is inaudible (-80 dB) and takes no voice.
const MIN_AUDIBLE: f32 = 1e-4;
/// One-shots at most this long (clip seconds / pitch) that end while voiced are also handed to
/// the output whole ([`AudioSpatialSystem::shots`]): they can start and end between two frames'
/// voice blocks (or two mixer reads), so the voice block alone might never sound them.
pub const SHOT_SECONDS: f32 = 0.25;
/// Sight tests per step for sources with `occlusion` that already sound (each gets one every few
/// steps); a source that begins to sound is tested at once.
const SIGHT_TESTS: usize = 4;
/// Time a sound takes to go from open to fully muffled.
const MUFFLE_SECONDS: f32 = 0.15;
/// Ended one-shots kept for the output (oldest dropped first, counted).
const SHOTS: usize = 32;

/// What a decoded file clip held (`observe`, the editor's Inspector).
#[derive(Clone, Debug)]
pub struct FileInfo {
    /// As authored after pack resolution (absolute inside the pack).
    pub path: String,
    pub format: &'static str,
    pub channels: u16,
    pub rate: u32,
    pub quality: FileQuality,
    /// Source duration.
    pub seconds: f64,
    /// Encoded size.
    pub bytes: u64,
    /// Wall time of the one decode, or of opening a stream (on the thread that built the runtime or loaded the pack).
    pub decode_ms: f64,
}

struct CacheEntry {
    text: String,
    data: ClipData,
    file: Option<FileInfo>,
}

static CLIP_CACHE: Mutex<BTreeMap<u64, CacheEntry>> = Mutex::new(BTreeMap::new());

fn fnv1a(text: &str) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    for b in text.bytes() {
        h = (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3);
    }
    h.max(1)
}

/// The encoded bytes of a file clip (bounded by `MAX_FILE_BYTES`).
fn file_bytes(file: &ClipFile) -> Result<Vec<u8>> {
    let path = std::path::Path::new(&file.path);
    let size = std::fs::metadata(path)
        .with_context(|| format!("audio file {} not found", file.path))?
        .len();
    let too_big = |size: u64| {
        anyhow::anyhow!(
            "audio file {} is {size} bytes (budget {MAX_FILE_BYTES})",
            file.path
        )
    };
    if size > MAX_FILE_BYTES {
        return Err(too_big(size));
    }
    let mut bytes = Vec::with_capacity(size as usize);
    std::fs::File::open(path)
        .and_then(|f| f.take(MAX_FILE_BYTES + 1).read_to_end(&mut bytes))
        .with_context(|| format!("audio file {} could not be read", file.path))?;
    if bytes.len() as u64 > MAX_FILE_BYTES {
        return Err(too_big(bytes.len() as u64));
    }
    Ok(bytes)
}

/// The cache text of a file clip: content hash (SHA-256), gain and quality, so the same file under two
/// paths is decoded once and a changed file is decoded again.
fn file_text(file: &ClipFile, bytes: &[u8]) -> String {
    let hex: String = Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let quality = match file.quality {
        FileQuality::Compact => "",
        FileQuality::Full => ":full",
        FileQuality::Stream => ":stream",
    };
    format!("file:{hex}:gain:{:08x}{quality}", file.gain.to_bits())
}

/// Fast 64-bit content fingerprint (foldhash, fixed seed) that confirms a file still holds
/// what its remembered SHA-256 text was computed from. Not cryptographic: it only has to
/// tell a replaced file from the one hashed before under the same stamp.
fn fingerprint(bytes: &[u8]) -> u64 {
    use std::hash::{BuildHasher, Hasher};
    let mut hasher = foldhash::quality::FixedState::with_seed(0).build_hasher();
    hasher.write(bytes);
    hasher.finish()
}

/// What a file looked like when its cache text was computed: path, size, modification time,
/// gain bits and quality.
type FileStamp = (String, u64, std::time::SystemTime, u32, u8);
/// Cache texts of files by stamp, with the content fingerprint they were computed from
/// (bounded). A build reads every file (the content is always checked, so a replaced file
/// with the same size and modification time is decoded again) but skips the SHA-256 when
/// the stamp and the fingerprint both match.
static FILE_TEXTS: Mutex<BTreeMap<FileStamp, (u64, String)>> = Mutex::new(BTreeMap::new());
const FILE_TEXTS_MAX: usize = 256;

fn file_stamp(file: &ClipFile) -> Option<FileStamp> {
    let meta = std::fs::metadata(&file.path).ok()?;
    Some((
        file.path.clone(),
        meta.len(),
        meta.modified().ok()?,
        file.gain.to_bits(),
        file.quality as u8,
    ))
}

/// The sound of `clip` by content hash: synthesised, decoded or (a stream) opened on a miss (outside the lock), shared
/// afterwards. Entries no runtime references are evicted when the cache would exceed its
/// budget; a clip that still does not fit is an error, not a silent drop. File clips also
/// return what the file held.
pub(crate) fn cached_clip(clip: &AudioClip) -> Result<(u64, ClipData, Option<FileInfo>)> {
    clip.validate()?;
    fn poisoned<T>(_: T) -> anyhow::Error {
        anyhow::anyhow!("audio clip cache lock poisoned")
    }
    let (text, bytes) = match &clip.file {
        Some(file) => {
            // Stamped before reading, so a file replaced during the read is hashed again.
            let stamp = file_stamp(file);
            let bytes = file_bytes(file)?;
            let print = fingerprint(&bytes);
            let known = match &stamp {
                Some(stamp) => FILE_TEXTS
                    .lock()
                    .map_err(poisoned)?
                    .get(stamp)
                    .filter(|(p, _)| *p == print)
                    .map(|(_, text)| text.clone()),
                None => None,
            };
            let text = match known {
                Some(text) => text,
                None => {
                    let text = file_text(file, &bytes);
                    if let Some(stamp) = stamp {
                        let mut texts = FILE_TEXTS.lock().map_err(poisoned)?;
                        if texts.len() >= FILE_TEXTS_MAX {
                            texts.clear();
                        }
                        texts.insert(stamp, (print, text.clone()));
                    }
                    text
                }
            };
            (text, Some(bytes))
        }
        None => (serde_json::to_string(clip)?, None),
    };
    let key = fnv1a(&text);
    let found = |e: &CacheEntry| {
        let file = e.file.clone().map(|mut info| {
            // Same content under another path: report the path this clip names.
            if let Some(f) = &clip.file {
                info.path.clone_from(&f.path);
            }
            info
        });
        (key, e.data.clone(), file)
    };
    if let Some(e) = CLIP_CACHE.lock().map_err(poisoned)?.get(&key) {
        ensure!(
            e.text == text,
            "audio clip content hash collision ({key:016x})"
        );
        return Ok(found(e));
    }
    let (data, file) = match (&clip.file, bytes) {
        (Some(f), Some(bytes)) => {
            let started = std::time::Instant::now();
            let size = bytes.len() as u64;
            let named = || format!("audio file {}", f.path);
            let (data, (format, channels, rate, seconds)) = if f.quality == FileQuality::Stream {
                let s = StreamSource::new(bytes, f.gain).with_context(named)?;
                let held = (s.format, s.channels, s.rate, s.seconds());
                (ClipData::Stream(Arc::new(s)), held)
            } else {
                let full = f.quality == FileQuality::Full;
                let d = crate::audio_file::decode(&bytes, f.gain, full).with_context(named)?;
                let held = (d.format, d.channels, d.rate, d.seconds);
                let data = ClipData::Pcm {
                    samples: d.pcm.into(),
                    channels: d.pcm_channels,
                    rate: d.pcm_rate,
                };
                (data, held)
            };
            let info = FileInfo {
                path: f.path.clone(),
                format,
                channels,
                rate,
                quality: f.quality,
                seconds,
                bytes: size,
                decode_ms: started.elapsed().as_secs_f64() * 1000.0,
            };
            (data, Some(info))
        }
        _ => (ClipData::mono(clip.synthesize()), None),
    };
    let mut cache = CLIP_CACHE.lock().map_err(poisoned)?;
    if let Some(e) = cache.get(&key) {
        return Ok(found(e));
    }
    let bytes = |c: &BTreeMap<u64, CacheEntry>| c.values().map(|e| e.data.bytes()).sum::<usize>();
    if bytes(&cache) + data.bytes() > CLIP_CACHE_BYTES {
        cache.retain(|_, e| e.data.shared());
    }
    let used = bytes(&cache);
    ensure!(
        used + data.bytes() <= CLIP_CACHE_BYTES,
        "audio clip cache budget exceeded ({} + {} > {CLIP_CACHE_BYTES} bytes of clips in use)",
        used,
        data.bytes()
    );
    cache.insert(
        key,
        CacheEntry {
            text,
            data: data.clone(),
            file: file.clone(),
        },
    );
    Ok((key, data, file))
}

/// Bytes currently held by the clip cache.
pub fn clip_cache_bytes() -> usize {
    CLIP_CACHE
        .lock()
        .map(|c| c.values().map(|e| e.data.bytes()).sum())
        .unwrap_or(0)
}

/// Package resolver: every file clip's pack-relative path becomes the absolute path inside
/// the pack, and the file is decoded now (through the cache, so the runtime build that
/// follows reuses it): a missing, corrupt, over-budget or escaping file fails the import with
/// its clip's path. Only the `path` strings change; the rest keeps its authored text.
pub fn resolve_files(root: &std::path::Path, world: &mut axiom_core::World) -> Result<()> {
    let Some(clips) = world
        .resources
        .get_mut("audio.library")
        .and_then(|l| l.get_mut("clips"))
        .and_then(Value::as_object_mut)
    else {
        return Ok(());
    };
    // The clip budget before any file is opened (the composed world is checked again).
    if clips.len() > axiom_core::audio::MAX_LIBRARY_CLIPS {
        return Err(axiom_core::Diagnostic::error(
            "audio_budget",
            "/resources/audio.library/clips",
            format!(
                "audio clip budget exceeded ({} > {} clips)",
                clips.len(),
                axiom_core::audio::MAX_LIBRARY_CLIPS
            ),
        ));
    }
    for (id, value) in clips.iter_mut() {
        let Some(raw) = value
            .pointer("/file/path")
            .and_then(Value::as_str)
            .map(str::to_owned)
        else {
            continue;
        };
        let at = format!(
            "/resources/audio.library/clips/{}/file",
            axiom_core::local::escape(id)
        );
        let resolved = axiom_core::local::at(
            &at,
            (|| -> Result<String> {
                ensure!(
                    !raw.contains(':') && !raw.starts_with('/') && !raw.starts_with('\\'),
                    "audio file {raw} must be a path relative to the content pack"
                );
                let path = root
                    .join(raw.replace('\\', "/"))
                    .canonicalize()
                    .with_context(|| format!("audio file {raw} not found in the content pack"))?;
                ensure!(
                    path.starts_with(root),
                    "audio file {raw} escapes the content pack"
                );
                let resolved = path.to_string_lossy().into_owned();
                let mut clip: AudioClip = serde_json::from_value(value.clone())?;
                if let Some(file) = clip.file.as_mut() {
                    file.path.clone_from(&resolved);
                }
                cached_clip(&clip).with_context(|| format!("audio file {raw}"))?;
                Ok(resolved)
            })(),
        )?;
        value["file"]["path"] = Value::String(resolved);
    }
    Ok(())
}

static NEXT_TOKEN: AtomicU32 = AtomicU32::new(1);
fn next_token() -> u32 {
    NEXT_TOKEN.fetch_add(1, Ordering::Relaxed).max(1)
}

struct Clip {
    name: String,
    hash: u64,
    seconds: f64,
    stream: bool,
    file: Option<FileInfo>,
}

struct Source {
    slot: usize,
    clip: usize,
    def: AudioSource,
    playing: bool,
    /// Seconds into the clip (the simulation's play position). 64-bit: in `f32` the steps of
    /// 1/120 s would drift by seconds over a long stream.
    time: f64,
    token: u32,
    /// Play position when `token` was assigned (where its voice starts).
    from: f64,
    /// Started since the last step: that step plays from `time` without advancing it, so the
    /// first published offset is the clip start.
    fresh: bool,
    voice: Option<u8>,
    selected: bool,
    gain: f32,
    pan: f32,
    left: f32,
    right: f32,
    distance: f32,
    /// Something stands between it and the listener (the last test).
    blocked: bool,
    /// How muffled it is now, 0..1.
    muffle: f32,
    cutoff: f32,
}

/// An `audio.zone` and where it is in this step.
struct Zone {
    slot: usize,
    def: AudioZone,
    /// World to box; `None` while its scene is off.
    inverse: Option<Mat4>,
    /// The listener is inside.
    heard: bool,
}

impl Zone {
    fn contains(&self, p: Vec3) -> bool {
        self.inverse.is_some_and(|m| {
            let local = m.transform_point3(p).abs();
            local.cmple(Vec3::from_array(self.def.half_extents)).all()
        })
    }
    fn volume(&self) -> f32 {
        self.def.half_extents.iter().product()
    }
}

pub struct AudioSpatialSystem {
    sources: Vec<Source>,
    ids: Vec<String>,
    clips: Vec<Clip>,
    table: Arc<ClipTable>,
    /// Authored listener slot (validated: at most one active).
    listener: Option<usize>,
    listener_def: AudioListener,
    zones: Vec<Zone>,
    /// The zone whose reverb the listener hears, and its echo.
    room_zone: Option<usize>,
    room: Room,
    /// What blocks sound; only when some source has `occlusion`.
    sight: Option<Sight>,
    /// Voice whose source is tested next.
    sight_next: usize,
    /// Entities with `render.camera` (fallback listener: first enabled active one) and IDs
    /// of every possible listener entity (observe never needs the runtime state).
    cameras: Vec<usize>,
    names: BTreeMap<usize, String>,
    /// Who listened in the last step: (slot, from a camera), and where.
    heard: Option<(usize, bool, Vec3)>,
    /// Audible sources of this step, sorted for voice assignment (capacity = sources).
    order: Vec<u32>,
    voices: [Option<u32>; MAX_VOICES],
    params: [VoiceParams; MAX_VOICES],
    audible: usize,
    culled: usize,
    steals: u64,
    finished: u64,
    starts: u64,
    slots: crate::world::SlotTracker,
    halted: Option<String>,
    /// Short one-shots that ended while voiced, by serial (see [`SHOT_SECONDS`]); capacity
    /// [`SHOTS`], reserved once.
    shots: std::collections::VecDeque<(u64, VoiceParams)>,
    shot_serial: u64,
    shots_dropped: u64,
    /// Identity of the shot serials (new system = new stream, kept by hot reload).
    stream: u64,
    restored_shots_through: u64,
}

fn round(v: impl Into<f64>) -> f64 {
    (v.into() * 10000.0).round() / 10000.0
}

impl AudioSpatialSystem {
    pub fn new(state: &RuntimeState) -> Result<Self> {
        let compiled = &state.compiled;
        let library: AudioLibrary = compiled
            .source
            .resources
            .get("audio.library")
            .map(|v| serde_json::from_value(v.clone()))
            .transpose()
            .context("audio.library")?
            .unwrap_or_default();
        let mut system = Self {
            sources: vec![],
            ids: vec![],
            clips: vec![],
            table: Arc::new(ClipTable::new(vec![])),
            listener: None,
            listener_def: AudioListener::default(),
            zones: vec![],
            room_zone: None,
            room: Room::default(),
            sight: None,
            sight_next: 0,
            cameras: vec![],
            names: BTreeMap::new(),
            heard: None,
            order: vec![],
            voices: [None; MAX_VOICES],
            params: [VoiceParams::default(); MAX_VOICES],
            audible: 0,
            culled: 0,
            steals: 0,
            finished: 0,
            starts: 0,
            slots: crate::world::SlotTracker::new(state),
            halted: None,
            shots: std::collections::VecDeque::with_capacity(SHOTS),
            shot_serial: 0,
            shots_dropped: 0,
            stream: crate::audio::next_stream(),
            restored_shots_through: 0,
        };
        let mut sounds: Vec<(u64, ClipData)> = vec![];
        for (slot, e) in compiled.entities.iter().enumerate() {
            if e.camera.is_some() {
                system.cameras.push(slot);
                system.names.insert(slot, e.id.clone());
            }
            if let Some(l) = e.audio_listener.as_ref().filter(|l| l.active) {
                ensure!(
                    system.listener.is_none(),
                    "more than one active audio.listener"
                );
                system.listener = Some(slot);
                system.listener_def = l.clone();
                system.names.insert(slot, e.id.clone());
            }
            if let Some(def) = e.audio_zone.as_ref().filter(|z| z.enabled) {
                def.validate()
                    .with_context(|| format!("audio.zone {}", e.id))?;
                system.names.insert(slot, e.id.clone());
                system.zones.push(Zone {
                    slot,
                    def: def.clone(),
                    inverse: None,
                    heard: false,
                });
            }
            let Some(def) = &e.audio_source else { continue };
            def.validate()
                .with_context(|| format!("audio.source {}", e.id))?;
            let clip = match system.clips.iter().position(|c| c.name == def.clip) {
                Some(c) => c,
                None => {
                    let synth = library
                        .clips
                        .get(&def.clip)
                        .with_context(|| format!("audio.library has no clip {}", def.clip))?;
                    let (hash, data, file) =
                        cached_clip(synth).with_context(|| format!("clip {}", def.clip))?;
                    system.clips.push(Clip {
                        name: def.clip.clone(),
                        hash,
                        seconds: data.seconds(),
                        stream: matches!(data, ClipData::Stream(_)),
                        file,
                    });
                    sounds.push((hash, data));
                    system.clips.len() - 1
                }
            };
            let playing = def.autoplay && def.enabled;
            system.sources.push(Source {
                slot,
                clip,
                def: def.clone(),
                playing,
                time: 0.0,
                token: if playing { next_token() } else { 0 },
                from: 0.0,
                fresh: playing,
                voice: None,
                selected: false,
                gain: 0.0,
                pan: 0.0,
                left: 0.0,
                right: 0.0,
                distance: 0.0,
                blocked: false,
                muffle: 0.0,
                cutoff: 0.0,
            });
            system.ids.push(e.id.clone());
        }
        ensure!(
            system.sources.len() <= axiom_core::audio::MAX_AUDIO_SOURCES,
            "audio source budget exceeded"
        );
        // Procedural clips are budgeted when authored; files only now.
        let samples: usize = sounds.iter().map(|(_, d)| d.bytes() / 2).sum();
        ensure!(
            samples <= MAX_LIBRARY_SAMPLES,
            "audio clip memory budget exceeded ({samples} > {MAX_LIBRARY_SAMPLES} 16-bit samples in the clips sources use)"
        );
        system.table = Arc::new(ClipTable::new(sounds));
        system.order.reserve(system.sources.len());
        if system.sources.iter().any(|s| s.def.occlusion > 0.0) {
            system.sight = Some(Sight::new(state)?);
        }
        Ok(system)
    }

    /// Voice block of the last step (the host publishes it to the audio thread).
    pub fn voices(&self) -> &[VoiceParams; MAX_VOICES] {
        &self.params
    }

    /// The echo around the listener in the last step.
    pub fn room(&self) -> Room {
        self.room
    }

    /// Short one-shots that ended while voiced, with serial > `after` (oldest first): the
    /// output starts each once even when no voice block it published held it.
    pub fn shots(&self, after: u64) -> impl Iterator<Item = (u64, &VoiceParams)> + '_ {
        self.shots
            .iter()
            .filter(move |(serial, _)| *serial > after)
            .map(|(serial, p)| (*serial, p))
    }

    /// What this runtime decoded for file clip `clip` (`None`: procedural, or no source uses
    /// it). Read from this runtime, not the process-wide cache, so it matches `observe`.
    pub fn clip_file(&self, clip: &str) -> Option<&FileInfo> {
        self.clips.iter().find(|c| c.name == clip)?.file.as_ref()
    }

    /// Identity of the [`Self::shots`] serials (a new system restarts them).
    pub fn stream(&self) -> u64 {
        self.stream
    }

    /// The sound of every clip the sources use (shared with the clip cache).
    pub fn clip_table(&self) -> &Arc<ClipTable> {
        &self.table
    }

    fn find(&self, args: &Value) -> Result<usize> {
        let id = args
            .get("id")
            .and_then(Value::as_str)
            .context("audio actions need {\"id\":\"entity with audio.source\"}")?;
        self.ids.iter().position(|x| x == id).ok_or_else(|| {
            axiom_core::Diagnostic::error(
                "not_found",
                "/args/id",
                format!("{id} has no audio.source"),
            )
        })
    }

    fn source_json(&self, i: usize) -> Value {
        let s = &self.sources[i];
        json!({
            "id": self.ids[i],
            "clip": self.clips[s.clip].name,
            "playing": s.playing,
            "time": round(s.time),
            "length": round(self.clips[s.clip].seconds),
            "loop": s.def.looping,
            "enabled": s.def.enabled,
            "spatial": s.def.spatial,
            "gain": round(s.gain),
            "left": round(s.left),
            "right": round(s.right),
            "pan": round(s.pan),
            "distance": round(s.distance),
            "muffle": round(s.muffle),
            "blocked": s.blocked,
            "voice": s.voice,
            "priority": s.def.priority,
        })
    }

    fn listener_json(&self) -> Value {
        match self.heard {
            Some((slot, camera, at)) => json!({
                "id": self.names.get(&slot),
                "from": if camera { "camera" } else { "audio.listener" },
                "position": [round(at.x), round(at.y), round(at.z)],
            }),
            None => Value::Null,
        }
    }

    fn summary(&self) -> Value {
        let mut voices: Vec<(u8, usize)> = self
            .sources
            .iter()
            .enumerate()
            .filter_map(|(i, s)| Some((s.voice?, i)))
            .collect();
        voices.sort_unstable();
        let voiced = voices.len();
        let mut out = json!({
            "sources": self.sources.len(),
            "playing": self.sources.iter().filter(|s| s.playing).count(),
            "audible": self.audible,
            "voiced": voiced,
            "virtual": self.audible.saturating_sub(voiced),
            "culled": self.culled,
            "max_voices": MAX_VOICES,
            "streams": self.sources.iter().filter(|s| s.voice.is_some() && self.clips[s.clip].stream).count(),
            "max_streams": MAX_STREAMS,
            "steals": self.steals,
            "finished": self.finished,
            "starts": self.starts,
            "shots": self.shot_serial,
            "shots_dropped": self.shots_dropped,
            "listener": self.listener_json(),
            "room": self.room_zone.map(|z| json!({"zone": self.names.get(&self.zones[z].slot),
                "seconds": round(self.room.seconds), "level": round(self.room.level), "damping": round(self.room.damping)})),
            "zones": self.zones.len(),
            "voices": voices.iter().map(|&(v, i)| {
                let s = &self.sources[i];
                json!({"voice": v, "id": self.ids[i], "clip": self.clips[s.clip].name,
                    "gain": round(s.gain), "left": round(s.left), "right": round(s.right),
                    "pan": round(s.pan), "distance": round(s.distance), "muffle": round(s.muffle)})
            }).collect::<Vec<_>>(),
            "clips": {"count": self.table.len(), "bytes": self.table.bytes(), "cache_bytes": clip_cache_bytes(),
                "files": self.clips.iter().filter_map(|c| {
                    let f = c.file.as_ref()?;
                    Some(json!({"clip": c.name, "path": f.path, "format": f.format, "channels": f.channels,
                        "rate": f.rate, "quality": f.quality, "seconds": round(f.seconds), "bytes": f.bytes,
                        "decode_ms": (f.decode_ms * 1000.0).round() / 1000.0}))
                }).collect::<Vec<_>>()},
            "halted": self.halted,
        });
        if self.heard.is_none() && self.sources.iter().any(|s| s.def.spatial) {
            out["listener_note"] =
                json!("no active audio.listener or camera: spatial sources are silent");
        }
        out
    }

    fn start(&mut self, i: usize) {
        let s = &mut self.sources[i];
        s.playing = true;
        s.time = 0.0;
        s.token = next_token();
        s.from = 0.0;
        s.fresh = true;
        self.starts += 1;
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct SavedSource {
    id: String,
    playing: bool,
    time: f64,
    from: f64,
    fresh: bool,
    voice: Option<u8>,
    selected: bool,
    gain: f32,
    pan: f32,
    left: f32,
    right: f32,
    distance: f32,
    #[serde(default)]
    blocked: bool,
    #[serde(default)]
    muffle: f32,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct SavedSpatialAudio {
    sources: Vec<SavedSource>,
    heard: Option<(usize, bool, Vec3)>,
    audible: usize,
    culled: usize,
    steals: u64,
    finished: u64,
    starts: u64,
    halted: Option<String>,
    shots: std::collections::VecDeque<(u64, VoiceParams)>,
    shot_serial: u64,
    shots_dropped: u64,
    #[serde(default)]
    sight_next: usize,
}

impl AudioSpatialSystem {
    /// Places the zones and finds the one whose echo a listener at `at` hears.
    fn enter_zones(&mut self, state: &RuntimeState, at: Option<Vec3>) {
        for z in &mut self.zones {
            z.inverse = state.compiled.enabled[z.slot].then(|| {
                let m = crate::trigger::world_matrix(state, z.slot);
                let (_, rotation, position) = m.to_scale_rotation_translation();
                Mat4::from_rotation_translation(rotation, position).inverse()
            });
            z.heard = at.is_some_and(|p| z.contains(p));
        }
        let zones = self.zones.iter().enumerate();
        self.room_zone = zones
            .filter(|(_, z)| z.heard && z.def.reverb.is_some())
            .min_by(|(_, a), (_, b)| {
                let by_size = || a.volume().total_cmp(&b.volume());
                b.def.priority.cmp(&a.def.priority).then_with(by_size)
            })
            .map(|(i, _)| i);
        let reverb = self.room_zone.and_then(|z| self.zones[z].def.reverb);
        self.room = reverb.map_or(Room::default(), |r| Room {
            seconds: r.seconds,
            level: r.level,
            damping: r.damping,
        });
    }

    /// Muffles the voiced sources: walls of zones with only one of the two inside, and what
    /// stands in between.
    fn muffle_voices(&mut self, state: &RuntimeState, listener: Option<(usize, Vec3)>) {
        let Some((ear, at)) = listener else { return };
        if let Some(sight) = &mut self.sight {
            sight.place(state);
        }
        let mut tests = SIGHT_TESTS;
        let first = self.sight_next;
        for k in 0..MAX_VOICES {
            let voice = (first + k) % MAX_VOICES;
            let Some(i) = self.voices[voice] else {
                continue;
            };
            let s = &mut self.sources[i as usize];
            if !s.def.spatial {
                continue;
            }
            // Not sounding before this step (a free voice has token 0): nothing to move from.
            let begins = self.params[voice].token != s.token;
            let from = crate::trigger::pivot(state, s.slot);
            if let Some(sight) = self.sight.as_mut().filter(|_| s.def.occlusion > 0.0) {
                if begins || tests > 0 {
                    if !begins {
                        tests -= 1;
                        self.sight_next = (voice + 1) % MAX_VOICES;
                    }
                    let way = from - at;
                    s.blocked = sight.blocker(state, (at, way), [ear, s.slot]).is_some();
                }
            }
            let mut open = if s.blocked {
                1.0 - s.def.occlusion
            } else {
                1.0
            };
            for z in self.zones.iter().filter(|z| z.def.walls > 0.0) {
                if z.contains(from) != z.heard {
                    open *= 1.0 - z.def.walls;
                }
            }
            let wanted = 1.0 - open;
            let most = if begins {
                1.0
            } else {
                FIXED_DT / MUFFLE_SECONDS
            };
            s.muffle += (wanted - s.muffle).clamp(-most, most);
            let (gain, cutoff) = muffled(s.muffle);
            s.gain *= gain;
            s.left *= gain;
            s.right *= gain;
            s.cutoff = cutoff;
        }
    }

    pub(crate) fn restored_shots_through(&self) -> u64 {
        self.restored_shots_through
    }
}

impl RuntimeSystem for AudioSpatialSystem {
    fn checkpoint_supported(&self) -> bool {
        true
    }
    /// 2: how muffled each source is, and `flat` and `cutoff` of the voices.
    fn state_version(&self) -> u32 {
        2
    }
    fn migrate_state(&self, version: u32, saved: &Value) -> Result<Value> {
        ensure!(version == 1, "saved state version {version} cannot be read");
        // What version 2 added is what version 1 did: nothing muffled.
        Ok(saved.clone())
    }
    fn save_state(&self, state: &RuntimeState) -> Option<Result<Value>> {
        Some((|| {
            ensure!(!self.slots.pending(state), "spatial audio scan is pending");
            let sources = self
                .sources
                .iter()
                .zip(&self.ids)
                .map(|(s, id)| SavedSource {
                    id: id.clone(),
                    playing: s.playing,
                    time: s.time,
                    from: s.from,
                    fresh: s.fresh,
                    voice: s.voice,
                    selected: s.selected,
                    gain: s.gain,
                    pan: s.pan,
                    left: s.left,
                    right: s.right,
                    distance: s.distance,
                    blocked: s.blocked,
                    muffle: s.muffle,
                })
                .collect();
            Ok(serde_json::to_value(SavedSpatialAudio {
                sources,
                heard: self.heard,
                audible: self.audible,
                culled: self.culled,
                steals: self.steals,
                finished: self.finished,
                starts: self.starts,
                halted: self.halted.clone(),
                shots: self.shots.clone(),
                shot_serial: self.shot_serial,
                shots_dropped: self.shots_dropped,
                sight_next: self.sight_next,
            })?)
        })())
    }
    fn load_state(&mut self, _: &mut RuntimeState, value: &Value) -> Result<()> {
        let saved: SavedSpatialAudio = serde_json::from_value(value.clone())?;
        ensure!(
            saved.sources.iter().map(|s| &s.id).eq(&self.ids)
                && saved.audible <= self.sources.len()
                && saved.culled <= self.sources.len()
                && saved.heard.is_none_or(|(slot, camera, at)| at.is_finite()
                    && if camera {
                        self.cameras.contains(&slot)
                    } else {
                        self.listener == Some(slot)
                    }),
            "invalid checkpoint spatial audio layout"
        );
        ensure!(
            saved.shots.len() <= SHOTS
                && saved.shots.iter().all(|(serial, voice)| {
                    *serial > 0
                        && *serial <= saved.shot_serial
                        && self.clips.iter().any(|c| c.hash == voice.clip)
                        && [voice.offset, voice.pitch, voice.left, voice.right]
                            .into_iter()
                            .all(f32::is_finite)
                })
                && saved
                    .shots
                    .iter()
                    .zip(saved.shots.iter().skip(1))
                    .all(|(a, b)| a.0.checked_add(1) == Some(b.0)),
            "invalid checkpoint spatial audio shots"
        );
        for (i, (s, playback)) in self.sources.iter_mut().zip(saved.sources).enumerate() {
            let clip = &self.clips[s.clip];
            // Checkpoints from before the 64-bit position hold a length rounded to f32.
            let inside = |t: f64| (0.0..=clip.seconds + 1e-4).contains(&t);
            ensure!(
                inside(playback.time)
                    && inside(playback.from)
                    && [
                        playback.gain,
                        playback.pan,
                        playback.left,
                        playback.right,
                        playback.distance
                    ]
                    .into_iter()
                    .all(f32::is_finite)
                    && (0.0..=1.0).contains(&playback.muffle),
                "invalid checkpoint audio source {}",
                playback.id
            );
            s.playing = playback.playing;
            s.time = playback.time.min(clip.seconds);
            s.from = playback.from.min(clip.seconds);
            s.fresh = playback.fresh;
            s.voice = playback.voice;
            s.selected = playback.selected;
            s.gain = playback.gain;
            s.pan = playback.pan;
            s.left = playback.left;
            s.right = playback.right;
            s.distance = playback.distance;
            s.blocked = playback.blocked;
            s.muffle = playback.muffle;
            s.cutoff = muffled(s.muffle).1;
            // The audio thread starts restored voices at the current cursor with new tokens.
            s.token = next_token();
            s.from = s.time;
            if let Some(voice) = s.voice {
                let voice = usize::from(voice);
                ensure!(
                    voice < MAX_VOICES && self.voices[voice].is_none(),
                    "invalid checkpoint audio voice {voice}"
                );
                self.voices[voice] = Some(i as u32);
                self.params[voice] = VoiceParams {
                    clip: clip.hash,
                    token: s.token,
                    offset: s.time as f32,
                    pitch: s.def.pitch,
                    left: s.left,
                    right: s.right,
                    looping: s.def.looping,
                    music: s.def.bus == axiom_core::audio::AudioBus::Music,
                    flat: !s.def.spatial,
                    cutoff: s.cutoff,
                };
            }
        }
        self.sight_next = saved.sight_next % MAX_VOICES;
        self.heard = saved.heard;
        self.audible = saved.audible;
        self.culled = saved.culled;
        self.steals = saved.steals;
        self.finished = saved.finished;
        self.starts = saved.starts;
        self.halted = saved.halted;
        self.shots = saved.shots;
        self.shot_serial = saved.shot_serial;
        self.shots_dropped = saved.shots_dropped;
        self.restored_shots_through = saved.shot_serial;
        Ok(())
    }
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn step(&mut self, state: &mut RuntimeState, _input: &ActionMap) {
        if self.halted.is_some() {
            return;
        }
        if let Some(e) = self
            .slots
            .first_spawned(state, |e| {
                e.audio_source.is_some() || e.audio_listener.is_some() || e.audio_zone.is_some()
            })
            .map(|slot| &state.compiled.entities[slot])
        {
            self.halted = Some(format!(
                "runtime-spawned entity {} has an audio component; spawned audio is not supported (author it instead)",
                e.id
            ));
            self.params = [VoiceParams::default(); MAX_VOICES];
            self.room = Room::default();
            self.voices = [None; MAX_VOICES];
            for s in &mut self.sources {
                s.voice = None;
            }
            return;
        }
        let compiled = &state.compiled;
        let authored = self
            .listener
            .filter(|&s| compiled.enabled[s])
            .map(|s| (s, false));
        let heard = authored.or_else(|| {
            self.cameras
                .iter()
                .find(|&&s| {
                    compiled.enabled[s]
                        && compiled.entities[s]
                            .camera
                            .as_ref()
                            .is_some_and(|c| c.active)
                        && state
                            .contexts
                            .as_ref()
                            .is_none_or(|c| c.camera(&compiled.entities[s].id))
                })
                .map(|&s| (s, true))
        });
        let pose = heard.map(|(slot, camera)| {
            let m = crate::trigger::world_matrix(state, slot);
            let (_, rotation, position) = m.to_scale_rotation_translation();
            let plus_z = !camera && self.listener_def.forward == ListenerForward::PlusZ;
            let (right, forward) = if plus_z {
                (rotation * Vec3::NEG_X, rotation * Vec3::Z)
            } else {
                (rotation * Vec3::X, rotation * Vec3::NEG_Z)
            };
            (slot, camera, position, right, forward)
        });
        self.heard = pose.map(|(slot, camera, at, _, _)| (slot, camera, at));
        self.enter_zones(state, pose.map(|p| p.2));
        let master = match pose {
            Some((_, false, ..)) => self.listener_def.volume,
            _ => 1.0,
        };
        self.order.clear();
        self.culled = 0;
        for (i, s) in self.sources.iter_mut().enumerate() {
            s.selected = false;
            let here = s.def.enabled && compiled.enabled[s.slot];
            if s.playing && here && std::mem::take(&mut s.fresh) {
                // Started since the last step: publish the clip start first.
            } else if s.playing && here {
                let length = self.clips[s.clip].seconds;
                s.time += f64::from(FIXED_DT * s.def.pitch);
                if s.time >= length {
                    if s.def.looping {
                        s.time %= length;
                    } else {
                        // A short one-shot that held a voice: hand its whole start to the
                        // output (this frame's voice block may never have held it).
                        if s.voice.is_some() && length <= f64::from(SHOT_SECONDS * s.def.pitch) {
                            if self.shots.len() == SHOTS {
                                self.shots.pop_front();
                                self.shots_dropped += 1;
                            }
                            self.shot_serial += 1;
                            self.shots.push_back((
                                self.shot_serial,
                                VoiceParams {
                                    clip: self.clips[s.clip].hash,
                                    token: s.token,
                                    offset: s.from as f32,
                                    pitch: s.def.pitch,
                                    left: s.left,
                                    right: s.right,
                                    looping: false,
                                    music: s.def.bus == axiom_core::audio::AudioBus::Music,
                                    flat: !s.def.spatial,
                                    cutoff: s.cutoff,
                                },
                            ));
                        }
                        s.playing = false;
                        s.time = length;
                        self.finished += 1;
                    }
                }
            }
            (s.gain, s.pan, s.distance) = (0.0, 0.0, 0.0);
            if s.playing && here {
                if !s.def.spatial {
                    s.gain = s.def.volume * master;
                } else if let Some((_, _, at, right, forward)) = pose {
                    let rel = crate::trigger::pivot(state, s.slot) - at;
                    s.distance = rel.length();
                    s.gain = s.def.volume
                        * master
                        * attenuation(
                            s.def.rolloff,
                            s.def.min_distance,
                            s.def.max_distance,
                            s.distance,
                        );
                    s.pan = pan(rel.dot(right), rel.dot(forward), s.def.min_distance);
                }
                if s.gain > MIN_AUDIBLE {
                    self.order.push(i as u32);
                } else {
                    self.culled += 1;
                }
            }
            let (l, r) = pan_gains(s.pan);
            (s.left, s.right) = (s.gain * l, s.gain * r);
        }
        self.audible = self.order.len();
        let sources = &self.sources;
        self.order.sort_unstable_by(|&a, &b| {
            let (x, y) = (&sources[a as usize], &sources[b as usize]);
            y.def
                .priority
                .cmp(&x.def.priority)
                .then(x.distance.total_cmp(&y.distance))
                .then(a.cmp(&b))
        });
        for &i in self.order.iter().take(MAX_VOICES) {
            self.sources[i as usize].selected = true;
        }
        // Voices whose source lost its place are freed first (a steal when it is still audible),
        // then newly selected sources take the free voices in rank order.
        for (v, slot) in self.voices.iter_mut().enumerate() {
            if let Some(i) = *slot {
                let s = &mut self.sources[i as usize];
                if !s.selected {
                    if s.playing && s.gain > MIN_AUDIBLE {
                        self.steals += 1;
                    }
                    s.voice = None;
                    *slot = None;
                    self.params[v] = VoiceParams::default();
                }
            }
        }
        let mut free = 0;
        for &i in self.order.iter().take(MAX_VOICES) {
            let s = &mut self.sources[i as usize];
            if s.voice.is_none() {
                while self.voices[free].is_some() {
                    free += 1;
                }
                self.voices[free] = Some(i);
                s.voice = Some(free as u8);
            }
        }
        self.muffle_voices(state, pose.map(|p| (p.0, p.2)));
        for (v, slot) in self.voices.iter().enumerate() {
            let Some(i) = *slot else { continue };
            let s = &self.sources[i as usize];
            self.params[v] = VoiceParams {
                clip: self.clips[s.clip].hash,
                token: s.token,
                offset: s.time as f32,
                pitch: s.def.pitch,
                left: s.left,
                right: s.right,
                looping: s.def.looping,
                music: s.def.bus == axiom_core::audio::AudioBus::Music,
                flat: !s.def.spatial,
                cutoff: s.cutoff,
            };
        }
    }
    fn transfer(
        &mut self,
        old: &dyn RuntimeSystem,
        _previous: &RuntimeState,
        _next: &mut RuntimeState,
    ) -> Result<()> {
        // Hot reload keeps a source's playback (playing, time, voice token: the audio thread
        // continues without a restart) when its entity ID, clip content, loop and enabled flags
        // are unchanged; otherwise it starts over as authored (autoplay plays from 0).
        let Some(old) = old.as_any().downcast_ref::<Self>() else {
            return Ok(());
        };
        let previous: BTreeMap<&str, usize> = old
            .ids
            .iter()
            .enumerate()
            .map(|(i, id)| (id.as_str(), i))
            .collect();
        for (i, s) in self.sources.iter_mut().enumerate() {
            let Some(&o) = previous.get(self.ids[i].as_str()) else {
                continue;
            };
            let was = &old.sources[o];
            if old.clips[was.clip].hash != self.clips[s.clip].hash
                || was.def.looping != s.def.looping
                || was.def.enabled != s.def.enabled
            {
                continue;
            }
            s.playing = was.playing;
            s.time = was.time;
            s.token = was.token;
            s.from = was.from;
            s.fresh = was.fresh;
            s.blocked = was.blocked;
            s.muffle = was.muffle;
            // Keep the voice slot too, so the audio thread continues the same voice.
            if let Some(v) = was.voice.filter(|&v| self.voices[usize::from(v)].is_none()) {
                s.voice = Some(v);
                self.voices[usize::from(v)] = Some(i as u32);
                // It goes on from as muffled as it is, like a voice of the step before.
                self.params[usize::from(v)] = old.params[usize::from(v)];
            }
        }
        self.room = old.room;
        self.steals = old.steals;
        self.finished = old.finished;
        self.starts = old.starts;
        // The output's shot cursor follows this stream across hot reloads.
        self.shots.clone_from(&old.shots);
        self.shot_serial = old.shot_serial;
        self.shots_dropped = old.shots_dropped;
        self.stream = old.stream;
        self.restored_shots_through = old.restored_shots_through;
        Ok(())
    }
    fn command(
        &mut self,
        _state: &mut RuntimeState,
        capability: &str,
        action: &str,
        args: &Value,
    ) -> Option<Result<Value>> {
        if capability != "audio" {
            return None;
        }
        Some((|| {
            if action == "summary" {
                return Ok(self.summary());
            }
            let i = self.find(args)?;
            match action {
                "inspect" => return Ok(self.source_json(i)),
                "play" => {
                    if let Some(reason) = &self.halted {
                        bail!("audio.spatial is halted: {reason}");
                    }
                    ensure!(
                        self.sources[i].def.enabled,
                        "{} has a disabled audio.source (enabled false)",
                        self.ids[i]
                    );
                    let restart = args.get("restart").and_then(Value::as_bool) == Some(true);
                    if restart || !self.sources[i].playing {
                        self.start(i);
                    }
                }
                "stop" => {
                    let s = &mut self.sources[i];
                    s.playing = false;
                    s.time = 0.0;
                }
                other => bail!("unknown audio action {other}"),
            }
            Ok(self.source_json(i))
        })())
    }
    fn metrics(&self) -> BTreeMap<String, Value> {
        BTreeMap::from([("audio".into(), self.summary())])
    }
}

fn id_arg(v: &Value) -> Result<()> {
    ensure!(
        v.get("id").and_then(Value::as_str).is_some(),
        "needs {{\"id\":\"entity with audio.source\"}}"
    );
    Ok(())
}

pub fn register(r: &mut RuntimeRegistry) {
    let entity = "entity ID with audio.source";
    r.authoring.action(
        "audio.play",
        "audio",
        json!({"id":entity,"restart":"optional bool: start from 0 even if playing","effect":"starts the source (one-shot: plays to the clip end, then stops); already playing: unchanged unless restart"}),
        |v| {
            id_arg(v)?;
            ensure!(
                v.get("restart").is_none_or(Value::is_boolean),
                "restart must be a bool"
            );
            Ok(())
        },
    );
    r.authoring.action(
        "audio.stop",
        "audio",
        json!({"id":entity,"effect":"stops and rewinds to 0; its voice is released next step"}),
        id_arg,
    );
    r.authoring.action(
        "audio.inspect",
        "audio",
        json!({"id":entity,"result":"clip, playing, time, length, loop, gain, left, right, pan, distance, voice (null = no voice)"}),
        id_arg,
    );
    r.authoring.action(
        "audio.summary",
        "audio",
        json!({"result":"the observe `audio` section: listener, counts, voices"}),
        |_| Ok(()),
    );
    r.authoring.package_resolvers.push(resolve_files);
    r.factories.insert("audio.spatial".into(), |state| {
        Ok(Box::new(AudioSpatialSystem::new(state)?))
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Cost of the file check per cached build of one 5.8 MB file (`cargo test -p
    /// axiom-runtime --lib measure_file_check -- --ignored --nocapture`): metadata only (round 1,
    /// no content check), read + SipHash fingerprint (now), read + SHA-256 (before round 1).
    /// Medians of 9 runs; the file is in the OS cache after the first read.
    #[test]
    #[ignore]
    fn measure_file_check() {
        let dir = std::env::temp_dir().join(format!("axiom-audio-measure-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("big.wav");
        let samples: Vec<f32> = (0..2_880_000)
            .map(|i| (i as f32 * 0.01).sin() * 0.5)
            .collect();
        std::fs::write(
            &path,
            crate::audio_file::encode_wav(&samples, 2, 44_100, 16, false),
        )
        .unwrap();
        let file = ClipFile {
            path: path.to_string_lossy().into_owned(),
            gain: 1.0,
            quality: FileQuality::Compact,
        };
        let median = |f: &dyn Fn()| {
            let mut t: Vec<f64> = (0..9)
                .map(|_| {
                    let s = std::time::Instant::now();
                    f();
                    s.elapsed().as_secs_f64() * 1000.0
                })
                .collect();
            t.sort_by(f64::total_cmp);
            t[4]
        };
        let stamp = median(&|| {
            file_stamp(&file).unwrap();
        });
        let read = median(&|| {
            file_bytes(&file).unwrap();
        });
        let print = median(&|| {
            fingerprint(&file_bytes(&file).unwrap());
        });
        let sha = median(&|| {
            file_text(&file, &file_bytes(&file).unwrap());
        });
        eprintln!(
            "file check of {} bytes ({}): stamp {stamp:.3} ms, read {read:.2} ms, read+fingerprint {print:.2} ms, read+sha256 {sha:.2} ms",
            std::fs::metadata(&path).unwrap().len(),
            if cfg!(debug_assertions) { "debug" } else { "release" }
        );
        let _ = std::fs::remove_dir_all(dir);
    }
}
