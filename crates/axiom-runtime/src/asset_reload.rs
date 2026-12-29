//! Model (GLB / glTF / PMX) hot reload by content hash, off the main thread.
//!
//! A reload is explicit (protocol `reload_assets`, editor `asset.reload`) or follows file
//! changes (`watch`: model file size / modification time polled once per second, a few
//! `stat` calls). The job hashes every model file of the running world (cancellable between
//! files, countable progress) and, when a hash differs from the last accepted one, builds a
//! replacement runtime on the worker (the importer cache misses only for changed files).
//! The main thread then compares each animated entity's asset by its content key: unchanged
//! -> nothing happens; changed with the same skeleton (bone IDs and parents in order) -> the
//! replacement is adopted like any revision (clip time, controller state, physics carry
//! over); a changed skeleton -> refused, the running runtime is untouched.
use crate::jobs::{Job, Outcome};
use crate::world::WorldRuntime;
use anyhow::Result;
use axiom_animation::authoring::Source;
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
    time::{Duration, Instant, SystemTime},
};

/// Watchdog of one reload (hash + runtime build).
const RELOAD_TIMEOUT: Duration = Duration::from_secs(60);
/// How often `watch` stats the model files.
const WATCH_INTERVAL: Duration = Duration::from_secs(1);
/// Model and image files watched / hashed per reload.
const MAX_FILES: usize = 128 + axiom_core::lightmap::MAX_LIGHTMAPS;

/// What a finished job hands to the main thread.
pub(crate) struct Built {
    rev: i64,
    session: String,
    /// Content hash of each model (asset ID -> `content_hash`).
    hashes: BTreeMap<String, u64>,
    /// Files whose hash differs from the last accepted reload (all on the first one).
    files_changed: Vec<String>,
    /// Environment `.hdr`/`.png` images whose decoded `file_sig` actually changed on reload.
    env_changed: Vec<String>,
    /// Watched `env:*` paths to re-arm in `failed_stamps` (missing during hash pass or whose
    /// decoded bytes raced with the hash pass) without blocking readable siblings.
    env_rearm_paths: Vec<PathBuf>,
    /// Per-path content hashes of `env:*` images observed in this reload (retains known-bad
    /// decode hashes only while those exact bytes remain at that exact path).
    env_hashes_by_path: BTreeMap<PathBuf, u64>,
    /// No accepted reload before this one (every file counted as changed).
    first: bool,
    runtime: Option<WorldRuntime>,
    hash_ms: f64,
    build_ms: f64,
    /// Set by `poll` when cancellation or the watchdog stopped the job after it had built
    /// this result: never adopted, and its runtime is still freed off the main thread.
    stopped: Option<crate::jobs::Stop>,
}

/// A reload that ended because cancellation or the watchdog asked it to.
#[derive(Debug)]
struct Stopped(crate::jobs::Stop);
impl std::fmt::Display for Stopped {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "asset reload {}", self.0.name())
    }
}
impl std::error::Error for Stopped {}

/// Deterministic format-decode errors of readable `.hdr`/`.png` files (distinguished from
/// transient file-open / IO / replacement errors via [`crate::ibl::EnvImageDecodeError`] so
/// `watch_due` retries transient failures without spinning at 1 Hz on permanently corrupt bytes).
/// Tuple: `(actual_decoded_bytes_hash, matched_hash_pass, path, detail)`.
#[derive(Debug)]
struct EnvDecodeFailed {
    entries: Vec<(u64, bool, PathBuf, String)>,
    /// Sibling paths that decoded cleanly in the same batch with bytes differing from the hash
    /// pass (must still be re-armed even though the batch ended in `EnvDecodeFailed`).
    raced_paths: Vec<PathBuf>,
}
impl std::fmt::Display for EnvDecodeFailed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if let Some((_, _, _, detail)) = self.entries.first() {
            write!(f, "/resources/render.environment/sky/path: {detail}")
        } else {
            write!(f, "/resources/render.environment/sky/path: decode failed")
        }
    }
}
impl std::error::Error for EnvDecodeFailed {}

/// Transient open/IO/replacement error during `env:*` decoding carrying any sibling `raced_paths`
/// that already decoded different bytes earlier in the same batch so they are never lost.
#[derive(Debug)]
struct EnvTransientError {
    raced_paths: Vec<PathBuf>,
    detail: String,
}
impl std::fmt::Display for EnvTransientError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "/resources/render.environment/sky/path: {}", self.detail)
    }
}
impl std::error::Error for EnvTransientError {}

/// One or more watched `env:*` files were missing/unreadable when no readable asset changed;
/// carries the exact missing paths so `decide()` re-arms ONLY those missing paths (never
/// unrelated readable siblings in the same folder).
#[derive(Debug)]
struct EnvMissingError {
    paths: Vec<PathBuf>,
    detail: String,
}
impl std::fmt::Display for EnvMissingError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "/resources/render.environment/sky/path: {}", self.detail)
    }
}
impl std::error::Error for EnvMissingError {}

/// The main thread's decision about a finished job.
pub(crate) enum Decision {
    /// Adopt this runtime (the caller prepares GPU state and swaps it in), then call
    /// [`Reload::adopted`].
    Adopt(Box<WorldRuntime>),
    /// Nothing to adopt; the built runtime (if any) is to be freed off the main thread.
    Discard(Option<Box<WorldRuntime>>),
}

#[derive(Default)]
pub(crate) struct Reload {
    job: Option<(&'static str, Job<Result<Built>>)>,
    pub watch: bool,
    /// Per model file: its own and its folder's files (size, modification time) at the last
    /// poll. Kept across revisions so a change made while a revision activates still counts.
    stamps: BTreeMap<PathBuf, Vec<(PathBuf, u64, Option<SystemTime>)>>,
    /// Watched paths whose previous scan failed (missing/unreadable/oversized) so the first
    /// subsequent successful scan triggers a reload instead of silently setting a baseline.
    failed_stamps: std::collections::BTreeSet<PathBuf>,
    /// Watched paths that triggered a reload via `watch_due` and have not yet completed a
    /// successful reload (restored to `failed_stamps` on transient IO/cancel/timeout failures so
    /// a temporarily unreadable file never consumes its only recovery event).
    pending_watch_paths: std::collections::BTreeSet<PathBuf>,
    last_poll: Option<Instant>,
    /// The running `watch` file scan (off the main thread).
    scanning: Option<Job<Vec<Scanned>>>,
    /// Kept between scans until a reload reads the files anew.
    atlas_hashes: KnownHashes,
    /// Slowest `watch` poll on the main thread (milliseconds; the scan itself is not).
    watch_poll_ms: f64,
    /// Slowest `watch` scan on its worker (milliseconds).
    watch_scan_ms: f64,
    /// Why the last `watch` scan could not read every model (None when it could).
    watch_error: Option<String>,
    /// `watch_error` changed and was not reported to the console / status line yet.
    watch_error_unreported: bool,
    /// Content hashes of the last accepted reload.
    hashes: BTreeMap<String, u64>,
    /// Content hashes of `env:*` images keyed by exact canonical file path (never synthetic index)
    /// whose exact bytes deterministically failed format decoding.
    failed_env_hashes: BTreeMap<PathBuf, u64>,
    /// Shared collector for `env:*` paths whose decoded bytes raced with the hash pass in the
    /// currently running reload job (drained on EVERY `decide()` exit — including `Stopped`,
    /// `Abandoned`, and early errors — so a raced HDRI retry can never be dropped).
    active_raced_paths: std::sync::Arc<std::sync::Mutex<Vec<PathBuf>>>,
    /// The pending adoption's report (filled by `decide`, completed by `adopted`).
    pending: Option<Value>,
    last: Option<Value>,
    pub reloads: u64,
}

/// Sources of the running world (asset ID -> source): `animation.library`,
/// `render.mesh_library` and the images of the environment and the lightmaps, at most [`MAX_FILES`].
fn sources(runtime: &WorldRuntime) -> Result<BTreeMap<String, Source>> {
    let mut out = BTreeMap::new();
    if let Some(assets) = runtime
        .state
        .compiled
        .source
        .resources
        .get("animation.library")
        .and_then(|l| l.get("assets"))
    {
        let anim_sources: BTreeMap<String, Source> = serde_json::from_value(assets.clone())?;
        out.extend(anim_sources);
    }
    if let Some(meshes) = runtime
        .state
        .compiled
        .source
        .resources
        .get(crate::static_mesh::LIBRARY)
        .and_then(|l| l.get("meshes"))
    {
        let static_sources: BTreeMap<String, crate::static_mesh::MeshSource> =
            serde_json::from_value(meshes.clone())?;
        for (id, src) in static_sources {
            out.insert(
                format!("static:{id}"),
                Source {
                    path: src.path,
                    external: src.external,
                    options: src.options,
                },
            );
        }
    }
    // Watch pre-resolved environment .hdr/.png images keyed by exact canonical path so swapping
    // `sky.hdr` for `sky.png` never collides on a synthetic index.
    for env_path in crate::ibl::collect_world_env_images(&runtime.state.compiled) {
        if axiom_core::is_verified_env_path(&env_path) {
            out.insert(
                format!("env:{env_path}"),
                Source {
                    path: PathBuf::from(&env_path),
                    external: false,
                    options: Default::default(),
                },
            );
        }
    }
    anyhow::ensure!(
        out.len() <= MAX_FILES,
        "reload watches at most {MAX_FILES} model and image files"
    );
    Ok(out)
}

/// Files under a model's folder an importer may read besides the model file itself (glTF
/// `.bin`, textures): path, size and modification time, sorted; the same inputs as the
/// importer cache key (`axiom_animation::import::signature`). Bounded like it.
const FOLDER_FILES: usize = 512;
fn companions(source: &Source) -> Result<Vec<(PathBuf, u64, Option<SystemTime>)>> {
    let root = source
        .path
        .parent()
        .unwrap_or(std::path::Path::new("."))
        .to_path_buf();
    folder_files(root, Some(&source.path), FOLDER_FILES)
}

/// Files under `root` (recursively, at most `limit` files and pending folders) except
/// `exclude`: path, size and modification time, sorted.
fn folder_files(
    root: PathBuf,
    exclude: Option<&std::path::Path>,
    limit: usize,
) -> Result<Vec<(PathBuf, u64, Option<SystemTime>)>> {
    let mut pending = vec![root];
    let mut files = vec![];
    while let Some(dir) = pending.pop() {
        for entry in std::fs::read_dir(&dir)? {
            let entry = entry?;
            let meta = entry.metadata()?;
            if meta.is_dir() {
                pending.push(entry.path());
            } else if exclude != Some(entry.path().as_path()) {
                files.push((entry.path(), meta.len(), meta.modified().ok()));
            }
            anyhow::ensure!(
                files.len() + pending.len() <= limit,
                "model folder has more than {FOLDER_FILES} files besides the model"
            );
        }
    }
    files.sort();
    Ok(files)
}

/// FNV-1a over the model file bytes (streamed), the import options and the size and
/// modification time of every other file in the model's folder.
fn content_hash(source: &Source) -> Result<u64> {
    use std::io::Read;
    let meta = std::fs::metadata(&source.path)?;
    anyhow::ensure!(meta.len() <= 134_217_728, "asset file exceeds 128 MiB");
    let mut hash = 0xcbf29ce484222325u64;
    let mut mix = |bytes: &[u8]| {
        for b in bytes {
            hash = (hash ^ u64::from(*b)).wrapping_mul(0x100000001b3);
        }
    };
    let mut file = std::fs::File::open(&source.path)?;
    let mut buffer = vec![0u8; 1 << 16];
    loop {
        let n = file.read(&mut buffer)?;
        if n == 0 {
            break;
        }
        mix(&buffer[..n]);
    }
    mix(&serde_json::to_vec(&source.options)?);
    for (path, len, modified) in companions(source)? {
        mix(path.to_string_lossy().as_bytes());
        mix(&len.to_le_bytes());
        let nanos = modified
            .and_then(|m| m.duration_since(SystemTime::UNIX_EPOCH).ok())
            .map_or(0, |d| d.as_nanos());
        mix(&nanos.to_le_bytes());
    }
    Ok(hash)
}

type Stamp = Vec<(PathBuf, u64, Option<SystemTime>)>;
/// One watched file, whether it is an `env:` image, and its stamp (or why it could not be read).
type Scanned = (PathBuf, bool, Result<Stamp, String>);

/// The hashes of files that are not read again while their size and time stay the same, as for
/// models: the lightmaps, of which a world may have hundreds of megabytes. A scan fills it file by
/// file, so that one that runs out of time leaves less for the next.
#[derive(Clone, Default)]
struct KnownHashes(std::sync::Arc<std::sync::Mutex<BTreeMap<PathBuf, KnownHash>>>);
/// Size, modification time and hash.
type KnownHash = (u64, SystemTime, u64);

impl KnownHashes {
    fn stamp(&self, path: &std::path::Path) -> Result<(u64, Option<SystemTime>), String> {
        // Opened all the same: one that cannot be read any more is reported.
        let (_, meta) = axiom_core::open_verified_env_file(path).map_err(|e| format!("{e:#}"))?;
        let mtime = meta.modified().ok();
        let known = self.0.lock().ok().and_then(|all| all.get(path).copied());
        if let Some((size, time, hash)) = known {
            if size == meta.len() && Some(time) == mtime {
                return Ok((hash, mtime));
            }
        }
        let (hash, read_mtime) = env_file_stamp(path)?;
        // One written just now may be written again within the resolution of its time.
        let old = mtime.and_then(|t| t.elapsed().ok()) >= Some(Duration::from_secs(2));
        if let (Ok(mut all), Some(time), true) = (self.0.lock(), mtime, old && read_mtime == mtime)
        {
            all.insert(path.to_path_buf(), (meta.len(), time, hash));
        }
        Ok((hash, read_mtime))
    }
}

/// Bounded FNV-1a byte hash for a watched `.hdr`/`.png` environment image opened strictly through
/// [`axiom_core::open_verified_env_file`] so watcher/reload reads enforce live root containment
/// and symlink rejection while detecting same-size, same-mtime replacements.
fn env_file_stamp(
    path: &std::path::Path,
) -> std::result::Result<(u64, Option<SystemTime>), String> {
    use std::io::Read;
    let (file, meta) = axiom_core::open_verified_env_file(path).map_err(|e| format!("{e:#}"))?;
    let mtime = meta.modified().ok();
    let mut hash = crate::ibl::ENV_FNV_OFFSET;
    let mut reader = file.take(axiom_core::MAX_ENV_IMAGE_BYTES + 1);
    let mut buf = [0u8; 16384];
    let mut total = 0u64;
    loop {
        let n = reader.read(&mut buf).map_err(|e| format!("{e}"))?;
        if n == 0 {
            break;
        }
        total += n as u64;
        if total > axiom_core::MAX_ENV_IMAGE_BYTES {
            return Err("environment image exceeds 32 MiB".into());
        }
        hash = crate::ibl::env_fnv_update(hash, &buf[..n]);
    }
    Ok((hash, mtime))
}

fn env_file_hash(path: &std::path::Path) -> std::result::Result<u64, String> {
    env_file_stamp(path).map(|(hash, _)| hash)
}

/// What `watch` compares between polls, per model file: its own and its folder's files'
/// sizes and times (and standalone single-file byte hash for watched environment `.hdr`/`.png`
/// images so deleting or editing an unrelated sibling in the same folder never dirties them).
#[cfg(test)]
fn scan(paths: Vec<PathBuf>, p: &crate::jobs::Progress) -> Vec<Scanned> {
    scan_with_env(paths, std::collections::BTreeSet::new(), p)
}

#[cfg(test)]
fn scan_with_env(
    paths: Vec<PathBuf>,
    env_paths: std::collections::BTreeSet<PathBuf>,
    p: &crate::jobs::Progress,
) -> Vec<Scanned> {
    scan_files(paths, env_paths, BTreeSet::new(), KnownHashes::default(), p)
}

/// `atlases`: those of `env_paths` that are lightmaps and nothing else, with what earlier scans
/// know of them.
fn scan_files(
    paths: Vec<PathBuf>,
    env_paths: BTreeSet<PathBuf>,
    atlases: BTreeSet<PathBuf>,
    known: KnownHashes,
    p: &crate::jobs::Progress,
) -> Vec<Scanned> {
    let folder = |path: &PathBuf| {
        path.parent()
            .unwrap_or(std::path::Path::new("."))
            .to_path_buf()
    };
    let folders: std::collections::BTreeSet<PathBuf> = paths
        .iter()
        .filter(|path| !env_paths.contains(*path))
        .map(folder)
        .collect();
    p.set_total(folders.len().max(1) as u64);
    let mut listed: BTreeMap<PathBuf, Result<Stamp, String>> = BTreeMap::new();
    for (i, dir) in folders.into_iter().enumerate() {
        if p.cancelled() {
            return vec![];
        }
        // One more than a model's companions: the listing includes the model.
        let files = folder_files(dir.clone(), None, FOLDER_FILES + 1).map_err(|e| format!("{e:#}"));
        listed.insert(dir, files);
        p.set_done(i as u64 + 1);
    }
    paths
        .into_iter()
        .map(|path| {
            if p.cancelled() {
                return None;
            }
            let is_env = env_paths.contains(&path);
            let stamp = if atlases.contains(&path) {
                (known.stamp(&path)).map(|(hash, mtime)| vec![(path.clone(), hash, mtime)])
            } else if is_env {
                env_file_stamp(&path).map(|(hash, mtime)| vec![(path.clone(), hash, mtime)])
            } else {
                (|| {
                    let meta = std::fs::metadata(&path).map_err(|e| format!("{e}"))?;
                    let mut files: Stamp = listed
                        .get(&folder(&path))
                        .ok_or("folder not listed")?
                        .as_ref()
                        .map_err(Clone::clone)?
                        .iter()
                        .filter(|(f, ..)| *f != path)
                        .cloned()
                        .collect();
                    if files.len() > FOLDER_FILES {
                        return Err(format!(
                            "model folder has more than {FOLDER_FILES} files besides the model"
                        ));
                    }
                    files.push((path.clone(), meta.len(), meta.modified().ok()));
                    Ok(files)
                })()
            };
            Some((path, is_env, stamp))
        })
        .collect::<Option<Vec<_>>>()
        .unwrap_or_default()
}

/// Watchdog of one `watch` scan (at most 64 folders of at most 512 files each).
const SCAN_TIMEOUT: Duration = Duration::from_secs(10);

/// Why `next` may not replace `current`: a skinned animated entity's skeleton changed.
/// Unskinned GLBs and `render.static_mesh` assets may freely add/remove nodes and materials
/// on hot reload (G-06). `Ok(changed)` lists `entity: asset` whose model content key changed.
pub(crate) fn compare(current: &WorldRuntime, next: &WorldRuntime) -> Result<Vec<String>, String> {
    let mut changed = vec![];
    if let (Some(old), Some(new)) = (
        current.system::<crate::animation::AnimationSystem>(),
        next.system::<crate::animation::AnimationSystem>(),
    ) {
        for (entity, asset_id, asset, source) in new.assets() {
            let Some((_, previous_id, previous, previous_source)) =
                old.assets().find(|(e, ..)| *e == entity)
            else {
                continue;
            };
            if previous_id != asset_id {
                continue;
            }
            for (a, b) in [(previous, asset), (previous_source, source)] {
                if a.key == b.key {
                    continue;
                }
                // Only skinned characters require identical bone hierarchy; unskinned props/scenes
                // allow adding/removing meshes and nodes seamlessly on reload (G-06).
                if a.has_skin || b.has_skin {
                    if let Some(reason) = skeleton_change(&a.skeleton, &b.skeleton) {
                        return Err(format!("{entity} ({asset_id}): {reason}"));
                    }
                }
                let line = format!("{entity}: {asset_id}");
                if !changed.contains(&line) {
                    changed.push(line);
                }
            }
        }
    }
    if let (Some(old), Some(new)) = (
        current.system::<crate::static_mesh::StaticMeshSystem>(),
        next.system::<crate::static_mesh::StaticMeshSystem>(),
    ) {
        for (entity, mesh_id, asset) in new.entity_assets(&next.state) {
            let prev = old
                .entity_assets(&current.state)
                .find(|(e, id, _)| *e == entity && *id == mesh_id);
            if let Some((_, _, previous)) = prev {
                if previous.key != asset.key {
                    let line = format!("{entity}: static:{mesh_id}");
                    if !changed.contains(&line) {
                        changed.push(line);
                    }
                }
            }
        }
    }
    Ok(changed)
}

/// `None` when both skeletons have the same bone IDs and parents in the same order (poses,
/// clips and bone overrides index bones by position).
fn skeleton_change(
    a: &axiom_animation::CompiledSkeleton,
    b: &axiom_animation::CompiledSkeleton,
) -> Option<String> {
    let (a, b) = (&a.source.bones, &b.source.bones);
    if a.len() != b.len() {
        return Some(format!("bone count {} -> {}", a.len(), b.len()));
    }
    a.iter().zip(b).enumerate().find_map(|(i, (x, y))| {
        (x.id != y.id || x.parent != y.parent).then(|| {
            format!(
                "bone {i} {} (parent {:?}) -> {} (parent {:?})",
                x.id, x.parent, y.id, y.parent
            )
        })
    })
}

impl Reload {
    /// Starts a reload of `runtime`'s model files. `trigger`: `command` or `watch`.
    pub(crate) fn start(&mut self, runtime: &WorldRuntime, trigger: &'static str) -> Result<Value> {
        anyhow::ensure!(self.job.is_none(), "an asset reload is already running");
        let sources = sources(runtime)?;
        anyhow::ensure!(!sources.is_empty(), "the world has no model assets");
        let started = Instant::now();
        // Lightmaps nothing shows: there may be many, so they are not decoded before they are
        // switched on.
        let mut dormant = runtime.lightmaps.dormant();
        if let Some(axiom_core::Sky::Equirectangular { path, .. }) =
            runtime.effective_environment().sky
        {
            dormant.remove(&path);
        }
        let is_dormant = move |path: &std::path::Path| dormant.contains(&*path.to_string_lossy());
        let sizes = runtime.lightmaps.sizes.clone();
        self.atlas_hashes = KnownHashes::default();
        let world = runtime.state.compiled.source.clone();
        let registry = runtime.registry_clone();
        // Entities keep their handles in the rebuilt runtime (its factories see the final ones).
        let replacing = runtime.replacement(crate::world::GENERATION_HEADROOM);
        let (rev, session) = (runtime.rev, runtime.runtime_session.clone());
        let baseline = self.hashes.clone();
        let failed_env_hashes = self.failed_env_hashes.clone();
        let first = baseline.is_empty();
        let active_raced = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        self.active_raced_paths = active_raced.clone();
        let clone_ms = started.elapsed().as_secs_f64() * 1000.0;
        let total = sources.len() as u64 + 1;
        let job = match Job::spawn("asset_reload", trigger, RELOAD_TIMEOUT, move |p| {
            p.set_total(total);
            let phase = Instant::now();
            let mut hashes = BTreeMap::new();
            let mut env_hashes_by_path = BTreeMap::new();
            let mut files_changed = vec![];
            // Atlases whose size the running world does not know: it is rebuilt, whatever the
            // hashes say.
            let mut resized = BTreeSet::new();
            let mut env_missing_errors: Vec<(PathBuf, String)> = Vec::new();
            for (i, (id, source)) in sources.iter().enumerate() {
                anyhow::ensure!(!p.cancelled(), "asset reload cancelled");
                let pointer = if let Some(rest) = id.strip_prefix("static:") {
                    format!(
                        "/resources/render.mesh_library/meshes/{}/path",
                        axiom_core::local::escape(rest)
                    )
                } else if id.starts_with("env:") {
                    "/resources/render.environment/sky/path".to_string()
                } else {
                    format!(
                        "/resources/animation.library/assets/{}/path",
                        axiom_core::local::escape(id)
                    )
                };
                let hash = if id.starts_with("env:") {
                    match env_file_hash(&source.path) {
                        Ok(h) => {
                            env_hashes_by_path.insert(source.path.clone(), h);
                            h
                        }
                        Err(msg) => {
                            // Do NOT let one missing/unreadable `env:*` image block readable
                            // siblings in the same reload batch; record it and keep hashing.
                            // Renderers stop drawing its old decode (also without watching).
                            crate::ibl::mark_env_image_unavailable(&source.path);
                            env_missing_errors.push((source.path.clone(), msg));
                            p.set_done(i as u64 + 1);
                            continue;
                        }
                    }
                } else {
                    axiom_core::local::at(&pointer, content_hash(source))?
                };
                // Also force reload if a watched env image is missing from cache OR if the cached
                // image's `bytes_hash` differs from the current disk bytes (e.g. a prior failed
                // batch cached temporary bytes C while disk was restored to accepted bytes A),
                // EXCEPT when these exact bytes at this exact path already failed format decoding.
                let cache_mismatch_env = id.starts_with("env:")
                    && match crate::ibl::try_cached_bytes_hash(&source.path) {
                        Some(cached) => cached != hash,
                        None if is_dormant(&source.path)
                            && !crate::ibl::env_path_needs_recovery(&source.path) =>
                        {
                            // An upload of it may be older than the last reload.
                            crate::ibl::mark_env_image_changed(&source.path);
                            false
                        }
                        None => true,
                    };
                let known_bad_decode =
                    id.starts_with("env:") && failed_env_hashes.get(&source.path) == Some(&hash);
                let size_changed = id.starts_with("env:")
                    && !known_bad_decode
                    && sizes.changed(&source.path.to_string_lossy());
                if size_changed {
                    resized.insert(id.clone());
                }
                if (baseline.get(id) != Some(&hash) || cache_mismatch_env || size_changed)
                    && !known_bad_decode
                {
                    files_changed.push(id.clone());
                }
                hashes.insert(id.clone(), hash);
                p.set_done(i as u64 + 1);
            }
            let hash_ms = phase.elapsed().as_secs_f64() * 1000.0;
            let phase = Instant::now();
            let mut env_changed = Vec::new();
            let mut env_raced_paths = Vec::new();
            let mut env_decode_errors: Vec<(u64, bool, PathBuf, String)> = Vec::new();
            for id in &files_changed {
                if id.starts_with("env:") {
                    if let Some(src) = sources.get(id) {
                        if is_dormant(&src.path) {
                            crate::ibl::mark_env_image_changed(&src.path);
                            if !first || resized.contains(id) {
                                env_changed.push(id.clone());
                            }
                            continue;
                        }
                        let hash_pass_hash = hashes.get(id).copied();
                        let was_failed = failed_env_hashes.contains_key(&src.path)
                            || crate::ibl::env_path_needs_recovery(&src.path);
                        let old_sig = crate::ibl::try_cached_file_sig(&src.path);
                        // Record `src.path` in `active_raced` BEFORE invalidating so a mid-decode
                        // cancellation/timeout/transient error can never leave `IMAGE_CACHE` empty
                        // without re-arming watcher reconciliation; cleared below on matched decode
                        // or matched deterministic decode error.
                        if let Ok(mut raced) = active_raced.lock() {
                            raced.push(src.path.clone());
                        }
                        crate::ibl::invalidate_cached_image(&src.path);
                        match crate::ibl::load_equirectangular(&src.path) {
                            Ok(img) => {
                                // Record the EXACT `bytes_hash` of the decoded image (never the
                                // hash pass's separate open!) so baseline matches displayed pixels.
                                hashes.insert(id.clone(), img.bytes_hash);
                                env_hashes_by_path.insert(src.path.clone(), img.bytes_hash);
                                if hash_pass_hash == Some(img.bytes_hash) {
                                    if let Ok(mut raced) = active_raced.lock() {
                                        if let Some(pos) =
                                            raced.iter().rposition(|p| p == &src.path)
                                        {
                                            raced.remove(pos);
                                        }
                                    }
                                } else {
                                    env_raced_paths.push(src.path.clone());
                                }
                                if !first
                                    || resized.contains(id)
                                    || was_failed
                                    || old_sig.is_some_and(|s| s != img.file_sig)
                                {
                                    env_changed.push(id.clone());
                                }
                            }
                            Err(err) => {
                                if let Some(de) = err.chain().find_map(|c| {
                                    c.downcast_ref::<crate::ibl::EnvImageDecodeError>()
                                }) {
                                    // Record the EXACT `bytes_hash` that failed decoding (never
                                    // the hash pass's separate open!) so a mid-reload swap can
                                    // never poison a valid hash.
                                    let matched_hash_pass = hash_pass_hash == Some(de.bytes_hash);
                                    if matched_hash_pass {
                                        if let Ok(mut raced) = active_raced.lock() {
                                            if let Some(pos) =
                                                raced.iter().rposition(|p| p == &src.path)
                                            {
                                                raced.remove(pos);
                                            }
                                        }
                                    }
                                    env_decode_errors.push((
                                        de.bytes_hash,
                                        matched_hash_pass,
                                        src.path.clone(),
                                        de.message.clone(),
                                    ));
                                } else {
                                    // Transient open / IO / mid-open replacement error -> abort
                                    // immediately while preserving any sibling `raced_paths`.
                                    return Err(anyhow::Error::new(EnvTransientError {
                                        raced_paths: env_raced_paths,
                                        detail: format!("{err:#}"),
                                    }));
                                }
                            }
                        }
                    }
                }
            }
            if !env_decode_errors.is_empty() {
                return Err(anyhow::Error::new(EnvDecodeFailed {
                    entries: env_decode_errors,
                    raced_paths: env_raced_paths,
                }));
            }
            if files_changed.is_empty() && !env_missing_errors.is_empty() {
                let detail = env_missing_errors[0].1.clone();
                let paths = env_missing_errors
                    .into_iter()
                    .map(|(path, _)| path)
                    .collect();
                return Err(anyhow::Error::new(EnvMissingError { paths, detail }));
            }
            let mut env_rearm_paths: Vec<PathBuf> = env_missing_errors
                .into_iter()
                .map(|(path, _)| path)
                .collect();
            env_rearm_paths.extend(env_raced_paths);
            let runtime = if files_changed.is_empty() {
                None
            } else {
                if p.cancelled() {
                    if !env_rearm_paths.is_empty() {
                        return Err(anyhow::Error::new(EnvTransientError {
                            raced_paths: env_rearm_paths,
                            detail: "asset reload cancelled".into(),
                        }));
                    }
                    anyhow::bail!("asset reload cancelled");
                }
                match WorldRuntime::new_replacing(&world, rev, registry, replacing) {
                    Ok(rt) => Some(rt),
                    Err(err) => {
                        if !env_rearm_paths.is_empty() {
                            return Err(anyhow::Error::new(EnvTransientError {
                                raced_paths: env_rearm_paths,
                                detail: format!("{err:#}"),
                            }));
                        }
                        return Err(err);
                    }
                }
            };
            p.set_done(total);
            Ok(Built {
                rev,
                session,
                hashes,
                files_changed,
                env_changed,
                env_rearm_paths,
                env_hashes_by_path,
                first,
                runtime,
                hash_ms,
                build_ms: phase.elapsed().as_secs_f64() * 1000.0,
                stopped: None,
            })
        }) {
            Ok(job) => job,
            Err(err) => {
                for p in std::mem::take(&mut self.pending_watch_paths) {
                    self.failed_stamps.insert(p);
                }
                return Err(err);
            }
        };
        let observation = job.observation();
        self.job = Some((trigger, job));
        Ok(json!({"ok":true,"started":true,"job":observation,"main_thread_ms":clone_ms}))
    }

    pub(crate) fn cancel(&mut self) -> bool {
        match &mut self.job {
            Some((_, job)) => {
                job.cancel();
                true
            }
            None => false,
        }
    }

    pub(crate) fn running(&self) -> bool {
        self.job.is_some()
    }

    /// `watch`: whether a model file (or a file in its folder) changed since the last poll, at
    /// most once per second. A file seen for the first time does not count as a change.
    /// The directory scan runs as a background job (one at a time); this only starts it and
    /// compares a finished one's stamps, so the answer comes on a later frame.
    pub(crate) fn watch_due(&mut self, runtime: &WorldRuntime) -> bool {
        if !self.watch {
            return false;
        }
        let started = Instant::now();
        if let Some(job) = &mut self.scanning {
            let Some(outcome) = job.poll() else {
                return false;
            };
            self.watch_scan_ms = self.watch_scan_ms.max(job.elapsed().as_secs_f64() * 1000.0);
            self.scanning = None;
            let stamps = match outcome {
                Outcome::Done {
                    value: stamps,
                    stop: None,
                } => stamps,
                // Cancelled or over its watchdog: nothing is compared this round.
                Outcome::Done {
                    stop: Some(stop), ..
                }
                | Outcome::Abandoned { stop } => {
                    if stop == crate::jobs::Stop::TimedOut {
                        self.watch_failed(format!(
                            "watch scan timed out after {} ms",
                            SCAN_TIMEOUT.as_millis()
                        ));
                    }
                    return false;
                }
            };
            if self.job.is_some() {
                // A reload started meanwhile; compare after it (as before the scan job).
                return false;
            }
            // A model whose files cannot be read is reported (once per new error), never
            // silently left unwatched.
            match stamps.iter().find_map(|(path, _, stamp)| {
                stamp
                    .as_ref()
                    .err()
                    .map(|e| format!("{}: {e}", path.display()))
            }) {
                Some(error) => self.watch_failed(error),
                None => self.watch_error = None,
            }
            let mut changed = false;
            for (path, is_env, stamp) in stamps {
                let Ok(stamp) = stamp else {
                    // A deleted or no longer verifiable environment image stops being drawn
                    // from its old decode (renderers fall back and report the failure), also
                    // when a manual reload already recorded the failed stamp.
                    if is_env && !crate::ibl::env_path_needs_recovery(&path) {
                        crate::ibl::mark_env_image_unavailable(&path);
                    }
                    self.failed_stamps.insert(path);
                    continue;
                };
                // Reconcile `IMAGE_CACHE` against the scanned disk hash directly:
                // - If disk holds known-corrupt bytes (`failed_env_hashes[path] == disk_hash`),
                //   evict any stale valid pixels still cached for `path` without spinning.
                // - Otherwise, trigger reload if cached bytes differ from `disk_hash`, OR if the
                //   cache is empty after a prior decode failure on `path` (`failed_env_hashes`
                //   holds a different bad hash or `env_path_needs_recovery` recorded a failed
                //   reload/renderer decode while watch was paused and disk was restored with its
                //   original mtime/stamp).
                let mut cache_mismatch = false;
                if is_env && stamp.len() == 1 {
                    let disk_hash = stamp[0].1;
                    if self.failed_env_hashes.get(&path) == Some(&disk_hash) {
                        // Recorded as a failure, not only evicted: a renderer still holding an
                        // upload of the earlier bytes must fall back too.
                        if crate::ibl::try_cached_bytes_hash(&path).is_some()
                            || !crate::ibl::env_path_needs_recovery(&path)
                        {
                            crate::ibl::mark_env_image_unavailable(&path);
                        }
                    } else if match crate::ibl::try_cached_bytes_hash(&path) {
                        Some(cached_hash) => cached_hash != disk_hash,
                        None => {
                            self.failed_env_hashes.contains_key(&path)
                                || crate::ibl::env_path_needs_recovery(&path)
                        }
                    } {
                        cache_mismatch = true;
                    }
                }
                let recovered = self.failed_stamps.remove(&path);
                let path_changed = match self.stamps.insert(path.clone(), stamp) {
                    Some(_) if recovered || cache_mismatch => true,
                    Some(old) if Some(&old) != self.stamps.get(&path) => true,
                    None if recovered || cache_mismatch => true,
                    _ => false,
                };
                if path_changed {
                    changed = true;
                    self.pending_watch_paths.insert(path);
                }
            }
            self.watch_poll_ms = self
                .watch_poll_ms
                .max(started.elapsed().as_secs_f64() * 1000.0);
            return changed;
        }
        if self.job.is_some() || self.last_poll.is_some_and(|t| t.elapsed() < WATCH_INTERVAL) {
            return false;
        }
        self.last_poll = Some(started);
        let Ok(sources) = sources(runtime) else {
            return false;
        };
        let paths: Vec<PathBuf> = sources.values().map(|s| s.path.clone()).collect();
        let env_paths: std::collections::BTreeSet<PathBuf> = sources
            .iter()
            .filter(|(id, _)| id.starts_with("env:"))
            .map(|(_, s)| s.path.clone())
            .collect();
        let atlases = (env_paths.iter())
            .filter(|path| runtime.lightmaps.only_atlas(&path.to_string_lossy()))
            .cloned()
            .collect();
        let known = self.atlas_hashes.clone();
        if let Ok(job) = Job::spawn("asset_watch", "model files", SCAN_TIMEOUT, move |p| {
            scan_files(paths, env_paths, atlases, known, p)
        }) {
            self.scanning = Some(job);
        }
        self.watch_poll_ms = self
            .watch_poll_ms
            .max(started.elapsed().as_secs_f64() * 1000.0);
        false
    }

    fn watch_failed(&mut self, error: String) {
        if self.watch_error.as_ref() != Some(&error) {
            self.watch_error = Some(error);
            self.watch_error_unreported = true;
        }
    }

    /// A new `watch` scan failure, once (for the console and the editor status line).
    pub(crate) fn take_watch_error(&mut self) -> Option<String> {
        if !std::mem::take(&mut self.watch_error_unreported) {
            return None;
        }
        self.watch_error
            .as_ref()
            .map(|e| format!("Asset watch cannot read model files: {e}"))
    }

    /// Turns watching on (checking that the world's models can be watched) or off.
    pub(crate) fn set_watch(&mut self, runtime: &WorldRuntime, on: bool) -> Result<()> {
        if on {
            let sources = sources(runtime)?;
            anyhow::ensure!(!sources.is_empty(), "the world has no model assets");
        } else if let Some(job) = self.scanning.take() {
            // Never waited for: the worker stops at its next folder.
            job.detach();
        }
        self.watch = on;
        Ok(())
    }
    /// Non-blocking; once per frame. A finished job's result, if any.
    pub(crate) fn poll(&mut self) -> Option<(Result<Built>, f64)> {
        let (_, job) = self.job.as_mut()?;
        let outcome = job.poll()?;
        let elapsed = job.elapsed().as_secs_f64() * 1000.0;
        self.job = None;
        Some((
            match outcome {
                Outcome::Done { value, stop: None } => value,
                // Cancelled (the reply said so) or timed out: never adopted, even when the
                // build finished after the stop request (or past the deadline). A built
                // runtime goes to `decide` so it is discarded like any other.
                Outcome::Done {
                    value: Ok(mut built),
                    stop: Some(stop),
                } => {
                    built.stopped = Some(stop);
                    Ok(built)
                }
                Outcome::Done {
                    stop: Some(stop), ..
                } => Err(anyhow::Error::new(Stopped(stop))),
                Outcome::Abandoned { stop } => Err(anyhow::Error::new(Stopped(stop))
                    .context("asset reload worker did not stop; detached")),
            },
            elapsed,
        ))
    }

    /// Decides what to do with a finished job given the running runtime. `busy`: a revision
    /// activation is pending (its build loads the new files anyway).
    pub(crate) fn decide(
        &mut self,
        result: Result<Built>,
        elapsed_ms: f64,
        current: &WorldRuntime,
        busy: bool,
    ) -> Decision {
        let mut report = json!({"elapsed_ms":elapsed_ms});
        // Always drain any raced env paths recorded by the worker (even if the job was cancelled,
        // timed out, abandoned, or failed early so `poll()` replaced its error with `Stopped`).
        if let Ok(mut raced) = self.active_raced_paths.lock() {
            for p in raced.drain(..) {
                self.failed_stamps.insert(p);
            }
        }
        let built = match result {
            Ok(built) => built,
            Err(error) => {
                // Re-arm watched paths on transient open/IO/cancel/timeout failures so a
                // temporarily unreadable or mid-replacement file never loses its recovery event.
                // Deterministic format-decode errors (`EnvDecodeFailed`) record their bad content
                // hash and stay disarmed until bytes change so valid siblings never spin.
                if let Some(me) = error.downcast_ref::<EnvMissingError>() {
                    // Re-arm ONLY the missing env paths (never unrelated unchanged siblings whose
                    // directory stamp happened to change when the missing file was deleted).
                    self.pending_watch_paths.clear();
                    for p in &me.paths {
                        self.failed_stamps.insert(p.clone());
                    }
                } else {
                    let mut decode_failed_paths = std::collections::BTreeSet::new();
                    if let Some(df) = error.downcast_ref::<EnvDecodeFailed>() {
                        for (actual_bad_hash, matched_hash_pass, path, _) in &df.entries {
                            self.failed_env_hashes
                                .insert(path.clone(), *actual_bad_hash);
                            if *matched_hash_pass {
                                decode_failed_paths.insert(path.as_path());
                            } else {
                                // File changed between hash pass and decode pass (even on manual
                                // reload!) -> always re-arm `failed_stamps` for reconciliation.
                                self.failed_stamps.insert(path.clone());
                            }
                        }
                        for p in &df.raced_paths {
                            self.failed_stamps.insert(p.clone());
                        }
                    }
                    if let Some(te) = error.downcast_ref::<EnvTransientError>() {
                        for p in &te.raced_paths {
                            self.failed_stamps.insert(p.clone());
                        }
                    }
                    for p in std::mem::take(&mut self.pending_watch_paths) {
                        if !decode_failed_paths.contains(p.as_path()) {
                            self.failed_stamps.insert(p);
                        }
                    }
                }
                // `cancelled` / `timed_out` when a stop was requested, else `failed`.
                report["state"] = json!(error
                    .downcast_ref::<Stopped>()
                    .map_or("failed", |s| s.0.name()));
                report["error"] = json!(format!("{error:#}"));
                self.finish(report);
                return Decision::Discard(None);
            }
        };
        report["hash_ms"] = json!(built.hash_ms);
        report["build_ms"] = json!(built.build_ms);
        report["files_changed"] = json!(built.files_changed);
        if let Some(stop) = built.stopped {
            for p in std::mem::take(&mut self.pending_watch_paths) {
                self.failed_stamps.insert(p);
            }
            for p in built.env_rearm_paths {
                self.failed_stamps.insert(p);
            }
            // Same report as a job stopped before building; the hashes are not accepted.
            report["state"] = json!(stop.name());
            report["error"] = json!(Stopped(stop).to_string());
            self.finish(report);
            return Decision::Discard(built.runtime.map(Box::new));
        }
        self.pending_watch_paths.clear();
        for p in built.env_rearm_paths {
            self.failed_stamps.insert(p);
        }
        self.failed_env_hashes
            .retain(|path, bad_hash| built.env_hashes_by_path.get(path) == Some(bad_hash));
        let Some(next) = built.runtime else {
            report["state"] = json!("unchanged");
            self.hashes = built.hashes;
            self.finish(report);
            return Decision::Discard(None);
        };
        if busy || built.rev != current.rev || built.session != current.runtime_session {
            report["state"] = json!("superseded");
            self.finish(report);
            return Decision::Discard(Some(Box::new(next)));
        }
        match compare(current, &next) {
            Err(reason) => {
                report["state"] = json!("refused");
                report["error"] = json!(format!(
                    "skeleton changed, reload refused (re-open the pack or keep bone names and order): {reason}"
                ));
                self.finish(report);
                Decision::Discard(Some(Box::new(next)))
            }
            Ok(mut changed) => {
                changed.extend(built.env_changed);
                if changed.is_empty() && built.first {
                    // No baseline yet and the same content keys: nothing to swap.
                    report["state"] = json!("unchanged");
                    self.hashes = built.hashes;
                    self.finish(report);
                    return Decision::Discard(Some(Box::new(next)));
                }
                // Files changed since the last accepted reload. With no live player using them
                // (models only spawned later, a texture the keys did not change) the rebuilt
                // runtime is still adopted, so later spawns and rebuilds see the new files.
                report["state"] = json!("reloaded");
                report["changed"] = json!(changed);
                self.hashes = built.hashes;
                self.pending = Some(report);
                Decision::Adopt(Box::new(next))
            }
        }
    }

    /// The adoption of a `Decision::Adopt` finished (`adopt_ms` on the main thread).
    pub(crate) fn adopted(&mut self, result: Result<()>, adopt_ms: f64) {
        let mut report = self.pending.take().unwrap_or_else(|| json!({}));
        report["adopt_ms"] = json!(adopt_ms);
        if let Err(error) = result {
            report["state"] = json!("failed");
            report["error"] = json!(format!("{error:#}"));
            // The new files were not accepted; the next reload compares against the old ones.
            self.hashes.clear();
        }
        self.finish(report);
    }

    fn finish(&mut self, report: Value) {
        self.reloads += 1;
        self.last = Some(report);
    }

    /// One line for the console / editor status.
    pub(crate) fn summary(&self) -> Option<String> {
        let last = self.last.as_ref()?;
        let state = last["state"].as_str().unwrap_or("?");
        let ms = last["elapsed_ms"].as_f64().unwrap_or(0.0);
        Some(match state {
            "reloaded" => format!(
                "Assets reloaded ({}) in {ms:.0} ms",
                last["changed"]
                    .as_array()
                    .map(|c| c
                        .iter()
                        .filter_map(Value::as_str)
                        .collect::<Vec<_>>()
                        .join(", "))
                    .unwrap_or_default()
            ),
            "unchanged" => format!("Assets unchanged (content hash) · {ms:.0} ms"),
            _ => format!(
                "Asset reload {state}: {}",
                last["error"].as_str().unwrap_or("")
            ),
        })
    }

    /// `observe` metrics (`assets_reload`).
    pub(crate) fn observation(&self) -> Value {
        json!({
            "watch":self.watch,
            "watch_poll_ms_max":self.watch_poll_ms,
            "watch_scan_ms_max":self.watch_scan_ms,
            "watch_scan":self.scanning.as_ref().map(|j| j.observation()),
            "watch_error":self.watch_error,
            "running":self.job.as_ref().map(|(_, j)| j.observation()),
            "last":self.last,
            "reloads":self.reloads,
            "timeout_ms":RELOAD_TIMEOUT.as_millis() as u64,
        })
    }

    /// The running job for the editor's job list: the reload, else a running `watch` scan.
    pub(crate) fn job_observation(&self) -> Option<Value> {
        self.job
            .as_ref()
            .map(|(_, j)| j.observation())
            .or_else(|| self.scanning.as_ref().map(Job::observation))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axiom_animation::{Bone, Skeleton, Trs};

    fn skeleton(bones: &[(&str, Option<usize>)]) -> axiom_animation::CompiledSkeleton {
        Skeleton {
            bones: bones
                .iter()
                .map(|(id, parent)| Bone {
                    id: (*id).into(),
                    aliases: vec![],
                    parent: *parent,
                    rest: Trs::default(),
                    inverse_bind: glam::Mat4::IDENTITY,
                })
                .collect(),
        }
        .compile()
        .unwrap()
    }

    /// A lightmap nothing shows is not decoded by a reload, but whoever holds an old upload of it
    /// loads the new file.
    #[test]
    fn a_reload_does_not_decode_a_lightmap_at_zero() {
        let dir = std::env::temp_dir().join(format!("axiom_dormant_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let dir = dir.canonicalize().unwrap();
        let path = dir.join("lamp.hdr");
        let write = |last: &[u8]| {
            let width = last.len() / 4;
            let head = format!("#?RADIANCE\nFORMAT=32-bit_rle_rgbe\n\n-Y 1 +X {width}\n");
            std::fs::write(&path, [head.as_bytes(), last].concat()).unwrap();
        };
        write(b"\x80\x80\x80\x80");
        let name = path.to_string_lossy().into_owned();
        axiom_core::record_verified_env_path(name.clone(), dir.clone());
        let mut world = axiom_core::World::empty("dormant");
        for capability in ["core", "render"] {
            world.capabilities.insert(capability.into(), 1);
        }
        let lightmaps = json!({
            "maps": {"lamp": {"path": name}},
            "weights": {"lamp": {"value": 0}}
        });
        world.resources.insert("render.lightmaps".into(), lightmaps);
        let mut floor = axiom_core::Entity::new("floor");
        for (component, value) in [
            ("core.transform", json!({})),
            ("render.geometry", json!({"shape": "plane"})),
            ("render.lightmap", json!({"map": "lamp", "weight": "lamp"})),
        ] {
            floor.components.insert(component.into(), value);
        }
        world.entities.push(floor);
        let runtime = WorldRuntime::new(world, 1, crate::installed_registry()).unwrap();
        let mut reload = Reload::default();
        // The first reload has nothing to compare with.
        for (texel, adopt) in [(b"\x80\x80\x80\x80", false), (b"\x90\x80\x80\x80", true)] {
            write(texel);
            let token = crate::ibl::publish_token();
            reload.start(&runtime, "command").unwrap();
            let adopted = matches!(finish(&mut reload, &runtime), Decision::Adopt(_));
            assert_eq!(adopted, adopt);
            if adopted {
                reload.adopted(Ok(()), 0.0);
            }
            assert!(crate::ibl::try_cached_file_sig(&path).is_none());
            assert!(crate::ibl::published_since(&name, token));
        }
        // The same bytes again: nothing to do, but what uploads there are do not count.
        let token = crate::ibl::publish_token();
        reload.start(&runtime, "command").unwrap();
        assert!(matches!(
            finish(&mut reload, &runtime),
            Decision::Discard(None)
        ));
        assert!(crate::ibl::published_since(&name, token));
        // Another size: the world has to know, also from a first reload.
        write(&[0x80; 8]);
        let mut reload = Reload::default();
        reload.start(&runtime, "command").unwrap();
        let Decision::Adopt(next) = finish(&mut reload, &runtime) else {
            panic!("the world with the new size was not adopted");
        };
        reload.adopted(Ok(()), 0.0);
        assert!(crate::ibl::try_cached_file_sig(&path).is_none());
        reload.start(&next, "command").unwrap();
        assert!(matches!(
            finish(&mut reload, &next),
            Decision::Discard(None)
        ));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn skeletons_match_by_bone_ids_and_parents_in_order() {
        let a = skeleton(&[("root", None), ("head", Some(0))]);
        assert_eq!(skeleton_change(&a, &a.clone()), None);
        let renamed = skeleton(&[("root", None), ("face", Some(0))]);
        assert!(skeleton_change(&a, &renamed).unwrap().contains("head"));
        let longer = skeleton(&[("root", None), ("head", Some(0)), ("hat", Some(1))]);
        assert_eq!(
            skeleton_change(&a, &longer).as_deref(),
            Some("bone count 2 -> 3")
        );
        let reparented = skeleton(&[("root", None), ("head", None)]);
        assert!(skeleton_change(&a, &reparented).is_some());
    }

    /// Waits for the job (test only; the app polls once per frame).
    fn finish(reload: &mut Reload, runtime: &WorldRuntime) -> Decision {
        let deadline = Instant::now() + Duration::from_secs(120);
        loop {
            if let Some((result, ms)) = reload.poll() {
                return reload.decide(result, ms, runtime, false);
            }
            assert!(Instant::now() < deadline, "reload never finished");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// Polls `watch_due` like the frame loop until the scan it started (if any) reported.
    fn watch_scan(reload: &mut Reload, runtime: &WorldRuntime) -> bool {
        let deadline = Instant::now() + Duration::from_secs(30);
        let mut due = reload.watch_due(runtime);
        while reload.scanning.is_some() {
            assert!(Instant::now() < deadline, "watch scan never finished");
            std::thread::sleep(Duration::from_millis(2));
            due = reload.watch_due(runtime);
        }
        due
    }

    #[test]
    fn watch_scan_lists_each_folder_once_and_matches_the_per_model_stamp() {
        let dir = std::env::temp_dir().join(format!("axiom-reload-scan-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("textures")).unwrap();
        for (name, bytes) in [
            ("a.glb", &b"a"[..]),
            ("b.glb", b"bb"),
            ("textures/t.png", b"t"),
        ] {
            std::fs::write(dir.join(name), bytes).unwrap();
        }
        let source = |name: &str| -> Source {
            serde_json::from_value(json!({"path":dir.join(name)})).unwrap()
        };
        let progress = crate::jobs::Progress::default();
        let paths = vec![dir.join("a.glb"), dir.join("b.glb")];
        let stamps = scan(paths, &progress);
        // Two models in one folder: one listing.
        assert_eq!(progress.total(), 1);
        for (path, _, stamp) in stamps {
            let name = path.file_name().unwrap().to_str().unwrap().to_owned();
            // Same stamp as the per-model companions + own file the watch compared before.
            let mut expected = companions(&source(&name)).unwrap();
            let meta = std::fs::metadata(&path).unwrap();
            expected.push((path.clone(), meta.len(), meta.modified().ok()));
            assert_eq!(stamp.unwrap(), expected, "{name}");
        }
        // Cancelled before the first folder: nothing is listed.
        progress.cancel();
        assert!(scan(vec![dir.join("a.glb")], &progress).is_empty());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// The watch scan keeps the per-model bound (512 files besides the model), and a model
    /// it cannot stamp is reported, not silently left unwatched.
    #[test]
    fn a_flat_folder_with_512_companions_is_watched_and_one_more_is_reported() {
        let dir = std::env::temp_dir().join(format!("axiom-reload-bound-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let model = dir.join("model.glb");
        std::fs::write(&model, b"m").unwrap();
        for i in 0..FOLDER_FILES {
            std::fs::write(dir.join(format!("c{i}.bin")), b"c").unwrap();
        }
        let source: Source = serde_json::from_value(json!({"path":model})).unwrap();
        let progress = crate::jobs::Progress::default();
        let stamps = scan(vec![model.clone()], &progress);
        let mut expected = companions(&source).unwrap();
        assert_eq!(expected.len(), FOLDER_FILES);
        let meta = std::fs::metadata(&model).unwrap();
        expected.push((model.clone(), meta.len(), meta.modified().ok()));
        assert_eq!(stamps[0].2.as_ref().unwrap(), &expected);
        // One more file: over the bound for the importer key and for the watch alike.
        std::fs::write(dir.join("extra.bin"), b"x").unwrap();
        assert!(companions(&source).is_err());
        assert!(scan(vec![model.clone()], &progress)[0].2.is_err());
        let runtime = WorldRuntime::new(
            axiom_core::World::empty("w"),
            1,
            crate::installed_registry(),
        )
        .unwrap();
        let mut reload = Reload {
            watch: true,
            ..Default::default()
        };
        let paths = vec![model.clone()];
        reload.scanning = Some(
            Job::spawn("asset_watch", "model files", SCAN_TIMEOUT, move |p| {
                scan(paths, p)
            })
            .unwrap(),
        );
        assert!(reload.job_observation().unwrap()["kind"] == "asset_watch");
        assert!(!watch_scan(&mut reload, &runtime));
        let error = reload.take_watch_error().expect("reported");
        assert!(error.contains("more than 512 files"), "{error}");
        assert!(reload.take_watch_error().is_none(), "reported once");
        assert!(reload.observation()["watch_error"].is_string());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_reload_cancelled_after_its_build_finished_is_not_adopted() {
        let mut reload = Reload::default();
        let (built, finish) = std::sync::mpsc::channel::<()>();
        reload.job = Some((
            "command",
            Job::spawn("asset_reload", "test", RELOAD_TIMEOUT, move |_| {
                // The build is past its last cancellation check and finishes anyway.
                let _ = finish.recv_timeout(Duration::from_secs(20));
                let runtime = WorldRuntime::new(
                    axiom_core::World::empty("w"),
                    1,
                    crate::installed_registry(),
                )?;
                Ok(Built {
                    rev: 1,
                    session: "s".into(),
                    hashes: BTreeMap::from([("m".into(), 7)]),
                    files_changed: vec!["m".into()],
                    env_changed: vec![],
                    env_rearm_paths: vec![],
                    env_hashes_by_path: BTreeMap::new(),
                    first: false,
                    runtime: Some(runtime),
                    hash_ms: 0.0,
                    build_ms: 0.0,
                    stopped: None,
                })
            })
            .unwrap(),
        ));
        // The protocol replied `cancelled: true`.
        assert!(reload.cancel());
        drop(built);
        let deadline = Instant::now() + Duration::from_secs(20);
        let (result, ms) = loop {
            if let Some(done) = reload.poll() {
                break done;
            }
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(2));
        };
        let runtime = WorldRuntime::new(
            axiom_core::World::empty("w"),
            1,
            crate::installed_registry(),
        )
        .unwrap();
        // The built runtime is handed back to be freed off the main thread (`retire`), not
        // dropped inside `poll`.
        assert!(matches!(
            reload.decide(result, ms, &runtime, false),
            Decision::Discard(Some(_))
        ));
        let last = reload.last.clone().unwrap();
        assert_eq!(last["state"], "cancelled", "{last}");
        // Its hashes were not accepted as the new baseline.
        assert!(reload.hashes.is_empty());
        // A build that finished past the watchdog deadline, queued before the next poll: a
        // timeout, not adopted.
        reload.job = Some((
            "command",
            Job::spawn("asset_reload", "test", Duration::from_millis(20), |_| {
                std::thread::sleep(Duration::from_millis(60));
                Ok(Built {
                    rev: 1,
                    session: "s".into(),
                    hashes: BTreeMap::from([("m".into(), 7)]),
                    files_changed: vec!["m".into()],
                    env_changed: vec![],
                    env_rearm_paths: vec![],
                    env_hashes_by_path: BTreeMap::new(),
                    first: false,
                    runtime: None,
                    hash_ms: 0.0,
                    build_ms: 0.0,
                    stopped: None,
                })
            })
            .unwrap(),
        ));
        std::thread::sleep(Duration::from_millis(300));
        let (result, ms) = reload.poll().expect("queued");
        assert!(matches!(
            reload.decide(result, ms, &runtime, false),
            Decision::Discard(None)
        ));
        assert_eq!(reload.last.as_ref().unwrap()["state"], "timed_out");
        assert!(reload.hashes.is_empty());
    }

    #[test]
    fn reload_keeps_state_for_the_same_skeleton_and_refuses_another() {
        let content = concat!(env!("CARGO_MANIFEST_DIR"), "/../../content");
        let dir = std::env::temp_dir().join(format!("axiom-reload-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let model = dir.join("model.glb");
        std::fs::copy(format!("{content}/mascot/axiom-short.glb"), &model).unwrap();
        std::fs::write(dir.join("manifest.json"), r#"{"id":"reload.test","version":1,"world":"world.json","capabilities":{"animation":1,"core":1,"render":1}}"#).unwrap();
        std::fs::write(
            dir.join("world.json"),
            json!({"schema_version":2,"id":"reload-test","title":"Reload test","capabilities":{"animation":1,"core":1,"render":1},
                "systems":["animation.evaluate"],
                "entities":[{"id":"hero","components":{"core.transform":{},"animation.player":{"asset":"m","clip":"idle"}}}],
                "scenes":[{"id":"s","active":true,"entities":["hero"]}],
                "resources":{"animation.library":{"assets":{"m":{"path":"model.glb"}}}}})
            .to_string(),
        )
        .unwrap();
        let registry = crate::installed_registry();
        let world = axiom_core::ContentPackage::load(&dir, &registry.authoring)
            .unwrap()
            .world;
        let mut runtime = WorldRuntime::new(world, 1, registry).unwrap();
        let input = crate::ActionMap::default();
        for _ in 0..90 {
            runtime.step(&input);
        }
        let player =
            |r: &WorldRuntime| r.observation().metrics["animation"]["players"]["hero"].clone();
        let before = player(&runtime);
        let mut reload = Reload::default();
        // Same bytes: the first reload builds (no baseline yet) and finds the same content key.
        reload.start(&runtime, "command").unwrap();
        assert!(reload.start(&runtime, "command").is_err(), "one at a time");
        assert!(matches!(
            finish(&mut reload, &runtime),
            Decision::Discard(Some(_))
        ));
        assert_eq!(reload.last.as_ref().unwrap()["state"], "unchanged");
        // Same bytes again: the hash baseline skips the build entirely.
        reload.start(&runtime, "command").unwrap();
        assert!(matches!(
            finish(&mut reload, &runtime),
            Decision::Discard(None)
        ));
        assert_eq!(reload.last.as_ref().unwrap()["files_changed"], json!([]));
        // The long-hair mascot: same rig, different mesh -> adopted, clip time kept.
        std::fs::copy(format!("{content}/mascot/axiom-long.glb"), &model).unwrap();
        reload.start(&runtime, "command").unwrap();
        let Decision::Adopt(next) = finish(&mut reload, &runtime) else {
            panic!("expected an adoption: {:?}", reload.last);
        };
        let old = runtime
            .adopt(Ok(*next), |_| Ok(()), Instant::now())
            .unwrap();
        drop(old);
        reload.adopted(Ok(()), 0.0);
        let after = player(&runtime);
        assert_eq!(reload.last.as_ref().unwrap()["state"], "reloaded");
        assert_eq!(reload.last.as_ref().unwrap()["changed"], json!(["hero: m"]));
        assert_ne!(after["vertices"], before["vertices"]);
        assert_eq!(after["time"], before["time"]);
        assert_eq!(after["clip"], "idle");
        // Watch: the first poll only records; a file added next to the model is a change.
        reload.set_watch(&runtime, true).unwrap();
        assert!(
            !watch_scan(&mut reload, &runtime),
            "first sight is not a change"
        );
        reload.last_poll = None;
        assert!(!watch_scan(&mut reload, &runtime));
        std::fs::write(dir.join("model.bin"), b"buffer").unwrap();
        assert!(!reload.watch_due(&runtime), "at most once per second");
        assert!(reload.scanning.is_none(), "no scan before the interval");
        reload.last_poll = None;
        // The scan is a job: the poll that starts it answers at once, a later one reports.
        assert!(!reload.watch_due(&runtime));
        assert!(reload.scanning.is_some());
        assert!(watch_scan(&mut reload, &runtime));
        reload.set_watch(&runtime, false).unwrap();
        assert!(!reload.watch_due(&runtime));
        // A different skeleton (the render-lab fighter): refused, the runtime keeps running.
        std::fs::copy(format!("{content}/render-lab/fighter.glb"), &model).unwrap();
        reload.start(&runtime, "command").unwrap();
        assert!(matches!(
            finish(&mut reload, &runtime),
            Decision::Discard(Some(_))
        ));
        let last = reload.last.clone().unwrap();
        assert_eq!(last["state"], "refused", "{last}");
        assert!(last["error"].as_str().unwrap().contains("skeleton changed"));
        assert_eq!(player(&runtime)["vertices"], after["vertices"]);
        // A missing file fails the job with the asset's path; nothing changes.
        std::fs::remove_file(&model).unwrap();
        reload.start(&runtime, "command").unwrap();
        assert!(matches!(
            finish(&mut reload, &runtime),
            Decision::Discard(None)
        ));
        let last = reload.last.clone().unwrap();
        assert_eq!(last["state"], "failed");
        assert!(
            last["error"].as_str().unwrap().contains("assets/m/path"),
            "{last}"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_running_reload_is_cancelled_between_files() {
        let mut reload = Reload::default();
        assert!(!reload.cancel());
        // A job that only waits for cancellation stands in for a slow hash.
        reload.job = Some((
            "command",
            Job::spawn("asset_reload", "test", RELOAD_TIMEOUT, |p| {
                while !p.cancelled() {
                    std::thread::sleep(Duration::from_millis(1));
                }
                Err(anyhow::anyhow!("asset reload cancelled"))
            })
            .unwrap(),
        ));
        assert!(reload.running());
        assert!(reload.observation()["running"]["kind"] == "asset_reload");
        assert!(reload.cancel());
        let deadline = Instant::now() + Duration::from_secs(20);
        let (result, _) = loop {
            if let Some(done) = reload.poll() {
                break done;
            }
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(2));
        };
        assert!(result.is_err());
        assert!(!reload.running());
    }

    #[test]
    fn content_hash_covers_bytes_and_options() {
        let dir = std::env::temp_dir().join(format!("axiom-reload-hash-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("m.glb");
        std::fs::write(&path, b"one").unwrap();
        let mut source: Source = serde_json::from_value(json!({"path":path})).expect("source");
        let first = content_hash(&source).unwrap();
        assert_eq!(first, content_hash(&source).unwrap());
        std::fs::write(&path, b"two").unwrap();
        let second = content_hash(&source).unwrap();
        assert_ne!(first, second);
        source.options.strict = true;
        assert_ne!(second, content_hash(&source).unwrap());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Hundreds of megabytes of lightmaps are not read once per second.
    #[test]
    fn a_watch_scan_reads_a_lightmap_again_only_when_its_time_or_size_changes() {
        let dir = std::env::temp_dir().join(format!("axiom_known_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let dir = dir.canonicalize().unwrap();
        let path = dir.join("lamp.hdr");
        let hour = SystemTime::now() - Duration::from_secs(3600);
        let write = |bytes: &[u8], time: SystemTime| {
            std::fs::write(&path, bytes).unwrap();
            let file = std::fs::File::options().write(true).open(&path).unwrap();
            file.set_modified(time).unwrap();
        };
        write(b"one", hour);
        axiom_core::record_verified_env_path(path.to_string_lossy().into_owned(), dir.clone());
        let known = KnownHashes::default();
        let hash = |atlas: bool| {
            let paths = BTreeSet::from([path.clone()]);
            let atlases = if atlas {
                paths.clone()
            } else {
                BTreeSet::new()
            };
            let (all, known) = (vec![path.clone()], known.clone());
            let mut job = Job::spawn("asset_watch", "known", SCAN_TIMEOUT, move |p| {
                scan_files(all, paths, atlases, known, p)
            })
            .unwrap();
            let done = job.poll_within(Duration::from_secs(30));
            let Some(Outcome::Done { value, .. }) = done else {
                panic!("the scan did not finish");
            };
            value[0].2.clone().map(|stamp| stamp[0].1)
        };
        let one = hash(true).unwrap();
        write(b"two", hour);
        assert_eq!(hash(true).unwrap(), one);
        // A sky is read every time.
        assert_ne!(hash(false).unwrap(), one);
        write(b"two", hour + Duration::from_secs(5));
        let two = hash(true).unwrap();
        assert_ne!(two, one);
        // One that was written just now is not relied on.
        let now = SystemTime::now() + Duration::from_secs(60);
        write(b"six", now);
        assert_ne!(hash(true).unwrap(), two);
        write(b"two", now);
        assert_eq!(hash(true).unwrap(), two);
        std::fs::remove_file(&path).unwrap();
        assert!(hash(true).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn watch_triggers_reload_when_missing_hdri_is_repaired_after_startup() {
        let dir = std::env::temp_dir().join(format!(
            "axiom-reload-hdr-recover-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let hdr = dir.join("sky.hdr");
        let runtime = WorldRuntime::new(
            axiom_core::World::empty("w"),
            1,
            crate::installed_registry(),
        )
        .unwrap();
        let mut reload = Reload {
            watch: true,
            ..Default::default()
        };
        let hdr_bytes = b"#?RADIANCE\nFORMAT=32-bit_rle_rgbe\n\n-Y 1 +X 1\n\x80\x80\x80\x80";
        std::fs::write(&hdr, hdr_bytes).unwrap();
        let hdr_canon = hdr.canonicalize().unwrap();
        let dir_canon = dir.canonicalize().unwrap();
        let hdr_str = hdr_canon.to_string_lossy().into_owned();
        axiom_core::record_verified_env_path(hdr_str.clone(), dir_canon);
        let _ = std::fs::remove_file(&hdr_canon);
        let env_set = std::collections::BTreeSet::from([hdr_canon.clone()]);
        // Poll 1: file missing -> scan fails, returns false, records `hdr_canon` in `failed_stamps`.
        let p1 = vec![hdr_canon.clone()];
        let e1 = env_set.clone();
        reload.scanning = Some(
            Job::spawn("asset_watch", "hdr missing", SCAN_TIMEOUT, move |p| {
                scan_with_env(p1, e1, p)
            })
            .unwrap(),
        );
        assert!(!watch_scan(&mut reload, &runtime));
        assert!(reload.failed_stamps.contains(&hdr_canon));
        // Repair the missing file on disk -> next scan MUST return `true`!
        std::fs::write(&hdr_canon, hdr_bytes).unwrap();
        let orig_mtime = std::fs::metadata(&hdr_canon).unwrap().modified().unwrap();
        let p2 = vec![hdr_canon.clone()];
        let e2 = env_set.clone();
        reload.scanning = Some(
            Job::spawn("asset_watch", "hdr repaired", SCAN_TIMEOUT, move |p| {
                scan_with_env(p2, e2, p)
            })
            .unwrap(),
        );
        assert!(
            watch_scan(&mut reload, &runtime),
            "first successful scan after a startup scan error must trigger reload"
        );
        assert!(!reload.failed_stamps.contains(&hdr_canon));
        // Delete file again (triggers failure) then restore IDENTICAL bytes & IDENTICAL mtime
        // (same stamp as before!) -> next scan MUST STILL return `true` because `recovered == true`!
        let _ = std::fs::remove_file(&hdr_canon);
        let p3 = vec![hdr_canon.clone()];
        let e3 = env_set.clone();
        reload.scanning = Some(
            Job::spawn("asset_watch", "hdr vanished", SCAN_TIMEOUT, move |p| {
                scan_with_env(p3, e3, p)
            })
            .unwrap(),
        );
        assert!(!watch_scan(&mut reload, &runtime));
        assert!(reload.failed_stamps.contains(&hdr_canon));
        {
            use std::io::Write;
            let mut f = std::fs::File::create(&hdr_canon).unwrap();
            f.write_all(hdr_bytes).unwrap();
            f.sync_all().unwrap();
            f.set_modified(orig_mtime).unwrap();
        }
        let p4 = vec![hdr_canon.clone()];
        let e4 = env_set.clone();
        reload.scanning = Some(
            Job::spawn(
                "asset_watch",
                "hdr restored identical",
                SCAN_TIMEOUT,
                move |p| scan_with_env(p4, e4, p),
            )
            .unwrap(),
        );
        assert!(
            watch_scan(&mut reload, &runtime),
            "restoring identical stamp after transient failure must still trigger reload"
        );

        // P1-2 end-to-end: if `Reload::start` fails while the file is temporarily unreadable
        // after `watch_due` already recorded the recovered stamp, `decide` must re-arm
        // `failed_stamps` so the NEXT scan (with the exact same stamp!) STILL triggers reload
        // and recovers the HDRI into `IMAGE_CACHE`!
        let mut env_world = axiom_core::World::empty("w_env");
        env_world.capabilities.insert("core".into(), 1);
        env_world.capabilities.insert("render".into(), 1);
        env_world.resources.insert(
            "render.environment".into(),
            json!({ "sky": { "mode": "equirectangular", "path": hdr_str } }),
        );
        let env_rt = WorldRuntime::new(env_world, 1, crate::installed_registry()).unwrap();
        crate::ibl::invalidate_cached_image(&hdr_canon);
        // Make file temporarily missing right before `Reload::start` runs:
        let _ = std::fs::remove_file(&hdr_canon);
        reload.start(&env_rt, "watch").unwrap();
        let (res, ms) = loop {
            if let Some(done) = reload.poll() {
                break done;
            }
            std::thread::sleep(Duration::from_millis(5));
        };
        assert!(res.is_err(), "reload must fail while file is unreadable");
        assert!(matches!(
            reload.decide(res, ms, &env_rt, false),
            Decision::Discard(None)
        ));
        assert!(
            reload.failed_stamps.contains(&hdr_canon),
            "failed reload must re-arm failed_stamps instead of consuming the recovery event"
        );
        // Restore file with IDENTICAL bytes and IDENTICAL mtime before next watch scan!
        {
            use std::io::Write;
            let mut f = std::fs::File::create(&hdr_canon).unwrap();
            f.write_all(hdr_bytes).unwrap();
            f.sync_all().unwrap();
            f.set_modified(orig_mtime).unwrap();
        }
        let p5 = vec![hdr_canon.clone()];
        let e5 = env_set;
        reload.scanning = Some(
            Job::spawn(
                "asset_watch",
                "hdr retry same stamp",
                SCAN_TIMEOUT,
                move |p| scan_with_env(p5, e5, p),
            )
            .unwrap(),
        );
        assert!(
            watch_scan(&mut reload, &env_rt),
            "next scan with identical stamp after failed reload MUST re-trigger reload"
        );
        reload.start(&env_rt, "watch").unwrap();
        let (res2, ms2) = loop {
            if let Some(done) = reload.poll() {
                break done;
            }
            std::thread::sleep(Duration::from_millis(5));
        };
        assert!(
            res2.is_ok(),
            "retry reload must succeed once file is readable"
        );
        let _ = reload.decide(res2, ms2, &env_rt, false);
        assert!(
            crate::ibl::try_cached_file_sig(&hdr_canon).is_some(),
            "recovered HDRI must be cached after retry reload succeeds"
        );

        // Round 8 P1-1: Two watched HDRIs (`a_corrupt.hdr` corrupt, `b_valid.hdr` valid) change
        // in the same scan -> Reload 1 fails on `a` (caching `b` and recording `failed_env_hashes`
        // for `a`), re-arms `b`; Reload 2 skips `a` and succeeds on `b`; Scan 3 returns `false`
        // (ZERO infinite retry loop!).
        let a_hdr = dir.join("a_corrupt.hdr");
        let b_hdr = dir.join("b_valid.hdr");
        std::fs::write(&a_hdr, b"not-radiance-bytes").unwrap();
        std::fs::write(&b_hdr, hdr_bytes).unwrap();
        let a_canon = a_hdr.canonicalize().unwrap();
        let b_canon = b_hdr.canonicalize().unwrap();
        let a_str = a_canon.to_string_lossy().into_owned();
        let b_str = b_canon.to_string_lossy().into_owned();
        let dir_canon2 = dir.canonicalize().unwrap();
        axiom_core::record_verified_env_path(a_str.clone(), dir_canon2.clone());
        axiom_core::record_verified_env_path(b_str.clone(), dir_canon2);
        crate::ibl::invalidate_cached_image(&a_canon);
        crate::ibl::invalidate_cached_image(&b_canon);

        let mut two_world = axiom_core::World::empty("w_two_env");
        two_world.capabilities.insert("core".into(), 1);
        two_world.capabilities.insert("render".into(), 1);
        two_world.resources.insert(
            "render.environment".into(),
            json!({ "sky": { "mode": "equirectangular", "path": a_str } }),
        );
        two_world.entities.push(axiom_core::Entity {
            id: "probe_b".into(),
            label: None,
            prefab: None,
            tags: vec![],
            components: [
                ("core.transform".into(), json!({})),
                (
                    "render.reflection_probe".into(),
                    json!({
                        "box_extents": [5.0, 5.0, 5.0],
                        "source": { "mode": "equirectangular", "path": b_str }
                    }),
                ),
            ]
            .into_iter()
            .collect(),
        });
        let two_rt = WorldRuntime::new(two_world, 1, crate::installed_registry()).unwrap();
        let mut two_reload = Reload {
            watch: true,
            ..Default::default()
        };
        let two_paths = vec![a_canon.clone(), b_canon.clone()];
        let two_env: std::collections::BTreeSet<PathBuf> = two_paths.iter().cloned().collect();
        // Seed baseline failed_stamps so both report changed in scan 1.
        two_reload.failed_stamps.insert(a_canon.clone());
        two_reload.failed_stamps.insert(b_canon.clone());
        let (tp1, te1) = (two_paths.clone(), two_env.clone());
        two_reload.scanning = Some(
            Job::spawn("asset_watch", "two changed", SCAN_TIMEOUT, move |p| {
                scan_with_env(tp1, te1, p)
            })
            .unwrap(),
        );
        assert!(watch_scan(&mut two_reload, &two_rt));
        two_reload.start(&two_rt, "watch").unwrap();
        let (r1, m1) = loop {
            if let Some(d) = two_reload.poll() {
                break d;
            }
            std::thread::sleep(Duration::from_millis(5));
        };
        assert!(r1.is_err(), "batch with corrupt a_corrupt.hdr must fail");
        let _ = two_reload.decide(r1, m1, &two_rt, false);
        assert!(
            crate::ibl::try_cached_file_sig(&b_canon).is_some(),
            "valid sibling b_valid.hdr must still decode and cache in same batch"
        );
        assert!(
            !two_reload.failed_stamps.contains(&a_canon),
            "corrupt a_corrupt.hdr must be disarmed"
        );
        assert!(
            two_reload.failed_stamps.contains(&b_canon),
            "valid sibling b_valid.hdr must be re-armed for follow-up adopt"
        );
        // Scan 2 triggers reload for `b_valid.hdr` alone (skipping known-bad `a_corrupt.hdr`):
        let (tp2, te2) = (two_paths.clone(), two_env.clone());
        two_reload.scanning = Some(
            Job::spawn("asset_watch", "two follow-up", SCAN_TIMEOUT, move |p| {
                scan_with_env(tp2, te2, p)
            })
            .unwrap(),
        );
        assert!(watch_scan(&mut two_reload, &two_rt));
        two_reload.start(&two_rt, "watch").unwrap();
        let (r2, m2) = loop {
            if let Some(d) = two_reload.poll() {
                break d;
            }
            std::thread::sleep(Duration::from_millis(5));
        };
        assert!(
            r2.is_ok(),
            "follow-up reload must skip known-bad a_corrupt.hdr and succeed on b_valid.hdr"
        );
        let _ = two_reload.decide(r2, m2, &two_rt, false);
        // Scan 3 with unchanged disk stamps MUST return `false` (no infinite loop!).
        let (tp3, te3) = (two_paths.clone(), two_env.clone());
        two_reload.scanning = Some(
            Job::spawn("asset_watch", "two settled", SCAN_TIMEOUT, move |p| {
                scan_with_env(tp3, te3, p)
            })
            .unwrap(),
        );
        assert!(
            !watch_scan(&mut two_reload, &two_rt),
            "settled watcher must NOT spin infinitely when one sibling HDRI is corrupt"
        );

        // Round 9 P1-2: Remove `a_canon` (missing!) AND update `b_canon` with new valid bytes ->
        // scan sees `b` changed, reload MUST NOT abort on missing `a`, adopts `b` cleanly, and
        // next scan with `a` still missing & `b` unchanged MUST return `false` (no retry spin!).
        let _ = std::fs::remove_file(&a_canon);
        let hdr_bytes_v2 = b"#?RADIANCE\nFORMAT=32-bit_rle_rgbe\n\n-Y 1 +X 1\n\x90\x88\x78\x80";
        std::fs::write(&b_canon, hdr_bytes_v2).unwrap();
        let (tp4, te4) = (two_paths.clone(), two_env.clone());
        two_reload.scanning = Some(
            Job::spawn(
                "asset_watch",
                "a missing b updated",
                SCAN_TIMEOUT,
                move |p| scan_with_env(tp4, te4, p),
            )
            .unwrap(),
        );
        assert!(
            watch_scan(&mut two_reload, &two_rt),
            "updating readable sibling b while a is missing must trigger reload"
        );
        two_reload.start(&two_rt, "watch").unwrap();
        let (r3, m3) = loop {
            if let Some(d) = two_reload.poll() {
                break d;
            }
            std::thread::sleep(Duration::from_millis(5));
        };
        assert!(
            r3.is_ok(),
            "missing sibling a must NOT abort reload of readable sibling b"
        );
        let _ = two_reload.decide(r3, m3, &two_rt, false);
        assert!(
            two_reload.failed_stamps.contains(&a_canon),
            "missing sibling a must remain armed in failed_stamps for when it returns"
        );
        assert!(
            !two_reload.failed_stamps.contains(&b_canon),
            "adopted sibling b must be disarmed"
        );
        let (tp5, te5) = (two_paths.clone(), two_env.clone());
        two_reload.scanning = Some(
            Job::spawn(
                "asset_watch",
                "a still missing b settled",
                SCAN_TIMEOUT,
                move |p| scan_with_env(tp5, te5, p),
            )
            .unwrap(),
        );
        assert!(
            !watch_scan(&mut two_reload, &two_rt),
            "watcher must NOT spin while sibling a stays missing and b is already adopted"
        );

        // Round 10 P1-1: Restore `a_canon` (valid), let both settle, then delete `a_canon` while
        // leaving `b_canon` in the SAME directory completely unchanged -> scan MUST return `false`
        // (deleting A does not dirty B's standalone env stamp or trap B in a retry loop!).
        std::fs::write(&a_canon, hdr_bytes).unwrap();
        let (tp6, te6) = (two_paths.clone(), two_env.clone());
        two_reload.scanning = Some(
            Job::spawn("asset_watch", "a restored", SCAN_TIMEOUT, move |p| {
                scan_with_env(tp6, te6, p)
            })
            .unwrap(),
        );
        assert!(watch_scan(&mut two_reload, &two_rt));
        two_reload.start(&two_rt, "watch").unwrap();
        let (r4, m4) = loop {
            if let Some(d) = two_reload.poll() {
                break d;
            }
            std::thread::sleep(Duration::from_millis(5));
        };
        assert!(r4.is_ok());
        let _ = two_reload.decide(r4, m4, &two_rt, false);
        // Now delete `a_canon` while leaving `b_canon` unchanged in the exact same directory!
        let _ = std::fs::remove_file(&a_canon);
        two_reload.scanning = Some(
            Job::spawn(
                "asset_watch",
                "a deleted b unchanged",
                SCAN_TIMEOUT,
                move |p| scan_with_env(two_paths, two_env, p),
            )
            .unwrap(),
        );
        assert!(
            !watch_scan(&mut two_reload, &two_rt),
            "deleting sibling a must NOT dirty unchanged sibling b or trigger a retry loop"
        );

        // Round 10 P1-3: `failed_env_hashes` is keyed by canonical path (never synthetic index),
        // so failing PNG bytes at `a_corrupt.hdr` MUST NOT suppress `sky.png` with identical bytes!
        let mut png_bytes = Vec::new();
        {
            let mut enc = png::Encoder::new(&mut png_bytes, 1, 1);
            enc.set_color(png::ColorType::Rgba);
            enc.set_depth(png::BitDepth::Eight);
            let mut w = enc.write_header().unwrap();
            w.write_image_data(&[255, 128, 64, 255]).unwrap();
        }
        let png_path = dir.join("sky.png");
        std::fs::write(&png_path, &png_bytes).unwrap();
        let png_canon = png_path.canonicalize().unwrap();
        let png_str = png_canon.to_string_lossy().into_owned();
        axiom_core::record_verified_env_path(png_str.clone(), dir.canonicalize().unwrap());
        crate::ibl::invalidate_cached_image(&png_canon);
        let png_hash = crate::ibl::hash_env_bytes(&png_bytes);
        // Record a decode failure for `png_hash` under `a_canon` (`.hdr`):
        let mut png_reload = Reload::default();
        png_reload
            .failed_env_hashes
            .insert(a_canon.clone(), png_hash);
        let mut png_world = axiom_core::World::empty("w_png");
        png_world.capabilities.insert("core".into(), 1);
        png_world.capabilities.insert("render".into(), 1);
        png_world.resources.insert(
            "render.environment".into(),
            json!({ "sky": { "mode": "equirectangular", "path": png_str } }),
        );
        let png_rt = WorldRuntime::new(png_world, 1, crate::installed_registry()).unwrap();
        png_reload.start(&png_rt, "command").unwrap();
        let (rp, mp) = loop {
            if let Some(d) = png_reload.poll() {
                break d;
            }
            std::thread::sleep(Duration::from_millis(5));
        };
        assert!(
            rp.is_ok(),
            "sky.png must NOT be suppressed by prior decode failure on sky.hdr with same PNG bytes"
        );
        let _ = png_reload.decide(rp, mp, &png_rt, false);
        assert!(
            crate::ibl::try_cached_file_sig(&png_canon).is_some(),
            "sky.png must decode and cache cleanly"
        );

        // Round 13 P1-1 & P1-2: Even when watch already recorded A's exact stamp and a manual or
        // detached reload later populated `IMAGE_CACHE` with different bytes B before disk was
        // restored to A (same mtime + same stamp), `watch_due` detects `cached_bytes_hash != disk`
        // and triggers reconciliation immediately!
        let mut watch_cache_test = Reload {
            watch: true,
            ..Default::default()
        };
        let (hash_a, mtime_a) = env_file_stamp(&b_canon).unwrap();
        // Watch records settled stamp for A (`b_canon` currently has `hdr_bytes_v2`).
        watch_cache_test
            .stamps
            .insert(b_canon.clone(), vec![(b_canon.clone(), hash_a, mtime_a)]);
        // Simulate a manual/detached reload caching DIFFERENT bytes (`hdr_bytes`) at `b_canon`:
        std::fs::write(&b_canon, hdr_bytes).unwrap();
        crate::ibl::invalidate_cached_image(&b_canon);
        let cached_b = crate::ibl::load_equirectangular(&b_canon).unwrap();
        assert_ne!(cached_b.bytes_hash, hash_a);
        // Restore A (`hdr_bytes_v2`) with IDENTICAL mtime (`mtime_a`) before next watch scan!
        {
            use std::io::Write;
            let mut f = std::fs::File::create(&b_canon).unwrap();
            f.write_all(hdr_bytes_v2).unwrap();
            f.sync_all().unwrap();
            if let Some(mt) = mtime_a {
                f.set_modified(mt).unwrap();
            }
        }
        let pb = vec![b_canon.clone()];
        let eb = std::collections::BTreeSet::from([b_canon.clone()]);
        watch_cache_test.scanning = Some(
            Job::spawn(
                "asset_watch",
                "cache mismatch A vs B",
                SCAN_TIMEOUT,
                move |p| scan_with_env(pb, eb, p),
            )
            .unwrap(),
        );
        assert!(
            watch_scan(&mut watch_cache_test, &two_rt),
            "watch_due MUST detect cached bytes mismatch even when disk stamp matches prior A stamp"
        );

        // Round 14 P1: Watcher records valid A (`b_canon` with `hdr_bytes_v2`, `mtime_a`), watch
        // is paused, A is replaced by corrupt bytes B, manual `asset.reload` runs and fails
        // (leaving `IMAGE_CACHE` empty, `failed_env_hashes[b_canon] == hash_B`, and
        // `env_path_needs_recovery(&b_canon) == true`), then A is restored with IDENTICAL
        // `mtime_a` and watch resumes -> `watch_due` MUST trigger reload and recover A into cache!
        let mut p14_world = axiom_core::World::empty("w_p14");
        p14_world.capabilities.insert("core".into(), 1);
        p14_world.capabilities.insert("render".into(), 1);
        p14_world.resources.insert(
            "render.environment".into(),
            json!({ "sky": { "mode": "equirectangular", "path": b_str } }),
        );
        let p14_rt = WorldRuntime::new(p14_world, 1, crate::installed_registry()).unwrap();
        let mut p14_reload = Reload {
            watch: true,
            ..Default::default()
        };
        // Step 1: Valid A loaded and watcher records its settled stamp.
        crate::ibl::invalidate_cached_image(&b_canon);
        let _ = crate::ibl::load_equirectangular(&b_canon).unwrap();
        let pb1 = vec![b_canon.clone()];
        let eb1 = std::collections::BTreeSet::from([b_canon.clone()]);
        p14_reload.scanning = Some(
            Job::spawn("asset_watch", "p14 baseline A", SCAN_TIMEOUT, move |p| {
                scan_with_env(pb1, eb1, p)
            })
            .unwrap(),
        );
        assert!(!watch_scan(&mut p14_reload, &p14_rt));
        // Step 2: Pause watching, replace A with corrupt B, run manual `asset.reload` (fails!).
        p14_reload.set_watch(&p14_rt, false).unwrap();
        let corrupt_bytes = b"not-radiance-corrupt-b";
        std::fs::write(&b_canon, corrupt_bytes).unwrap();
        p14_reload.start(&p14_rt, "command").unwrap();
        let (r_bad, m_bad) = loop {
            if let Some(d) = p14_reload.poll() {
                break d;
            }
            std::thread::sleep(Duration::from_millis(5));
        };
        assert!(r_bad.is_err(), "manual reload of corrupt B must fail");
        let _ = p14_reload.decide(r_bad, m_bad, &p14_rt, false);
        assert!(
            crate::ibl::try_cached_bytes_hash(&b_canon).is_none(),
            "failed manual reload leaves cache empty"
        );
        assert!(
            crate::ibl::env_path_needs_recovery(&b_canon),
            "failed decode marks env path as needing recovery"
        );
        // Step 3: Known-corrupt stale-cache eviction regression: while disk still has corrupt B
        // and `stamps` is updated to B, seeding stale valid pixels in `IMAGE_CACHE` must be
        // evicted by `watch_due` WITHOUT returning `true` (no reload spin on known-bad bytes!).
        let bad_hash = crate::ibl::hash_env_bytes(corrupt_bytes);
        let bad_mtime = std::fs::metadata(&b_canon).unwrap().modified().ok();
        let mut evict_test = Reload {
            watch: true,
            ..Default::default()
        };
        evict_test.stamps.insert(
            b_canon.clone(),
            vec![(b_canon.clone(), bad_hash, bad_mtime)],
        );
        evict_test
            .failed_env_hashes
            .insert(b_canon.clone(), bad_hash);
        // Temporarily write valid A to seed stale cache, then put corrupt B back with `bad_mtime`:
        std::fs::write(&b_canon, hdr_bytes_v2).unwrap();
        let _ = crate::ibl::load_equirectangular(&b_canon).unwrap();
        assert!(crate::ibl::try_cached_bytes_hash(&b_canon).is_some());
        {
            use std::io::Write;
            let mut f = std::fs::File::create(&b_canon).unwrap();
            f.write_all(corrupt_bytes).unwrap();
            f.sync_all().unwrap();
            if let Some(mt) = bad_mtime {
                f.set_modified(mt).unwrap();
            }
        }
        let pb_ev = vec![b_canon.clone()];
        let eb_ev = std::collections::BTreeSet::from([b_canon.clone()]);
        evict_test.scanning = Some(
            Job::spawn(
                "asset_watch",
                "evict stale cache on known bad",
                SCAN_TIMEOUT,
                move |p| scan_with_env(pb_ev, eb_ev, p),
            )
            .unwrap(),
        );
        assert!(
            !watch_scan(&mut evict_test, &p14_rt),
            "known-corrupt bytes must NOT trigger a reload spin"
        );
        assert!(
            crate::ibl::try_cached_bytes_hash(&b_canon).is_none(),
            "watch_due MUST evict stale valid cache entry when disk holds known-corrupt bytes"
        );
        // Simulate renderer decode failure on corrupt B too so `env_path_needs_recovery` is true:
        assert!(crate::ibl::load_equirectangular_revalidating(&b_canon).is_err());
        assert!(crate::ibl::env_path_needs_recovery(&b_canon));
        // Step 4: Restore valid A with its ORIGINAL `mtime_a` and resume watching!
        {
            use std::io::Write;
            let mut f = std::fs::File::create(&b_canon).unwrap();
            f.write_all(hdr_bytes_v2).unwrap();
            f.sync_all().unwrap();
            if let Some(mt) = mtime_a {
                f.set_modified(mt).unwrap();
            }
        }
        p14_reload.set_watch(&p14_rt, true).unwrap();
        let pb2 = vec![b_canon.clone()];
        let eb2 = std::collections::BTreeSet::from([b_canon.clone()]);
        p14_reload.scanning = Some(
            Job::spawn(
                "asset_watch",
                "p14 restored A identical mtime",
                SCAN_TIMEOUT,
                move |p| scan_with_env(pb2, eb2, p),
            )
            .unwrap(),
        );
        assert!(
            watch_scan(&mut p14_reload, &p14_rt),
            "resuming watch after restoring A (identical mtime) following failed reload MUST trigger reload"
        );
        p14_reload.start(&p14_rt, "watch").unwrap();
        let (r_ok, m_ok) = loop {
            if let Some(d) = p14_reload.poll() {
                break d;
            }
            std::thread::sleep(Duration::from_millis(5));
        };
        assert!(
            r_ok.is_ok(),
            "watch recovery reload of restored A must succeed"
        );
        let _ = p14_reload.decide(r_ok, m_ok, &p14_rt, false);
        assert_eq!(
            crate::ibl::try_cached_bytes_hash(&b_canon),
            Some(hash_a),
            "restored A must be re-cached so renderer clears failed_images"
        );
        assert!(!crate::ibl::env_path_needs_recovery(&b_canon));
        assert!(p14_reload.failed_env_hashes.is_empty());
        // Follow-up scan with A settled must return false (no spin).
        let pb3 = vec![b_canon.clone()];
        let eb3 = std::collections::BTreeSet::from([b_canon.clone()]);
        p14_reload.scanning = Some(
            Job::spawn("asset_watch", "p14 settled", SCAN_TIMEOUT, move |p| {
                scan_with_env(pb3, eb3, p)
            })
            .unwrap(),
        );
        assert!(
            !watch_scan(&mut p14_reload, &p14_rt),
            "settled restored A must not spin"
        );

        crate::ibl::invalidate_cached_image(&png_canon);
        axiom_core::forget_verified_env_path(&png_str);

        crate::ibl::invalidate_cached_image(&a_canon);
        crate::ibl::invalidate_cached_image(&b_canon);
        axiom_core::forget_verified_env_path(&a_str);
        axiom_core::forget_verified_env_path(&b_str);
        crate::ibl::invalidate_cached_image(&hdr_canon);
        axiom_core::forget_verified_env_path(&hdr_str);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
