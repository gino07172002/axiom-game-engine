//! Packs authored `render.light` entities, VFX particle lights and `render.environment`
//! into the per-view GPU globals. Pure CPU code, so the packing rules are unit-tested.
//!
//! Rules:
//! - Suns: the enabled directional lights in authored entity order (budget 4). Only the
//!   first can cast the shadow map (when its `shadows` is true). With no enabled
//!   directional light the legacy sun (direction, colour, shadow matrix) is used unchanged.
//! - Local lights (32 GPU slots): authored point/spot/area lights first, in entity order,
//!   then VFX lights in emitter order. Lights beyond 32 are dropped (counted in `dropped`).
//! - Ambient/fog: `render.environment` when authored, otherwise the legacy constants
//!   (hemisphere ambient tinted by `render.settings.accent`, exp² fog k = 0.00012).
use crate::presentation::RenderFrame;
use axiom_core::{
    AreaShape, LightKind, Sky, DEFAULT_AMBIENT_GROUND, DEFAULT_AMBIENT_SKY, DEFAULT_FOG_COLOR,
    DEFAULT_FOG_K, DEFAULT_SUN_COLOR, DEFAULT_SUN_TOWARD,
};
use bytemuck::{Pod, Zeroable};
use glam::{Mat4, Vec3};

pub const SCENE_WGSL: &str = concat!(
    include_str!("lighting.wgsl"),
    include_str!("toon.wgsl"),
    include_str!("shadow.wgsl"),
    include_str!("shadow_local.wgsl"),
    include_str!("ibl.wgsl"),
    include_str!("scene.wgsl")
);
pub const MESH_WGSL: &str = concat!(
    include_str!("lighting.wgsl"),
    include_str!("toon.wgsl"),
    include_str!("shadow.wgsl"),
    include_str!("shadow_local.wgsl"),
    include_str!("ibl.wgsl"),
    include_str!("lightmap.wgsl"),
    include_str!("mesh.wgsl")
);
/// The mesh module custom surface materials extend: their `@group(2)` is the material group,
/// so the lightmap atlas is a stub.
pub const MESH_SURFACE_WGSL: &str = concat!(
    include_str!("lighting.wgsl"),
    include_str!("toon.wgsl"),
    include_str!("shadow.wgsl"),
    include_str!("shadow_local.wgsl"),
    include_str!("ibl.wgsl"),
    include_str!("lightmap_none.wgsl"),
    include_str!("mesh.wgsl")
);
pub const VFX_DRAW_WGSL: &str = concat!(
    include_str!("lighting.wgsl"),
    include_str!("shadow_local_none.wgsl"),
    include_str!("ibl_none.wgsl"),
    include_str!("vfx_draw.wgsl")
);

pub const GPU_LOCAL_LIGHTS: usize = 32;
pub const GPU_SUNS: usize = 4;

pub const KIND_POINT: f32 = 0.0;
pub const KIND_SPOT: f32 = 1.0;
pub const KIND_RECT: f32 = 2.0;
pub const KIND_DISK: f32 = 3.0;

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
pub struct GpuLocalLight {
    pub position_range: [f32; 4],
    pub color_intensity: [f32; 4],
    pub direction_kind: [f32; 4],
    pub params: [f32; 4],
    pub axis: [f32; 4],
    /// `render.light.clip` in world space: the middle, and half the size along the local axes of
    /// the light (w = 1: it has one). `clip_middle` w = `render.light.specular`.
    pub clip_middle: [f32; 4],
    pub clip_half: [f32; 4],
}
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
pub struct GpuSun {
    pub direction_shadow: [f32; 4],
    pub color: [f32; 4],
    pub specular: [f32; 4],
}

pub const SKY_NONE: f32 = 0.0;
pub const SKY_GRADIENT: f32 = 1.0;
pub const SKY_PROCEDURAL: f32 = 2.0;
pub const SKY_EQUIRECT: f32 = 3.0;

/// The authored sky reduced to what the shader evaluates (`axiom_sky` in lighting.wgsl; the
/// same formula as [`SkyParams::radiance`]). Procedural colours depend only on the sun
/// elevation, so they are resolved here once per frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SkyParams {
    /// SKY_NONE (legacy screen gradient), SKY_GRADIENT or SKY_PROCEDURAL.
    pub mode: f32,
    pub zenith: [f32; 3],
    pub horizon: [f32; 3],
    pub ground: [f32; 3],
    /// Gradient: `pow(up, shape)`; procedural: haze `1 - pow(1 - up, shape)`.
    pub shape: f32,
    /// Intensity (gradient) or exposure (procedural).
    pub scale: f32,
    /// cos of the sun disk half-angle; > 1 = no disk.
    pub sun_cos: f32,
    /// Strength of the glow around the sun.
    pub haze: f32,
    pub sun_toward: Vec3,
    pub sun_color: [f32; 3],
}

impl SkyParams {
    pub const NONE: SkyParams = SkyParams {
        mode: SKY_NONE,
        zenith: [0.0; 3],
        horizon: [0.0; 3],
        ground: [0.0; 3],
        shape: 1.0,
        scale: 1.0,
        sun_cos: 2.0,
        haze: 0.0,
        sun_toward: Vec3::Y,
        sun_color: [0.0; 3],
    };

    pub fn new(sky: Option<&Sky>, sun_toward: Vec3, sun_color: [f32; 3]) -> Self {
        let smooth = |a: f32, b: f32, x: f32| {
            let t = ((x - a) / (b - a)).clamp(0.0, 1.0);
            t * t * (3.0 - 2.0 * t)
        };
        let mix =
            |a: [f32; 3], b: [f32; 3], t: f32| std::array::from_fn(|i| a[i] + (b[i] - a[i]) * t);
        match sky {
            None => Self::NONE,
            Some(Sky::Gradient {
                zenith_color,
                horizon_color,
                ground_color,
                exponent,
                intensity,
            }) => SkyParams {
                mode: SKY_GRADIENT,
                zenith: *zenith_color,
                horizon: *horizon_color,
                ground: *ground_color,
                shape: *exponent,
                scale: *intensity,
                ..Self::NONE
            },
            Some(Sky::Procedural {
                sun_size_degrees,
                atmosphere,
                ground_color,
                exposure,
            }) => {
                let e = sun_toward.y;
                // 0 at night, 1 in daylight; `warm` peaks while the sun is at the horizon.
                let day = smooth(-0.12, 0.25, e);
                let warm = (1.0 - smooth(0.0, 0.35, e)) * smooth(-0.18, 0.0, e);
                let zenith = mix([0.004, 0.007, 0.018], [0.10, 0.27, 0.62], day);
                let horizon = mix([0.02, 0.028, 0.045], [0.56, 0.70, 0.86], day);
                let horizon = mix(horizon, [0.92, 0.50, 0.24], warm * atmosphere.min(1.0));
                let lit = 0.12 + 0.88 * day;
                SkyParams {
                    mode: SKY_PROCEDURAL,
                    zenith,
                    horizon,
                    ground: ground_color.map(|c| c * lit),
                    shape: 4.0 / atmosphere.max(0.05),
                    scale: *exposure,
                    sun_cos: if *sun_size_degrees > 0.0 {
                        (sun_size_degrees.to_radians() * 0.5).cos()
                    } else {
                        2.0
                    },
                    haze: 0.3 * atmosphere * (day + warm).min(1.0),
                    sun_toward,
                    sun_color,
                }
            }
            Some(Sky::Equirectangular { intensity, .. }) => SkyParams {
                mode: SKY_EQUIRECT,
                // Neutral fallback trilight when sampled on CPU; GPU uses the prefiltered
                // equirectangular sky cubemap in slot 8 (`ibl.sky_info.x > 0.5`).
                zenith: [0.35, 0.42, 0.52],
                horizon: [0.45, 0.46, 0.48],
                ground: [0.18, 0.17, 0.16],
                shape: 1.0,
                scale: *intensity,
                ..Self::NONE
            },
        }
    }

    fn uniform(&self) -> [[f32; 4]; 4] {
        [
            [self.zenith[0], self.zenith[1], self.zenith[2], self.mode],
            [
                self.horizon[0],
                self.horizon[1],
                self.horizon[2],
                self.shape,
            ],
            [self.ground[0], self.ground[1], self.ground[2], self.scale],
            [self.sun_cos, self.haze, 0.0, 0.0],
        ]
    }

    /// Sky radiance toward unit direction `d` (no clamp). `disk` adds the sun disk.
    pub fn radiance(&self, d: Vec3, disk: bool) -> [f32; 3] {
        if self.mode == SKY_NONE {
            return [0.0; 3];
        }
        let y = d.y.clamp(-1.0, 1.0);
        let mut c: [f32; 3] = if y >= 0.0 {
            let t = if self.mode == SKY_GRADIENT {
                y.powf(self.shape)
            } else {
                1.0 - (1.0 - y).powf(self.shape)
            };
            std::array::from_fn(|i| self.horizon[i] + (self.zenith[i] - self.horizon[i]) * t)
        } else {
            let t = ((-y) / 0.17).clamp(0.0, 1.0);
            let t = t * t * (3.0 - 2.0 * t);
            std::array::from_fn(|i| self.horizon[i] + (self.ground[i] - self.horizon[i]) * t)
        };
        for v in &mut c {
            *v *= self.scale;
        }
        if self.mode == SKY_PROCEDURAL {
            let cos = d.dot(self.sun_toward).max(0.0);
            let above = ((y + 0.02) / 0.04).clamp(0.0, 1.0);
            let mut glow = cos.powi(12) * self.haze * above;
            if disk && self.sun_cos <= 1.0 {
                // Soft edge a quarter of the disk's own cosine span, so the size scales.
                let edge = (1.0 - self.sun_cos).max(1e-6) * 0.25;
                let t = ((cos - (self.sun_cos - edge)) / (2.0 * edge)).clamp(0.0, 1.0);
                glow += t * t * (3.0 - 2.0 * t) * 12.0 * above;
            }
            for (v, s) in c.iter_mut().zip(self.sun_color) {
                *v += s * glow * self.scale;
            }
        }
        c
    }

    /// Irradiance / π of the sky (sun disk excluded) for normals up, horizontal (mean of four
    /// azimuths) and down: the `ambient: sky` trilight. Fixed 16 x 16 direction grid (equal
    /// solid angle bands), no allocation.
    pub fn trilight(&self) -> [[f32; 3]; 3] {
        const AZIMUTHS: usize = 16;
        const BANDS: usize = 16;
        let mut out = [[0.0_f32; 3]; 3];
        let mut weight = [0.0_f32; 3];
        let horizontal = [Vec3::X, Vec3::Z, -Vec3::X, -Vec3::Z];
        for band in 0..BANDS {
            // Equal-area bands in y = sin(elevation): every sample covers the same solid angle.
            let y = -1.0 + (band as f32 + 0.5) * 2.0 / BANDS as f32;
            let r = (1.0 - y * y).max(0.0).sqrt();
            for a in 0..AZIMUTHS {
                let phi = (a as f32 + 0.5) * std::f32::consts::TAU / AZIMUTHS as f32;
                let d = Vec3::new(r * phi.cos(), y, r * phi.sin());
                let l = self.radiance(d, false);
                let cosines = [
                    y.max(0.0),
                    horizontal.iter().map(|n| n.dot(d).max(0.0)).sum::<f32>() * 0.25,
                    (-y).max(0.0),
                ];
                for (k, cos) in cosines.into_iter().enumerate() {
                    weight[k] += cos;
                    for i in 0..3 {
                        out[k][i] += l[i] * cos;
                    }
                }
            }
        }
        for k in 0..3 {
            for v in &mut out[k] {
                *v /= weight[k].max(1e-6);
            }
        }
        out
    }
}

#[derive(Clone, Debug)]
pub struct PackedLighting {
    pub locals: [GpuLocalLight; GPU_LOCAL_LIGHTS],
    pub local_count: usize,
    /// Local lights that did not fit the 32 GPU slots.
    pub dropped: usize,
    /// Local lights culled because their influence sphere lay completely outside all view frustums.
    pub culled_frustum: usize,
    pub suns: [GpuSun; GPU_SUNS],
    pub sun_count: usize,
    /// Sun 0 renders and samples the shadow map.
    pub shadow: bool,
    pub light_vp: Mat4,
    /// All shadow maps of sun 0; the first is `light_vp`.
    pub sun_levels: crate::sun_levels::SunLevels,
    /// Sky, equator, ground (rgb); `ambient[1][3]` = 1 when lighting is authored.
    pub ambient: [[f32; 4]; 3],
    pub fog: [f32; 4],
    /// A directional light or `render.environment` is authored (meshes switch from the
    /// legacy flat key light to the shared lighting model).
    pub authored: bool,
    /// The authored sky (`SkyParams::NONE` = legacy screen-space background).
    pub sky: SkyParams,
    /// The sky that fades out over it, and how much of it is left.
    pub sky_from: Option<(SkyParams, f32)>,
    /// Spot / point shadow casters and their face matrices (shadow_local.rs).
    pub local_shadows: crate::shadow_local::LocalShadowPlan,
}

impl PackedLighting {
    /// The four sky vectors of the per-view globals (see `Globals` in lighting.wgsl).
    pub fn sky_uniform(&self) -> [[f32; 4]; 4] {
        let mut sky = self.sky.uniform();
        sky[3][3] = self.sky_from.map_or(0.0, |(_, left)| left);
        sky
    }
    /// Those of the sky that fades out.
    pub fn sky_from_uniform(&self) -> [[f32; 4]; 4] {
        (self.sky_from).map_or([[0.0; 4]; 4], |(sky, _)| sky.uniform())
    }
}

/// The legacy sun shadow matrix (eye (-45, 75, 35) looking at the origin).
pub fn legacy_light_vp(extent: f32) -> Mat4 {
    Mat4::orthographic_rh(-extent, extent, -extent, extent, 1.0, 170.0)
        * Mat4::look_at_rh(LEGACY_SUN_EYE, Vec3::ZERO, Vec3::Y)
}

/// Orthographic shadow matrix for a sun shining from `toward` (unit, pointing at the
/// light), centred on the world origin like the legacy matrix.
pub fn sun_light_vp(toward: Vec3, extent: f32) -> Mat4 {
    let up = if toward.y.abs() > 0.99 {
        Vec3::Z
    } else {
        Vec3::Y
    };
    Mat4::orthographic_rh(-extent, extent, -extent, extent, 1.0, 190.0)
        * Mat4::look_at_rh(toward * 95.0, Vec3::ZERO, up)
}

/// [`sun_light_vp`] centred on `center` instead of the origin. The centre is snapped to
/// whole shadow-map texels in light space, so a moving centre does not make shadow edges
/// shimmer.
pub fn sun_light_vp_at(toward: Vec3, extent: f32, center: Vec3, texels: u32) -> Mat4 {
    sun_light_vp_deep(toward, extent, center, texels, 95.0)
}

/// [`sun_light_vp_at`] seen from `depth` before the centre, and reaching as far behind it.
pub(crate) fn sun_light_vp_deep(
    toward: Vec3,
    extent: f32,
    center: Vec3,
    texels: u32,
    depth: f32,
) -> Mat4 {
    let up = if toward.y.abs() > 0.99 {
        Vec3::Z
    } else {
        Vec3::Y
    };
    let view = Mat4::look_at_rh(toward * 95.0, Vec3::ZERO, up);
    let texel = (2.0 * extent) / texels.max(1) as f32;
    let local = view.transform_point3(center);
    let snapped = Vec3::new(
        (local.x / texel).round() * texel,
        (local.y / texel).round() * texel,
        local.z,
    );
    let center = view.inverse().transform_point3(snapped);
    Mat4::orthographic_rh(-extent, extent, -extent, extent, 1.0, 2.0 * depth)
        * Mat4::look_at_rh(center + toward * depth, center, up)
}

/// Sun shadow map resolution (the depth target in `render.rs`).
pub const SUN_SHADOW_TEXELS: u32 = 2048;

fn sphere_in_frustum(planes: &[glam::Vec4; 6], center: Vec3, radius: f32) -> bool {
    for p in planes {
        if p.x * center.x + p.y * center.y + p.z * center.z + p.w < -radius {
            return false;
        }
    }
    true
}

/// Where the legacy sun shadow map is seen from. Not quite the direction of the light
/// ([`DEFAULT_SUN_TOWARD`]), which other maps of the same sun use.
const LEGACY_SUN_EYE: Vec3 = Vec3::new(-45.0, 75.0, 35.0);

/// Directions to the sun in the shadow maps of a frame (that of the first directional light, or
/// of the legacy sun of a world without one); none when it casts no shadow.
pub(crate) fn shadow_suns(frame: &RenderFrame) -> [Option<Vec3>; 2] {
    match frame
        .scene_lights
        .iter()
        .find(|l| l.light.kind == LightKind::Directional)
    {
        Some(l) => [l.light.shadows.then_some(-l.direction), None],
        None => [
            Some(Vec3::from_array(DEFAULT_SUN_TOWARD).normalize()),
            frame
                .shadow_center
                .is_none()
                .then(|| LEGACY_SUN_EYE.normalize()),
        ],
    }
}

/// Whether a world authors its lighting: its meshes then use the shared lighting model instead
/// of the legacy flat key light.
pub(crate) fn authored(frame: &RenderFrame) -> bool {
    let env = &frame.environment;
    let sun = |l: &crate::presentation::SceneLight| l.light.kind == LightKind::Directional;
    frame.scene_lights.iter().any(sun)
        || env.ambient.is_some()
        || env.fog.is_some()
        || env.sky.is_some()
}

/// The matrix of the sun 0 shadow map reaching `extent` around the frame's shadow centre.
fn sun_map_vp(frame: &RenderFrame, extent: f32, texels: u32) -> Mat4 {
    let sun = frame
        .scene_lights
        .iter()
        .find(|l| l.light.kind == LightKind::Directional);
    let toward = sun.map_or_else(
        || Vec3::from_array(DEFAULT_SUN_TOWARD).normalize(),
        |l| -l.direction,
    );
    match frame.shadow_center {
        Some(c) => sun_light_vp_at(toward, extent, c, texels),
        None if sun.is_none() => legacy_light_vp(extent),
        None => sun_light_vp(toward, extent),
    }
}

/// The volume of the (widest) sun shadow map for culling meshes, a bit larger than the map; `None` when
/// the sun casts no shadow of them. The centre may still move a little until the frame is drawn.
pub(crate) fn sun_map_for_culling(frame: &RenderFrame) -> Option<Mat4> {
    const LARGER: f32 = 8.0;
    if !authored(frame) || shadow_suns(frame)[0].is_none() {
        return None;
    }
    let map = crate::sun_levels::widest(frame, LARGER, SUN_SHADOW_TEXELS).unwrap_or_else(|| {
        let extent = frame.settings.shadow_extent + LARGER;
        sun_map_vp(frame, extent, SUN_SHADOW_TEXELS)
    });
    // Its depth goes from 0 to 1 over 169 m (the legacy map) or more.
    let deeper = LARGER / 169.0;
    let depth = 1.0 / (1.0 + 2.0 * deeper);
    let widen = Mat4::from_translation(Vec3::Z * (deeper * depth))
        * Mat4::from_scale(Vec3::new(1.0, 1.0, depth));
    Some(widen * map)
}

/// How far from its position a local light can light something.
pub(crate) fn light_reach(light: &crate::presentation::SceneLight) -> f32 {
    let emitter = light
        .light
        .area
        .filter(|_| light.light.kind == LightKind::Area)
        .map_or(0.0, |area| area.size[0].hypot(area.size[1]) * 0.5);
    light.light.range.unwrap_or(1.0) + emitter
}

/// The space around some local lights in cells, each with the lights that may reach a point of it
/// (bit i: light i): what `axiom_lights_at` in lighting.wgsl reads.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
pub(crate) struct LightCells {
    /// The low corner of the first cell, and cells per metre.
    from: [f32; 4],
    /// Cells along x, y and z.
    count: [f32; 4],
    lights: [[u32; 4]; LIGHT_CELLS / 4],
}
const LIGHT_CELLS: usize = 1024;

impl LightCells {
    pub(crate) fn of(lights: &[GpuLocalLight]) -> Self {
        let mut cells = Self::zeroed();
        let boxes = || lights.iter().map(LightReach::of).map(|r| (r.low, r.high));
        let Some((low, high)) = boxes().reduce(|a, b| (a.0.min(b.0), a.1.max(b.1))) else {
            return cells;
        };
        let size = (high - low).max(Vec3::splat(0.01));
        if !(low.is_finite() && size.element_product().is_finite()) {
            // One cell for every point.
            cells.count = [1.0; 4];
            cells.lights[0][0] = u32::MAX >> (GPU_LOCAL_LIGHTS - lights.len());
            return cells;
        }
        // A little more than needed: the shader may round a point at the high end up.
        let cover = |side: f32| (size / side * 1.0001 + 0.01).ceil();
        let mut side = (size.element_product() / LIGHT_CELLS as f32).cbrt();
        while cover(side).element_product() > LIGHT_CELLS as f32 {
            side *= 1.05;
        }
        let count = cover(side);
        cells.from = low.extend(1.0 / side).to_array();
        cells.count = count.extend(0.0).to_array();
        // Far from the origin the corner of a cell is only known roughly.
        let half = side * 0.5 + 1e-6 * low.abs().max(high.abs()).max_element();
        let half = Vec3::splat(half);
        let [nx, ny, nz] = count.to_array().map(|n| n as usize);
        for (bit, light) in lights.iter().map(LightReach::of).enumerate() {
            let first = ((light.low - low) / side - 0.01).floor().max(Vec3::ZERO);
            let last = ((light.high - low) / side + 0.01).floor();
            let [x, y, z] = [0, 1, 2].map(|i| first[i] as usize..=last[i] as usize);
            for z in z.take_while(|z| *z < nz) {
                for y in y.clone().take_while(|y| *y < ny) {
                    for x in x.clone().take_while(|x| *x < nx) {
                        let cell = Vec3::new(x as f32, y as f32, z as f32);
                        if light.enters(low + (cell + 0.5) * side, half) {
                            let i = x + nx * (y + ny * z);
                            cells.lights[i / 4][i % 4] |= 1 << bit;
                        }
                    }
                }
            }
        }
        cells
    }
}

/// Where a local light may shine, with some room for rounding: what `local_light_sample` in
/// lighting.wgsl is not 0 for, inside `render.light.clip`.
struct LightReach {
    at: Vec3,
    range: f32,
    slack: f32,
    /// An area light shines from its rectangle (the axes across, with half the size along each)
    /// to the side of the last axis.
    area: Option<([(Vec3, f32); 2], Vec3)>,
    /// `render.light.clip`: the middle, and the axes with half the size along each.
    clip: Option<(Vec3, [(Vec3, f32); 3])>,
    low: Vec3,
    high: Vec3,
}

impl LightReach {
    fn of(light: &GpuLocalLight) -> Self {
        let xyz = |v: [f32; 4]| Vec3::new(v[0], v[1], v[2]);
        let at = xyz(light.position_range);
        let range = light.position_range[3];
        let slack = 1e-3 + 1e-5 * (at.abs().max_element() + range);
        let range = range + slack;
        let (x, z) = (xyz(light.axis), xyz(light.direction_kind));
        let (mut low, mut high) = (at - range, at + range);
        let area = (light.direction_kind[3] > KIND_SPOT + 0.5).then(|| {
            let [_, _, half, mut up] = light.params;
            if light.direction_kind[3] > KIND_RECT + 0.5 {
                up = half;
            }
            let across = [(x, half + slack), (x.cross(z), up + slack)];
            let size: Vec3 = across.iter().map(|(axis, half)| axis.abs() * *half).sum();
            // Of a half sphere: how far it goes along an axis of the world that it turns from.
            let edge = (Vec3::ONE - z * z).max(Vec3::ZERO).map(f32::sqrt) * range + slack;
            low = at - size - Vec3::select(z.cmple(Vec3::ZERO), Vec3::splat(range), edge);
            high = at + size + Vec3::select(z.cmpge(Vec3::ZERO), Vec3::splat(range), edge);
            (across, z)
        });
        let clip = (light.clip_half[3] > 0.5).then(|| {
            let half = xyz(light.clip_half) + slack;
            let axes = [(x, half.x), (x.cross(z), half.y), (z, half.z)];
            (xyz(light.clip_middle), axes)
        });
        if let Some((middle, axes)) = clip {
            let around: Vec3 = axes.iter().map(|(axis, half)| axis.abs() * *half).sum();
            low = low.max(middle - around);
            high = high.min(middle + around);
        }
        Self {
            at,
            range,
            slack,
            area,
            clip,
            low,
            high: high.max(low),
        }
    }

    /// Into the box around `middle`, `half` to each side: rather once too often than missed.
    fn enters(&self, middle: Vec3, half: Vec3) -> bool {
        let from = middle - self.at;
        let gap = match self.area {
            None => (from.abs() - half).max(Vec3::ZERO),
            Some(([x, y], z)) => {
                let across = |(axis, size): (Vec3, f32)| {
                    (from.dot(axis).abs() - size - half.dot(axis.abs())).max(0.0)
                };
                let (ahead, deep) = (from.dot(z), half.dot(z.abs()));
                if ahead + deep < -self.slack {
                    return false;
                }
                Vec3::new(across(x), across(y), (ahead - deep).max(0.0))
            }
        };
        gap.length_squared() <= self.range * self.range
            && self.clip.is_none_or(|(clip, axes)| {
                axes.iter().all(|(axis, size)| {
                    (middle - clip).dot(*axis).abs() <= size + half.dot(axis.abs())
                })
            })
    }
}

/// The middle of the box a light stays in, and the box around it in the world.
fn clip_box(light: &crate::presentation::SceneLight) -> Option<(Vec3, [Vec3; 2])> {
    let clip = light.light.clip?;
    let axes = [
        light.right,
        light.right.cross(light.direction),
        -light.direction,
    ];
    let along = |v: [f32; 3]| axes[0] * v[0] + axes[1] * v[1] + axes[2] * v[2];
    let middle = light.position + along(clip.offset);
    let half =
        axes[0].abs() * clip.half[0] + axes[1].abs() * clip.half[1] + axes[2].abs() * clip.half[2];
    Some((middle, [middle - half, middle + half]))
}
fn clip_fields(light: &crate::presentation::SceneLight) -> [[f32; 4]; 2] {
    let specular = light.light.specular.unwrap_or(0.0);
    let (Some((middle, _)), Some(clip)) = (clip_box(light), light.light.clip) else {
        return [[0.0, 0.0, 0.0, specular], [0.0; 4]];
    };
    let [x, y, z] = clip.half;
    [middle.extend(specular).to_array(), [x, y, z, 1.0]]
}

impl GpuLocalLight {
    /// A point, spot or area light without a shadow map.
    pub fn of(s: &crate::presentation::SceneLight) -> Self {
        let l = &s.light;
        let (kind, params) = match l.kind {
            LightKind::Spot => {
                let cone = l.spot.expect("validated spot");
                let outer = (cone.outer_degrees.to_radians() * 0.5).cos();
                // smoothstep needs inner > outer; equal angles become a hard edge.
                let inner = (cone.inner_degrees.to_radians() * 0.5)
                    .cos()
                    .max(outer + 1e-4);
                (KIND_SPOT, [inner, outer, 0.0, 0.0])
            }
            LightKind::Area => {
                let area = l.area.expect("validated area");
                let kind = match area.shape {
                    AreaShape::Rect => KIND_RECT,
                    AreaShape::Disk => KIND_DISK,
                };
                (kind, [0.0, 0.0, area.size[0] * 0.5, area.size[1] * 0.5])
            }
            _ => (KIND_POINT, [0.0; 4]),
        };
        let [clip_middle, clip_half] = clip_fields(s);
        let [r, g, b] = l.color;
        Self {
            position_range: s.position.extend(l.range.unwrap_or(1.0)).to_array(),
            color_intensity: [r, g, b, l.intensity],
            direction_kind: s.direction.extend(kind).to_array(),
            params,
            axis: s.right.extend(l.source_radius.unwrap_or(0.0)).to_array(),
            clip_middle,
            clip_half,
        }
    }

    /// Where the light comes from at `p`, from there, and how much of it a surface with the unit
    /// normal `n` gets, without shadows: `local_light_sample` and `axiom_light_clipped` of
    /// lighting.wgsl.
    pub fn sample(&self, p: Vec3, n: Vec3) -> (Vec3, f32) {
        let xyz = |v: [f32; 4]| Vec3::new(v[0], v[1], v[2]);
        let (mut at, axis, right) = (
            xyz(self.position_range),
            xyz(self.direction_kind),
            xyz(self.axis),
        );
        let kind = self.direction_kind[3];
        let [inner, outer, half_x, half_y] = self.params;
        let up = right.cross(axis);
        let local = p - at;
        if kind == KIND_RECT {
            at += right * local.dot(right).clamp(-half_x, half_x)
                + up * local.dot(up).clamp(-half_y, half_y);
        } else if kind == KIND_DISK {
            let planar = local - axis * local.dot(axis);
            at += planar * (half_x / planar.length().max(1e-5)).min(1.0);
        }
        let toward = at - p;
        if self.clip_half[3] > 0.5 {
            let d = p - xyz(self.clip_middle);
            let from = Vec3::new(d.dot(right), d.dot(up), d.dot(axis));
            if from.abs().cmpgt(xyz(self.clip_half)).any() {
                return (toward, 0.0);
            }
        }
        let distance = toward.length();
        let falloff = (1.0 - distance / self.position_range[3]).max(0.0).powi(2);
        let l = (toward + Vec3::splat(1e-5)).normalize_or_zero();
        let mut wrap = (self.axis[3] / distance.max(1e-4)).clamp(0.0, 1.0);
        let mut cone = 1.0;
        if kind == KIND_SPOT {
            let t = ((-l).dot(axis) - outer) / (inner - outer);
            let t = t.clamp(0.0, 1.0);
            cone = t * t * (3.0 - 2.0 * t);
        } else if kind != KIND_POINT {
            wrap = 0.0;
            cone = (-l).dot(axis).max(0.0);
        }
        let ndl = ((n.dot(l) + wrap) / (1.0 + wrap)).max(0.0);
        (toward, falloff * ndl * cone)
    }
}

pub fn pack(frame: &RenderFrame) -> PackedLighting {
    pack_with_texels(frame, SUN_SHADOW_TEXELS)
}

pub fn pack_with_texels(frame: &RenderFrame, sun_texels: u32) -> PackedLighting {
    let extent = frame.settings.shadow_extent;
    let texels = sun_texels.clamp(256, 8192);
    let mut suns = [GpuSun::zeroed(); GPU_SUNS];
    let directional: Vec<_> = frame
        .scene_lights
        .iter()
        .filter(|l| l.light.kind == LightKind::Directional)
        .take(GPU_SUNS)
        .collect();
    let sun_levels = crate::sun_levels::SunLevels::of(frame, texels).unwrap_or_else(|| {
        let only = sun_map_vp(frame, extent, texels);
        crate::sun_levels::SunLevels::one(only)
    });
    let light_vp = sun_levels.maps()[0];
    let (sun_count, shadow) = if directional.is_empty() {
        let toward = Vec3::from_array(DEFAULT_SUN_TOWARD).normalize();
        let [r, g, b] = DEFAULT_SUN_COLOR;
        suns[0] = GpuSun {
            direction_shadow: [toward.x, toward.y, toward.z, 1.0],
            color: [r, g, b, 1.0],
            specular: [1.0; 4],
        };
        (1, true)
    } else {
        for (out, l) in suns.iter_mut().zip(&directional) {
            let toward = -l.direction;
            let c = l.light.color.map(|c| c * l.light.intensity);
            *out = GpuSun {
                direction_shadow: [toward.x, toward.y, toward.z, 0.0],
                color: [c[0], c[1], c[2], l.light.intensity],
                specular: [c[0], c[1], c[2], 0.0],
            };
        }
        let shadow = directional[0].light.shadows;
        suns[0].direction_shadow[3] = f32::from(u8::from(shadow));
        (directional.len(), shadow)
    };

    let mut locals = [GpuLocalLight::zeroed(); GPU_LOCAL_LIGHTS];
    let local_shadows = crate::shadow_local::plan(&frame.scene_lights);
    let view_frustums: Vec<[glam::Vec4; 6]> = frame
        .views
        .iter()
        .map(crate::static_mesh::widest_frustum)
        .chain(
            (frame.views.iter())
                .flat_map(|v| crate::planar::views(&frame.mirrors, v))
                .map(|v| crate::static_mesh::widest_frustum(&v)),
        )
        .collect();
    let camera_anchors: Vec<(Vec3, Vec3)> = frame
        .views
        .iter()
        .map(|v| (v.eye, v.eye + v.forward * 4.0))
        .collect();

    struct Candidate {
        gpu: GpuLocalLight,
        order: usize,
        casts_shadow: bool,
        authored: bool,
        priority: f32,
    }
    let mut candidates: Vec<Candidate> = Vec::new();
    let mut culled_frustum = 0usize;
    let mut order = 0usize;

    let score_light = |pos: Vec3, range: f32, intensity: f32| -> f32 {
        if camera_anchors.is_empty() {
            return intensity * range * range;
        }
        let min_d2 = camera_anchors
            .iter()
            .map(|&(eye, focus)| pos.distance_squared(eye).min(pos.distance_squared(focus)))
            .fold(f32::INFINITY, f32::min);
        (intensity.max(0.05) * range * range) / min_d2.max(0.25)
    };

    for (i, s) in frame.scene_lights.iter().enumerate() {
        let l = &s.light;
        if l.kind == LightKind::Directional {
            continue;
        }
        let mut gpu = GpuLocalLight::of(s);
        let mut casts_shadow = false;
        // Spot / point casters: params.zw = (1 + first shadow face, texel size per meter).
        if let Some(face_texel) = local_shadows.params(i) {
            gpu.params[2..].copy_from_slice(&face_texel);
            casts_shadow = true;
        }
        let range = l.range.unwrap_or(1.0);
        let cull_radius = light_reach(s);
        // Shadow casters use a 1.4x margin so lights just outside the screen that still throw
        // shadows into view stay kept, while distant off-screen shadow casters don't waste slots.
        let effective_radius = if casts_shadow {
            cull_radius * 1.4
        } else {
            cull_radius
        };
        if !view_frustums.is_empty()
            && !view_frustums
                .iter()
                .any(|fr| sphere_in_frustum(fr, s.position, effective_radius))
        {
            culled_frustum += 1;
            continue;
        }
        // Not in view either when the box it stays in is not.
        if let Some((_, [low, high])) = clip_box(s).filter(|_| !view_frustums.is_empty()) {
            let seen = |f: &[glam::Vec4; 6]| crate::static_mesh::aabb_in_frustum(f, low, high);
            if !view_frustums.iter().any(seen) {
                culled_frustum += 1;
                continue;
            }
        }
        candidates.push(Candidate {
            gpu,
            order,
            casts_shadow,
            authored: true,
            priority: score_light(s.position, range, l.intensity),
        });
        order += 1;
    }

    for light in &frame.lights {
        if !view_frustums.is_empty()
            && !view_frustums
                .iter()
                .any(|fr| sphere_in_frustum(fr, light.position, light.radius))
        {
            culled_frustum += 1;
            continue;
        }
        let gpu = GpuLocalLight {
            position_range: [
                light.position.x,
                light.position.y,
                light.position.z,
                light.radius,
            ],
            color_intensity: [
                light.color[0],
                light.color[1],
                light.color[2],
                light.intensity,
            ],
            direction_kind: [0.0, 0.0, 0.0, KIND_POINT],
            params: [0.0; 4],
            axis: [0.0; 4],
            clip_middle: [0.0; 4],
            clip_half: [0.0; 4],
        };
        candidates.push(Candidate {
            gpu,
            order,
            casts_shadow: false,
            authored: false,
            priority: score_light(light.position, light.radius, light.intensity),
        });
        order += 1;
    }

    let total = candidates.len();
    if total > GPU_LOCAL_LIGHTS && !camera_anchors.is_empty() {
        // Priority-sort visible lights: shadow casters first, then highest intensity*range^2/dist^2,
        // breaking ties by authored first and deterministic entity order.
        candidates.sort_by(|a, b| {
            b.casts_shadow
                .cmp(&a.casts_shadow)
                .then_with(|| {
                    b.priority
                        .partial_cmp(&a.priority)
                        .unwrap_or(std::cmp::Ordering::Equal)
                })
                .then_with(|| b.authored.cmp(&a.authored))
                .then_with(|| a.order.cmp(&b.order))
        });
        candidates.truncate(GPU_LOCAL_LIGHTS);
        // Restore deterministic authored order among the kept top-N lights.
        candidates.sort_by_key(|c| c.order);
    }
    let local_count = total.min(GPU_LOCAL_LIGHTS);
    for (slot, cand) in locals
        .iter_mut()
        .zip(candidates.into_iter().take(local_count))
    {
        *slot = cand.gpu;
    }

    let env = &frame.environment;
    let authored = authored(frame);
    // The procedural sky follows sun 0 (the first directional light or the default sun).
    let sky_of = |env: &axiom_core::RenderEnvironment| {
        SkyParams::new(
            env.sky.as_ref(),
            Vec3::from_slice(&suns[0].direction_shadow[..3]),
            [suns[0].color[0], suns[0].color[1], suns[0].color[2]],
        )
    };
    let ambient_of = |env: &axiom_core::RenderEnvironment, sky: &SkyParams| {
        let sky_light = (env.sky_ambient()).map(|k| sky.trilight().map(|c| c.map(|v| v * k)));
        sky_light.or_else(|| env.trilight()).unwrap_or_else(|| {
            let a = frame.settings.accent;
            let tint = [0.85 + a[0] * 0.15, 0.85 + a[1] * 0.15, 0.85 + a[2] * 0.15];
            let sky: [f32; 3] = std::array::from_fn(|i| DEFAULT_AMBIENT_SKY[i] * tint[i]);
            let ground: [f32; 3] = std::array::from_fn(|i| DEFAULT_AMBIENT_GROUND[i] * tint[i]);
            let equator = std::array::from_fn(|i| (sky[i] + ground[i]) * 0.5);
            [sky, equator, ground]
        })
    };
    let fade = frame.environment_fade.as_ref();
    // While two skies mix, `env.sky` is the one that comes.
    let sky_params = sky_of(env);
    let sky_from = (fade.filter(|f| f.mixes_sky())).map(|f| (sky_of(&f.ends[0]), 1.0 - f.t));
    let [sky, equator, ground] = match fade.filter(|f| f.mixes_ambient()) {
        Some(f) => {
            let [from, to] = [0, 1].map(|end| {
                let env = &f.ends[end];
                ambient_of(env, &sky_of(env))
            });
            let mix = |k: usize, i: usize| from[k][i] + (to[k][i] - from[k][i]) * f.t;
            std::array::from_fn(|k| std::array::from_fn(|i| mix(k, i)))
        }
        None => ambient_of(env, &sky_params),
    };
    let fog = match env.fog {
        Some(f) => [f.color[0], f.color[1], f.color[2], f.density * f.density],
        None => [
            DEFAULT_FOG_COLOR[0],
            DEFAULT_FOG_COLOR[1],
            DEFAULT_FOG_COLOR[2],
            DEFAULT_FOG_K,
        ],
    };
    PackedLighting {
        locals,
        local_count,
        dropped: total - local_count,
        culled_frustum,
        suns,
        sun_count,
        shadow,
        light_vp,
        sun_levels,
        ambient: [
            [sky[0], sky[1], sky[2], sun_count as f32],
            [
                equator[0],
                equator[1],
                equator[2],
                f32::from(u8::from(authored)),
            ],
            [ground[0], ground[1], ground[2], 0.0],
        ],
        fog,
        authored,
        sky: sky_params,
        sky_from,
        local_shadows,
    }
}

/// Packs up to `GPU_LOCAL_LIGHTS` (32) local lights around a 360° probe capture `center`
/// without main-camera frustum culling, so reflections capture lamps behind the camera too.
pub fn pack_local_lights_for_point(
    frame: &RenderFrame,
    local_shadows: &crate::shadow_local::LocalShadowPlan,
    center: Vec3,
    far: f32,
) -> ([GpuLocalLight; GPU_LOCAL_LIGHTS], usize) {
    struct Cand {
        gpu: GpuLocalLight,
        order: usize,
        casts_shadow: bool,
        authored: bool,
        priority: f32,
    }
    let mut cands = Vec::new();
    let mut order = 0usize;
    let corner_far = far * 1.732_050_8; // sqrt(3) * far reaches 90-degree capture frustum corners
    let score = |pos: Vec3, range: f32, intensity: f32| -> f32 {
        let d2 = pos.distance_squared(center).max(0.25);
        (intensity.max(0.05) * range * range) / d2
    };
    for (i, s) in frame.scene_lights.iter().enumerate() {
        let l = &s.light;
        if l.kind == LightKind::Directional {
            continue;
        }
        let mut gpu = GpuLocalLight::of(s);
        let mut casts_shadow = false;
        if let Some(face_texel) = local_shadows.params(i) {
            gpu.params[2..].copy_from_slice(&face_texel);
            casts_shadow = true;
        }
        let range = l.range.unwrap_or(1.0);
        if s.position.distance(center) > corner_far + light_reach(s) {
            continue;
        }
        cands.push(Cand {
            gpu,
            order,
            casts_shadow,
            authored: true,
            priority: score(s.position, range, l.intensity),
        });
        order += 1;
    }
    for light in &frame.lights {
        if light.position.distance(center) > corner_far + light.radius {
            continue;
        }
        cands.push(Cand {
            gpu: GpuLocalLight {
                position_range: [
                    light.position.x,
                    light.position.y,
                    light.position.z,
                    light.radius,
                ],
                color_intensity: [
                    light.color[0],
                    light.color[1],
                    light.color[2],
                    light.intensity,
                ],
                direction_kind: [0.0, 0.0, 0.0, KIND_POINT],
                params: [0.0; 4],
                axis: [0.0; 4],
                clip_middle: [0.0; 4],
                clip_half: [0.0; 4],
            },
            order,
            casts_shadow: false,
            authored: false,
            priority: score(light.position, light.radius, light.intensity),
        });
        order += 1;
    }
    if cands.len() > GPU_LOCAL_LIGHTS {
        cands.sort_by(|a, b| {
            b.casts_shadow
                .cmp(&a.casts_shadow)
                .then_with(|| {
                    b.priority
                        .partial_cmp(&a.priority)
                        .unwrap_or(std::cmp::Ordering::Equal)
                })
                .then_with(|| b.authored.cmp(&a.authored))
                .then_with(|| a.order.cmp(&b.order))
        });
        cands.truncate(GPU_LOCAL_LIGHTS);
        cands.sort_by_key(|c| c.order);
    }
    let count = cands.len().min(GPU_LOCAL_LIGHTS);
    let mut locals = [GpuLocalLight::zeroed(); GPU_LOCAL_LIGHTS];
    for (slot, cand) in locals.iter_mut().zip(cands.into_iter().take(count)) {
        *slot = cand.gpu;
    }
    (locals, count)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::presentation::SceneLight;
    use axiom_core::{RenderEnvironment, RenderLight, RenderSettings};
    use serde_json::json;

    pub(crate) fn frame() -> RenderFrame {
        RenderFrame {
            draw_world: true,
            tick: 0,
            settings: RenderSettings::default(),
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
            environment: RenderEnvironment::default(),
            environment_fade: None,
            mirrors: vec![],
            postfx: vec![],
            shadow_center: None,
            debug_overlay: Default::default(),
            debug_lines: vec![],
            probes: vec![],
            declared_env_images: Default::default(),
            lightmaps: Default::default(),
            world_rev: 0,
            world_instance_id: 0,
            probe_bake_epoch: 0,
            probe_bakes: Default::default(),
        }
    }
    pub(crate) fn light(
        id: &str,
        v: serde_json::Value,
        position: Vec3,
        direction: Vec3,
    ) -> SceneLight {
        let light: RenderLight = serde_json::from_value(v).unwrap();
        light.validate().unwrap();
        SceneLight {
            id: id.into(),
            light,
            position,
            direction: direction.normalize(),
            right: Vec3::X,
        }
    }
    fn vfx(x: f32) -> crate::vfx::Light {
        crate::vfx::Light {
            position: Vec3::new(x, 1.0, 0.0),
            radius: 2.0,
            color: [1.0, 0.5, 0.2],
            intensity: 3.0,
            attachment: None,
        }
    }

    #[test]
    fn defaults_reproduce_the_legacy_constants() {
        let p = pack(&frame());
        assert!(!p.authored);
        assert_eq!(p.sun_count, 1);
        assert!(p.shadow);
        let toward = Vec3::new(-0.45, 0.85, 0.35).normalize();
        assert_eq!(
            p.suns[0].direction_shadow,
            [toward.x, toward.y, toward.z, 1.0]
        );
        assert_eq!(p.suns[0].color, [1.12, 1.0, 0.82, 1.0]);
        assert_eq!(p.suns[0].specular, [1.0; 4]);
        assert_eq!(p.light_vp, legacy_light_vp(33.0));
        assert_eq!(p.fog, [0.055, 0.09, 0.12, 0.00012]);
        // Legacy ambient: mix(ground, sky, n.y*0.5+0.5) * (0.85 + accent*0.15).
        let a = RenderSettings::default().accent;
        for (ny, expect) in [(1.0_f32, 1.0_f32), (-1.0, 0.0), (0.0, 0.5), (0.4, 0.7)] {
            let trilight = |i: usize| {
                if ny >= 0.0 {
                    p.ambient[1][i] + (p.ambient[0][i] - p.ambient[1][i]) * ny
                } else {
                    p.ambient[1][i] + (p.ambient[2][i] - p.ambient[1][i]) * -ny
                }
            };
            for i in 0..3 {
                let legacy = (DEFAULT_AMBIENT_GROUND[i]
                    + (DEFAULT_AMBIENT_SKY[i] - DEFAULT_AMBIENT_GROUND[i]) * expect)
                    * (0.85 + a[i] * 0.15);
                assert!((trilight(i) - legacy).abs() < 1e-6, "n.y={ny} channel {i}");
            }
        }
        assert_eq!(p.local_count, 0);
    }

    #[test]
    fn first_directional_light_is_the_shadowed_sun() {
        let mut f = frame();
        f.scene_lights = vec![
            light(
                "fill",
                json!({"kind":"point","range":4}),
                Vec3::ONE,
                -Vec3::Z,
            ),
            light(
                "moon",
                json!({"kind":"directional","color":[0.5,0.5,1],"intensity":0.4,"shadows":true}),
                Vec3::ZERO,
                Vec3::new(0.0, -1.0, -1.0),
            ),
            light(
                "rim",
                json!({"kind":"directional","shadows":true}),
                Vec3::ZERO,
                Vec3::new(1.0, -1.0, 0.0),
            ),
        ];
        let p = pack(&f);
        assert!(p.authored);
        assert_eq!(p.sun_count, 2);
        assert!(p.shadow);
        let toward = Vec3::new(0.0, 1.0, 1.0).normalize();
        assert!((Vec3::from_slice(&p.suns[0].direction_shadow[..3]) - toward).length() < 1e-6);
        assert_eq!(p.suns[0].direction_shadow[3], 1.0);
        assert_eq!(p.suns[0].color[..3], [0.2, 0.2, 0.4]);
        // Others are unshadowed even when they ask for shadows.
        assert_eq!(p.suns[1].direction_shadow[3], 0.0);
        assert_eq!(p.light_vp, sun_light_vp(toward, 33.0));
        assert_eq!(p.local_count, 1);
        // An unshadowed first sun disables the shadow pass.
        f.scene_lights[1].light.shadows = false;
        let p = pack(&f);
        assert!(!p.shadow && p.suns[0].direction_shadow[3] == 0.0);
        // Straight-down suns still give a finite matrix.
        assert!(sun_light_vp(Vec3::Y, 10.0).is_finite());
    }

    #[test]
    fn spot_and_area_parameters() {
        let mut f = frame();
        f.scene_lights = vec![
            light(
                "spot",
                json!({"kind":"spot","range":8,"intensity":3,"source_radius":0.1,"spot":{"inner_degrees":30,"outer_degrees":60}}),
                Vec3::new(0.0, 4.0, 0.0),
                -Vec3::Y,
            ),
            light(
                "hard",
                json!({"kind":"spot","range":8,"spot":{"inner_degrees":40,"outer_degrees":40}}),
                Vec3::ZERO,
                -Vec3::Y,
            ),
            light(
                "panel",
                json!({"kind":"area","range":6,"area":{"shape":"rect","size":[2,1]}}),
                Vec3::ZERO,
                -Vec3::Y,
            ),
            light(
                "disk",
                json!({"kind":"area","range":6,"area":{"shape":"disk","size":[3,3]}}),
                Vec3::ZERO,
                -Vec3::Y,
            ),
        ];
        let p = pack(&f);
        assert!(!p.authored, "local lights alone keep the legacy model");
        let spot = p.locals[0];
        assert_eq!(spot.direction_kind, [0.0, -1.0, 0.0, KIND_SPOT]);
        assert!((spot.params[0] - 15f32.to_radians().cos()).abs() < 1e-6);
        assert!((spot.params[1] - 30f32.to_radians().cos()).abs() < 1e-6);
        assert_eq!(spot.position_range, [0.0, 4.0, 0.0, 8.0]);
        assert_eq!(spot.axis[3], 0.1);
        let hard = p.locals[1];
        assert!(
            hard.params[0] > hard.params[1],
            "smoothstep edges must differ"
        );
        assert_eq!(p.locals[2].direction_kind[3], KIND_RECT);
        assert_eq!(p.locals[2].params[2..], [1.0, 0.5]);
        assert_eq!(p.locals[2].axis[..3], [1.0, 0.0, 0.0]);
        assert_eq!(p.locals[3].direction_kind[3], KIND_DISK);
        assert_eq!(p.locals[3].params[2], 1.5);
    }

    #[test]
    fn shadow_casters_carry_their_face_and_texel_size() {
        let mut f = frame();
        f.scene_lights = vec![
            light(
                "sun",
                json!({"kind":"directional","shadows":true}),
                Vec3::ZERO,
                -Vec3::Y,
            ),
            light(
                "spot",
                json!({"kind":"spot","range":8,"shadows":true,"spot":{"inner_degrees":30,"outer_degrees":60}}),
                Vec3::new(0.0, 4.0, 0.0),
                -Vec3::Y,
            ),
            light(
                "lamp",
                json!({"kind":"point","range":5,"shadows":true}),
                Vec3::ONE,
                -Vec3::Z,
            ),
            light(
                "plain",
                json!({"kind":"point","range":5}),
                Vec3::ONE,
                -Vec3::Z,
            ),
        ];
        let p = pack(&f);
        // Scene light indices 1 and 2 are the casters; GPU slots skip the directional light.
        assert_eq!(p.local_shadows.spot, [Some(1), None]);
        assert_eq!(p.local_shadows.point, [Some(2)]);
        assert_eq!(p.local_shadows.face_count(), 7);
        assert_eq!(p.locals[0].params[2], 1.0);
        assert!(p.locals[0].params[3] > 0.0);
        // Spot cone parameters are untouched.
        assert!((p.locals[0].params[1] - 30f32.to_radians().cos()).abs() < 1e-6);
        assert_eq!(p.locals[1].params[2], 3.0);
        assert!((p.locals[1].params[3] - 2.0 * (1.0 + 6.0 / 512.0) / 512.0).abs() < 1e-7);
        assert_eq!(p.locals[2].params, [0.0; 4], "unshadowed lights keep zero");
        // Without casters nothing changes.
        assert_eq!(pack(&frame()).local_shadows.face_count(), 0);
    }

    #[test]
    fn authored_local_lights_come_before_vfx_and_overflow_is_dropped() {
        let mut f = frame();
        f.lights = (0..20).map(|i| vfx(i as f32)).collect();
        f.scene_lights = (0..20)
            .map(|i| {
                light(
                    &format!("lamp/{i}"),
                    json!({"kind":"point","range":5}),
                    Vec3::new(i as f32, 5.0, 0.0),
                    -Vec3::Z,
                )
            })
            .collect();
        let p = pack(&f);
        assert_eq!(p.local_count, 32);
        assert_eq!(p.dropped, 8);
        for (i, local) in p.locals[..20].iter().enumerate() {
            assert_eq!(local.position_range, [i as f32, 5.0, 0.0, 5.0]);
        }
        for i in 0..12 {
            assert_eq!(p.locals[20 + i].position_range, [i as f32, 1.0, 0.0, 2.0]);
            assert_eq!(p.locals[20 + i].color_intensity, [1.0, 0.5, 0.2, 3.0]);
        }
        // VFX only: the legacy packing (point, fixed radius) is unchanged.
        f.scene_lights.clear();
        let p = pack(&f);
        assert_eq!(p.local_count, 20);
        assert_eq!(p.locals[0].direction_kind, [0.0; 4]);
        assert_eq!(p.locals[0].axis, [0.0; 4]);
    }

    #[test]
    fn environment_overrides_ambient_and_fog() {
        let mut f = frame();
        f.environment = serde_json::from_value(json!({
            "ambient":{"mode":"gradient","sky":[0.2,0.3,0.5],"equator":[0.1,0.1,0.1],"ground":[0.05,0.04,0.03],"intensity":2},
            "fog":{"color":[0.1,0.1,0.2],"density":0.05}
        }))
        .unwrap();
        let p = pack(&f);
        assert!(p.authored);
        assert_eq!(p.ambient[0][..3], [0.4, 0.6, 1.0]);
        assert_eq!(p.ambient[1][..3], [0.2, 0.2, 0.2]);
        assert_eq!(p.ambient[2][..3], [0.1, 0.08, 0.06]);
        assert_eq!(p.ambient[1][3], 1.0);
        assert!((p.fog[3] - 0.0025).abs() < 1e-9);
        // Environment alone keeps the default sun.
        assert_eq!(p.sun_count, 1);
        assert_eq!(p.light_vp, legacy_light_vp(33.0));
    }

    #[test]
    fn no_sky_keeps_the_legacy_background() {
        let p = pack(&frame());
        assert_eq!(p.sky, SkyParams::NONE);
        assert_eq!(p.sky_uniform()[0][3], SKY_NONE);
        assert_eq!(p.sky.radiance(Vec3::Y, true), [0.0; 3]);
    }

    #[test]
    fn gradient_sky_radiance_and_sky_light() {
        let sky: Sky = serde_json::from_value(json!({"mode":"gradient","zenith_color":[0.1,0.2,0.8],"horizon_color":[0.7,0.7,0.7],"ground_color":[0.2,0.1,0.0],"exponent":2,"intensity":0.5})).unwrap();
        let s = SkyParams::new(Some(&sky), Vec3::Y, [1.0; 3]);
        let close = |a: [f32; 3], b: [f32; 3]| a.iter().zip(b).all(|(x, y)| (x - y).abs() < 1e-5);
        assert!(close(s.radiance(Vec3::Y, true), [0.05, 0.1, 0.4]));
        assert!(close(s.radiance(Vec3::X, true), [0.35, 0.35, 0.35]));
        assert!(close(s.radiance(-Vec3::Y, true), [0.1, 0.05, 0.0]));
        // pow(up, exponent): halfway up (y = 0.5) is a quarter of the way to the zenith.
        let mid = s.radiance(Vec3::new(0.75_f32.sqrt(), 0.5, 0.0), false);
        assert!((mid[2] - (0.35 + (0.4 - 0.35) * 0.25)).abs() < 1e-5);
        // A uniform sky gives the same irradiance for every normal.
        let flat: Sky = serde_json::from_value(json!({"mode":"gradient","zenith_color":[0.3,0.4,0.5],"horizon_color":[0.3,0.4,0.5],"ground_color":[0.3,0.4,0.5]})).unwrap();
        for c in SkyParams::new(Some(&flat), Vec3::Y, [1.0; 3]).trilight() {
            assert!(close(c, [0.3, 0.4, 0.5]), "{c:?}");
        }
        // Up sees mostly the zenith, down mostly the ground.
        let [up, equator, down] = s.trilight();
        assert!(up[2] > equator[2] && equator[2] > down[2]);
        assert!(down[0] < equator[0]);

        // ambient: sky = that trilight times its intensity; the sky reaches the shader.
        let mut f = frame();
        f.environment =
            serde_json::from_value(json!({"sky":sky,"ambient":{"mode":"sky","intensity":2}}))
                .unwrap();
        f.environment.validate().unwrap();
        let p = pack(&f);
        assert!(p.authored);
        let expect = SkyParams::new(Some(&sky), p.sky.sun_toward, p.sky.sun_color).trilight();
        for (got, want) in p.ambient.iter().zip(expect) {
            assert!(close([got[0], got[1], got[2]], want.map(|v| v * 2.0)));
        }
        let u = p.sky_uniform();
        assert_eq!(u[0], [0.1, 0.2, 0.8, SKY_GRADIENT]);
        assert_eq!(u[1][3], 2.0);
        assert_eq!(u[2][3], 0.5);
        assert!(u[3][0] > 1.0, "gradient skies have no sun disk");
        // A sky without ambient: sky shown, ambient stays the legacy default.
        f.environment.ambient = None;
        let (sky_only, legacy) = (pack(&f), pack(&frame()));
        for (a, b) in sky_only.ambient.iter().zip(legacy.ambient) {
            assert_eq!(a[..3], b[..3]);
        }
        assert!(sky_only.authored && !legacy.authored);
    }

    /// An environment that fades to one with another kind of sky and ambient.
    #[test]
    fn environments_of_different_modes_mix() {
        let gradient = json!({"mode":"gradient","zenith_color":[0.1,0.2,0.8],
            "horizon_color":[0.9,0.6,0.3],"ground_color":[0.2,0.1,0.05]});
        let procedural = json!({"mode":"procedural"});
        let env = |sky: &serde_json::Value, ambient: serde_json::Value| -> RenderEnvironment {
            serde_json::from_value(json!({"sky":sky,"ambient":ambient})).unwrap()
        };
        let of_sky = || json!({"mode":"sky","intensity":1.5});
        let even = || json!({"mode":"color","color":[0.3,0.2,0.1],"intensity":1});
        let fading = |from: &RenderEnvironment, to: &RenderEnvironment, t: f32| {
            let mut f = frame();
            f.environment = to.clone();
            f.environment_fade = Some(crate::presentation::EnvironmentFade {
                ends: std::sync::Arc::new([from.clone(), to.clone()]),
                t,
            });
            pack(&f)
        };
        let alone = |env: &RenderEnvironment| {
            let mut f = frame();
            f.environment = env.clone();
            pack(&f)
        };
        let between = |from: &RenderEnvironment, to: &RenderEnvironment| {
            let (a, b) = (alone(from), alone(to));
            for t in [0.0, 0.25, 1.0] {
                let got = fading(from, to, t);
                for k in 0..3 {
                    for i in 0..3 {
                        let want = a.ambient[k][i] * (1.0 - t) + b.ambient[k][i] * t;
                        let got = got.ambient[k][i];
                        assert!((got - want).abs() < 1e-5, "{t}: {got} {want}");
                    }
                }
            }
        };
        let (a, b) = (env(&gradient, of_sky()), env(&procedural, of_sky()));
        between(&a, &b);
        between(&b, &a);
        between(&env(&gradient, even()), &a);
        between(&RenderEnvironment::default(), &a);
        let mixed = fading(&a, &b, 0.25);
        assert_eq!(mixed.sky, alone(&b).sky);
        assert_eq!(mixed.sky_from, Some((alone(&a).sky, 0.75)));
        assert_eq!(mixed.sky_uniform()[3][3], 0.75);
        assert_eq!(mixed.sky_from_uniform(), alone(&a).sky_uniform());

        // Skies of one mode, pictures and no sky are not mixed.
        let picture = env(&json!({"mode":"equirectangular","path":"a.hdr"}), of_sky());
        let bare = RenderEnvironment::default();
        for (from, to) in [
            (&a, &a),
            (&b, &b),
            (&a, &picture),
            (&picture, &a),
            (&bare, &a),
        ] {
            let p = fading(from, to, 0.25);
            assert_eq!((p.sky_from, p.sky_uniform()[3][3]), (None, 0.0));
        }
        let to_picture = fading(&a, &picture, 0.25);
        assert_eq!(to_picture.ambient, alone(&picture).ambient);
        let even_sky = env(&gradient, even());
        for (from, to) in [(&even_sky, &picture), (&picture, &even_sky)] {
            assert_eq!(fading(from, to, 0.25).ambient, alone(to).ambient);
        }

        // A probe that takes the scene anew on a change sees each step of the fade.
        let signature = |from: &RenderEnvironment, to: &RenderEnvironment, t: f32| {
            let mut f = frame();
            f.environment = to.clone();
            f.environment_fade = Some(crate::presentation::EnvironmentFade {
                ends: std::sync::Arc::new([from.clone(), to.clone()]),
                t,
            });
            crate::ibl::frame_world_signature(&f)
        };
        let (early, late) = (signature(&a, &b, 0.25), signature(&a, &b, 0.5));
        assert!(early.sky != late.sky && early.scene != late.scene);
        let (early, late) = [0.25, 0.5].map(|t| signature(&even_sky, &a, t)).into();
        assert!(early.sky == late.sky && early.scene != late.scene);
    }

    #[test]
    fn procedural_sky_follows_the_sun() {
        let sky = Sky::preset("procedural").unwrap();
        let toward = |deg: f32| {
            let r = deg.to_radians();
            Vec3::new(r.cos(), r.sin(), 0.0)
        };
        let noon = SkyParams::new(Some(&sky), toward(60.0), [1.0; 3]);
        let dusk = SkyParams::new(Some(&sky), toward(2.0), [1.0, 0.7, 0.4]);
        let night = SkyParams::new(Some(&sky), toward(-30.0), [0.2; 3]);
        assert_eq!(noon.mode, SKY_PROCEDURAL);
        // Blue zenith by day, much darker at night; a warm horizon at sunset.
        assert!(noon.zenith[2] > noon.zenith[0] && noon.zenith[2] > 0.5);
        assert!(night.zenith[2] < 0.05);
        assert!(dusk.horizon[0] > dusk.horizon[2]);
        assert!(noon.horizon[2] > noon.horizon[0]);
        // The disk only where the sun is, and only with `disk`.
        let at_sun = noon.radiance(toward(60.0), true);
        let without = noon.radiance(toward(60.0), false);
        let away = noon.radiance(toward(120.0), true);
        assert!(at_sun[0] > without[0] + 5.0);
        assert!(away[0] < without[0]);
        // No disk when its size is 0.
        let bare = SkyParams::new(
            Some(&Sky::Procedural {
                sun_size_degrees: 0.0,
                atmosphere: 1.0,
                ground_color: [0.2; 3],
                exposure: 1.0,
            }),
            toward(60.0),
            [1.0; 3],
        );
        assert_eq!(
            bare.radiance(toward(60.0), true),
            bare.radiance(toward(60.0), false)
        );
        // sun_size_degrees is the disk's diameter: full inside 0.4 x size from the centre,
        // nothing beyond 0.6 x size, for small and large disks alike.
        for size in [0.5_f32, 3.0] {
            let s = SkyParams::new(
                Some(&Sky::Procedural {
                    sun_size_degrees: size,
                    atmosphere: 1.0,
                    ground_color: [0.2; 3],
                    exposure: 1.0,
                }),
                toward(60.0),
                [1.0; 3],
            );
            let disk = |offset: f32| {
                let d = toward(60.0 + offset);
                s.radiance(d, true)[0] - s.radiance(d, false)[0]
            };
            assert!((disk(0.0) - 12.0).abs() < 1e-3, "{size}: {}", disk(0.0));
            assert!((disk(0.4 * size) - 12.0).abs() < 1e-2, "{size}");
            assert_eq!(disk(0.6 * size), 0.0, "{size}");
        }
        // The sun of the frame is sun 0: the first directional light.
        let mut f = frame();
        f.environment = serde_json::from_value(json!({"sky":{"mode":"procedural"}})).unwrap();
        f.scene_lights = vec![light(
            "sun",
            json!({"kind":"directional","color":[1,0.9,0.8],"intensity":2}),
            Vec3::ZERO,
            Vec3::new(0.0, -1.0, -1.0),
        )];
        let p = pack(&f);
        assert!((p.sky.sun_toward - Vec3::new(0.0, 1.0, 1.0).normalize()).length() < 1e-5);
        assert_eq!(p.sky.sun_color, [2.0, 1.8, 1.6]);
        assert!(p.authored);
    }

    #[test]
    fn frustum_culls_behind_camera_and_sorts_by_distance_priority() {
        let mut f = frame();
        f.views.push(crate::presentation::RenderView {
            id: "cam".into(),
            eye: Vec3::new(0.0, 2.0, 10.0),
            forward: -Vec3::Z,
            up: Vec3::Y,
            camera: axiom_core::Camera::perspective(),
            instances: vec![],
        });
        // 5 lights behind the camera (z = 40, range = 3 -> completely behind camera).
        for i in 0..5 {
            f.scene_lights.push(light(
                &format!("behind/{i}"),
                json!({"kind":"point","range":3.0,"intensity":5.0}),
                Vec3::new(i as f32, 2.0, 40.0),
                -Vec3::Z,
            ));
        }
        // 35 far lights in front (z = -60) + 2 very close bright lights (z = 4).
        for i in 0..35 {
            f.scene_lights.push(light(
                &format!("far/{i}"),
                json!({"kind":"point","range":4.0,"intensity":1.0}),
                Vec3::new((i as f32 - 17.0) * 0.5, 2.0, -60.0),
                -Vec3::Z,
            ));
        }
        f.scene_lights.push(light(
            "near/a",
            json!({"kind":"point","range":6.0,"intensity":3.0}),
            Vec3::new(-1.0, 2.0, 4.0),
            -Vec3::Z,
        ));
        f.scene_lights.push(light(
            "near/b",
            json!({"kind":"point","range":6.0,"intensity":3.0}),
            Vec3::new(1.0, 2.0, 4.0),
            -Vec3::Z,
        ));
        let p = pack(&f);
        assert_eq!(p.culled_frustum, 5);
        assert_eq!(p.local_count, 32);
        assert_eq!(p.dropped, 5);
        // Both nearby lights MUST be kept ahead of the far ones!
        let has_near_a = p.locals[..32].iter().any(|l| {
            (l.position_range[0] + 1.0).abs() < 1e-4 && (l.position_range[2] - 4.0).abs() < 1e-4
        });
        let has_near_b = p.locals[..32].iter().any(|l| {
            (l.position_range[0] - 1.0).abs() < 1e-4 && (l.position_range[2] - 4.0).abs() < 1e-4
        });
        assert!(
            has_near_a && has_near_b,
            "nearby lights must survive priority sorting"
        );
    }

    /// A probe captures all round: a lamp the camera does not see lights its picture too.
    #[test]
    fn a_probe_capture_is_lit_by_lamps_behind_the_camera() {
        let mut frame = frame();
        frame.scene_lights.push(light(
            "lamp",
            json!({"kind":"point","range":5.0,"shadows":true}),
            Vec3::new(0.0, 2.0, 60.0),
            -Vec3::Z,
        ));
        let mut packed = Vec::new();
        for forward in [-Vec3::Z, Vec3::Z] {
            frame.views = vec![crate::presentation::RenderView {
                id: "cam".into(),
                eye: Vec3::ZERO,
                forward,
                up: Vec3::Y,
                camera: axiom_core::Camera::perspective(),
                instances: vec![],
            }];
            let lighting = pack(&frame);
            packed.push((
                lighting.local_count,
                pack_local_lights_for_point(
                    &frame,
                    &lighting.local_shadows,
                    Vec3::new(0.0, 2.0, 58.0),
                    10.0,
                ),
            ));
        }
        assert_eq!((packed[0].0, packed[1].0), (0, 1));
        assert_eq!(packed[0].1 .1, 1);
        assert_eq!(packed[0].1, packed[1].1);
    }

    #[test]
    fn the_highlight_of_a_light_reaches_the_shader_with_and_without_a_box() {
        let mut frame = frame();
        let clip = json!({"half":[1.0,1.0,1.0]});
        for lamp in [
            json!({"kind":"point","range":5.0}),
            json!({"kind":"point","range":5.0,"specular":0.25}),
            json!({"kind":"point","range":5.0,"specular":0.5,"clip":clip}),
            json!({"kind":"point","range":5.0,"clip":clip}),
        ] {
            frame
                .scene_lights
                .push(light("lamp", lamp, Vec3::Y, -Vec3::Y));
        }
        let packed = pack(&frame);
        let packed = packed.locals[..4].iter();
        let packed: Vec<_> = packed.map(|l| (l.clip_middle[3], l.clip_half[3])).collect();
        assert_eq!(packed, [(0.0, 0.0), (0.25, 0.0), (0.5, 1.0), (0.0, 1.0)]);
    }

    /// A lamp in the ceiling (its local z is up) whose box is the room below it.
    #[test]
    fn a_clipped_light_is_dropped_when_its_box_is_out_of_view() {
        let mut frame = frame();
        let clip = json!({"half":[4.0,3.0,1.5],"offset":[0.0,0.0,-1.5]});
        let lamp = json!({"kind":"area","range":30.0,"area":{"shape":"rect","size":[1.0,1.0]},"clip":clip});
        frame
            .scene_lights
            .push(light("lamp", lamp, Vec3::Y * 3.0, -Vec3::Y));
        frame.scene_lights[0].right = Vec3::X;
        let (middle, bounds) = clip_box(&frame.scene_lights[0]).unwrap();
        assert!(middle.distance(Vec3::Y * 1.5) < 1e-5);
        // Local y is -z here: right x direction.
        assert!(bounds[0].distance(Vec3::new(-4.0, 0.0, -3.0)) < 1e-5);
        assert!(bounds[1].distance(Vec3::new(4.0, 3.0, 3.0)) < 1e-5);
        let mut lit = |eye: Vec3, forward: Vec3| {
            frame.views = vec![crate::presentation::RenderView {
                id: "view".into(),
                eye,
                forward,
                up: Vec3::Y,
                camera: axiom_core::Camera::perspective(),
                instances: vec![],
            }];
            pack(&frame).local_count
        };
        // The lamp reaches both; the room is only in one of them.
        assert_eq!(lit(Vec3::new(0.0, 1.5, 10.0), -Vec3::Z), 1);
        assert_eq!(lit(Vec3::new(0.0, 1.5, 10.0), Vec3::Z), 0);

        // At the side of a view that is much wider than high.
        let mut wide = axiom_core::Camera::perspective();
        wide.viewport = [0.0, 0.0, 1.0, 0.25];
        frame.views = vec![crate::presentation::RenderView {
            id: "view".into(),
            eye: Vec3::new(-40.0, 1.5, 10.0),
            forward: -Vec3::Z,
            up: Vec3::Y,
            camera: wide,
            instances: vec![],
        }];
        assert_eq!(pack(&frame).local_count, 1);
        frame.views[0].camera.viewport[3] = 1.0;
        assert_eq!(pack(&frame).local_count, 0);
    }

    /// The light of an area light starts at its corners, not at the middle of its sides.
    #[test]
    fn an_area_light_reaches_as_far_from_its_corners() {
        let mut frame = frame();
        frame.scene_lights.push(light(
            "panel",
            json!({"kind":"area","range":2.0,"area":{"shape":"rect","size":[6.0,8.0]}}),
            Vec3::ZERO,
            -Vec3::Z,
        ));
        assert_eq!(light_reach(&frame.scene_lights[0]), 7.0);
        let plan = pack(&frame).local_shadows;
        // Half a side reaches 6 m, a corner 7 m.
        let far = 10.0;
        let lit = |beyond: f32| {
            let at = Vec3::X * (far * 3.0_f32.sqrt() + beyond);
            pack_local_lights_for_point(&frame, &plan, at, far).1
        };
        assert_eq!((lit(6.5), lit(7.5)), (1, 0));
    }

    /// What the real `sun_shadow` says at `points` (place and normal), with shadow maps that hold
    /// one wall each across the light, at `walls` (clip depth).
    pub(crate) fn sun_shadow_at(
        (device, queue): &(wgpu::Device, wgpu::Queue),
        globals: &crate::render::Globals,
        walls: &[f32],
        points: &[[[f32; 4]; 2]],
    ) -> Vec<f32> {
        use wgpu::util::DeviceExt;
        let source = [
            include_str!("lighting.wgsl"),
            include_str!("toon.wgsl"),
            include_str!("shadow.wgsl"),
            "fn axiom_local_shadow(l: LocalLight, p: vec3<f32>, n: vec3<f32>) -> f32 { return 1.0; }
struct Point { p: vec4<f32>, n: vec4<f32> }
@group(0) @binding(3) var<storage, read_write> points: array<Point>;
@compute @workgroup_size(1) fn shade() {
    for (var i = 0u; i < arrayLength(&points); i = i + 1u) {
        let p = points[i].p.xyz;
        points[i].p.w = sun_shadow(g.light_vp * vec4<f32>(p, 1.0), p, points[i].n.xyz);
    }
}",
        ]
        .concat();
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("sun shadow readback"),
            source: wgpu::ShaderSource::Wgsl(source.into()),
        });
        let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: None,
            layout: None,
            module: &module,
            entry_point: Some("shade"),
            compilation_options: Default::default(),
            cache: None,
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            compare: Some(wgpu::CompareFunction::LessEqual),
            ..Default::default()
        });
        let map = crate::sun_levels::SunMap::new(device, SUN_SHADOW_TEXELS, walls.len());
        let uniform = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: None,
            contents: bytemuck::bytes_of(globals),
            usage: wgpu::BufferUsages::UNIFORM,
        });
        let storage = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: None,
            contents: bytemuck::cast_slice(points),
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
        });
        let readback = device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: storage.size(),
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let entry = |binding, resource| wgpu::BindGroupEntry { binding, resource };
        let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &pipeline.get_bind_group_layout(0),
            entries: &[
                entry(0, uniform.as_entire_binding()),
                entry(1, wgpu::BindingResource::TextureView(&map.all)),
                entry(2, wgpu::BindingResource::Sampler(&sampler)),
                entry(3, storage.as_entire_binding()),
            ],
        });
        let mut encoder = device.create_command_encoder(&Default::default());
        for (view, wall) in map.layers.iter().zip(walls) {
            encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: None,
                color_attachments: &[],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(*wall),
                        store: wgpu::StoreOp::Store,
                    }),
                    stencil_ops: None,
                }),
                timestamp_writes: None,
                occlusion_query_set: None,
            });
        }
        {
            let mut pass = encoder.begin_compute_pass(&Default::default());
            pass.set_pipeline(&pipeline);
            pass.set_bind_group(0, &bind, &[]);
            pass.dispatch_workgroups(1, 1, 1);
        }
        encoder.copy_buffer_to_buffer(&storage, 0, &readback, 0, storage.size());
        queue.submit([encoder.finish()]);
        let slice = readback.slice(..);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |r| tx.send(r).unwrap());
        device.poll(wgpu::Maintain::Wait);
        rx.recv().unwrap().unwrap();
        let bytes = slice.get_mapped_range();
        let values: &[f32] = bytemuck::cast_slice(&bytes);
        values.iter().skip(3).step_by(8).copied().collect()
    }
    pub(crate) fn gpu() -> Option<(wgpu::Device, wgpu::Queue)> {
        let instance = wgpu::Instance::new(&Default::default());
        let adapter = pollster::block_on(instance.request_adapter(&Default::default()));
        let Some(adapter) = adapter else {
            eprintln!("skipping sun shadow readback: no GPU adapter");
            return None;
        };
        Some(pollster::block_on(adapter.request_device(&Default::default(), None)).unwrap())
    }

    /// The real `sun_shadow` against a shadow map that holds one wall across the light: what is
    /// close behind the wall is in its shadow, and the wall itself is lit at any angle.
    #[test]
    fn the_sun_shadow_starts_close_behind_what_casts_it() {
        let Some(gpu) = gpu() else {
            return;
        };
        // Behind the wall (m), and the normal there.
        let points = [
            [[0.0, 0.0, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0]],
            [[0.0, 0.0, 0.0, 0.0], [0.0, 0.98, 0.199, 0.0]],
            [[0.0, 0.0, -0.05, 0.0], [0.0, 1.0, 0.0, 0.0]],
            [[0.0, 0.0, -0.15, 0.0], [0.0, 0.0, 1.0, 0.0]],
            [[0.0, 0.0, -0.4, 0.0], [0.0, 0.0, 1.0, 0.0]],
        ];
        let shade = |extent: f32, authored: bool| -> Vec<f32> {
            let light_vp = sun_light_vp(Vec3::Z, extent);
            let mut globals = crate::render::Globals::zeroed();
            globals.light_vp = light_vp.to_cols_array_2d();
            globals.suns[0].direction_shadow = [0.0, 0.0, 1.0, 1.0];
            globals.ambient[1][3] = f32::from(u8::from(authored));
            let wall = light_vp.project_point3(Vec3::ZERO).z;
            sun_shadow_at(&gpu, &globals, &[wall], &points)
        };
        for extent in [13.0, 33.0] {
            assert_eq!(shade(extent, true), [1.0, 1.0, 0.0, 0.0, 0.0], "{extent}");
        }
        // A coarse map keeps more distance, but never more than the old bias of 0.34 m.
        assert_eq!(shade(600.0, true)[..2], [1.0, 1.0]);
        assert_eq!(shade(600.0, true)[4], 0.0);
        // The look of worlds without authored lighting stays.
        assert_eq!(shade(13.0, false), [1.0, 1.0, 1.0, 1.0, 0.0]);
    }

    /// `GpuLocalLight::sample` says what the shader does.
    #[test]
    fn the_light_of_a_lamp_is_the_same_here_and_in_the_shader() {
        use wgpu::util::DeviceExt;
        let Some((device, queue)) = gpu() else {
            return;
        };
        let lamp = |v: serde_json::Value| {
            let toward = Vec3::new(0.2, -1.0, 0.1);
            let mut light = light("lamp", v, Vec3::new(0.3, 2.0, -0.2), toward);
            light.right = Vec3::Z.reject_from_normalized(light.direction).normalize();
            GpuLocalLight::of(&light)
        };
        let lamps = [
            lamp(json!({"kind":"point","range":5})),
            lamp(json!({"kind":"point","range":5,"source_radius":0.8})),
            lamp(json!({"kind":"spot","range":6,"spot":{"inner_degrees":30,"outer_degrees":80}})),
            {
                // The shader takes no radius from an area lamp, whatever is written there.
                let area = json!({"shape":"rect","size":[1.5,0.5]});
                let mut lamp = lamp(json!({"kind":"area","range":4,"area":area}));
                lamp.axis[3] = 0.8;
                lamp
            },
            lamp(json!({"kind":"area","range":4,"area":{"shape":"disk","size":[1.2,1.2]}})),
            lamp(json!({"kind":"point","range":5,
                "clip":{"half":[1.0,0.7,1.5],"offset":[0.2,0.1,-0.5]}})),
        ];
        let mut globals = crate::render::Globals::zeroed();
        globals.lights[..lamps.len()].copy_from_slice(&lamps);
        let mut points: Vec<[[f32; 4]; 2]> = vec![];
        for i in 0..64 {
            let turn = i as f32 * 2.4;
            let p = Vec3::new(turn.cos(), 0.0, turn.sin()) * (i as f32 * 0.045);
            let p = p.with_y((i % 5) as f32 * 0.6);
            let n = Vec3::new((turn * 1.7).sin() * 0.6, 1.0, (turn * 0.9).cos() * 0.6);
            points.push([
                p.extend(0.0).to_array(),
                n.normalize().extend(0.0).to_array(),
            ]);
        }
        let source = [
            include_str!("lighting.wgsl"),
            "fn axiom_local_shadow(l: LocalLight, p: vec3<f32>, n: vec3<f32>) -> f32 { return 1.0; }
@group(0) @binding(1) var<storage, read> points: array<array<vec4<f32>, 2>>;
@group(0) @binding(2) var<storage, read_write> lit: array<f32>;
@compute @workgroup_size(1) fn shade() {
    let count = arrayLength(&points);
    for (var i = 0u; i < arrayLength(&lit); i = i + 1u) {
        let point = points[i % count];
        let s = local_light_sample(g.lights[i / count], point[0].xyz, point[1].xyz);
        lit[i] = s.falloff * s.ndl * s.cone;
        if axiom_light_clipped(i / count, point[0].xyz) { lit[i] = 0.0; }
    }
}",
        ]
        .concat();
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: None,
            source: wgpu::ShaderSource::Wgsl(source.into()),
        });
        let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: None,
            layout: None,
            module: &module,
            entry_point: Some("shade"),
            compilation_options: Default::default(),
            cache: None,
        });
        let buffer = |contents: &[u8], usage| {
            device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: None,
                contents,
                usage,
            })
        };
        let blank = vec![0.0f32; lamps.len() * points.len()];
        let uniform = buffer(bytemuck::bytes_of(&globals), wgpu::BufferUsages::UNIFORM);
        let input = buffer(bytemuck::cast_slice(&points), wgpu::BufferUsages::STORAGE);
        let lit = buffer(
            bytemuck::cast_slice(&blank),
            wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
        );
        let read = buffer(
            bytemuck::cast_slice(&blank),
            wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
        );
        let entries: Vec<_> = [&uniform, &input, &lit]
            .into_iter()
            .zip(0..)
            .map(|(buffer, binding)| wgpu::BindGroupEntry {
                binding,
                resource: buffer.as_entire_binding(),
            })
            .collect();
        let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &pipeline.get_bind_group_layout(0),
            entries: &entries,
        });
        let mut encoder = device.create_command_encoder(&Default::default());
        {
            let mut pass = encoder.begin_compute_pass(&Default::default());
            pass.set_pipeline(&pipeline);
            pass.set_bind_group(0, &bind, &[]);
            pass.dispatch_workgroups(1, 1, 1);
        }
        encoder.copy_buffer_to_buffer(&lit, 0, &read, 0, lit.size());
        queue.submit([encoder.finish()]);
        read.slice(..)
            .map_async(wgpu::MapMode::Read, |r| r.unwrap());
        device.poll(wgpu::Maintain::Wait);
        let bytes = read.slice(..).get_mapped_range();
        let shown: &[f32] = bytemuck::cast_slice(&bytes);
        let mut dark = 0;
        for (l, lamp) in lamps.iter().enumerate() {
            let mut some = 0;
            for (i, [p, n]) in points.iter().enumerate() {
                let here = lamp
                    .sample(Vec3::from_slice(&p[..3]), Vec3::from_slice(&n[..3]))
                    .1;
                let there = shown[l * points.len() + i];
                assert!((here - there).abs() < 2e-4, "{l} {i}: {here} {there}");
                some += usize::from(here > 0.01);
                dark += usize::from(here == 0.0);
            }
            assert!(some > 8, "{l}: {some}");
        }
        assert!(dark > 20, "{dark}");
    }

    /// At any point the cell has at least the lights that `local_light_sample` is not 0 for, and
    /// not simply all.
    #[test]
    fn a_cell_has_the_lights_that_reach_its_points() {
        let mut seed = 7u32;
        let mut random = |low: f32, high: f32| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            low + (high - low) * (seed >> 8) as f32 / (1 << 24) as f32
        };
        let xyz = |v: [f32; 4]| Vec3::new(v[0], v[1], v[2]);
        let (mut listed, mut reaching, mut all) = (0, 0, 0);
        for round in 0..200 {
            let spread = [3.0, 12.0, 60.0][round % 3];
            let mut vec = |r: f32| Vec3::new(random(-r, r), random(-r, r), random(-r, r));
            let far = vec(300.0);
            let lights: Vec<GpuLocalLight> = (0..1 + round % GPU_LOCAL_LIGHTS)
                .map(|i| {
                    let turn = glam::Quat::from_scaled_axis(vec(3.0));
                    let at = far + vec(spread) * Vec3::new(1.0, 0.2, 1.0);
                    let (size, clip) = (vec(3.0).abs(), vec(3.0).abs());
                    GpuLocalLight {
                        position_range: at.extend(0.2 + size.z).to_array(),
                        color_intensity: [1.0; 4],
                        direction_kind: (turn * Vec3::NEG_Z).extend((i % 4) as f32).to_array(),
                        params: [0.0, 0.0, size.x, size.y],
                        axis: (turn * Vec3::X).extend(0.0).to_array(),
                        clip_middle: (at + vec(1.0)).extend(1.0).to_array(),
                        clip_half: clip.extend(f32::from(u8::from(i % 8 > 3))).to_array(),
                    }
                })
                .collect();
            let cells = LightCells::of(&lights);
            assert!(xyz(cells.count).element_product() <= LIGHT_CELLS as f32);
            for k in 0..400 {
                let near = &lights[k % lights.len()];
                let p = xyz(near.position_range) + vec(near.position_range[3] * 1.2);
                let mut reached = 0u32;
                for (i, light) in lights.iter().enumerate() {
                    let (x, z) = (xyz(light.axis), xyz(light.direction_kind));
                    let within = |d: Vec3| Vec3::new(d.dot(x), d.dot(x.cross(z)), d.dot(z));
                    let clipped = light.clip_half[3] > 0.5
                        && within(p - xyz(light.clip_middle))
                            .abs()
                            .cmpgt(xyz(light.clip_half))
                            .any();
                    let mut from = within(p - xyz(light.position_range));
                    let [_, _, a, b] = light.params;
                    let kind = light.direction_kind[3];
                    if kind == KIND_RECT {
                        from -= from.clamp(Vec3::new(-a, -b, 0.0), Vec3::new(a, b, 0.0));
                    } else if kind == KIND_DISK {
                        let planar = from.with_z(0.0);
                        from -= planar * (a / planar.length().max(1e-5)).min(1.0);
                    }
                    let behind = kind > 1.5 && from.z <= 0.0;
                    if from.length() < light.position_range[3] && !behind && !clipped {
                        reached |= 1 << i;
                    }
                }
                // As the shader does.
                let (from, count) = (xyz(cells.from), xyz(cells.count));
                let cell = ((p - from) * cells.from[3]).floor();
                let mut bits = 0;
                if cell.cmpge(Vec3::ZERO).all() && cell.cmplt(count).all() {
                    let i = (cell.x + count.x * (cell.y + count.y * cell.z)) as usize;
                    bits = cells.lights[i / 4][i % 4];
                }
                assert_eq!(reached & !bits, 0, "{reached:b} {bits:b} at {p}");
                listed += bits.count_ones();
                reaching += reached.count_ones();
                all += lights.len() as u32;
            }
        }
        assert!(reaching > 20_000, "{reaching}");
        assert!(listed < all / 2, "{listed} of {all}, {reaching} reach");
    }

    #[test]
    fn a_small_light_at_the_edge_of_a_cell_of_a_wide_grid() {
        let lamp = |x: f32, range: f32| GpuLocalLight {
            position_range: [x, 0.0, 0.0, range],
            ..Zeroable::zeroed()
        };
        // Of each width but the first, some corner is off by more than the light has room for.
        for width in [250_116.5, 79_954.29, 95_425.53, 107_857.31, 147_491.45] {
            let ends = [lamp(-width, 1.0), lamp(width, 1.0)];
            let grid = LightCells::of(&ends);
            let (from, count) = (grid.from[0], grid.count[0]);
            let mut reached = 0;
            for edge in 1..count as usize {
                for (light, point) in [(-0.004, 0.004), (0.004, -0.004)] {
                    let edge = from + edge as f32 / grid.from[3];
                    let (at, p) = (edge + light, edge + point);
                    if (p - at).abs() >= 0.01 {
                        continue;
                    }
                    reached += 1;
                    let cells = LightCells::of(&[ends[0], ends[1], lamp(at, 0.01)]);
                    assert_eq!((cells.from, cells.count), (grid.from, grid.count));
                    let row = |v: f32| ((v - cells.from[1]) * cells.from[3]).floor();
                    let (x, yz) = (((p - from) * cells.from[3]).floor(), row(0.0));
                    let i = (x + count * (yz + cells.count[1] * yz)) as usize;
                    assert_ne!(cells.lights[i / 4][i % 4] & 4, 0, "{at} {p}");
                }
            }
            assert!(reached > 200, "{reached}");
        }
    }

    /// The cells at the corners of the box around a light are out of its reach.
    #[test]
    fn a_cell_has_no_light_that_only_its_box_touches() {
        let mut light = GpuLocalLight::zeroed();
        light.position_range = [0.0, 0.0, 0.0, 10.0];
        let cells = LightCells::of(&[light]);
        let [x, y, z] = [0, 1, 2].map(|i| cells.count[i] as usize);
        let bits = |i: usize| cells.lights[i / 4][i % 4];
        assert_eq!(bits(0), 0);
        assert_eq!(bits(x * y * z - 1), 0);
        assert_eq!(bits(x / 2 + x * (y / 2 + y * (z / 2))), 1);
    }

    #[test]
    fn cells_of_no_light_and_of_lights_without_bounds() {
        assert_eq!(LightCells::of(&[]), LightCells::zeroed());
        let mut light = GpuLocalLight::zeroed();
        light.position_range = [0.0, 0.0, 0.0, f32::INFINITY];
        let cells = LightCells::of(&[light; 3]);
        assert_eq!((cells.from, cells.lights[0][0]), ([0.0; 4], 0b111));
        // One without any size, and one far away from it.
        light.position_range = [5.0, 5.0, 5.0, 0.0];
        LightCells::of(&[light]);
        let mut far = light;
        far.position_range = [90_000.0, 5.0, 5.0, 1.0];
        LightCells::of(&[light, far]);
        // A small one at the high end of a wide grid.
        light.position_range = [100.0, 0.0, 0.0, 0.01];
        far.position_range = [-267_690.0, 0.0, 0.0, 0.01];
        let cells = LightCells::of(&[light, far]);
        let x = ((100.003 - cells.from[0]) * cells.from[3]).floor();
        assert!(x < cells.count[0], "{x} of {}", cells.count[0]);
        assert_eq!(cells.lights[x as usize / 4][x as usize % 4], 1);
    }
}
