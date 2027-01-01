//! Reflection Probes & Image-Based Lighting (Phase E1).
//!
//! Provides:
//! - Pure-Rust Radiance RGBE (`.hdr`) and `.png` equirectangular environment image loading
//!   into linear `Rgba16Float` data (zero external crates, bounded regular-file reads).
//! - GPU split-sum GGX BRDF integration LUT (`128x128` `Rg16Float`).
//! - Up to `MAX_REFLECTION_PROBES` (8) active local reflection probes + 1 global sky IBL slot
//!   packed in edge-aligned `texture_2d_array<f32>` (6 faces per slot, baseline WebGPU;
//!   `128x128` × 5 GGX mips + `16x16` diffuse irradiance, C0-seamless across all 12 edges).
//! - Background worker pipeline compilation & off-thread image decoding via `jobs::Job` so
//!   interactive frames obey the 16 ms budget, plus bounded per-frame GPU bake budgets.
//! - On-demand 6-face HDR scene capture (reusing Axiom's HDR cube/mesh/sky/custom-shader
//!   pipelines with zero self-feedback) plus equirectangular and analytic gradient probe sources.
use crate::jobs::{Job, LiveWorkerGuard, Outcome, Progress, Stop};
use crate::presentation::{RenderFrame, SceneProbe};
use anyhow::{bail, ensure, Context, Result};
use axiom_core::{
    ProbeRefresh, ReflectionProbeSource, Sky, IBL_BRDF_RES, IBL_CUBEMAP_RES, IBL_IRRADIANCE_RES,
    IBL_PREFILTER_MIPS, MAX_REFLECTION_PROBES,
};
use bytemuck::{Pod, Zeroable};
use glam::{Mat4, Vec3};
use std::collections::{BTreeMap, BTreeSet};
use std::hash::{Hash, Hasher};
use std::io::Read;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

pub const MAX_PROBES: usize = MAX_REFLECTION_PROBES;
pub const SKY_SLOT: usize = MAX_PROBES;
pub const TOTAL_SLOTS: u32 = (MAX_PROBES + 1) as u32;
/// First `Globals` dynamic uniform slot reserved for cubemap capture faces
/// (`MAX_PROBES * 6` slots so all dirty scene probes can capture in the same frame).
pub const CAPTURE_SLOT_BASE: usize = crate::shadow_local::SLOT_BASE + crate::shadow_local::FACES;
pub const CAPTURE_FACE_SLOTS: usize = MAX_PROBES * 6;
/// Maximum local probes baked in a single interactive frame (spreads large bursts smoothly).
pub const MAX_INTERACTIVE_BAKES_PER_FRAME: usize = 2;

const HDR_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;
const BRDF_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rg16Float;
const MAX_ENV_FILE_BYTES: u64 = 32 * 1024 * 1024;
const MAX_ENV_WIDTH: u32 = 4096;
const MAX_ENV_HEIGHT: u32 = 2048;
const BAKE_STRIDE: usize = 256;
const MAX_BAKE_PASSES_PER_FRAME: usize = 1024;
const BUILD_TIMEOUT: Duration = Duration::from_secs(30);
const HEADLESS_WAIT: Duration = Duration::from_millis(
    (BUILD_TIMEOUT.as_millis() + crate::jobs::STOP_GRACE.as_millis() + 250) as u64,
);
const IMAGE_LOAD_TIMEOUT: Duration = Duration::from_secs(15);
/// Live environment-image decode threads (`ibl_image` workers, counted until each thread exits,
/// so detached decoders from earlier bake epochs or timed-out strict loads still count).
const MAX_CONCURRENT_IMAGE_JOBS: usize = 4;

/// Right-handed capture camera `(forward, up)` for each cubemap array layer `0..6`.
/// Paired with Z-flipped hardware cube lookup `vec3(w.x, w.y, -w.z)` in `ibl.wgsl` /
/// `ibl_bake.wgsl`, preserving standard triangle winding and seamless edge filtering across
/// all 6 faces.
pub const CUBE_CAPTURE_FACES: [(Vec3, Vec3); 6] = [
    (Vec3::X, Vec3::Y),         // layer 0: +X_cube = world +X (RH right=+Z, top=+Y)
    (Vec3::NEG_X, Vec3::Y),     // layer 1: -X_cube = world -X (RH right=-Z, top=+Y)
    (Vec3::Y, Vec3::Z),         // layer 2: +Y_cube = world +Y (RH right=+X, top=+Z)
    (Vec3::NEG_Y, Vec3::NEG_Z), // layer 3: -Y_cube = world -Y (RH right=+X, top=-Z)
    (Vec3::NEG_Z, Vec3::Y),     // layer 4: +Z_cube = world -Z (RH right=+X, top=+Y)
    (Vec3::Z, Vec3::Y),         // layer 5: -Z_cube = world +Z (RH right=-X, top=+Y)
];

/// Returns `(view_proj, inv_view_proj, forward, up)` for the 6 cubemap capture faces around `center`.
pub fn capture_face_cameras(center: Vec3, near: f32, far: f32) -> [(Mat4, Mat4, Vec3, Vec3); 6] {
    let proj = Mat4::perspective_rh(std::f32::consts::FRAC_PI_2, 1.0, near, far);
    CUBE_CAPTURE_FACES.map(|(forward, up)| {
        let vp = proj * Mat4::look_at_rh(center, center + forward, up);
        (vp, vp.inverse(), forward, up)
    })
}

/// GPU representation of one active reflection probe (matches `GpuReflectionProbe` in `ibl.wgsl`).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct GpuReflectionProbe {
    pub center_intensity: [f32; 4],
    pub box_min_blend: [f32; 4],
    pub box_max_flags: [f32; 4],
    pub params: [f32; 4],
}

/// GPU uniform block bound at `@group(0) @binding(6)` (matches `IblGlobals` in `ibl.wgsl`).
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
pub struct IblUniform {
    pub header: [f32; 4],
    pub sky_info: [f32; 4],
    pub probes: [GpuReflectionProbe; MAX_PROBES],
}

impl Default for IblUniform {
    fn default() -> Self {
        Self {
            header: [0.0; 4],
            sky_info: [0.0, (IBL_PREFILTER_MIPS - 1) as f32, SKY_SLOT as f32, 0.0],
            probes: [GpuReflectionProbe::default(); MAX_PROBES],
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Pod, Zeroable)]
struct BakeUniform {
    face_rough_rot_int: [f32; 4],
    sky: [f32; 4],
    equator: [f32; 4],
    ground: [f32; 4],
}
const _: () = assert!(std::mem::size_of::<BakeUniform>() <= BAKE_STRIDE);

/// Decoded linear HDR equirectangular image packed as IEEE-754 `Rgba16Float` (`4 * u16` per pixel).
#[derive(Clone)]
pub struct EquirectImage {
    pub width: u32,
    pub height: u32,
    pub rgba16f: Vec<u16>,
    pub file_sig: u64,
    pub bytes_hash: u64,
}

/// Pure-Rust IEEE-754 binary32 -> binary16 round-to-nearest-even encoder for non-negative HDR
/// radiance (maps NaN / `<= 0` to `0`, and `+inf` / `>= 65504.0` to max finite f16 `0x7bff`).
pub fn f32_to_f16(v: f32) -> u16 {
    if v.is_nan() || v <= 0.0 {
        return 0;
    }
    if v.is_infinite() || v >= 65504.0 {
        return 0x7bff;
    }
    let bits = v.to_bits();
    let exp = ((bits >> 23) & 0xff) as i32;
    let mant = bits & 0x007f_ffff;
    let half_exp = exp - 127 + 15;
    if half_exp <= 0 {
        if half_exp < -10 {
            return 0;
        }
        let shift = (14 - half_exp) as u32; // 14..=24
        let full_mant = mant | 0x0080_0000;
        let q = full_mant >> shift;
        let rem = full_mant & ((1u32 << shift) - 1);
        let half = 1u32 << (shift - 1);
        let round_up = rem > half || (rem == half && (q & 1) == 1);
        return (q + u32::from(round_up)) as u16;
    }
    if half_exp >= 31 {
        return 0x7bff;
    }
    // Round-to-nearest-even on the 13 discarded mantissa bits.
    let round_bias = 0x0000_0fff + ((mant >> 13) & 1);
    let rounded = mant + round_bias;
    if (rounded & 0x0080_0000) != 0 {
        let e = half_exp + 1;
        if e >= 31 {
            return 0x7bff;
        }
        return (e as u16) << 10;
    }
    ((half_exp as u16) << 10) | ((rounded >> 13) as u16)
}

fn srgb_u8_to_linear(v: u8) -> f32 {
    let s = v as f32 / 255.0;
    if s <= 0.04045 {
        s / 12.92
    } else {
        ((s + 0.055) / 1.055).powf(2.4)
    }
}

/// Decodes a Radiance RGBE (`.hdr`) buffer into `(width, height, rgba16f)`.
/// Supports Y-major and X-major orientations, modern planar RLE (with strict width verification),
/// old-style `[1, 1, 1, count]` RLE, uncompressed RGBE scanlines, and `f64` cumulative `EXPOSURE`.
pub fn decode_radiance_hdr(bytes: &[u8]) -> Result<(u32, u32, Vec<u16>)> {
    ensure!(bytes.len() >= 16, "HDR file is too small");
    ensure!(
        bytes.starts_with(b"#?RADIANCE") || bytes.starts_with(b"#?RGBE"),
        "not a Radiance .hdr file (expected #?RADIANCE or #?RGBE header)"
    );
    let mut pos = 0usize;
    let mut format_ok = false;
    // Accumulate EXPOSURE in log2 space so extreme chains (e.g. 1e200 * 1e200 * 1e-200 * 1e-200)
    // never overflow or underflow intermediate f64 products.
    let mut log2_exposure = 0.0_f64;
    // Parse header lines until blank line.
    loop {
        let start = pos;
        while pos < bytes.len() && bytes[pos] != b'\n' {
            pos += 1;
        }
        ensure!(pos < bytes.len(), "truncated HDR header");
        let line = std::str::from_utf8(&bytes[start..pos])
            .context("non-UTF8 HDR header")?
            .trim_end_matches('\r');
        pos += 1;
        if line.is_empty() {
            break;
        }
        if let Some(fmt) = line.strip_prefix("FORMAT=") {
            format_ok = fmt.trim() == "32-bit_rle_rgbe";
        } else if let Some(exp_s) = line.strip_prefix("EXPOSURE=") {
            if let Ok(v) = exp_s.trim().parse::<f64>() {
                if v.is_finite() && v > 0.0 {
                    log2_exposure += v.log2();
                }
            }
        }
    }
    ensure!(format_ok, "unsupported HDR format (need 32-bit_rle_rgbe)");
    // Resolution string: Y-major `(-Y|+Y) <H> (+X|-X) <W>` or X-major `(+X|-X) <W> (-Y|+Y) <H>`.
    let res_start = pos;
    while pos < bytes.len() && bytes[pos] != b'\n' {
        pos += 1;
    }
    ensure!(pos < bytes.len(), "truncated HDR resolution line");
    let res_line = std::str::from_utf8(&bytes[res_start..pos])
        .context("non-UTF8 HDR resolution line")?
        .trim();
    pos += 1;
    let tokens: Vec<&str> = res_line.split_whitespace().collect();
    ensure!(
        tokens.len() == 4,
        "unsupported HDR orientation '{res_line}'"
    );
    let (y_major, flip_x, flip_y, width, height) = if (tokens[0] == "-Y" || tokens[0] == "+Y")
        && (tokens[2] == "+X" || tokens[2] == "-X")
    {
        let h: u32 = tokens[1].parse().context("invalid HDR height")?;
        let w: u32 = tokens[3].parse().context("invalid HDR width")?;
        (true, tokens[2] == "-X", tokens[0] == "+Y", w, h)
    } else if (tokens[0] == "+X" || tokens[0] == "-X") && (tokens[2] == "-Y" || tokens[2] == "+Y") {
        let w: u32 = tokens[1].parse().context("invalid HDR width")?;
        let h: u32 = tokens[3].parse().context("invalid HDR height")?;
        (false, tokens[0] == "-X", tokens[2] == "+Y", w, h)
    } else {
        bail!("unsupported HDR orientation '{res_line}'");
    };
    ensure!(
        width > 0 && height > 0 && width <= MAX_ENV_WIDTH && height <= MAX_ENV_HEIGHT,
        "HDR dimensions out of bounds ({width}x{height}, max {MAX_ENV_WIDTH}x{MAX_ENV_HEIGHT})"
    );
    let w = width as usize;
    let h = height as usize;
    let (scan_count, scan_len) = if y_major { (h, w) } else { (w, h) };
    let mut scan = vec![0u8; scan_len * 4];
    let mut out = vec![0u16; w * h * 4];
    let one_f16 = f32_to_f16(1.0);

    for major in 0..scan_count {
        ensure!(pos + 4 <= bytes.len(), "truncated HDR scanline {major}");
        let new_rle_magic = bytes[pos] == 2 && bytes[pos + 1] == 2 && (bytes[pos + 2] & 0x80) == 0;
        if new_rle_magic && (8..=0x7fff).contains(&scan_len) {
            let encoded_len = ((bytes[pos + 2] as usize) << 8) | (bytes[pos + 3] as usize);
            ensure!(
                encoded_len == scan_len,
                "HDR RLE scanline {major} width mismatch ({encoded_len} != {scan_len})"
            );
            pos += 4;
            for ch in 0..4 {
                let mut x = 0usize;
                while x < scan_len {
                    ensure!(
                        pos < bytes.len(),
                        "truncated HDR RLE stream at scanline {major}"
                    );
                    let code = bytes[pos];
                    pos += 1;
                    if code > 128 {
                        let count = (code - 128) as usize;
                        ensure!(
                            count > 0 && x + count <= scan_len && pos < bytes.len(),
                            "invalid HDR RLE run at scanline {major}"
                        );
                        let val = bytes[pos];
                        pos += 1;
                        for k in 0..count {
                            scan[(x + k) * 4 + ch] = val;
                        }
                        x += count;
                    } else {
                        let count = code as usize;
                        ensure!(
                            count > 0 && x + count <= scan_len && pos + count <= bytes.len(),
                            "invalid HDR literal run at scanline {major}"
                        );
                        for k in 0..count {
                            scan[(x + k) * 4 + ch] = bytes[pos + k];
                        }
                        pos += count;
                        x += count;
                    }
                }
            }
        } else {
            // Raw uncompressed RGBE or old-style `[1, 1, 1, count]` RLE scanline.
            let mut x = 0usize;
            let mut rshift = 0u32;
            while x < scan_len {
                ensure!(pos + 4 <= bytes.len(), "truncated HDR scanline {major}");
                let px = [bytes[pos], bytes[pos + 1], bytes[pos + 2], bytes[pos + 3]];
                pos += 4;
                if px[0] == 1 && px[1] == 1 && px[2] == 1 {
                    ensure!(x > 0, "HDR old-RLE repeat at start of scanline {major}");
                    ensure!(
                        rshift < 32,
                        "HDR old-RLE repeat shift overflow at scanline {major}"
                    );
                    let count = (px[3] as usize) << rshift;
                    ensure!(
                        x + count <= scan_len,
                        "HDR old-RLE repeat exceeds scanline {major} width"
                    );
                    let prev = [
                        scan[(x - 1) * 4],
                        scan[(x - 1) * 4 + 1],
                        scan[(x - 1) * 4 + 2],
                        scan[(x - 1) * 4 + 3],
                    ];
                    for k in 0..count {
                        let dst = (x + k) * 4;
                        scan[dst..dst + 4].copy_from_slice(&prev);
                    }
                    x += count;
                    rshift += 8;
                } else {
                    let dst = x * 4;
                    scan[dst..dst + 4].copy_from_slice(&px);
                    x += 1;
                    rshift = 0;
                }
            }
        }
        for minor in 0..scan_len {
            let (raw_x, raw_y) = if y_major {
                (minor, major)
            } else {
                (major, minor)
            };
            let dst_x = if flip_x { w - 1 - raw_x } else { raw_x };
            let dst_y = if flip_y { h - 1 - raw_y } else { raw_y };
            let r = scan[minor * 4];
            let g = scan[minor * 4 + 1];
            let b = scan[minor * 4 + 2];
            let e = scan[minor * 4 + 3];
            let (rf, gf, bf) = if e == 0 {
                (0.0_f32, 0.0_f32, 0.0_f32)
            } else {
                let exp2_pow = (e as f64 - 136.0) - log2_exposure;
                let to_f32 = |c: u8| -> f32 {
                    if exp2_pow >= 24.0 {
                        return 65504.0;
                    }
                    if exp2_pow <= -120.0 {
                        return 0.0;
                    }
                    let val = (c as f64 + 0.5) * exp2_pow.exp2();
                    if !val.is_finite() || val >= 65504.0 {
                        65504.0
                    } else {
                        val.max(0.0) as f32
                    }
                };
                (to_f32(r), to_f32(g), to_f32(b))
            };
            let idx = (dst_y * w + dst_x) * 4;
            out[idx] = f32_to_f16(rf);
            out[idx + 1] = f32_to_f16(gf);
            out[idx + 2] = f32_to_f16(bf);
            out[idx + 3] = one_f16;
        }
    }
    Ok((width, height, out))
}

type ImageCacheMap = BTreeMap<String, (u64, u128, u64, Arc<EquirectImage>)>;

/// FNV-1a 64-bit offset basis shared between `ibl` and `asset_reload` so environment image byte
/// hashes match bit-for-bit across streaming watcher hashing and full image decoding.
pub const ENV_FNV_OFFSET: u64 = 0xcbf29ce484222325;

/// Updates an FNV-1a 64-bit hash over `bytes`.
pub fn env_fnv_update(mut hash: u64, bytes: &[u8]) -> u64 {
    for &b in bytes {
        hash = (hash ^ u64::from(b)).wrapping_mul(0x100000001b3);
    }
    hash
}

/// Computes the deterministic FNV-1a 64-bit hash of environment image `bytes`.
pub fn hash_env_bytes(bytes: &[u8]) -> u64 {
    env_fnv_update(ENV_FNV_OFFSET, bytes)
}

/// Typed marker for deterministic image-format decode failures (invalid `.hdr`/`.png` bytes or
/// unsupported extension), distinct from transient file-open / IO / replacement errors. Carries
/// the exact FNV-1a `bytes_hash` of the bytes that actually failed decoding.
#[derive(Debug)]
pub struct EnvImageDecodeError {
    pub bytes_hash: u64,
    pub message: String,
}
impl std::fmt::Display for EnvImageDecodeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}
impl std::error::Error for EnvImageDecodeError {}

#[derive(Clone, Copy, Default)]
struct PathCacheState {
    inv_epoch: u64,
    latest_published_seq: u64,
    latest_failed_seq: u64,
}

struct ImageCacheState {
    /// Incremented ONLY on full cache clears (`clear_image_cache` / `render.bake_probes`).
    clear_epoch: u64,
    /// Monotonic counter incremented ONLY when a valid image publishes into `map` or when
    /// `clear_image_cache()` runs (never by failed loads, invalidations, or `path_state` prunes).
    publish_seq: u64,
    /// Bounded contiguous ring of `(publish_seq, path)` for the latest 512 valid image publishes
    /// (cleared by `clear_image_cache()`), letting `IblGpu` tell with 100% per-path accuracy
    /// whether a previously failed path was republished — even after 16-entry pixel cache eviction!
    publish_log: std::collections::VecDeque<(u64, String)>,
    /// Monotonic sequence assigned after each successful file open (or open failure) so
    /// concurrent reads/failures of the same path linearize strictly by open order in BOTH
    /// completion orders without ever letting an older failure block or evict a newer valid read.
    next_seq: u64,
    /// Per-path invalidation epoch and latest published/failed open sequence numbers.
    path_state: BTreeMap<String, PathCacheState>,
    /// Refcount of active in-flight loads per path so `prune_idle_path_state` never evicts an
    /// active path's state and never touches `clear_epoch`.
    in_flight: BTreeMap<String, usize>,
    /// Per-path mutex serializing ONLY `(open_verified_env_file, open_seq)` for the SAME path so
    /// a stalled mount on path Q can NEVER block opening a healthy local path P (cleaned up when
    /// `in_flight[path]` drops to 0).
    open_locks: BTreeMap<String, Arc<std::sync::Mutex<()>>>,
    map: ImageCacheMap,
}

static IMAGE_CACHE: std::sync::Mutex<ImageCacheState> = std::sync::Mutex::new(ImageCacheState {
    clear_epoch: 0,
    publish_seq: 0,
    publish_log: std::collections::VecDeque::new(),
    next_seq: 1,
    path_state: BTreeMap::new(),
    in_flight: BTreeMap::new(),
    open_locks: BTreeMap::new(),
    map: BTreeMap::new(),
});
struct PrewarmState {
    job: Option<Job<()>>,
    remaining: Option<Arc<std::sync::Mutex<std::collections::VecDeque<String>>>>,
    queued: BTreeSet<String>,
    /// Live `ibl_prewarm` worker threads, counted until each thread exits (created on first
    /// spawn): a timed-out job is detached but its worker may still be inside one image load
    /// (cancellation is checked between images), so a replacement starts only once it exited.
    live: Option<Arc<std::sync::atomic::AtomicUsize>>,
}

/// Bounded background prewarm scheduler:
/// - Queues concurrent requests instead of dropping them.
/// - Drains `queued` ONLY after `Job::spawn` succeeds.
/// - Re-queues unstarted paths from `remaining` if a job times out or cancels.
/// - Never aborts later valid files in a batch when an earlier corrupt file advances `epoch`
///   (each file captures its own fresh `start_epoch` inside `load_equirectangular_revalidating`).
static PREWARM_STATE: std::sync::Mutex<PrewarmState> = std::sync::Mutex::new(PrewarmState {
    job: None,
    remaining: None,
    queued: BTreeSet::new(),
    live: None,
});

fn poll_prewarm_locked(state: &mut PrewarmState) {
    let mut finished_or_stalled = false;
    if let Some(existing) = state.job.as_mut() {
        if existing.poll().is_some() {
            state.job = None;
            finished_or_stalled = true;
        } else if existing.elapsed() >= IMAGE_LOAD_TIMEOUT {
            if let Some(stalled) = state.job.take() {
                stalled.detach();
            }
            finished_or_stalled = true;
        }
    }
    if finished_or_stalled {
        if let Some(rem) = state.remaining.take() {
            if let Ok(mut q) = rem.lock() {
                while let Some(path) = q.pop_front() {
                    state.queued.insert(path);
                }
            }
        }
    }
    let workers_idle = state
        .live
        .get_or_insert_with(|| Arc::new(std::sync::atomic::AtomicUsize::new(0)))
        .load(std::sync::atomic::Ordering::Acquire)
        == 0;
    if state.job.is_none() && !state.queued.is_empty() && workers_idle {
        let live_count = state.live.clone().unwrap_or_default();
        let deque: std::collections::VecDeque<String> = state.queued.iter().cloned().collect();
        let total = deque.len() as u64;
        let shared_rem = Arc::new(std::sync::Mutex::new(deque));
        let worker_rem = shared_rem.clone();
        live_count.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
        // Released when the worker thread exits, or at once if the spawn fails.
        let live = LiveWorkerGuard(live_count);
        if let Ok(job) = Job::spawn_guarded(
            "ibl_prewarm",
            "environment images",
            IMAGE_LOAD_TIMEOUT,
            live,
            move |progress| {
                progress.set_total(total);
                let mut done = 0u64;
                while !progress.cancelled() {
                    let next = worker_rem.lock().ok().and_then(|mut q| q.pop_front());
                    let Some(path) = next else {
                        break;
                    };
                    let _ = load_equirectangular_revalidating(Path::new(&path));
                    done += 1;
                    progress.set_done(done);
                }
            },
        ) {
            // Clear `queued` ONLY after the worker thread spawned cleanly!
            state.queued.clear();
            state.remaining = Some(shared_rem);
            state.job = Some(job);
        }
    }
}

/// Services prewarm completion, timeout detachment, and queued prewarm batches (called per frame).
pub fn poll_prewarm_jobs() {
    if let Ok(mut state) = PREWARM_STATE.lock() {
        poll_prewarm_locked(&mut state);
    }
}

struct InFlightGuard(String);
impl Drop for InFlightGuard {
    fn drop(&mut self) {
        if let Ok(mut state) = IMAGE_CACHE.lock() {
            if let Some(count) = state.in_flight.get_mut(&self.0) {
                *count = count.saturating_sub(1);
                if *count == 0 {
                    state.in_flight.remove(&self.0);
                    state.open_locks.remove(&self.0);
                }
            }
        }
    }
}

/// Bounds `state.path_state` to 256 idle entries without EVER touching `clear_epoch` or any
/// path that currently has an in-flight decode.
fn prune_idle_path_state(state: &mut ImageCacheState, keep: &str) {
    if state.path_state.len() <= 256 {
        return;
    }
    let excess = state.path_state.len() - 256;
    let mut to_remove: Vec<String> = state
        .path_state
        .iter()
        .filter(|(k, ps)| {
            k.as_str() != keep
                && !state.in_flight.contains_key(k.as_str())
                && !state.map.contains_key(k.as_str())
                && ps.latest_failed_seq <= ps.latest_published_seq
        })
        .take(excess)
        .map(|(k, _)| k.clone())
        .collect();
    if to_remove.len() < excess {
        let remaining = excess - to_remove.len();
        to_remove.extend(
            state
                .path_state
                .iter()
                .filter(|(k, ps)| {
                    k.as_str() != keep
                        && !state.in_flight.contains_key(k.as_str())
                        && !state.map.contains_key(k.as_str())
                        && ps.latest_failed_seq > ps.latest_published_seq
                })
                .take(remaining)
                .map(|(k, _)| k.clone()),
        );
    }
    for k in to_remove {
        state.path_state.remove(&k);
    }
}

#[cfg(test)]
fn current_cache_epochs(path: &str) -> (u64, u64) {
    IMAGE_CACHE.lock().map_or((0, 0), |s| {
        (
            s.clear_epoch,
            s.path_state.get(path).map_or(0, |p| p.inv_epoch),
        )
    })
}

/// Clears the decoded environment-image cache and advances its global `clear_epoch` atomically
/// under one lock (called when `render.bake_probes` forces a refresh).
pub fn clear_image_cache() {
    if let Ok(mut state) = IMAGE_CACHE.lock() {
        state.clear_epoch = state.clear_epoch.wrapping_add(1);
        state.publish_seq = state.publish_seq.saturating_add(1);
        state.publish_log.clear();
        state.path_state.clear();
        state.map.clear();
    }
}

/// Invalidates a single environment image path from the decoded cache AND advances ONLY that
/// path's invalidation epoch under the same lock so in-flight stale reads of `path` can never
/// republish while unrelated concurrent valid decodes of OTHER paths remain unaffected (even when
/// `path_state` exceeds 256 entries).
pub fn invalidate_cached_image(path: &Path) {
    let key = path.to_string_lossy().into_owned();
    if let Ok(mut state) = IMAGE_CACHE.lock() {
        state.map.remove(&key);
        let ps = state.path_state.entry(key.clone()).or_default();
        ps.inv_epoch = ps.inv_epoch.wrapping_add(1);
        prune_idle_path_state(&mut state, &key);
    }
}

fn log_publish(state: &mut ImageCacheState, path: &str) {
    state.publish_seq = state.publish_seq.saturating_add(1);
    if state.publish_log.len() >= 512 {
        state.publish_log.pop_front();
    }
    state
        .publish_log
        .push_back((state.publish_seq, path.to_string()));
}

/// Publishes a decoded image for `path_str` ONLY if no global clear, explicit invalidation, newer
/// failure (`fail_seq >= open_seq`), or newer publication (`pub_seq >= open_seq`) has occurred.
#[allow(clippy::too_many_arguments)]
fn publish_decoded_image(
    path_str: &str,
    start_clear_epoch: u64,
    start_inv_epoch: u64,
    open_seq: u64,
    meta_len: u64,
    mtime: u128,
    bytes_hash: u64,
    img: &Arc<EquirectImage>,
) -> bool {
    if let Ok(mut state) = IMAGE_CACHE.lock() {
        let ps = state.path_state.get(path_str).copied().unwrap_or_default();
        if state.clear_epoch == start_clear_epoch
            && ps.inv_epoch == start_inv_epoch
            && open_seq > ps.latest_failed_seq
            && open_seq > ps.latest_published_seq
        {
            if state.map.len() >= 16 {
                state.map.clear();
            }
            state.map.insert(
                path_str.to_string(),
                (meta_len, mtime, bytes_hash, img.clone()),
            );
            let entry = state.path_state.entry(path_str.to_string()).or_default();
            entry.latest_published_seq = open_seq;
            log_publish(&mut state, path_str);
            prune_idle_path_state(&mut state, path_str);
            return true;
        }
    }
    false
}

/// Records a failed load for `path_str` at `fail_seq`: evicts any older cached entry
/// (`latest_published_seq < fail_seq`) and records `latest_failed_seq = max(fail_seq)` WITHOUT
/// bumping `inv_epoch`, so:
/// - an older paused failure (`fail_seq < latest_published_seq`) NEVER evicts a newer valid entry;
/// - an older failure finishing BEFORE a newer concurrent open (`open_seq > fail_seq`) NEVER
///   prevents the newer valid decode from publishing;
/// - a stale older valid read (`open_seq < fail_seq`) finishing AFTER a newer failure IS rejected!
fn record_failed_load(path_str: &str, start_clear_epoch: u64, start_inv_epoch: u64, fail_seq: u64) {
    if let Ok(mut state) = IMAGE_CACHE.lock() {
        let ps = state.path_state.get(path_str).copied().unwrap_or_default();
        if state.clear_epoch == start_clear_epoch && ps.inv_epoch == start_inv_epoch {
            if fail_seq > ps.latest_published_seq {
                state.map.remove(path_str);
            }
            let entry = state.path_state.entry(path_str.to_string()).or_default();
            entry.latest_failed_seq = entry.latest_failed_seq.max(fail_seq);
            prune_idle_path_state(&mut state, path_str);
        }
    }
}

/// The current publish sequence, for [`published_since`] (render-thread safe, no I/O).
pub(crate) fn publish_token() -> u64 {
    current_publish_token()
}

/// `path` was published after `token` (or the cache was cleared / the publish log overflowed).
pub(crate) fn published_since(path: &str, token: u64) -> bool {
    path_published_since(path, token)
}

/// Records `path` as unreadable (deleted, or no longer passes the verified opener): evicts its
/// decode and marks a failure newer than any publish, so [`env_path_needs_recovery`] holds
/// until a newer decode is published.
pub fn mark_env_image_unavailable(path: &Path) {
    let key = path.to_string_lossy().into_owned();
    if let Ok(mut state) = IMAGE_CACHE.lock() {
        state.map.remove(&key);
        let seq = state.next_seq;
        state.next_seq = state.next_seq.wrapping_add(1).max(1);
        let entry = state.path_state.entry(key).or_default();
        entry.latest_failed_seq = entry.latest_failed_seq.max(seq);
    }
}

/// Records that the file at `path` holds other bytes than before without decoding them: drops the
/// old decode, and whoever has an upload of it or a recorded failure loads it again when needed.
pub(crate) fn mark_env_image_changed(path: &Path) {
    let key = path.to_string_lossy().into_owned();
    if let Ok(mut state) = IMAGE_CACHE.lock() {
        state.map.remove(&key);
        let seq = state.next_seq;
        state.next_seq = state.next_seq.wrapping_add(1).max(1);
        let entry = state.path_state.entry(key.clone()).or_default();
        entry.inv_epoch = entry.inv_epoch.wrapping_add(1);
        entry.latest_published_seq = entry.latest_published_seq.max(seq);
        log_publish(&mut state, &key);
        prune_idle_path_state(&mut state, &key);
    }
}

/// Pure in-memory cache lookup (zero disk I/O; safe on the render thread).
pub(crate) fn try_cached_equirectangular(path: &str) -> Option<Arc<EquirectImage>> {
    IMAGE_CACHE
        .lock()
        .ok()
        .and_then(|s| s.map.get(path).map(|(_, _, _, img)| img.clone()))
}

/// Returns the cached `file_sig` for `path` if currently decoded in memory.
pub fn try_cached_file_sig(path: &Path) -> Option<u64> {
    let key = path.to_string_lossy();
    try_cached_equirectangular(key.as_ref()).map(|img| img.file_sig)
}

/// Returns the cached FNV-1a `bytes_hash` for `path` if currently decoded in memory.
pub fn try_cached_bytes_hash(path: &Path) -> Option<u64> {
    let key = path.to_string_lossy();
    try_cached_equirectangular(key.as_ref()).map(|img| img.bytes_hash)
}

/// Returns `true` when `path` is absent from `IMAGE_CACHE` and its most recent load/decode
/// attempt failed (`latest_failed_seq > latest_published_seq`), signaling that the watcher must
/// reconcile it even if disk bytes were restored to a previously recorded stamp.
pub fn env_path_needs_recovery(path: &Path) -> bool {
    let key = path.to_string_lossy();
    IMAGE_CACHE.lock().ok().is_some_and(|s| {
        !s.map.contains_key(key.as_ref())
            && s.path_state
                .get(key.as_ref())
                .is_some_and(|ps| ps.latest_failed_seq > ps.latest_published_seq)
    })
}

/// Monotonic publish sequence captured before an image load so `IblGpu` can tell with per-path
/// accuracy whether `path` was republished after a failure began.
type PublishToken = u64;
type PendingImageJob = (Job<Result<Arc<EquirectImage>>>, PublishToken);

fn current_publish_token() -> PublishToken {
    IMAGE_CACHE.lock().map_or(0, |s| s.publish_seq)
}

/// Returns `true` iff `path` was published into `IMAGE_CACHE` strictly AFTER `since_seq` (even if
/// a 17+ HDRI reload batch immediately evicted it from the 16-entry pixel cache!), or if
/// `clear_image_cache()` ran / >512 valid publishes overflowed the log since `since_seq`.
/// Never triggered by failed loads, invalidations, or `path_state` pruning!
fn path_published_since(path: &str, since_seq: PublishToken) -> bool {
    IMAGE_CACHE.lock().ok().is_some_and(|s| {
        if s.publish_seq == since_seq {
            return false;
        }
        let log_complete = s
            .publish_log
            .front()
            .is_some_and(|(first, _)| *first <= since_seq.saturating_add(1));
        if !log_complete {
            return true;
        }
        s.publish_log
            .iter()
            .any(|(seq, p)| *seq > since_seq && p == path)
    })
}

/// Loads an equirectangular `.hdr` or `.png` image from disk using a single open regular-file
/// handle and a hard 32 MiB bounded read, storing the decoded linear `Rgba16Float` pixels in
/// the bounded cache (recording `start_epoch` BEFORE opening the file and validating it under
/// the same `IMAGE_CACHE` lock as [`clear_image_cache`] and [`invalidate_cached_image`]).
pub fn load_equirectangular(path: &Path) -> Result<Arc<EquirectImage>> {
    load_equirectangular_checked(path, false)
}

/// Revalidates an environment image against full file bytes (catching same-size, same-mtime
/// replacements without re-decoding unchanged files).
pub fn load_equirectangular_revalidating(path: &Path) -> Result<Arc<EquirectImage>> {
    load_equirectangular_checked(path, true)
}

fn load_equirectangular_checked(path: &Path, verify_content: bool) -> Result<Arc<EquirectImage>> {
    // Atomically record (clear_epoch, inv_epoch) AND mark this path in-flight BEFORE touching
    // the filesystem; after `open_verified_env_file` succeeds, acquire a monotonic `open_seq` so
    // concurrent reads and failures linearize strictly by open order in BOTH completion orders.
    let path_str = path.to_string_lossy().into_owned();
    let (start_clear_epoch, start_inv_epoch, path_open_lock) = IMAGE_CACHE.lock().map_or_else(
        |_| (0, 0, Arc::new(std::sync::Mutex::new(()))),
        |mut s| {
            *s.in_flight.entry(path_str.clone()).or_insert(0) += 1;
            let lock = s
                .open_locks
                .entry(path_str.clone())
                .or_insert_with(|| Arc::new(std::sync::Mutex::new(())))
                .clone();
            (
                s.clear_epoch,
                s.path_state.get(&path_str).map_or(0, |p| p.inv_epoch),
                lock,
            )
        },
    );
    let _in_flight_guard = InFlightGuard(path_str.clone());
    let mut open_seq: Option<u64> = None;
    let res = (|| -> Result<Arc<EquirectImage>> {
        let (file, meta, seq) = {
            let _open_order = path_open_lock.lock().unwrap_or_else(|e| e.into_inner());
            let opened = axiom_core::open_verified_env_file(path);
            let seq = IMAGE_CACHE.lock().map_or(0, |mut s| {
                let seq = s.next_seq;
                s.next_seq = s.next_seq.wrapping_add(1).max(1);
                seq
            });
            open_seq = Some(seq);
            let (file, meta) = opened?;
            (file, meta, seq)
        };
        let mtime = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map_or(0, |d| d.as_nanos());
        if !verify_content {
            if let Some(hit) = IMAGE_CACHE.lock().ok().and_then(|s| {
                let ps = s.path_state.get(&path_str).copied().unwrap_or_default();
                if s.clear_epoch != start_clear_epoch
                    || ps.inv_epoch != start_inv_epoch
                    || seq <= ps.latest_failed_seq
                {
                    return None;
                }
                // Metadata-only hit does NOT inspect file bytes, so it deliberately does NOT
                // advance `latest_published_seq` (a concurrent byte-revalidating failure on
                // same-size/same-mtime corrupt bytes must still be allowed to evict stale cache).
                s.map
                    .get(&path_str)
                    .filter(|(len, mt, _, _)| *len == meta.len() && *mt == mtime)
                    .map(|(_, _, _, img)| img.clone())
            }) {
                return Ok(hit);
            }
        }
        // Enforce hard read limit directly on the opened handle (immune to TOCTOU growth).
        let mut bytes = Vec::with_capacity(meta.len().min(MAX_ENV_FILE_BYTES) as usize);
        file.take(MAX_ENV_FILE_BYTES + 1)
            .read_to_end(&mut bytes)
            .with_context(|| format!("read environment image {}", path.display()))?;
        ensure!(
            bytes.len() as u64 <= MAX_ENV_FILE_BYTES,
            "environment image {} exceeds 32 MiB",
            path.display()
        );
        let bytes_hash = hash_env_bytes(&bytes);
        if verify_content {
            if let Some(hit) = IMAGE_CACHE.lock().ok().and_then(|mut s| {
                let ps = s.path_state.get(&path_str).copied().unwrap_or_default();
                if s.clear_epoch != start_clear_epoch
                    || ps.inv_epoch != start_inv_epoch
                    || seq <= ps.latest_failed_seq
                {
                    return None;
                }
                let hit = s
                    .map
                    .get(&path_str)
                    .filter(|(len, mt, bh, _)| {
                        *len == meta.len() && *mt == mtime && *bh == bytes_hash
                    })
                    .map(|(_, _, _, img)| img.clone())?;
                // Advance `latest_published_seq` on byte-revalidated cache hit so an older paused
                // failure (`fail_seq < seq`) cannot evict this freshly revalidated entry.
                let entry = s.path_state.entry(path_str.clone()).or_default();
                entry.latest_published_seq = entry.latest_published_seq.max(seq);
                Some(hit)
            }) {
                return Ok(hit);
            }
        }
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .map(|s| s.to_ascii_lowercase())
            .unwrap_or_default();
        let (width, height, rgba16f) = match ext.as_str() {
            "hdr" => decode_radiance_hdr(&bytes).map_err(|err| {
                anyhow::Error::new(EnvImageDecodeError {
                    bytes_hash,
                    message: format!("decode HDR image {}: {err:#}", path.display()),
                })
            })?,
            "png" => {
                let (w, h, rgba8) =
                    crate::bound_ui::decode_png_bounded(&bytes, MAX_ENV_WIDTH, MAX_ENV_HEIGHT)
                        .map_err(|err| {
                            anyhow::Error::new(EnvImageDecodeError {
                                bytes_hash,
                                message: format!(
                                    "decode PNG environment image {}: {err:#}",
                                    path.display()
                                ),
                            })
                        })?;
                let one_f16 = f32_to_f16(1.0);
                let mut f16s = Vec::with_capacity((w * h * 4) as usize);
                for px in rgba8.as_chunks::<4>().0 {
                    f16s.push(f32_to_f16(srgb_u8_to_linear(px[0])));
                    f16s.push(f32_to_f16(srgb_u8_to_linear(px[1])));
                    f16s.push(f32_to_f16(srgb_u8_to_linear(px[2])));
                    f16s.push(one_f16);
                }
                (w, h, f16s)
            }
            other => {
                return Err(anyhow::Error::new(EnvImageDecodeError {
                    bytes_hash,
                    message: format!(
                        "unsupported environment image extension '.{other}' (expected .hdr or .png)"
                    ),
                }));
            }
        };
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        path_str.hash(&mut hasher);
        (bytes.len() as u64).hash(&mut hasher);
        mtime.hash(&mut hasher);
        bytes_hash.hash(&mut hasher);
        let img = Arc::new(EquirectImage {
            width,
            height,
            rgba16f,
            file_sig: hasher.finish(),
            bytes_hash,
        });
        publish_decoded_image(
            &path_str,
            start_clear_epoch,
            start_inv_epoch,
            seq,
            meta.len(),
            mtime,
            bytes_hash,
            &img,
        );
        Ok(img)
    })();
    if res.is_err() {
        let fail_seq = open_seq.unwrap_or_else(|| {
            IMAGE_CACHE.lock().map_or(0, |mut s| {
                let seq = s.next_seq;
                s.next_seq = s.next_seq.wrapping_add(1).max(1);
                seq
            })
        });
        record_failed_load(&path_str, start_clear_epoch, start_inv_epoch, fail_seq);
    }
    res
}

/// Collects all pre-resolved `.hdr` / `.png` environment image paths declared in `compiled`
/// (global `render.environment`, per-scene environments, prefabs, and compiled probe entities).
pub fn collect_world_env_images(compiled: &axiom_core::CompiledWorld) -> BTreeSet<String> {
    let mut paths: BTreeSet<String> =
        axiom_core::collect_world_env_paths_with_ptrs(&compiled.source)
            .into_iter()
            .map(|(_, p)| p)
            .collect();
    for e in &compiled.entities {
        if let Some(probe) = &e.reflection_probe {
            if let ReflectionProbeSource::Equirectangular { path, .. } = &probe.source {
                paths.insert(path.clone());
            }
        }
    }
    paths
}

/// Non-blocking off-thread prewarming & content revalidation of package-verified environment
/// images via a bounded `Job<()>` (never blocks interactive Play/Restart or the render thread,
/// never opens unverified paths, catches same-size/same-mtime replacements, and detaches any
/// stalled previous prewarm once past `IMAGE_LOAD_TIMEOUT` so later requests are never blocked).
pub fn prewarm_world_images_async(paths: &BTreeSet<String>) {
    let verified_paths: Vec<String> = paths
        .iter()
        .filter(|p| axiom_core::is_verified_env_path(p))
        .cloned()
        .collect();
    if verified_paths.is_empty() {
        return;
    }
    let Ok(mut state) = PREWARM_STATE.lock() else {
        return;
    };
    state.queued.extend(verified_paths);
    poll_prewarm_locked(&mut state);
}

/// Package resolver: resolves `.hdr`/`.png` paths in `render.environment`, `render.lightmaps`, `Scene.environment`,
/// `prefabs[*].components["render.reflection_probe"]`, and `entities[*].components["render.reflection_probe"]`
/// against `root`, strictly enforcing package-root containment (including for authored absolute
/// paths), regular-file checks, and the 32 MiB file size budget, and records every verified
/// canonical path in `axiom_core`'s provenance table. Works cleanly with partial entity prefab
/// overrides (such as `{ "intensity": 2.0 }`).
pub fn resolve_package(root: &Path, world: &mut axiom_core::World) -> Result<()> {
    let canon_root = root
        .canonicalize()
        .with_context(|| format!("canonicalize package root {}", root.display()))?;
    let mut newly_verified = Vec::<String>::new();
    let mut resolve_path = |raw: &mut String, label: &str| -> Result<()> {
        let p = Path::new(raw.as_str());
        let joined = canon_root.join(p);
        let sym = std::fs::symlink_metadata(&joined)
            .with_context(|| format!("missing {label} image '{raw}'"))?;
        ensure!(
            sym.file_type().is_file(),
            "{label} image '{raw}' must be a regular file (symlinks rejected)"
        );
        let canon = joined
            .canonicalize()
            .with_context(|| format!("missing {label} image '{raw}'"))?;
        ensure!(
            canon.starts_with(&canon_root)
                && axiom_core::verify_no_symlink_components(&canon_root, &canon),
            "{label} image '{raw}' escapes package root"
        );
        let meta =
            std::fs::metadata(&canon).with_context(|| format!("stat {label} image '{raw}'"))?;
        ensure!(
            meta.is_file(),
            "{label} image '{raw}' is not a regular file"
        );
        ensure!(
            meta.len() <= MAX_ENV_FILE_BYTES,
            "{label} image '{raw}' exceeds 32 MiB"
        );
        let resolved = canon.to_string_lossy().into_owned();
        newly_verified.push(resolved.clone());
        *raw = resolved;
        Ok(())
    };
    if let Some(env_val) = world.resources.get_mut("render.environment") {
        if let Some(path_val) = env_val.pointer_mut("/sky/path") {
            if let Some(raw) = path_val.as_str() {
                let mut s = raw.to_string();
                resolve_path(&mut s, "render.environment.sky")?;
                *path_val = serde_json::Value::String(s);
            }
        }
    }
    if let Some(maps) = world
        .resources
        .get_mut(axiom_core::lightmap::LIGHTMAPS)
        .and_then(|v| v.get_mut("maps"))
        .and_then(|v| v.as_object_mut())
    {
        for (id, map) in maps.iter_mut() {
            if let Some(path_val) = map.get_mut("path") {
                if let Some(raw) = path_val.as_str() {
                    let mut s = raw.to_string();
                    resolve_path(&mut s, &format!("render.lightmaps/{id}"))?;
                    *path_val = serde_json::Value::String(s);
                }
            }
        }
    }
    for scene in &mut world.scenes {
        if let Some(env) = &mut scene.environment {
            if let Some(Sky::Equirectangular { path, .. }) = &mut env.sky {
                resolve_path(path, &format!("scenes/{}/environment.sky", scene.id))?;
            }
        }
    }
    for (prefab_id, prefab) in &mut world.prefabs {
        if let Some(v) = prefab.components.get_mut("render.reflection_probe") {
            if let Some(path_val) = v.pointer_mut("/source/path") {
                if let Some(raw) = path_val.as_str() {
                    let mut s = raw.to_string();
                    resolve_path(
                        &mut s,
                        &format!("prefabs/{prefab_id}/render.reflection_probe"),
                    )?;
                    *path_val = serde_json::Value::String(s);
                }
            }
        }
    }
    for entity in &mut world.entities {
        if let Some(v) = entity.components.get_mut("render.reflection_probe") {
            if let Some(path_val) = v.pointer_mut("/source/path") {
                if let Some(raw) = path_val.as_str() {
                    let mut s = raw.to_string();
                    resolve_path(
                        &mut s,
                        &format!("entities/{}/render.reflection_probe", entity.id),
                    )?;
                    *path_val = serde_json::Value::String(s);
                }
            }
        }
    }
    for verified in newly_verified {
        axiom_core::record_verified_env_path(verified, canon_root.clone());
    }
    Ok(())
}

/// Split deterministic signature of a rendered frame so `capture_sky: false` scene probes never
/// re-bake when only the outdoor sky changes (e.g. skybox rotation/intensity), while
/// `capture_sky: true` probes respond to both scene and sky changes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FrameWorldSig {
    pub scene: u64,
    pub sky: u64,
}

/// The world instance and ID of the probe that has each cube layer.
pub(crate) type LayerOwners = [Option<(u64, String)>; MAX_PROBES];

/// What decides which probes a frame uses, besides the probes themselves.
#[derive(Clone, Copy, Default)]
pub(crate) struct ProbeChoice<'a> {
    /// The cameras; None: those of the frame.
    pub eyes: Option<&'a [Vec3]>,
    /// The probes of the last frame ([`IblGpu::layer_owners`]): they keep their layers.
    pub owners: Option<&'a LayerOwners>,
    /// For a strict capture, which uses the same probes whatever way the camera came: those in
    /// use do not win against one that is only a little nearer. Otherwise they do, so a camera
    /// that walks to and fro does not have two probes captured in turn.
    pub strict: bool,
}

impl ProbeChoice<'_> {
    fn owner_layer(&self, world: u64, id: &str) -> Option<usize> {
        self.owners?.iter().position(|owner| {
            owner
                .as_ref()
                .is_some_and(|(w, owner)| *w == world && owner == id)
        })
    }

    /// Meters from the nearest camera to the box of `sp`; less than any distance inside it.
    fn distance(&self, sp: &SceneProbe, eyes: &[Vec3], world: u64) -> f32 {
        let nearest = eyes.iter().map(|eye| box_distance(sp, *eye));
        match nearest.min_by(f32::total_cmp).filter(|d| *d > 0.0) {
            None => f32::NEG_INFINITY,
            Some(d) if !self.strict && self.owner_layer(world, &sp.id).is_some() => {
                d * KEPT_PROBE_DISTANCE - KEPT_PROBE_METERS
            }
            Some(d) => d,
        }
    }
}

/// A probe in use counts as this much nearer than it is (not if [`ProbeChoice::strict`]).
const KEPT_PROBE_DISTANCE: f32 = 0.8;
const KEPT_PROBE_METERS: f32 = 1.0;
/// How far a camera may go between the extraction of a frame and its rendering.
const CAMERA_MOVES: f32 = 4.0;

/// Meters from `eye` to the box of `sp`; 0 inside.
fn box_distance(sp: &SceneProbe, eye: Vec3) -> f32 {
    let beside = (eye - sp.position).abs() - Vec3::from_array(sp.probe.box_extents);
    beside.max(Vec3::ZERO).length()
}

/// The cameras of `frame`: that of the preview if it has none.
fn eyes_of(frame: &RenderFrame) -> Vec<Vec3> {
    if frame.views.is_empty() {
        return vec![crate::render::PREVIEW_EYE];
    }
    frame.views.iter().map(|v| v.eye).collect()
}

/// The probes [`IblPlan::choose`] may use for `frame`, whichever are in use now and whichever
/// pictures cannot be read: the others need nothing from the scene.
pub(crate) fn within_choice(frame: &RenderFrame) -> Vec<&SceneProbe> {
    let probes = &frame.probes;
    if probes.len() <= MAX_PROBES {
        return probes.iter().collect();
    }
    let mut near = vec![false; probes.len()];
    let mut ranked = Vec::with_capacity(probes.len());
    let mut eyes = eyes_of(frame);
    if frame.views.iter().all(|v| v.id == crate::world::ONLY_CULLS) {
        eyes.push(crate::render::PREVIEW_EYE);
    }
    for eye in eyes {
        ranked.clear();
        for sp in probes {
            // A picture that cannot be read leaves its place to the next probe.
            if !matches!(
                sp.probe.source,
                ReflectionProbeSource::Equirectangular { .. }
            ) {
                ranked.push((sp.probe.priority, box_distance(sp, eye)));
            }
        }
        ranked.sort_unstable_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.total_cmp(&b.1)));
        // The last one that fits. One in use is taken for a nearer one.
        let (priority, distance) = match ranked.get(MAX_PROBES - 1) {
            Some(last) => *last,
            None => (i32::MIN, f32::INFINITY),
        };
        let reach =
            (distance + CAMERA_MOVES + KEPT_PROBE_METERS) / KEPT_PROBE_DISTANCE + CAMERA_MOVES;
        for (near, sp) in near.iter_mut().zip(probes) {
            *near |= sp.probe.priority > priority
                || (sp.probe.priority == priority && box_distance(sp, eye) <= reach);
        }
    }
    let kept = probes.iter().zip(near);
    kept.filter_map(|(sp, near)| near.then_some(sp)).collect()
}

/// The probes one rendered frame uses, in the order they cover each other.
#[derive(Clone, Debug)]
pub struct IblPlan {
    pub probes: Vec<SceneProbe>,
    /// The cube layer of each of `probes`.
    pub(crate) layers: Vec<usize>,
    /// How often `render.bake_probes` named each of `probes`.
    bakes: Vec<u64>,
    /// Enabled probes of the frame, those left out included.
    declared: usize,
    /// The cameras it was made for.
    eyes: Vec<Vec3>,
    pub uniform: IblUniform,
    pub equirect_sky: Option<(String, f32, f32, f32)>,
    pub world_sig: FrameWorldSig,
    /// Signature of the cubes, meshes and local lights each probe captures
    /// ([`crate::probe_reach::signatures`]).
    pub content: Vec<u64>,
    pub world_instance_id: u64,
    pub bake_epoch: u64,
}

impl IblPlan {
    pub fn build(frame: &RenderFrame, world_sig: FrameWorldSig) -> Self {
        Self::build_filtered(frame, world_sig, &BTreeMap::new())
    }

    /// Builds the active probe plan while skipping equirectangular probes whose image path is
    /// known-failed (so failed probes never waste one of the 8 active slots).
    pub fn build_filtered(
        frame: &RenderFrame,
        world_sig: FrameWorldSig,
        failed_paths: &BTreeMap<String, String>,
    ) -> Self {
        let choice = ProbeChoice::default();
        Self::choose(frame, world_sig, failed_paths, choice, &|_| None)
    }

    /// [`Self::build_filtered`] with the content of the lightmap atlases the renderer samples,
    /// so an `OnChange` scene probe re-bakes once an atlas of a mesh it captures finishes
    /// loading, is replaced on disk, or falls back.
    pub fn build_with_atlases(
        frame: &RenderFrame,
        world_sig: FrameWorldSig,
        failed_paths: &BTreeMap<String, String>,
        atlas: crate::probe_reach::AtlasContent<'_>,
    ) -> Self {
        let choice = ProbeChoice::default();
        Self::choose(frame, world_sig, failed_paths, choice, atlas)
    }

    /// [`Self::build_with_atlases`] with the probes in use.
    ///
    /// Of more probes than fit, those of the highest priority are used, then those whose box a
    /// camera is in, then the nearest boxes, the smaller ones and the first IDs. In use they
    /// cover each other by priority, then smaller box, then ID, wherever the cameras are.
    pub(crate) fn choose(
        frame: &RenderFrame,
        world_sig: FrameWorldSig,
        failed_paths: &BTreeMap<String, String>,
        choice: ProbeChoice<'_>,
        atlas: crate::probe_reach::AtlasContent<'_>,
    ) -> Self {
        let world = frame.world_instance_id;
        let mut usable: Vec<(f32, &SceneProbe)> = frame
            .probes
            .iter()
            .filter(|sp| match &sp.probe.source {
                ReflectionProbeSource::Equirectangular { path, .. } => {
                    !failed_paths.contains_key(path)
                }
                _ => true,
            })
            .map(|sp| (0.0, sp))
            .collect();
        let volume = |sp: &SceneProbe| sp.probe.box_extents.iter().product::<f32>();
        let covers = |a: &SceneProbe, b: &SceneProbe| {
            volume(a)
                .total_cmp(&volume(b))
                .then_with(|| a.id.cmp(&b.id))
        };
        let eyes = choice.eyes.map_or_else(|| eyes_of(frame), <[Vec3]>::to_vec);
        if usable.len() > MAX_PROBES {
            for (distance, sp) in &mut usable {
                *distance = choice.distance(sp, &eyes, world);
            }
            usable.sort_unstable_by(|(near_a, a), (near_b, b)| {
                (b.probe.priority.cmp(&a.probe.priority))
                    .then_with(|| near_a.total_cmp(near_b))
                    .then_with(|| covers(a, b))
            });
            usable.truncate(MAX_PROBES);
        }
        usable.sort_unstable_by(|(_, a), (_, b)| {
            (b.probe.priority.cmp(&a.probe.priority)).then_with(|| covers(a, b))
        });
        let active: Vec<SceneProbe> = usable.into_iter().map(|(_, sp)| sp.clone()).collect();
        // A probe that was in use stays in its layer; the others take the free ones.
        let kept: Vec<Option<usize>> = active
            .iter()
            .map(|sp| choice.owner_layer(world, &sp.id))
            .collect();
        let mut free = (0..MAX_PROBES).filter(|layer| !kept.contains(&Some(*layer)));
        let layers: Vec<usize> = kept
            .iter()
            .map(|layer| {
                layer
                    .or_else(|| free.next())
                    .expect("one layer for each probe in use")
            })
            .collect();
        let bakes = active
            .iter()
            .map(|sp| frame.probe_bakes.get(&sp.id).copied().unwrap_or(0))
            .collect();

        let mut uniform = IblUniform::default();
        uniform.header[0] = active.len() as f32;
        for (slot, sp) in active.iter().enumerate() {
            let ext = Vec3::from_array(sp.probe.box_extents);
            let bmin = sp.position - ext;
            let bmax = sp.position + ext;
            let flags = if sp.probe.box_projection { 1.0 } else { 0.0 };
            uniform.probes[slot] = GpuReflectionProbe {
                center_intensity: [
                    sp.position.x,
                    sp.position.y,
                    sp.position.z,
                    sp.probe.intensity,
                ],
                box_min_blend: [bmin.x, bmin.y, bmin.z, sp.probe.blend_distance],
                box_max_flags: [bmax.x, bmax.y, bmax.z, flags],
                params: [
                    sp.probe.diffuse_intensity,
                    sp.probe.priority as f32,
                    layers[slot] as f32,
                    0.0,
                ],
            };
        }

        let equirect_sky = match &frame.environment.sky {
            Some(Sky::Equirectangular {
                path,
                intensity,
                rotation_degrees,
            }) => {
                let sky_diffuse = frame.environment.sky_ambient().unwrap_or(0.0);
                let rot_rad = rotation_degrees.to_radians();
                uniform.header[1] = 1.0; // has_sky_ibl
                uniform.header[2] = *intensity;
                uniform.header[3] = sky_diffuse;
                uniform.sky_info[0] = 1.0; // equirect sky background
                uniform.sky_info[3] = rot_rad; // runtime shader Y-rotation (zero re-bake cost!)
                Some((path.clone(), *intensity, rot_rad, sky_diffuse))
            }
            _ => None,
        };

        let content = crate::probe_reach::signatures(frame, &active, atlas);
        Self {
            probes: active,
            layers,
            bakes,
            declared: frame.probes.len(),
            eyes,
            uniform,
            equirect_sky,
            world_sig,
            content,
            world_instance_id: frame.world_instance_id,
            bake_epoch: frame.probe_bake_epoch,
        }
    }

    pub fn needs_full_gpu(&self) -> bool {
        !self.probes.is_empty() || self.equirect_sky.is_some()
    }

    pub fn has_scene_probe(&self) -> bool {
        self.probes
            .iter()
            .any(|sp| matches!(sp.probe.source, ReflectionProbeSource::Scene { .. }))
    }
}

/// The value-based signature of what every scene probe capture depends on, split into
/// `(scene, sky)`:
/// - `scene`: shadow settings, accent, custom shader/material content (full texture content
///   hashes), directional lights, and non-sky environment settings (`ambient`, `fog`, `post`).
/// - `sky`: `environment.sky` and the sky that fades into it (ignored by `capture_sky: false` scene probes).
///
/// Cubes, meshes and local lights are signed per probe ([`IblPlan`]'s `content`).
pub fn frame_world_signature(frame: &RenderFrame) -> FrameWorldSig {
    frame_world_signature_with_shadow(frame, 2048)
}

/// A mesh's `render.lightmap` placement and its weights as they were before a fade that is under
/// way, so `OnChange` scene probes re-bake after lightmap edits and once after a fade. (Not the
/// atlas decode: evicting it from the shared image cache must not re-bake while the renderer
/// keeps sampling the uploaded atlas, whose content
/// [`IblPlan::build_with_atlases`] folds in.)
fn hash_mesh_lightmap(
    lightmap: Option<&crate::lightmap::MeshLightmap>,
    weights: &[crate::lightmap::LightmapWeight],
    h: &mut impl Hasher,
) {
    let Some(lm) = lightmap else {
        0u8.hash(h);
        return;
    };
    1u8.hash(h);
    for layer in &lm.layers {
        layer.path.hash(h);
        for v in layer.scale_offset {
            v.to_bits().hash(h);
        }
        layer.intensity.to_bits().hash(h);
        let amount = layer.amount(weights);
        // Which one, too: a capture made in the middle of its fade does not hold for another.
        (amount.name, amount.settled.to_bits(), amount.changes).hash(h);
    }
    let ambient = lm.ambient.and_then(|i| weights.get(i));
    let ambient = ambient.map(|w| (w.name, w.settled.to_bits(), w.changes));
    ambient.hash(h);
}

pub(crate) fn hash_scene_light(l: &crate::presentation::SceneLight, h: &mut impl Hasher) {
    l.id.hash(h);
    // Where a sun stands (it may follow a player) lights nothing differently.
    if l.light.kind != axiom_core::LightKind::Directional {
        for v in l.position.to_array() {
            v.to_bits().hash(h);
        }
    }
    for v in l
        .direction
        .to_array()
        .into_iter()
        .chain(l.right.to_array())
        .chain(l.light.color)
    {
        v.to_bits().hash(h);
    }
    l.light.intensity.to_bits().hash(h);
    l.light.range.map(f32::to_bits).hash(h);
    l.light.source_radius.map(f32::to_bits).hash(h);
    l.light.specular.map(f32::to_bits).hash(h);
    if let Some(clip) = l.light.clip {
        clip.half.map(f32::to_bits).hash(h);
        clip.offset.map(f32::to_bits).hash(h);
    }
    l.light.shadows.hash(h);
    std::mem::discriminant(&l.light.kind).hash(h);
    if let Some(spot) = l.light.spot {
        spot.inner_degrees.to_bits().hash(h);
        spot.outer_degrees.to_bits().hash(h);
    }
    if let Some(area) = l.light.area {
        std::mem::discriminant(&area.shape).hash(h);
        area.size[0].to_bits().hash(h);
        area.size[1].to_bits().hash(h);
    }
}

/// Everything of a mesh that a capture can show, except its custom material's time and its
/// atlas's content ([`crate::probe_reach`] adds those).
pub(crate) fn hash_mesh(
    m: &crate::presentation::MeshFrame,
    weights: &[crate::lightmap::LightmapWeight],
    h: &mut impl Hasher,
) {
    m.id.hash(h);
    m.asset.key.hash(h);
    m.asset.indices.len().hash(h);
    m.asset.materials.len().hash(h);
    for am in &m.asset.materials {
        am.id.hash(h);
        for c in am.color {
            c.to_bits().hash(h);
        }
        am.texture.hash(h);
        am.double_sided.hash(h);
    }
    m.asset.textures.len().hash(h);
    for at in &m.asset.textures {
        at.width.hash(h);
        at.height.hash(h);
        at.rgba.len().hash(h);
        // Odd stride is coprime with 4 (RGBA), so sampling covers all 4 color channels.
        let step = (at.rgba.len() / 64).max(1) | 1;
        for &b in at.rgba.iter().step_by(step) {
            b.hash(h);
        }
    }
    for f in m.model.to_cols_array() {
        f.to_bits().hash(h);
    }
    // Hash bone-driven face & decal projector spaces (`style_space`).
    for mat in &m.style_space {
        for f in mat.to_cols_array() {
            f.to_bits().hash(h);
        }
    }
    // Hash exact normalized float bits (position, normal, AND tangent) for every vertex of
    // deformed/procedural meshes so zero sub-quantization or tangent deformations are missed;
    // immutable static meshes are already uniquely identified by `m.asset.key`.
    m.static_geometry.hash(h);
    m.vertices.len().hash(h);
    if !m.static_geometry {
        let norm_bits = |f: f32| if f == 0.0 { 0u32 } else { f.to_bits() };
        for v in m.vertices.iter() {
            for f in v
                .position
                .to_array()
                .into_iter()
                .chain(v.normal.to_array())
                .chain(v.tangent)
            {
                norm_bits(f).hash(h);
            }
        }
    }
    m.hidden.hash(h);
    m.material.hash(h);
    if let Some(s) = m.surface {
        1u8.hash(h);
        s.metallic.to_bits().hash(h);
        s.smoothness.to_bits().hash(h);
    } else {
        0u8.hash(h);
    }
    (m.cast_shadow, m.shown).hash(h);
    hash_mesh_lightmap(m.lightmap.as_deref(), weights, h);
    if let Some(st) = &m.style {
        1u8.hash(h);
        st.primitives.len().hash(h);
        for p in &st.primitives {
            for f in p.toon {
                f.to_bits().hash(h);
            }
            p.rim_power.to_bits().hash(h);
            p.face_blend.to_bits().hash(h);
            p.outline.to_bits().hash(h);
            p.decal.hash(h);
            p.colors.hash(h);
        }
        if let Some((bone, axis)) = st.face {
            1u8.hash(h);
            bone.hash(h);
            for f in axis.to_array() {
                f.to_bits().hash(h);
            }
        } else {
            0u8.hash(h);
        }
        if let Some(d) = &st.decal {
            1u8.hash(h);
            d.blend.to_bits().hash(h);
            d.opacity.to_bits().hash(h);
            d.image.width.hash(h);
            d.image.height.hash(h);
            d.image.content_hash.hash(h);
            match d.mapping {
                crate::mesh_style::Mapping::Uv(uv) => {
                    0u8.hash(h);
                    for f in uv {
                        f.to_bits().hash(h);
                    }
                }
                crate::mesh_style::Mapping::Project(pm) => {
                    1u8.hash(h);
                    for f in pm.to_cols_array() {
                        f.to_bits().hash(h);
                    }
                }
            }
        } else {
            0u8.hash(h);
        }
    } else {
        0u8.hash(h);
    }
}

/// Like [`frame_world_signature`], also folding in renderer `shadow_texels` so changing shadow
/// map resolution invalidates `OnChange` scene captures.
pub fn frame_world_signature_with_shadow(frame: &RenderFrame, shadow_texels: u32) -> FrameWorldSig {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    shadow_texels.hash(&mut h);
    frame.settings.shadow_extent.to_bits().hash(&mut h);
    for c in frame.settings.accent {
        c.to_bits().hash(&mut h);
    }
    // Not where it is: a capture in a world with a moving shadow centre, or with shadows that
    // reach far, renders its own shadow.
    (frame.shadow_center.is_some() || crate::sun_levels::reach_far(frame)).hash(&mut h);
    // A first sky counts here, also for the probes that do not capture the sky.
    crate::lighting::authored(frame).hash(&mut h);
    // Hash custom shader/material value content (stable across unrelated WorldRuntime rebuilds).
    frame.shaders.programs.len().hash(&mut h);
    for (k, hook) in &frame.shaders.programs {
        k.hash(&mut h);
        hook.hash(&mut h);
    }
    frame.shaders.materials.len().hash(&mut h);
    for (k, mat) in &frame.shaders.materials {
        k.hash(&mut h);
        mat.shader.hash(&mut h);
        for v in mat.values.iter().chain(mat.tint.iter()) {
            v.to_bits().hash(&mut h);
        }
        std::mem::discriminant(&mat.alpha).hash(&mut h);
        mat.cutoff.to_bits().hash(&mut h);
        mat.double_sided.hash(&mut h);
        for tex in &mat.textures {
            if let Some(t) = tex {
                1u8.hash(&mut h);
                t.width.hash(&mut h);
                t.height.hash(&mut h);
                t.content_hash.hash(&mut h);
            } else {
                0u8.hash(&mut h);
            }
        }
    }
    for l in &frame.scene_lights {
        if l.light.kind == axiom_core::LightKind::Directional {
            hash_scene_light(l, &mut h);
        }
    }
    if let Ok(amb_s) = serde_json::to_string(&frame.environment.ambient) {
        amb_s.hash(&mut h);
    }
    if let Ok(fog_s) = serde_json::to_string(&frame.environment.fog) {
        fog_s.hash(&mut h);
    }
    if let Ok(post_s) = serde_json::to_string(&frame.environment.post) {
        post_s.hash(&mut h);
    }
    let fade = frame.environment_fade.as_ref();
    if let Some(f) = fade.filter(|f| f.mixes_ambient()) {
        f.t.to_bits().hash(&mut h);
        for end in f.ends.iter() {
            if let Ok(ambient) = serde_json::to_string(&end.ambient) {
                ambient.hash(&mut h);
            }
        }
    }
    let mut sky_h = std::collections::hash_map::DefaultHasher::new();
    if let Some(f) = fade.filter(|f| f.mixes_sky()) {
        f.t.to_bits().hash(&mut sky_h);
        if let Ok(from) = serde_json::to_string(&f.ends[0].sky) {
            from.hash(&mut sky_h);
        }
    }
    if let Ok(sky_s) = serde_json::to_string(&frame.environment.sky) {
        sky_s.hash(&mut sky_h);
    }
    FrameWorldSig {
        scene: h.finish(),
        sky: sky_h.finish(),
    }
}

fn probe_signature(
    sp: &SceneProbe,
    world_instance_id: u64,
    world_sig: FrameWorldSig,
    content: u64,
    // Of all probes, and of this one alone.
    bakes: (u64, u64),
    sky_baked_sig: Option<u64>,
) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    world_instance_id.hash(&mut h);
    sp.id.hash(&mut h);
    bakes.hash(&mut h);
    match &sp.probe.source {
        ReflectionProbeSource::Scene {
            near,
            far,
            capture_sky,
            background_color,
        } => {
            0u8.hash(&mut h);
            near.to_bits().hash(&mut h);
            far.to_bits().hash(&mut h);
            capture_sky.hash(&mut h);
            if *capture_sky {
                sky_baked_sig.hash(&mut h);
            }
            for c in background_color {
                c.to_bits().hash(&mut h);
            }
            if sp.probe.refresh == ProbeRefresh::OnChange {
                world_sig.scene.hash(&mut h);
                content.hash(&mut h);
                if *capture_sky {
                    world_sig.sky.hash(&mut h);
                }
                for p in sp.position.to_array() {
                    p.to_bits().hash(&mut h);
                }
            }
        }
        ReflectionProbeSource::Equirectangular {
            path,
            rotation_degrees,
        } => {
            1u8.hash(&mut h);
            path.hash(&mut h);
            rotation_degrees.to_bits().hash(&mut h);
        }
        ReflectionProbeSource::Gradient {
            sky,
            equator,
            ground,
        } => {
            2u8.hash(&mut h);
            for c in sky.iter().chain(equator.iter()).chain(ground.iter()) {
                c.to_bits().hash(&mut h);
            }
        }
    }
    h.finish()
}

pub(crate) fn sky_picture_layout(device: &wgpu::Device) -> wgpu::BindGroupLayout {
    device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("sky picture"),
        entries: &[wgpu::BindGroupLayoutEntry {
            binding: 0,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: false },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        }],
    })
}

struct BakeResources {
    equirect_layout: wgpu::BindGroupLayout,
    bake_uniform_buf: wgpu::Buffer,
    bake_g0_bind: wgpu::BindGroup,
    bake_equirect_g0_bind: wgpu::BindGroup,
    brdf_pipeline: wgpu::RenderPipeline,
    equirect_pipeline: wgpu::RenderPipeline,
    gradient_pipeline: wgpu::RenderPipeline,
    downsample_pipeline: wgpu::RenderPipeline,
    prefilter_pipeline: wgpu::RenderPipeline,
    irradiance_pipeline: wgpu::RenderPipeline,
    capture_cube: wgpu::Texture,
    capture_cube_bind: wgpu::BindGroup,
    capture_mip0_faces: [wgpu::TextureView; 6],
    capture_depth: wgpu::TextureView,
    downsample_scratch: wgpu::Texture,
    downsample_scratch_view: wgpu::TextureView,
    prefilter_faces: Vec<[wgpu::TextureView; IBL_PREFILTER_MIPS as usize]>,
    irradiance_faces: Vec<wgpu::TextureView>,
    #[cfg_attr(not(test), allow(dead_code))]
    prefilter_tex: wgpu::Texture,
    #[cfg_attr(not(test), allow(dead_code))]
    brdf_tex: wgpu::Texture,
    #[cfg_attr(not(test), allow(dead_code))]
    irradiance_tex: wgpu::Texture,
    brdf_baked: bool,
}

/// Prepared per-frame IBL bake schedule created once by `IblGpu::prepare_frame` and consumed by
/// `IblGpu::bake_frame`, guaranteeing capture face `Globals` and GPU bakes agree on the exact
/// same slots with fair unbaked-first + round-robin scheduling.
pub struct PreparedIblFrame {
    sky_image: Option<Arc<EquirectImage>>,
    sky_ready: bool,
    sky_pending: bool,
    sky_target_sig: Option<u64>,
    probe_images: Vec<Option<ImageState>>,
    probe_sigs: Vec<Option<u64>>,
    /// Ordered local probe slots selected to bake this frame (unbaked first, then round-robin).
    selected_slots: Vec<usize>,
    /// Scene-capture subset of `selected_slots` requiring 6-face capture `Globals` upload.
    scene_slots: Vec<usize>,
    /// Number of dirty/pending probes or sky deferred beyond this frame's budget.
    pending_bakes: usize,
    /// Updated `refresh_cursor` after Pass-2 round-robin picks.
    next_refresh_cursor: usize,
}

impl PreparedIblFrame {
    /// A lightmap in the picture still loads: what an `on_load` probe captured now would stay
    /// without it.
    pub(crate) fn wait_for_lightmaps(&mut self, plan: &IblPlan) {
        let now = |slot: &usize| {
            let probe = &plan.probes[*slot].probe;
            let scene = matches!(probe.source, ReflectionProbeSource::Scene { .. });
            !(scene && probe.refresh == ProbeRefresh::OnLoad)
        };
        let selected = self.selected_slots.len();
        self.selected_slots.retain(now);
        self.scene_slots.retain(now);
        self.pending_bakes += selected - self.selected_slots.len();
    }

    pub fn scene_slots(&self) -> &[usize] {
        &self.scene_slots
    }
    pub fn selected_slots(&self) -> &[usize] {
        &self.selected_slots
    }
    pub fn pending_bakes(&self) -> usize {
        self.pending_bakes
    }
}

struct IblBuildJob {
    job: Job<BuiltIbl>,
    bake_epoch: u64,
}

pub(crate) struct BuiltIbl {
    ibl_core: Option<(
        wgpu::TextureView,
        wgpu::TextureView,
        wgpu::TextureView,
        BakeResources,
    )>,
    pub(crate) failed_core: bool,
    pub(crate) error: Option<String>,
    pub(crate) ms: f64,
    #[cfg(test)]
    _test_drop_hook: Option<crate::jobs::DropHook>,
    /// MUST stay the LAST field: Rust drops struct fields in declaration order, so when a detached
    /// worker or background drop reaper destroys an undelivered `BuiltIbl`, all GPU handles
    /// (`ibl_core`) finish destroying inside the driver BEFORE `_live_guard` decrements
    /// `live_build_workers` to 0.
    _live_guard: Option<LiveWorkerGuard>,
}

enum ImageState {
    Ready(Arc<EquirectImage>),
    Pending,
    Failed,
}

/// [`IblGpu::revalidate_headless_declared_images`]: `file_sig` of every declared image and
/// the decodes of the declared lightmap atlases.
#[derive(Default)]
pub struct HeadlessImages {
    pub sigs: BTreeMap<String, u64>,
    pub atlases: BTreeMap<String, Arc<EquirectImage>>,
}

/// [`IblGpu::request_atlas`]: a decoded atlas, one still loading, or one that failed.
pub(crate) enum AtlasLoad {
    Ready(Arc<EquirectImage>),
    Pending,
    Failed,
}

/// GPU owner for Reflection Probes & Split-Sum IBL (`@group(0)` bindings 6..10).
pub struct IblGpu {
    /// The picture of `slot_state[SKY_SLOT]` for the background, and its bytes.
    sky_picture: Option<(wgpu::BindGroup, u64)>,
    /// Bound uniform buffer read by scene & mesh shaders (`COPY_DST` updated via GPU copy).
    pub uniform: wgpu::Buffer,
    /// Staging buffer holding the active frame's `IblUniform`.
    active_uniform: wgpu::Buffer,
    /// Two-slot capture staging buffer:
    /// - slot 0 (`offset 0`): `capture_sky == false` (zero probes, zero global sky IBL)
    /// - slot 1 (`offset size_of::<IblUniform>()`): `capture_sky == true` (zero probes, active sky IBL)
    capture_uniforms: wgpu::Buffer,
    prefilter_view: wgpu::TextureView,
    irradiance_view: wgpu::TextureView,
    brdf_view: wgpu::TextureView,
    sampler: wgpu::Sampler,
    allocated: bool,
    bake: Option<BakeResources>,
    build_job: Option<IblBuildJob>,
    /// Physical live `ibl_build` OS thread count (held via `LiveWorkerGuard` until thread exit) so
    /// detached/abandoned/timed-out workers NEVER overlap with a newly spawned replacement.
    live_build_workers: Arc<std::sync::atomic::AtomicUsize>,
    build_spawns: u64,
    /// Scoped core build failure latch keyed to `bake_epoch` so a persistent core failure never
    /// retries in a loop, while removing all IBL sources or `render.bake_probes` clears it.
    core_build_error: Option<(u64, String)>,
    pipeline_builds: u64,
    last_build_ms: f64,
    /// The probe each cube layer is given to, baked or not.
    layer_owners: LayerOwners,
    /// What each cube layer (and the sky's) shows: `(world_instance_id, owner_id, signature)`, so
    /// neither a probe that takes another one's layer nor a new world with the same probe ID can
    /// EVER sample a stale cubemap while waiting to bake.
    slot_state: [Option<(u64, String, u64)>; MAX_PROBES + 1],
    /// Round-robin cursor preventing high-priority moving `OnChange` probes from starving others.
    refresh_cursor: usize,
    was_active: bool,
    last_bake_epoch: u64,
    pending_images: BTreeMap<String, PendingImageJob>,
    /// Physical live `ibl_image` decode threads (held via `LiveWorkerGuard` until thread exit):
    /// decoders ignore cancellation, so a detached one keeps its slot until it finishes.
    live_image_workers: Arc<std::sync::atomic::AtomicUsize>,
    failed_images: BTreeMap<String, String>,
    /// Publish token `(clear_epoch, latest_published_seq, absent_prune_epoch)` captured when each
    /// failure started so a newer valid decode (even if evicted from the 16-entry `IMAGE_CACHE` by
    /// a 17+ HDRI reload batch before the next frame!) automatically clears `failed_images`.
    failed_tokens: BTreeMap<String, PublishToken>,
    /// Observable counters of the last frame.
    last_declared_probes: usize,
    pub last_active_probes: usize,
    pub last_bakes: u64,
    pub total_bakes: u64,
    pub last_has_sky_ibl: bool,
    pub last_pending_bakes: usize,
    /// One bit per frame, newest lowest: an `OnChange` scene probe that was already baked was
    /// captured again.
    refresh_history: u128,
    /// The probe of the newest set bit.
    last_refreshed: String,
}

/// A scene probe re-baked in this many of the last 128 frames is reported by `observe`.
const CONTINUOUS_REFRESH: u32 = 32;

/// Shutdown: a bounded join of the running `ibl_build` worker, then its queued `BuiltIbl` (bake
/// textures and pipelines) is destroyed on the drop reaper, never on the renderer's thread.
impl Drop for IblGpu {
    fn drop(&mut self) {
        if let Some(active) = self.build_job.take() {
            active
                .job
                .shutdown_off_thread(crate::hdr_build::SHUTDOWN_JOIN);
        }
    }
}

impl IblGpu {
    pub fn layout_entries() -> [wgpu::BindGroupLayoutEntry; 5] {
        [
            wgpu::BindGroupLayoutEntry {
                binding: 6,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: std::num::NonZeroU64::new(
                        std::mem::size_of::<IblUniform>() as u64
                    ),
                },
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 7,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: true },
                    view_dimension: wgpu::TextureViewDimension::D2Array,
                    multisampled: false,
                },
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 8,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: true },
                    view_dimension: wgpu::TextureViewDimension::D2Array,
                    multisampled: false,
                },
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 9,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: true },
                    view_dimension: wgpu::TextureViewDimension::D2,
                    multisampled: false,
                },
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 10,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                count: None,
            },
        ]
    }

    pub fn bind_entries(&self) -> [wgpu::BindGroupEntry<'_>; 5] {
        [
            wgpu::BindGroupEntry {
                binding: 6,
                resource: self.uniform.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 7,
                resource: wgpu::BindingResource::TextureView(&self.prefilter_view),
            },
            wgpu::BindGroupEntry {
                binding: 8,
                resource: wgpu::BindingResource::TextureView(&self.irradiance_view),
            },
            wgpu::BindGroupEntry {
                binding: 9,
                resource: wgpu::BindingResource::TextureView(&self.brdf_view),
            },
            wgpu::BindGroupEntry {
                binding: 10,
                resource: wgpu::BindingResource::Sampler(&self.sampler),
            },
        ]
    }

    pub fn new(device: &wgpu::Device) -> Self {
        use wgpu::util::DeviceExt;
        crate::hdr_build::install_error_handler(device);
        let zero = IblUniform::default();
        let bytes = bytemuck::bytes_of(&zero);
        let uniform = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("ibl globals"),
            contents: bytes,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        });
        let active_uniform = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("ibl globals active staging"),
            contents: bytes,
            usage: wgpu::BufferUsages::COPY_SRC | wgpu::BufferUsages::COPY_DST,
        });
        let two_zero = [zero, zero];
        let capture_uniforms = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("ibl globals capture staging"),
            contents: bytemuck::cast_slice(&two_zero),
            usage: wgpu::BufferUsages::COPY_SRC | wgpu::BufferUsages::COPY_DST,
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("ibl trilinear sampler"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            address_mode_w: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let prefilter_view = placeholder_cube_array(device, "ibl prefilter placeholder");
        let irradiance_view = placeholder_cube_array(device, "ibl irradiance placeholder");
        let brdf_view = placeholder_brdf(device);
        Self {
            uniform,
            active_uniform,
            capture_uniforms,
            prefilter_view,
            irradiance_view,
            brdf_view,
            sampler,
            sky_picture: None,
            allocated: false,
            bake: None,
            layer_owners: Default::default(),
            last_declared_probes: 0,
            build_job: None,
            live_build_workers: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            build_spawns: 0,
            core_build_error: None,
            pipeline_builds: 0,
            last_build_ms: 0.0,
            slot_state: std::array::from_fn(|_| None),
            refresh_cursor: 0,
            was_active: false,
            last_bake_epoch: 0,
            pending_images: BTreeMap::new(),
            live_image_workers: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            failed_images: BTreeMap::new(),
            failed_tokens: BTreeMap::new(),
            last_active_probes: 0,
            last_bakes: 0,
            total_bakes: 0,
            last_has_sky_ibl: false,
            last_pending_bakes: 0,
            refresh_history: 0,
            last_refreshed: String::new(),
        }
    }

    /// `@group(1)` of the pipeline that draws the sky as background.
    pub(crate) fn sky_picture(&self) -> Option<&wgpu::BindGroup> {
        self.sky_picture.as_ref().map(|(picture, _)| picture)
    }
    fn forget_sky(&mut self) {
        self.slot_state[SKY_SLOT] = None;
        self.sky_picture = None;
    }

    /// Zeroes the GPU `IblUniform` and retires any in-flight pipeline/image jobs once when
    /// transitioning from an IBL-enabled scene to a legacy scene with zero probes and no
    /// equirectangular sky (zero per-frame work on legacy worlds, zero stuck jobs in `observe`).
    pub fn reset_if_active(&mut self, queue: &wgpu::Queue) {
        self.reset(queue, None);
    }

    /// [`Self::reset_if_active`] for a frame whose lightmap atlases this loader decodes
    /// ([`Self::request_atlas`]): the pending decodes and recorded failures of the atlas paths
    /// in `atlases` (`FrameLightmaps::ptrs`) stay.
    pub fn reset_keeping_images(
        &mut self,
        queue: &wgpu::Queue,
        atlases: &BTreeMap<String, String>,
    ) {
        self.reset(queue, Some(atlases));
    }

    fn reset(&mut self, queue: &wgpu::Queue, keep: Option<&BTreeMap<String, String>>) {
        poll_prewarm_jobs();
        let kept = |path: &String| keep.is_some_and(|k| k.contains_key(path));
        if !self.was_active
            && self.build_job.is_none()
            && self.pending_images.keys().all(kept)
            && self.failed_images.keys().all(kept)
            && self.core_build_error.is_none()
        {
            return;
        }
        self.forget_sky();
        if let Some(active) = self.build_job.take() {
            active.job.detach_off_thread();
        }
        let dropped: Vec<String> = self
            .pending_images
            .keys()
            .filter(|path| !kept(path))
            .cloned()
            .collect();
        for path in dropped {
            if let Some((job, _)) = self.pending_images.remove(&path) {
                job.detach();
            }
        }
        self.failed_images.retain(|path, _| kept(path));
        self.failed_tokens.retain(|path, _| kept(path));
        self.core_build_error = None;
        let zero = IblUniform::default();
        queue.write_buffer(&self.uniform, 0, bytemuck::bytes_of(&zero));
        self.slot_state.fill(None);
        self.layer_owners.fill(None);
        self.last_declared_probes = 0;
        self.last_active_probes = 0;
        self.last_bakes = 0;
        self.last_has_sky_ibl = false;
        self.last_pending_bakes = 0;
        self.refresh_history = 0;
        self.was_active = false;
    }

    fn record_image_failure(&mut self, path: String, msg: String, token: PublishToken) {
        // Ignore a stale failure if `path` has already been republished (or cache cleared) after
        // this load began.
        if path_published_since(&path, token) {
            self.clear_image_failure(&path);
            return;
        }
        self.failed_tokens.insert(path.clone(), token);
        self.failed_images.insert(path, msg);
    }

    fn clear_image_failure(&mut self, path: &str) {
        self.failed_images.remove(path);
        self.failed_tokens.remove(path);
    }

    /// Polls any in-flight background image decode jobs and clears cached/failed image state
    /// whenever `bake_epoch` advances (`render.bake_probes`).
    pub fn poll_images(&mut self, bake_epoch: u64) {
        poll_prewarm_jobs();
        if self.last_bake_epoch != bake_epoch {
            clear_image_cache();
            self.begin_bake_epoch(bake_epoch);
        }
        // Clear any previously failed path that has since been reloaded into `IMAGE_CACHE` OR had
        // a newer valid decode published (even if a >16-HDRI reload batch evicted its pixels from
        // the 16-entry cache before this frame!) BEFORE `IblPlan::build_filtered` filters probes.
        let mut cleared = Vec::new();
        for path in self.failed_images.keys() {
            let recovered_in_cache = try_cached_equirectangular(path).is_some();
            let superseded_by_publish = self
                .failed_tokens
                .get(path)
                .is_some_and(|&tok| path_published_since(path, tok));
            if recovered_in_cache || superseded_by_publish {
                cleared.push(path.clone());
            }
        }
        for path in cleared {
            self.clear_image_failure(&path);
        }
        let keys: Vec<String> = self.pending_images.keys().cloned().collect();
        for path in keys {
            let outcome = self
                .pending_images
                .get_mut(&path)
                .and_then(|(job, _)| job.poll());
            if let Some(outcome) = outcome {
                let spawn_token = self
                    .pending_images
                    .remove(&path)
                    .map_or_else(current_publish_token, |(_, tok)| tok);
                match outcome {
                    Outcome::Done {
                        value: Ok(_),
                        stop: None,
                    } => {
                        self.clear_image_failure(&path);
                    }
                    Outcome::Done {
                        value: Err(err), ..
                    } => {
                        let msg = format!("{err:#}");
                        eprintln!("axiom ibl: failed to load environment image '{path}': {msg}");
                        self.record_image_failure(path, msg, spawn_token);
                    }
                    Outcome::Done {
                        stop: Some(stop), ..
                    }
                    | Outcome::Abandoned { stop } => {
                        let msg = format!("image load {}", stop.name());
                        eprintln!("axiom ibl: environment image '{path}' {msg}");
                        self.record_image_failure(path, msg, spawn_token);
                    }
                }
            }
        }
    }

    pub fn failed_paths(&self) -> &BTreeMap<String, String> {
        &self.failed_images
    }

    pub fn is_allocated(&self) -> bool {
        self.allocated
    }

    /// Per-instance part of a `render.bake_probes` epoch change (the caller clears the
    /// process-wide image cache). Pending decoders are detached; they keep their
    /// `live_image_workers` slots until their threads are done with the result.
    fn begin_bake_epoch(&mut self, bake_epoch: u64) {
        self.failed_images.clear();
        self.failed_tokens.clear();
        self.core_build_error = None;
        // Cancel (do NOT detach) any running pipeline worker so repeated `render.bake_probes`
        // requests remain strictly bounded to one active worker at a time while stale results
        // are discarded by the epoch check in `step_prepare`.
        if let Some(active) = &mut self.build_job {
            active.job.cancel();
        }
        for (_, (job, _)) in std::mem::take(&mut self.pending_images) {
            job.detach();
        }
        self.last_bake_epoch = bake_epoch;
    }

    fn live_image_workers(&self) -> usize {
        self.live_image_workers
            .load(std::sync::atomic::Ordering::Acquire)
    }

    /// Counts one decode thread; the guard moves into the worker closure and releases the slot
    /// when the thread finishes (or at once if the spawn fails and drops the closure).
    fn image_worker_guard(&self) -> LiveWorkerGuard {
        self.live_image_workers
            .fetch_add(1, std::sync::atomic::Ordering::AcqRel);
        LiveWorkerGuard(Arc::clone(&self.live_image_workers))
    }

    /// The decode of a `render.lightmaps` atlas for the mesh renderer: started off-thread on a
    /// miss (bounded by the decode workers), failures recorded in [`Self::failed_paths`] until a
    /// newer decode of the path is published.
    pub(crate) fn request_atlas(&mut self, path: &str) -> AtlasLoad {
        match self.resolve_image(path, false) {
            ImageState::Ready(image) => AtlasLoad::Ready(image),
            ImageState::Pending => AtlasLoad::Pending,
            ImageState::Failed => AtlasLoad::Failed,
        }
    }

    fn resolve_image(&mut self, path: &str, sync_wait: bool) -> ImageState {
        if !axiom_core::is_verified_env_path(path) {
            let msg = "environment image path was not resolved by a content package".to_string();
            let tok = current_publish_token();
            self.failed_tokens.entry(path.to_string()).or_insert(tok);
            self.failed_images.entry(path.to_string()).or_insert(msg);
            return ImageState::Failed;
        }
        if !sync_wait {
            if let Some(img) = try_cached_equirectangular(path) {
                self.clear_image_failure(path);
                return ImageState::Ready(img);
            }
            if self.failed_images.contains_key(path) {
                if self
                    .failed_tokens
                    .get(path)
                    .is_some_and(|&tok| path_published_since(path, tok))
                {
                    self.clear_image_failure(path);
                } else {
                    return ImageState::Failed;
                }
            }
        }
        if sync_wait {
            // On strict headless `--screenshot` / `snapshot` paths, always revalidate live bytes
            // through the bounded 15s worker (fast bytes_hash hit if unchanged; immediately evicts
            // stale cache and fails if corrupted or deleted after warm-up).
            if let Some((old, _)) = self.pending_images.remove(path) {
                old.detach();
            }
            let spawn_token = current_publish_token();
            let deadline = Instant::now() + IMAGE_LOAD_TIMEOUT;
            // Wait (bounded by the same deadline) for a decode slot: detached decoders keep
            // theirs until their thread exits.
            while self.live_image_workers() >= MAX_CONCURRENT_IMAGE_JOBS {
                if Instant::now() >= deadline {
                    let msg = "image load timed out waiting for a decode worker".to_string();
                    eprintln!("axiom ibl: environment image '{path}' {msg}");
                    self.record_image_failure(path.to_string(), msg, spawn_token);
                    return ImageState::Failed;
                }
                std::thread::sleep(Duration::from_millis(2));
            }
            let p = path.to_string();
            let guard = self.image_worker_guard();
            // The slot is held until the decoded image has been sent or, if this job was
            // detached meanwhile, destroyed (`spawn_guarded`).
            let mut job = match Job::spawn_guarded(
                "ibl_image",
                p.clone(),
                IMAGE_LOAD_TIMEOUT,
                guard,
                move |_| load_equirectangular_revalidating(Path::new(&p)),
            ) {
                Ok(j) => j,
                Err(err) => {
                    let msg = format!("spawn image worker: {err:#}");
                    eprintln!("axiom ibl: environment image '{path}' {msg}");
                    self.record_image_failure(path.to_string(), msg, spawn_token);
                    return ImageState::Failed;
                }
            };
            while Instant::now() < deadline {
                if let Some(outcome) = job.poll() {
                    return match outcome {
                        Outcome::Done {
                            value: Ok(img),
                            stop: None,
                        } => {
                            self.clear_image_failure(path);
                            ImageState::Ready(img)
                        }
                        Outcome::Done {
                            value: Err(err), ..
                        } => {
                            let msg = format!("{err:#}");
                            eprintln!(
                                "axiom ibl: failed to load environment image '{path}': {msg}"
                            );
                            self.record_image_failure(path.to_string(), msg, spawn_token);
                            ImageState::Failed
                        }
                        Outcome::Done {
                            stop: Some(stop), ..
                        }
                        | Outcome::Abandoned { stop } => {
                            let msg = format!("image load {}", stop.name());
                            eprintln!("axiom ibl: environment image '{path}' {msg}");
                            self.record_image_failure(path.to_string(), msg, spawn_token);
                            ImageState::Failed
                        }
                    };
                }
                std::thread::sleep(Duration::from_millis(2));
            }
            job.detach();
            let msg = "image load timed out".to_string();
            eprintln!("axiom ibl: environment image '{path}' {msg}");
            self.record_image_failure(path.to_string(), msg, spawn_token);
            return ImageState::Failed;
        }
        // Bounded by live decode THREADS, not by `pending_images`: a bake epoch detaches pending
        // jobs whose decoders keep running (they ignore cancellation).
        if !self.pending_images.contains_key(path)
            && self.live_image_workers() < MAX_CONCURRENT_IMAGE_JOBS
        {
            let spawn_token = current_publish_token();
            let p = path.to_string();
            let guard = self.image_worker_guard();
            match Job::spawn_guarded(
                "ibl_image",
                p.clone(),
                IMAGE_LOAD_TIMEOUT,
                guard,
                move |_| load_equirectangular(Path::new(&p)),
            ) {
                Ok(job) => {
                    self.pending_images
                        .insert(path.to_string(), (job, spawn_token));
                }
                Err(err) => {
                    let msg = format!("spawn image worker: {err:#}");
                    eprintln!("axiom ibl: environment image '{path}' {msg}");
                    self.record_image_failure(path.to_string(), msg, spawn_token);
                    return ImageState::Failed;
                }
            }
        }
        ImageState::Pending
    }

    /// Drives background worker allocation of IBL bake textures and pipelines (`ibl_core`).
    /// Non-blocking on interactive frames (`sync_wait == false`), bounded wait spanning the full
    /// watchdog + `STOP_GRACE` (`HEADLESS_WAIT`) on headless/snapshot frames (`sync_wait == true`).
    /// Shared HDR capture pipelines (`hdr_scene`, `meshes.hdr`, custom HDR materials) are owned
    /// solely by `hdr_build::PostBuild` so Post and IBL never duplicate work or ping-pong latches.
    pub(crate) fn step_prepare(
        &mut self,
        device: &wgpu::Device,
        plan: &IblPlan,
        sync_wait: bool,
    ) -> bool {
        self.step_prepare_with_timeout(device, plan, sync_wait.then_some(HEADLESS_WAIT))
    }

    fn step_prepare_with_timeout(
        &mut self,
        device: &wgpu::Device,
        plan: &IblPlan,
        sync_timeout: Option<Duration>,
    ) -> bool {
        let epoch = self.last_bake_epoch;
        if self
            .core_build_error
            .as_ref()
            .is_some_and(|(ep, _)| *ep != epoch || !plan.needs_full_gpu())
        {
            self.core_build_error = None;
        }

        let deadline = sync_timeout.map(|d| Instant::now() + d);
        let mut need_rebind = false;

        // 1. Poll any already-running worker first.
        if let Some(active) = self.build_job.as_mut() {
            if active.bake_epoch != epoch {
                active.job.cancel();
            }
            let wait = deadline
                .map(|d| d.saturating_duration_since(Instant::now()))
                .unwrap_or(Duration::ZERO);
            if let Some(outcome) = active.job.poll_within(wait) {
                let active = self.build_job.take().unwrap();
                need_rebind |= self.finish_build_job_inner(active, outcome, epoch, plan);
            } else {
                if deadline.is_some() {
                    let active = self.build_job.take().unwrap();
                    active.job.detach_off_thread();
                    if active.bake_epoch == epoch && !self.allocated && plan.needs_full_gpu() {
                        self.core_build_error =
                            Some((epoch, "IBL pipeline build timed out".to_owned()));
                    }
                }
                return need_rebind;
            }
        }

        // 2. Spawn at most ONE physical worker OS thread at any instant (`live_build_workers == 0`),
        //    so detached / abandoned / timed-out workers can NEVER overlap or accumulate behind a
        //    blocked GPU driver call.
        let need_core = !self.allocated && plan.needs_full_gpu() && self.core_build_error.is_none();
        if self.build_job.is_none() && need_core {
            if self
                .live_build_workers
                .load(std::sync::atomic::Ordering::Acquire)
                > 0
            {
                if let Some(limit) = deadline {
                    while self
                        .live_build_workers
                        .load(std::sync::atomic::Ordering::Acquire)
                        > 0
                    {
                        if Instant::now() >= limit {
                            self.core_build_error = Some((
                                epoch,
                                "IBL pipeline build timed out waiting for previous worker to finish"
                                    .to_owned(),
                            ));
                            return need_rebind;
                        }
                        std::thread::sleep(Duration::from_millis(2));
                    }
                } else {
                    return need_rebind;
                }
            }
            let dev = device.clone();
            let sampler = self.sampler.clone();
            self.live_build_workers
                .fetch_add(1, std::sync::atomic::Ordering::AcqRel);
            let live_guard = LiveWorkerGuard(Arc::clone(&self.live_build_workers));
            match Job::spawn(
                "ibl_build",
                "ibl pipelines",
                BUILD_TIMEOUT,
                move |progress| {
                    let mut built = build_ibl_worker(&dev, &sampler, progress);
                    // Attach the guard as the LAST field of `BuiltIbl` so even if the receiver was
                    // detached, all GPU resources drop off the render thread BEFORE the counter
                    // decrements to 0.
                    built._live_guard = Some(live_guard);
                    built
                },
            ) {
                Ok(job) => {
                    self.build_spawns += 1;
                    self.build_job = Some(IblBuildJob {
                        job,
                        bake_epoch: epoch,
                    });
                }
                Err(err) => {
                    self.core_build_error = Some((
                        epoch,
                        format!("IBL pipeline worker could not start: {err:#}"),
                    ));
                    return need_rebind;
                }
            }
            if let Some(active) = self.build_job.as_mut() {
                let wait = deadline
                    .map(|d| d.saturating_duration_since(Instant::now()))
                    .unwrap_or(Duration::ZERO);
                if let Some(outcome) = active.job.poll_within(wait) {
                    let active = self.build_job.take().unwrap();
                    need_rebind |= self.finish_build_job_inner(active, outcome, epoch, plan);
                } else if deadline.is_some() {
                    let active = self.build_job.take().unwrap();
                    active.job.detach_off_thread();
                    if !self.allocated && plan.needs_full_gpu() {
                        self.core_build_error =
                            Some((epoch, "IBL pipeline build timed out".to_owned()));
                    }
                }
            }
        }
        need_rebind
    }

    fn finish_build_job_inner(
        &mut self,
        active: IblBuildJob,
        outcome: Outcome<BuiltIbl>,
        epoch: u64,
        plan: &IblPlan,
    ) -> bool {
        let same_epoch = active.bake_epoch == epoch;
        let mut need_rebind = false;
        match outcome {
            Outcome::Done {
                value: built,
                stop: stop @ (None | Some(Stop::TimedOut)),
            } => {
                self.last_build_ms = built.ms;
                self.pipeline_builds += 1;
                if let Some(core) = built.ibl_core {
                    if !self.allocated {
                        let (prefilter_view, irradiance_view, brdf_view, bake) = core;
                        self.prefilter_view = prefilter_view;
                        self.irradiance_view = irradiance_view;
                        self.brdf_view = brdf_view;
                        self.bake = Some(bake);
                        self.allocated = true;
                        self.core_build_error = None;
                        need_rebind = true;
                    } else {
                        crate::jobs::drop_off_thread(core);
                    }
                }
                if same_epoch && !self.allocated && plan.needs_full_gpu() {
                    let timed_out = matches!(stop, Some(Stop::TimedOut));
                    if built.failed_core || timed_out {
                        let err_msg = built.error.unwrap_or_else(|| {
                            if timed_out {
                                "IBL pipeline build timed out".to_owned()
                            } else {
                                "IBL pipeline build failed".to_owned()
                            }
                        });
                        self.core_build_error = Some((epoch, err_msg));
                    }
                }
            }
            Outcome::Done {
                value: built,
                stop: Some(Stop::Cancelled),
            } => {
                self.last_build_ms = built.ms;
                self.pipeline_builds += 1;
                if let Some(core) = built.ibl_core {
                    if !self.allocated {
                        let (prefilter_view, irradiance_view, brdf_view, bake) = core;
                        self.prefilter_view = prefilter_view;
                        self.irradiance_view = irradiance_view;
                        self.brdf_view = brdf_view;
                        self.bake = Some(bake);
                        self.allocated = true;
                        self.core_build_error = None;
                        need_rebind = true;
                    } else {
                        crate::jobs::drop_off_thread(core);
                    }
                }
            }
            Outcome::Abandoned { stop } => {
                active.job.detach_off_thread();
                if same_epoch && !self.allocated && plan.needs_full_gpu() {
                    let msg = format!("IBL pipeline build {}", stop.name());
                    self.core_build_error = Some((epoch, msg));
                }
            }
        }
        need_rebind
    }

    /// Resolves images and computes the exact per-frame bake schedule using a 2-pass fair
    /// scheduler: unbaked slots (including probes shifted into a new slot) ALWAYS run before
    /// already-baked `OnChange` refreshes, and refreshes rotate round-robin so moving objects can
    /// never starve lower-priority probes. `capture_sky: true` scene probes defer automatically
    /// while a required equirectangular sky image is still loading.
    pub fn prepare_frame(
        &mut self,
        plan: &IblPlan,
        sync_bake: bool,
        scene_capture_ready: bool,
    ) -> PreparedIblFrame {
        for (layer, owner) in self.layer_owners.iter_mut().enumerate() {
            let index = plan.layers.iter().position(|l| *l == layer);
            let next = index.map(|i| (plan.world_instance_id, plan.probes[i].id.as_str()));
            if owner.as_ref().map(|(world, id)| (*world, id.as_str())) != next {
                *owner = next.map(|(world, id)| (world, id.to_owned()));
            }
            // What a probe left in its layer is gone, also when it comes back before the next
            // one was captured.
            let baked = &mut self.slot_state[layer];
            if baked.as_ref().map(|(world, id, _)| (*world, id.as_str())) != next {
                *baked = None;
            }
        }
        if !self.allocated {
            return PreparedIblFrame {
                sky_image: None,
                sky_ready: false,
                sky_pending: plan.equirect_sky.is_some(),
                sky_target_sig: None,
                probe_images: Vec::new(),
                probe_sigs: Vec::new(),
                selected_slots: Vec::new(),
                scene_slots: Vec::new(),
                pending_bakes: plan.probes.len() + usize::from(plan.equirect_sky.is_some()),
                next_refresh_cursor: self.refresh_cursor,
            };
        }

        let mut sky_image: Option<Arc<EquirectImage>> = None;
        let mut sky_ready = false;
        let mut sky_pending = false;
        let mut sky_target_sig: Option<u64> = None;
        let mut pending_bakes = 0usize;

        if let Some((path, ..)) = &plan.equirect_sky {
            match self.resolve_image(path, sync_bake) {
                ImageState::Ready(img) => {
                    let mut h = std::collections::hash_map::DefaultHasher::new();
                    img.file_sig.hash(&mut h);
                    plan.bake_epoch.hash(&mut h);
                    sky_target_sig = Some(h.finish());
                    sky_image = Some(img);
                    sky_ready = true;
                }
                ImageState::Pending => {
                    sky_pending = true;
                    pending_bakes += 1;
                    // Only reuse an existing baked sky if it belongs to the exact same path.
                    if self.slot_state[SKY_SLOT]
                        .as_ref()
                        .is_some_and(|(_, owner, _)| owner == path)
                    {
                        sky_ready = true;
                        sky_target_sig = self.slot_state[SKY_SLOT].as_ref().map(|(_, _, s)| *s);
                    }
                }
                ImageState::Failed => {
                    sky_ready = false;
                    sky_pending = false;
                    sky_target_sig = None;
                }
            }
        }

        let n = plan.probes.len();
        let mut probe_images = Vec::with_capacity(n);
        let mut probe_sigs = Vec::with_capacity(n);
        let mut unbaked_candidates = Vec::new();
        let mut refresh_candidates = Vec::new();

        for (slot, sp) in plan.probes.iter().enumerate() {
            let baked = &self.slot_state[plan.layers[slot]];
            let owner_matches = baked
                .as_ref()
                .is_some_and(|(inst, owner, _)| *inst == plan.world_instance_id && owner == &sp.id);
            let current_sig = if owner_matches {
                baked.as_ref().map(|(_, _, s)| *s)
            } else {
                None
            };
            let base_sig = probe_signature(
                sp,
                plan.world_instance_id,
                plan.world_sig,
                plan.content[slot],
                (plan.bake_epoch, plan.bakes[slot]),
                sky_target_sig,
            );

            let (img_state, full_sig, eligible, deferred) = match &sp.probe.source {
                ReflectionProbeSource::Scene { capture_sky, .. } => {
                    let dirty = current_sig != Some(base_sig);
                    if !dirty {
                        (None, Some(base_sig), false, false)
                    } else if !scene_capture_ready || (*capture_sky && sky_pending) {
                        // Never bake a `capture_sky: true` probe against a pending/missing HDRI.
                        (None, Some(base_sig), false, true)
                    } else {
                        (None, Some(base_sig), true, false)
                    }
                }
                ReflectionProbeSource::Equirectangular { path, .. } => {
                    let st = self.resolve_image(path, sync_bake);
                    match &st {
                        ImageState::Ready(img) => {
                            let mut h = std::collections::hash_map::DefaultHasher::new();
                            base_sig.hash(&mut h);
                            img.file_sig.hash(&mut h);
                            let fsig = h.finish();
                            let dirty = current_sig != Some(fsig);
                            (Some(st), Some(fsig), dirty, false)
                        }
                        ImageState::Pending => (Some(st), None, false, true),
                        ImageState::Failed => (Some(st), None, false, false),
                    }
                }
                ReflectionProbeSource::Gradient { .. } => {
                    let dirty = current_sig != Some(base_sig);
                    (None, Some(base_sig), dirty, false)
                }
            };
            probe_images.push(img_state);
            probe_sigs.push(full_sig);
            if deferred {
                pending_bakes += 1;
            } else if eligible {
                if !owner_matches {
                    unbaked_candidates.push(slot);
                } else {
                    refresh_candidates.push(slot);
                }
            }
        }

        let budget = if sync_bake {
            MAX_PROBES
        } else {
            MAX_INTERACTIVE_BAKES_PER_FRAME
        };
        let mut selected_slots = Vec::new();
        // Pass 1: unbaked slots strictly first (prevents starvation of initial bakes).
        for slot in &unbaked_candidates {
            if selected_slots.len() < budget {
                selected_slots.push(*slot);
            } else {
                pending_bakes += 1;
            }
        }
        // Pass 2: round-robin refreshes starting from `self.refresh_cursor`.
        let mut next_refresh_cursor = self.refresh_cursor;
        if !refresh_candidates.is_empty() {
            // By layer: the order in the plan changes as probes come and go.
            let start = self.refresh_cursor % MAX_PROBES;
            refresh_candidates
                .sort_unstable_by_key(|&s| (plan.layers[s] + MAX_PROBES - start) % MAX_PROBES);
            for slot in refresh_candidates {
                if selected_slots.len() < budget {
                    selected_slots.push(slot);
                    next_refresh_cursor = (plan.layers[slot] + 1) % MAX_PROBES;
                } else {
                    pending_bakes += 1;
                }
            }
        }
        let scene_slots: Vec<usize> = selected_slots
            .iter()
            .copied()
            .filter(|&slot| {
                matches!(
                    plan.probes[slot].probe.source,
                    ReflectionProbeSource::Scene { .. }
                )
            })
            .collect();

        PreparedIblFrame {
            sky_image,
            sky_ready,
            sky_pending,
            sky_target_sig,
            probe_images,
            probe_sigs,
            selected_slots,
            scene_slots,
            pending_bakes,
            next_refresh_cursor,
        }
    }

    /// Runs any scheduled IBL bakes (BRDF LUT, equirectangular sky, and `prepared.selected_slots`)
    /// into `encoder` and publishes `active_uniform` into `self.uniform`.
    ///
    /// `render_scene_face(encoder, slot, face, color_view, depth_view, capture_sky, bg_color)`
    /// is invoked only for dirty `source: "scene"` probes in `prepared.scene_slots()`.
    #[allow(clippy::too_many_arguments)]
    pub fn bake_frame<F>(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        plan: &IblPlan,
        prepared: PreparedIblFrame,
        mut render_scene_face: F,
    ) where
        F: FnMut(
            &mut wgpu::CommandEncoder,
            usize,
            usize,
            &wgpu::TextureView,
            &wgpu::TextureView,
            bool,
            [f32; 3],
        ),
    {
        self.last_bakes = 0;
        self.last_pending_bakes = prepared.pending_bakes;
        self.last_declared_probes = plan.declared;
        self.was_active = true;

        if !self.allocated {
            self.last_active_probes = 0;
            self.last_has_sky_ibl = false;
            let zero = IblUniform::default();
            queue.write_buffer(&self.uniform, 0, bytemuck::bytes_of(&zero));
            return;
        }

        let mut active_uniform = plan.uniform;
        if plan.equirect_sky.is_none() || (!prepared.sky_ready && !prepared.sky_pending) {
            self.forget_sky();
        }
        if !prepared.sky_ready {
            active_uniform.header[1] = 0.0;
            active_uniform.sky_info[0] = 0.0;
        }

        let mut bake_bytes = Vec::<u8>::new();
        let push_bake = |buf: &mut Vec<u8>, u: BakeUniform| -> u32 {
            let offset = buf.len() as u32;
            buf.extend_from_slice(bytemuck::bytes_of(&u));
            buf.resize(
                buf.len() + (BAKE_STRIDE - std::mem::size_of::<BakeUniform>()),
                0,
            );
            offset
        };

        let Some(bake) = self.bake.as_mut() else {
            queue.write_buffer(&self.uniform, 0, bytemuck::bytes_of(&IblUniform::default()));
            return;
        };

        // 1. One-time BRDF integration LUT pass.
        if !bake.brdf_baked {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("ibl brdf lut pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &self.brdf_view,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
            });
            pass.set_pipeline(&bake.brdf_pipeline);
            pass.draw(0..3, 0..1);
            bake.brdf_baked = true;
        }

        // Helper: downsamples `capture_cube` mips 1..5 and runs edge-aligned GGX prefilter +
        // irradiance into `slot`.
        let filter_slot = |encoder: &mut wgpu::CommandEncoder,
                           bake: &BakeResources,
                           bake_bytes: &mut Vec<u8>,
                           slot: usize| {
            for m in 1..IBL_PREFILTER_MIPS {
                let sz = (IBL_CUBEMAP_RES >> m).max(1);
                let half_texel = 0.5 / (sz as f32 * 2.0);
                for face in 0..6u32 {
                    let off = push_bake(
                        bake_bytes,
                        BakeUniform {
                            face_rough_rot_int: [face as f32, (m - 1) as f32, half_texel, 1.0],
                            ..Default::default()
                        },
                    );
                    {
                        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                            label: Some("ibl downsample"),
                            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                                view: &bake.downsample_scratch_view,
                                resolve_target: None,
                                ops: wgpu::Operations {
                                    load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                                    store: wgpu::StoreOp::Store,
                                },
                            })],
                            depth_stencil_attachment: None,
                            timestamp_writes: None,
                            occlusion_query_set: None,
                        });
                        pass.set_viewport(0.0, 0.0, sz as f32, sz as f32, 0.0, 1.0);
                        pass.set_scissor_rect(0, 0, sz, sz);
                        pass.set_pipeline(&bake.downsample_pipeline);
                        pass.set_bind_group(0, &bake.bake_g0_bind, &[off]);
                        pass.set_bind_group(1, &bake.capture_cube_bind, &[]);
                        pass.draw(0..3, 0..1);
                    }
                    encoder.copy_texture_to_texture(
                        wgpu::TexelCopyTextureInfo {
                            texture: &bake.downsample_scratch,
                            mip_level: 0,
                            origin: wgpu::Origin3d::ZERO,
                            aspect: wgpu::TextureAspect::All,
                        },
                        wgpu::TexelCopyTextureInfo {
                            texture: &bake.capture_cube,
                            mip_level: m,
                            origin: wgpu::Origin3d {
                                x: 0,
                                y: 0,
                                z: face,
                            },
                            aspect: wgpu::TextureAspect::All,
                        },
                        wgpu::Extent3d {
                            width: sz,
                            height: sz,
                            depth_or_array_layers: 1,
                        },
                    );
                }
            }
            let max_mip = (IBL_PREFILTER_MIPS - 1).max(1) as f32;
            for m in 0..IBL_PREFILTER_MIPS {
                let roughness = m as f32 / max_mip;
                let dst_res = (IBL_CUBEMAP_RES >> m).max(2) as f32;
                for face in 0..6usize {
                    let off = push_bake(
                        bake_bytes,
                        BakeUniform {
                            face_rough_rot_int: [face as f32, roughness, dst_res, 1.0],
                            ..Default::default()
                        },
                    );
                    let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                        label: Some("ibl prefilter ggx"),
                        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                            view: &bake.prefilter_faces[slot * 6 + face][m as usize],
                            resolve_target: None,
                            ops: wgpu::Operations {
                                load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                                store: wgpu::StoreOp::Store,
                            },
                        })],
                        depth_stencil_attachment: None,
                        timestamp_writes: None,
                        occlusion_query_set: None,
                    });
                    pass.set_pipeline(&bake.prefilter_pipeline);
                    pass.set_bind_group(0, &bake.bake_g0_bind, &[off]);
                    pass.set_bind_group(1, &bake.capture_cube_bind, &[]);
                    pass.draw(0..3, 0..1);
                }
            }
            let irr_res = IBL_IRRADIANCE_RES.max(2) as f32;
            for face in 0..6usize {
                let off = push_bake(
                    bake_bytes,
                    BakeUniform {
                        face_rough_rot_int: [face as f32, 0.0, irr_res, 1.0],
                        ..Default::default()
                    },
                );
                let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("ibl irradiance"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &bake.irradiance_faces[slot * 6 + face],
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    depth_stencil_attachment: None,
                    timestamp_writes: None,
                    occlusion_query_set: None,
                });
                pass.set_pipeline(&bake.irradiance_pipeline);
                pass.set_bind_group(0, &bake.bake_g0_bind, &[off]);
                pass.set_bind_group(1, &bake.capture_cube_bind, &[]);
                pass.draw(0..3, 0..1);
            }
        };

        let render_equirect = |device: &wgpu::Device,
                               queue: &wgpu::Queue,
                               encoder: &mut wgpu::CommandEncoder,
                               bake: &BakeResources,
                               bake_bytes: &mut Vec<u8>,
                               img: &EquirectImage,
                               rot_rad: f32,
                               intensity: f32| {
            let tex = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("ibl equirect upload"),
                size: wgpu::Extent3d {
                    width: img.width,
                    height: img.height,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: HDR_FORMAT,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            });
            queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: &tex,
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                bytemuck::cast_slice(&img.rgba16f),
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(img.width * 8),
                    rows_per_image: Some(img.height),
                },
                wgpu::Extent3d {
                    width: img.width,
                    height: img.height,
                    depth_or_array_layers: 1,
                },
            );
            let view = tex.create_view(&Default::default());
            let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("ibl equirect bind"),
                layout: &bake.equirect_layout,
                entries: &[wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&view),
                }],
            });
            for face in 0..6usize {
                let off = push_bake(
                    bake_bytes,
                    BakeUniform {
                        face_rough_rot_int: [face as f32, 0.0, rot_rad, intensity],
                        ..Default::default()
                    },
                );
                let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("ibl equirect to cube"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &bake.capture_mip0_faces[face],
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    depth_stencil_attachment: None,
                    timestamp_writes: None,
                    occlusion_query_set: None,
                });
                pass.set_pipeline(&bake.equirect_pipeline);
                pass.set_bind_group(0, &bake.bake_equirect_g0_bind, &[off]);
                pass.set_bind_group(1, &bind, &[]);
                pass.draw(0..3, 0..1);
            }
            view
        };

        // 2. Bake global equirectangular sky IBL (slot SKY_SLOT = 8) FIRST at unit intensity and
        // zero rotation (runtime `sky.intensity` and `sky.rotation_degrees` apply in `ibl.wgsl`
        // with zero texture upload or re-bake cost).
        if let (Some((sky_path, ..)), Some(img), Some(sig)) = (
            &plan.equirect_sky,
            &prepared.sky_image,
            prepared.sky_target_sig,
        ) {
            let matches_current = self.slot_state[SKY_SLOT]
                .as_ref()
                .is_some_and(|(_, owner, s)| owner == sky_path && *s == sig);
            if !matches_current {
                let view =
                    render_equirect(device, queue, encoder, bake, &mut bake_bytes, img, 0.0, 1.0);
                let picture = device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("sky picture"),
                    layout: &sky_picture_layout(device),
                    entries: &[wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureView(&view),
                    }],
                });
                let bytes = u64::from(img.width) * u64::from(img.height) * 8;
                self.sky_picture = Some((picture, bytes));
                filter_slot(encoder, bake, &mut bake_bytes, SKY_SLOT);
                self.slot_state[SKY_SLOT] = Some((0, sky_path.clone(), sig));
                self.last_bakes += 1;
                self.total_bakes += 1;
            }
        }

        // Prepare two capture staging uniforms so scene captures never self-sample local probes:
        // - slot 0: capture_sky == false (no probes, no global sky IBL)
        // - slot 1: capture_sky == true (no probes, global HDRI sky IBL enabled from already-baked slot 8)
        let cap_no_sky = IblUniform {
            header: [0.0; 4],
            sky_info: [0.0, (IBL_PREFILTER_MIPS - 1) as f32, SKY_SLOT as f32, 0.0],
            probes: [GpuReflectionProbe::default(); MAX_PROBES],
        };
        let cap_with_sky = IblUniform {
            header: [
                0.0,
                active_uniform.header[1],
                active_uniform.header[2],
                active_uniform.header[3],
            ],
            sky_info: active_uniform.sky_info,
            probes: [GpuReflectionProbe::default(); MAX_PROBES],
        };
        let cap_pair = [cap_no_sky, cap_with_sky];
        let uniform_bytes_len = std::mem::size_of::<IblUniform>() as u64;
        if !prepared.scene_slots.is_empty() {
            queue.write_buffer(&self.capture_uniforms, 0, bytemuck::cast_slice(&cap_pair));
        }

        self.refresh_history <<= 1;
        // 3. Execute scheduled local probe bakes (unbaked first, then round-robin refreshes).
        for &slot in &prepared.selected_slots {
            let sp = &plan.probes[slot];
            let layer = plan.layers[slot];
            let Some(sig) = prepared.probe_sigs[slot] else {
                continue;
            };
            match &sp.probe.source {
                ReflectionProbeSource::Scene {
                    capture_sky,
                    background_color,
                    ..
                } => {
                    let src_offset = if *capture_sky { uniform_bytes_len } else { 0 };
                    encoder.copy_buffer_to_buffer(
                        &self.capture_uniforms,
                        src_offset,
                        &self.uniform,
                        0,
                        uniform_bytes_len,
                    );
                    for face in 0..6usize {
                        render_scene_face(
                            encoder,
                            slot,
                            face,
                            &bake.capture_mip0_faces[face],
                            &bake.capture_depth,
                            *capture_sky,
                            *background_color,
                        );
                    }
                    filter_slot(encoder, bake, &mut bake_bytes, layer);
                    if self.slot_state[layer]
                        .as_ref()
                        .is_some_and(|(world, owner, _)| {
                            *world == plan.world_instance_id && *owner == sp.id
                        })
                    {
                        self.refresh_history |= 1;
                        self.last_refreshed.clone_from(&sp.id);
                    }
                    self.slot_state[layer] = Some((plan.world_instance_id, sp.id.clone(), sig));
                    self.last_bakes += 1;
                    self.total_bakes += 1;
                }
                ReflectionProbeSource::Equirectangular {
                    rotation_degrees, ..
                } => {
                    if let Some(ImageState::Ready(img)) = prepared.probe_images[slot].as_ref() {
                        render_equirect(
                            device,
                            queue,
                            encoder,
                            bake,
                            &mut bake_bytes,
                            img,
                            rotation_degrees.to_radians(),
                            1.0,
                        );
                        filter_slot(encoder, bake, &mut bake_bytes, layer);
                        self.slot_state[layer] = Some((plan.world_instance_id, sp.id.clone(), sig));
                        self.last_bakes += 1;
                        self.total_bakes += 1;
                    }
                }
                ReflectionProbeSource::Gradient {
                    sky,
                    equator,
                    ground,
                } => {
                    for face in 0..6usize {
                        let off = push_bake(
                            &mut bake_bytes,
                            BakeUniform {
                                face_rough_rot_int: [face as f32, 0.0, 0.0, 1.0],
                                sky: [sky[0], sky[1], sky[2], 1.0],
                                equator: [equator[0], equator[1], equator[2], 1.0],
                                ground: [ground[0], ground[1], ground[2], 1.0],
                            },
                        );
                        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                            label: Some("ibl gradient to cube"),
                            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                                view: &bake.capture_mip0_faces[face],
                                resolve_target: None,
                                ops: wgpu::Operations {
                                    load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                                    store: wgpu::StoreOp::Store,
                                },
                            })],
                            depth_stencil_attachment: None,
                            timestamp_writes: None,
                            occlusion_query_set: None,
                        });
                        pass.set_pipeline(&bake.gradient_pipeline);
                        pass.set_bind_group(0, &bake.bake_g0_bind, &[off]);
                        pass.draw(0..3, 0..1);
                    }
                    filter_slot(encoder, bake, &mut bake_bytes, layer);
                    self.slot_state[layer] = Some((plan.world_instance_id, sp.id.clone(), sig));
                    self.last_bakes += 1;
                    self.total_bakes += 1;
                }
            }
        }
        self.refresh_cursor = prepared.next_refresh_cursor;

        // 4. Verify slot ownership (world instance + probe ID) before publishing uniforms: a slot
        // is ready ONLY if its baked cubemap belongs to the exact current world & probe ID.
        let mut ready_probe_count = 0usize;
        for (slot, sp) in plan.probes.iter().enumerate() {
            let layer = plan.layers[slot];
            let failed = matches!(prepared.probe_images[slot], Some(ImageState::Failed));
            if failed {
                self.slot_state[layer] = None;
            }
            let slot_ready = !failed
                && self.slot_state[layer]
                    .as_ref()
                    .is_some_and(|(inst, owner, _)| {
                        *inst == plan.world_instance_id && owner == &sp.id
                    });
            if slot_ready {
                ready_probe_count += 1;
            } else {
                active_uniform.probes[slot].box_max_flags =
                    active_uniform.probes[slot].box_min_blend;
                active_uniform.probes[slot].center_intensity[3] = 0.0;
                active_uniform.probes[slot].params[0] = 0.0;
            }
        }

        // Clear cached ownership for now-unused layers.
        for (layer, slot) in self.slot_state[..MAX_PROBES].iter_mut().enumerate() {
            if !plan.layers.contains(&layer) {
                *slot = None;
            }
        }

        self.last_active_probes = ready_probe_count;
        self.last_has_sky_ibl = prepared.sky_ready && active_uniform.header[1] > 0.5;
        if ready_probe_count == 0 {
            active_uniform.header[0] = 0.0;
        }

        // Upload staged bake uniforms (executes before encoder submission on wgpu queue).
        if !bake_bytes.is_empty() {
            debug_assert!(bake_bytes.len() <= BAKE_STRIDE * MAX_BAKE_PASSES_PER_FRAME);
            queue.write_buffer(&bake.bake_uniform_buf, 0, &bake_bytes);
        }

        // Publish active IBL uniform to GPU after any scene capture passes.
        queue.write_buffer(&self.active_uniform, 0, bytemuck::bytes_of(&active_uniform));
        encoder.copy_buffer_to_buffer(&self.active_uniform, 0, &self.uniform, 0, uniform_bytes_len);
    }

    /// Revalidates EVERY declared `.hdr`/`.png` environment/probe image in `frame` (including
    /// disabled probes, inactive scenes, 9th+ probes, and previously failed probes) BEFORE
    /// `IblPlan::build_filtered` runs on strict headless `--screenshot` / `snapshot` frames.
    /// Returns `Ok(path -> file_sig)` on success (clearing any recovered failures so
    /// `IblPlan::build_filtered` includes the recovered probe in this frame's bake), or
    /// `Err((path, reason))` on any unavailable/corrupt image. The decodes of declared lightmap
    /// atlases (`frame.lightmaps`, within the atlas budget) are kept so the frame's atlases
    /// do not depend on them staying in the shared image cache; other decodes are dropped.
    /// Atlases that no layer shows with the frame's weights are left alone: there may be many
    /// times the budget of them.
    pub fn revalidate_headless_declared_images(
        &mut self,
        frame: &RenderFrame,
    ) -> std::result::Result<HeadlessImages, (String, String)> {
        let unwanted = frame.lightmaps.unwanted(&frame.meshes);
        let mut all_paths: BTreeSet<String> = (frame.declared_env_images.iter())
            .filter(|path| !unwanted.contains(path.as_str()))
            .cloned()
            .collect();
        if let Some(Sky::Equirectangular { path, .. }) = &frame.environment.sky {
            all_paths.insert(path.clone());
        }
        for sp in &frame.probes {
            if let ReflectionProbeSource::Equirectangular { path, .. } = &sp.probe.source {
                all_paths.insert(path.clone());
            }
        }
        let mut verified = HeadlessImages::default();
        for path in all_paths {
            match self.resolve_image(&path, true) {
                ImageState::Ready(img) => {
                    if frame.lightmaps.ptrs.contains_key(&path) {
                        verified.atlases.insert(path.clone(), img.clone());
                    }
                    verified.sigs.insert(path, img.file_sig);
                }
                _ => {
                    let err = self
                        .failed_images
                        .get(&path)
                        .map(String::as_str)
                        .unwrap_or("environment image failed or unavailable");
                    let reason = format!("environment image '{path}' failed: {err}");
                    return Err((path, reason));
                }
            }
        }
        Ok(verified)
    }

    /// Strictly validates EVERY declared IBL resource on a headless `--screenshot` / `snapshot`
    /// frame — including disabled declarations, probes beyond the eight in use, full top-8 plan
    /// membership, and exact `file_sig` identity between revalidated disk bytes and the prepared
    /// images about to be baked — returning `Some(reason)` on any mismatch or failure.
    pub fn validate_headless_frame(
        &mut self,
        frame: &RenderFrame,
        plan: &IblPlan,
        prepared: &PreparedIblFrame,
        scene_capture_ready: bool,
    ) -> Option<String> {
        self.validate_headless_frame_with(frame, plan, prepared, scene_capture_ready, None)
    }

    /// [`Self::validate_headless_frame`] against `revalidated`, the frame's earlier
    /// [`Self::revalidate_headless_declared_images`] (None reads the images again): the
    /// identities checked are those of the bytes the frame's atlases were taken from.
    pub fn validate_headless_frame_with(
        &mut self,
        frame: &RenderFrame,
        plan: &IblPlan,
        prepared: &PreparedIblFrame,
        scene_capture_ready: bool,
        revalidated: Option<&HeadlessImages>,
    ) -> Option<String> {
        if plan.needs_full_gpu() {
            if let Some((_, err)) = &self.core_build_error {
                return Some(format!("IBL GPU pipeline build failed: {err}"));
            }
        }
        if !self.allocated {
            return Some("IBL GPU textures/pipelines were not built (timed out or failed)".into());
        }
        if plan.has_scene_probe() && !scene_capture_ready {
            return Some(
                "scene reflection probe HDR capture pipelines are not ready (timed out or failed)"
                    .into(),
            );
        }
        let reread;
        let live_sigs = match revalidated {
            Some(images) => &images.sigs,
            None => match self.revalidate_headless_declared_images(frame) {
                Ok(images) => {
                    reread = images;
                    &reread.sigs
                }
                Err((_, err)) => return Some(err),
            },
        };
        if let Some((sky_path, ..)) = &plan.equirect_sky {
            if !prepared.sky_ready {
                let err = self
                    .failed_images
                    .get(sky_path)
                    .map(String::as_str)
                    .unwrap_or("sky image still pending");
                return Some(format!(
                    "equirectangular sky '{sky_path}' unavailable: {err}"
                ));
            }
            let prepared_sig = prepared.sky_image.as_ref().map(|img| img.file_sig);
            if prepared_sig != live_sigs.get(sky_path).copied() {
                return Some(format!(
                    "equirectangular sky '{sky_path}' changed during screenshot capture"
                ));
            }
        }
        // Verify ZERO enabled top-8 probes were excluded from `plan.probes` (e.g. a previously
        // failed probe that recovered on disk AFTER `build_filtered` ran).
        let choice = ProbeChoice {
            eyes: Some(&plan.eyes),
            ..Default::default()
        };
        let expected_top =
            IblPlan::choose(frame, plan.world_sig, &BTreeMap::new(), choice, &|_| None);
        if plan.probes.len() != expected_top.probes.len()
            || plan
                .probes
                .iter()
                .zip(expected_top.probes.iter())
                .any(|(a, b)| a.id != b.id)
        {
            return Some(
                "active reflection probe plan omitted one or more enabled top-8 probes".into(),
            );
        }
        for (slot, sp) in plan.probes.iter().enumerate() {
            if matches!(
                prepared.probe_images.get(slot),
                Some(Some(ImageState::Failed))
            ) {
                return Some(format!("reflection probe '{}' failed to load", sp.id));
            }
            if let ReflectionProbeSource::Equirectangular { path, .. } = &sp.probe.source {
                let prepared_sig = match prepared.probe_images.get(slot) {
                    Some(Some(ImageState::Ready(img))) => Some(img.file_sig),
                    _ => None,
                };
                if prepared_sig != live_sigs.get(path).copied() {
                    return Some(format!(
                        "reflection probe '{}' image '{path}' changed during screenshot capture",
                        sp.id
                    ));
                }
            }
            let owned = self.slot_state[plan.layers[slot]]
                .as_ref()
                .is_some_and(|(inst, owner, _)| *inst == plan.world_instance_id && owner == &sp.id);
            let baking_now = prepared.selected_slots.contains(&slot);
            if !owned && !baking_now {
                return Some(format!("reflection probe '{}' was not baked", sp.id));
            }
        }
        if prepared.pending_bakes > 0 {
            return Some(format!(
                "{} IBL bake(s) remain pending on screenshot frame",
                prepared.pending_bakes
            ));
        }
        None
    }

    /// `observe` -> `metrics.ibl` (reported whenever probes, sky IBL, bakes, pending work, or
    /// image load failures exist).
    fn active_build_error(&self) -> Option<&str> {
        self.core_build_error.as_ref().map(|(_, e)| e.as_str())
    }

    /// Editor status-bar text while IBL pipelines are building or after a failure (`(text, is_error)`).
    /// Always reports an active blocking failure before secondary build progress.
    pub fn build_status(&self) -> Option<(String, bool)> {
        if let Some(err) = self.active_build_error() {
            return Some((err.to_owned(), true));
        }
        if let Some(active) = &self.build_job {
            let (done, total) = active.job.progress();
            return Some((format!("IBL pipelines {done}/{total}"), false));
        }
        if self
            .live_build_workers
            .load(std::sync::atomic::Ordering::Acquire)
            > 0
        {
            return Some(("IBL pipelines finishing…".to_owned(), false));
        }
        None
    }

    fn building(&self) -> bool {
        let workers = self
            .live_build_workers
            .load(std::sync::atomic::Ordering::Acquire);
        self.build_job.is_some() || workers > 0
    }
    /// Whether there are probes or a sky to bake, or images or pipelines to come.
    pub(crate) fn busy(&self) -> bool {
        self.building() || !self.pending_images.is_empty() || self.last_pending_bakes > 0
    }

    /// The probe each cube layer is given to, for the [`ProbeChoice`] of the next frame.
    pub(crate) fn layer_owners(&self) -> &LayerOwners {
        &self.layer_owners
    }

    pub fn observation(&self) -> Option<serde_json::Value> {
        let building = self.building();
        let pending_images = self.pending_images.len();
        let failed = self.failed_images.len();
        let build_error = self.active_build_error();
        if self.last_active_probes == 0
            && self.total_bakes == 0
            && !self.last_has_sky_ibl
            && self.last_pending_bakes == 0
            && pending_images == 0
            && failed == 0
            && !building
            && build_error.is_none()
        {
            return None;
        }
        let round = |v: f64| (v * 1000.0).round() / 1000.0;
        let refreshed = self.refresh_history.count_ones();
        let warning = (refreshed >= CONTINUOUS_REFRESH).then(|| {
            format!(
                "scene probes were captured again in {refreshed} of the last 128 frames (last: \
                 '{}'): something within their reach changes all the time, such as a moving \
                 object, a light or a shader that uses time; use refresh on_load or a smaller far",
                self.last_refreshed
            )
        });
        // Only of interest when some are left out.
        let in_use = (self.last_declared_probes > MAX_PROBES).then(|| {
            let owners = self.layer_owners.iter().flatten();
            owners.map(|(_, id)| id.as_str()).collect::<Vec<_>>()
        });
        Some(serde_json::json!({
            "probes": self.last_declared_probes,
            "in_use": in_use,
            "active_probes": self.last_active_probes,
            "sky_ibl": self.last_has_sky_ibl,
            "sky_picture_bytes": self.sky_picture.as_ref().map(|(_, bytes)| bytes),
            "last_bakes": self.last_bakes,
            "total_bakes": self.total_bakes,
            "pending_bakes": self.last_pending_bakes,
            "pending_images": pending_images,
            "failed_images": failed,
            "building_pipelines": building,
            "build_job": self.build_job.as_ref().map(|j| j.job.observation()),
            "pipeline_builds": self.pipeline_builds,
            "warning": warning,
            "worker_ms": round(self.last_build_ms),
            "build_error": build_error,
        }))
    }
}

pub(crate) fn build_ibl_worker(
    device: &wgpu::Device,
    sampler: &wgpu::Sampler,
    progress: &Progress,
) -> BuiltIbl {
    build_ibl_worker_with_source(device, sampler, include_str!("ibl_bake.wgsl"), progress)
}

pub(crate) fn build_ibl_worker_with_source(
    device: &wgpu::Device,
    sampler: &wgpu::Sampler,
    bake_wgsl: &str,
    progress: &Progress,
) -> BuiltIbl {
    use crate::hdr_build::{scope_mask, ThreadErrorScope};
    let started = Instant::now();
    progress.set_total(1);

    let mut failed_core = false;
    let mut error: Option<String> = None;

    let ibl_core = if !progress.cancelled() {
        let scope = ThreadErrorScope::begin(scope_mask::ALL);
        let core = allocate_ibl_core_with_source(device, sampler, bake_wgsl);
        let err = scope.finish();
        progress.set_done(1);
        if let Some(err) = err {
            let msg = format!("axiom ibl: core pipeline allocation failed: {err}");
            eprintln!("{msg}");
            failed_core = true;
            error = Some(msg);
            None
        } else {
            Some(core)
        }
    } else {
        None
    };

    BuiltIbl {
        ibl_core,
        failed_core,
        error,
        ms: started.elapsed().as_secs_f64() * 1000.0,
        #[cfg(test)]
        _test_drop_hook: None,
        _live_guard: None,
    }
}

#[cfg(test)]
fn allocate_ibl_core(
    device: &wgpu::Device,
    sampler: &wgpu::Sampler,
) -> (
    wgpu::TextureView,
    wgpu::TextureView,
    wgpu::TextureView,
    BakeResources,
) {
    allocate_ibl_core_with_source(device, sampler, include_str!("ibl_bake.wgsl"))
}

fn allocate_ibl_core_with_source(
    device: &wgpu::Device,
    sampler: &wgpu::Sampler,
    bake_wgsl: &str,
) -> (
    wgpu::TextureView,
    wgpu::TextureView,
    wgpu::TextureView,
    BakeResources,
) {
    let prefilter_tex = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("ibl prefilter cube array"),
        size: wgpu::Extent3d {
            width: IBL_CUBEMAP_RES,
            height: IBL_CUBEMAP_RES,
            depth_or_array_layers: TOTAL_SLOTS * 6,
        },
        mip_level_count: IBL_PREFILTER_MIPS,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: HDR_FORMAT,
        usage: wgpu::TextureUsages::TEXTURE_BINDING
            | wgpu::TextureUsages::RENDER_ATTACHMENT
            | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let prefilter_view = prefilter_tex.create_view(&wgpu::TextureViewDescriptor {
        label: Some("ibl prefilter cube array view"),
        dimension: Some(wgpu::TextureViewDimension::D2Array),
        base_array_layer: 0,
        array_layer_count: Some(TOTAL_SLOTS * 6),
        ..Default::default()
    });
    let irradiance_tex = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("ibl irradiance cube array"),
        size: wgpu::Extent3d {
            width: IBL_IRRADIANCE_RES,
            height: IBL_IRRADIANCE_RES,
            depth_or_array_layers: TOTAL_SLOTS * 6,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: HDR_FORMAT,
        usage: wgpu::TextureUsages::TEXTURE_BINDING
            | wgpu::TextureUsages::RENDER_ATTACHMENT
            | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let irradiance_view = irradiance_tex.create_view(&wgpu::TextureViewDescriptor {
        label: Some("ibl irradiance cube array view"),
        dimension: Some(wgpu::TextureViewDimension::D2Array),
        base_array_layer: 0,
        array_layer_count: Some(TOTAL_SLOTS * 6),
        ..Default::default()
    });
    let brdf_tex = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("ibl brdf lut"),
        size: wgpu::Extent3d {
            width: IBL_BRDF_RES,
            height: IBL_BRDF_RES,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: BRDF_FORMAT,
        usage: wgpu::TextureUsages::TEXTURE_BINDING
            | wgpu::TextureUsages::RENDER_ATTACHMENT
            | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let brdf_view = brdf_tex.create_view(&Default::default());

    let capture_cube = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("ibl capture cubemap"),
        size: wgpu::Extent3d {
            width: IBL_CUBEMAP_RES,
            height: IBL_CUBEMAP_RES,
            depth_or_array_layers: 6,
        },
        mip_level_count: IBL_PREFILTER_MIPS,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: HDR_FORMAT,
        usage: wgpu::TextureUsages::TEXTURE_BINDING
            | wgpu::TextureUsages::RENDER_ATTACHMENT
            | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    let capture_cube_view = capture_cube.create_view(&wgpu::TextureViewDescriptor {
        label: Some("ibl capture cube view"),
        dimension: Some(wgpu::TextureViewDimension::Cube),
        base_array_layer: 0,
        array_layer_count: Some(6),
        ..Default::default()
    });
    let capture_mip0_faces = std::array::from_fn(|face| {
        capture_cube.create_view(&wgpu::TextureViewDescriptor {
            label: Some("ibl capture face mip0"),
            dimension: Some(wgpu::TextureViewDimension::D2),
            base_mip_level: 0,
            mip_level_count: Some(1),
            base_array_layer: face as u32,
            array_layer_count: Some(1),
            ..Default::default()
        })
    });
    let capture_depth = device
        .create_texture(&wgpu::TextureDescriptor {
            label: Some("ibl capture depth"),
            size: wgpu::Extent3d {
                width: IBL_CUBEMAP_RES,
                height: IBL_CUBEMAP_RES,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Depth32Float,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        })
        .create_view(&Default::default());
    let downsample_scratch = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("ibl downsample scratch"),
        size: wgpu::Extent3d {
            width: IBL_CUBEMAP_RES / 2,
            height: IBL_CUBEMAP_RES / 2,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: HDR_FORMAT,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let downsample_scratch_view = downsample_scratch.create_view(&Default::default());

    let total_layers = (TOTAL_SLOTS * 6) as usize;
    let mut prefilter_faces = Vec::with_capacity(total_layers);
    let mut irradiance_faces = Vec::with_capacity(total_layers);
    for layer in 0..total_layers {
        let mips = std::array::from_fn(|m| {
            prefilter_tex.create_view(&wgpu::TextureViewDescriptor {
                dimension: Some(wgpu::TextureViewDimension::D2),
                base_mip_level: m as u32,
                mip_level_count: Some(1),
                base_array_layer: layer as u32,
                array_layer_count: Some(1),
                ..Default::default()
            })
        });
        prefilter_faces.push(mips);
        irradiance_faces.push(irradiance_tex.create_view(&wgpu::TextureViewDescriptor {
            dimension: Some(wgpu::TextureViewDimension::D2),
            base_mip_level: 0,
            mip_level_count: Some(1),
            base_array_layer: layer as u32,
            array_layer_count: Some(1),
            ..Default::default()
        }));
    }

    let g0_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("ibl bake g0"),
        entries: &[
            wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: true,
                    min_binding_size: std::num::NonZeroU64::new(
                        std::mem::size_of::<BakeUniform>() as u64
                    ),
                },
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 1,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                count: None,
            },
        ],
    });
    let equirect_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("ibl bake equirect"),
        entries: &[wgpu::BindGroupLayoutEntry {
            binding: 0,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: true },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        }],
    });
    let cube_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("ibl bake src cube"),
        entries: &[wgpu::BindGroupLayoutEntry {
            binding: 1,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: true },
                view_dimension: wgpu::TextureViewDimension::Cube,
                multisampled: false,
            },
            count: None,
        }],
    });
    let bake_uniform_buf = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("ibl bake uniform bank"),
        size: (BAKE_STRIDE * MAX_BAKE_PASSES_PER_FRAME) as u64,
        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let bake_g0_bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("ibl bake g0 bind"),
        layout: &g0_layout,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                    buffer: &bake_uniform_buf,
                    offset: 0,
                    size: std::num::NonZeroU64::new(std::mem::size_of::<BakeUniform>() as u64),
                }),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::Sampler(sampler),
            },
        ],
    });
    let equirect_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
        label: Some("ibl equirect repeat-u sampler"),
        address_mode_u: wgpu::AddressMode::Repeat,
        address_mode_v: wgpu::AddressMode::ClampToEdge,
        address_mode_w: wgpu::AddressMode::ClampToEdge,
        mag_filter: wgpu::FilterMode::Linear,
        min_filter: wgpu::FilterMode::Linear,
        mipmap_filter: wgpu::FilterMode::Nearest,
        ..Default::default()
    });
    let bake_equirect_g0_bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("ibl bake equirect g0 bind"),
        layout: &g0_layout,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                    buffer: &bake_uniform_buf,
                    offset: 0,
                    size: std::num::NonZeroU64::new(std::mem::size_of::<BakeUniform>() as u64),
                }),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::Sampler(&equirect_sampler),
            },
        ],
    });
    let capture_cube_bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("ibl capture cube bind"),
        layout: &cube_layout,
        entries: &[wgpu::BindGroupEntry {
            binding: 1,
            resource: wgpu::BindingResource::TextureView(&capture_cube_view),
        }],
    });

    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("ibl bake shader"),
        source: wgpu::ShaderSource::Wgsl(bake_wgsl.into()),
    });
    let make_pipe = |label: &str,
                     layouts: &[&wgpu::BindGroupLayout],
                     entry: &str,
                     format: wgpu::TextureFormat| {
        let pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some(label),
            bind_group_layouts: layouts,
            push_constant_ranges: &[],
        });
        device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some(label),
            layout: Some(&pl),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_full"),
                buffers: &[],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some(entry),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: Default::default(),
            depth_stencil: None,
            multisample: Default::default(),
            multiview: None,
            cache: None,
        })
    };

    let brdf_pipeline = make_pipe("ibl brdf lut", &[], "fs_brdf_lut", BRDF_FORMAT);
    let gradient_pipeline = make_pipe(
        "ibl gradient to cube",
        &[&g0_layout],
        "fs_gradient_to_cube",
        HDR_FORMAT,
    );
    let equirect_pipeline = make_pipe(
        "ibl equirect to cube",
        &[&g0_layout, &equirect_layout],
        "fs_equirect_to_cube",
        HDR_FORMAT,
    );
    let downsample_pipeline = make_pipe(
        "ibl cube downsample",
        &[&g0_layout, &cube_layout],
        "fs_cube_downsample",
        HDR_FORMAT,
    );
    let prefilter_pipeline = make_pipe(
        "ibl prefilter ggx",
        &[&g0_layout, &cube_layout],
        "fs_prefilter_ggx",
        HDR_FORMAT,
    );
    let irradiance_pipeline = make_pipe(
        "ibl irradiance",
        &[&g0_layout, &cube_layout],
        "fs_irradiance",
        HDR_FORMAT,
    );

    let bake = BakeResources {
        equirect_layout,
        bake_uniform_buf,
        bake_g0_bind,
        bake_equirect_g0_bind,
        brdf_pipeline,
        equirect_pipeline,
        gradient_pipeline,
        downsample_pipeline,
        prefilter_pipeline,
        irradiance_pipeline,
        capture_cube,
        capture_cube_bind,
        capture_mip0_faces,
        capture_depth,
        downsample_scratch,
        downsample_scratch_view,
        prefilter_faces,
        irradiance_faces,
        prefilter_tex,
        brdf_tex,
        irradiance_tex,
        brdf_baked: false,
    };
    (prefilter_view, irradiance_view, brdf_view, bake)
}

fn placeholder_cube_array(device: &wgpu::Device, label: &str) -> wgpu::TextureView {
    device
        .create_texture(&wgpu::TextureDescriptor {
            label: Some(label),
            size: wgpu::Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: 6,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: HDR_FORMAT,
            usage: wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        })
        .create_view(&wgpu::TextureViewDescriptor {
            dimension: Some(wgpu::TextureViewDimension::D2Array),
            base_array_layer: 0,
            array_layer_count: Some(6),
            ..Default::default()
        })
}

fn placeholder_brdf(device: &wgpu::Device) -> wgpu::TextureView {
    device
        .create_texture(&wgpu::TextureDescriptor {
            label: Some("ibl brdf placeholder"),
            size: wgpu::Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: BRDF_FORMAT,
            usage: wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        })
        .create_view(&Default::default())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A watched image that disappeared evicts its decode and needs recovery until a newer
    /// decode is published; `published_since` sees that publish.
    #[test]
    fn unavailable_env_image_needs_recovery_until_republished() {
        let path = "D:/nowhere/e3_m3_unavailable_atlas.hdr";
        let image = Arc::new(EquirectImage {
            width: 1,
            height: 1,
            rgba16f: vec![0; 4],
            file_sig: 1,
            bytes_hash: 1,
        });
        let publish = |image: &Arc<EquirectImage>| {
            let (clear, inv, seq) = IMAGE_CACHE.lock().map_or((0, 0, 0), |mut s| {
                let seq = s.next_seq;
                s.next_seq = s.next_seq.wrapping_add(1).max(1);
                let inv = s.path_state.get(path).map_or(0, |p| p.inv_epoch);
                (s.clear_epoch, inv, seq)
            });
            assert!(publish_decoded_image(path, clear, inv, seq, 1, 0, 1, image));
        };
        publish(&image);
        let token = publish_token();
        assert!(!published_since(path, token));
        assert!(!env_path_needs_recovery(Path::new(path)));
        mark_env_image_unavailable(Path::new(path));
        assert!(try_cached_equirectangular(path).is_none());
        assert!(env_path_needs_recovery(Path::new(path)));
        publish(&image);
        assert!(published_since(path, token));
        assert!(!env_path_needs_recovery(Path::new(path)));
        invalidate_cached_image(Path::new(path));
    }

    /// Every `render.lightmap` input of a mesh changes the scene signature of `OnChange` probes.
    #[test]
    fn scene_signature_covers_mesh_lightmaps() {
        // Two weights that look the same.
        let off = |name| crate::lightmap::LightmapWeight {
            name,
            value: 0.0,
            settled: 0.0,
            changes: 0,
            keep: false,
        };
        let sig = |lm: Option<&crate::lightmap::MeshLightmap>| {
            let mut h = std::collections::hash_map::DefaultHasher::new();
            hash_mesh_lightmap(lm, &[off(1), off(2)], &mut h);
            h.finish()
        };
        let base = crate::lightmap::MeshLightmap {
            layers: vec![crate::lightmap::LightmapLayer {
                map: "room".into(),
                path: "D:/nowhere/e3_signature_atlas.hdr".into(),
                scale_offset: [0.5, 1.0, 0.0, 0.0],
                intensity: 1.0,
                weight: None,
            }],
            ambient: None,
        };
        let mut seen = vec![sig(None), sig(Some(&base))];
        let mut edits = vec![base.clone(); 7];
        for i in 0..2 {
            edits[3 + i].layers[0].weight = Some(i);
            edits[5 + i].ambient = Some(i);
        }
        edits[0].layers[0].path = "D:/nowhere/e3_other_atlas.hdr".into();
        edits[1].layers[0].scale_offset[2] = 0.5;
        edits[2].layers[0].intensity = 0.0;
        for edit in &edits {
            seen.push(sig(Some(edit)));
        }
        let distinct: BTreeSet<u64> = seen.iter().copied().collect();
        assert_eq!(distinct.len(), seen.len(), "{seen:?}");
        assert_eq!(sig(Some(&base)), seen[1]);
    }

    #[test]
    fn f32_to_f16_handles_specials_round_to_even_and_subnormals() {
        assert_eq!(f32_to_f16(0.0), 0x0000);
        assert_eq!(f32_to_f16(-5.0), 0x0000);
        assert_eq!(f32_to_f16(f32::NAN), 0x0000);
        // +inf saturates to max finite f16 instead of blacking out to 0.
        assert_eq!(f32_to_f16(f32::INFINITY), 0x7bff);
        assert_eq!(f32_to_f16(1.0), 0x3c00);
        assert_eq!(f32_to_f16(0.5), 0x3800);
        assert_eq!(f32_to_f16(2.0), 0x4000);
        assert_eq!(f32_to_f16(65504.0), 0x7bff);
        assert_eq!(f32_to_f16(100_000.0), 0x7bff);
        // IEEE-754 round-to-nearest-even ties between 1.0 (even) and 1.0 + 2^-10 (odd):
        let tie_even = 1.0_f32 + 2.0_f32.powi(-11);
        let tie_odd = 1.0_f32 + 2.0_f32.powi(-10) + 2.0_f32.powi(-11);
        assert_eq!(f32_to_f16(tie_even), 0x3c00);
        assert_eq!(f32_to_f16(tie_odd), 0x3c02);
        // Subnormal exact tie 2^-25 rounds to even (0), slightly larger rounds to 1 (2^-24).
        assert_eq!(f32_to_f16(2.0_f32.powi(-25)), 0x0000);
        assert_eq!(f32_to_f16(2.0_f32.powi(-25) * 1.01), 0x0001);
        assert_eq!(f32_to_f16(2.0_f32.powi(-24)), 0x0001);
    }

    #[test]
    fn radiance_hdr_decoder_handles_new_rle_old_rle_x_major_extreme_exposure_and_bad_widths() {
        // 1. New-style RLE Y-major 8x2.
        let mut hdr = Vec::new();
        hdr.extend_from_slice(b"#?RADIANCE\nFORMAT=32-bit_rle_rgbe\n\n-Y 2 +X 8\n");
        for (r, g, b, e) in [(128u8, 64u8, 32u8, 131u8), (32u8, 64u8, 128u8, 130u8)] {
            hdr.extend_from_slice(&[2, 2, 0, 8]);
            for ch in [r, g, b, e] {
                hdr.push(128 + 8);
                hdr.push(ch);
            }
        }
        let (w, h, pixels) = decode_radiance_hdr(&hdr).unwrap();
        assert_eq!((w, h), (8, 2));
        assert_eq!(pixels.len(), 8 * 2 * 4);
        assert_eq!(pixels[0], f32_to_f16(128.5 * 2.0_f32.powi(131 - 136)));
        assert_eq!(pixels[3], f32_to_f16(1.0));

        // 2. Old-style `[1, 1, 1, count]` RLE + X-major orientation `+X 4 -Y 2` + extreme tiny exposure.
        let mut old = Vec::new();
        old.extend_from_slice(b"#?RADIANCE\nFORMAT=32-bit_rle_rgbe\nEXPOSURE=1e-8\n\n+X 4 -Y 2\n");
        // 4 columns of height 2: each column is 1 literal pixel + old-RLE repeat of 1.
        for col in 0..4u8 {
            old.extend_from_slice(&[128 + col, 64, 32, 100]);
            old.extend_from_slice(&[1, 1, 1, 1]); // repeat previous pixel 1 time
        }
        let (ow, oh, opix) = decode_radiance_hdr(&old).unwrap();
        assert_eq!((ow, oh), (4, 2));
        // Column 0 rows 0 and 1 must match and stay bright/finite despite 1e-8 exposure.
        assert_eq!(opix[0], opix[4 * 4]);
        assert!(opix[0] > 0);

        // 3. Extreme cumulative EXPOSURE chain (1e200 * 1e200 * 1e-200 * 1e-200 = 1.0) in log2 space.
        let mut chain = Vec::new();
        chain.extend_from_slice(
            b"#?RADIANCE\nFORMAT=32-bit_rle_rgbe\nEXPOSURE=1e200\nEXPOSURE=1e200\nEXPOSURE=1e-200\nEXPOSURE=1e-200\n\n-Y 1 +X 1\n",
        );
        chain.extend_from_slice(&[128, 64, 32, 131]);
        let (_, _, cpix) = decode_radiance_hdr(&chain).unwrap();
        assert_eq!(cpix[0], f32_to_f16(128.5 * 2.0_f32.powi(131 - 136)));

        // 4. Mismatched new-style RLE width MUST fail instead of falling through to raw decode.
        let mut bad_w = Vec::new();
        bad_w.extend_from_slice(b"#?RADIANCE\nFORMAT=32-bit_rle_rgbe\n\n-Y 1 +X 8\n");
        bad_w.extend_from_slice(&[2, 2, 0, 16]); // wrong width (16 != 8)
        bad_w.extend_from_slice(&[0u8; 64]);
        assert!(decode_radiance_hdr(&bad_w).is_err());

        // 4. Malformed / truncated HDR rejected cleanly.
        assert!(decode_radiance_hdr(b"not hdr").is_err());
        assert!(decode_radiance_hdr(&hdr[..hdr.len() - 3]).is_err());
    }

    #[test]
    fn cubemap_capture_faces_and_edge_aligned_sampling_are_seamless() {
        let cams = capture_face_cameras(Vec3::ZERO, 0.1, 100.0);
        let hw_cube_select = |w: Vec3| -> (usize, f32, f32) {
            let d = Vec3::new(w.x, w.y, -w.z);
            let a = d.abs();
            if a.x >= a.y && a.x >= a.z {
                if d.x >= 0.0 {
                    (0, (-d.z / a.x + 1.0) * 0.5, (-d.y / a.x + 1.0) * 0.5)
                } else {
                    (1, (d.z / a.x + 1.0) * 0.5, (-d.y / a.x + 1.0) * 0.5)
                }
            } else if a.y >= a.z {
                if d.y >= 0.0 {
                    (2, (d.x / a.y + 1.0) * 0.5, (d.z / a.y + 1.0) * 0.5)
                } else {
                    (3, (d.x / a.y + 1.0) * 0.5, (-d.z / a.y + 1.0) * 0.5)
                }
            } else if d.z >= 0.0 {
                (4, (d.x / a.z + 1.0) * 0.5, (-d.y / a.z + 1.0) * 0.5)
            } else {
                (5, (-d.x / a.z + 1.0) * 0.5, (-d.y / a.z + 1.0) * 0.5)
            }
        };
        let bake_world_dir = |face: usize, u01: f32, v01: f32| -> Vec3 {
            let u = u01 * 2.0 - 1.0;
            let v = v01 * 2.0 - 1.0;
            match face {
                0 => Vec3::new(1.0, -v, u).normalize(),
                1 => Vec3::new(-1.0, -v, -u).normalize(),
                2 => Vec3::new(u, 1.0, -v).normalize(),
                3 => Vec3::new(u, -1.0, v).normalize(),
                4 => Vec3::new(u, -v, -1.0).normalize(),
                _ => Vec3::new(-u, -v, 1.0).normalize(),
            }
        };
        for (face, (vp, ..)) in cams.iter().enumerate() {
            let vp = *vp;
            for (u01, v01) in [(0.5, 0.5), (0.2, 0.3), (0.85, 0.15), (0.1, 0.9)] {
                let w = bake_world_dir(face, u01, v01);
                let clip = vp * (w * 10.0).extend(1.0);
                assert!(clip.w > 0.0);
                let ndc = clip.truncate() / clip.w;
                let got_u = (ndc.x + 1.0) * 0.5;
                let got_v = (1.0 - ndc.y) * 0.5;
                assert!(
                    (got_u - u01).abs() < 1e-4 && (got_v - v01).abs() < 1e-4,
                    "face {face} uv ({u01},{v01}) projected to ({got_u},{got_v})"
                );
                let (sel_face, sel_u, sel_v) = hw_cube_select(w);
                assert_eq!(sel_face, face, "face mismatch for {w:?}");
                assert!(
                    (sel_u - u01).abs() < 1e-4 && (sel_v - v01).abs() < 1e-4,
                    "hw cube face {face} uv ({u01},{v01}) sampled ({sel_u},{sel_v})"
                );
            }
        }
        // Verify edge-aligned mapping guarantees identical directions on shared face borders/corners.
        let bake_edge = |face: usize, px: usize, py: usize, res: usize| -> Vec3 {
            let uv_x = (px as f32 + 0.5) / res as f32;
            let uv_y = (py as f32 + 0.5) / res as f32;
            let ex = (uv_x * res as f32 - 0.5) / (res as f32 - 1.0);
            let ey = (uv_y * res as f32 - 0.5) / (res as f32 - 1.0);
            bake_world_dir(face, ex, ey)
        };
        for res in [16usize, 128] {
            // Shared +X/+Y/+Z corner across faces 0 (+X), 2 (+Y), 5 (+Z world):
            let c0 = bake_edge(0, res - 1, 0, res);
            let c2 = bake_edge(2, res - 1, 0, res);
            let c5 = bake_edge(5, 0, 0, res);
            assert!((c0 - c2).length() < 1e-6);
            assert!((c0 - c5).length() < 1e-6);
            // Shared +X/-Z edge between face 0 left border (px=0) and face 4 right border (px=res-1):
            for py in 0..res {
                let a = bake_edge(0, 0, py, res);
                let b = bake_edge(4, res - 1, py, res);
                assert!(
                    (a - b).length() < 1e-6,
                    "seam mismatch at res={res} py={py}"
                );
            }
        }
    }

    #[test]
    fn ibl_bake_wgsl_validates_and_ibl_uniform_matches_wgsl_size() {
        let src = include_str!("ibl_bake.wgsl");
        let module = naga::front::wgsl::parse_str(src).expect("parse ibl_bake.wgsl");
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::empty(),
        )
        .validate(&module)
        .expect("validate ibl_bake.wgsl");

        for (label, wgsl) in [
            ("SCENE_WGSL", crate::lighting::SCENE_WGSL),
            ("MESH_WGSL", crate::lighting::MESH_WGSL),
        ] {
            let parsed = naga::front::wgsl::parse_str(wgsl).expect(label);
            naga::valid::Validator::new(
                naga::valid::ValidationFlags::all(),
                naga::valid::Capabilities::empty(),
            )
            .validate(&parsed)
            .unwrap_or_else(|e| panic!("validate {label} failed: {e}"));
        }

        let scene_module =
            naga::front::wgsl::parse_str(crate::lighting::SCENE_WGSL).expect("parse SCENE_WGSL");
        let (ty_handle, _) = scene_module
            .types
            .iter()
            .find(|(_, t)| t.name.as_deref() == Some("IblGlobals"))
            .expect("IblGlobals struct in SCENE_WGSL");
        let mut layouter = naga::proc::Layouter::default();
        layouter.update(scene_module.to_ctx()).unwrap();
        let wgsl_size = layouter[ty_handle].size as usize;
        assert_eq!(
            std::mem::size_of::<IblUniform>(),
            wgsl_size,
            "Rust IblUniform size must match WGSL IblGlobals"
        );
    }

    #[test]
    fn ibl_plan_priority_sorting_failed_filtering_and_world_sig_sensitivity() {
        let make_probe = |id: &str, ext: [f32; 3], prio: i32, refresh: ProbeRefresh| SceneProbe {
            id: id.into(),
            position: Vec3::new(1.0, 2.0, 3.0),
            probe: axiom_core::RenderReflectionProbe {
                box_extents: ext,
                blend_distance: 1.0,
                box_projection: true,
                intensity: 1.25,
                diffuse_intensity: 0.75,
                priority: prio,
                source: ReflectionProbeSource::default(),
                refresh,
                enabled: true,
            },
        };
        let mut frame = RenderFrame {
            draw_world: true,
            tick: 0,
            settings: axiom_core::RenderSettings::default(),
            instances: vec![crate::presentation::Instance::new(
                Mat4::IDENTITY,
                [1.0, 1.0, 1.0],
                0.0,
                false,
            )],
            views: vec![],
            meshes: vec![],
            near_fades: vec![],
            rooms: None,
            materials: Default::default(),
            shaders: Default::default(),
            cube_materials: vec![],
            vfx: Default::default(),
            lights: vec![],
            scene_lights: vec![crate::presentation::SceneLight {
                id: "spot".into(),
                light: axiom_core::RenderLight {
                    kind: axiom_core::LightKind::Spot,
                    color: [1.0, 0.9, 0.8],
                    intensity: 4.0,
                    range: Some(12.0),
                    spot: Some(axiom_core::SpotCone {
                        inner_degrees: 15.0,
                        outer_degrees: 35.0,
                    }),
                    area: None,
                    shadows: false,
                    source_radius: None,
                    specular: None,
                    clip: None,
                    enabled: true,
                },
                position: Vec3::new(0.0, 3.0, 0.0),
                direction: Vec3::NEG_Y,
                right: Vec3::X,
            }],
            environment: axiom_core::RenderEnvironment {
                sky: Some(Sky::Equirectangular {
                    path: "env/sky.hdr".into(),
                    intensity: 1.5,
                    rotation_degrees: 30.0,
                }),
                ambient: Some(axiom_core::Ambient::Sky { intensity: 0.9 }),
                fog: None,
                post: None,
            },
            postfx: vec![],
            shadow_center: None,
            debug_overlay: Default::default(),
            debug_lines: vec![],
            probes: vec![
                make_probe("hall_large", [20.0, 5.0, 20.0], 0, ProbeRefresh::OnLoad),
                make_probe("bath_small", [4.0, 3.0, 4.0], 0, ProbeRefresh::OnChange),
                make_probe("throne_hi", [6.0, 4.0, 6.0], 10, ProbeRefresh::OnChange),
                SceneProbe {
                    id: "broken_env".into(),
                    position: Vec3::ZERO,
                    probe: axiom_core::RenderReflectionProbe {
                        box_extents: [5.0, 5.0, 5.0],
                        blend_distance: 1.0,
                        box_projection: true,
                        intensity: 1.0,
                        diffuse_intensity: 0.5,
                        priority: 99,
                        source: ReflectionProbeSource::Equirectangular {
                            path: "env/missing.hdr".into(),
                            rotation_degrees: 0.0,
                        },
                        refresh: ProbeRefresh::OnLoad,
                        enabled: true,
                    },
                },
            ],
            world_rev: 1,
            declared_env_images: Default::default(),
            lightmaps: Default::default(),
            world_instance_id: 1,
            probe_bake_epoch: 0,
            probe_bakes: Default::default(),
            environment_fade: None,
            mirrors: vec![],
        };
        let mut failed = BTreeMap::new();
        failed.insert("env/missing.hdr".into(), "not found".into());
        let sig1 = frame_world_signature(&frame);
        let plan = IblPlan::build_filtered(&frame, sig1, &failed);
        // Failed equirectangular probe is excluded before top-8 selection.
        assert_eq!(plan.probes.len(), 3);
        assert_eq!(plan.probes[0].id, "throne_hi");
        assert_eq!(plan.probes[1].id, "bath_small");
        assert_eq!(plan.probes[2].id, "hall_large");
        assert_eq!(plan.uniform.header[0], 3.0);
        assert_eq!(plan.uniform.header[1], 1.0);
        assert!((plan.uniform.header[2] - 1.5).abs() < 1e-5);
        assert!((plan.uniform.header[3] - 0.9).abs() < 1e-5);

        // Unrelated world_rev change AND fresh identical Prepared shader Arc do NOT invalidate world_sig.
        frame.world_rev = 99;
        frame.shaders = Arc::new(crate::shader::Prepared::default());
        assert_eq!(frame_world_signature(&frame), sig1);

        // Changing shadow_extent or shadow_texels invalidates scene signature.
        frame.settings.shadow_extent += 10.0;
        assert_ne!(frame_world_signature(&frame).scene, sig1.scene);
        frame.settings.shadow_extent -= 10.0;
        assert_eq!(frame_world_signature(&frame), sig1);
        assert_ne!(
            frame_world_signature_with_shadow(&frame, 1024).scene,
            frame_world_signature_with_shadow(&frame, 2048).scene,
            "shadow map resolution change must invalidate scene signature"
        );

        // A moving shadow centre does not (captures then use their own sun shadow projection).
        frame.shadow_center = Some(Vec3::new(12.0, 0.0, -4.0));
        let followed = frame_world_signature(&frame);
        frame.shadow_center = Some(Vec3::new(-3.0, 1.0, 40.0));
        assert_eq!(frame_world_signature(&frame), followed);
        frame.shadow_center = None;
        assert_eq!(frame_world_signature(&frame), sig1);

        // Rotating sky changes ONLY `sky`, never `scene` (so `capture_sky: false` probes stay clean).
        frame.environment.sky = Some(Sky::Equirectangular {
            path: "env/sky.hdr".into(),
            intensity: 2.5,
            rotation_degrees: 145.0,
        });
        let sig_sky = frame_world_signature(&frame);
        assert_eq!(sig_sky.scene, sig1.scene);
        assert_ne!(sig_sky.sky, sig1.sky);

        // Active custom shader using `time` makes `frame.tick` invalidate the content; changing a
        // ShaderTexture `content_hash` (same dimensions, different pixels) also invalidates `scene`.
        let make_book = |tex_hash: u64| -> Arc<crate::shader::Prepared> {
            let mut book = crate::shader::Prepared::default();
            book.programs.insert(
                "anim_s".into(),
                "fn surface(s: SurfaceInput) -> vec4<f32> { return vec4<f32>(sin(s.time), 0.0, 0.0, 1.0); }".into(),
            );
            let tex = Arc::new(crate::shader::ShaderTexture {
                width: 2,
                height: 2,
                rgba: vec![255; 16],
                content_hash: tex_hash,
            });
            book.materials.insert(
                "anim_m".into(),
                crate::shader::PreparedMaterial {
                    shader: "anim_s".into(),
                    tint: [1.0; 4],
                    values: [0.0; crate::shader::PARAMETER_SLOTS],
                    alpha: crate::shader::Alpha::Opaque,
                    cutoff: 0.5,
                    double_sided: None,
                    textures: [Some(tex), None, None, None],
                },
            );
            Arc::new(book)
        };
        frame.shaders = make_book(111);
        frame.cube_materials = vec![(0..1, "anim_m".into())];
        let content = |frame: &RenderFrame| {
            IblPlan::build_filtered(frame, sig1, &failed).content[..2].to_vec()
        };
        let sig_t0 = content(&frame);
        frame.tick = 10;
        let sig_t1 = frame_world_signature(&frame);
        assert_ne!(
            sig_t0,
            content(&frame),
            "time-using shader must invalidate on tick"
        );
        frame.shaders = make_book(222);
        let sig_tex = frame_world_signature(&frame);
        assert_ne!(
            sig_t1.scene, sig_tex.scene,
            "same-size texture pixel replacement must invalidate via content_hash"
        );
        frame.cube_materials.clear();
        frame.shaders = Arc::new(crate::shader::Prepared::default());

        // Moving a cube instance invalidates the content of the probes that see it.
        assert_eq!(content(&frame), plan.content[..2]);
        assert_eq!(plan.content[2], 0, "on_load ignores the content");
        frame.instances[0] = crate::presentation::Instance::new(
            Mat4::from_translation(Vec3::new(2.0, 0.0, 0.0)),
            [1.0, 1.0, 1.0],
            0.0,
            false,
        );
        let moved = content(&frame);
        assert!(moved.iter().zip(&plan.content).all(|(a, b)| a != b));

        // Rotating a spotlight invalidates the content too.
        frame.scene_lights[0].direction = Vec3::new(0.5, -0.866, 0.0).normalize();
        let turned = content(&frame);
        assert!(turned.iter().zip(&moved).all(|(a, b)| a != b));
        let on_change = |content| probe_signature(&plan.probes[0], 1, sig1, content, (0, 0), None);
        assert_ne!(on_change(moved[0]), on_change(turned[0]));
        let sig3 = sig_tex;

        // OnLoad ignores world_sig changes within the same world_instance_id, responds to
        // world_instance_id change (world switch / restart), bake_epoch (`render.bake_probes`),
        // and sky_baked_sig changes when `capture_sky: true`.
        assert_eq!(
            probe_signature(&plan.probes[2], 1, sig1, 1, (0, 0), Some(77)),
            probe_signature(&plan.probes[2], 1, sig3, 2, (0, 0), Some(77))
        );
        assert_ne!(
            probe_signature(&plan.probes[2], 1, sig3, 2, (0, 0), Some(77)),
            probe_signature(&plan.probes[2], 2, sig3, 2, (0, 0), Some(77)),
            "fresh world_instance_id must invalidate OnLoad probe"
        );
        assert_ne!(
            probe_signature(&plan.probes[2], 1, sig3, 2, (0, 0), Some(77)),
            probe_signature(&plan.probes[2], 1, sig3, 2, (1, 0), Some(77))
        );
        assert_ne!(
            probe_signature(&plan.probes[2], 1, sig3, 2, (0, 0), Some(77)),
            probe_signature(&plan.probes[2], 1, sig3, 2, (0, 0), Some(88))
        );
    }

    #[test]
    fn resolve_package_enforces_containment_handles_prefabs_and_partial_overrides() {
        let unique = format!(
            "axiom_ibl_pkg_test_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        );
        let base = std::env::temp_dir().join(unique);
        let pack_dir = base.join("pack");
        let outside_dir = base.join("outside");
        std::fs::create_dir_all(pack_dir.join("env")).unwrap();
        std::fs::create_dir_all(&outside_dir).unwrap();

        let tiny_hdr = b"#?RADIANCE\nFORMAT=32-bit_rle_rgbe\n\n-Y 1 +X 1\n\x80\x80\x80\x80";
        let in_hdr = pack_dir.join("env").join("sky.hdr");
        let out_hdr = outside_dir.join("secret.hdr");
        std::fs::write(&in_hdr, tiny_hdr).unwrap();
        std::fs::write(&out_hdr, tiny_hdr).unwrap();

        // 1. Valid prefab-inherited relative probe + partial entity override (`{ "intensity": 2 }`).
        let mut world = axiom_core::World::empty("pkg");
        world.resources.insert(
            "render.environment".into(),
            serde_json::json!({
                "sky": { "mode": "equirectangular", "path": "env/sky.hdr", "intensity": 1.0 }
            }),
        );
        world.prefabs.insert(
            "probe_prefab".into(),
            axiom_core::Prefab {
                components: [(
                    "render.reflection_probe".into(),
                    serde_json::json!({
                        "box_extents": [5.0, 5.0, 5.0],
                        "source": { "mode": "equirectangular", "path": "env/sky.hdr" }
                    }),
                )]
                .into_iter()
                .collect(),
            },
        );
        world.entities.push(axiom_core::Entity {
            id: "e1".into(),
            label: None,
            prefab: Some("probe_prefab".into()),
            tags: vec![],
            components: [
                ("core.transform".into(), serde_json::json!({})),
                (
                    "render.reflection_probe".into(),
                    serde_json::json!({ "intensity": 2.0 }),
                ),
            ]
            .into_iter()
            .collect(),
        });
        resolve_package(&pack_dir, &mut world).expect("valid prefab + partial override resolves");
        let resolved_prefab = world.prefabs["probe_prefab"].components["render.reflection_probe"]
            .pointer("/source/path")
            .and_then(|v| v.as_str())
            .unwrap();
        assert_eq!(
            Path::new(resolved_prefab).canonicalize().unwrap(),
            in_hdr.canonicalize().unwrap()
        );

        // 2. Absolute path pointing outside package root MUST be rejected.
        let mut bad_world = axiom_core::World::empty("bad_abs");
        bad_world.resources.insert(
            "render.environment".into(),
            serde_json::json!({
                "sky": { "mode": "equirectangular", "path": out_hdr.to_string_lossy() }
            }),
        );
        assert!(
            resolve_package(&pack_dir, &mut bad_world).is_err(),
            "absolute path outside package root must fail containment"
        );

        // 3. Store write validator (`Registry::core()` AND `installed_registry`) enforces package
        // provenance on unverified initialization, `Store::memory()`, transactional edits
        // (`SetResource`), raw JSON `axiom import` (`ReplaceWorld`), and reopening stored DBs.
        let mut unverified_init = axiom_core::World::empty("unverified_init");
        unverified_init.capabilities.insert("core".into(), 1);
        unverified_init.capabilities.insert("render".into(), 1);
        unverified_init.resources.insert(
            "render.environment".into(),
            serde_json::json!({
                "sky": { "mode": "equirectangular", "path": out_hdr.to_string_lossy() }
            }),
        );
        let err_init = axiom_core::Store::open_with(
            base.join("unverified.sqlite"),
            axiom_core::Registry::core(),
            unverified_init.clone(),
        )
        .err()
        .expect("public Registry::core() Store::open_with must reject unverified initial world");
        assert!(
            format!("{err_init:#}").contains("not resolved by a content package"),
            "unexpected init error: {err_init:#}"
        );
        // Stored-DB reopen validation rejects forged non-package paths too.
        assert!(
            axiom_core::validate_stored_env_paths(&unverified_init).is_err(),
            "forged non-package stored env path must fail reopen validation"
        );
        // Public `Store::memory()` (using `Registry::core()`) rejects unverified `ReplaceWorld` AND `SetResource`.
        let mut core_mem = axiom_core::Store::memory().unwrap();
        let err_core_replace = core_mem
            .apply(
                None,
                vec![axiom_core::Edit::Core(axiom_core::CoreEdit::ReplaceWorld {
                    world: serde_json::to_value(&unverified_init).unwrap(),
                })],
            )
            .expect_err("public Store::memory() must reject unverified ReplaceWorld");
        assert!(
            format!("{err_core_replace:#}").contains("not resolved by a content package"),
            "unexpected core replace error: {err_core_replace:#}"
        );
        let mut clean_render_world = axiom_core::World::empty("clean_render");
        clean_render_world.capabilities.insert("core".into(), 1);
        clean_render_world.capabilities.insert("render".into(), 1);
        let mut core_render =
            axiom_core::Store::memory_with(axiom_core::Registry::core(), clean_render_world)
                .unwrap();
        let err_core_write = core_render
            .apply(
                None,
                vec![axiom_core::Edit::Core(axiom_core::CoreEdit::SetResource {
                    id: "render.environment".into(),
                    value: serde_json::json!({
                        "sky": { "mode": "equirectangular", "path": out_hdr.to_string_lossy() }
                    }),
                })],
            )
            .expect_err("public Registry::core() Store must reject unverified SetResource");
        assert!(
            format!("{err_core_write:#}").contains("not resolved by a content package"),
            "unexpected core write error: {err_core_write:#}"
        );

        // Write a real `manifest.json` + `world.json` declaring `env/sky.hdr` inside `pack_dir`
        // so cold-process DB reopen verifies the declared package world from disk alone.
        let mut authored_pkg_world = axiom_core::World::empty("pkg");
        authored_pkg_world.capabilities.insert("core".into(), 1);
        authored_pkg_world.capabilities.insert("render".into(), 1);
        authored_pkg_world.resources.insert(
            "render.environment".into(),
            serde_json::json!({
                "sky": { "mode": "equirectangular", "path": "env/sky.hdr", "intensity": 1.0 }
            }),
        );
        std::fs::write(
            pack_dir.join("manifest.json"),
            r#"{"id":"ibl.pkg.test","version":1,"world":"world.json","capabilities":{"core":1,"render":1}}"#,
        )
        .unwrap();
        std::fs::write(
            pack_dir.join("world.json"),
            serde_json::to_string(&authored_pkg_world).unwrap(),
        )
        .unwrap();
        let reg = crate::installed_registry().authoring;
        let db_ok = base.join("ok.sqlite");
        world.capabilities.insert("core".into(), 1);
        world.capabilities.insert("render".into(), 1);
        let mut store = axiom_core::Store::open_with(&db_ok, reg.clone(), world.clone())
            .expect("resolve_package-verified world opens cleanly in Store");

        // Transactional edit introducing an unverified external absolute path MUST fail!
        let bad_edit = store.apply(
            None,
            vec![axiom_core::Edit::Core(axiom_core::CoreEdit::SetResource {
                id: "render.environment".into(),
                value: serde_json::json!({
                    "sky": { "mode": "equirectangular", "path": out_hdr.to_string_lossy() }
                }),
            })],
        );
        let err_edit = bad_edit
            .expect_err("transactional SetResource with external env path must be rejected");
        assert!(
            format!("{err_edit:#}").contains("not resolved by a content package"),
            "unexpected error: {err_edit:#}"
        );

        // Raw `axiom import` (`ReplaceWorld`) introducing an unverified path MUST fail!
        let mut imported = axiom_core::World::empty("raw_import");
        imported.capabilities.insert("core".into(), 1);
        imported.capabilities.insert("render".into(), 1);
        imported.resources.insert(
            "render.environment".into(),
            serde_json::json!({
                "sky": { "mode": "equirectangular", "path": out_hdr.to_string_lossy() }
            }),
        );
        let bad_import = store.apply(
            None,
            vec![axiom_core::Edit::Core(axiom_core::CoreEdit::ReplaceWorld {
                world: serde_json::to_value(imported).unwrap(),
            })],
        );
        let err_import = bad_import
            .expect_err("raw ReplaceWorld (import) with external env path must be rejected");
        assert!(
            format!("{err_import:#}").contains("not resolved by a content package"),
            "unexpected error: {err_import:#}"
        );

        // Unverified relative path MUST also be rejected on write!
        let bad_rel = store.apply(
            None,
            vec![axiom_core::Edit::Core(axiom_core::CoreEdit::SetResource {
                id: "render.environment".into(),
                value: serde_json::json!({
                    "sky": { "mode": "equirectangular", "path": "env/unverified.hdr" }
                }),
            })],
        );
        let err_rel = bad_rel.expect_err("unverified relative env path must be rejected on write");
        assert!(
            format!("{err_rel:#}").contains("not resolved by a content package"),
            "unexpected error: {err_rel:#}"
        );

        // Cold-process reopen test: clear `in_hdr` from the in-memory allowlist BEFORE calling
        // `Store::open(&db_ok)` so reopening MUST verify `manifest.json` + `world.json` from disk!
        drop(store);
        let in_hdr_canon = in_hdr.canonicalize().unwrap();
        let in_hdr_str = in_hdr_canon.to_string_lossy().into_owned();
        axiom_core::forget_verified_env_path(&in_hdr_str);
        assert!(!axiom_core::is_verified_env_path(&in_hdr_str));
        let reopened = axiom_core::Store::open(&db_ok)
            .expect("cold-process reopening of legitimate packaged SQLite DB must succeed");
        drop(reopened);
        assert!(axiom_core::is_verified_env_path(&in_hdr_str));

        // Same-path HDRI replacement with IDENTICAL byte length AND IDENTICAL mtime updates
        // `file_sig` via `load_equirectangular_revalidating` without manual cache invalidation!
        let orig_mtime = std::fs::metadata(&in_hdr_canon)
            .unwrap()
            .modified()
            .unwrap();
        let img1 = load_equirectangular(&in_hdr_canon).expect("load v1");
        let hdr_v2 = b"#?RADIANCE\nFORMAT=32-bit_rle_rgbe\n\n-Y 1 +X 1\n\xff\x40\x20\x82";
        assert_eq!(tiny_hdr.len(), hdr_v2.len());
        {
            use std::io::Write;
            let mut f = std::fs::OpenOptions::new()
                .write(true)
                .truncate(true)
                .open(&in_hdr_canon)
                .unwrap();
            f.write_all(hdr_v2).unwrap();
            f.sync_all().unwrap();
            f.set_modified(orig_mtime).unwrap();
        }
        assert_eq!(
            std::fs::metadata(&in_hdr_canon)
                .unwrap()
                .modified()
                .unwrap(),
            orig_mtime,
            "mtime must stay identical to verify content-hash revalidation"
        );
        let img2 = load_equirectangular_revalidating(&in_hdr_canon).expect("revalidated load v2");
        assert_ne!(
            img1.file_sig, img2.file_sig,
            "same-size same-mtime HDRI replacement must produce a distinct file_sig"
        );

        axiom_core::forget_verified_env_path(&in_hdr_str);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn load_equirectangular_decodes_4096x2048_png() {
        let unique = format!(
            "axiom_ibl_png4k_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        );
        let path = std::env::temp_dir().join(format!("{unique}.png"));
        // Encode a solid 4096x2048 RGB PNG (compresses to ~40 KiB, validates 4096-wide path).
        let mut png_bytes = Vec::new();
        {
            let mut enc = png::Encoder::new(&mut png_bytes, 4096, 2048);
            enc.set_color(png::ColorType::Rgb);
            enc.set_depth(png::BitDepth::Eight);
            let mut writer = enc.write_header().unwrap();
            let row = vec![128u8; 4096 * 3];
            let mut stream = writer.stream_writer().unwrap();
            for _ in 0..2048 {
                std::io::Write::write_all(&mut stream, &row).unwrap();
            }
            stream.finish().unwrap();
        }
        std::fs::write(&path, &png_bytes).unwrap();
        let canon = path.canonicalize().unwrap();
        let canon_str = canon.to_string_lossy().into_owned();
        axiom_core::record_verified_env_path(
            canon_str.clone(),
            std::env::temp_dir().canonicalize().unwrap(),
        );
        let img = load_equirectangular(&canon).expect("4096x2048 PNG environment decodes");
        assert_eq!((img.width, img.height), (4096, 2048));
        assert_eq!(img.rgba16f.len(), 4096 * 2048 * 4);
        axiom_core::forget_verified_env_path(&canon_str);
        let _ = std::fs::remove_file(&canon);
    }

    /// `axiom_environment` of a custom surface times the reflectance of a mirror, against what
    /// `axiom_ibl` gives the built-in mirror, at many places, directions and roughnesses: the
    /// largest difference as a share of the mirror, and the brightest mirror.
    fn environment_against_mirror(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        scene_layout: &wgpu::BindGroupLayout,
        scene: &wgpu::BindGroup,
        globals: u32,
    ) -> (f32, f32) {
        const SIDE: u32 = 64;
        let hook = "fn surface(s: SurfaceInput) -> vec4<f32> { return s.base_color; }";
        let source = crate::shader::material_source(false, hook)
            + r#"
@vertex fn vs_compare(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
    return vec4<f32>(f32(i & 1u) * 4.0 - 1.0, f32(i >> 1u) * 4.0 - 1.0, 0.0, 1.0);
}
@fragment fn fs_compare(@builtin(position) at: vec4<f32>) -> @location(0) vec4<f32> {
    let i = floor(at.y) * 64.0 + floor(at.x);
    let rnd = fract(vec4<f32>(0.5698, 0.7549, 0.8192, 0.6711) * (i + 1.0));
    let p = vec3<f32>(rnd.x * 44.0 - 8.0, rnd.y * 12.0 - 4.0, fract(i * 0.4503) * 12.0 - 6.0);
    let n = normalize(vec3<f32>(rnd.zw, fract(i * 0.3819)) - 0.5 + vec3<f32>(1e-3));
    let side = normalize(cross(n, vec3<f32>(0.3, 0.8, 0.52)));
    let view = normalize(n + side * fract(i * 0.2763) * 3.0);
    let roughness = fract(i * 0.6180);
    let mirror = axiom_ibl(p, n, view, vec3<f32>(1.0), 1.0, 1.0 - roughness, 1.0, true).specular;
    var share = 1.0;
    if ibl.header.x > 0.5 || ibl.header.y > 0.5 {
        let at = vec2<f32>(clamp(dot(n, view), 0.001, 1.0), clamp(roughness, 0.04, 1.0));
        let brdf = textureSampleLevel(ibl_brdf, ibl_sampler, at, 0.0).rg;
        share = brdf.x + brdf.y;
    }
    let ours = axiom_environment(reflect(-view, n) * 3.0, roughness, p) * share;
    let off = abs(ours - mirror) / max(mirror, vec3<f32>(1e-3));
    return vec4<f32>(max(off.x, max(off.y, off.z)), max(mirror.x, max(mirror.y, mirror.z)), 0.0, 1.0);
}
"#;
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("environment against mirror"),
            source: wgpu::ShaderSource::Wgsl(source.into()),
        });
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: None,
            bind_group_layouts: &[scene_layout],
            push_constant_ranges: &[],
        });
        let format = wgpu::TextureFormat::Rgba32Float;
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("environment against mirror"),
            layout: Some(&layout),
            vertex: wgpu::VertexState {
                module: &module,
                entry_point: Some("vs_compare"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            fragment: Some(wgpu::FragmentState {
                module: &module,
                entry_point: Some("fs_compare"),
                compilation_options: Default::default(),
                targets: &[Some(format.into())],
            }),
            primitive: Default::default(),
            depth_stencil: None,
            multisample: Default::default(),
            multiview: None,
            cache: None,
        });
        let size = wgpu::Extent3d {
            width: SIDE,
            height: SIDE,
            depth_or_array_layers: 1,
        };
        let target = device.create_texture(&wgpu::TextureDescriptor {
            label: None,
            size,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let bytes = device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: u64::from(SIDE * SIDE * 16),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = device.create_command_encoder(&Default::default());
        {
            let view = target.create_view(&Default::default());
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: None,
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    resolve_target: None,
                    ops: wgpu::Operations::default(),
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
            });
            pass.set_pipeline(&pipeline);
            pass.set_bind_group(0, scene, &[globals]);
            pass.draw(0..3, 0..1);
        }
        encoder.copy_texture_to_buffer(
            target.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &bytes,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(SIDE * 16),
                    rows_per_image: None,
                },
            },
            size,
        );
        queue.submit(Some(encoder.finish()));
        bytes
            .slice(..)
            .map_async(wgpu::MapMode::Read, |mapped| mapped.unwrap());
        device.poll(wgpu::Maintain::Wait);
        let mapped = bytes.slice(..).get_mapped_range();
        let pixels: &[[f32; 4]] = bytemuck::cast_slice(&mapped);
        let largest = |channel: usize| {
            let all = pixels.iter().map(|p| p[channel]);
            all.inspect(|v| assert!(v.is_finite(), "{v}"))
                .fold(0.0, f32::max)
        };
        (largest(0), largest(1))
    }

    #[test]
    fn headless_gpu_bakes_nine_slot_worst_case_and_reads_back_finite_texels() {
        // Real headless wgpu verification of BRDF LUT + 8 probes + equirectangular sky (9 slots).
        let instance = wgpu::Instance::default();
        let Some(adapter) =
            pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
                power_preference: wgpu::PowerPreference::LowPower,
                compatible_surface: None,
                force_fallback_adapter: false,
            }))
        else {
            return; // Skip gracefully on headless machines without any GPU/software adapter.
        };
        let Ok((device, queue)) =
            pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default(), None))
        else {
            return;
        };

        // Write a tiny valid 8x4 HDR sky file to temp dir.
        let unique = format!(
            "axiom_ibl_gpu_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        );
        let hdr_path = std::env::temp_dir().join(format!("{unique}.hdr"));
        let mut hdr = Vec::new();
        hdr.extend_from_slice(b"#?RADIANCE\nFORMAT=32-bit_rle_rgbe\n\n-Y 4 +X 8\n");
        for _ in 0..4 {
            hdr.extend_from_slice(&[2, 2, 0, 8]);
            for ch in [128u8, 96, 64, 130] {
                hdr.push(128 + 8);
                hdr.push(ch);
            }
        }
        std::fs::write(&hdr_path, &hdr).unwrap();
        let hdr_path = hdr_path.canonicalize().unwrap();
        let temp_root = std::env::temp_dir().canonicalize().unwrap();
        let hdr_path_str = hdr_path.to_string_lossy().into_owned();
        axiom_core::record_verified_env_path(hdr_path_str.clone(), temp_root.clone());

        let mut probes: Vec<SceneProbe> = (0..MAX_PROBES)
            .map(|i| SceneProbe {
                id: format!("probe_{i}"),
                position: Vec3::new(i as f32 * 4.0, 2.0, 0.0),
                probe: axiom_core::RenderReflectionProbe {
                    box_extents: [5.0, 5.0, 5.0],
                    blend_distance: 1.0,
                    box_projection: true,
                    intensity: 1.0,
                    diffuse_intensity: 0.5,
                    priority: (MAX_PROBES - i) as i32,
                    source: if i == 0 {
                        // Slot 0 exercises real GPU scene-capture + filtering + readback!
                        ReflectionProbeSource::Scene {
                            near: 0.1,
                            far: 50.0,
                            capture_sky: false,
                            background_color: [0.0, 0.0, 0.0],
                        }
                    } else {
                        ReflectionProbeSource::Gradient {
                            sky: [0.8, 0.4, 0.2],
                            equator: [0.5, 0.5, 0.6],
                            ground: [0.2, 0.3, 0.5],
                        }
                    },
                    refresh: ProbeRefresh::OnChange,
                    enabled: true,
                },
            })
            .collect();
        let mut frame = RenderFrame {
            draw_world: true,
            tick: 0,
            settings: axiom_core::RenderSettings::default(),
            instances: vec![],
            views: vec![],
            meshes: vec![],
            near_fades: vec![],
            rooms: None,
            materials: Default::default(),
            shaders: Default::default(),
            cube_materials: vec![],
            vfx: Default::default(),
            lights: vec![],
            scene_lights: vec![],
            environment: axiom_core::RenderEnvironment {
                sky: Some(Sky::Equirectangular {
                    path: hdr_path.to_string_lossy().into_owned(),
                    intensity: 1.5,
                    rotation_degrees: 0.0,
                }),
                ambient: Some(axiom_core::Ambient::Sky { intensity: 1.0 }),
                fog: None,
                post: None,
            },
            postfx: vec![],
            shadow_center: None,
            debug_overlay: Default::default(),
            debug_lines: vec![],
            probes: probes.clone(),
            world_rev: 1,
            declared_env_images: Default::default(),
            lightmaps: Default::default(),
            world_instance_id: 1,
            probe_bake_epoch: 0,
            probe_bakes: Default::default(),
            environment_fade: None,
            mirrors: vec![],
        };
        let sig0 = frame_world_signature(&frame);
        let plan = IblPlan::build(&frame, sig0);
        let mut ibl = IblGpu::new(&device);
        let (prefilter_view, irradiance_view, brdf_view, bake) =
            allocate_ibl_core(&device, &ibl.sampler);
        ibl.prefilter_view = prefilter_view;
        ibl.irradiance_view = irradiance_view;
        ibl.brdf_view = brdf_view;
        ibl.bake = Some(bake);
        ibl.allocated = true;

        // Build REAL production HDR scene capture pipeline (`SCENE_WGSL` + `scene_color_pipelines`
        // + `scene_bind_layout` + `scene_bind` + `Globals` + `cube_vertices` + `capture_face_cameras`)
        // to rasterize 3 colored walls around probe 0 (+X red, -X green, +Z blue, -Z empty dark)!
        use wgpu::util::DeviceExt;
        let scene_layout = crate::render::scene_bind_layout(&device);
        let scene_pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("test scene pipeline layout"),
            bind_group_layouts: &[&scene_layout],
            push_constant_ranges: &[],
        });
        let scene_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("test scene wgsl"),
            source: wgpu::ShaderSource::Wgsl(crate::lighting::SCENE_WGSL.into()),
        });
        let [hdr_cube, ..] = crate::render::scene_color_pipelines(
            &device,
            (&scene_pl, &scene_layout),
            &scene_shader,
            crate::hdr::HDR_FORMAT,
        );
        let shadow_view = crate::sun_levels::SunMap::new(&device, 64, 1).all;
        let shadow_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("test shadow pcf"),
            compare: Some(wgpu::CompareFunction::LessEqual),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let local_shadows = crate::shadow_local::LocalShadowGpu::new(&device);
        let globals_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("test globals"),
            size: u64::from(crate::render::GLOBALS_STRIDE)
                * (CAPTURE_SLOT_BASE + CAPTURE_FACE_SLOTS) as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let scene_bind = crate::render::scene_bind(
            &device,
            &scene_layout,
            &globals_buf,
            &shadow_view,
            &shadow_sampler,
            &local_shadows,
            &ibl,
        );
        let cube_verts = crate::render::cube_vertices();
        let vbuf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("test cube verts"),
            contents: bytemuck::cast_slice(&cube_verts),
            usage: wgpu::BufferUsages::VERTEX,
        });
        let probe0_pos = plan.probes[0].position; // (0, 2, 0)
        let walls = [
            // +X wall (face 0): bright red
            crate::presentation::Instance::new(
                Mat4::from_scale_rotation_translation(
                    Vec3::new(0.5, 10.0, 10.0),
                    glam::Quat::IDENTITY,
                    probe0_pos + Vec3::new(3.0, 0.0, 0.0),
                ),
                [1.0, 0.03, 0.03],
                0.0,
                false,
            ),
            // -X wall (face 1): bright green
            crate::presentation::Instance::new(
                Mat4::from_scale_rotation_translation(
                    Vec3::new(0.5, 10.0, 10.0),
                    glam::Quat::IDENTITY,
                    probe0_pos + Vec3::new(-3.0, 0.0, 0.0),
                ),
                [0.03, 1.0, 0.03],
                0.0,
                false,
            ),
            // +Z wall (face 5): bright blue
            crate::presentation::Instance::new(
                Mat4::from_scale_rotation_translation(
                    Vec3::new(10.0, 10.0, 0.5),
                    glam::Quat::IDENTITY,
                    probe0_pos + Vec3::new(0.0, 0.0, 3.0),
                ),
                [0.03, 0.03, 1.0],
                0.0,
                false,
            ),
        ];
        let ibuf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("test cube instances"),
            contents: bytemuck::cast_slice(&walls),
            usage: wgpu::BufferUsages::VERTEX,
        });
        let faces = capture_face_cameras(probe0_pos, 0.1, 50.0);
        for (face, (vp, inv_vp, _, _)) in faces.into_iter().enumerate() {
            let global = crate::render::Globals {
                view_proj: vp.to_cols_array_2d(),
                light_vp: Mat4::IDENTITY.to_cols_array_2d(),
                eye_time: [probe0_pos.x, probe0_pos.y, probe0_pos.z, 0.0],
                accent: [1.0, 1.0, 1.0, 0.0],
                lights: [crate::lighting::GpuLocalLight::zeroed();
                    crate::lighting::GPU_LOCAL_LIGHTS],
                view_params: [0.1, 50.0, 0.0, 0.0],
                suns: [crate::lighting::GpuSun::zeroed(); crate::lighting::GPU_SUNS],
                // Linear HDR authored flat ambient (`ambient[0][3] = 1.0` authored, `ambient[2][3] = 1.0` linear HDR).
                ambient: [
                    [1.5, 1.5, 1.5, 1.0],
                    [1.5, 1.5, 1.5, 0.0],
                    [1.5, 1.5, 1.5, 1.0],
                ],
                fog: [0.0; 4],
                inv_view_proj: inv_vp.to_cols_array_2d(),
                sky: [[0.0; 4]; 4],
                sky_viewport: [0.0, 0.0, IBL_CUBEMAP_RES as f32, IBL_CUBEMAP_RES as f32],
                cells: bytemuck::Zeroable::zeroed(),
                near_fade: [0.0; 4],
                sun_far: [[[0.0; 4]; 4]; 2],
                sun_levels: [0.0; 4],
                sky_from: [[0.0; 4]; 4],
            };
            let slot_idx = (CAPTURE_SLOT_BASE + face) as u64;
            queue.write_buffer(
                &globals_buf,
                slot_idx * u64::from(crate::render::GLOBALS_STRIDE),
                bytemuck::bytes_of(&global),
            );
        }

        device.push_error_scope(wgpu::ErrorFilter::Validation);
        let prepared = ibl.prepare_frame(&plan, true, true);
        assert_eq!(prepared.scene_slots(), &[0]);
        assert!(
            ibl.validate_headless_frame(&frame, &plan, &prepared, true)
                .is_none(),
            "valid prepared headless frame must report ready"
        );
        assert!(
            ibl.validate_headless_frame(&frame, &plan, &prepared, false)
                .is_some(),
            "missing scene capture pipelines must fail headless readiness"
        );
        // A corrupt 9th lower-priority probe (truncated out of top-8 `plan.probes`) MUST still
        // be caught by `validate_headless_frame` on a fresh run!
        let corrupt_9th = std::env::temp_dir().join(format!("{unique}_corrupt9.hdr"));
        std::fs::write(&corrupt_9th, b"not a valid hdr").unwrap();
        let corrupt_9th = corrupt_9th.canonicalize().unwrap();
        let corrupt_9th_str = corrupt_9th.to_string_lossy().into_owned();
        axiom_core::record_verified_env_path(corrupt_9th_str.clone(), temp_root.clone());
        frame.probes.push(SceneProbe {
            id: "probe_9th_corrupt".into(),
            position: Vec3::ZERO,
            probe: axiom_core::RenderReflectionProbe {
                box_extents: [1.0, 1.0, 1.0],
                blend_distance: 0.5,
                box_projection: true,
                intensity: 1.0,
                diffuse_intensity: 0.5,
                priority: -99,
                source: ReflectionProbeSource::Equirectangular {
                    path: corrupt_9th_str.clone(),
                    rotation_degrees: 0.0,
                },
                refresh: ProbeRefresh::OnLoad,
                enabled: true,
            },
        });
        assert!(
            ibl.validate_headless_frame(&frame, &plan, &prepared, true)
                .is_some(),
            "corrupt 9th lower-priority equirectangular probe must fail strict headless validation"
        );
        // Fixing the corrupt file and reloading into cache must let `poll_images` unblock it!
        std::fs::write(&corrupt_9th, &hdr).unwrap();
        let _ = load_equirectangular_revalidating(&corrupt_9th).expect("fixed 9th hdr decodes");
        ibl.poll_images(0);
        assert!(
            !ibl.failed_paths().contains_key(&corrupt_9th_str),
            "poll_images must clear recovered probe path from failed_images"
        );
        // Corrupting the file AGAIN after it was warmed in cache MUST still fail strict headless
        // screenshot validation AND evict the stale cache entry!
        std::fs::write(&corrupt_9th, b"corrupted after warm").unwrap();
        assert!(
            ibl.validate_headless_frame(&frame, &plan, &prepared, true)
                .is_some(),
            "corrupt replacement after cache warm-up must fail strict headless validation"
        );
        assert!(
            try_cached_equirectangular(&corrupt_9th_str).is_none(),
            "failed revalidation must evict stale cached entry"
        );
        frame.probes.pop();
        axiom_core::forget_verified_env_path(&corrupt_9th_str);
        let _ = std::fs::remove_file(&corrupt_9th);
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("ibl 9-slot + production scene draw test"),
        });
        let mut scene_faces_captured = 0usize;
        ibl.bake_frame(
            &device,
            &queue,
            &mut encoder,
            &plan,
            prepared,
            |enc, slot, face, color_view, depth_view, _cap_sky, bg| {
                scene_faces_captured += 1;
                let offset =
                    ((CAPTURE_SLOT_BASE + slot * 6 + face) as u32) * crate::render::GLOBALS_STRIDE;
                let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("production hdr_cube scene capture"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: color_view,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(wgpu::Color {
                                r: bg[0] as f64,
                                g: bg[1] as f64,
                                b: bg[2] as f64,
                                a: 1.0,
                            }),
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                        view: depth_view,
                        depth_ops: Some(wgpu::Operations {
                            load: wgpu::LoadOp::Clear(1.0),
                            store: wgpu::StoreOp::Store,
                        }),
                        stencil_ops: None,
                    }),
                    timestamp_writes: None,
                    occlusion_query_set: None,
                });
                pass.set_bind_group(0, &scene_bind, &[offset]);
                pass.set_pipeline(&hdr_cube);
                pass.set_vertex_buffer(0, vbuf.slice(..));
                pass.set_vertex_buffer(1, ibuf.slice(..));
                pass.draw(0..36, 0..3);
            },
        );
        assert_eq!(scene_faces_captured, 6);

        // Read back BRDF LUT, slot 1 shared irradiance edge, AND slot 0 faces 0 (+X red),
        // 1 (-X green), 5 (+Z blue), 4 (-Z dark) from `prefilter_tex`!
        let readback = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("ibl gpu readback"),
            size: 256 * 7,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let bake_ref = ibl.bake.as_ref().unwrap();
        let copy1 = |enc: &mut wgpu::CommandEncoder,
                     tex: &wgpu::Texture,
                     origin: wgpu::Origin3d,
                     offset: u64| {
            enc.copy_texture_to_buffer(
                wgpu::TexelCopyTextureInfo {
                    texture: tex,
                    mip_level: 0,
                    origin,
                    aspect: wgpu::TextureAspect::All,
                },
                wgpu::TexelCopyBufferInfo {
                    buffer: &readback,
                    layout: wgpu::TexelCopyBufferLayout {
                        offset,
                        bytes_per_row: Some(256),
                        rows_per_image: Some(1),
                    },
                },
                wgpu::Extent3d {
                    width: 1,
                    height: 1,
                    depth_or_array_layers: 1,
                },
            );
        };
        copy1(
            &mut encoder,
            &bake_ref.brdf_tex,
            wgpu::Origin3d { x: 64, y: 64, z: 0 },
            0,
        );
        // Shared +X/-Z edge on slot 1 (gradient) irradiance (16x16): face 0 (z=6) vs face 4 (z=10).
        copy1(
            &mut encoder,
            &bake_ref.irradiance_tex,
            wgpu::Origin3d { x: 0, y: 8, z: 6 },
            256,
        );
        copy1(
            &mut encoder,
            &bake_ref.irradiance_tex,
            wgpu::Origin3d { x: 15, y: 8, z: 10 },
            512,
        );
        // Slot 0 production scene-captured faces: 0 (+X red), 1 (-X green), 5 (+Z blue), 4 (-Z empty).
        copy1(
            &mut encoder,
            &bake_ref.prefilter_tex,
            wgpu::Origin3d { x: 64, y: 64, z: 0 },
            768,
        );
        copy1(
            &mut encoder,
            &bake_ref.prefilter_tex,
            wgpu::Origin3d { x: 64, y: 64, z: 1 },
            1024,
        );
        copy1(
            &mut encoder,
            &bake_ref.prefilter_tex,
            wgpu::Origin3d { x: 64, y: 64, z: 5 },
            1280,
        );
        copy1(
            &mut encoder,
            &bake_ref.prefilter_tex,
            wgpu::Origin3d { x: 64, y: 64, z: 4 },
            1536,
        );
        queue.submit(Some(encoder.finish()));

        let f16_to_f32 = |h: u16| -> f32 {
            let sign = ((h >> 15) & 1) as u32;
            let exp = ((h >> 10) & 0x1f) as i32;
            let mant = (h & 0x03ff) as u32;
            if exp == 0 {
                if mant == 0 {
                    return 0.0;
                }
                let v = (mant as f32) * 2.0_f32.powi(-24);
                return if sign != 0 { -v } else { v };
            }
            if exp == 31 {
                return f32::INFINITY;
            }
            let bits = (sign << 31) | (((exp - 15 + 127) as u32) << 23) | (mant << 13);
            f32::from_bits(bits)
        };
        let slice = readback.slice(..256 * 7);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |res| {
            let _ = tx.send(res);
        });
        device.poll(wgpu::Maintain::Wait);
        rx.recv().unwrap().expect("map readback");
        let data = slice.get_mapped_range();
        let read_rgb = |off: usize| -> [f32; 3] {
            [
                f16_to_f32(u16::from_le_bytes([data[off], data[off + 1]])),
                f16_to_f32(u16::from_le_bytes([data[off + 2], data[off + 3]])),
                f16_to_f32(u16::from_le_bytes([data[off + 4], data[off + 5]])),
            ]
        };
        let a_f16 = u16::from_le_bytes([data[0], data[1]]);
        let b_f16 = u16::from_le_bytes([data[2], data[3]]);
        let irr_f0: [u16; 3] = [
            u16::from_le_bytes([data[256], data[257]]),
            u16::from_le_bytes([data[258], data[259]]),
            u16::from_le_bytes([data[260], data[261]]),
        ];
        let irr_f4: [u16; 3] = [
            u16::from_le_bytes([data[512], data[513]]),
            u16::from_le_bytes([data[514], data[515]]),
            u16::from_le_bytes([data[516], data[517]]),
        ];
        let face_px = read_rgb(768);
        let face_nx = read_rgb(1024);
        let face_pz = read_rgb(1280);
        let face_nz = read_rgb(1536);
        drop(data);
        readback.unmap();
        let validation_err = pollster::block_on(device.pop_error_scope());
        assert!(
            validation_err.is_none(),
            "GPU validation error: {validation_err:?}"
        );
        assert_eq!(ibl.last_active_probes, MAX_PROBES);
        assert!(ibl.last_has_sky_ibl);
        assert_eq!(ibl.last_bakes, (MAX_PROBES + 1) as u64);
        assert!(a_f16 > 0 && a_f16 < 0x7c00);
        assert!(b_f16 > 0 && b_f16 < 0x7c00);
        // Verify production SCENE_WGSL rasterized the right wall into each oriented cubemap face!
        assert!(
            face_px[0] > 0.5 && face_px[0] > face_px[1] * 4.0 && face_px[0] > face_px[2] * 4.0,
            "+X face 0 must see red wall, got {face_px:?}"
        );
        assert!(
            face_nx[1] > 0.5 && face_nx[1] > face_nx[0] * 4.0 && face_nx[1] > face_nx[2] * 4.0,
            "-X face 1 must see green wall, got {face_nx:?}"
        );
        assert!(
            face_pz[2] > 0.5 && face_pz[2] > face_pz[0] * 4.0 && face_pz[2] > face_pz[1] * 4.0,
            "+Z face 5 must see blue wall, got {face_pz:?}"
        );
        assert!(
            face_nz[0] < 0.05 && face_nz[1] < 0.05 && face_nz[2] < 0.05,
            "-Z face 4 must see empty black background, got {face_nz:?}"
        );
        for ch in 0..3 {
            assert!(irr_f0[ch] > 0 && irr_f0[ch] < 0x7c00);
            assert!(
                (irr_f0[ch] as i32 - irr_f4[ch] as i32).abs() <= 1,
                "shared edge seam mismatch on ch {ch}: face0={:#x} face4={:#x}",
                irr_f0[ch],
                irr_f4[ch]
            );
        }

        // Under all probes and the sky; with probes that stay in other layers and a turned sky
        // that is not the same everywhere (the room of the first probe); under neither.
        let globals = CAPTURE_SLOT_BASE as u32 * crate::render::GLOBALS_STRIDE;
        let mut elsewhere = plan.uniform;
        elsewhere.probes[0].params[2] = 1.0;
        elsewhere.probes[1].params[2] = 0.0;
        elsewhere.sky_info[2] = 0.0;
        elsewhere.sky_info[3] = 1.0;
        for (bare, uniform) in [
            (false, plan.uniform),
            (false, elsewhere),
            (true, IblUniform::default()),
        ] {
            queue.write_buffer(&ibl.uniform, 0, bytemuck::bytes_of(&uniform));
            let (difference, brightest) =
                environment_against_mirror(&device, &queue, &scene_layout, &scene_bind, globals);
            assert!(
                brightest > 0.05,
                "bare {bare}: the mirror shows {brightest}"
            );
            assert!(difference < 0.002, "bare {bare}: {difference}");
        }

        // Verify zero-cost HDRI sky rotation WITH freshly recomputed `frame_world_signature`:
        // changing rotation_degrees & intensity updates runtime uniform with ZERO GPU re-bakes
        // (slot 8 rotates in shader AND slot 0 has `capture_sky: false`!).
        frame.environment.sky = Some(Sky::Equirectangular {
            path: hdr_path.to_string_lossy().into_owned(),
            intensity: 3.0,
            rotation_degrees: 120.0,
        });
        let rot_sig = frame_world_signature(&frame);
        assert_eq!(rot_sig.scene, sig0.scene);
        assert_ne!(rot_sig.sky, sig0.sky);
        let rot_plan = IblPlan::build(&frame, rot_sig);
        assert!((rot_plan.uniform.sky_info[3] - 120.0_f32.to_radians()).abs() < 1e-5);
        let prep_rot = ibl.prepare_frame(&rot_plan, true, true);
        let mut enc2 = device.create_command_encoder(&Default::default());
        ibl.bake_frame(
            &device,
            &queue,
            &mut enc2,
            &rot_plan,
            prep_rot,
            |_, _, _, _, _, _, _| {},
        );
        queue.submit(Some(enc2.finish()));
        assert_eq!(
            ibl.last_bakes, 0,
            "rotating HDRI sky must not re-bake slot 8 or capture_sky:false local probes"
        );

        // Verify world-switch `OnLoad` isolation (P1-4): switching to a new `world_instance_id`
        // with the EXACT same probe ID and `OnLoad` refresh MUST NOT inherit the old world's bake.
        let mut onload_frame = RenderFrame {
            draw_world: true,
            tick: 0,
            settings: axiom_core::RenderSettings::default(),
            instances: vec![],
            views: vec![],
            meshes: vec![],
            near_fades: vec![],
            rooms: None,
            materials: Default::default(),
            shaders: Default::default(),
            cube_materials: vec![],
            vfx: Default::default(),
            lights: vec![],
            scene_lights: vec![],
            environment: axiom_core::RenderEnvironment::default(),
            postfx: vec![],
            shadow_center: None,
            debug_overlay: Default::default(),
            debug_lines: vec![],
            probes: vec![SceneProbe {
                id: "shared_room".into(),
                position: Vec3::ZERO,
                probe: axiom_core::RenderReflectionProbe {
                    box_extents: [4.0, 4.0, 4.0],
                    blend_distance: 0.5,
                    box_projection: true,
                    intensity: 1.0,
                    diffuse_intensity: 0.5,
                    priority: 0,
                    source: ReflectionProbeSource::Scene {
                        near: 0.1,
                        far: 30.0,
                        capture_sky: false,
                        background_color: [0.0; 3],
                    },
                    refresh: ProbeRefresh::OnLoad,
                    enabled: true,
                },
            }],
            world_rev: 1,
            declared_env_images: Default::default(),
            lightmaps: Default::default(),
            world_instance_id: 10,
            probe_bake_epoch: 0,
            probe_bakes: Default::default(),
            environment_fade: None,
            mirrors: vec![],
        };
        let p_w1 = IblPlan::build(&onload_frame, frame_world_signature(&onload_frame));
        let pr_w1 = ibl.prepare_frame(&p_w1, true, true);
        assert_eq!(pr_w1.selected_slots(), &[0]);
        let mut ew1 = device.create_command_encoder(&Default::default());
        ibl.bake_frame(
            &device,
            &queue,
            &mut ew1,
            &p_w1,
            pr_w1,
            |_, _, _, _, _, _, _| {},
        );
        queue.submit(Some(ew1.finish()));
        assert_eq!(ibl.last_active_probes, 1);
        // Switch to fresh world instance 11 with identical `shared_room` OnLoad probe:
        onload_frame.world_instance_id = 11;
        let p_w2 = IblPlan::build(&onload_frame, frame_world_signature(&onload_frame));
        let pr_w2_unready = ibl.prepare_frame(&p_w2, false, false);
        assert_eq!(pr_w2_unready.pending_bakes(), 1);
        let mut ew2 = device.create_command_encoder(&Default::default());
        ibl.bake_frame(
            &device,
            &queue,
            &mut ew2,
            &p_w2,
            pr_w2_unready,
            |_, _, _, _, _, _, _| {},
        );
        queue.submit(Some(ew2.finish()));
        assert_eq!(
            ibl.last_active_probes, 0,
            "fresh world must NEVER inherit outgoing world's OnLoad cubemap"
        );
        let pr_w2_ready = ibl.prepare_frame(&p_w2, true, true);
        assert_eq!(pr_w2_ready.selected_slots(), &[0]);

        // Verify slot-ownership safety when shifting a probe into an occupied slot:
        let mut shift_ibl = IblGpu::new(&device);
        let (spv, siv, sbv, sbk) = allocate_ibl_core(&device, &shift_ibl.sampler);
        shift_ibl.prefilter_view = spv;
        shift_ibl.irradiance_view = siv;
        shift_ibl.brdf_view = sbv;
        shift_ibl.bake = Some(sbk);
        shift_ibl.allocated = true;
        let init_prep = shift_ibl.prepare_frame(&plan, true, true);
        let mut e_init = device.create_command_encoder(&Default::default());
        shift_ibl.bake_frame(
            &device,
            &queue,
            &mut e_init,
            &plan,
            init_prep,
            |_, _, _, _, _, _, _| {},
        );
        queue.submit(Some(e_init.finish()));
        probes[0].id = "probe_new".into();
        frame.probes = probes;
        let shift_plan = IblPlan::build(
            &frame,
            FrameWorldSig {
                scene: sig0.scene + 1,
                sky: sig0.sky,
            },
        );
        let prep_shift = shift_ibl.prepare_frame(&shift_plan, false, false);
        assert!(prep_shift.pending_bakes() >= 1);
        let mut enc3 = device.create_command_encoder(&Default::default());
        shift_ibl.bake_frame(
            &device,
            &queue,
            &mut enc3,
            &shift_plan,
            prep_shift,
            |_, _, _, _, _, _, _| {},
        );
        queue.submit(Some(enc3.finish()));
        assert_eq!(
            shift_ibl.last_active_probes,
            MAX_PROBES - 1,
            "shifted unbaked probe must not sample previous occupant's cubemap"
        );

        // Round-robin fairness (initial AND 4 consecutive steady-state already-baked dirty frames!):
        // With 3 OnChange scene probes and moving scene every frame under interactive budget (2):
        // Frame 1 (unbaked): [0, 1], Frame 2 (unbaked 2 + refresh 0): [2, 0],
        // Steady-state Frames 3..6 (all 3 baked & dirty): [1, 2], [0, 1], [2, 0], [1, 2].
        let mut rr_ibl = IblGpu::new(&device);
        let (pv, iv, bv, bk) = allocate_ibl_core(&device, &rr_ibl.sampler);
        rr_ibl.prefilter_view = pv;
        rr_ibl.irradiance_view = iv;
        rr_ibl.brdf_view = bv;
        rr_ibl.bake = Some(bk);
        rr_ibl.allocated = true;
        let rr_probes: Vec<SceneProbe> = (0..3)
            .map(|i| SceneProbe {
                id: format!("rr_{i}"),
                position: Vec3::new(i as f32 * 5.0, 2.0, 0.0),
                probe: axiom_core::RenderReflectionProbe {
                    box_extents: [4.0, 4.0, 4.0],
                    blend_distance: 0.5,
                    box_projection: true,
                    intensity: 1.0,
                    diffuse_intensity: 0.5,
                    priority: 10 - i,
                    source: ReflectionProbeSource::Scene {
                        near: 0.1,
                        far: 40.0,
                        capture_sky: false,
                        background_color: [0.0; 3],
                    },
                    refresh: ProbeRefresh::OnChange,
                    enabled: true,
                },
            })
            .collect();
        let mut rr_frame = frame;
        rr_frame.environment.sky = None;
        rr_frame.probes = rr_probes;
        for (step, expected) in [
            (100u64, &[0usize, 1][..]),
            (101u64, &[2usize, 0][..]),
            (102u64, &[1usize, 2][..]),
            (103u64, &[0usize, 1][..]),
            (104u64, &[2usize, 0][..]),
            (105u64, &[1usize, 2][..]),
        ] {
            let p = IblPlan::build(
                &rr_frame,
                FrameWorldSig {
                    scene: step,
                    sky: 0,
                },
            );
            let pr = rr_ibl.prepare_frame(&p, false, true);
            assert_eq!(
                pr.selected_slots(),
                expected,
                "round-robin mismatch on moving frame sig={step}"
            );
            let mut enc = device.create_command_encoder(&Default::default());
            rr_ibl.bake_frame(&device, &queue, &mut enc, &p, pr, |_, _, _, _, _, _, _| {});
            queue.submit(Some(enc.finish()));
            if step >= 101 {
                assert_eq!(rr_ibl.last_active_probes, 3);
            }
        }

        // Verify `reset_if_active` cleanly clears active state & failed images on non-IBL worlds.
        rr_ibl.failed_images.insert("x.hdr".into(), "boom".into());
        rr_ibl.reset_if_active(&queue);
        assert!(rr_ibl.failed_images.is_empty());
        assert_eq!(rr_ibl.last_active_probes, 0);
        // A lightmap-only frame keeps the failures of its declared atlases, drops the rest
        // (and keeps them on later frames instead of re-decoding).
        for path in ["room.hdr", "old_sky.hdr"] {
            rr_ibl.failed_images.insert(path.into(), "boom".into());
            rr_ibl.failed_tokens.insert(path.into(), 0);
        }
        let atlases = BTreeMap::from([(
            "room.hdr".to_string(),
            "/resources/render.lightmaps/maps/room/path".to_string(),
        )]);
        for _ in 0..2 {
            rr_ibl.reset_keeping_images(&queue, &atlases);
            assert_eq!(
                rr_ibl.failed_images.keys().collect::<Vec<_>>(),
                ["room.hdr"]
            );
            assert_eq!(
                rr_ibl.failed_tokens.keys().collect::<Vec<_>>(),
                ["room.hdr"]
            );
        }
        rr_ibl.reset_if_active(&queue);
        assert!(rr_ibl.failed_images.is_empty() && rr_ibl.failed_tokens.is_empty());

        // The bakes above may still run. wgpu waits only 6 s for them when the queue is dropped,
        // then destroys the device they use: with the debug layer that ends the process.
        device.poll(wgpu::Maintain::Wait);
        axiom_core::forget_verified_env_path(&hdr_path_str);
        let _ = std::fs::remove_file(&hdr_path);
    }

    /// `rooms` probes of the same priority in a row along X, 10 m apart, each filling its room.
    fn row_of_rooms(rooms: usize) -> crate::world::WorldRuntime {
        let mut world = axiom_core::World::empty("ibl_rooms");
        world.capabilities.insert("core".into(), 1);
        world.capabilities.insert("render".into(), 1);
        for room in 0..rooms {
            world.entities.push(axiom_core::Entity {
                id: format!("room{room}"),
                label: None,
                prefab: None,
                tags: vec![],
                components: [
                    (
                        "core.transform".into(),
                        serde_json::json!({"position": [room as f32 * 10.0, 2.0, 0.0]}),
                    ),
                    (
                        "render.reflection_probe".into(),
                        serde_json::json!({
                            "box_extents": [5.0, 2.0, 5.0],
                            "source": {"mode": "gradient", "sky": [0.8, 0.7, 0.6],
                                "equator": [0.5, 0.5, 0.5], "ground": [0.2, 0.2, 0.2]}
                        }),
                    ),
                ]
                .into_iter()
                .collect(),
            });
        }
        crate::world::WorldRuntime::new(world, 1, crate::installed_registry()).unwrap()
    }

    fn choose(
        frame: &RenderFrame,
        eyes: &[Vec3],
        owners: Option<&LayerOwners>,
        strict: bool,
    ) -> IblPlan {
        let choice = ProbeChoice {
            eyes: Some(eyes),
            owners,
            strict,
        };
        let sig = FrameWorldSig::default();
        IblPlan::choose(frame, sig, &BTreeMap::new(), choice, &|_| None)
    }

    #[test]
    fn the_probes_of_the_nearest_rooms_are_used() {
        let mut frame = row_of_rooms(50).render_frame();
        let eye = |x: f32| [Vec3::new(x, 1.6, 0.0)];
        let ids = |plan: &IblPlan| {
            let mut rooms: Vec<usize> = plan
                .probes
                .iter()
                .map(|sp| sp.id["room".len()..].parse().unwrap())
                .collect();
            rooms.sort_unstable();
            rooms
        };
        for room in 0..50 {
            let plan = choose(&frame, &eye(room as f32 * 10.0), None, true);
            assert_eq!(plan.probes.len(), MAX_PROBES);
            assert!(ids(&plan).contains(&room), "room {room}: {:?}", ids(&plan));
            assert_eq!(plan.layers, [0, 1, 2, 3, 4, 5, 6, 7]);
        }
        // A world without a camera is shown from the middle.
        assert!(frame.views.is_empty());
        let plan = IblPlan::build(&frame, FrameWorldSig::default());
        assert_eq!(ids(&plan), [0, 1, 2, 3, 4, 5, 6, 7]);
        // Two cameras: each has the probe of its room.
        let two = choose(&frame, &[eye(0.0)[0], eye(490.0)[0]], None, true);
        assert!(ids(&two).contains(&0) && ids(&two).contains(&49));
        // The priority comes before the distance, the box a camera is in before a nearer one.
        let far = frame.probes.iter_mut().find(|sp| sp.id == "room40");
        far.unwrap().probe.priority = 1;
        let plan = choose(&frame, &eye(0.0), None, true);
        assert_eq!(plan.probes[0].id, "room40");
        assert_eq!(ids(&plan), [0, 1, 2, 3, 4, 5, 6, 40]);
        // In use they cover each other by the size of their boxes, not by the distance.
        let hall = frame.probes.iter_mut().find(|sp| sp.id == "room0").unwrap();
        hall.probe.box_extents = [30.0, 5.0, 30.0];
        let plan = choose(&frame, &eye(0.0), None, true);
        assert_eq!(plan.probes[7].id, "room0");
    }

    #[test]
    fn a_probe_in_use_keeps_its_layer_and_wins_against_one_a_little_nearer() {
        let frame = row_of_rooms(50).render_frame();
        let owners_of = |plan: &IblPlan| -> LayerOwners {
            let mut owners = LayerOwners::default();
            for (i, (sp, layer)) in plan.probes.iter().zip(&plan.layers).enumerate() {
                assert!(owners[*layer].is_none(), "layer {layer} given twice");
                assert_eq!(plan.uniform.probes[i].params[2], *layer as f32);
                owners[*layer] = Some((plan.world_instance_id, sp.id.clone()));
            }
            owners
        };
        // At 200 the rooms 16 and 24 are equally far: the ID decides, and the other one does
        // not take over right behind the middle.
        let at = |x: f32| [Vec3::new(x, 1.6, 0.0)];
        let mut owners = owners_of(&choose(&frame, &at(200.0), None, false));
        let holds = |owners: &LayerOwners, id: &str| {
            let owner = |o: &Option<(u64, String)>| o.as_ref().is_some_and(|(_, o)| o == id);
            owners.iter().position(owner)
        };
        assert!(holds(&owners, "room16").is_some() && holds(&owners, "room24").is_none());
        let started = owners.clone();
        for x in [200.5, 199.5, 201.0, 199.0, 200.5] {
            owners = owners_of(&choose(&frame, &at(x), Some(&owners), false));
            assert_eq!(owners, started, "at {x}");
            // A strict capture shows the nearest, whatever was in use.
            let strict = choose(&frame, &at(x), Some(&owners), true);
            let fresh = choose(&frame, &at(x), None, true);
            let ids = |plan: &IblPlan| -> Vec<String> {
                plan.probes.iter().map(|sp| sp.id.clone()).collect()
            };
            assert_eq!(ids(&strict), ids(&fresh), "at {x}");
        }
        let left = holds(&owners, "room16");
        owners = owners_of(&choose(&frame, &at(209.0), Some(&owners), false));
        assert_eq!(
            holds(&owners, "room24"),
            left,
            "it takes the layer left free"
        );
        for (layer, owner) in owners.iter().enumerate() {
            assert!(Some(layer) == left || *owner == started[layer]);
        }
        // The probes of another world are not the ones in use.
        let mut other = row_of_rooms(50).render_frame();
        other.world_instance_id = frame.world_instance_id + 1;
        let plan = choose(&other, &at(209.0), Some(&owners), false);
        assert_eq!(plan.layers, [0, 1, 2, 3, 4, 5, 6, 7]);
    }

    /// The scene is extracted before the probes are chosen, by cameras that still move a little.
    #[test]
    fn what_the_extraction_keeps_holds_every_choice() {
        let mut frame = row_of_rooms(120).render_frame();
        let camera = |x: f32| crate::presentation::RenderView {
            id: "eye".into(),
            eye: Vec3::new(x, 1.6, 0.0),
            forward: Vec3::NEG_Z,
            up: Vec3::Y,
            camera: axiom_core::Camera::perspective(),
            instances: vec![],
        };
        for (i, sp) in frame.probes.iter_mut().enumerate() {
            sp.probe.priority = i32::from(i % 40 == 3);
        }
        let failed: BTreeMap<String, String> = (0..120)
            .map(|i| (format!("missing{i}.hdr"), String::new()))
            .collect();
        let sig = FrameWorldSig::default();
        let none = BTreeMap::new();
        // One camera goes from end to end, or two towards each other. The renderer sees each a
        // little before or behind where the extraction saw it, and holds on to what it used: one
        // alone, seen behind, holds on to the farthest.
        // At last many probes are pictures that cannot be read.
        for (cameras, moved, missing) in [
            (1, -3.9, false),
            (1, 3.9, false),
            (2, 0.0, false),
            (2, -3.9, true),
        ] {
            for (i, sp) in frame.probes.iter_mut().enumerate() {
                if missing && i % 7 < 3 {
                    sp.probe.source = ReflectionProbeSource::Equirectangular {
                        path: format!("missing{i}.hdr"),
                        rotation_degrees: 0.0,
                    };
                }
            }
            let failed = if missing { &failed } else { &none };
            let mut owners = LayerOwners::default();
            for step in 0..600 {
                let x = step as f32 * 1.9;
                let both = |by: f32| [camera(x + by), camera(1190.0 - x - by)];
                frame.views = both(0.0)[..cameras].to_vec();
                let kept: Vec<String> = within_choice(&frame)
                    .iter()
                    .map(|sp| sp.id.clone())
                    .collect();
                assert!(kept.len() < 60, "at {x}: {}", kept.len());
                frame.views = both(moved)[..cameras].to_vec();
                let choice = ProbeChoice {
                    owners: Some(&owners),
                    ..Default::default()
                };
                let plan = IblPlan::choose(&frame, sig, failed, choice, &|_| None);
                for sp in &plan.probes {
                    assert!(kept.contains(&sp.id), "at {x} {moved}: {}", sp.id);
                }
                owners = LayerOwners::default();
                for (sp, layer) in plan.probes.iter().zip(&plan.layers) {
                    owners[*layer] = Some((plan.world_instance_id, sp.id.clone()));
                }
            }
        }
        // A game without a camera is shown from the middle, also beside the Scene view of an
        // editor, which is gone when the probes are chosen.
        frame.views = vec![camera(1000.0)];
        frame.views[0].id = crate::world::ONLY_CULLS.into();
        let kept: Vec<String> = within_choice(&frame)
            .iter()
            .map(|sp| sp.id.clone())
            .collect();
        frame.views.clear();
        for sp in &IblPlan::build(&frame, sig).probes {
            assert!(kept.contains(&sp.id), "{}", sp.id);
        }
    }

    /// A probe whose layer was given away is captured again when it comes back, also when the
    /// one that got the layer never was.
    #[test]
    fn what_a_probe_left_in_its_layer_is_gone() {
        let instance = wgpu::Instance::default();
        let Some(adapter) = pollster::block_on(instance.request_adapter(&Default::default()))
        else {
            return;
        };
        let Ok((device, _)) = pollster::block_on(adapter.request_device(&Default::default(), None))
        else {
            return;
        };
        let mut ibl = IblGpu::new(&device);
        let frame = row_of_rooms(9).render_frame();
        let show = |ibl: &mut IblGpu, x: f32| {
            let eyes = [Vec3::new(x, 1.6, 0.0)];
            let plan = choose(&frame, &eyes, Some(ibl.layer_owners()), false);
            ibl.prepare_frame(&plan, false, false);
            plan
        };
        let plan = show(&mut ibl, 0.0);
        let first = plan.probes.iter().position(|sp| sp.id == "room0").unwrap();
        let layer = plan.layers[first];
        let captured = Some((plan.world_instance_id, "room0".to_owned(), 7));
        ibl.slot_state[layer].clone_from(&captured);
        show(&mut ibl, 0.0);
        assert_eq!(ibl.slot_state[layer], captured);
        show(&mut ibl, 80.0);
        assert_eq!(
            ibl.layer_owners[layer].as_ref().map(|(_, id)| id.as_str()),
            Some("room8")
        );
        show(&mut ibl, 0.0);
        assert_eq!(ibl.layer_owners[layer].as_ref().unwrap().1, "room0");
        assert_eq!(ibl.slot_state[layer], None);
    }

    #[test]
    fn a_probe_that_keeps_its_picture_waits_for_the_lightmaps_in_it() {
        let frame = row_of_rooms(4).render_frame();
        let mut plan = IblPlan::build(&frame, FrameWorldSig::default());
        for (i, sp) in plan.probes.iter_mut().enumerate() {
            // Two captures, one of which follows the scene, and two that show no scene.
            if i < 2 {
                sp.probe.source =
                    serde_json::from_value(serde_json::json!({"mode": "scene"})).unwrap();
            }
            sp.probe.refresh = [ProbeRefresh::OnLoad, ProbeRefresh::OnChange][i % 2];
        }
        let mut prepared = PreparedIblFrame {
            sky_image: None,
            sky_ready: false,
            sky_pending: false,
            sky_target_sig: None,
            probe_images: Vec::new(),
            probe_sigs: Vec::new(),
            selected_slots: vec![0, 1, 2, 3],
            scene_slots: vec![0, 1],
            pending_bakes: 1,
            next_refresh_cursor: 0,
        };
        prepared.wait_for_lightmaps(&plan);
        assert_eq!(prepared.selected_slots(), [1, 2, 3]);
        assert_eq!(prepared.scene_slots(), [1]);
        assert_eq!(prepared.pending_bakes(), 2);
    }

    #[test]
    fn a_walk_through_many_rooms_bakes_each_probe_once() {
        let instance = wgpu::Instance::default();
        let Some(adapter) = pollster::block_on(instance.request_adapter(&Default::default()))
        else {
            return;
        };
        let Ok((device, queue)) =
            pollster::block_on(adapter.request_device(&Default::default(), None))
        else {
            return;
        };
        let mut ibl = IblGpu::new(&device);
        let (prefilter, irradiance, brdf, bake) = allocate_ibl_core(&device, &ibl.sampler);
        ibl.prefilter_view = prefilter;
        ibl.irradiance_view = irradiance;
        ibl.brdf_view = brdf;
        ibl.bake = Some(bake);
        ibl.allocated = true;
        let mut rt = row_of_rooms(50);
        let mut show = |rt: &crate::world::WorldRuntime, x: f32| {
            let frame = rt.render_frame();
            let eyes = [Vec3::new(x, 1.6, 0.0)];
            let plan = choose(&frame, &eyes, Some(ibl.layer_owners()), false);
            let prepared = ibl.prepare_frame(&plan, false, false);
            let mut encoder = device.create_command_encoder(&Default::default());
            ibl.bake_frame(
                &device,
                &queue,
                &mut encoder,
                &plan,
                prepared,
                |_, _, _, _, _, _, _| {},
            );
            queue.submit(Some(encoder.finish()));
            device.poll(wgpu::Maintain::Wait);
            (ibl.total_bakes, ibl.last_active_probes, ibl.observation())
        };
        for _ in 0..4 {
            show(&rt, 0.0);
        }
        assert_eq!(show(&rt, 0.0).0, 8);
        // Half a meter each frame, from the first room to the last one.
        for step in 0..=980 {
            let x = step as f32 * 0.5;
            let (_, active, seen) = show(&rt, x);
            let room = format!("room{}", (x / 10.0).round());
            let in_use = seen.unwrap()["in_use"].to_string();
            assert!(active >= 7 && in_use.contains(&room), "at {x}: {in_use}");
        }
        assert_eq!(
            show(&rt, 490.0).0,
            50,
            "each probe is baked once on the way"
        );

        // One of them alone again; one that is not in use only when it comes into use.
        let bake = |rt: &mut crate::world::WorldRuntime, args| {
            rt.command(&axiom_core::gameplay::RuntimeCommand::Call {
                capability: "render".into(),
                action: "bake_probes".into(),
                args,
            })
        };
        bake(&mut rt, serde_json::json!({"probe": "room49"})).unwrap();
        bake(&mut rt, serde_json::json!({"probe": "room3"})).unwrap();
        assert_eq!(show(&rt, 490.0).0, 51);
        assert_eq!(show(&rt, 490.0).0, 51);
        for wrong in [
            serde_json::json!({"probe": "nowhere"}),
            serde_json::json!({"probe": 3}),
            serde_json::json!({"prob": "room3"}),
        ] {
            assert!(bake(&mut rt, wrong).is_err());
        }
        assert_eq!(show(&rt, 490.0).0, 51);
        bake(&mut rt, serde_json::json!({})).unwrap();
        for _ in 0..4 {
            show(&rt, 490.0);
        }
        assert_eq!(show(&rt, 490.0).0, 59);
        device.poll(wgpu::Maintain::Wait);
    }

    #[test]
    fn runtime_bake_probes_overlay_lerp_and_packaging_prefab_integration() {
        let mut world = axiom_core::World::empty("ibl_rt_flow");
        world.capabilities.insert("core".into(), 1);
        world.capabilities.insert("render".into(), 1);
        world.resources.insert(
            "render.environment".into(),
            serde_json::json!({
                "sky": { "mode": "equirectangular", "path": "env/day.hdr", "intensity": 1.0, "rotation_degrees": 10.0 }
            }),
        );
        world.entities.push(axiom_core::Entity {
            id: "room_probe".into(),
            label: None,
            prefab: None,
            tags: vec![],
            components: [
                ("core.transform".into(), serde_json::json!({ "position": [0.0, 2.0, 0.0] })),
                (
                    "render.reflection_probe".into(),
                    serde_json::json!({
                        "box_extents": [6.0, 3.0, 6.0],
                        "blend_distance": 1.0,
                        "source": { "mode": "gradient", "sky": [0.8, 0.7, 0.6], "equator": [0.5, 0.5, 0.5], "ground": [0.2, 0.2, 0.2] }
                    }),
                ),
            ]
            .into_iter()
            .collect(),
        });
        let mut rt =
            crate::world::WorldRuntime::new(world, 1, crate::installed_registry()).unwrap();
        let f0 = rt.render_frame();
        assert_eq!(f0.probes.len(), 1);
        assert_eq!(f0.probe_bake_epoch, 0);
        assert!(f0.debug_lines.is_empty());

        let call = |rt: &mut crate::world::WorldRuntime, cap: &str, act: &str, args| {
            rt.command(&axiom_core::gameplay::RuntimeCommand::Call {
                capability: cap.into(),
                action: act.into(),
                args,
            })
        };

        // 1. `render.bake_probes` increments probe_bake_epoch.
        let res = call(&mut rt, "render", "bake_probes", serde_json::json!({})).unwrap();
        assert_eq!(res["ok"], true);
        assert_eq!(res["result"]["bake_epoch"], 1);
        assert_eq!(rt.render_frame().probe_bake_epoch, 1);

        // 2. `debug.overlay` `{ "probes": true }` emits probe wireframe gizmo lines.
        call(
            &mut rt,
            "debug",
            "overlay",
            serde_json::json!({ "probes": true }),
        )
        .unwrap();
        let f1 = rt.render_frame();
        assert!(
            !f1.debug_lines.is_empty(),
            "probes overlay must emit debug wireframe lines"
        );

        // 3. Timed `render.set_environment` smoothly interpolates same-path HDRI intensity & rotation.
        call(
            &mut rt,
            "render",
            "set_environment",
            serde_json::json!({
                "sky": { "mode": "equirectangular", "path": "env/day.hdr", "intensity": 3.0, "rotation_degrees": 350.0 },
                "duration": 1.0
            }),
        )
        .unwrap();
        // Step halfway (60 ticks at 120 Hz = 0.5 s).
        for _ in 0..60 {
            rt.step(&Default::default());
        }
        let mid_sky = rt.render_frame().environment.sky.expect("mid sky");
        match mid_sky {
            Sky::Equirectangular {
                intensity,
                rotation_degrees,
                ..
            } => {
                assert!(
                    (intensity - 2.0).abs() < 0.15,
                    "intensity must smoothly blend midway (~2.0), got {intensity}"
                );
                // Shortest-arc from 10 deg to 350 deg passes through 0 deg!
                assert!(
                    rotation_degrees < 15.0 || rotation_degrees > 345.0,
                    "rotation must take shortest arc through 0 deg, got {rotation_degrees}"
                );
            }
            other => panic!("expected Equirectangular sky, got {other:?}"),
        }

        // 3b. `render.set_environment` MUST reject any external / undeclared equirectangular path!
        assert!(
            call(
                &mut rt,
                "render",
                "set_environment",
                serde_json::json!({
                    "sky": { "mode": "equirectangular", "path": "/etc/secret.png", "intensity": 1.0 }
                }),
            )
            .is_err(),
            "render.set_environment must reject undeclared external image paths"
        );

        // 4. `packaging::resolved_files` reports prefab-owned probe paths.
        let world_val = serde_json::json!({
            "prefabs": {
                "p_probe": {
                    "components": {
                        "render.reflection_probe": {
                            "source": { "mode": "equirectangular", "path": "/abs/env/prefab.hdr" }
                        }
                    }
                }
            },
            "entities": []
        });
        let files = crate::packaging::resolved_files(&world_val);
        assert!(
            files.iter().any(|(ptr, p)| ptr
                == "/prefabs/p_probe/components/render.reflection_probe/source/path"
                && p == "/abs/env/prefab.hdr"),
            "resolved_files must include prefab probe path: {files:?}"
        );
    }

    #[test]
    fn round6_strict_headless_disabled_recovered_and_prewarm_isolation() {
        let unique = format!(
            "axiom_ibl_r6_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        );
        let dir = std::env::temp_dir().join(&unique);
        std::fs::create_dir_all(&dir).unwrap();
        let canon_dir = dir.canonicalize().unwrap();

        let make_hdr = |r: u8, g: u8, b: u8| -> Vec<u8> {
            let mut hdr = Vec::new();
            hdr.extend_from_slice(b"#?RADIANCE\nFORMAT=32-bit_rle_rgbe\n\n-Y 4 +X 8\n");
            for _ in 0..4 {
                hdr.extend_from_slice(&[2, 2, 0, 8]);
                for ch in [r, g, b, 130u8] {
                    hdr.push(128 + 8);
                    hdr.push(ch);
                }
            }
            hdr
        };

        let corrupt_p = canon_dir.join("corrupt.hdr");
        let valid_p = canon_dir.join("valid.hdr");
        let recov_p = canon_dir.join("recovered.hdr");
        std::fs::write(&corrupt_p, b"not-a-valid-radiance-hdr").unwrap();
        std::fs::write(&valid_p, make_hdr(128, 96, 64)).unwrap();
        std::fs::write(&recov_p, b"corrupt-at-first").unwrap();
        let corrupt_str = corrupt_p
            .canonicalize()
            .unwrap()
            .to_string_lossy()
            .into_owned();
        let valid_str = valid_p
            .canonicalize()
            .unwrap()
            .to_string_lossy()
            .into_owned();
        let recov_str = recov_p
            .canonicalize()
            .unwrap()
            .to_string_lossy()
            .into_owned();
        axiom_core::record_verified_env_path(corrupt_str.clone(), canon_dir.clone());
        axiom_core::record_verified_env_path(valid_str.clone(), canon_dir.clone());
        axiom_core::record_verified_env_path(recov_str.clone(), canon_dir.clone());
        invalidate_cached_image(Path::new(&corrupt_str));
        invalidate_cached_image(Path::new(&valid_str));
        invalidate_cached_image(Path::new(&recov_str));

        // 1. P2-1: Prewarm batch `[corrupt, valid]` (`"corrupt.hdr" < "valid.hdr"` in BTreeSet)
        // must NOT abort `valid` when `corrupt` fails and bumps `IMAGE_CACHE.epoch`!
        let mut batch = BTreeSet::new();
        batch.insert(corrupt_str.clone());
        batch.insert(valid_str.clone());
        prewarm_world_images_async(&batch);
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline && try_cached_equirectangular(&valid_str).is_none() {
            poll_prewarm_jobs();
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(
            try_cached_equirectangular(&valid_str).is_some(),
            "valid image after corrupt image in prewarm batch must still decode and cache"
        );
        assert!(
            try_cached_equirectangular(&corrupt_str).is_none(),
            "corrupt image must not be cached"
        );

        // 1b. P2-3: Per-path cache state guarantees an unrelated concurrent failure of
        // `corrupt_str` NEVER advances `valid_str`'s epoch or prevents `valid_str` from caching!
        let valid_epochs_before = current_cache_epochs(&valid_str);
        assert!(load_equirectangular_revalidating(Path::new(&corrupt_str)).is_err());
        assert_eq!(
            current_cache_epochs(&valid_str),
            valid_epochs_before,
            "failing an unrelated image must NOT advance valid_str's cache epoch"
        );
        // Verify `EnvImageDecodeError` carries the exact FNV-1a `bytes_hash` of the corrupt bytes.
        let corrupt_err = load_equirectangular_revalidating(Path::new(&corrupt_str))
            .err()
            .expect("corrupt HDR must fail");
        let decode_err = corrupt_err
            .chain()
            .find_map(|c| c.downcast_ref::<EnvImageDecodeError>())
            .expect("corrupt HDR must yield typed EnvImageDecodeError");
        assert_eq!(
            decode_err.bytes_hash,
            hash_env_bytes(b"not-a-valid-radiance-hdr")
        );
        // Stress concurrent failure of `corrupt_str` alongside decoding `valid_str`:
        invalidate_cached_image(Path::new(&valid_str));
        let corrupt_bg = corrupt_str.clone();
        let stop_bg = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let stop_bg_flag = stop_bg.clone();
        let bg = std::thread::spawn(move || {
            while !stop_bg_flag.load(std::sync::atomic::Ordering::Relaxed) {
                let _ = load_equirectangular_revalidating(Path::new(&corrupt_bg));
            }
        });
        assert!(load_equirectangular_revalidating(Path::new(&valid_str)).is_ok());
        stop_bg.store(true, std::sync::atomic::Ordering::Relaxed);
        let _ = bg.join();
        assert!(
            try_cached_equirectangular(&valid_str).is_some(),
            "valid decode concurrent with unrelated image failures must still publish into IMAGE_CACHE"
        );

        // 1c. Round 8 P2-2: Filling `path_state` past 256 distinct paths MUST NOT advance
        // `clear_epoch` or evict an in-flight path's epoch!
        let (clear_before_fill, valid_ep_before_fill) = current_cache_epochs(&valid_str);
        let _in_flight_valid = {
            if let Ok(mut st) = IMAGE_CACHE.lock() {
                *st.in_flight.entry(valid_str.clone()).or_insert(0) += 1;
            }
            InFlightGuard(valid_str.clone())
        };
        for i in 0..270u32 {
            invalidate_cached_image(Path::new(&format!("synthetic_fill_path_{i}.hdr")));
        }
        let (clear_after_fill, valid_ep_after_fill) = current_cache_epochs(&valid_str);
        assert_eq!(
            clear_after_fill, clear_before_fill,
            "filling path_state past 256 must NEVER bump global clear_epoch"
        );
        assert_eq!(
            valid_ep_after_fill, valid_ep_before_fill,
            "in-flight path epoch must NEVER be evicted when pruning idle path_state"
        );
        drop(_in_flight_valid);

        // 1d. Round 8 P2-3 & Round 9 P2-2: Linearizable `open_seq` handles ALL completion orders:
        //   (i) older failure finishes AFTER newer valid decode -> MUST NOT evict newer cache!
        //  (ii) older failure finishes BEFORE newer concurrent valid decode -> newer MUST STILL publish!
        // (iii) stale pre-corruption valid decode finishes AFTER newer failure -> MUST NOT publish!
        invalidate_cached_image(Path::new(&valid_str));
        let (ep_clear, ep_inv) = current_cache_epochs(&valid_str);
        let alloc_seq = || -> u64 {
            let mut st = IMAGE_CACHE.lock().unwrap();
            let s = st.next_seq;
            st.next_seq = st.next_seq.wrapping_add(1).max(1);
            s
        };
        let dummy_img = |sig: u64| {
            Arc::new(EquirectImage {
                width: 2,
                height: 1,
                rgba16f: vec![0; 8],
                file_sig: sig,
                bytes_hash: sig,
            })
        };
        // (ii) Older corrupt open (seq1) fails BEFORE newer valid open (seq2) finishes:
        let seq1 = alloc_seq();
        let seq2 = alloc_seq();
        record_failed_load(&valid_str, ep_clear, ep_inv, seq1);
        let img2 = dummy_img(222);
        assert!(
            publish_decoded_image(&valid_str, ep_clear, ep_inv, seq2, 10, 0, 2, &img2),
            "older failure finishing first MUST NOT prevent newer concurrent valid decode from publishing"
        );
        assert_eq!(
            try_cached_equirectangular(&valid_str).map(|i| i.file_sig),
            Some(222)
        );
        // (i) Even older paused failure (seq0 < seq2) finishes AFTER seq2 published:
        let seq0 = seq1 - 1;
        record_failed_load(&valid_str, ep_clear, ep_inv, seq0);
        assert_eq!(
            try_cached_equirectangular(&valid_str).map(|i| i.file_sig),
            Some(222),
            "stale older failure finishing second MUST NOT evict newer valid cached entry"
        );
        // (iii) Newer failure (seq4) evicts seq2 AND rejects stale older valid read (seq3 < seq4):
        let seq3 = alloc_seq();
        let seq4 = alloc_seq();
        record_failed_load(&valid_str, ep_clear, ep_inv, seq4);
        assert!(try_cached_equirectangular(&valid_str).is_none());
        let img3 = dummy_img(333);
        assert!(
            !publish_decoded_image(&valid_str, ep_clear, ep_inv, seq3, 10, 0, 3, &img3),
            "stale pre-corruption valid read MUST NOT overwrite a newer failure"
        );
        // (iv) Round 10 P2-4: Revalidated cache hit advances `latest_published_seq` so an older
        // paused corrupt failure (`fail_seq < reval_seq`) MUST NOT evict the revalidated entry!
        invalidate_cached_image(Path::new(&valid_str));
        let (reval_clear, reval_inv) = current_cache_epochs(&valid_str);
        let warm_img = load_equirectangular_revalidating(Path::new(&valid_str)).unwrap();
        // Simulate an older corrupt load opening right now (seq_corrupt), pausing before failure:
        let seq_corrupt = alloc_seq();
        // Later revalidation hits cache and advances `latest_published_seq` past `seq_corrupt`:
        let reval_img = load_equirectangular_revalidating(Path::new(&valid_str)).unwrap();
        assert_eq!(reval_img.file_sig, warm_img.file_sig);
        // Now the older paused failure resumes at `seq_corrupt`:
        record_failed_load(&valid_str, reval_clear, reval_inv, seq_corrupt);
        assert_eq!(
            try_cached_equirectangular(&valid_str).map(|i| i.file_sig),
            Some(warm_img.file_sig),
            "older paused failure MUST NOT evict an entry freshly revalidated by a cache hit"
        );
        // (v) Round 11 P2-1: Metadata-only hit (`load_equirectangular`, verify_content == false)
        // MUST NOT advance `latest_published_seq`, so a concurrent byte-revalidating failure on
        // same-size/same-mtime corrupt bytes STILL evicts the stale cache!
        let seq_byte_fail = alloc_seq();
        let meta_hit = load_equirectangular(Path::new(&valid_str)).unwrap();
        assert_eq!(meta_hit.file_sig, warm_img.file_sig);
        record_failed_load(&valid_str, reval_clear, reval_inv, seq_byte_fail);
        assert!(
            try_cached_equirectangular(&valid_str).is_none(),
            "metadata-only cache hit must NOT suppress a genuine byte-revalidating failure"
        );

        // 2. P1-1, P2-1, P2-2: Strict headless validation with GPU device checks disabled/UI-only
        // corrupt declarations, recovered previously-failed probes, AND mid-capture image swaps!
        let instance = wgpu::Instance::default();
        if let Some(adapter) =
            pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
                power_preference: wgpu::PowerPreference::LowPower,
                compatible_surface: None,
                force_fallback_adapter: false,
            }))
        {
            if let Ok((device, _queue)) =
                pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default(), None))
            {
                let mut ibl = IblGpu::new(&device);
                let (pv, iv, bv, bk) = allocate_ibl_core(&device, &ibl.sampler);
                ibl.prefilter_view = pv;
                ibl.irradiance_view = iv;
                ibl.brdf_view = bv;
                ibl.bake = Some(bk);
                ibl.allocated = true;

                // 2a. Disabled declaration (and UI-only `draw_world: false` screenshot frame!)
                // MUST fail `revalidate_headless_declared_images` AND `validate_headless_frame`.
                let mut declared_only = BTreeSet::new();
                declared_only.insert(corrupt_str.clone());
                let disabled_frame = RenderFrame {
                    draw_world: false,
                    tick: 0,
                    settings: axiom_core::RenderSettings::default(),
                    instances: vec![],
                    views: vec![],
                    meshes: vec![],
                    near_fades: vec![],
                    rooms: None,
                    materials: Default::default(),
                    shaders: Default::default(),
                    cube_materials: vec![],
                    vfx: Default::default(),
                    lights: vec![],
                    scene_lights: vec![],
                    environment: axiom_core::RenderEnvironment::default(),
                    postfx: vec![],
                    shadow_center: None,
                    debug_overlay: Default::default(),
                    debug_lines: vec![],
                    probes: vec![],
                    world_rev: 1,
                    declared_env_images: Arc::new(declared_only),
                    lightmaps: Default::default(),
                    world_instance_id: 20,
                    probe_bake_epoch: 0,
                    probe_bakes: Default::default(),
                    environment_fade: None,
                    mirrors: vec![],
                };
                assert!(
                    ibl.revalidate_headless_declared_images(&disabled_frame)
                        .is_err(),
                    "corrupt disabled/UI-only declaration must fail pre-plan headless revalidation"
                );
                let empty_plan =
                    IblPlan::build(&disabled_frame, frame_world_signature(&disabled_frame));
                let empty_prep = ibl.prepare_frame(&empty_plan, true, true);
                assert!(
                    ibl.validate_headless_frame(&disabled_frame, &empty_plan, &empty_prep, true)
                        .is_some(),
                    "corrupt disabled declaration must fail validate_headless_frame"
                );

                // 2b. Recovered probe: mark `recov_str` failed, repair bytes on disk, prove stale
                // filtered plan FAILS `validate_headless_frame`, whereas running
                // `revalidate_headless_declared_images` BEFORE `build_filtered` restores and passes!
                ibl.failed_images
                    .insert(recov_str.clone(), "prior corrupt read".into());
                std::fs::write(&recov_p, make_hdr(90, 140, 200)).unwrap();

                let mut recov_declared = BTreeSet::new();
                recov_declared.insert(recov_str.clone());
                let recov_frame = RenderFrame {
                    draw_world: true,
                    probes: vec![SceneProbe {
                        id: "recovered_probe".into(),
                        position: Vec3::ZERO,
                        probe: axiom_core::RenderReflectionProbe {
                            box_extents: [5.0, 5.0, 5.0],
                            blend_distance: 1.0,
                            box_projection: true,
                            intensity: 1.0,
                            diffuse_intensity: 0.5,
                            priority: 1,
                            source: ReflectionProbeSource::Equirectangular {
                                path: recov_str.clone(),
                                rotation_degrees: 0.0,
                            },
                            refresh: ProbeRefresh::OnLoad,
                            enabled: true,
                        },
                    }],
                    declared_env_images: Arc::new(recov_declared),
                    lightmaps: Default::default(),
                    ..disabled_frame
                };
                let sig = frame_world_signature(&recov_frame);
                // If `build_filtered` ran BEFORE revalidation, it omits the recovered probe -> MUST FAIL!
                let stale_plan = IblPlan::build_filtered(&recov_frame, sig, ibl.failed_paths());
                assert!(stale_plan.probes.is_empty());
                let stale_prep = ibl.prepare_frame(&stale_plan, true, true);
                let err = ibl
                    .validate_headless_frame(&recov_frame, &stale_plan, &stale_prep, true)
                    .expect("omitted recovered top-8 probe must fail validate_headless_frame");
                assert!(err.contains("omitted"), "unexpected omission error: {err}");

                // Now follow production `render.rs` order: revalidate BEFORE `build_filtered`!
                assert!(
                    ibl.revalidate_headless_declared_images(&recov_frame)
                        .is_ok(),
                    "repaired probe image must pass headless revalidation"
                );
                let fresh_plan = IblPlan::build_filtered(&recov_frame, sig, ibl.failed_paths());
                assert_eq!(fresh_plan.probes.len(), 1);
                assert_eq!(fresh_plan.probes[0].id, "recovered_probe");
                let fresh_prep = ibl.prepare_frame(&fresh_plan, true, true);
                assert_eq!(fresh_prep.selected_slots(), &[0]);
                assert!(
                    ibl.validate_headless_frame(&recov_frame, &fresh_plan, &fresh_prep, true)
                        .is_none(),
                    "recovered probe baked into fresh plan must pass validate_headless_frame"
                );

                // 2c. P2-2: If `recov_p` is replaced on disk AFTER `prepare_frame` with DIFFERENT
                // valid HDR bytes, `validate_headless_frame` MUST reject the stale prepared image!
                std::fs::write(&recov_p, make_hdr(210, 60, 40)).unwrap();
                let swap_err = ibl
                    .validate_headless_frame(&recov_frame, &fresh_plan, &fresh_prep, true)
                    .expect("replacing active HDRI after prepare_frame must fail final validation");
                assert!(
                    swap_err.contains("changed during screenshot capture"),
                    "unexpected mid-capture swap error: {swap_err}"
                );

                // 2d. Round 15 P1: Even when a 17-HDRI reload batch publishes restored `recov_str`
                // and subsequent valid decodes immediately evict it from the 16-entry `IMAGE_CACHE`
                // BEFORE the next frame, `IblGpu::poll_images` MUST clear `failed_images[recov_str]`
                // via `publish_log` while retaining genuinely failed `corrupt_str` (even when
                // `path_state` prunes)!
                let corrupt_tok = current_publish_token();
                ibl.record_image_failure(corrupt_str.clone(), "still corrupt".into(), corrupt_tok);
                let recov_tok_before = current_publish_token();
                ibl.record_image_failure(
                    recov_str.clone(),
                    "prior failure before 17-HDRI reload".into(),
                    recov_tok_before,
                );
                // Decode restored `recov_str` (records in `publish_log`), then decode 17 other
                // valid HDRIs so `recov_str` is EVICTED from the 16-entry `IMAGE_CACHE.map`!
                invalidate_cached_image(&recov_p);
                let _ = load_equirectangular(&recov_p).unwrap();
                let mut filler_paths = Vec::new();
                for i in 0..17u8 {
                    let fp = dir.join(format!("batch_evict_{i}.hdr"));
                    std::fs::write(&fp, make_hdr(40 + i * 5, 100, 160)).unwrap();
                    let fc = fp.canonicalize().unwrap();
                    let fs = fc.to_string_lossy().into_owned();
                    axiom_core::record_verified_env_path(fs.clone(), canon_dir.clone());
                    let _ = load_equirectangular(&fc).unwrap();
                    filler_paths.push((fc, fs));
                }
                assert!(
                    try_cached_bytes_hash(&recov_p).is_none(),
                    "17 subsequent HDRIs must have evicted recov_p from the 16-entry pixel cache"
                );
                ibl.poll_images(0);
                assert!(
                    !ibl.failed_paths().contains_key(&recov_str),
                    "poll_images MUST clear failed_images via publish_log even after 16-entry cache eviction"
                );
                assert!(
                    ibl.failed_paths().contains_key(&corrupt_str),
                    "unchanged corrupt path must remain failed (no retry spin)"
                );
                for (fc, fs) in filler_paths {
                    invalidate_cached_image(&fc);
                    axiom_core::forget_verified_env_path(&fs);
                }

                // 2e. Round 16 P2-1: Even AFTER a path-state prune, a previously unseen corrupt
                // HDRI whose own failed decode inserts a `path_state` entry MUST NOT trigger
                // `path_published_since` so `record_image_failure` and `poll_images` retain it!
                for i in 0..270u32 {
                    invalidate_cached_image(Path::new(&format!("synthetic_prune_r16_{i}.hdr")));
                }
                let unseen_bad = dir.join("unseen_corrupt_after_prune.hdr");
                std::fs::write(&unseen_bad, b"still-not-hdr").unwrap();
                let unseen_canon = unseen_bad.canonicalize().unwrap();
                let unseen_str = unseen_canon.to_string_lossy().into_owned();
                axiom_core::record_verified_env_path(unseen_str.clone(), canon_dir.clone());
                let tok_before_fail = current_publish_token();
                assert!(load_equirectangular(&unseen_canon).is_err());
                assert!(
                    !path_published_since(&unseen_str, tok_before_fail),
                    "failed decode of unseen path after prune must not look like a publish"
                );
                ibl.record_image_failure(
                    unseen_str.clone(),
                    "corrupt unseen".into(),
                    tok_before_fail,
                );
                assert!(
                    ibl.failed_paths().contains_key(&unseen_str),
                    "record_image_failure must retain genuine failure after prune"
                );
                ibl.poll_images(0);
                assert!(
                    ibl.failed_paths().contains_key(&unseen_str),
                    "poll_images must not falsely clear genuine failure after prune"
                );
                invalidate_cached_image(&unseen_canon);
                axiom_core::forget_verified_env_path(&unseen_str);
            }
        }

        axiom_core::forget_verified_env_path(&corrupt_str);
        axiom_core::forget_verified_env_path(&valid_str);
        axiom_core::forget_verified_env_path(&recov_str);
        invalidate_cached_image(Path::new(&corrupt_str));
        invalidate_cached_image(Path::new(&valid_str));
        invalidate_cached_image(Path::new(&recov_str));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn ibl_build_failure_latches_and_does_not_retry_loop() {
        let instance = wgpu::Instance::new(&wgpu::InstanceDescriptor {
            backends: wgpu::Backends::PRIMARY,
            ..Default::default()
        });
        let Some(adapter) = pollster::block_on(instance.request_adapter(&Default::default()))
        else {
            return;
        };
        let Ok((device, queue)) =
            pollster::block_on(adapter.request_device(&Default::default(), None))
        else {
            return;
        };
        let mut ibl = IblGpu::new(&device);
        let frame = RenderFrame {
            draw_world: true,
            tick: 0,
            settings: axiom_core::RenderSettings::default(),
            instances: vec![],
            views: vec![],
            meshes: vec![],
            near_fades: vec![],
            rooms: None,
            materials: Default::default(),
            shaders: Default::default(),
            cube_materials: vec![],
            vfx: Default::default(),
            lights: vec![],
            scene_lights: vec![],
            environment: axiom_core::RenderEnvironment::default(),
            postfx: vec![],
            shadow_center: None,
            debug_overlay: Default::default(),
            debug_lines: vec![],
            probes: vec![SceneProbe {
                id: "p1".into(),
                position: Vec3::ZERO,
                probe: axiom_core::RenderReflectionProbe {
                    box_extents: [4.0, 4.0, 4.0],
                    blend_distance: 1.0,
                    box_projection: true,
                    intensity: 1.0,
                    diffuse_intensity: 0.5,
                    priority: 0,
                    source: ReflectionProbeSource::Scene {
                        near: 0.1,
                        far: 50.0,
                        capture_sky: false,
                        background_color: [0.0, 0.0, 0.0],
                    },
                    refresh: ProbeRefresh::OnLoad,
                    enabled: true,
                },
            }],
            world_rev: 1,
            declared_env_images: Arc::new(BTreeSet::new()),
            lightmaps: Default::default(),
            world_instance_id: 1,
            probe_bake_epoch: 0,
            probe_bakes: Default::default(),
            environment_fade: None,
            mirrors: vec![],
        };
        let plan = IblPlan::build(&frame, frame_world_signature(&frame));
        let main_tid = std::thread::current().id();

        // 1. Failing IBL core build latches `core_build_error` and does NOT retry in a loop.
        let fail_core_job = Job::spawn("ibl_build", "fail core", BUILD_TIMEOUT, {
            let dev = device.clone();
            let sampler = ibl.sampler.clone();
            move |p| build_ibl_worker_with_source(&dev, &sampler, "fn bad_ibl( -> ???", p)
        })
        .unwrap();
        ibl.build_job = Some(IblBuildJob {
            job: fail_core_job,
            bake_epoch: 0,
        });
        assert!(!ibl.step_prepare(&device, &plan, true));
        assert!(!ibl.allocated);
        assert!(ibl.core_build_error.is_some());
        let obs = ibl
            .observation()
            .expect("failed IBL core build must be observable");
        assert_eq!(obs["pipeline_builds"].as_u64(), Some(1));
        assert!(obs["worker_ms"].as_f64().is_some_and(|ms| ms > 0.0));
        assert!(obs["build_error"]
            .as_str()
            .is_some_and(|e| e.contains("core pipeline allocation failed")));
        assert!(matches!(ibl.build_status(), Some((_, true))));
        let spawns_after_fail = ibl.build_spawns;
        assert!(!ibl.step_prepare(&device, &plan, false));
        assert_eq!(
            ibl.build_spawns, spawns_after_fail,
            "latched core failure must not respawn retry workers"
        );
        assert!(ibl.build_job.is_none());

        // 2. Blocking error ALWAYS wins over secondary build progress in `build_status()`.
        let (prog_tx, prog_rx) = std::sync::mpsc::channel::<()>();
        let bg_job = Job::spawn("ibl_build", "bg progress", BUILD_TIMEOUT, move |_| {
            let _ = prog_rx.recv();
            BuiltIbl {
                ibl_core: None,
                failed_core: false,
                error: None,
                ms: 1.0,
                _test_drop_hook: None,
                _live_guard: None,
            }
        })
        .unwrap();
        ibl.build_job = Some(IblBuildJob {
            job: bg_job,
            bake_epoch: 0,
        });
        assert!(
            matches!(ibl.build_status(), Some((ref s, true)) if s.contains("core pipeline allocation failed")),
            "blocking core error must never be hidden by build progress"
        );
        let _ = prog_tx.send(());
        let _ = ibl.step_prepare(&device, &plan, true);

        // 3. Advancing `bake_epoch` (`render.bake_probes`) clears `core_build_error` so a retry
        //    can proceed, and removing all probes clears stale core errors too.
        let empty_frame = RenderFrame {
            probes: vec![],
            ..frame
        };
        let empty_plan = IblPlan::build(&empty_frame, frame_world_signature(&empty_frame));
        assert!(!ibl.step_prepare(&device, &empty_plan, false));
        assert!(ibl.core_build_error.is_none());
        assert!(ibl.build_status().is_none());

        // 4. Deterministic GPU cleanup drop-order regression (Case 5a):
        //    Worker returns a `BuiltIbl` whose `_test_drop_hook` (placed immediately before
        //    `_live_guard`, alongside `ibl_core`) pauses mid-destructor AFTER the worker closure
        //    has returned AND after `reset_if_active` detached the receiver. Moving `_live_guard`
        //    ahead of `ibl_core` would drop the counter to 0 here and fail!
        let (gate_tx, gate_rx) = std::sync::mpsc::channel::<()>();
        let (drop_entered_tx, drop_entered_rx) =
            std::sync::mpsc::channel::<std::thread::ThreadId>();
        let (release_drop_tx, release_drop_rx) = std::sync::mpsc::channel::<()>();
        ibl.live_build_workers
            .fetch_add(1, std::sync::atomic::Ordering::AcqRel);
        let guard5 = LiveWorkerGuard(Arc::clone(&ibl.live_build_workers));
        let stale_job = Job::spawn("ibl_build", "stale epoch", BUILD_TIMEOUT, move |_p| {
            let _ = gate_rx.recv();
            BuiltIbl {
                ibl_core: None,
                failed_core: true,
                error: Some("stale epoch failure".into()),
                ms: 1.0,
                _test_drop_hook: Some(crate::jobs::DropHook::new(move || {
                    let _ = drop_entered_tx.send(std::thread::current().id());
                    let _ = release_drop_rx.recv();
                })),
                _live_guard: Some(guard5),
            }
        })
        .unwrap();
        ibl.build_job = Some(IblBuildJob {
            job: stale_job,
            bake_epoch: 0,
        });
        ibl.poll_images(1);
        assert!(ibl.build_job.is_some());
        assert!(
            matches!(ibl.build_status(), Some((ref s, false)) if s.starts_with("IBL pipelines"))
        );
        ibl.reset_if_active(&queue);
        let _ = gate_tx.send(());
        let drop_tid = drop_entered_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("detached BuiltIbl destructor must run");
        assert_ne!(
            drop_tid, main_tid,
            "detached BuiltIbl GPU cleanup must run off the render thread"
        );
        assert_eq!(
            ibl.live_build_workers
                .load(std::sync::atomic::Ordering::Acquire),
            1,
            "_live_guard must remain held until GPU payload fields finish dropping"
        );
        let spawns_while_dropping = ibl.build_spawns;
        assert!(!ibl.step_prepare(&device, &plan, false));
        assert_eq!(
            ibl.build_spawns, spawns_while_dropping,
            "detached worker still dropping GPU resources must block overlapping replacement spawns"
        );
        assert!(ibl.build_job.is_none());
        let _ = release_drop_tx.send(());
        let wait_exit = Instant::now() + Duration::from_secs(5);
        while ibl
            .live_build_workers
            .load(std::sync::atomic::Ordering::Acquire)
            > 0
        {
            assert!(Instant::now() < wait_exit, "gated worker failed to exit");
            std::thread::sleep(Duration::from_millis(1));
        }

        // 5. Deterministic queued-result off-thread drop (Case 5b):
        //    Wait until `queued_job.is_worker_finished()` is TRUE without polling the receiver,
        //    proving the worker thread has ALREADY pushed `BuiltIbl` into the channel and exited;
        //    then call `reset_if_active` on the render thread and assert the destructor ran on the
        //    exact `"axiom-gpu-drop"` background reaper thread!
        let (queued_drop_tx, queued_drop_rx) =
            std::sync::mpsc::channel::<(std::thread::ThreadId, String)>();
        let queued_job = Job::spawn("ibl_build", "already queued", BUILD_TIMEOUT, move |_p| {
            BuiltIbl {
                ibl_core: None,
                failed_core: false,
                error: None,
                ms: 1.0,
                _test_drop_hook: Some(crate::jobs::DropHook::new(move || {
                    let _ = queued_drop_tx.send((
                        std::thread::current().id(),
                        std::thread::current().name().unwrap_or("").to_owned(),
                    ));
                })),
                _live_guard: None,
            }
        })
        .unwrap();
        let wait_queued = Instant::now() + Duration::from_secs(5);
        while !queued_job.is_worker_finished() {
            assert!(Instant::now() < wait_queued, "queued worker did not finish");
            std::thread::sleep(Duration::from_millis(1));
        }
        ibl.build_job = Some(IblBuildJob {
            job: queued_job,
            bake_epoch: 1,
        });
        ibl.reset_if_active(&queue);
        let (queued_drop_tid, queued_drop_name) = queued_drop_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("queued BuiltIbl must drop on reaper thread");
        assert_ne!(
            queued_drop_tid, main_tid,
            "reset_if_active must never drop a queued GPU BuiltIbl on the render thread"
        );
        assert_eq!(
            queued_drop_name, "axiom-gpu-drop",
            "queued BuiltIbl must drop specifically on the background reaper thread"
        );

        // 6. Headless `sync_wait` timeout on a gated worker detaches, latches `core_build_error`,
        //    and once exited the timeout latch ITSELF prevents any replacement spawn!
        let (to_tx, to_rx) = std::sync::mpsc::channel::<()>();
        ibl.live_build_workers
            .fetch_add(1, std::sync::atomic::Ordering::AcqRel);
        let guard6 = LiveWorkerGuard(Arc::clone(&ibl.live_build_workers));
        let slow_job = Job::spawn("ibl_build", "slow sync_wait", BUILD_TIMEOUT, move |_p| {
            let _ = to_rx.recv();
            BuiltIbl {
                ibl_core: None,
                failed_core: false,
                error: None,
                ms: 50.0,
                _test_drop_hook: None,
                _live_guard: Some(guard6),
            }
        })
        .unwrap();
        ibl.build_job = Some(IblBuildJob {
            job: slow_job,
            bake_epoch: 1,
        });
        assert!(!ibl.step_prepare_with_timeout(&device, &plan, Some(Duration::from_millis(20))));
        assert!(ibl.build_job.is_none());
        assert!(
            ibl.core_build_error
                .as_ref()
                .is_some_and(|(_, e)| e.contains("timed out")),
            "sync_wait expiry must latch core timeout error"
        );
        let _ = to_tx.send(());
        let wait_exit6 = Instant::now() + Duration::from_secs(5);
        while ibl
            .live_build_workers
            .load(std::sync::atomic::Ordering::Acquire)
            > 0
        {
            assert!(
                Instant::now() < wait_exit6,
                "timed-out worker failed to exit"
            );
            std::thread::sleep(Duration::from_millis(1));
        }
        let spawns_before_retry = ibl.build_spawns;
        assert!(!ibl.step_prepare_with_timeout(&device, &plan, Some(Duration::from_millis(20))));
        assert_eq!(
            ibl.build_spawns, spawns_before_retry,
            "latched timeout error must prevent spawning a replacement worker"
        );
        assert!(ibl.build_job.is_none());

        // 7. A 100%-complete `ibl_core` build finishing just past its job watchdog (inside
        //    `STOP_GRACE`) MUST be received in ONE bounded wait using the production
        //    `timeout + STOP_GRACE + 250ms` budget (mirroring `HEADLESS_WAIT`), install `ibl_core`,
        //    clear `core_build_error`, and pass `validate_headless_frame`!
        ibl.core_build_error = None;
        let real_core =
            allocate_ibl_core_with_source(&device, &ibl.sampler, include_str!("ibl_bake.wgsl"));
        let job_timeout = Duration::from_millis(20);
        let single_headless_wait =
            job_timeout + crate::jobs::STOP_GRACE + Duration::from_millis(250);
        let saw_cancelled = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let saw_cancelled_worker = Arc::clone(&saw_cancelled);
        let late_complete_job = Job::spawn(
            "ibl_build",
            "complete past timeout",
            job_timeout,
            move |p| {
                let start = Instant::now();
                while !p.cancelled() && start.elapsed() < Duration::from_secs(2) {
                    std::thread::sleep(Duration::from_millis(2));
                }
                if !p.cancelled() {
                    return BuiltIbl {
                        ibl_core: None,
                        failed_core: true,
                        error: Some("watchdog never signalled cancellation at job_timeout".into()),
                        ms: start.elapsed().as_secs_f64() * 1000.0,
                        _test_drop_hook: None,
                        _live_guard: None,
                    };
                }
                saw_cancelled_worker.store(true, std::sync::atomic::Ordering::Release);
                BuiltIbl {
                    ibl_core: Some(real_core),
                    failed_core: false,
                    error: None,
                    ms: start.elapsed().as_secs_f64() * 1000.0,
                    _test_drop_hook: None,
                    _live_guard: None,
                }
            },
        )
        .unwrap();
        ibl.build_job = Some(IblBuildJob {
            job: late_complete_job,
            bake_epoch: 1,
        });
        let spawns_before_late = ibl.build_spawns;
        assert!(
            ibl.step_prepare_with_timeout(&device, &plan, Some(single_headless_wait)),
            "single production headless wait must install complete ibl_core finishing inside STOP_GRACE"
        );
        assert!(
            saw_cancelled.load(std::sync::atomic::Ordering::Acquire),
            "watchdog must signal progress.cancelled() at job_timeout before late completion"
        );
        assert!(ibl.allocated);
        assert_eq!(ibl.build_spawns, spawns_before_late);
        assert!(ibl.core_build_error.is_none());
        let prep_ready = ibl.prepare_frame(&plan, true, true);
        let screenshot_frame = RenderFrame {
            probes: plan.probes.clone(),
            ..empty_frame
        };
        let validation = ibl.validate_headless_frame(&screenshot_frame, &plan, &prep_ready, true);
        assert!(
            validation.is_none(),
            "screenshot validation must pass once complete ibl_core installed: {validation:?}"
        );

        // `reset_if_active` clears everything cleanly too.
        ibl.reset_if_active(&queue);
        assert!(ibl.core_build_error.is_none());
    }

    #[test]
    fn image_decode_cap_counts_detached_decoders_across_bake_epochs() {
        let instance = wgpu::Instance::new(&wgpu::InstanceDescriptor {
            backends: wgpu::Backends::PRIMARY,
            ..Default::default()
        });
        let Some(adapter) = pollster::block_on(instance.request_adapter(&Default::default()))
        else {
            return;
        };
        let Ok((device, _queue)) =
            pollster::block_on(adapter.request_device(&Default::default(), None))
        else {
            return;
        };
        let mut ibl = IblGpu::new(&device);
        let root = std::env::temp_dir();
        let path = root
            .join("axiom_ibl_decode_cap_missing.hdr")
            .to_string_lossy()
            .into_owned();
        axiom_core::record_verified_env_path(path.clone(), root);
        // Fill every slot with real pending decoders that are stuck inside a load (they ignore
        // cancellation), spawned exactly like `resolve_image` does.
        let mut release = Vec::new();
        for i in 0..MAX_CONCURRENT_IMAGE_JOBS {
            let (go_tx, go_rx) = std::sync::mpsc::channel::<()>();
            release.push(go_tx);
            let guard = ibl.image_worker_guard();
            let job = Job::spawn_guarded(
                "ibl_image",
                format!("stuck_{i}"),
                IMAGE_LOAD_TIMEOUT,
                guard,
                move |_| -> Result<Arc<EquirectImage>> {
                    let _ = go_rx.recv_timeout(IMAGE_LOAD_TIMEOUT);
                    Err(anyhow::anyhow!("stub decoder"))
                },
            )
            .unwrap();
            ibl.pending_images
                .insert(format!("stuck_{i}"), (job, current_publish_token()));
        }
        // A `render.bake_probes` epoch detaches them (the per-instance part of `poll_images`;
        // the process-wide cache clear is skipped so parallel tests keep their images).
        ibl.begin_bake_epoch(1);
        assert!(ibl.pending_images.is_empty());
        assert_eq!(
            ibl.live_image_workers(),
            MAX_CONCURRENT_IMAGE_JOBS,
            "the bake epoch must not release the slots of detached decoders that still run"
        );
        assert!(matches!(
            ibl.resolve_image(&path, false),
            ImageState::Pending
        ));
        assert!(
            ibl.pending_images.is_empty(),
            "a new bake epoch must not start decoders while detached ones hold every slot"
        );
        // One detached decoder finishes: exactly one new decoder may start.
        release.pop().unwrap().send(()).unwrap();
        let deadline = Instant::now() + IMAGE_LOAD_TIMEOUT;
        while ibl.live_image_workers() > MAX_CONCURRENT_IMAGE_JOBS - 1 {
            assert!(Instant::now() < deadline, "detached decoder kept its slot");
            std::thread::sleep(Duration::from_millis(2));
        }
        assert_eq!(
            ibl.live_image_workers(),
            MAX_CONCURRENT_IMAGE_JOBS - 1,
            "exactly the finished decoder's slot is released"
        );
        assert!(matches!(
            ibl.resolve_image(&path, false),
            ImageState::Pending
        ));
        assert_eq!(ibl.pending_images.len(), 1);
        assert!(ibl.live_image_workers() <= MAX_CONCURRENT_IMAGE_JOBS);
        for go in release {
            let _ = go.send(());
        }
        // Every thread exit (stubs, and the missing file failing fast) releases its slot.
        while ibl.live_image_workers() != 0 {
            assert!(
                Instant::now() < deadline,
                "decode workers never released their slots"
            );
            std::thread::sleep(Duration::from_millis(2));
        }
        axiom_core::forget_verified_env_path(&path);
    }

    #[test]
    fn prewarm_waits_for_a_detached_worker_to_exit_before_starting_another() {
        // A timed-out prewarm worker was detached but is still inside one image load.
        let live = Arc::new(std::sync::atomic::AtomicUsize::new(1));
        let mut state = PrewarmState {
            job: None,
            remaining: None,
            queued: BTreeSet::from(["axiom_prewarm_cap_unverified.hdr".to_string()]),
            live: Some(Arc::clone(&live)),
        };
        poll_prewarm_locked(&mut state);
        assert!(
            state.job.is_none(),
            "no second prewarm worker while one is live"
        );
        assert_eq!(state.queued.len(), 1);
        // The detached worker exits: the queued batch starts on exactly one new worker.
        live.store(0, std::sync::atomic::Ordering::Release);
        poll_prewarm_locked(&mut state);
        assert!(state.job.is_some());
        assert!(state.queued.is_empty());
        let deadline = Instant::now() + IMAGE_LOAD_TIMEOUT;
        while state.job.is_some() || live.load(std::sync::atomic::Ordering::Acquire) != 0 {
            assert!(Instant::now() < deadline, "prewarm worker never exited");
            poll_prewarm_locked(&mut state);
            std::thread::sleep(Duration::from_millis(2));
        }
    }
}
