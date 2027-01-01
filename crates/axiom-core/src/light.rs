//! Authored lights (`render.light`) and the ambient environment (`render.environment`).
//!
//! The model follows Blender / Unity light types: directional, point, spot and area.
//! Directions come from the entity transform: a light shines along its local -Z axis, the
//! same convention as `render.camera`. Area lights are an APPROXIMATION (a representative
//! point on the rectangle or disk closest to the shaded point); they are not LTC-accurate.
use anyhow::{bail, ensure, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

/// Lights that can be authored per world. Local = point + spot + area; the GPU packs up to
/// `MAX_LOCAL_LIGHTS` (32) frustum-culled, priority-sorted local lights per frame.
pub const MAX_DIRECTIONAL_LIGHTS: usize = 4;
pub const MAX_LOCAL_LIGHTS: usize = 32;
/// Authored local lights allowed per active scene (+ unscoped lights); runtime frustum-culls
/// and priority-sorts into the GPU slots and surfaces `lights.dropped`. Lamps that are off count.
pub const MAX_AUTHORED_LOCAL_LIGHTS: usize = 512;
/// Total authored local lights allowed across all scenes (active + inactive) in a world.
pub const MAX_WORLD_LOCAL_LIGHTS: usize = 1024;
/// Spot / point lights with `shadows: true` per world (each spot = one depth pass, each point
/// = six cube-face passes).
pub const MAX_SPOT_SHADOWS: usize = 2;
pub const MAX_POINT_SHADOWS: usize = 1;
/// Active GPU reflection probe slots per frame (plus 1 dedicated slot for global sky IBL).
pub const MAX_REFLECTION_PROBES: usize = 8;
/// Total authored `render.reflection_probe` entities allowed per world, in all its scenes.
pub const MAX_AUTHORED_REFLECTION_PROBES: usize = 256;
/// Reflection probe cubemap face resolution, specular GGX mip levels, irradiance cubemap size,
/// and split-sum BRDF LUT resolution (texels per side).
pub const IBL_CUBEMAP_RES: u32 = 128;
pub const IBL_PREFILTER_MIPS: u32 = 5;
pub const IBL_IRRADIANCE_RES: u32 = 16;
pub const IBL_BRDF_RES: u32 = 128;
/// Shadow map size of a spot light and of each point light cube face (texels per side).
pub const SPOT_SHADOW_RESOLUTION: u32 = 1024;
pub const POINT_SHADOW_RESOLUTION: u32 = 512;
/// Widest spot cone that may cast shadows (one perspective map).
pub const MAX_SHADOW_SPOT_DEGREES: f32 = 160.0;
/// Legacy hard-coded sun, used when a world authors no directional light.
pub const DEFAULT_SUN_TOWARD: [f32; 3] = [-0.45, 0.85, 0.35];
pub const DEFAULT_SUN_COLOR: [f32; 3] = [1.12, 1.0, 0.82];
/// Legacy two-colour hemisphere ambient (ground at n.y = -1, sky at n.y = +1).
pub const DEFAULT_AMBIENT_GROUND: [f32; 3] = [0.11, 0.16, 0.19];
pub const DEFAULT_AMBIENT_SKY: [f32; 3] = [0.37, 0.48, 0.53];
/// Legacy exponential-squared fog: `1 - exp(-d² * DEFAULT_FOG_K)`.
pub const DEFAULT_FOG_COLOR: [f32; 3] = [0.055, 0.09, 0.12];
pub const DEFAULT_FOG_K: f32 = 0.00012;

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum LightKind {
    Directional,
    Point,
    Spot,
    Area,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct SpotCone {
    /// Full cone angle (like Unity's inner spot angle) where falloff starts.
    pub inner_degrees: f32,
    /// Full cone angle (Unity spotAngle, Blender spot_size) where light reaches zero.
    pub outer_degrees: f32,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AreaShape {
    Rect,
    Disk,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct AreaLight {
    pub shape: AreaShape,
    /// Rect: [width, height] along local X and Y. Disk: [diameter, diameter].
    pub size: [f32; 2],
}

/// A box the light stays in: outside of it, it lights nothing.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct LightClip {
    /// Half its size along the local axes of the entity.
    pub half: [f32; 3],
    /// Its middle from the light, along the same axes.
    #[serde(default)]
    pub offset: [f32; 3],
}

fn white() -> [f32; 3] {
    [1.0; 3]
}
fn one() -> f32 {
    1.0
}
fn yes() -> bool {
    true
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct RenderLight {
    pub kind: LightKind,
    #[serde(default = "white")]
    pub color: [f32; 3],
    #[serde(default = "one")]
    pub intensity: f32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub range: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spot: Option<SpotCone>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub area: Option<AreaLight>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_radius: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clip: Option<LightClip>,
    #[serde(default)]
    pub shadows: bool,
    #[serde(default = "yes")]
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub specular: Option<f32>,
}

impl RenderLight {
    pub fn directional(color: [f32; 3], intensity: f32, shadows: bool) -> Self {
        Self {
            kind: LightKind::Directional,
            color,
            intensity,
            range: None,
            spot: None,
            area: None,
            source_radius: None,
            clip: None,
            shadows,
            enabled: true,
            specular: None,
        }
    }
    pub fn validate(&self) -> Result<()> {
        ensure!(
            self.color
                .iter()
                .all(|c| c.is_finite() && (0.0..=1.0).contains(c)),
            "color must be rgb in 0..1"
        );
        ensure!(
            self.intensity.is_finite() && (0.0..=100.0).contains(&self.intensity),
            "intensity must be 0..100"
        );
        let local = self.kind != LightKind::Directional;
        match (local, self.range) {
            (true, Some(r)) => ensure!(
                r.is_finite() && (0.01..=500.0).contains(&r),
                "range must be 0.01..500 meters"
            ),
            (true, None) => bail!("{:?} light requires range (meters)", self.kind),
            (false, Some(_)) => bail!("directional light has no range"),
            (false, None) => {}
        }
        match (self.kind, &self.spot) {
            (LightKind::Spot, Some(s)) => ensure!(
                s.inner_degrees.is_finite()
                    && s.outer_degrees.is_finite()
                    && (1.0..=179.0).contains(&s.outer_degrees)
                    && (0.0..=s.outer_degrees).contains(&s.inner_degrees),
                "spot requires 0 <= inner_degrees <= outer_degrees, outer_degrees 1..179 (full cone angles)"
            ),
            (LightKind::Spot, None) => {
                bail!("spot light requires spot {{inner_degrees, outer_degrees}}")
            }
            (_, Some(_)) => bail!("spot settings are only valid on kind spot"),
            _ => {}
        }
        match (self.kind, &self.area) {
            (LightKind::Area, Some(a)) => {
                ensure!(
                    a.size
                        .iter()
                        .all(|s| s.is_finite() && (0.01..=100.0).contains(s)),
                    "area size must be 0.01..100 meters"
                );
                ensure!(
                    a.shape == AreaShape::Rect || a.size[0] == a.size[1],
                    "disk area light requires size [diameter, diameter]"
                );
            }
            (LightKind::Area, None) => {
                bail!("area light requires area {{shape: rect|disk, size: [w, h]}}")
            }
            (_, Some(_)) => bail!("area settings are only valid on kind area"),
            _ => {}
        }
        if let Some(r) = self.source_radius {
            ensure!(
                matches!(self.kind, LightKind::Point | LightKind::Spot),
                "source_radius is only valid on point and spot lights"
            );
            ensure!(
                r.is_finite() && r >= 0.0 && r <= self.range.unwrap_or(0.0),
                "source_radius must be 0..range"
            );
        }
        if let Some(amount) = self.specular {
            ensure!(local, "directional light always has highlights");
            ensure!((0.0..=1.0).contains(&amount), "specular must be 0..1");
        }
        if let Some(clip) = self.clip {
            ensure!(local, "directional light has no clip box");
            ensure!(
                clip.half.iter().all(|v| (0.01..=500.0).contains(v)),
                "clip half must be 0.01..500 meters"
            );
            ensure!(
                clip.offset.iter().all(|v| (-500.0..=500.0).contains(v)),
                "clip offset must be -500..500 meters"
            );
        }
        if self.shadows {
            match (self.kind, self.spot) {
                (LightKind::Spot, Some(s)) => ensure!(
                    s.outer_degrees <= MAX_SHADOW_SPOT_DEGREES,
                    "spot light shadows require outer_degrees <= {MAX_SHADOW_SPOT_DEGREES}"
                ),
                (LightKind::Area, _) => bail!("area light shadows not supported yet"),
                _ => {}
            }
        }
        Ok(())
    }
}

/// Schema hints shown by `discover`/`schema render.light` and the inspector form.
pub fn light_schema() -> Value {
    json!({
        "kind": "directional | point | spot | area (shines along the entity's local -Z, like render.camera)",
        "color": "rgb[3] 0..1, default [1,1,1]",
        "intensity": "0..100, default 1",
        "range": "meters 0.01..500; required for point/spot/area, rejected on directional",
        "spot": "kind spot only: {inner_degrees, outer_degrees} full cone angles, 0 <= inner <= outer, outer 1..179; smooth falloff between them",
        "area": "kind area only: {shape: rect|disk, size: [w,h] meters 0.01..100; disk = [d,d]}. APPROXIMATE: lit from the point on the shape closest to the surface (not LTC-accurate), one-sided along -Z",
        "source_radius": "optional, point/spot only, 0..range: softens the light terminator (approximate sphere light)",
        "clip": "optional, point/spot/area only: {half: [x,y,z], offset?: [x,y,z]} meters along the entity's local axes, a box outside of which the light has no effect, so that it does not shine through the walls of its room. Let it reach a few cm into the walls",
        "specular": "optional, point/spot/area only, 0..1, default 0: how strong its highlight on glossy surfaces is (meshes with a PBR material or render.surface, in worlds with a directional light or render.environment). Costs GPU time for each pixel the light reaches",
        "shadows": format!("bool, default false. Directional: the first enabled directional light casts the shadow map, others are unshadowed. Spot: one {SPOT_SHADOW_RESOLUTION}^2 perspective map (outer_degrees <= {MAX_SHADOW_SPOT_DEGREES}). Point: cube map, six {POINT_SHADOW_RESOLUTION}^2 faces. Area shadows are not supported (rejected)"),
        "enabled": "bool, default true",
        "budget": format!("{MAX_DIRECTIONAL_LIGHTS} directional and {MAX_AUTHORED_LOCAL_LIGHTS} point/spot/area in the active scenes, also those that are off; {MAX_WORLD_LOCAL_LIGHTS} point/spot/area in all scenes. Each frame draws up to {MAX_LOCAL_LIGHTS} of those in view, VFX lights included: shadow casters first, then the strongest at the camera; shadows: true on at most {MAX_SPOT_SHADOWS} spot and {MAX_POINT_SHADOWS} point lights")
    })
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(tag = "mode", rename_all = "snake_case", deny_unknown_fields)]
pub enum Ambient {
    Color {
        color: [f32; 3],
        #[serde(default = "one")]
        intensity: f32,
    },
    /// Unity "Trilight": sky (normal up), equator (horizontal) and ground (normal down).
    Gradient {
        sky: [f32; 3],
        equator: [f32; 3],
        ground: [f32; 3],
        #[serde(default = "one")]
        intensity: f32,
    },
    /// Sky light: the trilight is the irradiance of the authored `sky` (without the sun disk)
    /// for normals up, horizontal and down. Requires `sky`.
    Sky {
        #[serde(default = "one")]
        intensity: f32,
    },
}

fn default_sun_size() -> f32 {
    1.5
}
fn default_sky_ground() -> [f32; 3] {
    [0.22, 0.2, 0.18]
}

/// Background sky (also the source of `ambient: sky` and of surface reflections).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(tag = "mode", rename_all = "snake_case", deny_unknown_fields)]
pub enum Sky {
    /// View-dependent gradient: horizon → zenith above the horizon (`pow(up, exponent)`),
    /// horizon → ground just below it (ground reached about 10° down).
    Gradient {
        zenith_color: [f32; 3],
        horizon_color: [f32; 3],
        ground_color: [f32; 3],
        #[serde(default = "one")]
        exponent: f32,
        #[serde(default = "one")]
        intensity: f32,
    },
    /// Analytic daylight sky lit by the first enabled directional light (else the default
    /// sun): colours follow the sun elevation (day, sunset, night), haze around the sun and a
    /// sun disk. An approximation, not a physical scattering solve.
    Procedural {
        #[serde(default = "default_sun_size")]
        sun_size_degrees: f32,
        #[serde(default = "one")]
        atmosphere: f32,
        #[serde(default = "default_sky_ground")]
        ground_color: [f32; 3],
        #[serde(default = "one")]
        exposure: f32,
    },
    /// Equirectangular HDRI (`.hdr` Radiance RGBE) or `.png` skybox and global IBL source.
    Equirectangular {
        /// Package-relative path to an `.hdr` or `.png` equirectangular environment image.
        path: String,
        #[serde(default = "one")]
        intensity: f32,
        #[serde(default)]
        rotation_degrees: f32,
    },
}

/// Maximum accepted file size for `.hdr` / `.png` equirectangular environment images (32 MiB).
pub const MAX_ENV_IMAGE_BYTES: u64 = 32 * 1024 * 1024;

/// Maps each verified canonical environment image path to its verified canonical package root
/// using an O(1) hash map so warm allowlist lookups never scale with authorized path count.
static VERIFIED_ENV_PATHS: std::sync::OnceLock<
    std::sync::Mutex<std::collections::HashMap<String, std::path::PathBuf>>,
> = std::sync::OnceLock::new();

fn verified_env_map(
) -> &'static std::sync::Mutex<std::collections::HashMap<String, std::path::PathBuf>> {
    VERIFIED_ENV_PATHS.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

std::thread_local! {
    /// Stack of active transactional staging buffers for `ContentPackage::load`.
    /// While non-empty on the current thread, `record_verified_env_path` appends to the top frame
    /// instead of publishing directly to `VERIFIED_ENV_PATHS`; only `EnvPathStagingGuard::commit`
    /// publishes atomically after the entire parent+dependency load and `world.compile` succeed.
    static STAGED_ENV_PATHS: std::cell::RefCell<Vec<Vec<(String, std::path::PathBuf)>>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

/// Transactional RAII guard staging `record_verified_env_path` calls during [`crate::ContentPackage::load`].
/// Dropping without calling [`Self::commit`] discards all staged paths (including any resolved
/// child dependency paths) without mutating `VERIFIED_ENV_PATHS` or revoking live paths.
pub(crate) struct EnvPathStagingGuard {
    committed: bool,
}

impl EnvPathStagingGuard {
    pub(crate) fn begin() -> Self {
        STAGED_ENV_PATHS.with(|stack| stack.borrow_mut().push(Vec::new()));
        Self { committed: false }
    }

    pub(crate) fn commit(mut self) {
        self.committed = true;
        let staged = STAGED_ENV_PATHS.with(|stack| stack.borrow_mut().pop().unwrap_or_default());
        if staged.is_empty() {
            return;
        }
        let nested = STAGED_ENV_PATHS.with(|stack| {
            let mut s = stack.borrow_mut();
            if let Some(parent) = s.last_mut() {
                parent.extend(staged.iter().cloned());
                true
            } else {
                false
            }
        });
        if !nested {
            if let Ok(mut map) = verified_env_map().lock() {
                for (path, root) in staged {
                    map.insert(path, root);
                }
            }
        }
    }
}

impl Drop for EnvPathStagingGuard {
    fn drop(&mut self) {
        if !self.committed {
            STAGED_ENV_PATHS.with(|stack| {
                let _ = stack.borrow_mut().pop();
            });
        }
    }
}

/// Records a canonical environment image path verified inside `canonical_root` (staged
/// transactionally when invoked inside [`crate::ContentPackage::load`]).
pub fn record_verified_env_path(canonical_path: String, canonical_root: std::path::PathBuf) {
    let staged = STAGED_ENV_PATHS.with(|stack| {
        let mut s = stack.borrow_mut();
        if let Some(frame) = s.last_mut() {
            frame.push((canonical_path.clone(), canonical_root.clone()));
            true
        } else {
            false
        }
    });
    if !staged {
        if let Ok(mut map) = verified_env_map().lock() {
            map.insert(canonical_path, canonical_root);
        }
    }
}

/// Removes a path from the in-memory provenance table (e.g. cold-process reopen tests).
pub fn forget_verified_env_path(path: &str) {
    if let Ok(mut map) = verified_env_map().lock() {
        map.remove(path);
    }
}

/// Pure in-memory O(1) lookup returning the verified canonical package root for `path` (zero disk I/O).
pub fn verified_env_root(path: &str) -> Option<std::path::PathBuf> {
    verified_env_map()
        .lock()
        .ok()
        .and_then(|map| map.get(path).cloned())
}

/// Pure in-memory O(1) provenance check (zero disk I/O, zero `PathBuf` clone; safe on frame thread).
pub fn is_verified_env_path(path: &str) -> bool {
    verified_env_map()
        .lock()
        .ok()
        .is_some_and(|map| map.contains_key(path))
}

/// Validates a package-relative or resolved `.hdr` / `.png` environment image path.
pub fn validate_env_image_path(path: &str, field: &str) -> Result<()> {
    ensure!(
        !path.is_empty() && path.len() <= 1024,
        "{field} path must be 1..1024 bytes"
    );
    let p = std::path::Path::new(path);
    ensure!(
        !p.components()
            .any(|c| matches!(c, std::path::Component::ParentDir)),
        "{field} path cannot contain '..'"
    );
    let ext = p
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    ensure!(
        matches!(ext.as_str(), "hdr" | "png"),
        "{field} image must be .hdr (Radiance RGBE) or .png (got '{path}')"
    );
    Ok(())
}

/// Collects every declared `.hdr`/`.png` environment image `(json_pointer, path)` from `world`
/// (`render.environment`, `render.lightmaps`, per-scene environments, prefabs, and entities).
pub fn collect_world_env_paths_with_ptrs(world: &crate::World) -> Vec<(String, String)> {
    let mut out = Vec::new();
    if let Some(env_val) = world.resources.get("render.environment") {
        if let Some(p) = env_val.pointer("/sky/path").and_then(|v| v.as_str()) {
            out.push(("/resources/render.environment/sky/path".into(), p.into()));
        }
    }
    if let Some(maps) = world
        .resources
        .get(crate::lightmap::LIGHTMAPS)
        .and_then(|v| v.get("maps"))
        .and_then(|v| v.as_object())
    {
        for (id, map) in maps {
            if let Some(p) = map.get("path").and_then(|v| v.as_str()) {
                out.push((
                    format!(
                        "/resources/{}/maps/{}/path",
                        crate::lightmap::LIGHTMAPS,
                        crate::local::escape(id)
                    ),
                    p.into(),
                ));
            }
        }
    }
    for scene in &world.scenes {
        if let Some(env) = &scene.environment {
            if let Some(Sky::Equirectangular { path, .. }) = &env.sky {
                out.push((
                    format!(
                        "/scenes/{}/environment/sky/path",
                        crate::local::escape(&scene.id)
                    ),
                    path.clone(),
                ));
            }
        }
    }
    for (prefab_id, prefab) in &world.prefabs {
        if let Some(p) = prefab
            .components
            .get("render.reflection_probe")
            .and_then(|v| v.pointer("/source/path"))
            .and_then(|v| v.as_str())
        {
            out.push((
                format!(
                    "/prefabs/{}/components/render.reflection_probe/source/path",
                    crate::local::escape(prefab_id)
                ),
                p.into(),
            ));
        }
    }
    for entity in &world.entities {
        if let Some(p) = entity
            .components
            .get("render.reflection_probe")
            .and_then(|v| v.pointer("/source/path"))
            .and_then(|v| v.as_str())
        {
            out.push((
                format!(
                    "/entities/@{}/components/render.reflection_probe/source/path",
                    crate::local::escape(&entity.id)
                ),
                p.into(),
            ));
        }
    }
    out
}

/// Verifies that every directory component from `canon_root` down to `file_path`'s parent is a
/// real directory (not a symlink/junction).
pub fn verify_no_symlink_components(
    canon_root: &std::path::Path,
    file_path: &std::path::Path,
) -> bool {
    let mut cur = file_path.parent();
    while let Some(dir) = cur {
        let Ok(sm) = std::fs::symlink_metadata(dir) else {
            return false;
        };
        if !sm.file_type().is_dir() {
            return false;
        }
        if dir == canon_root {
            return true;
        }
        cur = dir.parent();
    }
    false
}

/// Queries the OS kernel directly for the canonical path of an ALREADY-OPENED file handle
/// (`GetFinalPathNameByHandleW` on Windows), defeating transient parent-junction TOCTOU redirects.
#[cfg(windows)]
fn verify_opened_handle_identity(
    file: &std::fs::File,
    _meta: &std::fs::Metadata,
    _post_sym: &std::fs::Metadata,
    live_canon: &std::path::Path,
    canon_root: &std::path::Path,
) -> Result<()> {
    use std::os::windows::ffi::OsStringExt;
    use std::os::windows::io::AsRawHandle;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetFinalPathNameByHandleW(
            h_file: *mut std::ffi::c_void,
            lpsz_file_path: *mut u16,
            cch_file_path: u32,
            dw_flags: u32,
        ) -> u32;
    }
    let handle = file.as_raw_handle();
    let mut buf = vec![0u16; 1024];
    let handle_path = loop {
        let len =
            unsafe { GetFinalPathNameByHandleW(handle, buf.as_mut_ptr(), buf.len() as u32, 0) };
        ensure!(
            len != 0,
            "query final handle path for {}: {}",
            live_canon.display(),
            std::io::Error::last_os_error()
        );
        if (len as usize) < buf.len() {
            buf.truncate(len as usize);
            break std::path::PathBuf::from(std::ffi::OsString::from_wide(&buf));
        }
        ensure!(
            len <= 32_768,
            "final handle path exceeds 32768 UTF-16 units for {}",
            live_canon.display()
        );
        buf.resize(len as usize + 1, 0);
    };
    ensure!(
        handle_path == live_canon
            && handle_path.starts_with(canon_root)
            && verify_no_symlink_components(canon_root, &handle_path),
        "opened environment file handle {} does not match verified path {}",
        handle_path.display(),
        live_canon.display()
    );
    Ok(())
}

#[cfg(target_os = "linux")]
fn verify_opened_handle_identity(
    file: &std::fs::File,
    meta: &std::fs::Metadata,
    post_sym: &std::fs::Metadata,
    live_canon: &std::path::Path,
    canon_root: &std::path::Path,
) -> Result<()> {
    use std::os::unix::fs::MetadataExt;
    use std::os::unix::io::AsRawFd;
    ensure!(
        meta.dev() == post_sym.dev() && meta.ino() == post_sym.ino(),
        "opened environment file inode changed during open for {}",
        live_canon.display()
    );
    // `read_link("/proc/self/fd/N")` returns the raw kernel VFS dentry path directly without
    // re-resolving pathnames through the filesystem (unlike `canonicalize`/`realpath`).
    let fd_path = std::fs::read_link(format!("/proc/self/fd/{}", file.as_raw_fd()))
        .with_context(|| format!("readlink /proc/self/fd for {}", live_canon.display()))?;
    ensure!(
        fd_path == live_canon
            && fd_path.starts_with(canon_root)
            && verify_no_symlink_components(canon_root, &fd_path),
        "opened environment file descriptor {} escapes verified path {}",
        fd_path.display(),
        live_canon.display()
    );
    Ok(())
}

#[cfg(target_os = "macos")]
fn verify_opened_handle_identity(
    file: &std::fs::File,
    meta: &std::fs::Metadata,
    post_sym: &std::fs::Metadata,
    live_canon: &std::path::Path,
    canon_root: &std::path::Path,
) -> Result<()> {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::MetadataExt;
    use std::os::unix::io::AsRawFd;
    const F_GETPATH: i32 = 50;
    const MAXPATHLEN: usize = 1024;
    unsafe extern "C" {
        fn fcntl(fd: i32, cmd: i32, ...) -> i32;
    }
    ensure!(
        meta.dev() == post_sym.dev() && meta.ino() == post_sym.ino(),
        "opened environment file inode changed during open for {}",
        live_canon.display()
    );
    let mut buf = [0u8; MAXPATHLEN];
    let rc = unsafe { fcntl(file.as_raw_fd(), F_GETPATH, buf.as_mut_ptr()) };
    ensure!(
        rc != -1,
        "fcntl(F_GETPATH) failed for {}: {}",
        live_canon.display(),
        std::io::Error::last_os_error()
    );
    let nul = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    // `F_GETPATH` already returns the kernel vnode's resolved canonical path directly without
    // re-resolving pathnames through the filesystem.
    let fd_path = std::path::PathBuf::from(OsStr::from_bytes(&buf[..nul]));
    ensure!(
        fd_path == live_canon
            && fd_path.starts_with(canon_root)
            && verify_no_symlink_components(canon_root, &fd_path),
        "opened environment file descriptor {} escapes verified path {}",
        fd_path.display(),
        live_canon.display()
    );
    Ok(())
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
fn verify_opened_handle_identity(
    _file: &std::fs::File,
    _meta: &std::fs::Metadata,
    _post_sym: &std::fs::Metadata,
    live_canon: &std::path::Path,
    _canon_root: &std::path::Path,
) -> Result<()> {
    bail!(
        "kernel handle path verification is not supported on this platform for {}",
        live_canon.display()
    )
}

/// Hardened single-gate opener for every runtime, watcher, and reloader disk read of an
/// environment `.hdr`/`.png` image. Enforces:
/// 1. Path is recorded in `VERIFIED_ENV_PATHS` with a verified canonical package root.
/// 2. Zero symlink/junction components between the verified root and the file, and the final
///    file itself is a regular file (`FILE_FLAG_OPEN_REPARSE_POINT` on Windows; `O_NONBLOCK` on
///    Linux/macOS so a swapped FIFO returns immediately instead of blocking past the watchdog).
/// 3. Opened handle metadata confirms a regular file `<= MAX_ENV_IMAGE_BYTES`, and direct OS
///    kernel handle-path inspection (`GetFinalPathNameByHandleW` on Windows, `readlink` on
///    Linux `/proc/self/fd`, `fcntl(F_GETPATH)` on macOS — with zero filesystem re-resolution)
///    proves the exact opened handle resides at `live_canon` inside `canon_root`.
pub fn open_verified_env_file(
    path: &std::path::Path,
) -> Result<(std::fs::File, std::fs::Metadata)> {
    #[cfg(not(any(
        windows,
        target_os = "macos",
        all(
            target_os = "linux",
            any(
                target_arch = "x86_64",
                target_arch = "x86",
                target_arch = "aarch64",
                target_arch = "arm",
                target_arch = "riscv64",
                target_arch = "riscv32",
                target_arch = "powerpc",
                target_arch = "powerpc64",
                target_arch = "s390x",
                target_arch = "loongarch64",
                target_arch = "mips",
                target_arch = "mips64",
                target_arch = "sparc",
                target_arch = "sparc64"
            )
        )
    )))]
    {
        bail!(
            "verified environment file open is not supported on this platform for {}",
            path.display()
        );
    }
    let path_str = path.to_string_lossy();
    let canon_root = verified_env_root(path_str.as_ref()).ok_or_else(|| {
        anyhow::anyhow!(
            "environment image {} was not resolved by a content package",
            path.display()
        )
    })?;
    let pre_sym = std::fs::symlink_metadata(path)
        .with_context(|| format!("lstat environment image {}", path.display()))?;
    ensure!(
        pre_sym.file_type().is_file(),
        "environment image {} must be a regular file (symlinks rejected)",
        path.display()
    );
    let live_canon = path
        .canonicalize()
        .with_context(|| format!("canonicalize environment image {}", path.display()))?;
    ensure!(
        live_canon == path
            && live_canon.starts_with(&canon_root)
            && verify_no_symlink_components(&canon_root, &live_canon),
        "environment image {} escapes verified package root",
        path.display()
    );
    let mut opts = std::fs::OpenOptions::new();
    opts.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        // FILE_FLAG_OPEN_REPARSE_POINT (0x0020_0000): opens a swapped symlink/junction itself
        // without following it so `file.metadata()?.file_type().is_file()` rejects it immediately.
        opts.custom_flags(0x0020_0000);
    }
    #[cfg(all(
        target_os = "linux",
        any(
            target_arch = "x86_64",
            target_arch = "x86",
            target_arch = "aarch64",
            target_arch = "arm",
            target_arch = "riscv64",
            target_arch = "riscv32",
            target_arch = "powerpc",
            target_arch = "powerpc64",
            target_arch = "s390x",
            target_arch = "loongarch64"
        )
    ))]
    {
        use std::os::unix::fs::OpenOptionsExt;
        // O_NONBLOCK (0o4000 / 0x0800 per Linux asm-generic/fcntl.h): ensures a FIFO swapped in
        // after lstat returns immediately and is rejected by `meta.file_type().is_file()`.
        opts.custom_flags(0o4000);
    }
    #[cfg(all(target_os = "linux", any(target_arch = "mips", target_arch = "mips64")))]
    {
        use std::os::unix::fs::OpenOptionsExt;
        // O_NONBLOCK (0x0080) on Linux MIPS.
        opts.custom_flags(0x0080);
    }
    #[cfg(all(
        target_os = "linux",
        any(target_arch = "sparc", target_arch = "sparc64")
    ))]
    {
        use std::os::unix::fs::OpenOptionsExt;
        // O_NONBLOCK (0x4000) on Linux SPARC.
        opts.custom_flags(0x4000);
    }
    #[cfg(target_os = "macos")]
    {
        use std::os::unix::fs::OpenOptionsExt;
        // O_NONBLOCK (0x0004) on Darwin/XNU.
        opts.custom_flags(0x0004);
    }
    let file = opts
        .open(&live_canon)
        .with_context(|| format!("open environment image {}", path.display()))?;
    let meta = file
        .metadata()
        .with_context(|| format!("stat environment image {}", path.display()))?;
    ensure!(
        meta.file_type().is_file(),
        "environment image {} is not a regular file",
        path.display()
    );
    ensure!(
        meta.len() <= MAX_ENV_IMAGE_BYTES,
        "environment image {} exceeds 32 MiB",
        path.display()
    );
    let post_sym = std::fs::symlink_metadata(path)
        .with_context(|| format!("re-lstat environment image {}", path.display()))?;
    let post_canon = path
        .canonicalize()
        .with_context(|| format!("re-canonicalize environment image {}", path.display()))?;
    ensure!(
        post_sym.file_type().is_file()
            && post_canon == live_canon
            && post_canon.starts_with(&canon_root)
            && verify_no_symlink_components(&canon_root, &post_canon)
            && post_sym.len() == meta.len()
            && post_sym.modified().ok() == meta.modified().ok(),
        "environment image {} changed or escaped package root during open",
        path.display()
    );
    verify_opened_handle_identity(&file, &meta, &post_sym, &live_canon, &canon_root)?;
    Ok((file, meta))
}

/// Verifies on disk that an absolute canonical `.hdr`/`.png` path belongs to a valid Axiom
/// content package by running the real [`crate::ContentPackage::load`] loader (full manifest
/// checks, dependencies, `manifest.assets` SHA-256 verification, `registry.decode`, capability
/// parity, `package_resolvers`, and `world.compile`) across all ancestor directories without an
/// arbitrary depth cap, AND verifying that the loaded package world declares a symlink-free path
/// resolving to this exact file. Used when reopening or undoing an existing DB.
fn find_verified_package_root_on_disk(
    path: &str,
    registry: &crate::Registry,
    pkg_cache: &mut std::collections::BTreeMap<std::path::PathBuf, Option<crate::World>>,
) -> Option<std::path::PathBuf> {
    if validate_env_image_path(path, "environment").is_err() {
        return None;
    }
    let p = std::path::Path::new(path);
    if !p.is_absolute() {
        return None;
    }
    let sym = std::fs::symlink_metadata(p).ok()?;
    if !sym.file_type().is_file() {
        return None;
    }
    let canon = p.canonicalize().ok()?;
    if canon != p {
        return None;
    }
    let meta = std::fs::metadata(&canon).ok()?;
    if !meta.is_file() || meta.len() > MAX_ENV_IMAGE_BYTES {
        return None;
    }
    let mut ancestor = canon.parent();
    while let Some(dir) = ancestor {
        let Ok(canon_dir) = dir.canonicalize() else {
            ancestor = dir.parent();
            continue;
        };
        if !canon.starts_with(&canon_dir) || !verify_no_symlink_components(&canon_dir, &canon) {
            ancestor = dir.parent();
            continue;
        }
        let manifest_raw_path = canon_dir.join("manifest.json");
        if std::fs::metadata(&manifest_raw_path).is_ok_and(|m| m.is_file() && m.len() <= 65_536) {
            let loaded_world = pkg_cache.entry(canon_dir.clone()).or_insert_with(|| {
                crate::ContentPackage::load(&canon_dir, registry)
                    .ok()
                    .map(|pkg| pkg.world)
            });
            if let Some(pkg_world) = loaded_world {
                let declared = collect_world_env_paths_with_ptrs(pkg_world)
                    .into_iter()
                    .any(|(_, decl)| {
                        if validate_env_image_path(&decl, "env").is_err() {
                            return false;
                        }
                        let j = canon_dir.join(&decl);
                        verify_no_symlink_components(&canon_dir, &j)
                            && std::fs::symlink_metadata(&j).is_ok_and(|s| s.file_type().is_file())
                            && j.canonicalize()
                                .is_ok_and(|c| c == canon && c.starts_with(&canon_dir))
                    });
                if declared {
                    return Some(canon_dir);
                }
            }
        }
        ancestor = dir.parent();
    }
    None
}

/// Returns `true` if `world` declares any `.hdr`/`.png` environment image path that is not yet
/// authorized in the in-memory `VERIFIED_ENV_PATHS` table (pure memory check, zero disk I/O).
pub fn has_unverified_env_paths(world: &crate::World) -> bool {
    collect_world_env_paths_with_ptrs(world)
        .into_iter()
        .any(|(_, path)| !is_verified_env_path(&path))
}

fn validate_stored_env_paths_inner(
    world: &crate::World,
    registry: &crate::Registry,
    skip_warm: bool,
    evict_on_fail: bool,
) -> Result<()> {
    // Stage ALL nested `ContentPackage::load` and `record_verified_env_path` calls atomically so
    // a multi-HDRI failure after path #1 loaded a valid package NEVER leaks partial authorizations
    // into `VERIFIED_ENV_PATHS`!
    let staging = EnvPathStagingGuard::begin();
    let mut pkg_cache = std::collections::BTreeMap::new();
    for (ptr, path) in collect_world_env_paths_with_ptrs(world) {
        if skip_warm && is_verified_env_path(&path) {
            continue;
        }
        if let Some(root) = find_verified_package_root_on_disk(&path, registry, &mut pkg_cache) {
            record_verified_env_path(path, root);
            continue;
        }
        if evict_on_fail {
            forget_verified_env_path(&path);
        }
        return Err(crate::Diagnostic::error(
            "unverified_env_path",
            ptr,
            format!("stored environment image '{path}' is not declared by a valid content package"),
        ));
    }
    staging.commit();
    Ok(())
}

/// Re-validates stored environment image paths from disk using the full [`crate::ContentPackage::load`]
/// loader when reopening an existing SQLite database (never bypassing disk validation for warm
/// entries, staging atomically, and evicting stale warm entries on failure).
pub fn validate_stored_env_paths_with_registry(
    world: &crate::World,
    registry: &crate::Registry,
) -> Result<()> {
    validate_stored_env_paths_inner(world, registry, false, true)
}

/// Re-validates target revision environment paths for transactional `undo`: already-authorized
/// warm paths pass in O(1) without disk I/O, while cold paths validate atomically via
/// [`crate::ContentPackage::load`] inside `EnvPathStagingGuard` without revoking live paths or
/// leaking partial authorizations on failure.
pub fn validate_undo_env_paths_with_registry(
    world: &crate::World,
    registry: &crate::Registry,
) -> Result<()> {
    validate_stored_env_paths_inner(world, registry, true, false)
}

/// Convenience wrapper validating stored environment paths with [`crate::Registry::core`].
pub fn validate_stored_env_paths(world: &crate::World) -> Result<()> {
    validate_stored_env_paths_with_registry(world, &crate::Registry::core())
}

/// Core write validator (`Registry::core().write_validators`) enforcing package provenance on
/// every `.hdr`/`.png` environment image path written via `Store::open`, `Store::open_with`,
/// `Store::memory`, `axiom import` (`ReplaceWorld`), or transactional edits.
pub fn validate_written_env_paths(
    next: &crate::World,
    _previous: Option<&crate::World>,
) -> Result<()> {
    for (ptr, path) in collect_world_env_paths_with_ptrs(next) {
        if !is_verified_env_path(&path) {
            return Err(crate::Diagnostic::error(
                "unverified_env_path",
                ptr,
                format!(
                    "environment image '{path}' was not resolved by a content package; load it via a package manifest"
                ),
            ));
        }
    }
    Ok(())
}

impl Sky {
    pub fn validate(&self) -> Result<()> {
        match self {
            Sky::Gradient {
                zenith_color,
                horizon_color,
                ground_color,
                exponent,
                intensity,
            } => {
                ensure!(
                    rgb_ok(zenith_color) && rgb_ok(horizon_color) && rgb_ok(ground_color),
                    "sky zenith_color/horizon_color/ground_color must be rgb in 0..1"
                );
                ensure!(
                    exponent.is_finite() && (0.1..=8.0).contains(exponent),
                    "sky exponent must be 0.1..8"
                );
                ensure!(
                    intensity.is_finite() && (0.0..=8.0).contains(intensity),
                    "sky intensity must be 0..8"
                );
            }
            Sky::Procedural {
                sun_size_degrees,
                atmosphere,
                ground_color,
                exposure,
            } => {
                ensure!(
                    sun_size_degrees.is_finite() && (0.0..=10.0).contains(sun_size_degrees),
                    "sky sun_size_degrees must be 0..10"
                );
                ensure!(
                    atmosphere.is_finite() && (0.0..=4.0).contains(atmosphere),
                    "sky atmosphere must be 0..4"
                );
                ensure!(rgb_ok(ground_color), "sky ground_color must be rgb in 0..1");
                ensure!(
                    exposure.is_finite() && (0.0..=8.0).contains(exposure),
                    "sky exposure must be 0..8"
                );
            }
            Sky::Equirectangular {
                path,
                intensity,
                rotation_degrees,
            } => {
                validate_env_image_path(path, "sky equirectangular")?;
                ensure!(
                    intensity.is_finite() && (0.0..=16.0).contains(intensity),
                    "sky intensity must be 0..16"
                );
                ensure!(
                    rotation_degrees.is_finite() && (-360.0..=360.0).contains(rotation_degrees),
                    "sky rotation_degrees must be -360..360"
                );
            }
        }
        Ok(())
    }

    /// Editor / ACL presets (`sky gradient|procedural`).
    pub fn preset(mode: &str) -> Option<Self> {
        match mode {
            "gradient" => Some(Sky::Gradient {
                zenith_color: [0.16, 0.32, 0.62],
                horizon_color: [0.62, 0.72, 0.82],
                ground_color: default_sky_ground(),
                exponent: 1.0,
                intensity: 1.0,
            }),
            "procedural" => Some(Sky::Procedural {
                sun_size_degrees: default_sun_size(),
                atmosphere: 1.0,
                ground_color: default_sky_ground(),
                exposure: 1.0,
            }),
            _ => None,
        }
    }
}

/// Surface response of an entity's `render.mesh` parts and imported / procedural meshes:
/// metallic tints and strengthens reflections, smoothness sharpens them. Reflections show
/// the authored sky (else the ambient trilight); they do not show other objects.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct RenderSurface {
    #[serde(default)]
    pub metallic: f32,
    #[serde(default = "half")]
    pub smoothness: f32,
}
fn half() -> f32 {
    0.5
}
impl Default for RenderSurface {
    fn default() -> Self {
        Self {
            metallic: 0.0,
            smoothness: half(),
        }
    }
}
impl RenderSurface {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            self.metallic.is_finite() && (0.0..=1.0).contains(&self.metallic),
            "metallic must be 0..1"
        );
        ensure!(
            self.smoothness.is_finite() && (0.0..=1.0).contains(&self.smoothness),
            "smoothness must be 0..1"
        );
        Ok(())
    }
}

pub fn surface_schema() -> Value {
    json!({
        "metallic": "0..1, default 0: 0 = dielectric (4% reflectance at normal incidence), 1 = metal (reflection tinted by the base colour, no diffuse)",
        "smoothness": "0..1, default 0.5: 0 = blurry reflection (prefiltered IBL / ambient), 1 = mirror-sharp reflection of the active reflection probe or sky",
        "requires": "applies to every render.mesh part of the entity and to its imported / procedural mesh (meshes when the world authors lighting: a directional light or render.environment). Samples active render.reflection_probe volumes (with optional box projection and split-sum GGX IBL) and falls back to the sky IBL / ambient trilight"
    })
}

fn default_probe_near() -> f32 {
    0.1
}
fn default_probe_far() -> f32 {
    120.0
}
fn default_probe_blend() -> f32 {
    1.0
}

/// Source captured or loaded into a `render.reflection_probe` cubemap.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(tag = "mode", rename_all = "snake_case", deny_unknown_fields)]
pub enum ReflectionProbeSource {
    /// Captures the live 3D scene around the probe into a 6-face HDR cubemap and prefilters
    /// GGX specular mips + diffuse irradiance on the GPU.
    Scene {
        #[serde(default = "default_probe_near")]
        near: f32,
        #[serde(default = "default_probe_far")]
        far: f32,
        /// Include the authored sky behind geometry during capture (set false for sealed interiors).
        #[serde(default = "yes")]
        capture_sky: bool,
        /// Background colour when `capture_sky` is false (linear RGB 0..1).
        #[serde(default)]
        background_color: [f32; 3],
    },
    /// Loads an authored equirectangular `.hdr` (Radiance RGBE) or `.png` environment image.
    Equirectangular {
        path: String,
        #[serde(default)]
        rotation_degrees: f32,
    },
    /// Lightweight analytic indoor/outdoor trilight gradient cubemap (zero scene capture passes).
    Gradient {
        sky: [f32; 3],
        equator: [f32; 3],
        ground: [f32; 3],
    },
}

impl Default for ReflectionProbeSource {
    fn default() -> Self {
        Self::Scene {
            near: default_probe_near(),
            far: default_probe_far(),
            capture_sky: true,
            background_color: [0.0; 3],
        }
    }
}

/// Re-bake policy for `source: {mode: "scene"}` reflection probes.
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ProbeRefresh {
    /// Bake each time the probe comes into use: when loaded, and again after it was disabled or
    /// left out for nearer ones. Also when `render.bake_probes` is called or its `source` changes.
    OnLoad,
    /// Bake again when something the capture can show changes: an object, light or shadow within
    /// its reach (`far` along each axis), the sky, or the probe itself. The camera does not count.
    #[default]
    OnChange,
}

/// Local Reflection Probe / IBL volume (`render.reflection_probe`, Phase E1).
/// Provides box-projected GGX split-sum specular reflections and diffuse irradiance bounce inside
/// an axis-aligned bounding box centered on the entity's `core.transform`.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct RenderReflectionProbe {
    /// Half-extents `[hx, hy, hz]` (meters) of the probe influence and box-projection volume.
    pub box_extents: [f32; 3],
    /// Smooth inward falloff margin (meters) inside the box boundary for blending with
    /// lower-priority probes or the global sky IBL.
    #[serde(default = "default_probe_blend")]
    pub blend_distance: f32,
    /// Enable box-projected parallax correction for room/interior reflections (default true).
    #[serde(default = "yes")]
    pub box_projection: bool,
    /// Specular IBL intensity multiplier (0..8, default 1.0).
    #[serde(default = "one")]
    pub intensity: f32,
    /// Diffuse irradiance IBL blend factor (0..2, default 0.5): replaces/augments global ambient
    /// inside the probe volume with prefiltered cubemap irradiance.
    #[serde(default = "half")]
    pub diffuse_intensity: f32,
    /// Higher priority probes override lower priority ones where volumes overlap (-100..100).
    #[serde(default)]
    pub priority: i32,
    /// Cubemap source (`scene` | `equirectangular` | `gradient`; default `scene`).
    #[serde(default)]
    pub source: ReflectionProbeSource,
    /// Re-bake policy for `scene` probes (`on_load` | `on_change`; default `on_change`).
    #[serde(default)]
    pub refresh: ProbeRefresh,
    #[serde(default = "yes")]
    pub enabled: bool,
}

impl RenderReflectionProbe {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            self.box_extents
                .iter()
                .all(|e| e.is_finite() && (0.1..=500.0).contains(e)),
            "reflection probe box_extents must be finite 0.1..500 meters"
        );
        ensure!(
            self.blend_distance.is_finite() && (0.0..=100.0).contains(&self.blend_distance),
            "reflection probe blend_distance must be finite 0..100 meters"
        );
        ensure!(
            self.intensity.is_finite() && (0.0..=8.0).contains(&self.intensity),
            "reflection probe intensity must be 0..8"
        );
        ensure!(
            self.diffuse_intensity.is_finite() && (0.0..=2.0).contains(&self.diffuse_intensity),
            "reflection probe diffuse_intensity must be 0..2"
        );
        ensure!(
            (-100..=100).contains(&self.priority),
            "reflection probe priority must be -100..100"
        );
        match &self.source {
            ReflectionProbeSource::Scene {
                near,
                far,
                background_color,
                ..
            } => {
                ensure!(
                    near.is_finite()
                        && far.is_finite()
                        && *near >= 0.05
                        && *near < *far
                        && *far <= 2000.0,
                    "reflection probe near/far must satisfy 0.05 <= near < far <= 2000"
                );
                ensure!(
                    rgb_ok(background_color),
                    "reflection probe background_color must be rgb in 0..1"
                );
            }
            ReflectionProbeSource::Equirectangular {
                path,
                rotation_degrees,
            } => {
                validate_env_image_path(path, "reflection probe equirectangular")?;
                ensure!(
                    rotation_degrees.is_finite() && (-360.0..=360.0).contains(rotation_degrees),
                    "reflection probe rotation_degrees must be -360..360"
                );
            }
            ReflectionProbeSource::Gradient {
                sky,
                equator,
                ground,
            } => {
                ensure!(
                    rgb_ok(sky) && rgb_ok(equator) && rgb_ok(ground),
                    "reflection probe gradient sky/equator/ground must be rgb in 0..1"
                );
            }
        }
        Ok(())
    }
}

pub fn reflection_probe_schema() -> Value {
    json!({
        "box_extents": "[hx, hy, hz] half-extents in meters (0.1..500) centered on entity core.transform",
        "blend_distance": "optional meters (0..100, default 1.0): smooth inward falloff margin inside box boundary",
        "box_projection": "optional bool (default true): Unity-style box-projected parallax correction for indoor reflections",
        "intensity": "optional 0..8 (default 1.0): specular IBL multiplier",
        "diffuse_intensity": "optional 0..2 (default 0.5): blends prefiltered diffuse irradiance over global ambient inside the probe volume",
        "priority": "optional integer -100..100 (default 0): higher priority wins where volumes overlap (tie-broken by smaller volume), and is used first when there are more probes than fit",
        "source": "{mode: scene, near? 0.1, far? 120, capture_sky? true, background_color? [0,0,0]} | {mode: equirectangular, path: '.hdr/.png', rotation_degrees? 0} | {mode: gradient, sky, equator, ground: rgb}",
        "refresh": "optional on_load | on_change (default on_change) for scene probes; on_load captures each time the probe comes into use: when loaded, enabled again, or near again; on_change captures again whenever something within far of the probe (along each axis) changes, so keep far small or use on_load near things that always move",
        "enabled": "optional bool (default true)",
        "budget": format!("up to {MAX_AUTHORED_REFLECTION_PROBES} authored probes per world; {MAX_REFLECTION_PROBES} at a time on the GPU, by priority, then those whose box the camera is in, then the nearest boxes ({IBL_CUBEMAP_RES}x{IBL_CUBEMAP_RES} Rgba16Float, {IBL_PREFILTER_MIPS} GGX mips + {IBL_IRRADIANCE_RES}x{IBL_IRRADIANCE_RES} irradiance)")
    })
}

pub fn validate_reflection_probe_budget(count: usize) -> Result<()> {
    ensure!(
        count <= MAX_AUTHORED_REFLECTION_PROBES,
        "reflection probe budget exceeded ({count} > {MAX_AUTHORED_REFLECTION_PROBES})"
    );
    Ok(())
}

/// Total authored `render.planar_reflection` entities allowed per world, in all its scenes.
pub const MAX_PLANAR_REFLECTIONS: usize = 64;

/// Waves on a `render.planar_reflection`: the mirror image sways, as on water.
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Ripple {
    /// How far the image sways, as a part of the picture, from a metre away.
    pub strength: f32,
    /// Waves per metre.
    #[serde(default = "one")]
    pub density: f32,
    #[serde(default = "one")]
    pub speed: f32,
}

/// A flat mirror (`render.planar_reflection`): a pane in the local XY plane of the entity that is
/// looked at from +Z and shows the world mirrored at it.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct RenderPlanarReflection {
    /// Width and height in metres, before the scale of the entity.
    pub size: [f32; 2],
    #[serde(default = "white")]
    pub tint: [f32; 3],
    /// How much of what is behind the pane the image covers.
    #[serde(default = "one")]
    pub intensity: f32,
    /// 0: as strong from everywhere; 1: as on glass and water, which mirror at a glancing angle.
    #[serde(default)]
    pub fresnel: f32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ripple: Option<Ripple>,
    /// Pixels of the image along each side, as a part of those of the view.
    #[serde(default = "half")]
    pub resolution: f32,
    /// From further away than this it is not drawn.
    #[serde(default = "mirror_distance")]
    pub max_distance: f32,
    #[serde(default = "yes")]
    pub enabled: bool,
}
fn mirror_distance() -> f32 {
    30.0
}

impl RenderPlanarReflection {
    pub fn validate(&self) -> Result<()> {
        let within = |name: &str, v: f32, low: f32, high: f32| {
            ensure!(
                (low..=high).contains(&v),
                "planar reflection {name} must be {low}..{high}"
            );
            Ok(())
        };
        within("size", self.size[0], 0.01, 500.0)?;
        within("size", self.size[1], 0.01, 500.0)?;
        ensure!(
            rgb_ok(&self.tint),
            "planar reflection tint must be rgb in 0..1"
        );
        within("intensity", self.intensity, 0.0, 1.0)?;
        within("fresnel", self.fresnel, 0.0, 1.0)?;
        if let Some(ripple) = self.ripple {
            within("ripple strength", ripple.strength, 0.0, 1.0)?;
            within("ripple density", ripple.density, 0.0, 100.0)?;
            within("ripple speed", ripple.speed, 0.0, 100.0)?;
        }
        within("resolution", self.resolution, 0.1, 1.0)?;
        within("max_distance", self.max_distance, 0.1, 2000.0)
    }
}

pub fn planar_reflection_schema() -> Value {
    json!({
        "size": "[width, height] in metres (0.01..500) of a pane in the entity's local XY plane, centred on it and looked at from +Z (turn it -90 degrees about X for water or a floor)",
        "tint": "optional rgb 0..1 (default white): multiplies the image",
        "intensity": "optional 0..1 (default 1): how much of what is behind the pane the image covers",
        "fresnel": "optional 0..1 (default 0): 0 = a mirror; 1 = glass or water, which show little from straight ahead and all at a glancing angle",
        "ripple": "optional {strength 0..1 (0.02 is calm water), density? 1 waves per metre 0..100, speed? 1 0..100}: the image sways",
        "resolution": "optional 0.1..1 (default 0.5): size of the image, as a part of the view along each side",
        "max_distance": "optional metres 0.1..2000 (default 30): further away the pane is not drawn; it fades over the last fifth",
        "enabled": "optional bool (default true)",
        "budget": format!("up to {MAX_PLANAR_REFLECTIONS} per world; one is drawn per frame, the nearest the first camera sees. The world is drawn once more for it. No particles, post effects or other mirrors in the image. Put the pane a few millimetres in front of the surface it lies on.")
    })
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Fog {
    pub color: [f32; 3],
    /// Exponential-squared density (Unity ExponentialSquared): fog = 1 - exp(-(density·d)²).
    pub density: f32,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct RenderEnvironment {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ambient: Option<Ambient>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fog: Option<Fog>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sky: Option<Sky>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub post: Option<crate::post::PostProcess>,
}

fn rgb_ok(c: &[f32; 3]) -> bool {
    c.iter().all(|v| v.is_finite() && (0.0..=1.0).contains(v))
}

impl RenderEnvironment {
    pub fn validate(&self) -> Result<()> {
        match &self.ambient {
            Some(Ambient::Color { color, intensity }) => {
                ensure!(rgb_ok(color), "ambient color must be rgb in 0..1");
                ensure!(
                    intensity.is_finite() && (0.0..=10.0).contains(intensity),
                    "ambient intensity must be 0..10"
                );
            }
            Some(Ambient::Gradient {
                sky,
                equator,
                ground,
                intensity,
            }) => {
                ensure!(
                    rgb_ok(sky) && rgb_ok(equator) && rgb_ok(ground),
                    "ambient sky/equator/ground must be rgb in 0..1"
                );
                ensure!(
                    intensity.is_finite() && (0.0..=10.0).contains(intensity),
                    "ambient intensity must be 0..10"
                );
            }
            Some(Ambient::Sky { intensity }) => {
                ensure!(
                    self.sky.is_some(),
                    "ambient mode sky requires a sky (set sky first, or use mode color|gradient)"
                );
                ensure!(
                    intensity.is_finite() && (0.0..=10.0).contains(intensity),
                    "ambient intensity must be 0..10"
                );
            }
            None => {}
        }
        if let Some(sky) = &self.sky {
            sky.validate()?;
        }
        if let Some(post) = &self.post {
            post.validate()?;
        }
        if let Some(f) = &self.fog {
            ensure!(rgb_ok(&f.color), "fog color must be rgb in 0..1");
            ensure!(
                f.density.is_finite() && (0.0..=1.0).contains(&f.density),
                "fog density must be 0..1"
            );
        }
        Ok(())
    }

    /// Hemisphere ambient as (sky, equator, ground), already multiplied by intensity, for the
    /// `color` and `gradient` modes. `None` = no ambient authored (the legacy default, tinted
    /// by `render.settings.accent`) or `sky` mode (the renderer integrates the sky; see
    /// `sky_ambient`).
    pub fn trilight(&self) -> Option<[[f32; 3]; 3]> {
        let scale = |c: &[f32; 3], k: f32| c.map(|v| v * k);
        match self.ambient.as_ref()? {
            Ambient::Sky { .. } => None,
            Ambient::Color { color, intensity } => {
                let c = scale(color, *intensity);
                Some([c, c, c])
            }
            Ambient::Gradient {
                sky,
                equator,
                ground,
                intensity,
            } => Some([
                scale(sky, *intensity),
                scale(equator, *intensity),
                scale(ground, *intensity),
            ]),
        }
    }
}

impl RenderEnvironment {
    /// Intensity of `ambient: {mode: sky}` (the trilight comes from the sky).
    pub fn sky_ambient(&self) -> Option<f32> {
        match self.ambient {
            Some(Ambient::Sky { intensity }) => Some(intensity),
            _ => None,
        }
    }
    /// Returns a merged environment where each `Some` field on `overlay` replaces the base field.
    pub fn merged(&self, overlay: &Self) -> Self {
        Self {
            ambient: overlay.ambient.clone().or_else(|| self.ambient.clone()),
            fog: overlay.fog.or(self.fog),
            sky: overlay.sky.clone().or_else(|| self.sky.clone()),
            post: overlay.post.or(self.post),
        }
    }
}

pub fn environment_schema() -> Value {
    json!({
        "ambient": "optional; {mode: color, color: rgb, intensity 0..10} | {mode: gradient, sky, equator, ground: rgb, intensity 0..10} (Unity Trilight) | {mode: sky, intensity 0..10} (sky light: irradiance of the authored sky, requires sky). Omitted = legacy sky/ground hemisphere tinted by render.settings.accent",
        "fog": "optional {color: rgb, density 0..1}: exponential squared, 1 - exp(-(density*distance)^2). Omitted = legacy fog (density ~0.011)",
        "sky": "optional; {mode: gradient, zenith_color, horizon_color, ground_color: rgb, exponent 0.1..8 (default 1), intensity 0..8 (default 1)} | {mode: procedural, sun_size_degrees 0..10 (default 1.5, 0 = no disk), atmosphere 0..4 (default 1), ground_color rgb, exposure 0..8 (default 1)} | {mode: equirectangular, path: '.hdr/.png', intensity 0..16 (default 1), rotation_degrees -360..360 (default 0)} (HDRI skybox + automatic global split-sum IBL). Omitted = legacy screen-space gradient",
        "post": crate::post::POST_SCHEMA,
        "edit": "sky gradient|procedural|none (ACL) = World ▸ Sky (editor): preset sky + ambient mode sky; post antialiasing none|fxaa, post hdr|bloom|ssao on|off, post exposure|threshold|intensity|radius|ssao_intensity|ssao_radius|ssao_bias|ssao_power V, post none (ACL) = World ▸ POST row (editor)"
    })
}

/// World-level light budget over `(kind, shadows)` of every entity with `render.light`, enabled
/// or not, so the result never depends on scene state.
pub fn validate_budget(lights: impl Iterator<Item = (LightKind, bool)>) -> Result<()> {
    let (mut directional, mut local, mut spot_shadows, mut point_shadows) = (0, 0, 0, 0);
    for (kind, shadows) in lights {
        match kind {
            LightKind::Directional => directional += 1,
            _ => local += 1,
        }
        if shadows {
            match kind {
                LightKind::Spot => spot_shadows += 1,
                LightKind::Point => point_shadows += 1,
                _ => {}
            }
        }
    }
    ensure!(
        spot_shadows <= MAX_SPOT_SHADOWS,
        "spot light shadow budget exceeded ({spot_shadows} > {MAX_SPOT_SHADOWS} with shadows: true)"
    );
    ensure!(
        point_shadows <= MAX_POINT_SHADOWS,
        "point light shadow budget exceeded ({point_shadows} > {MAX_POINT_SHADOWS} with shadows: true)"
    );
    ensure!(
        directional <= MAX_DIRECTIONAL_LIGHTS,
        "directional light budget exceeded ({directional} > {MAX_DIRECTIONAL_LIGHTS})"
    );
    ensure!(
        local <= MAX_LOCAL_LIGHTS,
        "point/spot/area light budget exceeded ({local} > {MAX_LOCAL_LIGHTS})"
    );
    Ok(())
}

/// Scene-aware light budget validation:
/// - Lights not belonging to any scene ("unscoped") are always active.
/// - Directional lights (<= 4) and shadow casters (<= 2 spot, <= 1 point) are checked against
///   (unscoped + initially active scenes) AND (unscoped + each individual scene).
/// - Authored local lights are bounded to `MAX_AUTHORED_LOCAL_LIGHTS` (512) per active set and
///   `MAX_WORLD_LOCAL_LIGHTS` (1024) total across all scenes, while runtime frustum-culls and
///   distance-sorts into the 32 GPU slots and surfaces `lights.dropped`.
pub fn validate_scene_budgets(
    lights: &[(usize, LightKind, bool)],
    scenes: &[(&str, bool, std::collections::BTreeSet<usize>)],
) -> Result<()> {
    let mut total_local = 0usize;
    let mut in_any_scene = std::collections::BTreeSet::new();
    for (_, _, members) in scenes {
        in_any_scene.extend(members.iter().copied());
    }
    for &(_, kind, _) in lights {
        if kind != LightKind::Directional {
            total_local += 1;
        }
    }
    ensure!(
        total_local <= MAX_WORLD_LOCAL_LIGHTS,
        "world point/spot/area light budget exceeded ({total_local} > {MAX_WORLD_LOCAL_LIGHTS})"
    );
    let check_group = |label: &str, group: &[(LightKind, bool)]| -> Result<()> {
        let (mut directional, mut local, mut spot_shadows, mut point_shadows) = (0, 0, 0, 0);
        for &(kind, shadows) in group {
            match kind {
                LightKind::Directional => directional += 1,
                _ => local += 1,
            }
            if shadows {
                match kind {
                    LightKind::Spot => spot_shadows += 1,
                    LightKind::Point => point_shadows += 1,
                    _ => {}
                }
            }
        }
        ensure!(
            spot_shadows <= MAX_SPOT_SHADOWS,
            "spot light shadow budget exceeded ({spot_shadows} > {MAX_SPOT_SHADOWS} with shadows: true; {label})"
        );
        ensure!(
            point_shadows <= MAX_POINT_SHADOWS,
            "point light shadow budget exceeded ({point_shadows} > {MAX_POINT_SHADOWS} with shadows: true; {label})"
        );
        ensure!(
            directional <= MAX_DIRECTIONAL_LIGHTS,
            "directional light budget exceeded ({directional} > {MAX_DIRECTIONAL_LIGHTS}; {label})"
        );
        ensure!(
            local <= MAX_AUTHORED_LOCAL_LIGHTS,
            "point/spot/area light budget exceeded ({local} > {MAX_AUTHORED_LOCAL_LIGHTS}; {label})"
        );
        Ok(())
    };
    let unscoped: Vec<(LightKind, bool)> = lights
        .iter()
        .filter(|(idx, _, _)| !in_any_scene.contains(idx))
        .map(|&(_, k, s)| (k, s))
        .collect();
    if scenes.is_empty() {
        check_group("world", &unscoped)?;
        return Ok(());
    }
    let mut active_members = std::collections::BTreeSet::new();
    for (_, is_active, members) in scenes {
        if *is_active {
            active_members.extend(members.iter().copied());
        }
    }
    let initial_active: Vec<(LightKind, bool)> = lights
        .iter()
        .filter(|(idx, _, _)| !in_any_scene.contains(idx) || active_members.contains(idx))
        .map(|&(_, k, s)| (k, s))
        .collect();
    check_group("active scenes", &initial_active)?;
    for (scene_id, _, members) in scenes {
        let per_scene: Vec<(LightKind, bool)> = lights
            .iter()
            .filter(|(idx, _, _)| !in_any_scene.contains(idx) || members.contains(idx))
            .map(|&(_, k, s)| (k, s))
            .collect();
        check_group(&format!("scene '{scene_id}'"), &per_scene)?;
    }
    Ok(())
}

/// Checks an active runtime set of lights against engine budgets without failing, returning
/// human-readable warning strings whenever a multi-scene runtime combination exceeds a limit.
pub fn active_light_budget_warnings(
    lights: impl Iterator<Item = (LightKind, bool)>,
) -> Vec<String> {
    let (mut directional, mut local, mut spot_shadows, mut point_shadows) = (0, 0, 0, 0);
    for (kind, shadows) in lights {
        match kind {
            LightKind::Directional => directional += 1,
            _ => local += 1,
        }
        if shadows {
            match kind {
                LightKind::Spot => spot_shadows += 1,
                LightKind::Point => point_shadows += 1,
                _ => {}
            }
        }
    }
    let mut warnings = Vec::new();
    if directional > MAX_DIRECTIONAL_LIGHTS {
        warnings.push(format!(
            "active scenes exceed directional light budget ({directional} > {MAX_DIRECTIONAL_LIGHTS})"
        ));
    }
    if spot_shadows > MAX_SPOT_SHADOWS {
        warnings.push(format!(
            "active scenes exceed spot shadow budget ({spot_shadows} > {MAX_SPOT_SHADOWS})"
        ));
    }
    if point_shadows > MAX_POINT_SHADOWS {
        warnings.push(format!(
            "active scenes exceed point shadow budget ({point_shadows} > {MAX_POINT_SHADOWS})"
        ));
    }
    if local > MAX_AUTHORED_LOCAL_LIGHTS {
        warnings.push(format!(
            "active scenes exceed local light authoring budget ({local} > {MAX_AUTHORED_LOCAL_LIGHTS})"
        ));
    }
    warnings
}

#[cfg(test)]
mod tests {
    use super::*;

    fn light(v: Value) -> Result<RenderLight> {
        let l: RenderLight = serde_json::from_value(v)?;
        l.validate()?;
        Ok(l)
    }
    fn err(v: Value) -> String {
        format!("{:#}", light(v).unwrap_err())
    }

    #[test]
    fn valid_lights_of_every_kind() {
        let sun = light(json!({"kind":"directional","shadows":true})).unwrap();
        assert_eq!(sun.color, [1.0; 3]);
        assert_eq!(sun.intensity, 1.0);
        assert!(sun.enabled);
        light(
            json!({"kind":"point","range":5,"source_radius":0.2,"color":[1,0.8,0.5],"intensity":3,"specular":1}),
        )
        .unwrap();
        light(json!({"kind":"spot","range":9,"spot":{"inner_degrees":20,"outer_degrees":40}}))
            .unwrap();
        light(json!({"kind":"area","range":6,"area":{"shape":"rect","size":[2,1]}})).unwrap();
        light(json!({"kind":"area","range":6,"area":{"shape":"disk","size":[1,1]}})).unwrap();
        let boxed = json!({"kind":"point","range":6,"clip":{"half":[2,3,4]}});
        assert_eq!(light(boxed).unwrap().clip.unwrap().offset, [0.0; 3]);
    }

    #[test]
    fn invalid_lights_are_rejected_with_reasons() {
        assert!(err(json!({"kind":"laser"})).contains("unknown variant"));
        assert!(err(json!({"kind":"point","range":2,"radius":3})).contains("unknown field"));
        assert!(err(
            json!({"kind":"spot","range":2,"spot":{"inner_degrees":1,"outer_degrees":2,"x":1}})
        )
        .contains("unknown field"));
        assert!(err(json!({"kind":"point"})).contains("requires range"));
        assert!(err(json!({"kind":"directional","range":3})).contains("no range"));
        assert!(err(json!({"kind":"spot","range":3})).contains("requires spot"));
        assert!(err(
            json!({"kind":"point","range":3,"spot":{"inner_degrees":1,"outer_degrees":2}})
        )
        .contains("only valid on kind spot"));
        assert!(err(
            json!({"kind":"spot","range":3,"spot":{"inner_degrees":50,"outer_degrees":40}})
        )
        .contains("inner_degrees"));
        assert!(err(
            json!({"kind":"spot","range":3,"spot":{"inner_degrees":0,"outer_degrees":180}})
        )
        .contains("outer_degrees"));
        assert!(err(json!({"kind":"area","range":3})).contains("requires area"));
        assert!(
            err(json!({"kind":"area","range":3,"area":{"shape":"disk","size":[1,2]}}))
                .contains("disk")
        );
        assert!(
            err(json!({"kind":"area","range":3,"area":{"shape":"rect","size":[0,2]}}))
                .contains("size")
        );
        assert!(
            err(json!({"kind":"point","range":3,"area":{"shape":"rect","size":[1,1]}}))
                .contains("only valid on kind area")
        );
        assert!(err(json!({"kind":"point","range":3,"color":[2,0,0]})).contains("color"));
        assert!(err(json!({"kind":"point","range":3,"intensity":-1})).contains("intensity"));
        assert!(err(json!({"kind":"point","range":900})).contains("range"));
        let clip = |v| err(json!({"kind":"point","range":3,"clip":v}));
        assert!(clip(json!({"half":[1,0,1]})).contains("clip half"));
        assert!(clip(json!({"half":[1,1,1],"offset":[0,900,0]})).contains("clip offset"));
        assert!(clip(json!({"offset":[0,1,0]})).contains("half"));
        assert!(err(json!({"kind":"directional","clip":{"half":[1,1,1]}})).contains("no clip"));
        assert!(err(json!({"kind":"point","range":1,"source_radius":2})).contains("source_radius"));
        assert!(err(json!({"kind":"point","range":1,"specular":1.1})).contains("specular must"));
        assert!(err(json!({"kind":"directional","specular":1})).contains("always has"));
        assert!(err(json!({"kind":"area","range":3,"source_radius":0.1,"area":{"shape":"rect","size":[1,1]}})).contains("source_radius"));
        assert!(err(
            json!({"kind":"area","range":3,"shadows":true,"area":{"shape":"rect","size":[1,1]}})
        )
        .contains("area light shadows not supported yet"));
        assert!(err(json!({"kind":"spot","range":3,"shadows":true,"spot":{"inner_degrees":1,"outer_degrees":161}}))
            .contains("outer_degrees <= 160"));
    }

    #[test]
    fn spot_and_point_lights_may_cast_shadows() {
        assert!(
            light(json!({"kind":"point","range":3,"shadows":true}))
                .unwrap()
                .shadows
        );
        light(json!({"kind":"spot","range":3,"shadows":true,"spot":{"inner_degrees":1,"outer_degrees":160}})).unwrap();
        // Without shadows a wider cone is still fine.
        light(json!({"kind":"spot","range":3,"spot":{"inner_degrees":1,"outer_degrees":179}}))
            .unwrap();
    }

    #[test]
    fn budget_counts_directional_and_local_separately() {
        use LightKind::*;
        let unshadowed =
            |kinds: &[LightKind]| kinds.iter().map(|k| (*k, false)).collect::<Vec<_>>();
        validate_budget(
            unshadowed(&[[Directional; 4].as_slice(), &[Point; 32]].concat()).into_iter(),
        )
        .unwrap();
        assert!(format!(
            "{:#}",
            validate_budget(unshadowed(&[Directional; 5]).into_iter()).unwrap_err()
        )
        .contains("directional light budget"));
        assert!(format!(
            "{:#}",
            validate_budget(
                [Spot, Area]
                    .into_iter()
                    .cycle()
                    .take(33)
                    .map(|k| (k, false))
            )
            .unwrap_err()
        )
        .contains("point/spot/area light budget"));
        // Shadow casters: 2 spot + 1 point; directional shadows do not count.
        let casters = [
            (Spot, true),
            (Spot, true),
            (Point, true),
            (Point, false),
            (Directional, true),
            (Directional, true),
        ];
        validate_budget(casters.into_iter()).unwrap();
        let err = |l: &[(LightKind, bool)]| {
            format!("{:#}", validate_budget(l.iter().copied()).unwrap_err())
        };
        assert!(err(&[(Spot, true); 3]).contains("spot light shadow budget exceeded (3 > 2"));
        assert!(err(&[(Point, true); 2]).contains("point light shadow budget exceeded (2 > 1"));
    }

    #[test]
    fn environment_modes_and_validation() {
        let parse = |v: Value| -> Result<RenderEnvironment> {
            let e: RenderEnvironment = serde_json::from_value(v)?;
            e.validate()?;
            Ok(e)
        };
        assert_eq!(parse(json!({})).unwrap().trilight(), None);
        let c =
            parse(json!({"ambient":{"mode":"color","color":[0.5,0.5,0.5],"intensity":2}})).unwrap();
        assert_eq!(c.trilight(), Some([[1.0; 3]; 3]));
        let g = parse(json!({"ambient":{"mode":"gradient","sky":[0.2,0.3,0.4],"equator":[0.1,0.1,0.1],"ground":[0,0,0]},"fog":{"color":[0,0,0],"density":0.02}})).unwrap();
        assert_eq!(g.trilight().unwrap()[0], [0.2, 0.3, 0.4]);
        assert!(parse(json!({"ambient":{"mode":"hdri"}})).is_err());
        assert!(parse(json!({"ambient":{"mode":"color","color":[1,1,1],"sky":[1,1,1]}})).is_err());
        assert!(parse(json!({"fog":{"color":[0,0,0],"density":2}})).is_err());
        assert!(parse(json!({"skybox":1})).is_err());
    }

    #[test]
    fn sky_modes_defaults_and_validation() {
        let parse = |v: Value| -> Result<RenderEnvironment> {
            let e: RenderEnvironment = serde_json::from_value(v)?;
            e.validate()?;
            Ok(e)
        };
        let err = |v: Value| format!("{:#}", parse(v).unwrap_err());
        // Old content (no sky) round-trips byte for byte: the new field is not written.
        let old = json!({"ambient":{"mode":"color","color":[0.5,0.5,0.5],"intensity":1.0}});
        assert_eq!(json!(parse(old.clone()).unwrap()), old);
        let p = parse(json!({"sky":{"mode":"procedural"},"ambient":{"mode":"sky"}})).unwrap();
        assert_eq!(p.sky, Sky::preset("procedural"));
        assert_eq!(p.sky_ambient(), Some(1.0));
        assert_eq!(
            p.trilight(),
            None,
            "sky light is integrated by the renderer"
        );
        let g = parse(json!({"sky":{"mode":"gradient","zenith_color":[0,0,1],"horizon_color":[1,1,1],"ground_color":[0,0,0]}})).unwrap();
        assert!(
            matches!(g.sky, Some(Sky::Gradient { exponent, intensity, .. }) if exponent == 1.0 && intensity == 1.0)
        );
        assert!(err(json!({"ambient":{"mode":"sky"}})).contains("requires a sky"));
        assert!(err(json!({"sky":{"mode":"hdri"}})).contains("unknown variant"));
        assert!(err(json!({"sky":{"mode":"procedural","sun":1}})).contains("unknown field"));
        assert!(
            err(json!({"sky":{"mode":"procedural","sun_size_degrees":11}})).contains("sun_size")
        );
        assert!(err(json!({"sky":{"mode":"procedural","atmosphere":-1}})).contains("atmosphere"));
        assert!(err(json!({"sky":{"mode":"procedural","exposure":9}})).contains("exposure"));
        assert!(err(json!({"sky":{"mode":"gradient","zenith_color":[2,0,0],"horizon_color":[1,1,1],"ground_color":[0,0,0]}})).contains("rgb"));
        assert!(err(json!({"sky":{"mode":"gradient","zenith_color":[0,0,0],"horizon_color":[1,1,1],"ground_color":[0,0,0],"exponent":0}})).contains("exponent"));
        assert!(
            err(json!({"sky":{"mode":"gradient","zenith_color":[0,0,0]}}))
                .contains("missing field")
        );
        assert!(
            err(json!({"sky":{"mode":"procedural"},"ambient":{"mode":"sky","intensity":11}}))
                .contains("intensity")
        );
        for mode in ["gradient", "procedural"] {
            Sky::preset(mode).unwrap().validate().unwrap();
        }
        assert_eq!(Sky::preset("hdri"), None);
    }

    #[test]
    fn surface_defaults_and_ranges() {
        let s: RenderSurface = serde_json::from_value(json!({})).unwrap();
        assert_eq!(s, RenderSurface::default());
        assert_eq!((s.metallic, s.smoothness), (0.0, 0.5));
        for bad in [
            json!({"metallic":1.5}),
            json!({"smoothness":-0.1}),
            json!({"metallic":"x"}),
            json!({"roughness":0.2}),
        ] {
            let parsed: Result<RenderSurface> =
                serde_json::from_value(bad.clone()).map_err(Into::into);
            assert!(parsed.and_then(|s| s.validate()).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_building_full_of_lamps_that_are_off_loads() {
        use std::collections::BTreeSet;
        let lamps = |n: usize| -> Vec<_> { (0..n).map(|i| (i, LightKind::Point, false)).collect() };
        validate_scene_budgets(&lamps(300), &[]).unwrap();
        validate_scene_budgets(&lamps(512), &[]).unwrap();
        let e = validate_scene_budgets(&lamps(513), &[]).unwrap_err();
        assert!(e.to_string().contains("513 > 512"), "{e}");
        // Two floors, one at a time.
        let floor = |from: usize, to: usize| (from..to).collect::<BTreeSet<_>>();
        let floors = |n: usize| [("a", true, floor(0, 512)), ("b", false, floor(512, n))];
        validate_scene_budgets(&lamps(1024), &floors(1024)).unwrap();
        let e = validate_scene_budgets(&lamps(1025), &floors(1025)).unwrap_err();
        assert!(e.to_string().contains("1025 > 1024"), "{e}");
    }

    #[test]
    fn scene_aware_budget_allows_inactive_scenes_and_rejects_crowded_scene() {
        use std::collections::BTreeSet;
        // Two mutually exclusive inactive scenes each have 40 local lights + 1 point shadow caster.
        let mut lights = vec![];
        let mut s_a = BTreeSet::new();
        let mut s_b = BTreeSet::new();
        for i in 0..40 {
            lights.push((i, LightKind::Point, i == 0));
            s_a.insert(i);
        }
        for i in 40..80 {
            lights.push((i, LightKind::Point, i == 40));
            s_b.insert(i);
        }
        // Scene A active, Scene B inactive -> valid (total 80 <= 256, each active set has 1 point shadow).
        validate_scene_budgets(
            &lights,
            &[("a", true, s_a.clone()), ("b", false, s_b.clone())],
        )
        .unwrap();
        // Both active at once -> 2 point shadows -> rejected.
        let err =
            validate_scene_budgets(&lights, &[("a", true, s_a), ("b", true, s_b)]).unwrap_err();
        assert!(format!("{err:#}").contains("point light shadow budget exceeded (2 > 1"));
    }

    #[test]
    fn environment_merged_overrides_only_present_fields() {
        let base: RenderEnvironment = serde_json::from_value(json!({
            "ambient": {"mode": "color", "color": [0.2, 0.2, 0.2], "intensity": 1.0},
            "fog": {"color": [0.1, 0.1, 0.1], "density": 0.01}
        }))
        .unwrap();
        let overlay: RenderEnvironment = serde_json::from_value(json!({
            "fog": {"color": [0.5, 0.2, 0.2], "density": 0.04}
        }))
        .unwrap();
        let merged = base.merged(&overlay);
        assert_eq!(merged.ambient, base.ambient);
        assert_eq!(merged.fog, overlay.fog);
    }

    #[test]
    fn unity_mapping_and_resource_call_resolution_work() {
        let mapping = crate::discovery::unity_mapping();
        let text = mapping.to_string();
        assert!(text.contains("URP Lit") || text.contains("render.static_mesh"));
        assert!(text.contains("camera.override"));
        assert!(text.contains("nav.walkable_surfaces"));

        let mut world = crate::World::empty("test");
        // >16 KiB payload stored in a resource and referenced via $resource.
        let big = "x".repeat(20_000);
        world.resources.insert(
            "game.big".into(),
            json!({"blob": big, "keep": 1, "over": 2}),
        );
        let resolved = crate::gameplay::resolve_call_args(
            &world,
            &json!({"$resource": "game.big", "over": 99}),
        )
        .unwrap();
        assert_eq!(resolved["keep"], 1);
        assert_eq!(resolved["over"], 99);
        assert_eq!(resolved["blob"].as_str().unwrap().len(), 20_000);
    }

    #[test]
    fn planar_reflection_validation() {
        let parse = |v: Value| -> Result<RenderPlanarReflection> {
            let mirror: RenderPlanarReflection = serde_json::from_value(v)?;
            mirror.validate()?;
            Ok(mirror)
        };
        let plain = parse(json!({"size": [1, 2]})).unwrap();
        assert_eq!((plain.intensity, plain.fresnel), (1.0, 0.0));
        assert_eq!((plain.resolution, plain.max_distance), (0.5, 30.0));
        assert!(plain.enabled && plain.ripple.is_none());
        let water = json!({"size": [8, 4], "fresnel": 1, "ripple": {"strength": 0.02}});
        assert_eq!(parse(water).unwrap().ripple.unwrap().density, 1.0);
        for wrong in [
            json!({}),
            json!({"size": [0, 1]}),
            json!({"size": [1, 501]}),
            json!({"size": [1, 1], "tint": [1, 1, 2]}),
            json!({"size": [1, 1], "intensity": 1.1}),
            json!({"size": [1, 1], "fresnel": -0.1}),
            json!({"size": [1, 1], "resolution": 0}),
            json!({"size": [1, 1], "max_distance": 0}),
            json!({"size": [1, 1], "ripple": {"strength": 2}}),
            json!({"size": [1, 1], "ripple": {"strength": 0.1, "speed": -1}}),
            json!({"size": [1, 1], "blur": 1}),
        ] {
            assert!(parse(wrong.clone()).is_err(), "{wrong}");
        }

        let world = |count: usize, placed: bool| {
            let mut w = crate::World::empty("mirrors");
            w.capabilities.insert("render".into(), 1);
            for i in 0..count {
                let mut components = json!({"render.planar_reflection": {"size": [1, 1]}});
                if placed {
                    components["core.transform"] = json!({});
                }
                let entity = json!({"id": format!("m/{i}"), "components": components});
                w.entities.push(serde_json::from_value(entity).unwrap());
            }
            w.compile(&crate::Registry::core())
        };
        let compiled = world(MAX_PLANAR_REFLECTIONS, true).unwrap();
        assert!(compiled.entities[0].planar_reflection.is_some());
        assert!(world(MAX_PLANAR_REFLECTIONS + 1, true).is_err());
        assert!(world(1, false).is_err());
    }

    #[test]
    fn reflection_probe_and_equirectangular_sky_validation() {
        let parse_probe = |v: Value| -> Result<RenderReflectionProbe> {
            let p: RenderReflectionProbe = serde_json::from_value(v)?;
            p.validate()?;
            Ok(p)
        };
        let scene_probe = parse_probe(json!({
            "box_extents": [8.0, 4.0, 8.0],
            "blend_distance": 1.5,
            "box_projection": true,
            "intensity": 1.2,
            "diffuse_intensity": 0.6,
            "priority": 5
        }))
        .unwrap();
        assert!(matches!(
            scene_probe.source,
            ReflectionProbeSource::Scene { .. }
        ));
        parse_probe(json!({
            "box_extents": [5.0, 3.0, 5.0],
            "source": {"mode": "equirectangular", "path": "env/hall.hdr", "rotation_degrees": 90.0}
        }))
        .unwrap();
        parse_probe(json!({
            "box_extents": [5.0, 3.0, 5.0],
            "source": {"mode": "gradient", "sky": [0.9, 0.7, 0.5], "equator": [0.4, 0.3, 0.25], "ground": [0.1, 0.08, 0.06]}
        }))
        .unwrap();

        for bad in [
            json!({"box_extents": [0.0, 2.0, 2.0]}),
            json!({"box_extents": [2.0, 2.0, 2.0], "blend_distance": -1.0}),
            json!({"box_extents": [2.0, 2.0, 2.0], "intensity": 9.0}),
            json!({"box_extents": [2.0, 2.0, 2.0], "priority": 200}),
            json!({"box_extents": [2.0, 2.0, 2.0], "source": {"mode": "scene", "near": 5.0, "far": 4.0}}),
            json!({"box_extents": [2.0, 2.0, 2.0], "source": {"mode": "equirectangular", "path": "../outside.hdr"}}),
            json!({"box_extents": [2.0, 2.0, 2.0], "source": {"mode": "equirectangular", "path": "sky.jpg"}}),
        ] {
            assert!(parse_probe(bad.clone()).is_err(), "{bad}");
        }

        // Equirectangular sky validation.
        let sky_ok: RenderEnvironment = serde_json::from_value(json!({
            "sky": {"mode": "equirectangular", "path": "env/studio.hdr", "intensity": 1.5, "rotation_degrees": 45.0},
            "ambient": {"mode": "sky", "intensity": 0.8}
        }))
        .unwrap();
        sky_ok.validate().unwrap();
        assert_eq!(sky_ok.sky_ambient(), Some(0.8));

        let sky_bad: RenderEnvironment = serde_json::from_value(json!({
            "sky": {"mode": "equirectangular", "path": "../escape.hdr"}
        }))
        .unwrap();
        assert!(sky_bad.validate().is_err());

        // World::compile requires core.transform on entities with render.reflection_probe.
        let reg = crate::Registry::core();
        let mut w = crate::World::empty("probe_test");
        w.capabilities.insert("render".into(), 1);
        let mut p = crate::Entity::new("probe/hall");
        p.set(
            "render.reflection_probe",
            json!({"box_extents": [6.0, 3.0, 6.0]}),
        )
        .unwrap();
        w.entities.push(p);
        assert!(
            w.compile(&reg).is_err(),
            "probe without transform must fail"
        );
        w.entities[0]
            .set("core.transform", crate::Transform::default())
            .unwrap();
        let compiled = w.compile(&reg).unwrap();
        assert!(compiled.entities[0].reflection_probe.is_some());
    }

    #[test]
    fn store_reopen_enforces_real_manifest_world_declaration_and_rejects_forged_sqlite() {
        let unique = format!(
            "axiom_core_env_prov_{}_{}",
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
        let declared_hdr = pack_dir.join("env").join("sky.hdr");
        let undeclared_hdr = pack_dir.join("env").join("secret_in_pack.hdr");
        let outside_hdr = outside_dir.join("outside.hdr");
        std::fs::write(&declared_hdr, tiny_hdr).unwrap();
        std::fs::write(&undeclared_hdr, tiny_hdr).unwrap();
        std::fs::write(&outside_hdr, tiny_hdr).unwrap();

        let canon_root = pack_dir.canonicalize().unwrap();
        let canon_declared = declared_hdr.canonicalize().unwrap();
        let canon_undeclared = undeclared_hdr.canonicalize().unwrap();
        let canon_outside = outside_hdr.canonicalize().unwrap();
        let declared_str = canon_declared.to_string_lossy().into_owned();

        let mut pkg_world = crate::World::empty("prov_pkg");
        pkg_world.capabilities.insert("core".into(), 1);
        pkg_world.capabilities.insert("render".into(), 1);
        pkg_world.resources.insert(
            "render.environment".into(),
            json!({ "sky": { "mode": "equirectangular", "path": "env/sky.hdr" } }),
        );
        std::fs::write(
            pack_dir.join("manifest.json"),
            r#"{"id":"prov.pkg","version":1,"world":"world.json","capabilities":{"core":1,"render":1}}"#,
        )
        .unwrap();
        std::fs::write(
            pack_dir.join("world.json"),
            serde_json::to_string(&pkg_world).unwrap(),
        )
        .unwrap();

        // Helper that writes a raw SQLite DB directly (simulating a tampered/external DB on disk).
        let write_raw_db = |db_path: &std::path::Path, env_path: &str| {
            let mut w = crate::World::empty("prov_pkg");
            w.capabilities.insert("core".into(), 1);
            w.capabilities.insert("render".into(), 1);
            w.resources.insert(
                "render.environment".into(),
                json!({ "sky": { "mode": "equirectangular", "path": env_path } }),
            );
            let conn = rusqlite::Connection::open(db_path).unwrap();
            conn.execute_batch(
                "CREATE TABLE revisions(rev INTEGER PRIMARY KEY AUTOINCREMENT,world TEXT NOT NULL,reason TEXT NOT NULL,created_at TEXT NOT NULL DEFAULT(strftime('%Y-%m-%dT%H:%M:%fZ','now')),author TEXT);
                 CREATE TABLE request_receipts(request_id TEXT PRIMARY KEY,payload TEXT NOT NULL,response TEXT NOT NULL);
                 CREATE TABLE proposals(id INTEGER PRIMARY KEY AUTOINCREMENT,status TEXT NOT NULL DEFAULT 'pending',note TEXT NOT NULL,base_rev INTEGER NOT NULL,edits TEXT NOT NULL,preview TEXT NOT NULL,resolved_rev INTEGER,created_at TEXT NOT NULL DEFAULT(strftime('%Y-%m-%dT%H:%M:%fZ','now')),targets TEXT);",
            )
            .unwrap();
            conn.execute(
                "INSERT INTO revisions(world,reason) VALUES (?1,'forged')",
                [serde_json::to_string(&w).unwrap()],
            )
            .unwrap();
        };

        // 1. Forged SQLite DB pointing outside package root MUST fail `Store::open`.
        let forged_outside_db = base.join("forged_outside.sqlite");
        write_raw_db(&forged_outside_db, &canon_outside.to_string_lossy());
        let err_out = crate::Store::open(&forged_outside_db)
            .err()
            .expect("forged SQLite DB with outside path must fail Store::open");
        assert!(
            format!("{err_out:#}").contains("not declared by a valid content package"),
            "unexpected forged outside error: {err_out:#}"
        );

        // 2. Forged SQLite DB pointing to an UNDECLARED file inside the package dir MUST fail `Store::open`!
        let forged_undecl_db = base.join("forged_undeclared.sqlite");
        write_raw_db(&forged_undecl_db, &canon_undeclared.to_string_lossy());
        let err_undecl = crate::Store::open(&forged_undecl_db)
            .err()
            .expect("forged SQLite DB with undeclared in-pack file must fail Store::open");
        assert!(
            format!("{err_undecl:#}").contains("not declared by a valid content package"),
            "unexpected undeclared error: {err_undecl:#}"
        );

        // 3. Cold-process reopen of a legitimate DB (after clearing the process allowlist!) MUST succeed!
        let ok_db = base.join("ok.sqlite");
        let mut resolved_world = pkg_world.clone();
        resolved_world.resources.insert(
            "render.environment".into(),
            json!({ "sky": { "mode": "equirectangular", "path": declared_str } }),
        );
        record_verified_env_path(declared_str.clone(), canon_root.clone());
        let store =
            crate::Store::open_with(&ok_db, crate::Registry::core(), resolved_world).unwrap();
        drop(store);
        // Simulate a brand-new OS process with an empty provenance allowlist:
        forget_verified_env_path(&declared_str);
        assert!(!is_verified_env_path(&declared_str));
        let reopened = crate::Store::open(&ok_db)
            .expect("cold-process Store::open of declared packaged env image must succeed");
        assert_eq!(verified_env_root(&declared_str), Some(canon_root.clone()));
        drop(reopened);

        // 4. Manifest version != 1 MUST be rejected even when `declared_str` is warm in memory!
        std::fs::write(
            pack_dir.join("manifest.json"),
            r#"{"id":"prov.pkg","version":2,"world":"world.json","capabilities":{"core":1,"render":1}}"#,
        )
        .unwrap();
        assert!(
            crate::Store::open(&ok_db).is_err(),
            "reopen must reject manifest version != 1 even for warm entries"
        );
        assert!(
            !is_verified_env_path(&declared_str),
            "failed reopen must evict stale warm allowlist entry"
        );

        // 5. P0-1: Manifest-pinned SHA-256 asset digest MUST be enforced on reopen!
        use sha2::{Digest, Sha256};
        let expected_sha = format!("{:x}", Sha256::digest(tiny_hdr));
        std::fs::write(
            pack_dir.join("manifest.json"),
            format!(
                r#"{{"id":"prov.pkg","version":1,"world":"world.json","capabilities":{{"core":1,"render":1}},"assets":{{"env/sky.hdr":"{expected_sha}"}}}}"#
            ),
        )
        .unwrap();
        let reopened_pinned = crate::Store::open(&ok_db)
            .expect("reopen with matching pinned asset SHA-256 must succeed");
        drop(reopened_pinned);
        // Verify hardened opener + kernel handle identity works on the verified path (P0-2).
        let (_f, meta) = open_verified_env_file(&canon_declared)
            .expect("open_verified_env_file must verify opened handle path inside canon_root");
        assert_eq!(meta.len(), tiny_hdr.len() as u64);
        // Tamper with `env/sky.hdr` in place -> ContentPackage::load digest check rejects reopen!
        std::fs::write(
            &declared_hdr,
            b"#?RADIANCE\nFORMAT=32-bit_rle_rgbe\n\n-Y 1 +X 1\n\x90\x80\x80\x80",
        )
        .unwrap();
        assert!(
            crate::Store::open(&ok_db).is_err(),
            "reopen must reject package when pinned asset SHA-256 mismatches even if warm"
        );
        assert!(
            !is_verified_env_path(&declared_str),
            "digest-mismatch reopen failure must evict warm entry"
        );

        // 6. P1-1: Valid HDRI nested beneath 10 ordinary subdirectories (> 8) MUST succeed on reopen!
        let deep_rel = "d1/d2/d3/d4/d5/d6/d7/d8/d9/d10/deep.hdr";
        let deep_file = pack_dir.join(deep_rel);
        std::fs::create_dir_all(deep_file.parent().unwrap()).unwrap();
        std::fs::write(&deep_file, tiny_hdr).unwrap();
        let canon_deep = deep_file.canonicalize().unwrap();
        let deep_str = canon_deep.to_string_lossy().into_owned();
        let mut deep_pkg_world = crate::World::empty("prov_pkg_deep");
        deep_pkg_world.capabilities.insert("core".into(), 1);
        deep_pkg_world.capabilities.insert("render".into(), 1);
        deep_pkg_world.resources.insert(
            "render.environment".into(),
            json!({ "sky": { "mode": "equirectangular", "path": deep_rel } }),
        );
        std::fs::write(
            pack_dir.join("manifest.json"),
            r#"{"id":"prov.pkg","version":1,"world":"world.json","capabilities":{"core":1,"render":1}}"#,
        )
        .unwrap();
        std::fs::write(
            pack_dir.join("world.json"),
            serde_json::to_string(&deep_pkg_world).unwrap(),
        )
        .unwrap();
        let deep_db = base.join("deep.sqlite");
        write_raw_db(&deep_db, &deep_str);
        forget_verified_env_path(&deep_str);
        let reopened_deep = crate::Store::open(&deep_db)
            .expect("reopen must walk past 8 ordinary subdirectories to reach manifest.json");
        assert_eq!(verified_env_root(&deep_str), Some(canon_root.clone()));
        drop(reopened_deep);

        // 7. Round 8 P0-1: Atomic package staging guarantees:
        //    (a) a failed parent load NEVER leaks a child dependency's resolved env path;
        //    (b) a failed load of an edited package NEVER revokes already-live paths.
        let child_dir = pack_dir.join("child_dep");
        std::fs::create_dir_all(child_dir.join("env")).unwrap();
        let child_hdr = child_dir.join("env").join("child.hdr");
        std::fs::write(&child_hdr, tiny_hdr).unwrap();
        let child_canon = child_hdr.canonicalize().unwrap();
        let child_str = child_canon.to_string_lossy().into_owned();
        let mut child_world = crate::World::empty("child_w");
        child_world.capabilities.insert("core".into(), 1);
        child_world.capabilities.insert("render".into(), 1);
        child_world.resources.insert(
            "render.environment".into(),
            json!({ "sky": { "mode": "equirectangular", "path": "env/child.hdr" } }),
        );
        std::fs::write(
            child_dir.join("manifest.json"),
            r#"{"id":"prov.child","version":1,"world":"world.json","capabilities":{"core":1,"render":1}}"#,
        )
        .unwrap();
        std::fs::write(
            child_dir.join("world.json"),
            serde_json::to_string(&child_world).unwrap(),
        )
        .unwrap();
        // Parent declares `child_dep`, ALSO stages already-authorized `deep_rel`, AND fails
        // compilation after `package_resolvers` runs (via invalid `render.environment` / mismatched
        // digest) -> proves rollback discards `child_str` AND preserves already-live staged `deep_str`!
        let mut parent_world = crate::World::empty("parent_w");
        parent_world.capabilities.insert("core".into(), 1);
        parent_world.capabilities.insert("render".into(), 1);
        parent_world.resources.insert(
            "render.environment".into(),
            json!({ "sky": { "mode": "equirectangular", "path": deep_rel } }),
        );
        std::fs::write(
            pack_dir.join("world.json"),
            serde_json::to_string(&parent_world).unwrap(),
        )
        .unwrap();
        std::fs::write(
            pack_dir.join("manifest.json"),
            r#"{"id":"prov.pkg","version":1,"world":"world.json","capabilities":{"core":1,"render":1},"dependencies":{"prov.child":{"path":"child_dep","content_version":1}},"assets":{"env/sky.hdr":"0000000000000000000000000000000000000000000000000000000000000000"}}"#,
        )
        .unwrap();
        let mut reg_with_resolver = crate::Registry::core();
        reg_with_resolver.package_resolvers.push(|root, w| {
            let canon_r = root.canonicalize()?;
            if let Some(p) = w
                .resources
                .get("render.environment")
                .and_then(|v| v.pointer("/sky/path"))
                .and_then(|v| v.as_str())
            {
                let c = canon_r.join(p).canonicalize()?;
                record_verified_env_path(c.to_string_lossy().into_owned(), canon_r);
            }
            Ok(())
        });
        forget_verified_env_path(&child_str);
        assert!(is_verified_env_path(&deep_str));
        assert!(
            crate::ContentPackage::load(&pack_dir, &reg_with_resolver).is_err(),
            "parent package with mismatched asset digest must fail ContentPackage::load"
        );
        assert!(
            !is_verified_env_path(&child_str),
            "failed parent load must NOT leak child dependency's resolved env path"
        );
        assert_eq!(
            verified_env_root(&deep_str),
            Some(canon_root.clone()),
            "failed package load must NOT revoke already-authorized live paths"
        );
        // Also test rollback AFTER `package_resolvers` staged `deep_str` (valid manifest, invalid
        // compile step: duplicate resource conflict between parent and child on `render.environment`):
        std::fs::write(
            pack_dir.join("manifest.json"),
            r#"{"id":"prov.pkg","version":1,"world":"world.json","capabilities":{"core":1,"render":1},"dependencies":{"prov.child":{"path":"child_dep","content_version":1}}}"#,
        )
        .unwrap();
        assert!(
            crate::ContentPackage::load(&pack_dir, &reg_with_resolver).is_err(),
            "parent+child resource merge conflict must fail after both resolvers staged paths"
        );
        assert!(
            !is_verified_env_path(&child_str),
            "post-resolver load failure must NOT leak child_str"
        );
        assert_eq!(
            verified_env_root(&deep_str),
            Some(canon_root.clone()),
            "post-resolver rollback must preserve already-authorized warm path even when staged"
        );

        // 8. Round 9 P1-3 & Round 10 P1-4: A failed live `Store::undo` MUST:
        //    (a) NOT revoke the active revision's live HDRI authorization, AND
        //    (b) NOT leak HDRI authorizations from an earlier valid package in a multi-HDRI
        //        undo target when a later HDRI fails validation!
        std::fs::write(
            pack_dir.join("manifest.json"),
            r#"{"id":"prov.pkg","version":1,"world":"world.json","capabilities":{"core":1,"render":1}}"#,
        )
        .unwrap();
        std::fs::write(
            pack_dir.join("world.json"),
            serde_json::to_string(&deep_pkg_world).unwrap(),
        )
        .unwrap();
        // Build a DB whose rev1 has TWO cold HDRIs: #1 from valid `child_dir` (valid package!)
        // and #2 from missing/forged `outside_hdr`, while rev2 (active!) uses `deep_str`.
        let undo_db = base.join("undo_atomic.sqlite");
        {
            let mut rev1_world = crate::World::empty("undo_rev1");
            rev1_world.capabilities.insert("core".into(), 1);
            rev1_world.capabilities.insert("render".into(), 1);
            rev1_world.resources.insert(
                "render.environment".into(),
                json!({ "sky": { "mode": "equirectangular", "path": child_str } }),
            );
            rev1_world.entities.push(crate::Entity {
                id: "bad_probe".into(),
                label: None,
                prefab: None,
                tags: vec![],
                components: [
                    ("core.transform".into(), json!({})),
                    (
                        "render.reflection_probe".into(),
                        json!({
                            "box_extents": [5.0, 5.0, 5.0],
                            "source": { "mode": "equirectangular", "path": canon_outside.to_string_lossy() }
                        }),
                    ),
                ]
                .into_iter()
                .collect(),
            });
            let mut rev2_world = crate::World::empty("undo_rev2");
            rev2_world.capabilities.insert("core".into(), 1);
            rev2_world.capabilities.insert("render".into(), 1);
            rev2_world.resources.insert(
                "render.environment".into(),
                json!({ "sky": { "mode": "equirectangular", "path": deep_str } }),
            );
            let conn = rusqlite::Connection::open(&undo_db).unwrap();
            conn.execute_batch(
                "CREATE TABLE revisions(rev INTEGER PRIMARY KEY AUTOINCREMENT,world TEXT NOT NULL,reason TEXT NOT NULL,created_at TEXT NOT NULL DEFAULT(strftime('%Y-%m-%dT%H:%M:%fZ','now')),author TEXT);
                 CREATE TABLE request_receipts(request_id TEXT PRIMARY KEY,payload TEXT NOT NULL,response TEXT NOT NULL);
                 CREATE TABLE proposals(id INTEGER PRIMARY KEY AUTOINCREMENT,status TEXT NOT NULL DEFAULT 'pending',note TEXT NOT NULL,base_rev INTEGER NOT NULL,edits TEXT NOT NULL,preview TEXT NOT NULL,resolved_rev INTEGER,created_at TEXT NOT NULL DEFAULT(strftime('%Y-%m-%dT%H:%M:%fZ','now')),targets TEXT);",
            )
            .unwrap();
            conn.execute(
                "INSERT INTO revisions(world,reason) VALUES (?1,'rev1')",
                [serde_json::to_string(&rev1_world).unwrap()],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO revisions(world,reason) VALUES (?1,'rev2')",
                [serde_json::to_string(&rev2_world).unwrap()],
            )
            .unwrap();
        }
        forget_verified_env_path(&child_str);
        let mut live_store = crate::Store::open_with(
            &undo_db,
            reg_with_resolver.clone(),
            crate::World::empty("w"),
        )
        .unwrap();
        assert_eq!(verified_env_root(&deep_str), Some(canon_root.clone()));
        assert!(!is_verified_env_path(&child_str));
        assert!(
            live_store
                .execute(crate::Request::Undo {
                    rev: 1,
                    expected_rev: None,
                })
                .is_err(),
            "undo to revision with unverified second HDRI must fail"
        );
        assert!(
            !is_verified_env_path(&child_str),
            "failed multi-HDRI undo MUST NOT leak authorizations committed by package #1"
        );
        assert_eq!(
            verified_env_root(&deep_str),
            Some(canon_root),
            "failed live undo must NOT revoke the currently active revision's HDRI authorization"
        );
        // 9. Round 13 & Round 14 P2: Durable receipt replay via `Request::Execute` returns
        // immediately from WAL without blocking on another connection holding `BEGIN IMMEDIATE`,
        // BOTH on an already-open `Store` AND from a fresh CLI process via read-only
        // `Store::try_replay_durable_receipt` (zero DDL, zero `BEGIN IMMEDIATE`).
        let inner_req = crate::Request::Undo {
            rev: 2,
            expected_rev: None,
        };
        let req = crate::Request::Execute {
            request_id: "undo_receipt_lockfree_test".into(),
            runtime_session: None,
            request: Box::new(inner_req.clone()),
        };
        let first_resp = live_store.execute(req.clone()).unwrap();
        assert!(live_store.has_durable_receipt("undo_receipt_lockfree_test"));
        let blocker = rusqlite::Connection::open(&undo_db).unwrap();
        blocker.execute_batch("BEGIN IMMEDIATE").unwrap();
        let replay_resp = live_store
            .execute(req)
            .expect("durable receipt replay must succeed without waiting for write lock");
        assert_eq!(replay_resp, first_resp);
        let fresh_cli_replay = crate::Store::try_replay_durable_receipt(
            &undo_db,
            "undo_receipt_lockfree_test",
            &inner_req,
        )
        .expect("fresh read-only receipt replay must succeed while BEGIN IMMEDIATE is held");
        assert_eq!(fresh_cli_replay, Some(first_resp.clone()));
        // Round 15 P2: SQLite `file:` URIs (plain and with `?mode=rwc`) must also hit the
        // lock-free read-only WAL fast path while `BEGIN IMMEDIATE` is held, and nonexistent paths
        // must return `Ok(None)` without creating any file on disk.
        let uri_base = format!("file:{}", undo_db.to_string_lossy().replace('\\', "/"));
        assert_eq!(
            crate::Store::try_replay_durable_receipt(
                &uri_base,
                "undo_receipt_lockfree_test",
                &inner_req,
            )
            .expect(
                "file: URI read-only receipt replay must succeed while BEGIN IMMEDIATE is held"
            ),
            Some(first_resp.clone())
        );
        assert_eq!(
            crate::Store::try_replay_durable_receipt(
                format!("{uri_base}?mode=rwc"),
                "undo_receipt_lockfree_test",
                &inner_req,
            )
            .expect("file:?mode=rwc URI read-only receipt replay must succeed while BEGIN IMMEDIATE is held"),
            Some(first_resp.clone())
        );
        // Round 16 P2-2: Percent-encoded query params (`mode=rw%63`) and `#fragment` suffixes must
        // also hit the lock-free read-only WAL fast path without falling back to `BEGIN IMMEDIATE`.
        assert_eq!(
            crate::Store::try_replay_durable_receipt(
                format!("{uri_base}?mode=rw%63"),
                "undo_receipt_lockfree_test",
                &inner_req,
            )
            .expect("file:?mode=rw%63 URI read-only receipt replay must succeed while BEGIN IMMEDIATE is held"),
            Some(first_resp.clone())
        );
        assert_eq!(
            crate::Store::try_replay_durable_receipt(
                format!("{uri_base}?mode=rwc#fragment"),
                "undo_receipt_lockfree_test",
                &inner_req,
            )
            .expect("file:?mode=rwc#fragment URI read-only receipt replay must succeed while BEGIN IMMEDIATE is held"),
            Some(first_resp.clone())
        );
        // Round 17 P2-2: `%00` NUL-truncation (`mode=rwc%00`, `mode%00x=rw%63%00y#frag`) and
        // last-wins `mode=memory&mode=rwc` must match `sqlite3ParseUri` identically.
        assert_eq!(
            crate::Store::try_replay_durable_receipt(
                format!("{uri_base}?mode=rwc%00"),
                "undo_receipt_lockfree_test",
                &inner_req,
            )
            .expect("file:?mode=rwc%00 URI read-only receipt replay must succeed while BEGIN IMMEDIATE is held"),
            Some(first_resp.clone())
        );
        assert_eq!(
            crate::Store::try_replay_durable_receipt(
                format!("{uri_base}?mode%00x=rw%63%00y#frag"),
                "undo_receipt_lockfree_test",
                &inner_req,
            )
            .expect("file:?mode%00x=rw%63%00y#frag URI read-only receipt replay must succeed while BEGIN IMMEDIATE is held"),
            Some(first_resp.clone())
        );
        assert_eq!(
            crate::Store::try_replay_durable_receipt(
                format!("{uri_base}?mode=memory&mode=rwc"),
                "undo_receipt_lockfree_test",
                &inner_req,
            )
            .expect("file:?mode=memory&mode=rwc URI read-only receipt replay must respect last-wins mode"),
            Some(first_resp.clone())
        );
        // Round 18 P2-2: URIs that normal `Connection::open` rejects for escalating past a lowered
        // `mode=` limit (e.g. `mode=rw&mode=rwc%00`, `mode=ro&mode=rw`) MUST NOT succeed in replay!
        assert_eq!(
            crate::Store::try_replay_durable_receipt(
                format!("{uri_base}?mode=rw&mode=rwc%00"),
                "undo_receipt_lockfree_test",
                &inner_req,
            )
            .unwrap(),
            None
        );
        assert_eq!(
            crate::Store::try_replay_durable_receipt(
                format!("{uri_base}?mode=ro&mode=rw"),
                "undo_receipt_lockfree_test",
                &inner_req,
            )
            .unwrap(),
            None
        );
        let missing_db = base.join("never_created.sqlite");
        assert_eq!(
            crate::Store::try_replay_durable_receipt(
                &missing_db,
                "undo_receipt_lockfree_test",
                &inner_req,
            )
            .unwrap(),
            None
        );
        assert!(
            !missing_db.exists(),
            "read-only receipt probe must never create a nonexistent database file"
        );
        assert!(
            crate::Store::try_replay_durable_receipt(
                &undo_db,
                "undo_receipt_lockfree_test",
                &crate::Request::Undo {
                    rev: 1,
                    expected_rev: None,
                },
            )
            .is_err(),
            "fresh read-only receipt replay must immediately reject payload conflicts"
        );
        assert_eq!(
            crate::Store::try_replay_durable_receipt(&undo_db, "unseen_receipt_id", &inner_req,)
                .unwrap(),
            None
        );
        blocker.execute_batch("ROLLBACK").unwrap();
        drop(blocker);
        drop(live_store);

        forget_verified_env_path(&declared_str);
        forget_verified_env_path(&deep_str);
        forget_verified_env_path(&child_str);
        let _ = std::fs::remove_dir_all(&base);
    }
}
