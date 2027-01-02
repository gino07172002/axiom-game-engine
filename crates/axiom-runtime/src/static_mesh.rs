//! First-class static GLB / glTF mesh component (`render.static_mesh`) and asset library
//! (`render.mesh_library`) (G-01 / G-06 / G-18).
//!
//! Loads unskinned glTF/GLB assets once into a content-keyed cache, pre-bakes node hierarchy
//! transforms into rest-pose `SkinnedVertex` buffers and local AABBs, performs frustum
//! culling per frame, and submits directly to `MeshRenderer` with zero CPU skinning and zero
//! `animation.player` quota consumption.
use crate::collision::{Solid, MAX_SOLID_TRIANGLES};
use crate::presentation::{DrawnBy, MeshFrame, RenderFrame, RenderView};
use crate::world::{ActionMap, RuntimeRegistry, RuntimeState, RuntimeSystem};
use anyhow::{ensure, Context, Result};
use axiom_animation::{
    import::{self, ImportOptions},
    Asset, PartMask, SkinnedVertex,
};
use axiom_core::{SystemDescriptor, World};
use glam::{Mat4, Vec3, Vec4};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::any::Any;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{
    atomic::{AtomicU8, AtomicUsize, Ordering},
    Arc, Mutex, OnceLock,
};

pub const LIBRARY: &str = "render.mesh_library";
pub const COMPONENT: &str = "render.static_mesh";
pub const SYSTEM: &str = "static_mesh.prepare";

pub const MAX_LIBRARY_MESHES: usize = 512;
pub const MAX_STATIC_ENTITIES: usize = 2048;
const MAX_SCENE_STATIC_VERTICES: usize = 2_000_000;
/// Above this the cache drops what no world uses; what is in use stays, up to a full library.
const STATIC_CACHE_ENTRIES: usize = 64;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MeshLibrary {
    #[serde(default)]
    pub meshes: BTreeMap<String, MeshSource>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MeshSource {
    pub path: PathBuf,
    #[serde(default)]
    pub external: bool,
    #[serde(default)]
    pub options: ImportOptions,
}

/// `render.static_mesh.cast_shadow`: `true`, `false` or `"only"`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "Value", into = "Value")]
pub enum CastShadow {
    #[default]
    Yes,
    No,
    /// It has a shadow and is not seen itself.
    Only,
}

impl TryFrom<Value> for CastShadow {
    type Error = String;
    fn try_from(v: Value) -> std::result::Result<Self, String> {
        match v {
            Value::Bool(true) => Ok(Self::Yes),
            Value::Bool(false) => Ok(Self::No),
            Value::String(s) if s == "only" => Ok(Self::Only),
            v => Err(format!("cast_shadow is true, false or \"only\", not {v}")),
        }
    }
}

impl From<CastShadow> for Value {
    fn from(cast: CastShadow) -> Self {
        match cast {
            CastShadow::Yes => Value::Bool(true),
            CastShadow::No => Value::Bool(false),
            CastShadow::Only => "only".into(),
        }
    }
}

/// What `render.static_mesh` shows from `distance` on in place of its `mesh`.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MeshLod {
    /// In metres from the nearest camera to the box around the model, as through a lens of
    /// [`LOD_FOV`]: one that zooms in counts as nearer.
    pub distance: f32,
    /// Key in the `render.mesh_library` resource. None: nothing is shown from there on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mesh: Option<String>,
    /// Its own places in the atlases of the `render.lightmap` of the entity, one for each
    /// layer. None: it has the same TEXCOORD_1 as `mesh` of the component.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub lightmap_scale_offsets: Vec<[f32; 4]>,
}

pub const MAX_LODS: usize = 4;
/// The vertical field of view that `MeshLod::distance` is for.
pub const LOD_FOV: f32 = 60.0;
/// A camera comes this much nearer than `MeshLod::distance` before the finer model is back: one
/// that stands there and shakes does not make it flicker.
const LOD_BACK: f32 = 0.9;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StaticMesh {
    /// Key in the `render.mesh_library` resource.
    pub mesh: String,
    #[serde(default)]
    pub cast_shadow: CastShadow,
    /// Optional material / mesh / node group names to hide.
    #[serde(default)]
    pub hidden: Vec<String>,
    /// Optional semantic tags (e.g. `wall_exterior`, `room:hall`, `furniture`).
    #[serde(default)]
    pub tags: Vec<String>,
    /// Simpler models for further away, the nearest first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub lods: Vec<MeshLod>,
}

impl MeshLibrary {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            self.meshes.len() <= MAX_LIBRARY_MESHES,
            "render.mesh_library supports at most {MAX_LIBRARY_MESHES} meshes"
        );
        for (id, src) in &self.meshes {
            axiom_core::valid_id(id)?;
            ensure!(
                !src.path.as_os_str().is_empty(),
                "mesh source '{id}' path must not be empty"
            );
        }
        Ok(())
    }
}

impl StaticMesh {
    pub fn validate(&self) -> Result<()> {
        axiom_core::valid_id(&self.mesh)?;
        ensure!(
            self.hidden.len() <= 64 && self.hidden.iter().all(|h| !h.is_empty() && h.len() <= 128),
            "render.static_mesh hidden supports at most 64 non-empty names"
        );
        ensure!(
            self.tags.len() <= 32 && self.tags.iter().all(|t| !t.is_empty() && t.len() <= 64),
            "render.static_mesh tags supports at most 32 non-empty tags"
        );
        ensure!(
            self.lods.len() <= MAX_LODS,
            "render.static_mesh has at most {MAX_LODS} lods"
        );
        let mut before = 0.0;
        for (i, lod) in self.lods.iter().enumerate() {
            ensure!(
                lod.distance.is_finite() && lod.distance > before && lod.distance <= 100_000.0,
                "render.static_mesh lods/{i}: distance must be above {before} (that of the lod before) and at most 100000"
            );
            before = lod.distance;
            match &lod.mesh {
                Some(mesh) => axiom_core::valid_id(mesh)?,
                None => ensure!(
                    i + 1 == self.lods.len(),
                    "render.static_mesh lods/{i}: only the last one can be without a mesh"
                ),
            }
            let fits = |v: &[f32; 4]| {
                v.iter().all(|v| v.is_finite() && v.abs() <= 1024.0) && v[0] != 0.0 && v[1] != 0.0
            };
            ensure!(
                lod.lightmap_scale_offsets.iter().all(fits),
                "render.static_mesh lods/{i}: lightmap_scale_offsets are numbers within -1024..1024 whose scale is not 0"
            );
        }
        Ok(())
    }
}

struct BakedStaticMesh {
    /// Without its vertices: `vertices` has what is left of them.
    asset: Arc<Asset>,
    vertices: Arc<Vec<SkinnedVertex>>,
    local_min: Vec3,
    local_max: Vec3,
    /// Its surface and its hull as colliders, made when one asks for them.
    solids: [OnceLock<Result<Arc<Solid>, String>>; 2],
}

impl BakedStaticMesh {
    fn surface(&self) -> Result<Solid> {
        let triangles = self.asset.indices.len() / 3;
        ensure!(
            triangles <= MAX_SOLID_TRIANGLES,
            "a model for a collider has at most {MAX_SOLID_TRIANGLES} triangles, this one {triangles}: use a simpler one"
        );
        Solid::of_mesh(&self.vertices, &self.asset.indices)
    }
    fn solid(&self, hull: bool) -> Result<Arc<Solid>> {
        let made = self.solids[usize::from(hull)].get_or_init(|| {
            let surface = self.surface();
            let solid = if hull {
                surface.and_then(|s| s.hull())
            } else {
                surface
            };
            solid.map(Arc::new).map_err(|e| format!("{e:#}"))
        });
        made.clone().map_err(anyhow::Error::msg)
    }
}

/// The entry `mesh` of the library of a world.
pub(crate) fn source(world: &World, mesh: &str) -> Result<MeshSource> {
    let entry = world.resources.get(LIBRARY);
    let entry = entry.and_then(|v| v.get("meshes")?.get(mesh));
    let entry = entry.with_context(|| format!("unknown mesh '{mesh}' in {LIBRARY}"))?;
    Ok(serde_json::from_value(entry.clone())?)
}

/// A model as a collider: its surface or the hull around it.
pub(crate) fn solid(source: &MeshSource, hull: bool) -> Result<Arc<Solid>> {
    load_cached(source)?.solid(hull)
}

static STATIC_MESH_CACHE: Mutex<BTreeMap<u64, Arc<BakedStaticMesh>>> = Mutex::new(BTreeMap::new());

fn bake_static_asset(mut asset: Asset) -> Result<BakedStaticMesh> {
    let globals = &asset.skeleton.rest_global;
    let mut matrices = Vec::with_capacity(globals.len());
    let mut normals = Vec::with_capacity(globals.len());
    for (g, b) in globals.iter().zip(&asset.skeleton.source.bones) {
        let m = *g * b.inverse_bind;
        let inv_t = m.inverse().transpose();
        matrices.push(m);
        normals.push(if inv_t.is_finite() { inv_t } else { m });
    }
    let mut vertices = Vec::with_capacity(asset.vertices.len());
    let mut local_min = Vec3::splat(f32::INFINITY);
    let mut local_max = Vec3::splat(f32::NEG_INFINITY);
    for v in &asset.vertices {
        let mut p = Vec3::ZERO;
        let mut n = Vec3::ZERO;
        let mut t = Vec3::ZERO;
        let base_t = Vec3::new(v.tangent[0], v.tangent[1], v.tangent[2]);
        for (&j, w) in v.joints.iter().zip(v.weights) {
            if w > 0.0 {
                p += matrices[j].transform_point3(v.position) * w;
                n += normals[j].transform_vector3(v.normal) * w;
                t += matrices[j].transform_vector3(base_t) * w;
            }
        }
        let n_unit = n.try_normalize().unwrap_or(Vec3::Y);
        let t_ortho = (t - n_unit * n_unit.dot(t))
            .try_normalize()
            .unwrap_or_else(|| {
                let helper = if n_unit.y.abs() < 0.9 {
                    Vec3::Y
                } else {
                    Vec3::X
                };
                n_unit.cross(helper).normalize_or(Vec3::X)
            });
        local_min = local_min.min(p);
        local_max = local_max.max(p);
        vertices.push(SkinnedVertex {
            position: p,
            normal: n_unit,
            uv: v.uv,
            tangent: [t_ortho.x, t_ortho.y, t_ortho.z, v.tangent[3]],
            uv1: v.uv1,
        });
    }
    if !local_min.is_finite() {
        local_min = Vec3::ZERO;
        local_max = Vec3::ZERO;
    }
    // Bones and weights are two thirds of them, and nothing moves these any more.
    asset.vertices = vec![];
    Ok(BakedStaticMesh {
        asset: Arc::new(asset),
        vertices: Arc::new(vertices),
        local_min,
        local_max,
        solids: Default::default(),
    })
}

fn load_cached(source: &MeshSource) -> Result<Arc<BakedStaticMesh>> {
    let bytes = import::read_asset(&source.path)
        .with_context(|| format!("read static mesh {}", source.path.display()))?;
    let sig = import::signature(&source.path, &bytes, &source.options);
    let known = |sig| STATIC_MESH_CACHE.lock().ok()?.get(&sig).cloned();
    if let Some(hit) = sig.and_then(known) {
        return Ok(hit);
    }
    let asset = import::load_bytes(&source.path, &bytes, &source.options)?;
    let baked = Arc::new(bake_static_asset(asset)?);
    if let (Some(sig), Ok(mut cache)) = (sig, STATIC_MESH_CACHE.lock()) {
        if cache.len() >= STATIC_CACHE_ENTRIES {
            cache.retain(|_, v| Arc::strong_count(v) > 1);
        }
        if cache.len() < MAX_LIBRARY_MESHES {
            cache.insert(sig, baked.clone());
        }
    }
    Ok(baked)
}

/// `all`: each of the names has to be one of the model.
fn hidden_mask(asset: &Asset, hidden: &[String], all: bool) -> Result<PartMask> {
    let mut mask: PartMask = [0; 4];
    if hidden.is_empty() {
        return Ok(mask);
    }
    for name in hidden {
        let mut matched = false;
        for (i, m) in asset.materials.iter().enumerate() {
            if m.id == *name
                || m.name.as_deref() == Some(name.as_str())
                || m.groups.iter().any(|g| g == name)
            {
                if i < 256 {
                    mask[i / 64] |= 1u64 << (i % 64);
                }
                matched = true;
            }
        }
        ensure!(
            matched || !all,
            "render.static_mesh hidden: unknown part '{name}'"
        );
    }
    Ok(mask)
}

/// A model as one entity shows it.
struct Look {
    mesh_id: String,
    baked: Arc<BakedStaticMesh>,
    hidden: PartMask,
    style: Option<Arc<crate::mesh_style::MeshStyle>>,
    lightmap: Option<Arc<crate::lightmap::MeshLightmap>>,
}

struct StaticEntry {
    slot: usize,
    full: Look,
    cast_shadow: CastShadow,
    /// From which distance on, and what then.
    lods: Vec<(f32, Option<Look>)>,
    /// How many of `lods` were passed when a camera last looked. Only for the picture.
    passed: AtomicU8,
    /// The box around all of its models.
    bounds: (Vec3, Vec3),
}

impl StaticEntry {
    /// What is shown to cameras that are `distance` away; None: nothing.
    fn look(&self, distance: f32) -> Option<&Look> {
        let before = usize::from(self.passed.load(Ordering::Relaxed));
        let is_past = |(i, (from, _)): (usize, &(f32, Option<Look>))| {
            distance >= if i < before { from * LOD_BACK } else { *from }
        };
        let passed = self.lods.iter().enumerate().rposition(is_past);
        let passed = passed.map_or(0, |i| i + 1);
        self.passed.store(passed as u8, Ordering::Relaxed);
        match passed {
            0 => Some(&self.full),
            i => self.lods[i - 1].1.as_ref(),
        }
    }
}

/// How far a box is from the nearest of `views`, as [`MeshLod::distance`] counts.
fn lod_distance(views: &[RenderView], min: Vec3, max: Vec3) -> f32 {
    let usual = (LOD_FOV.to_radians() * 0.5).tan();
    let from = |view: &RenderView| match view.camera.projection {
        axiom_core::Projection::Perspective { fov_degrees } => {
            let away = view.eye.distance(view.eye.clamp(min, max));
            away * (fov_degrees.to_radians() * 0.5).tan() / usual
        }
        // Things are as large as at the distance where a lens shows as much.
        axiom_core::Projection::Orthographic { height } => height * 0.5 / usual,
    };
    views.iter().map(from).fold(f32::INFINITY, f32::min)
}

pub struct StaticMeshSystem {
    entries: Vec<StaticEntry>,
    rooms: Option<Arc<crate::rooms::Rooms>>,
}

impl StaticMeshSystem {
    pub fn assets(&self) -> impl Iterator<Item = (&str, &str, &Arc<Asset>)> {
        self.entries
            .iter()
            .map(|e| &e.full)
            .map(|l| (l.mesh_id.as_str(), l.mesh_id.as_str(), &l.baked.asset))
    }

    /// Of each entity its model and the simpler ones.
    pub fn entity_assets<'a>(
        &'a self,
        state: &'a RuntimeState,
    ) -> impl Iterator<Item = (&'a str, &'a str, &'a Arc<Asset>)> {
        self.entries.iter().flat_map(move |e| {
            let id = state.compiled.entities[e.slot].id.as_str();
            let lods = e.lods.iter().filter_map(|(_, look)| look.as_ref());
            let looks = std::iter::once(&e.full).chain(lods);
            looks.map(move |l| (id, l.mesh_id.as_str(), &l.baked.asset))
        })
    }
}

/// What a view can show on any screen: the actual aspect is not known yet, so this takes a
/// super-ultrawide one (3.6 covers 32:9 monitors), wider still for a flat viewport.
pub(crate) fn widest_frustum(view: &RenderView) -> [Vec4; 6] {
    frustum_planes(view, widest_aspect(view))
}
pub(crate) fn widest_aspect(view: &RenderView) -> f32 {
    let [_, _, w, h] = view.camera.viewport;
    3.6 * (w / h).max(1.0)
}

/// Extracts 6 frustum planes `(nx, ny, nz, d)` where `n.dot(p) + d >= 0` is inside.
pub(crate) fn frustum_planes(view: &RenderView, aspect: f32) -> [Vec4; 6] {
    let projection = match view.camera.projection {
        axiom_core::Projection::Perspective { fov_degrees } => Mat4::perspective_rh(
            fov_degrees.to_radians(),
            aspect,
            view.camera.near,
            view.camera.far,
        ),
        axiom_core::Projection::Orthographic { height } => Mat4::orthographic_rh(
            -height * aspect * 0.5,
            height * aspect * 0.5,
            -height * 0.5,
            height * 0.5,
            view.camera.near,
            view.camera.far,
        ),
    };
    let vp = projection * Mat4::look_at_rh(view.eye, view.eye + view.forward, view.up);
    let r0 = vp.row(0);
    let r1 = vp.row(1);
    let r2 = vp.row(2);
    let r3 = vp.row(3);
    let mut planes = [
        r3 + r0, // left
        r3 - r0, // right
        r3 + r1, // bottom
        r3 - r1, // top
        r2,      // near (wgpu z in [0, 1])
        r3 - r2, // far
    ];
    for p in &mut planes {
        let len = p.truncate().length();
        if len > 1e-6 {
            *p /= len;
        }
    }
    planes
}

pub(crate) fn transform_aabb(m: Mat4, min: Vec3, max: Vec3) -> (Vec3, Vec3) {
    let corners = [
        Vec3::new(min.x, min.y, min.z),
        Vec3::new(max.x, min.y, min.z),
        Vec3::new(min.x, max.y, min.z),
        Vec3::new(max.x, max.y, min.z),
        Vec3::new(min.x, min.y, max.z),
        Vec3::new(max.x, min.y, max.z),
        Vec3::new(min.x, max.y, max.z),
        Vec3::new(max.x, max.y, max.z),
    ];
    let mut wmin = Vec3::splat(f32::INFINITY);
    let mut wmax = Vec3::splat(f32::NEG_INFINITY);
    for c in corners {
        let p = m.transform_point3(c);
        wmin = wmin.min(p);
        wmax = wmax.max(p);
    }
    (wmin, wmax)
}

pub(crate) fn aabb_in_frustum(planes: &[Vec4], min: Vec3, max: Vec3) -> bool {
    for p in planes {
        let px = if p.x >= 0.0 { max.x } else { min.x };
        let py = if p.y >= 0.0 { max.y } else { min.y };
        let pz = if p.z >= 0.0 { max.z } else { min.z };
        if p.x * px + p.y * py + p.z * pz + p.w < 0.0 {
            return false;
        }
    }
    true
}

impl RuntimeSystem for StaticMeshSystem {
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn checkpoint_supported(&self) -> bool {
        true
    }
    fn step(&mut self, _state: &mut RuntimeState, _input: &ActionMap) {}
    fn extract(&self, state: &RuntimeState, frame: &mut RenderFrame) {
        if self.entries.is_empty() {
            return;
        }
        let matrices = state.matrices();
        frame.rooms.clone_from(&self.rooms);
        let view_frustums: Vec<[Vec4; 6]> = frame.views.iter().map(widest_frustum).collect();
        let sun_map = crate::lighting::sun_map_for_culling(frame);
        let casting = crate::probe_reach::Casting::of_meshes(frame);
        let extent = frame.settings.shadow_extent;
        let reaches: Vec<_> = crate::ibl::within_choice(frame)
            .into_iter()
            .filter_map(|sp| crate::probe_reach::Reach::of(sp, extent))
            .collect();
        for entry in &self.entries {
            if !state.compiled.enabled[entry.slot] {
                continue;
            }
            let e = &state.compiled.entities[entry.slot];
            let model = matrices[entry.slot];
            let mut pass_bounds = None;
            let (mut look, mut in_probe) = (Some(&entry.full), true);
            let casts = entry.cast_shadow != CastShadow::No;
            let shown = entry.cast_shadow != CastShadow::Only;
            if !view_frustums.is_empty() {
                let (wmin, wmax) = transform_aabb(model, entry.bounds.0, entry.bounds.1);
                let in_view = shown
                    && view_frustums
                        .iter()
                        .any(|planes| aabb_in_frustum(planes, wmin, wmax));
                let in_shadow = casts && casting.maps(sun_map, (wmin, wmax));
                in_probe = (reaches.iter()).any(|reach| reach.needs((wmin, wmax), casts, &casting));
                if !in_view && !in_shadow && !in_probe {
                    continue;
                }
                if !entry.lods.is_empty() {
                    look = entry.look(lod_distance(&frame.views, wmin, wmax));
                }
                // A hook that moves vertices or an outline draws beside the bounds.
                let outlined = || {
                    let looks = look.into_iter().chain([&entry.full]);
                    let mut parts = looks.flat_map(|l| &l.style).flat_map(|s| &s.primitives);
                    parts.any(|p| p.outline != 0.0)
                };
                if !(in_view && self.rooms.is_none())
                    && !((in_view || in_shadow) && (outlined() || frame.shaders.displaces(e)))
                {
                    pass_bounds = Some((wmin, wmax));
                }
            }
            let mut push = |look: &Look, drawn_by| {
                frame.meshes.push(MeshFrame {
                    id: e.id.clone(),
                    asset: look.baked.asset.clone(),
                    vertices: look.baked.vertices.clone(),
                    model,
                    material: e.material.as_ref().map(|m| m.id.clone()),
                    material_slots: e.material_slots.clone(),
                    surface: e.surface,
                    hidden: look.hidden,
                    style: look.style.clone(),
                    style_space: [model; 2],
                    cast_shadow: casts,
                    shown,
                    drawn_by,
                    static_geometry: true,
                    lightmap: look.lightmap.clone(),
                    pass_bounds,
                })
            };
            if look.is_some_and(|look| std::ptr::eq(look, &entry.full)) {
                push(&entry.full, DrawnBy::All);
                continue;
            }
            if let Some(look) = look {
                push(look, DrawnBy::Cameras);
            }
            if in_probe {
                push(&entry.full, DrawnBy::Probes);
            }
        }
    }
}

fn ownership_conflict(has: impl Fn(&str) -> bool) -> Option<&'static str> {
    if !has("core.transform") {
        Some("render.static_mesh requires core.transform on the same entity")
    } else if has("render.mesh") {
        Some("render.static_mesh cannot share an entity with render.mesh")
    } else if has("render.geometry") {
        Some("render.static_mesh cannot share an entity with render.geometry")
    } else if has("animation.player") {
        Some("render.static_mesh cannot share an entity with animation.player")
    } else {
        None
    }
}

fn validate_world(w: &World) -> Result<()> {
    let lib: Option<MeshLibrary> = w
        .resources
        .get(LIBRARY)
        .map(|v| serde_json::from_value(v.clone()))
        .transpose()?;
    if let Some(l) = &lib {
        l.validate()?;
    }
    let mut count = 0usize;
    for e in &w.entities {
        let prefab = e.prefab.as_ref().and_then(|id| w.prefabs.get(id));
        let has = |k: &str| {
            e.components.contains_key(k) || prefab.is_some_and(|p| p.components.contains_key(k))
        };
        if !has(COMPONENT) {
            continue;
        }
        count += 1;
        if let Some(problem) = ownership_conflict(has) {
            return Err(axiom_core::Diagnostic::error(
                "static_mesh_ownership",
                format!(
                    "/entities/@{}/components/{COMPONENT}",
                    axiom_core::local::escape(&e.id)
                ),
                problem,
            ));
        }
        let val = e
            .components
            .get(COMPONENT)
            .or_else(|| prefab.and_then(|p| p.components.get(COMPONENT)))
            .unwrap();
        let cfg: StaticMesh = serde_json::from_value(val.clone())?;
        cfg.validate()?;
        let has_mesh = lib
            .as_ref()
            .is_some_and(|l| l.meshes.contains_key(&cfg.mesh));
        if !has_mesh {
            return Err(axiom_core::Diagnostic::error(
                "missing_static_mesh",
                format!(
                    "/entities/@{}/components/{COMPONENT}/mesh",
                    axiom_core::local::escape(&e.id)
                ),
                format!("unknown mesh '{}' in {LIBRARY}", cfg.mesh),
            ));
        }
        for (i, lod) in cfg.lods.iter().enumerate() {
            let Some(mesh) = &lod.mesh else { continue };
            if !(lib.as_ref()).is_some_and(|l| l.meshes.contains_key(mesh)) {
                return Err(axiom_core::Diagnostic::error(
                    "missing_static_mesh",
                    format!(
                        "/entities/@{}/components/{COMPONENT}/lods/{i}/mesh",
                        axiom_core::local::escape(&e.id)
                    ),
                    format!("unknown mesh '{mesh}' in {LIBRARY}"),
                ));
            }
        }
    }
    if count > 0 {
        ensure!(
            count <= MAX_STATIC_ENTITIES,
            "render.static_mesh entity budget exceeded ({count} > {MAX_STATIC_ENTITIES})"
        );
        ensure!(
            w.systems.iter().any(|s| s == SYSTEM),
            "render.static_mesh requires system '{SYSTEM}' in world.systems"
        );
    }
    Ok(())
}

fn resolve_package_paths(root: &Path, w: &mut World) -> Result<()> {
    let Some(val) = w.resources.get_mut(LIBRARY) else {
        return Ok(());
    };
    let mut lib: MeshLibrary = serde_json::from_value(val.clone())?;
    let canonical_root = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
    for (id, src) in &mut lib.meshes {
        if src.external || src.path.is_absolute() {
            continue;
        }
        let joined = canonical_root.join(&src.path);
        let canon = joined
            .canonicalize()
            .with_context(|| format!("{LIBRARY}/meshes/{id}: missing {}", src.path.display()))?;
        ensure!(
            canon.starts_with(&canonical_root),
            "{LIBRARY}/meshes/{id}: path '{}' escapes package root",
            src.path.display()
        );
        src.path = canon;
    }
    *val = serde_json::to_value(lib)?;
    Ok(())
}

pub fn register(r: &mut RuntimeRegistry) {
    r.authoring.world_validators.push(validate_world);
    r.authoring.package_resolvers.push(resolve_package_paths);
    r.authoring.resource_mergers.insert(LIBRARY.into(), |a, b| {
        axiom_core::package::merge_resource(a, b, &["meshes"], &[])
    });
    r.authoring.resource(
        LIBRARY,
        "render",
        json!({
            "meshes": "id -> {path: relative .glb/.gltf path, external?: bool, options?: ImportOptions}; up to 512 static meshes",
            "note": "First-class unskinned GLB/glTF asset library; does not share animation.player quota and supports full mesh/material hot reload"
        }),
        |v| serde_json::from_value::<MeshLibrary>(v.clone())?.validate(),
    );
    r.authoring.component(
        COMPONENT,
        "render",
        json!({
            "mesh": "mesh ID in render.mesh_library",
            "cast_shadow": "optional: true (default), false, or \"only\": it casts its shadow and is not seen itself (a simple stand-in for something that cannot cast one, such as foliage cut out by its texture)",
            "hidden": "optional array of material/mesh/node group names to hide",
            "tags": "optional array of semantic tags (up to 32)",
            "lods": "optional, up to 4, nearest first: [{distance, mesh?, lightmap_scale_offsets?}]: from distance metres on (camera to the box of the model, at 60 degrees vertical field of view; zooming in counts as nearer) mesh is shown in its place, or nothing (the last one only). Reflection probes and colliders keep the full model"
        }),
        |v| serde_json::from_value::<StaticMesh>(v.clone())?.validate(),
    );
    r.authoring.systems.insert(
        SYSTEM.into(),
        SystemDescriptor {
            id: SYSTEM.into(),
            capability: "render".into(),
            phase: 6,
            reads: vec![COMPONENT.into(), "core.transform".into()],
            writes: vec![],
            after: vec![],
        },
    );
    r.authoring.topics.insert(
        "static_mesh".into(),
        json!({
            "resource": LIBRARY,
            "component": COMPONENT,
            "system": SYSTEM,
            "limits": {"library_meshes": MAX_LIBRARY_MESHES, "entities": MAX_STATIC_ENTITIES, "scene_vertices": MAX_SCENE_STATIC_VERTICES},
            "features": ["multi-submesh PBR", "zero CPU skinning", "static AABB frustum culling", "simpler models by distance (lods)", "unrestricted node/material hot reload", "render.surface / render.material / render.toon / render.outline / render.decal compatible"]
        }),
    );
    r.factories.insert(SYSTEM.into(), |state| {
        let lib: MeshLibrary = match state.compiled.source.resources.get(LIBRARY) {
            Some(v) => serde_json::from_value(v.clone())?,
            None => MeshLibrary::default(),
        };
        lib.validate()?;
        let mut loaded: BTreeMap<String, Arc<BakedStaticMesh>> = BTreeMap::new();
        let mut total_verts = 0usize;
        let meshes: Vec<_> = lib.meshes.iter().collect();
        let loaded_verts = AtomicUsize::new(0);
        let all = crate::load_many::in_order(
            &meshes,
            || loaded_verts.load(Ordering::Relaxed) > MAX_SCENE_STATIC_VERTICES,
            |(id, src)| {
                let baked = load_cached(src)
                    .with_context(|| format!("load static mesh '{id}' ({})", src.path.display()))?;
                loaded_verts.fetch_add(baked.vertices.len(), Ordering::Relaxed);
                Ok(baked)
            },
        );
        for ((id, _), baked) in meshes.into_iter().zip(all) {
            let baked = baked?;
            total_verts += baked.vertices.len();
            ensure!(
                total_verts <= MAX_SCENE_STATIC_VERTICES,
                "static mesh vertex budget exceeded ({total_verts} > {MAX_SCENE_STATIC_VERTICES})"
            );
            loaded.insert(id.clone(), baked);
        }
        let atlases = crate::lightmap::Atlases::of(state)?;
        let mut entries = vec![];
        for (slot, e) in state.compiled.entities.iter().enumerate() {
            let Some(raw) = e.components.get(COMPONENT) else {
                continue;
            };
            let cfg: StaticMesh = serde_json::from_value(raw.clone())?;
            let lightmap = atlases.for_slot(state, slot)?;
            let look = |mesh: &str, lod: Option<&MeshLod>| -> Result<Look> {
                let baked = loaded.get(mesh);
                let baked = baked.with_context(|| format!("missing static mesh '{mesh}'"))?;
                let places = lod.map_or(&[][..], |lod| &lod.lightmap_scale_offsets);
                Ok(Look {
                    mesh_id: mesh.into(),
                    hidden: hidden_mask(&baked.asset, &cfg.hidden, lod.is_none())?,
                    style: crate::mesh_style::prepare(state, slot, &baked.asset)?,
                    lightmap: match &lightmap {
                        Some(lightmap) if !places.is_empty() => Some(lightmap.moved(places)?),
                        as_it_is => as_it_is.clone(),
                    },
                    baked: baked.clone(),
                })
            };
            let full = look(&cfg.mesh, None)?;
            let mut lods = vec![];
            for (i, lod) in cfg.lods.iter().enumerate() {
                let mesh = lod.mesh.as_deref().map(|mesh| look(mesh, Some(lod)));
                let mesh = mesh.transpose().with_context(|| {
                    format!("/entities/@{}/components/{COMPONENT}/lods/{i}", e.id)
                })?;
                lods.push((lod.distance, mesh));
            }
            let looks = lods.iter().filter_map(|(_, look)| look.as_ref());
            let bounds = (looks.chain([&full]))
                .map(|look| (look.baked.local_min, look.baked.local_max))
                .reduce(|a, b| (a.0.min(b.0), a.1.max(b.1)));
            entries.push(StaticEntry {
                slot,
                full,
                cast_shadow: cfg.cast_shadow,
                lods,
                passed: AtomicU8::new(0),
                bounds: bounds.unwrap_or_default(),
            });
        }
        let rooms = crate::rooms::Rooms::of(state)?.map(Arc::new);
        Ok(Box::new(StaticMeshSystem { entries, rooms }))
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::world::{CameraOverride, WorldRuntime};
    use axiom_core::{Camera, Entity, Scene, Transform, World};

    #[test]
    fn static_mesh_extracts_culls_and_supports_camera_override_debug_and_scene_env() {
        let glb = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../content/animation/rigify.glb");
        let mut world = World::empty("test");
        world.capabilities.insert("render".into(), 1);
        world.capabilities.insert("camera".into(), 1);
        world.capabilities.insert("debug".into(), 1);
        world.systems.push(SYSTEM.into());
        world.resources.insert(
            LIBRARY.into(),
            json!({
                "meshes": {
                    "prop": { "path": glb }
                }
            }),
        );
        world.resources.insert(
            "render.environment".into(),
            json!({
                "fog": { "color": [0.1, 0.1, 0.1], "density": 0.01 }
            }),
        );
        world.scenes.push(Scene {
            id: "cave".into(),
            active: false,
            entities: vec!["prop_far".into()],
            environment: Some(
                serde_json::from_value(json!({
                    "fog": { "color": [0.6, 0.1, 0.1], "density": 0.05 }
                }))
                .unwrap(),
            ),
            shadow_extent: Some(12.0),
            shadow_distance: None,
            exclusive_group: None,
        });
        let mut cam_e = Entity::new("cam");
        cam_e.components.insert(
            "core.transform".into(),
            json!(Transform {
                position: [0.0, 1.5, 6.0],
                ..Transform::default()
            }),
        );
        cam_e
            .components
            .insert("render.camera".into(), json!(Camera::perspective()));
        let mut prop_near = Entity::new("prop_near");
        prop_near.components.insert(
            "core.transform".into(),
            json!(Transform {
                position: [0.0, 0.0, 0.0],
                ..Transform::default()
            }),
        );
        prop_near.components.insert(
            COMPONENT.into(),
            json!({ "mesh": "prop", "cast_shadow": true }),
        );
        let mut prop_far = Entity::new("prop_far");
        prop_far.components.insert(
            "core.transform".into(),
            json!(Transform {
                position: [0.0, 0.0, 150.0],
                ..Transform::default()
            }),
        );
        prop_far.components.insert(
            COMPONENT.into(),
            json!({ "mesh": "prop", "cast_shadow": false }),
        );
        world.entities = vec![cam_e, prop_near, prop_far];

        let mut rt = WorldRuntime::new(&world, 1, crate::installed_registry()).unwrap();
        // Near static mesh renders; cave scene is inactive so prop_far is disabled.
        let frame0 = rt.render_frame();
        assert_eq!(frame0.meshes.len(), 1);
        assert_eq!(frame0.meshes[0].id, "prop_near");
        assert!((frame0.environment.fog.unwrap().density - 0.01).abs() < 1e-4);

        // Activate cave scene -> per-scene environment + shadow_extent kick in;
        // prop_far is behind the camera (z = 150 vs cam at z = 6 looking -Z) and has cast_shadow=false so it frustum-culls!
        rt.set_active_scenes(Some(&["cave".into()]));
        let frame1 = rt.render_frame();
        assert!((frame1.environment.fog.unwrap().density - 0.05).abs() < 1e-4);
        assert!((frame1.settings.shadow_extent - 12.0).abs() < 1e-4);
        assert_eq!(
            frame1.meshes.len(),
            1,
            "behind-camera non-shadow-casting static mesh must be frustum-culled"
        );

        // Engine-level camera.override + debug.overlay + render.set_environment runtime actions.
        rt.command(&axiom_core::gameplay::RuntimeCommand::Call {
            capability: "camera".into(),
            action: "override".into(),
            args: json!({"eye": [2.0, 3.0, 5.0], "target": [0.0, 1.0, 0.0], "fov_y_degrees": 45.0}),
        })
        .unwrap();
        rt.command(&axiom_core::gameplay::RuntimeCommand::Call {
            capability: "debug".into(),
            action: "overlay".into(),
            args: json!({"shading": "normals", "colliders": true}),
        })
        .unwrap();
        rt.command(&axiom_core::gameplay::RuntimeCommand::Call {
            capability: "render".into(),
            action: "set_environment".into(),
            args: json!({"fog": {"color": [0.2, 0.4, 0.6], "density": 0.03}, "fade_seconds": 0.0}),
        })
        .unwrap();
        let frame2 = rt.render_frame();
        assert!((frame2.views[0].eye - Vec3::new(2.0, 3.0, 5.0)).length() < 1e-4);
        assert_eq!(
            frame2.debug_overlay.shading,
            crate::presentation::DebugShading::Normals
        );
        assert!(frame2.debug_overlay.colliders);
        assert!((frame2.environment.fog.unwrap().density - 0.03).abs() < 1e-4);
        let ids = |frame: &RenderFrame| -> Vec<String> {
            frame.meshes.iter().map(|m| m.id.clone()).collect()
        };
        assert_eq!(ids(&frame2), ["prop_near"]);

        // Meshes are culled by the views that are drawn: the override instead of the authored
        // camera, and the views of a host.
        let far_view = CameraOverride {
            eye: Vec3::new(0.0, 1.0, 140.0),
            target: Vec3::new(0.0, 1.0, 150.0),
            fov_degrees: 45.0,
            near: 0.1,
            far: 100.0,
        };
        rt.set_camera_override(None);
        assert_eq!(ids(&rt.render_frame()), ["prop_near"]);
        let host = rt.render_frame_seen_by(&[far_view.view()]);
        assert_eq!(ids(&host), ["prop_near", "prop_far"]);
        assert_eq!(host.views.len(), 1);
        assert_eq!(host.views[0].id, "cam");
        rt.set_camera_override(Some(far_view));
        let frame3 = rt.render_frame();
        assert!(ids(&frame3).contains(&"prop_far".to_string()));
        assert_eq!(frame3.views.len(), 1);
        assert_eq!(frame3.views[0].id, "engine.override");
        rt.set_camera_override(None);
        let every: Vec<String> = rt.every_mesh().iter().map(|m| m.id.clone()).collect();
        assert_eq!(every, ["prop_near", "prop_far"]);
        assert_eq!(rt.render_frame().views[0].id, "cam");

        // One that only a mirror shows is there too.
        let mut mirror = Entity::new("mirror");
        mirror.components.insert(
            "core.transform".into(),
            json!(Transform {
                position: [0.0, 1.0, -4.0],
                ..Transform::default()
            }),
        );
        mirror.components.insert(
            "render.planar_reflection".into(),
            json!({"size": [4.0, 4.0]}),
        );
        world.entities.push(mirror);
        let mut mirrored = WorldRuntime::new(&world, 1, crate::installed_registry()).unwrap();
        mirrored.set_active_scenes(Some(&["cave".into()]));
        let frame = mirrored.render_frame();
        assert_eq!(ids(&frame), ["prop_near", "prop_far"]);
        assert_eq!(frame.views.len(), 1);

        // camera.override rejects non-finite f32, identical eye/target, and bad near/far.
        for bad in [
            json!({"eye": [1e300, 0.0, 0.0], "target": [0.0, 0.0, 0.0]}),
            json!({"eye": [1.0, 1.0, 1.0], "target": [1.0, 1.0, 1.0]}),
            json!({"eye": [0.0, 1.0, 5.0], "target": [0.0, 1.0, 0.0], "near": 0.0}),
            json!({"eye": [0.0, 1.0, 5.0], "target": [0.0, 1.0, 0.0], "near": 5.0, "far": 2.0}),
        ] {
            let res = rt.command(&axiom_core::gameplay::RuntimeCommand::Call {
                capability: "camera".into(),
                action: "override".into(),
                args: bad.clone(),
            });
            assert!(res.is_err(), "expected camera.override to reject {bad}");
        }
    }

    /// A world with a model that has simpler ones for further away.
    fn lod_world(component: Value, more: Value) -> World {
        let content = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../content");
        let mut world = World::empty("test");
        world.capabilities.insert("render".into(), 1);
        world.systems.push(SYSTEM.into());
        world.resources.insert(
            LIBRARY.into(),
            json!({"meshes": {
                "full": {"path": content.join("animation/rigify.glb")},
                "low": {"path": content.join("lightmap-lab/panel.glb")}
            }}),
        );
        let mut entity = |id: &str, components: Value| {
            let mut e = Entity::new(id);
            e.components = serde_json::from_value(components).unwrap();
            e.components
                .entry("core.transform".into())
                .or_insert(json!(Transform::default()));
            world.entities.push(e);
        };
        entity("prop", json!({ COMPONENT: component }));
        for (id, components) in more.as_object().unwrap() {
            entity(id, components.clone());
        }
        world
    }
    fn lods() -> Value {
        json!({"mesh": "full", "lods": [{"distance": 30.0, "mesh": "low"}, {"distance": 80.0}]})
    }
    /// What is drawn by whom: the files of the models.
    fn drawn(rt: &WorldRuntime, views: &[RenderView]) -> Vec<(&'static str, DrawnBy)> {
        let frame = rt.render_frame_seen_by(views);
        let name = |m: &MeshFrame| {
            let system = rt.system::<StaticMeshSystem>().unwrap();
            let full = &system.entries[0].full.baked.asset;
            if Arc::ptr_eq(full, &m.asset) {
                "full"
            } else {
                "low"
            }
        };
        let meshes = frame.meshes.iter();
        meshes.map(|m| (name(m), m.drawn_by)).collect()
    }
    /// A camera in front of the box around the models of the prop, looking at it.
    fn view(rt: &WorldRuntime, away: f32, fov_degrees: f32) -> RenderView {
        let (min, max) = rt.system::<StaticMeshSystem>().unwrap().entries[0].bounds;
        let target = (min + max) * 0.5;
        CameraOverride {
            eye: target.with_z(max.z + away),
            target,
            fov_degrees,
            near: 0.1,
            far: 500.0,
        }
        .view()
    }

    #[test]
    fn a_model_gives_way_to_simpler_ones_further_away() {
        let world = lod_world(lods(), json!({}));
        let rt = WorldRuntime::new(&world, 1, crate::installed_registry()).unwrap();
        let (full, low) = (("full", DrawnBy::All), ("low", DrawnBy::Cameras));
        let at = |away: f32| drawn(&rt, &[view(&rt, away, LOD_FOV)]);
        // It comes back a tenth nearer than it went.
        for (away, expected) in [
            (10.0, vec![full]),
            (29.5, vec![full]),
            (30.5, vec![low]),
            (27.5, vec![low]),
            (26.5, vec![full]),
            (28.5, vec![full]),
            (79.0, vec![low]),
            (81.0, vec![]),
            (73.0, vec![]),
            (71.0, vec![low]),
            (90.0, vec![]),
            (5.0, vec![full]),
            (100.0, vec![]),
        ] {
            assert_eq!(at(away), expected, "{away} m");
        }
        // The nearest camera decides, and one that zooms in is nearer.
        let (near, far) = (view(&rt, 5.0, LOD_FOV), view(&rt, 100.0, LOD_FOV));
        assert_eq!(drawn(&rt, &[far.clone(), near.clone()]), [full]);
        assert_eq!(drawn(&rt, std::slice::from_ref(&far)), []);
        assert_eq!(drawn(&rt, &[view(&rt, 100.0, 10.0)]), [full]);
        assert_eq!(drawn(&rt, &[view(&rt, 25.0, 100.0)]), [low]);
        // Without perspective the height of the picture counts: 60 m is 52 m away.
        let mut flat = near;
        for (height, expected) in [(60.0, vec![low]), (10.0, vec![full]), (100.0, vec![])] {
            flat.camera.projection = axiom_core::Projection::Orthographic { height };
            assert_eq!(
                drawn(&rt, std::slice::from_ref(&flat)),
                expected,
                "{height}"
            );
        }
        // It is the way to the nearest side of the box, whatever its size.
        let away = |x: f32| {
            let mut view = view(&rt, 0.0, LOD_FOV);
            view.eye = Vec3::new(x, 0.0, 0.0);
            lod_distance(&[view], Vec3::splat(-10.0), Vec3::splat(10.0))
        };
        assert!((away(15.0) - 5.0).abs() < 1e-4 && away(3.0) == 0.0);
        // A reload tells the change of any of them.
        let system = rt.system::<StaticMeshSystem>().unwrap();
        let models = system.entity_assets(rt.state()).map(|(e, m, _)| (e, m));
        assert_eq!(
            models.collect::<Vec<_>>(),
            [("prop", "full"), ("prop", "low")]
        );
        // Who wants all there is gets the model itself.
        let all = rt.every_mesh();
        assert_eq!((all.len(), all[0].drawn_by), (1, DrawnBy::All));
        assert!(all[0].vertices.len() > 1000);
        // What the model was made of is not kept beside it.
        assert!(all[0].asset.vertices.is_empty() && !all[0].asset.indices.is_empty());
    }

    /// A probe shows the same wherever the cameras are, so nothing makes it capture again.
    #[test]
    fn a_probe_keeps_the_full_model() {
        let probe = json!({"probe": {"render.reflection_probe": {
            "box_extents": [5.0, 5.0, 5.0], "source": {"mode": "scene", "near": 0.1, "far": 10.0}
        }}});
        let world = lod_world(lods(), probe);
        let rt = WorldRuntime::new(&world, 1, crate::installed_registry()).unwrap();
        let (low, full) = (("low", DrawnBy::Cameras), ("full", DrawnBy::Probes));
        let mut signatures = vec![];
        for (away, expected) in [
            (10.0, vec![("full", DrawnBy::All)]),
            (40.0, vec![low, full]),
            (100.0, vec![full]),
        ] {
            let view = view(&rt, away, LOD_FOV);
            assert_eq!(
                drawn(&rt, std::slice::from_ref(&view)),
                expected,
                "{away} m"
            );
            let frame = rt.render_frame_seen_by(&[view]);
            let signature = crate::probe_reach::signatures(&frame, &frame.probes, &|_| None);
            signatures.push(signature[0]);
        }
        assert_ne!(signatures[0], 0);
        assert_eq!(signatures[1..], [signatures[0]; 2]);
    }

    #[test]
    fn lods_that_cannot_be_are_refused() {
        let new = |component: Value, more: Value| {
            let world = lod_world(component, more);
            let made = WorldRuntime::new(&world, 1, crate::installed_registry());
            made.err().map(|e| format!("{e:#}"))
        };
        let lods = |lods: Value| new(json!({"mesh": "full", "lods": lods}), json!({}));
        for (bad, says) in [
            (json!([{"distance": 0.0, "mesh": "low"}]), "above 0"),
            (
                json!([{"distance": 5.0, "mesh": "low"}, {"distance": 5.0}]),
                "above 5",
            ),
            (
                json!([{"distance": 5.0}, {"distance": 9.0, "mesh": "low"}]),
                "only the last",
            ),
            (
                json!([{"distance": 5.0, "mesh": "gone"}]),
                "unknown mesh 'gone'",
            ),
            (json!([{"distance": 2e5}]), "at most 100000"),
            (
                json!([{"distance": 1.0, "mesh": "low"}, {"distance": 2.0, "mesh": "low"},
                    {"distance": 3.0, "mesh": "low"}, {"distance": 4.0, "mesh": "low"},
                    {"distance": 5.0}]),
                "at most 4 lods",
            ),
            (
                json!([{"distance": 5.0, "mesh": "low",
                    "lightmap_scale_offsets": [[0.0, 1.0, 0.0, 0.0]]}]),
                "scale is not 0",
            ),
        ] {
            let error = lods(bad.clone()).unwrap_or_else(|| panic!("{bad} was taken"));
            assert!(error.contains(says), "{bad}: {error}");
        }
        // A name to hide has to be one of the model, not of each simpler one.
        let content = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../content");
        let asset = import::load(&content.join("animation/rigify.glb"), &Default::default());
        let part = asset.unwrap().materials[0].id.clone();
        let hiding = |part: &str| {
            let low = json!([{"distance": 5.0, "mesh": "low"}]);
            new(
                json!({"mesh": "full", "hidden": [part], "lods": low}),
                json!({}),
            )
        };
        assert_eq!(hiding(&part), None);
        assert!(hiding("nobody").unwrap().contains("unknown part 'nobody'"));
    }

    #[test]
    fn a_simpler_model_can_have_its_own_place_in_the_lightmaps() {
        let world = |places: Value| {
            let lods = json!([{"distance": 30.0, "mesh": "low", "lightmap_scale_offsets": places}]);
            let mut world = lod_world(json!({"mesh": "full", "lods": lods}), json!({}));
            world.entities[0].components.insert(
                "render.lightmap".into(),
                json!({"map": "a", "scale_offset": [0.5, 0.5, 0.0, 0.0], "layers": [{"map": "b"}]}),
            );
            world.resources.insert(
                "render.lightmaps".into(),
                json!({"maps": {"a": {"path": "D:/nowhere/a.hdr"}, "b": {"path": "D:/nowhere/b.hdr"}}}),
            );
            world
        };
        let places = |world: World, away: f32| {
            let rt = WorldRuntime::new(&world, 1, crate::installed_registry()).unwrap();
            let frame = rt.render_frame_seen_by(&[view(&rt, away, LOD_FOV)]);
            let layers = &frame.meshes[0].lightmap.as_ref().unwrap().layers;
            let layers = layers.iter().map(|l| (l.path.clone(), l.scale_offset));
            layers.collect::<Vec<_>>()
        };
        let own = [[0.25, 0.25, 0.5, 0.0], [0.25, 0.25, 0.5, 0.5]];
        let (a, b) = ("D:/nowhere/a.hdr".to_owned(), "D:/nowhere/b.hdr".to_owned());
        let whole = vec![
            (a.clone(), [0.5, 0.5, 0.0, 0.0]),
            (b.clone(), [1.0, 1.0, 0.0, 0.0]),
        ];
        assert_eq!(places(world(json!(own)), 10.0), whole);
        assert_eq!(places(world(json!(own)), 40.0), [(a, own[0]), (b, own[1])]);
        assert_eq!(places(world(json!([])), 40.0), whole);
        let one = WorldRuntime::new(world(json!([own[0]])), 1, crate::installed_registry());
        let error = format!("{:#}", one.err().unwrap());
        assert!(
            error.contains("has 1 places") && error.contains("lods/0"),
            "{error}"
        );
    }

    #[test]
    fn a_mesh_may_be_there_only_for_its_shadow() {
        let cast = |v: Value| -> Result<CastShadow> {
            let mesh: StaticMesh =
                serde_json::from_value(json!({"mesh": "prop", "cast_shadow": v}))?;
            Ok(mesh.cast_shadow)
        };
        for (v, expected) in [
            (json!(true), CastShadow::Yes),
            (json!(false), CastShadow::No),
            (json!("only"), CastShadow::Only),
        ] {
            assert_eq!(cast(v.clone()).unwrap(), expected);
            assert_eq!(Value::from(expected), v);
        }
        let error = cast(json!("yes")).unwrap_err().to_string();
        assert!(error.contains("not \"yes\""), "{error}");
        let plain: StaticMesh = serde_json::from_value(json!({"mesh": "prop"})).unwrap();
        assert_eq!(plain.cast_shadow, CastShadow::Yes);

        let glb = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../content/animation/rigify.glb");
        let mut world = World::empty("shadow-only");
        world.capabilities.insert("render".into(), 1);
        world.systems.push(SYSTEM.into());
        world
            .resources
            .insert(LIBRARY.into(), json!({"meshes": {"prop": {"path": glb}}}));
        let entity = |id: &str, components: Value| -> Entity {
            serde_json::from_value(json!({"id": id, "components": components})).unwrap()
        };
        let down = glam::Quat::from_rotation_x(-std::f32::consts::FRAC_PI_2).to_array();
        world.entities = vec![
            entity(
                "cam",
                json!({"core.transform": {"position": [0, 1, 6]}, "render.camera": Camera::perspective()}),
            ),
            entity(
                "sun",
                json!({"core.transform": {"rotation": down}, "render.light": {"kind": "directional", "shadows": true}}),
            ),
            entity(
                "stand_in",
                json!({"core.transform": {}, "render.static_mesh": {"mesh": "prop", "cast_shadow": "only"}}),
            ),
            entity(
                "far",
                json!({"core.transform": {"position": [0, 0, -900]}, "render.static_mesh": {"mesh": "prop", "cast_shadow": "only"}}),
            ),
        ];
        let rt = WorldRuntime::new(&world, 1, crate::installed_registry()).unwrap();
        let frame = rt.render_frame();
        let found: Vec<_> = frame
            .meshes
            .iter()
            .map(|m| {
                (
                    m.id.as_str(),
                    m.cast_shadow,
                    m.shown,
                    m.pass_bounds.is_some(),
                )
            })
            .collect();
        // The far one is before the camera, but no shadow map reaches it.
        assert_eq!(found, [("stand_in", true, false, true)]);
    }

    /// Two rooms beside each other along x; the camera is in the first and looks at the second.
    #[test]
    fn meshes_in_rooms_no_opening_leads_to_are_left_out_of_the_picture() {
        let glb = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../content/animation/rigify.glb");
        let mut world = World::empty("rooms");
        world.capabilities.insert("render".into(), 1);
        world.capabilities.insert("camera".into(), 1);
        world.systems.push(SYSTEM.into());
        world
            .resources
            .insert(LIBRARY.into(), json!({"meshes": {"prop": {"path": glb}}}));
        let mut camera = Entity::new("cam");
        camera.components.insert(
            "core.transform".into(),
            json!(Transform {
                position: [1.0, 1.0, 5.0],
                rotation: glam::Quat::from_rotation_y(-std::f32::consts::FRAC_PI_2).to_array(),
                ..Transform::default()
            }),
        );
        camera
            .components
            .insert("render.camera".into(), json!(Camera::perspective()));
        let prop = |id: &str, x: f32, cast_shadow: bool| {
            let mut prop = Entity::new(id);
            prop.components.insert(
                "core.transform".into(),
                json!(Transform {
                    position: [x, 0.5, 5.0],
                    scale: [0.1; 3],
                    ..Transform::default()
                }),
            );
            prop.components.insert(
                COMPONENT.into(),
                json!({"mesh": "prop", "cast_shadow": cast_shadow}),
            );
            prop
        };
        let mut sun = Entity::new("sun");
        let down = glam::Quat::from_rotation_x(-std::f32::consts::FRAC_PI_2).to_array();
        sun.components.insert(
            "core.transform".into(),
            json!(Transform {
                rotation: down,
                ..Transform::default()
            }),
        );
        sun.components.insert(
            "render.light".into(),
            json!({"kind": "directional", "shadows": true}),
        );
        world.entities = vec![
            camera,
            sun,
            prop("here", 5.0, false),
            prop("there", 15.0, false),
            prop("there_with_shadow", 16.0, true),
        ];
        let rooms = |portals: serde_json::Value| {
            json!({
                "rooms": {
                    "a": {"min": [0.0, 0.0, 0.0], "max": [10.0, 3.0, 10.0]},
                    "b": {"min": [10.0, 0.0, 0.0], "max": [20.0, 3.0, 10.0]}
                },
                "portals": portals
            })
        };
        let runtime =
            |world: &World| WorldRuntime::new(world, 1, crate::installed_registry()).unwrap();
        // Which meshes there are, and whether the renderer draws them in these views.
        let drawn_in = |frame: &RenderFrame, views: &[RenderView]| -> Vec<(String, bool)> {
            let lighting = crate::lighting::pack(frame);
            let passes = crate::probe_reach::MainPasses::of(frame, views, [1280, 720], &lighting);
            let drawn = frame.meshes.iter().map(|m| {
                let drawn = m.pass_bounds.is_none_or(|b| passes.show(b));
                (m.id.clone(), drawn)
            });
            drawn.collect()
        };
        let drawn = |frame: &RenderFrame| drawn_in(frame, &frame.views);
        let all = |drawn: [bool; 3]| -> Vec<(String, bool)> {
            ["here", "there", "there_with_shadow"]
                .iter()
                .zip(drawn)
                .map(|(id, drawn)| (id.to_string(), drawn))
                .collect()
        };
        assert_eq!(drawn(&runtime(&world).render_frame()), all([true; 3]));
        // What is behind the camera is there for its shadow.
        let mut behind = world.clone();
        for prop in &mut behind.entities[3..] {
            prop.components.get_mut("core.transform").unwrap()["position"][0] = json!(-3.0);
        }
        let mut frame = runtime(&behind).render_frame();
        assert_eq!(
            drawn(&frame),
            [("here".into(), true), ("there_with_shadow".into(), false)]
        );
        // A camera of another input context looks that way: nobody sees through it.
        let mut routed = behind.clone();
        let mut watching = routed.entities[0].clone();
        watching.id = "watching".into();
        watching.components.get_mut("core.transform").unwrap()["rotation"] =
            json!(glam::Quat::from_rotation_y(std::f32::consts::FRAC_PI_2).to_array());
        routed.entities.push(watching);
        routed.capabilities.insert("input".into(), 1);
        let context = |camera| json!({"label": camera, "systems": [SYSTEM], "cameras": [camera], "capture_pointer": false});
        let mut contexts =
            json!({"initial": "a", "contexts": {"a": context("cam"), "b": context("watching")}});
        let mut seen = |initial| {
            contexts["initial"] = json!(initial);
            let resources = &mut routed.resources;
            resources.insert("input.contexts".into(), contexts.clone());
            drawn(&runtime(&routed).render_frame())
        };
        assert_eq!(seen("a"), drawn(&frame));
        // The first prop is behind that one and has no shadow.
        assert_eq!(
            seen("b"),
            [("there".into(), true), ("there_with_shadow".into(), true)]
        );
        // A system can still turn the camera.
        frame.views[0].forward *= -1.0;
        assert!(drawn(&frame)[1].1);
        // Its outline can be in the picture although its bounds are not, or what its material
        // moves.
        let mut outlined = behind.clone();
        outlined.entities[4]
            .components
            .insert("render.outline".into(), json!({"width": 0.02}));
        assert!(drawn(&runtime(&outlined).render_frame())[1].1);
        behind.resources.insert(
            "render.shaders".into(),
            json!({
                "shaders": {"wind": {"wgsl": "fn surface(s: SurfaceInput) -> vec4<f32> { return s.base_color; }\nfn vertex_offset(p: vec3<f32>, n: vec3<f32>, uv: vec2<f32>, time: f32, params: vec4<f32>) -> vec3<f32> { return p + n; }"}},
                "materials": {"cloth": {"shader": "wind"}, "wood": {"shader": "lit"}}
            }),
        );
        behind.capabilities.insert("shader".into(), 1);
        for (material, moved) in [("wood", false), ("cloth", true)] {
            behind.entities[4]
                .components
                .insert("render.material".into(), json!({"id": material}));
            let drawn = drawn(&runtime(&behind).render_frame());
            assert_eq!(drawn[1].1, moved, "{material}");
        }

        world
            .resources
            .insert("render.rooms".into(), rooms(json!([])));
        let shut = runtime(&world);
        let frame = shut.render_frame();
        assert_eq!(drawn(&frame), all([true, false, false]));
        assert_eq!(shut.every_mesh().len(), 3);
        // Rooms do not hide what its material moves: it may reach into an opening.
        let mut swaying = world.clone();
        let shaders = behind.resources["render.shaders"].clone();
        swaying.resources.insert("render.shaders".into(), shaders);
        swaying.capabilities.insert("shader".into(), 1);
        swaying.entities[3]
            .components
            .insert("render.material".into(), json!({"id": "cloth"}));
        assert_eq!(
            drawn(&runtime(&swaying).render_frame()),
            all([true, true, false])
        );
        // The Scene view of the editor looks through walls, another camera of the host does not.
        let mut other = frame.views[0].clone();
        let hidden = all([true, false, false]);
        assert_eq!(drawn_in(&frame, &[other.clone()]), hidden);
        other.id = crate::presentation::EDITOR_SCENE_VIEW.into();
        assert_eq!(drawn_in(&frame, &[other]), all([true; 3]));

        let door = json!([{"rooms": ["a", "b"], "min": [9.9, 0.0, 3.0], "max": [10.1, 3.0, 7.0]}]);
        world.resources.insert("render.rooms".into(), rooms(door));
        let mut frame = runtime(&world).render_frame();
        assert_eq!(drawn(&frame), all([true; 3]));
        // By the views it draws, not by those of the extraction.
        let forward = frame.views[0].forward;
        frame.views[0].forward = -forward;
        assert_eq!(drawn(&frame), all([false; 3]));
    }

    #[test]
    fn runtime_scene_exclusive_group_and_lighting_budget_warnings() {
        let mut world = World::empty("scene_groups");
        world.capabilities.insert("render".into(), 1);
        let mk_pt = |id: &str| {
            let mut e = Entity::new(id);
            e.components
                .insert("core.transform".into(), json!(Transform::default()));
            e.components.insert(
                "render.light".into(),
                json!({"kind": "point", "range": 10.0, "shadows": true}),
            );
            e
        };
        world.entities = vec![mk_pt("l1"), mk_pt("l2"), mk_pt("l3")];
        world.scenes = vec![
            Scene {
                id: "s1".into(),
                entities: vec!["l1".into()],
                active: true,
                environment: None,
                shadow_extent: None,
                shadow_distance: None,
                exclusive_group: Some("region".into()),
            },
            Scene {
                id: "s2".into(),
                entities: vec!["l2".into()],
                active: false,
                environment: None,
                shadow_extent: None,
                shadow_distance: None,
                exclusive_group: Some("region".into()),
            },
            Scene {
                id: "s3".into(),
                entities: vec!["l3".into()],
                active: false,
                environment: None,
                shadow_extent: None,
                shadow_distance: None,
                exclusive_group: None,
            },
        ];
        let mut rt = WorldRuntime::new(&world, 1, crate::installed_registry()).unwrap();
        assert!(rt.active_lighting_budget_warnings().is_empty());

        // Requesting both mutually-exclusive scenes s1 and s2 keeps only the latter (s2) active -> 1 point shadow, 0 warnings!
        rt.set_active_scenes(Some(&["s1".into(), "s2".into()]));
        assert!(!rt.state.compiled.enabled[0]);
        assert!(rt.state.compiled.enabled[1]);
        assert!(rt.active_lighting_budget_warnings().is_empty());

        // Activating non-exclusive s3 alongside s2 produces 2 active point shadows -> surfaced as a runtime warning!
        rt.set_active_scenes(Some(&["s2".into(), "s3".into()]));
        let warns = rt.active_lighting_budget_warnings();
        assert!(
            warns.iter().any(|w| w.contains("point shadow budget")),
            "{warns:?}"
        );
    }
}
