//! Compresses the textures of mesh materials off the main thread and keeps the results beside the
//! database, by the hash of what they were made of. Nothing here is part of a world.
use crate::jobs::{Job, Outcome, Progress};
use anyhow::{ensure, Context, Result};
use axiom_animation::Pixels;
use axiom_texture::{Kind, Outcome as Encoded};
use sha2::{Digest, Sha256};
use std::{
    collections::VecDeque,
    path::{Path, PathBuf},
    sync::{Arc, Weak},
    time::{Duration, Instant, SystemTime},
};

/// The address of the pixels and what is read from them.
pub(crate) type Key = (usize, Kind);

/// Textures with fewer pixels stay as they are: they hardly take memory.
const FEWEST_PIXELS: u64 = 64 * 64;
/// Bytes that are handed to the GPU per frame; at least one texture.
const FRAME_BYTES: usize = 8 << 20;
const TIMEOUT: Duration = Duration::from_secs(120);
/// The files kept. Past it those not used for the longest time go.
const CACHE_BYTES: u64 = 256 << 20;
/// How old the time of a file may get before a use renews it.
const RENEW: Duration = Duration::from_secs(24 * 3600);

struct Request {
    key: Key,
    /// Weak: what no mesh shows any more is not compressed. Also keeps the address, which is in
    /// the key, from being used again.
    pixels: Weak<Pixels>,
    size: (u32, u32),
}

struct Done {
    result: Encoded,
    from_cache: bool,
    spent: Duration,
    /// Why the result could not be kept.
    problem: Option<String>,
}

/// A texture that is ready for the GPU.
pub(crate) struct Ready {
    pub(crate) key: Key,
    pub(crate) size: (u32, u32),
    /// All levels, the largest first.
    pub(crate) bytes: Vec<u8>,
}

/// Counted since the start.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Stats {
    pub(crate) encoded: u32,
    pub(crate) from_cache: u32,
    /// Left as they are: their size does not fit, or the result would look different.
    pub(crate) kept: u32,
    /// Did not finish.
    pub(crate) failed: u32,
    /// Time of the workers, reading the files included.
    pub(crate) worker_ms: u64,
}

pub(crate) struct TextureJobs {
    /// Whether the GPU has the formats.
    supported: bool,
    /// Player `quality.compress_textures`.
    pub(crate) enabled: bool,
    pub(crate) cache: Option<PathBuf>,
    pub(crate) workers: usize,
    queue: VecDeque<Request>,
    running: Vec<(Request, Job<Done>)>,
    pub(crate) stats: Stats,
    /// The last result that could not be kept.
    pub(crate) problem: Option<String>,
}

impl TextureJobs {
    pub(crate) fn new(supported: bool) -> Self {
        // Beside a running game: a quarter of the machine.
        let cores = std::thread::available_parallelism().map_or(1, |n| n.get());
        Self {
            supported,
            enabled: true,
            cache: None,
            workers: (cores / 4).clamp(1, 4),
            queue: VecDeque::new(),
            running: vec![],
            stats: Stats::default(),
            problem: None,
        }
    }

    /// Asks for `pixels` compressed.
    pub(crate) fn request(&mut self, key: Key, pixels: &Arc<Pixels>, size: (u32, u32)) {
        if !self.supported || !self.enabled {
            return;
        }
        let (width, height) = size;
        if u64::from(width) * u64::from(height) < FEWEST_PIXELS
            || !axiom_texture::fits(width, height)
        {
            self.stats.kept += 1;
            return;
        }
        let running = self.running.iter().map(|(request, _)| request);
        if self.queue.iter().chain(running).any(|r| r.key == key) {
            return;
        }
        self.queue.push_back(Request {
            key,
            pixels: Arc::downgrade(pixels),
            size,
        });
    }

    /// Whether the pixels at `address` are still to be read.
    pub(crate) fn wants(&self, address: usize) -> bool {
        let running = self.running.iter().map(|(request, _)| request);
        self.queue.iter().chain(running).any(|r| r.key.0 == address)
    }

    /// Textures that wait or are being compressed.
    pub(crate) fn waiting(&self) -> usize {
        self.queue.len() + self.running.len()
    }

    /// What finished, as much as one frame may take, and the next work for the free workers.
    pub(crate) fn poll(&mut self) -> Vec<Ready> {
        let mut out = vec![];
        let mut bytes = 0;
        let mut i = 0;
        while i < self.running.len() && bytes < FRAME_BYTES {
            let Some(outcome) = self.running[i].1.poll() else {
                i += 1;
                continue;
            };
            let (request, _) = self.running.swap_remove(i);
            let Outcome::Done { value: done, .. } = outcome else {
                self.stats.failed += 1;
                continue;
            };
            self.stats.worker_ms += done.spent.as_millis() as u64;
            self.problem = done.problem.or(self.problem.take());
            match done.result {
                Encoded::Compressed(compressed) => {
                    if done.from_cache {
                        self.stats.from_cache += 1;
                    } else {
                        self.stats.encoded += 1;
                    }
                    bytes += compressed.len();
                    out.push(Ready {
                        key: request.key,
                        size: request.size,
                        bytes: compressed,
                    });
                }
                Encoded::TooDifferent(_) => self.stats.kept += 1,
                Encoded::Stopped => self.stats.failed += 1,
            }
        }
        while self.running.len() < self.workers {
            let Some(request) = self.queue.pop_front() else {
                break;
            };
            let Some(pixels) = request.pixels.upgrade() else {
                continue;
            };
            let (kind, (width, height)) = (request.key.1, request.size);
            let cache = self.cache.clone();
            let last = self.queue.is_empty();
            let label = format!("{width}x{height} {kind:?}");
            let job = Job::spawn("texture", label, TIMEOUT, move |progress| {
                let started = Instant::now();
                let mut done = work(
                    cache.as_deref(),
                    &pixels.read(),
                    (width, height),
                    kind,
                    progress,
                );
                if let Some(dir) = cache.filter(|_| last) {
                    trim(&dir, CACHE_BYTES);
                }
                done.spent = started.elapsed();
                done
            });
            match job {
                Ok(job) => self.running.push((request, job)),
                // No thread to be had: the texture stays as it is.
                Err(_) => self.stats.failed += 1,
            }
        }
        out
    }
}

fn work(
    cache: Option<&Path>,
    pixels: &[u8],
    size: (u32, u32),
    kind: Kind,
    progress: &Progress,
) -> Done {
    let mut done = Done {
        result: Encoded::Stopped,
        from_cache: true,
        spent: Duration::ZERO,
        problem: None,
    };
    let path = cache.map(|dir| dir.join(file_name(pixels, size, kind)));
    if let Some(found) = path.as_deref().and_then(|p| read(p, size)) {
        done.result = found;
        return done;
    }
    done.from_cache = false;
    done.result = axiom_texture::compress(size.0, size.1, pixels, kind, &|| progress.cancelled());
    if let Some(path) = path.filter(|_| done.result != Encoded::Stopped) {
        done.problem = write(&path, size, &done.result)
            .err()
            .map(|e| format!("{e:#}"));
    }
    done
}

fn file_name(pixels: &[u8], (width, height): (u32, u32), kind: Kind) -> String {
    let mut hash = Sha256::new();
    hash.update(format!(
        "{} {width}x{height} {kind:?}\n",
        axiom_texture::VERSION
    ));
    hash.update(pixels);
    format!("{:.32x}.{EXTENSION}", hash.finalize())
}
const EXTENSION: &str = "bct";

/// `MAGIC`, width, height, the error of a texture that is better left alone (else 0), the hash of
/// the rest, and the rest: the levels.
const MAGIC: [u8; 4] = *b"AXT1";
const HEADER: usize = 4 + 4 + 4 + 4 + 32;

/// A result kept before; none when there is none or it is not whole.
fn read(path: &Path, (width, height): (u32, u32)) -> Option<Encoded> {
    let mut file = std::fs::read(path).ok()?;
    let word = |at: usize| <[u8; 4]>::try_from(file.get(at..at + 4)?).ok();
    if word(0)? != MAGIC || word(4)? != width.to_le_bytes() || word(8)? != height.to_le_bytes() {
        return None;
    }
    let error = f32::from_le_bytes(word(12)?);
    let levels = file.get(HEADER..)?;
    if file[16..HEADER] != Sha256::digest(levels)[..] {
        return None;
    }
    let result = if error > 0.0 && levels.is_empty() {
        Encoded::TooDifferent(error)
    } else if levels.len() as u64 == axiom_texture::compressed_bytes(width, height) {
        file.drain(..HEADER);
        Encoded::Compressed(file)
    } else {
        return None;
    };
    renew(path);
    Some(result)
}

/// Marks a file as used, for [`trim`]. Without the right to it the file goes a little earlier.
fn renew(path: &Path) {
    let old = std::fs::metadata(path)
        .and_then(|m| m.modified())
        .is_ok_and(|t| t.elapsed().is_ok_and(|age| age > RENEW));
    if old {
        let file = std::fs::File::options().write(true).open(path);
        let _ = file.and_then(|f| f.set_modified(SystemTime::now()));
    }
}

fn write(path: &Path, (width, height): (u32, u32), result: &Encoded) -> Result<()> {
    let (error, levels): (f32, &[u8]) = match result {
        Encoded::Compressed(levels) => (0.0, levels),
        Encoded::TooDifferent(error) => (*error, &[]),
        Encoded::Stopped => return Ok(()),
    };
    let mut file = Vec::with_capacity(HEADER + levels.len());
    file.extend(MAGIC);
    file.extend(width.to_le_bytes());
    file.extend(height.to_le_bytes());
    file.extend(error.to_le_bytes());
    file.extend(Sha256::digest(levels));
    file.extend(levels);
    let dir = path.parent().context("no folder")?;
    std::fs::create_dir_all(dir).with_context(|| format!("make {}", dir.display()))?;
    // Whole or not at all, also when two programs write the same one.
    let partial = path.with_extension(format!("{}.partial", std::process::id()));
    let moved = std::fs::write(&partial, &file).and_then(|()| std::fs::rename(&partial, path));
    if moved.is_err() {
        let _ = std::fs::remove_file(&partial);
    }
    ensure!(
        moved.is_ok() || path.exists(),
        "write {}: {}",
        path.display(),
        moved.unwrap_err()
    );
    Ok(())
}

/// Removes the files used longest ago until the rest have at most `limit` bytes, and what an
/// interrupted write left. Touches nothing else in the folder.
fn trim(dir: &Path, limit: u64) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut files = vec![];
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        let used = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
        match path.extension().and_then(|e| e.to_str()) {
            Some(EXTENSION) if meta.is_file() => files.push((used, meta.len(), path)),
            Some("partial") if used.elapsed().is_ok_and(|age| age > RENEW) => {
                let _ = std::fs::remove_file(path);
            }
            _ => {}
        }
    }
    let mut bytes: u64 = files.iter().map(|(_, len, _)| len).sum();
    files.sort();
    for (_, len, path) in files {
        if bytes <= limit {
            break;
        }
        if std::fs::remove_file(path).is_ok() {
            bytes -= len;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(name: &str) -> PathBuf {
        let name = format!("axiom-textures-{name}-{}", std::process::id());
        let dir = std::env::temp_dir().join(name);
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    fn waves(side: u32, shift: u32) -> Arc<Pixels> {
        let texel = |i: u32| {
            let (x, y) = (i % side + shift, i / side);
            [(x * 2) as u8, (y * 2) as u8, 60, 255]
        };
        pixels(side, side, (0..side * side).flat_map(texel).collect())
    }

    fn pixels(width: u32, height: u32, rgba: Vec<u8>) -> Arc<Pixels> {
        axiom_animation::Texture::new(width, height, rgba).pixels
    }

    fn finish(jobs: &mut TextureJobs) -> Vec<Ready> {
        let started = Instant::now();
        let mut out = vec![];
        while jobs.waiting() > 0 {
            assert!(started.elapsed() < Duration::from_secs(60));
            out.extend(jobs.poll());
            std::thread::sleep(Duration::from_millis(1));
        }
        out
    }

    fn jobs(cache: Option<PathBuf>) -> TextureJobs {
        TextureJobs {
            cache,
            ..TextureJobs::new(true)
        }
    }

    fn files(dir: &Path) -> Vec<PathBuf> {
        let mut out: Vec<_> = (std::fs::read_dir(dir).unwrap())
            .map(|e| e.unwrap().path())
            .collect();
        out.sort();
        out
    }

    #[test]
    fn a_result_is_kept_and_a_damaged_one_is_made_again() {
        let dir = folder("kept");
        let pixels = waves(64, 0);
        let ask = |kind| {
            let mut jobs = jobs(Some(dir.clone()));
            jobs.request((1, kind), &pixels, (64, 64));
            // The same again changes nothing.
            jobs.request((1, kind), &pixels, (64, 64));
            assert_eq!(jobs.waiting(), 1);
            let ready = finish(&mut jobs);
            assert_eq!(
                (ready.len(), ready[0].key, ready[0].size),
                (1, (1, kind), (64, 64))
            );
            assert_eq!(jobs.problem, None);
            (ready.into_iter().next().unwrap().bytes, jobs.stats)
        };
        let counted = |stats: Stats| (stats.encoded, stats.from_cache, stats.kept, stats.failed);
        let (first, stats) = ask(Kind::Color);
        assert_eq!(counted(stats), (1, 0, 0, 0));
        let (second, stats) = ask(Kind::Color);
        assert_eq!((counted(stats), &second), ((0, 1, 0, 0), &first));
        // Another use of the same pixels is another file.
        let (normal, stats) = ask(Kind::Normal);
        assert_eq!(counted(stats), (1, 0, 0, 0));
        assert!(normal != first);
        assert_eq!(files(&dir).len(), 2);
        for path in files(&dir) {
            let whole = std::fs::read(&path).unwrap();
            let mut flipped = whole.clone();
            *flipped.last_mut().unwrap() ^= 1;
            for damaged in [&whole[..whole.len() - 1], &whole[..10], &[], &flipped] {
                std::fs::write(&path, damaged).unwrap();
                assert_eq!(read(&path, (64, 64)), None);
            }
            std::fs::write(&path, &whole).unwrap();
            assert_eq!(read(&path, (32, 128)), None, "the size of another");
            std::fs::write(&path, &whole[..10]).unwrap();
        }
        let (again, stats) = ask(Kind::Color);
        assert_eq!((counted(stats), again), ((1, 0, 0, 0), first));
        let (_, stats) = ask(Kind::Color);
        assert_eq!(counted(stats), (0, 1, 0, 0));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn what_would_look_different_or_does_not_fit_stays() {
        let dir = folder("different");
        let mut seed = 7u32;
        let noise: Vec<u8> = (0..64 * 64 * 4)
            .map(|_| {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                (seed >> 24) as u8
            })
            .collect();
        let noise = pixels(64, 64, noise);
        for _ in 0..2 {
            let mut jobs = jobs(Some(dir.clone()));
            jobs.request((1, Kind::Color), &noise, (64, 64));
            assert!(finish(&mut jobs).is_empty());
            // A row of blocks too many, a texture that is too small.
            jobs.request(
                (2, Kind::Color),
                &pixels(66, 64, vec![0; 66 * 64 * 4]),
                (66, 64),
            );
            jobs.request((3, Kind::Color), &waves(32, 0), (32, 32));
            assert_eq!((jobs.waiting(), jobs.stats.kept), (0, 3));
        }
        // That it would look different is known the second time.
        let [file] = &files(&dir)[..] else {
            panic!();
        };
        assert!(matches!(read(file, (64, 64)), Some(Encoded::TooDifferent(e)) if e > 5.0));
        std::fs::remove_dir_all(dir).unwrap();
        for mut off in [
            TextureJobs::new(false),
            TextureJobs {
                enabled: false,
                ..jobs(None)
            },
        ] {
            off.request((1, Kind::Color), &waves(64, 0), (64, 64));
            assert_eq!((off.waiting(), off.stats), (0, Stats::default()));
        }
    }

    #[test]
    fn textures_nobody_shows_any_more_are_not_compressed() {
        let mut jobs = jobs(None);
        jobs.workers = 1;
        let pixels: Vec<_> = (0..6).map(|i| waves(64, i)).collect();
        for (i, pixels) in pixels.iter().enumerate() {
            jobs.request((i, Kind::Linear), pixels, (64, 64));
        }
        let first = jobs.poll();
        assert_eq!((first.len(), jobs.running.len()), (0, 1), "one worker");
        let kept = pixels[3].clone();
        drop(pixels);
        let mut keys: Vec<_> = finish(&mut jobs).iter().map(|r| r.key.0).collect();
        keys.sort();
        assert_eq!(keys, [0, 3]);
        drop(kept);
    }

    #[test]
    fn the_folder_stays_in_its_bounds() {
        let dir = folder("trim");
        std::fs::create_dir_all(&dir).unwrap();
        let day = Duration::from_secs(24 * 3600);
        let file = |name: &str, len: usize, days: u32| {
            let path = dir.join(name);
            std::fs::write(&path, vec![0; len]).unwrap();
            let file = std::fs::File::options().write(true).open(path).unwrap();
            file.set_modified(SystemTime::now() - day * days).unwrap();
        };
        file("new.bct", 40, 0);
        file("old.bct", 40, 9);
        file("older.bct", 40, 10);
        file("mine.txt", 400, 30);
        file("a.7.partial", 5, 2);
        file("b.7.partial", 5, 0);
        let left = || -> Vec<String> {
            let name = |p: PathBuf| p.file_name().unwrap().to_str().unwrap().to_owned();
            files(&dir).into_iter().map(name).collect()
        };
        trim(&dir, 120);
        let whole = ["b.7.partial", "mine.txt", "new.bct", "old.bct", "older.bct"];
        assert_eq!(left(), whole);
        // What is used again is the newest of all.
        renew(&dir.join("older.bct"));
        trim(&dir, 90);
        assert_eq!(left(), ["b.7.partial", "mine.txt", "new.bct", "older.bct"]);
        trim(&dir.join("missing"), 0);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
