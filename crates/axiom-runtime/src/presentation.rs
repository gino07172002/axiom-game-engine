//! Immutable renderer input. This module contains no gameplay state or genre types.
use axiom_core::{Camera, MeshPart, RenderSettings};
use bytemuck::{Pod, Zeroable};
use glam::{Mat4, Vec3};
use serde::{Deserialize, Serialize};

/// Debug shading mode for visual inspection (`F2`, `debug.overlay`, `snapshot`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DebugShading {
    #[default]
    Lit,
    Unlit,
    Normals,
    UvChecker,
    Wireframe,
}
impl DebugShading {
    pub fn as_shader_mode(self) -> f32 {
        match self {
            Self::Lit => 0.0,
            Self::Unlit => 1.0,
            Self::Normals => 2.0,
            Self::UvChecker => 3.0,
            Self::Wireframe => 4.0,
        }
    }
    pub fn next(self) -> Self {
        match self {
            Self::Lit => Self::Normals,
            Self::Normals => Self::UvChecker,
            Self::UvChecker => Self::Wireframe,
            Self::Wireframe => Self::Unlit,
            Self::Unlit => Self::Lit,
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Self::Lit => "lit",
            Self::Unlit => "unlit",
            Self::Normals => "normals",
            Self::UvChecker => "uv_checker",
            Self::Wireframe => "wireframe",
        }
    }
}

/// Active debug render overlays (G-09).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DebugOverlay {
    #[serde(default)]
    pub shading: DebugShading,
    #[serde(default)]
    pub colliders: bool,
    #[serde(default)]
    pub lights: bool,
    #[serde(default)]
    pub zones: bool,
    #[serde(default)]
    pub walkable: bool,
    #[serde(default)]
    pub waypoints: bool,
    #[serde(default)]
    pub camera_trail: bool,
    #[serde(default)]
    pub probes: bool,
}
impl DebugOverlay {
    pub fn any_gizmos(&self) -> bool {
        self.colliders
            || self.lights
            || self.zones
            || self.walkable
            || self.waypoints
            || self.camera_trail
            || self.probes
    }
    pub fn parse_tokens(tokens: &[String]) -> anyhow::Result<Self> {
        let mut out = Self::default();
        for raw in tokens {
            for part in raw.split(',').map(str::trim).filter(|s| !s.is_empty()) {
                match part.to_ascii_lowercase().as_str() {
                    "lit" => out.shading = DebugShading::Lit,
                    "unlit" => out.shading = DebugShading::Unlit,
                    "normals" | "normal" => out.shading = DebugShading::Normals,
                    "uv" | "uv_checker" => out.shading = DebugShading::UvChecker,
                    "wireframe" | "wire" => out.shading = DebugShading::Wireframe,
                    "colliders" | "collider" | "obstacles" => out.colliders = true,
                    "lights" | "light" => out.lights = true,
                    "zones" | "zone" => out.zones = true,
                    "walkable" | "ramps" | "stairs" => out.walkable = true,
                    "waypoints" | "nav" => out.waypoints = true,
                    "camera_trail" | "trail" | "camera" => out.camera_trail = true,
                    "probes" | "probe" | "ibl" => out.probes = true,
                    "all" => {
                        out.colliders = true;
                        out.lights = true;
                        out.zones = true;
                        out.walkable = true;
                        out.waypoints = true;
                        out.camera_trail = true;
                        out.probes = true;
                    }
                    other => anyhow::bail!(
                        "unknown debug overlay mode '{other}' (expected lit|unlit|normals|uv_checker|wireframe|colliders|lights|zones|walkable|waypoints|camera_trail|probes|all)"
                    ),
                }
            }
        }
        Ok(out)
    }
}

/// One 3D line segment rendered by the debug overlay pass.
#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub struct DebugVertex {
    pub position: [f32; 3],
    pub color: [f32; 4],
}

#[derive(Clone, Copy, Debug)]
pub struct DebugLine {
    pub start: [f32; 3],
    pub end: [f32; 3],
    pub color: [f32; 4],
}
impl DebugLine {
    pub fn push_aabb(out: &mut Vec<Self>, min: [f32; 3], max: [f32; 3], color: [f32; 4]) {
        let c = [
            [min[0], min[1], min[2]],
            [max[0], min[1], min[2]],
            [max[0], min[1], max[2]],
            [min[0], min[1], max[2]],
            [min[0], max[1], min[2]],
            [max[0], max[1], min[2]],
            [max[0], max[1], max[2]],
            [min[0], max[1], max[2]],
        ];
        const EDGES: [(usize, usize); 12] = [
            (0, 1),
            (1, 2),
            (2, 3),
            (3, 0),
            (4, 5),
            (5, 6),
            (6, 7),
            (7, 4),
            (0, 4),
            (1, 5),
            (2, 6),
            (3, 7),
        ];
        for (a, b) in EDGES {
            out.push(Self {
                start: c[a],
                end: c[b],
                color,
            });
        }
    }
    pub fn push_circle(
        out: &mut Vec<Self>,
        center: Vec3,
        u: Vec3,
        v: Vec3,
        radius: f32,
        segments: usize,
        color: [f32; 4],
    ) {
        let segs = segments.max(8);
        let step = std::f32::consts::TAU / segs as f32;
        for i in 0..segs {
            let a0 = i as f32 * step;
            let a1 = (i + 1) as f32 * step;
            let p0 = center + (u * a0.cos() + v * a0.sin()) * radius;
            let p1 = center + (u * a1.cos() + v * a1.sin()) * radius;
            out.push(Self {
                start: p0.to_array(),
                end: p1.to_array(),
                color,
            });
        }
    }
    pub fn push_sphere(out: &mut Vec<Self>, center: Vec3, radius: f32, color: [f32; 4]) {
        Self::push_circle(out, center, Vec3::X, Vec3::Z, radius, 20, color);
        Self::push_circle(out, center, Vec3::X, Vec3::Y, radius, 20, color);
        Self::push_circle(out, center, Vec3::Z, Vec3::Y, radius, 20, color);
    }
}
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub struct Instance {
    pub model: [[f32; 4]; 4],
    pub color: [f32; 4],
    pub material: [f32; 4],
}
impl Instance {
    pub fn new(model: Mat4, color: [f32; 3], emission: f32, grid: bool) -> Self {
        Self {
            model: model.to_cols_array_2d(),
            color: [color[0], color[1], color[2], 1.0],
            material: [emission, f32::from(grid), 0.0, 0.0],
        }
    }
    pub fn part(parent: Mat4, p: &MeshPart) -> Self {
        Self::new(parent * p.transform.matrix(), p.color, p.emission, p.grid)
    }
}
/// `render.surface` as the shaders read it (cube `material.zw`, mesh `params.zw`):
/// (metallic, smoothness + 1), `[0, 0]` = no surface (the unchanged look).
pub fn surface_params(surface: Option<axiom_core::RenderSurface>) -> [f32; 2] {
    surface.map_or([0.0; 2], |s| [s.metallic, s.smoothness + 1.0])
}
/// The view of the editor's Scene camera, which may look at a room from behind its walls.
pub(crate) const EDITOR_SCENE_VIEW: &str = "editor.orbit";
#[derive(Clone)]
pub struct RenderView {
    pub id: String,
    pub eye: Vec3,
    pub forward: Vec3,
    pub up: Vec3,
    pub camera: Camera,
    pub instances: Vec<Instance>,
}
impl RenderView {
    /// World → screen for this view inside `screen` (respects the camera viewport).
    /// Returns None behind the camera or outside the view's viewport.
    pub fn project(&self, point: Vec3, screen: [f32; 4]) -> Option<[f32; 2]> {
        let [sx, sy, sw, sh] = screen;
        let [x, y, w, h] = self.camera.viewport;
        let (vx, vy, vw, vh) = (sx + x * sw, sy + y * sh, w * sw, h * sh);
        let aspect = vw / vh.max(1.0);
        let projection = match self.camera.projection {
            axiom_core::Projection::Perspective { fov_degrees } => Mat4::perspective_rh(
                fov_degrees.to_radians(),
                aspect,
                self.camera.near,
                self.camera.far,
            ),
            axiom_core::Projection::Orthographic { height } => Mat4::orthographic_rh(
                -height * aspect * 0.5,
                height * aspect * 0.5,
                -height * 0.5,
                height * 0.5,
                self.camera.near,
                self.camera.far,
            ),
        };
        let clip = projection
            * Mat4::look_at_rh(self.eye, self.eye + self.forward, self.up)
            * point.extend(1.0);
        if clip.w <= 0.0 || !clip.is_finite() {
            return None;
        }
        let ndc = clip.truncate() / clip.w;
        if ndc.x.abs() > 1.0 || ndc.y.abs() > 1.0 {
            return None;
        }
        Some([vx + (ndc.x + 1.0) * vw * 0.5, vy + (1.0 - ndc.y) * vh * 0.5])
    }
}
/// Meshes that give way to a view close by (`camera.follow.near_fade`). Those of one view do so for
/// every view that has a near fade.
pub struct NearFade {
    /// ID of the [`RenderView`] they fade for.
    pub view: String,
    /// Meters from the eye: all there from the first, gone at the second.
    pub range: [f32; 2],
    /// IDs of the entities with the meshes.
    pub meshes: std::sync::Arc<std::collections::BTreeSet<String>>,
    /// More of them.
    pub held: Vec<String>,
}
pub struct RenderFrame {
    /// False: no world view is visible (editor Scene tab hidden); only the interface is drawn
    /// over a cleared background (no shadow, world, VFX or post passes, no engine.preview).
    pub draw_world: bool,
    pub tick: u64,
    pub settings: RenderSettings,
    pub instances: Vec<Instance>,
    pub views: Vec<RenderView>,
    pub meshes: Vec<MeshFrame>,
    pub near_fades: Vec<NearFade>,
    /// `render.rooms`, by which the renderer leaves out meshes that have `pass_bounds`.
    pub rooms: Option<std::sync::Arc<crate::rooms::Rooms>>,
    pub shaders: std::sync::Arc<crate::shader::Prepared>,
    /// The materials that do not show their authored values: `render.material_values`, and
    /// [`RenderFrame::set_material_parameter`] in `extract`.
    pub materials: crate::material_values::FrameMaterials,
    pub cube_materials: Vec<(std::ops::Range<u32>, String)>,
    pub vfx: crate::vfx::Frame,
    /// VFX particle lights (point lights, fixed radius); packed after `scene_lights`.
    pub lights: Vec<crate::vfx::Light>,
    /// Enabled `render.light` entities in authored entity order.
    pub scene_lights: Vec<SceneLight>,
    /// `render.environment` (default = legacy ambient and fog).
    pub environment: axiom_core::RenderEnvironment,
    /// While `render.set_environment` fades: its two ends. `environment` is between them where
    /// one environment can say that; skies and ambients of different modes are mixed from here.
    pub environment_fade: Option<EnvironmentFade>,
    /// Enabled `render.planar_reflection` entities in active scenes.
    pub mirrors: Vec<crate::planar::SceneMirror>,
    pub postfx: Vec<crate::postfx::Volume>,
    /// Centre of the sun shadow box (None = the world origin, the legacy behaviour). Set by a
    /// system in `extract` (e.g. the action camera focus) so far-away areas keep sun shadows.
    pub shadow_center: Option<Vec3>,
    /// Active debug shading & gizmo overlay settings (G-09).
    pub debug_overlay: DebugOverlay,
    /// 3D world-space debug lines drawn in the debug line pass when non-empty.
    pub debug_lines: Vec<DebugLine>,
    /// Enabled `render.reflection_probe` entities in active scenes (Phase E1).
    pub probes: Vec<SceneProbe>,
    /// All declared `.hdr`/`.png` environment/probe paths in the world (including disabled probes
    /// and inactive scenes) for strict headless screenshot validation.
    pub declared_env_images: std::sync::Arc<std::collections::BTreeSet<String>>,
    /// The atlases and weights of `render.lightmaps`.
    pub lightmaps: crate::lightmap::FrameLightmaps,
    /// World revision driving change tracking.
    pub world_rev: u64,
    /// Unique per-world-instance ID (changes on world switch / Restart; preserved across same-world
    /// reconcile) so a fresh world never inherits an outgoing world's `OnLoad` reflection probes.
    pub world_instance_id: u64,
    /// Incremented by `render.bake_probes` to force re-baking all active probes.
    pub probe_bake_epoch: u64,
    /// How often `render.bake_probes` named each probe, by ID.
    pub probe_bakes: std::sync::Arc<std::collections::BTreeMap<String, u64>>,
}
/// A `render.set_environment` with a `duration` on its way.
#[derive(Clone, Debug)]
pub struct EnvironmentFade {
    /// From and to.
    pub ends: std::sync::Arc<[axiom_core::RenderEnvironment; 2]>,
    /// How far it is, between 0 and 1.
    pub t: f32,
}
impl EnvironmentFade {
    /// Whether the two skies are drawn over each other: a gradient and a procedural one. A sky
    /// from a picture, or none, takes turns with the other at once.
    pub fn mixes_sky(&self) -> bool {
        use axiom_core::Sky::{Gradient, Procedural};
        matches!(
            [&self.ends[0].sky, &self.ends[1].sky],
            [Some(Gradient { .. }), Some(Procedural { .. })]
                | [Some(Procedural { .. }), Some(Gradient { .. })]
        )
    }
    /// Whether the ambient is between what the two ends give, as their modes differ or the light
    /// of two skies meets.
    pub fn mixes_ambient(&self) -> bool {
        let ambient = |end: usize| &self.ends[end].ambient;
        let of_picture = |end: usize| {
            let end = &self.ends[end];
            end.sky_ambient().is_some()
                && matches!(end.sky, Some(axiom_core::Sky::Equirectangular { .. }))
        };
        let mode = |end: usize| ambient(end).as_ref().map(std::mem::discriminant);
        !of_picture(0)
            && !of_picture(1)
            && (mode(0) != mode(1) || self.mixes_sky() && self.sky_ambient())
    }
    /// Whether an end takes its ambient from the sky.
    pub fn sky_ambient(&self) -> bool {
        self.ends.iter().any(|end| end.sky_ambient().is_some())
    }
}
/// One authored reflection probe in world space.
#[derive(Clone, Debug)]
pub struct SceneProbe {
    pub id: String,
    pub probe: axiom_core::RenderReflectionProbe,
    pub position: Vec3,
}
/// One authored light in world space. `direction` is where it shines (entity -Z),
/// `right` the entity +X axis, at a right angle to it (orients area rectangles and clip boxes).
#[derive(Clone, Debug)]
pub struct SceneLight {
    pub id: String,
    pub light: axiom_core::RenderLight,
    pub position: Vec3,
    pub direction: Vec3,
    pub right: Vec3,
}
/// The direction and the right of a light at `model`, at a right angle to each other also where a
/// parent of uneven scale skews the axes.
pub(crate) fn light_axes(model: &Mat4) -> (Vec3, Vec3) {
    let direction = model.transform_vector3(-Vec3::Z).normalize_or(-Vec3::Y);
    let right = model
        .transform_vector3(Vec3::X)
        .reject_from_normalized(direction);
    let right = right.normalize_or(direction.any_orthonormal_vector());
    (direction, right)
}
/// Which pictures have a mesh. A model that is far from the cameras can have a simpler one in its
/// place ([`crate::static_mesh::MeshLod`]): then the frame has both.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum DrawnBy {
    /// The cameras, the mirrors and the shadow maps of the frame, but no probe capture: what a
    /// probe shows must not depend on where the cameras are.
    Cameras,
    #[default]
    All,
    /// Probe captures only.
    Probes,
}

pub struct MeshFrame {
    pub id: String,
    /// That of a `render.static_mesh` has no vertices of its own; see `vertices`.
    pub asset: std::sync::Arc<axiom_animation::Asset>,
    /// Shared so static meshes reuse one buffer across frames; the renderer skips the
    /// upload when the same buffer is presented again.
    pub vertices: std::sync::Arc<Vec<axiom_animation::SkinnedVertex>>,
    pub model: Mat4,
    pub material: Option<String>,
    pub material_slots: Option<std::sync::Arc<axiom_core::MaterialSlots>>,
    /// The entity's `render.surface` (reflections; used when the world authors lighting).
    pub surface: Option<axiom_core::RenderSurface>,
    /// Primitives (asset materials) not drawn: one bit per material.
    pub hidden: axiom_animation::PartMask,
    /// `render.toon` / `render.outline` / `render.decal`, resolved at runtime build.
    pub style: Option<std::sync::Arc<crate::mesh_style::MeshStyle>>,
    /// This frame's face and decal-projector spaces (bone world matrices, else `model`);
    /// identity without a style.
    pub style_space: [Mat4; 2],
    /// Whether this mesh casts shadows into sun & local shadow maps (default true).
    pub cast_shadow: bool,
    /// False: it is only here for its shadow (`render.static_mesh.cast_shadow: "only"`).
    pub shown: bool,
    pub drawn_by: DrawnBy,
    /// True for immutable static meshes whose GPU vertex/index/texture buffers may be shared
    /// across instances referencing the same asset key.
    pub static_geometry: bool,
    /// `render.lightmap` of the entity (static and procedural meshes only).
    pub lightmap: Option<std::sync::Arc<crate::lightmap::MeshLightmap>>,
    /// World-space `(min, max)` of a mesh that some passes may not need: no camera saw it when it
    /// was culled (it is here for its shadow or for a reflection probe), or there are `rooms`. The
    /// renderer leaves it out of the camera and shadow passes that cannot show these bounds.
    /// `None`: it is drawn in all of them.
    pub pass_bounds: Option<(Vec3, Vec3)>,
}

impl MeshFrame {
    /// The `render.shaders` material primitive `index` draws with (`None` = built-in shading).
    pub fn material_for(&self, index: usize) -> Option<&str> {
        mesh_material(
            self.material.as_deref(),
            self.material_slots.as_deref(),
            self.asset.materials[index].name.as_deref(),
            index,
        )
    }
}

pub(crate) fn mesh_material<'a>(
    material: Option<&'a str>,
    slots: Option<&'a axiom_core::MaterialSlots>,
    name: Option<&str>,
    index: usize,
) -> Option<&'a str> {
    slots
        .and_then(|slots| slots.slot(name, index))
        .unwrap_or(material)
}
