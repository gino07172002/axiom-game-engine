//! File-backed audio clips: WAV (PCM 8/16/24/32-bit integer or 32-bit float) and Ogg Vorbis
//! decoded to 16-bit PCM: once and whole ([`decode`]: mono at [`SAMPLE_RATE`], or the file's
//! own channels and rate), or packet by packet while the clip plays ([`StreamReader`]).
//!
//! Whole decoding streams sample by sample through a downmix (channel average) and a resampler,
//! so the only buffer that grows is the output, whose size is bounded before it is allocated
//! (WAV: from the header; Vorbis: checked per packet). Budgets are explicit errors, never a
//! silent truncation: at most [`MAX_FILE_BYTES`] encoded and [`MAX_FILE_SECONDS`] decoded
//! ([`MAX_STREAM_SECONDS`] for a stream).
use anyhow::{bail, ensure, Context, Result};
use axiom_core::audio::{
    MAX_FILE_BYTES, MAX_FILE_SECONDS, MAX_STREAM_SECONDS, MIN_STREAM_SECONDS, OUTPUT_RATE,
    SAMPLE_RATE,
};
use std::{ops::Range, sync::Arc};

/// Source sample rates accepted (both containers).
const MIN_RATE: u32 = 8_000;
const MAX_RATE: u32 = 192_000;

/// 16-bit PCM plus what the file held.
#[derive(Debug)]
pub struct Decoded {
    /// Interleaved when `pcm_channels` is 2.
    pub pcm: Vec<i16>,
    pub pcm_channels: u16,
    pub pcm_rate: u32,
    pub format: &'static str,
    pub channels: u16,
    pub rate: u32,
    /// Duration of the source (frames / rate).
    pub seconds: f64,
}

/// Whether `bytes` are an Ogg file (else WAV), by the magic bytes.
fn is_ogg(bytes: &[u8]) -> Result<bool> {
    ensure!(
        bytes.len() as u64 <= MAX_FILE_BYTES,
        "audio file is {} bytes (budget {MAX_FILE_BYTES})",
        bytes.len()
    );
    if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WAVE" {
        Ok(false)
    } else if bytes.starts_with(b"OggS") {
        Ok(true)
    } else {
        bail!("not a WAV (RIFF/WAVE) or Ogg Vorbis file")
    }
}

/// The Vorbis decoder is third-party code fed untrusted bytes: a panic in it becomes an error
/// for this file instead of taking the thread down.
fn guarded<T>(f: impl FnOnce() -> Result<T>) -> Result<T> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(f))
        .unwrap_or_else(|_| bail!("Ogg Vorbis decoder failed on this file"))
}

/// Decodes `bytes` whole, scaling by `gain`: to mono at [`SAMPLE_RATE`], or with `full` to the
/// file's channels and rate (at most [`OUTPUT_RATE`]).
pub fn decode(bytes: &[u8], gain: f32, full: bool) -> Result<Decoded> {
    if is_ogg(bytes)? {
        guarded(|| decode_ogg(bytes, gain, full))
    } else {
        decode_wav(bytes, gain, full)
    }
}

fn check_format(channels: u16, rate: u32) -> Result<()> {
    ensure!(
        (1..=2).contains(&channels),
        "{channels} channels: only mono and stereo files are supported"
    );
    ensure!(
        (MIN_RATE..=MAX_RATE).contains(&rate),
        "sample rate {rate} Hz is outside {MIN_RATE}..{MAX_RATE}"
    );
    Ok(())
}

fn too_long(frames: u64, rate: u32) -> anyhow::Error {
    anyhow::anyhow!(
        "audio file is {:.1} s long (budget {MAX_FILE_SECONDS} s; quality \"stream\" takes {MAX_STREAM_SECONDS} s)",
        frames as f64 / f64::from(rate)
    )
}

/// Output samples a source of `frames` frames at `rate` becomes at `to` (the resampler's count).
fn output_len(frames: u64, rate: u32, to: u32) -> usize {
    if frames == 0 {
        return 0;
    }
    ((frames - 1) * u64::from(to) / u64::from(rate) + 1) as usize
}

fn to_i16(x: f32) -> i16 {
    (x * 32767.0).round().clamp(-32768.0, 32767.0) as i16
}

/// Where decoded frames go: one resampler for the mono mix, or one per channel.
struct Sink {
    left: Resampler,
    right: Option<Resampler>,
    rate: u32,
}

impl Sink {
    /// For a source of `channels` at `rate` with room for `frames` frames.
    fn new(channels: u16, rate: u32, frames: u64, gain: f32, full: bool) -> Self {
        let to = if full {
            rate.min(OUTPUT_RATE)
        } else {
            SAMPLE_RATE
        };
        let one = || Resampler::new(rate, to, gain, output_len(frames, rate, to));
        Self {
            left: one(),
            right: (full && channels == 2).then(one),
            rate: to,
        }
    }
    /// One source frame (`r` = `l` for a mono file).
    fn push(&mut self, l: f32, r: f32) {
        match &mut self.right {
            Some(right) => {
                self.left.push(l);
                right.push(r);
            }
            None => self.left.push((l + r) * 0.5),
        }
    }
    fn finish(self, format: &'static str, channels: u16, rate: u32, frames: u64) -> Decoded {
        let (pcm, pcm_channels) = match self.right {
            Some(right) => (
                self.left
                    .out
                    .iter()
                    .zip(&right.out)
                    .flat_map(|(l, r)| [*l, *r])
                    .collect(),
                2,
            ),
            None => (self.left.out, 1),
        };
        Decoded {
            pcm,
            pcm_channels,
            pcm_rate: self.rate,
            format,
            channels,
            rate,
            seconds: frames as f64 / f64::from(rate),
        }
    }
}

/// Streaming mono resampler: a moving average over `ratio` input samples
/// (anti-aliasing when downsampling) followed by linear interpolation.
struct Resampler {
    /// Input samples per output sample.
    step: f64,
    /// Input position of the next output sample.
    next: f64,
    /// Input samples seen.
    count: u64,
    previous: f32,
    window: [f32; 32],
    width: usize,
    sum: f32,
    gain: f32,
    out: Vec<i16>,
}

impl Resampler {
    fn new(rate: u32, to: u32, gain: f32, capacity: usize) -> Self {
        let step = f64::from(rate) / f64::from(to);
        Self {
            step,
            next: 0.0,
            count: 0,
            previous: 0.0,
            window: [0.0; 32],
            width: (step.round() as usize).clamp(1, 32),
            sum: 0.0,
            gain,
            out: Vec::with_capacity(capacity),
        }
    }

    fn push(&mut self, x: f32) {
        let k = (self.count % self.width as u64) as usize;
        self.sum += x - self.window[k];
        self.window[k] = x;
        let filled = (self.count + 1).min(self.width as u64) as f32;
        let current = self.sum / filled;
        let at = self.count as f64;
        while self.next <= at {
            let frac = (self.next - (at - 1.0)).clamp(0.0, 1.0) as f32;
            let y = if self.count == 0 {
                current
            } else {
                self.previous + (current - self.previous) * frac
            };
            self.out.push(to_i16(y * self.gain));
            self.next = self.out.len() as f64 * self.step;
        }
        self.previous = current;
        self.count += 1;
    }
}

fn u16_at(b: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([b[at], b[at + 1]])
}
fn u32_at(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

#[derive(Clone, Copy, PartialEq)]
enum Sample {
    U8,
    I16,
    I24,
    I32,
    F32,
}

impl Sample {
    fn read(self, s: &[u8]) -> f32 {
        match self {
            Self::U8 => (f32::from(s[0]) - 128.0) / 128.0,
            Self::I16 => f32::from(i16::from_le_bytes([s[0], s[1]])) / 32768.0,
            Self::I24 => (i32::from_le_bytes([0, s[0], s[1], s[2]]) >> 8) as f32 / 8_388_608.0,
            Self::I32 => i32::from_le_bytes([s[0], s[1], s[2], s[3]]) as f32 / 2_147_483_648.0,
            Self::F32 => {
                let v = f32::from_le_bytes([s[0], s[1], s[2], s[3]]);
                if v.is_finite() {
                    v.clamp(-1.0, 1.0)
                } else {
                    0.0
                }
            }
        }
    }
}

/// The layout of a WAV file's sound.
struct Wav {
    sample: Sample,
    channels: u16,
    rate: u32,
    /// Bytes of one frame.
    align: usize,
    /// Whole frames only.
    data: Range<usize>,
}

impl Wav {
    fn frames(&self) -> u64 {
        (self.data.len() / self.align) as u64
    }
    /// Left and right of one frame (`align` bytes).
    fn frame(&self, bytes: &[u8]) -> (f32, f32) {
        let width = self.align / usize::from(self.channels);
        let l = self.sample.read(&bytes[..width]);
        let r = if self.channels == 2 {
            self.sample.read(&bytes[width..])
        } else {
            l
        };
        (l, r)
    }
}

fn parse_wav(bytes: &[u8]) -> Result<Wav> {
    let mut at = 12;
    let mut format: Option<(Sample, u16, u32, usize)> = None;
    let mut data: Option<Range<usize>> = None;
    while at + 8 <= bytes.len() && data.is_none() {
        let id = &bytes[at..at + 4];
        let size = u32_at(bytes, at + 4) as usize;
        let body = at + 8;
        ensure!(
            size <= bytes.len() - body,
            "WAV chunk {} is truncated ({size} bytes declared, {} present)",
            String::from_utf8_lossy(id),
            bytes.len() - body
        );
        let chunk = &bytes[body..body + size];
        match id {
            b"fmt " => {
                ensure!(chunk.len() >= 16, "WAV fmt chunk is too short");
                let mut tag = u16_at(chunk, 0);
                let channels = u16_at(chunk, 2);
                let rate = u32_at(chunk, 4);
                let align = u16_at(chunk, 12) as usize;
                let bits = u16_at(chunk, 14);
                if tag == 0xFFFE {
                    // WAVE_FORMAT_EXTENSIBLE: the sub-format GUID starts with the real tag.
                    ensure!(chunk.len() >= 26, "WAV extensible fmt chunk is too short");
                    tag = u16_at(chunk, 24);
                }
                let sample = match (tag, bits) {
                    (1, 8) => Sample::U8,
                    (1, 16) => Sample::I16,
                    (1, 24) => Sample::I24,
                    (1, 32) => Sample::I32,
                    (3, 32) => Sample::F32,
                    (1 | 3, _) => bail!("WAV with {bits}-bit samples is not supported (8, 16, 24, 32-bit PCM or 32-bit float)"),
                    _ => bail!("WAV format tag {tag} is not supported (PCM or IEEE float only)"),
                };
                check_format(channels, rate)?;
                ensure!(
                    align == usize::from(channels) * usize::from(bits / 8),
                    "WAV block align {align} does not match {channels} x {bits}-bit samples"
                );
                format = Some((sample, channels, rate, align));
            }
            b"data" => data = Some(body..body + size),
            _ => {}
        }
        // Chunks are padded to an even size.
        at = body + size + (size & 1);
    }
    let (sample, channels, rate, align) = format.context("WAV has no fmt chunk")?;
    let data = data.context("WAV has no data chunk")?;
    let frames = data.len() / align;
    ensure!(frames > 0, "WAV data chunk holds no samples");
    Ok(Wav {
        sample,
        channels,
        rate,
        align,
        data: data.start..data.start + frames * align,
    })
}

fn decode_wav(bytes: &[u8], gain: f32, full: bool) -> Result<Decoded> {
    let wav = parse_wav(bytes)?;
    let (frames, rate) = (wav.frames(), wav.rate);
    if frames as f64 / f64::from(rate) > f64::from(MAX_FILE_SECONDS) {
        return Err(too_long(frames, rate));
    }
    let mut sink = Sink::new(wav.channels, rate, frames, gain, full);
    for frame in bytes[wav.data.clone()].chunks_exact(wav.align) {
        let (l, r) = wav.frame(frame);
        sink.push(l, r);
    }
    Ok(sink.finish("wav", wav.channels, rate, frames))
}

type OggReader<T> = lewton::inside_ogg::OggStreamReader<std::io::Cursor<T>>;

/// Opens an Ogg Vorbis file: its reader (at the first sample), channels and rate.
fn open_ogg<T: AsRef<[u8]>>(bytes: T) -> Result<(OggReader<T>, u16, u32)> {
    let reader = OggReader::new(std::io::Cursor::new(bytes))
        .map_err(|e| anyhow::anyhow!("Ogg Vorbis header: {e}"))?;
    let channels = u16::from(reader.ident_hdr.audio_channels);
    let rate = reader.ident_hdr.audio_sample_rate;
    check_format(channels, rate)?;
    Ok((reader, channels, rate))
}

fn decode_ogg(bytes: &[u8], gain: f32, full: bool) -> Result<Decoded> {
    let (mut reader, channels, rate) = open_ogg(bytes)?;
    let limit = (f64::from(MAX_FILE_SECONDS) * f64::from(rate)) as u64;
    // Vorbis keeps no total length in its headers: start with a guess the size of the file
    // allows (~1 s per 16 KiB at low bitrates), bounded by the budget.
    let guess = (bytes.len() as u64 / 16_384 + 1) * u64::from(rate);
    let mut sink = Sink::new(channels, rate, guess.min(limit), gain, full);
    let mut frames = 0u64;
    while let Some(packet) = reader
        .read_dec_packet_itl()
        .map_err(|e| anyhow::anyhow!("Ogg Vorbis data after {frames} frames: {e}"))?
    {
        frames += (packet.len() / usize::from(channels)) as u64;
        if frames > limit {
            return Err(too_long(frames, rate));
        }
        for frame in packet.chunks_exact(usize::from(channels)) {
            let [l, r] = [frame[0], frame[frame.len() - 1]].map(|s| f32::from(s) / 32768.0);
            sink.push(l, r);
        }
    }
    ensure!(frames > 0, "Ogg Vorbis stream holds no samples");
    Ok(sink.finish("ogg", channels, rate, frames))
}

/// A file clip that is decoded while it plays: the encoded file and what it holds.
pub struct StreamSource {
    bytes: Arc<[u8]>,
    gain: f32,
    pub format: &'static str,
    pub channels: u16,
    pub rate: u32,
    /// Length of the sound in frames.
    pub frames: u64,
}

/// Samples of an Ogg Vorbis file: the granule position of its last page, which must end the
/// file and belong to the only stream in it.
fn ogg_frames(bytes: &[u8]) -> Result<u64> {
    let serial = |at: usize| u32_at(bytes, at + 14);
    // A page header is 27 bytes and a table of segment sizes.
    ensure!(bytes.len() >= 27, "Ogg Vorbis file is truncated");
    for at in (0..=bytes.len() - 27).rev() {
        if &bytes[at..at + 5] != b"OggS\0" {
            continue;
        }
        let segments = usize::from(bytes[at + 26]);
        let Some(table) = bytes.get(at + 27..at + 27 + segments) else {
            continue;
        };
        let size = 27 + segments + table.iter().map(|&s| usize::from(s)).sum::<usize>();
        if at + size != bytes.len() {
            continue;
        }
        ensure!(
            serial(at) == serial(0),
            "Ogg file holds more than one stream: only a single Vorbis stream can be streamed"
        );
        let end = u64::from(u32_at(bytes, at + 6)) | (u64::from(u32_at(bytes, at + 10)) << 32);
        ensure!(
            end != 0 && end != u64::MAX,
            "Ogg Vorbis file does not state its length"
        );
        return Ok(end);
    }
    bail!("Ogg Vorbis file is truncated (its last page is not complete)")
}

impl StreamSource {
    /// Reads the headers of `bytes` and its first samples; the rest is decoded while playing.
    pub fn new(bytes: Vec<u8>, gain: f32) -> Result<Self> {
        let (format, channels, rate, frames) = if is_ogg(&bytes)? {
            let (_, channels, rate) = guarded(|| open_ogg(&bytes[..]))?;
            ("ogg", channels, rate, ogg_frames(&bytes)?)
        } else {
            let wav = parse_wav(&bytes)?;
            ("wav", wav.channels, wav.rate, wav.frames())
        };
        ensure!(
            rate <= OUTPUT_RATE,
            "sample rate {rate} Hz: a streamed file has at most {OUTPUT_RATE} Hz"
        );
        let seconds = frames as f64 / f64::from(rate);
        ensure!(
            (f64::from(MIN_STREAM_SECONDS)..=f64::from(MAX_STREAM_SECONDS)).contains(&seconds),
            "audio file is {seconds:.1} s long (a streamed file has {MIN_STREAM_SECONDS}..{MAX_STREAM_SECONDS} s)"
        );
        let source = Self {
            bytes: bytes.into(),
            gain,
            format,
            channels,
            rate,
            frames,
        };
        // The first block of a Vorbis file only primes the decoder.
        let mut first = vec![];
        let mut reader = StreamReader::open(&source, 0)?;
        while first.is_empty() {
            ensure!(reader.read(&mut first)?, "audio file holds no samples");
        }
        Ok(source)
    }
    /// Encoded bytes held.
    pub fn bytes(&self) -> usize {
        self.bytes.len()
    }
    pub fn seconds(&self) -> f64 {
        self.frames as f64 / f64::from(self.rate)
    }
}

enum Container {
    Wav(Wav),
    Ogg(Box<OggReader<Arc<[u8]>>>),
}

/// Decodes a [`StreamSource`] piece by piece from any position.
pub struct StreamReader {
    container: Container,
    bytes: Arc<[u8]>,
    gain: f32,
    channels: usize,
    /// Frame the next `read` begins with.
    position: u64,
    frames: u64,
    /// Decoded while seeking, already cut to begin at `position`.
    ahead: Vec<[i16; 2]>,
}

/// Frames before the wanted position a Vorbis seek aims at: its first block after the seek only
/// primes the overlap, and a block has at most 8192 samples.
const SEEK_MARGIN: u64 = 8_192;
/// Up to here a Vorbis seek decodes from the start: the page search needs the margin and
/// must not land on the header pages.
const SEEK_FROM_START: u64 = 16 * SEEK_MARGIN;
/// Frames of one WAV `read`.
const WAV_FRAMES: usize = 1_024;

impl StreamReader {
    /// A reader whose first frame is `frame` (the end when it is beyond it).
    pub fn open(source: &StreamSource, frame: u64) -> Result<Self> {
        let frame = frame.min(source.frames);
        let bytes = source.bytes.clone();
        let container = if source.format == "ogg" {
            Container::Ogg(Box::new(guarded(|| open_ogg(bytes.clone()))?.0))
        } else {
            Container::Wav(parse_wav(&bytes)?)
        };
        let mut reader = Self {
            container,
            bytes,
            gain: source.gain,
            channels: usize::from(source.channels),
            position: 0,
            frames: source.frames,
            ahead: vec![],
        };
        if matches!(reader.container, Container::Wav(_)) {
            reader.position = frame;
        } else if frame > SEEK_FROM_START && reader.seek(frame) {
        } else if frame > 0 {
            // From the start: exact, and still right where the page search is not.
            reader.container =
                Container::Ogg(Box::new(guarded(|| open_ogg(reader.bytes.clone()))?.0));
            let mut block = vec![];
            while reader.position < frame {
                block.clear();
                ensure!(
                    reader.read(&mut block)?,
                    "Ogg Vorbis file ends before its stated length"
                );
            }
            let over = (reader.position - frame) as usize;
            reader.ahead = block.split_off(block.len() - over);
            reader.position = frame;
        }
        Ok(reader)
    }

    /// Seeks by page: first close to `frame`, then further back when that hit the last page,
    /// which cannot be placed. False when neither worked.
    fn seek(&mut self, frame: u64) -> bool {
        [SEEK_MARGIN, 12 * SEEK_MARGIN]
            .into_iter()
            .any(|back| guarded(|| self.seek_ogg(frame, back)).is_ok())
    }

    /// Jumps to the page `back` frames before `frame` and decodes up to it. A page states the
    /// position of its end only, so the blocks up to the first page end are placed once that
    /// is known.
    fn seek_ogg(&mut self, frame: u64, back: u64) -> Result<()> {
        let Container::Ogg(reader) = &mut self.container else {
            return Ok(());
        };
        let failed = |e| anyhow::anyhow!("Ogg Vorbis seek: {e}");
        reader
            .seek_absgp_pg(frame.saturating_sub(back))
            .map_err(failed)?;
        let mut frames = vec![];
        let start = loop {
            let Some(packet) = reader.read_dec_packet_itl().map_err(failed)? else {
                bail!("Ogg Vorbis seek reached the end");
            };
            append(&packet, self.channels, self.gain, &mut frames);
            if let Some(end) = reader.get_last_absgp() {
                // The last block goes on past the stated end by an unknown length.
                ensure!(end < self.frames, "Ogg Vorbis seek reached the last page");
                break end
                    .checked_sub(frames.len() as u64)
                    .context("Ogg Vorbis position")?;
            }
            ensure!(
                frames.len() as u64 <= 64 * SEEK_MARGIN,
                "Ogg Vorbis seek found no position"
            );
        };
        ensure!(start <= frame, "Ogg Vorbis seek went too far");
        while start + (frames.len() as u64) < frame {
            let Some(packet) = reader.read_dec_packet_itl().map_err(failed)? else {
                bail!("Ogg Vorbis seek reached the end");
            };
            append(&packet, self.channels, self.gain, &mut frames);
        }
        self.ahead = frames.split_off((frame - start) as usize);
        self.position = frame;
        Ok(())
    }

    /// Appends the next piece to `out` (nothing for a block that only primes the decoder);
    /// false at the end of the sound.
    pub fn read(&mut self, out: &mut Vec<[i16; 2]>) -> Result<bool> {
        let left = self.frames - self.position;
        if left == 0 {
            return Ok(false);
        }
        let before = out.len();
        if !self.ahead.is_empty() {
            out.append(&mut self.ahead);
        } else {
            match &mut self.container {
                Container::Wav(wav) => {
                    let at = wav.data.start + self.position as usize * wav.align;
                    let n = WAV_FRAMES.min(left as usize);
                    out.extend(
                        self.bytes[at..at + n * wav.align]
                            .chunks_exact(wav.align)
                            .map(|f| {
                                let (l, r) = wav.frame(f);
                                [to_i16(l * self.gain), to_i16(r * self.gain)]
                            }),
                    );
                }
                Container::Ogg(reader) => {
                    let packet = guarded(|| {
                        reader
                            .read_dec_packet_itl()
                            .map_err(|e| anyhow::anyhow!("Ogg Vorbis data: {e}"))
                    })?;
                    let Some(packet) = packet else {
                        return Ok(false);
                    };
                    append(&packet, self.channels, self.gain, out);
                }
            }
        }
        // Never past the stated length (a last block may hold padding after it).
        out.truncate(before + left.min((out.len() - before) as u64) as usize);
        self.position += (out.len() - before) as u64;
        Ok(true)
    }
}

/// Interleaved samples of `channels` as stereo frames (a mono file on both sides).
fn append(packet: &[i16], channels: usize, gain: f32, out: &mut Vec<[i16; 2]>) {
    out.extend(packet.chunks_exact(channels).map(|f| {
        [f[0], f[channels - 1]].map(|s| {
            if gain == 1.0 {
                s
            } else {
                to_i16(f32::from(s) / 32767.0 * gain)
            }
        })
    }));
}

/// A WAV file of `samples` (interleaved, -1..1) in `bits`-bit PCM (8 / 16 / 24 / 32) or 32-bit
/// float (`float`). Tests and examples generate their sounds with it; no audio file is
/// third-party.
pub fn encode_wav(samples: &[f32], channels: u16, rate: u32, bits: u16, float: bool) -> Vec<u8> {
    let width = usize::from(bits / 8);
    let mut data = Vec::with_capacity(samples.len() * width);
    for &s in samples {
        let s = s.clamp(-1.0, 1.0);
        match (float, bits) {
            (true, _) => data.extend_from_slice(&s.to_le_bytes()),
            (false, 8) => data.push(((s * 127.0).round() + 128.0) as u8),
            (false, 16) => data.extend_from_slice(&((s * 32767.0).round() as i16).to_le_bytes()),
            (false, 24) => {
                data.extend_from_slice(&((s * 8_388_607.0).round() as i32).to_le_bytes()[..3])
            }
            (false, _) => data.extend_from_slice(
                &((f64::from(s) * 2_147_483_647.0).round() as i32).to_le_bytes(),
            ),
        }
    }
    let align = usize::from(channels) * width;
    let mut out = Vec::with_capacity(44 + data.len());
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&((36 + data.len()) as u32).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&(if float { 3u16 } else { 1 }).to_le_bytes());
    out.extend_from_slice(&channels.to_le_bytes());
    out.extend_from_slice(&rate.to_le_bytes());
    out.extend_from_slice(&(rate * align as u32).to_le_bytes());
    out.extend_from_slice(&(align as u16).to_le_bytes());
    out.extend_from_slice(&bits.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&(data.len() as u32).to_le_bytes());
    out.extend_from_slice(&data);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine(frequency: f32, rate: u32, seconds: f32, channels: u16) -> Vec<f32> {
        let n = (rate as f32 * seconds) as usize;
        (0..n)
            .flat_map(|i| {
                let s = 0.5 * (std::f32::consts::TAU * frequency * i as f32 / rate as f32).sin();
                std::iter::repeat_n(s, usize::from(channels))
            })
            .collect()
    }

    /// Upward zero crossings per second of the decoded PCM.
    fn frequency(pcm: &[i16]) -> f32 {
        let ups = pcm.windows(2).filter(|w| w[0] < 0 && w[1] >= 0).count();
        ups as f32 * SAMPLE_RATE as f32 / pcm.len() as f32
    }

    #[test]
    fn every_wav_sample_format_decodes_to_the_same_tone() {
        for (bits, float) in [
            (8, false),
            (16, false),
            (24, false),
            (32, false),
            (32, true),
        ] {
            for channels in [1, 2] {
                let wav = encode_wav(
                    &sine(440.0, 22_050, 0.5, channels),
                    channels,
                    22_050,
                    bits,
                    float,
                );
                let d = decode(&wav, 1.0, false).unwrap();
                assert_eq!((d.format, d.channels, d.rate), ("wav", channels, 22_050));
                assert_eq!(d.pcm.len(), 11_025, "{bits} {float} {channels}");
                assert!((d.seconds - 0.5).abs() < 1e-9);
                let peak = d.pcm.iter().map(|v| v.unsigned_abs()).max().unwrap();
                // 0.5 full scale; 8-bit is coarse.
                assert!(peak.abs_diff(16_384) < 300, "{bits} {float} peak {peak}");
                assert!((frequency(&d.pcm) - 440.0).abs() < 4.0, "{bits} {float}");
            }
        }
    }

    #[test]
    fn resampling_keeps_pitch_and_duration() {
        for rate in [8_000, 11_025, 32_000, 44_100, 48_000, 96_000] {
            let wav = encode_wav(&sine(330.0, rate, 1.0, 2), 2, rate, 16, false);
            let d = decode(&wav, 1.0, false).unwrap();
            assert_eq!(d.rate, rate);
            assert_eq!(d.pcm.len(), output_len(u64::from(rate), rate, SAMPLE_RATE));
            // Upsampling stops at the last source sample (up to ~3 samples short at 8 kHz).
            assert!(d.pcm.len().abs_diff(22_050) <= 3, "{rate}: {}", d.pcm.len());
            assert!(
                (frequency(&d.pcm) - 330.0).abs() < 3.0,
                "{rate}: {}",
                frequency(&d.pcm)
            );
            let peak = d.pcm.iter().map(|v| v.unsigned_abs()).max().unwrap();
            assert!(peak > 15_000 && peak < 16_500, "{rate}: peak {peak}");
        }
        // Gain scales; an opposite-phase stereo pair downmixes to silence.
        let wav = encode_wav(&sine(330.0, 22_050, 0.1, 1), 1, 22_050, 16, false);
        let half = decode(&wav, 0.5, false).unwrap();
        let peak = half.pcm.iter().map(|v| v.unsigned_abs()).max().unwrap();
        assert!(peak.abs_diff(8_192) < 40, "{peak}");
        let mut opposite = sine(330.0, 22_050, 0.1, 2);
        opposite
            .iter_mut()
            .skip(1)
            .step_by(2)
            .for_each(|s| *s = -*s);
        let d = decode(&encode_wav(&opposite, 2, 22_050, 16, false), 1.0, false).unwrap();
        assert!(d.pcm.iter().all(|v| v.unsigned_abs() <= 1));
    }

    fn song() -> Vec<u8> {
        std::fs::read(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../content/audio-lab/sounds/song.ogg"
        ))
        .unwrap()
    }
    fn read_all(mut reader: StreamReader) -> Vec<[i16; 2]> {
        let mut out = vec![];
        while reader.read(&mut out).unwrap() {}
        out
    }

    #[test]
    fn full_quality_keeps_the_channels_and_the_rate() {
        // Left 330 Hz, right 880 Hz.
        let pair = |rate: u32| -> Vec<f32> {
            sine(330.0, rate, 0.5, 1)
                .into_iter()
                .zip(sine(880.0, rate, 0.5, 1))
                .flat_map(|(l, r)| [l, r])
                .collect()
        };
        let side = |d: &Decoded, k: usize| -> f32 {
            let pcm: Vec<i16> = d.pcm.iter().skip(k).step_by(2).copied().collect();
            frequency(&pcm) * d.pcm_rate as f32 / SAMPLE_RATE as f32
        };
        for (rate, kept) in [(44_100, 44_100), (48_000, 48_000), (96_000, 48_000)] {
            let wav = encode_wav(&pair(rate), 2, rate, 16, false);
            let d = decode(&wav, 1.0, true).unwrap();
            assert_eq!((d.pcm_channels, d.pcm_rate, d.rate), (2, kept, rate));
            assert!(d.pcm.len().abs_diff(kept as usize) <= 2, "{}", d.pcm.len());
            assert!((side(&d, 0) - 330.0).abs() < 5.0, "{}", side(&d, 0));
            assert!((side(&d, 1) - 880.0).abs() < 5.0, "{}", side(&d, 1));
        }
        let mono = encode_wav(&sine(330.0, 44_100, 0.5, 1), 1, 44_100, 16, false);
        let d = decode(&mono, 1.0, true).unwrap();
        assert_eq!((d.pcm_channels, d.pcm.len()), (1, 22_050));
    }

    #[test]
    fn a_stream_read_from_any_position_matches_the_whole_file() {
        let n = 3 * 44_100;
        let wav: Vec<f32> = (0..n)
            .flat_map(|i| {
                [
                    (i as f32 * 0.01).sin() * 0.5,
                    (i as f32 * 0.023).sin() * 0.5,
                ]
            })
            .collect();
        let wav = encode_wav(&wav, 2, 44_100, 16, false);
        for (bytes, gain) in [(wav, 0.5), (song(), 1.0), (song(), 0.5)] {
            let whole = decode(&bytes, gain, true).unwrap();
            let source = StreamSource::new(bytes, gain).unwrap();
            assert_eq!((source.channels, source.rate), (whole.channels, whole.rate));
            let all = read_all(StreamReader::open(&source, 0).unwrap());
            assert_eq!(all.len() as u64, source.frames);
            assert_eq!(all.len() * 2, whole.pcm.len());
            for (a, b) in all.iter().flatten().zip(&whole.pcm) {
                assert!(a.abs_diff(*b) <= 2, "{a} {b}");
            }
            // It never goes past the stated length, whatever the blocks hold.
            let shorter = StreamSource {
                frames: source.frames - 100,
                bytes: source.bytes.clone(),
                ..source
            };
            let cut = read_all(StreamReader::open(&shorter, 0).unwrap());
            assert!(cut == all[..all.len() - 100]);
            let end = source.frames;
            for at in [
                1,
                5_000,
                131_072,
                131_073,
                60_001,
                300_007,
                end - 20_000,
                end - 1,
                end,
                end + 9,
            ] {
                let at = at.min(end);
                let rest = read_all(StreamReader::open(&source, at).unwrap());
                assert_eq!(rest.len() as u64, end - at, "from {at}");
                assert!(rest == all[at as usize..], "other samples from {at}");
            }
        }
    }

    /// `open` decodes from the start when a seek fails; this one must not need that.
    #[test]
    fn a_vorbis_seek_lands_on_the_sample() {
        let source = StreamSource::new(song(), 1.0).unwrap();
        let all = read_all(StreamReader::open(&source, 0).unwrap());
        let end = source.frames;
        for at in [140_000, 300_000, 500_001, end - 20_000, end - 1] {
            let mut reader = StreamReader::open(&source, 0).unwrap();
            assert!(reader.seek(at), "{at}");
            assert!(read_all(reader) == all[at as usize..], "{at}");
        }
    }

    #[test]
    fn files_that_cannot_be_streamed_say_why() {
        let err = |b: Vec<u8>| format!("{:#}", StreamSource::new(b, 1.0).err().unwrap());
        let wav = |seconds: usize, rate: u32| {
            encode_wav(&vec![0.0; seconds * rate as usize], 1, rate, 8, false)
        };
        assert!(err(wav(1, 8_000)).contains("1.0 s long"));
        assert!(err(wav(1_801, 8_000)).contains("1801.0 s long"));
        StreamSource::new(wav(1_800, 8_000), 1.0).unwrap();
        assert!(err(wav(2, 96_000)).contains("at most 48000"));
        let song = song();
        assert!(err(song[..song.len() - 9].to_vec()).contains("truncated"));
        let mut two = song.clone();
        two.extend(
            std::fs::read(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../content/audio-lab/sounds/chime.ogg"
            ))
            .unwrap(),
        );
        assert!(err(two).contains("more than one stream"));
        assert!(err(b"OggS\0\x02 garbage that is not vorbis".to_vec()).contains("header"));
    }

    #[test]
    fn corrupt_and_oversized_files_are_errors() {
        let good = encode_wav(&sine(440.0, 22_050, 0.1, 1), 1, 22_050, 16, false);
        let err = |b: &[u8]| format!("{:#}", decode(b, 1.0, false).unwrap_err());
        assert!(err(b"hello world, not audio").contains("not a WAV"));
        assert!(
            err(&good[..good.len() - 10]).contains("truncated"),
            "{}",
            err(&good[..good.len() - 10])
        );
        let mut no_data = good[..36].to_vec();
        no_data[4..8].copy_from_slice(&28u32.to_le_bytes());
        assert!(err(&no_data).contains("no data chunk"));
        let mut adpcm = good.clone();
        adpcm[20] = 2;
        assert!(err(&adpcm).contains("format tag 2"));
        let mut six = good.clone();
        six[22] = 6;
        assert!(err(&six).contains("6 channels"));
        let mut slow = good.clone();
        slow[24..28].copy_from_slice(&100u32.to_le_bytes());
        assert!(err(&slow).contains("sample rate 100"));
        let mut align = good.clone();
        align[32] = 4;
        assert!(err(&align).contains("block align"));
        // 121 s of 8 kHz mono: rejected from the header, before decoding.
        let long = encode_wav(&vec![0.0; 8_000 * 121], 1, 8_000, 8, false);
        assert!(err(&long).contains("budget 120 s"), "{}", err(&long));
        let huge = vec![0u8; MAX_FILE_BYTES as usize + 1];
        assert!(err(&huge).contains("budget"));
        assert!(err(b"OggS\0\x02 garbage that is not vorbis").contains("Ogg Vorbis header"));
    }

    #[test]
    fn odd_sized_chunks_are_padded_and_unknown_chunks_skipped() {
        let good = encode_wav(&sine(440.0, 22_050, 0.1, 1), 1, 22_050, 16, false);
        let mut with_list = good[..36].to_vec();
        with_list.extend_from_slice(b"LIST");
        with_list.extend_from_slice(&3u32.to_le_bytes());
        with_list.extend_from_slice(b"abc\0");
        with_list.extend_from_slice(&good[36..]);
        let total = (with_list.len() - 8) as u32;
        with_list[4..8].copy_from_slice(&total.to_le_bytes());
        let d = decode(&with_list, 1.0, false).unwrap();
        assert_eq!(d.pcm, decode(&good, 1.0, false).unwrap().pcm);
    }

    #[test]
    fn the_first_party_ogg_fixture_decodes() {
        let bytes = std::fs::read(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../content/audio-lab/sounds/chime.ogg"
        ))
        .unwrap();
        let d = decode(&bytes, 1.0, false).unwrap();
        assert_eq!((d.format, d.channels, d.rate), ("ogg", 2, 44_100));
        assert!((d.seconds - 2.0).abs() < 0.05, "{}", d.seconds);
        assert!(d.pcm.len().abs_diff(44_100) < 1_200, "{}", d.pcm.len());
        let peak = d.pcm.iter().map(|v| v.unsigned_abs()).max().unwrap();
        assert!(peak > 3_000, "{peak}");
        // A damaged middle is an error or a shorter stream, never a panic.
        let mut damaged = bytes.clone();
        let middle = damaged.len() / 2;
        damaged[middle..middle + 64].fill(0x55);
        if let Ok(d) = decode(&damaged, 1.0, false) {
            assert!(d.seconds <= 2.05);
        }
        if let Ok(d) = decode(&bytes[..bytes.len() / 3], 1.0, false) {
            assert!(d.seconds < 2.0, "{}", d.seconds);
        }
    }
}
