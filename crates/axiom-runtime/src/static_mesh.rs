//! First-class static GLB / glTF mesh component (`render.static_mesh`) and asset library
//! (`render.mesh_library`) (G-01 / G-06 / G-18).
//!
//! Loads unskinned glTF/GLB assets once into a content-keyed cache, pre-bakes node hierarchy
//! transforms into rest-pose `SkinnedVertex` buffers and local AABBs, performs frustum
//! culling per frame, and submits directly to `MeshRenderer` with zero CPU skinning and zero
//! `animation.player` quota consumption.
use crate::collision::{Solid, MAX_SOLID_TRIANGLES};
use crate::presentation::{MeshFrame, RenderFrame, RenderView};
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
    atomic::{AtomicUsize, Ordering},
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
        Ok(())
    }
}

struct BakedStaticMesh {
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

fn bake_static_asset(asset: Asset) -> Result<BakedStaticMesh> {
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

fn hidden_mask(asset: &Asset, hidden: &[String]) -> Result<PartMask> {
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
        ensure!(matched, "render.static_mesh hidden: unknown part '{name}'");
    }
    Ok(mask)
}

struct StaticEntry {
    slot: usize,
    mesh_id: String,
    baked: Arc<BakedStaticMesh>,
    cast_shadow: CastShadow,
    hidden: PartMask,
    style: Option<Arc<crate::mesh_style::MeshStyle>>,
    lightmap: Option<Arc<crate::lightmap::MeshLightmap>>,
}

pub struct StaticMeshSystem {
    entries: Vec<StaticEntry>,
    rooms: Option<Arc<crate::rooms::Rooms>>,
}

impl StaticMeshSystem {
    pub fn assets(&self) -> impl Iterator<Item = (&str, &str, &Arc<Asset>)> {
        self.entries
            .iter()
            .map(|e| (e.mesh_id.as_str(), e.mesh_id.as_str(), &e.baked.asset))
    }

    pub fn entity_assets<'a>(
        &'a self,
        state: &'a RuntimeState,
    ) -> impl Iterator<Item = (&'a str, &'a str, &'a Arc<Asset>)> {
        self.entries.iter().map(move |e| {
            (
                state.compiled.entities[e.slot].id.as_str(),
                e.mesh_id.as_str(),
                &e.baked.asset,
            )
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
            let casts = entry.cast_shadow != CastShadow::No;
            let shown = entry.cast_shadow != CastShadow::Only;
            if !view_frustums.is_empty() {
                let (wmin, wmax) =
                    transform_aabb(model, entry.baked.local_min, entry.baked.local_max);
                let in_view = shown
                    && view_frustums
                        .iter()
                        .any(|planes| aabb_in_frustum(planes, wmin, wmax));
                let in_shadow = casts && casting.maps(sun_map, (wmin, wmax));
                let in_probe =
                    (reaches.iter()).any(|reach| reach.needs((wmin, wmax), casts, &casting));
                if !in_view && !in_shadow && !in_probe {
                    continue;
                }
                // A hook that moves vertices or an outline draws beside the bounds.
                let outlined = || {
                    let mut parts = entry.style.iter().flat_map(|s| &s.primitives);
                    parts.any(|p| p.outline != 0.0)
                };
                if !(in_view && self.rooms.is_none())
                    && !((in_view || in_shadow) && (outlined() || frame.shaders.displaces(e)))
                {
                    pass_bounds = Some((wmin, wmax));
                }
            }
            frame.meshes.push(MeshFrame {
                id: e.id.clone(),
                asset: entry.baked.asset.clone(),
                vertices: entry.baked.vertices.clone(),
                model,
                material: e.material.as_ref().map(|m| m.id.clone()),
                material_slots: e.material_slots.clone(),
                surface: e.surface,
                hidden: entry.hidden,
                style: entry.style.clone(),
                style_space: [model; 2],
                cast_shadow: casts,
                shown,
                static_geometry: true,
                lightmap: entry.lightmap.clone(),
                pass_bounds,
            });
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
            "tags": "optional array of semantic tags (up to 32)"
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
            "features": ["multi-submesh PBR", "zero CPU skinning", "static AABB frustum culling", "unrestricted node/material hot reload", "render.surface / render.material / render.toon / render.outline / render.decal compatible"]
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
                loaded_verts.fetch_add(baked.asset.vertices.len(), Ordering::Relaxed);
                Ok(baked)
            },
        );
        for ((id, _), baked) in meshes.into_iter().zip(all) {
            let baked = baked?;
            total_verts += baked.asset.vertices.len();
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
            let baked = loaded
                .get(&cfg.mesh)
                .with_context(|| format!("missing static mesh '{}'", cfg.mesh))?
                .clone();
            let hidden = hidden_mask(&baked.asset, &cfg.hidden)?;
            let style = crate::mesh_style::prepare(state, slot, &baked.asset)?;
            entries.push(StaticEntry {
                slot,
                mesh_id: cfg.mesh,
                baked,
                cast_shadow: cfg.cast_shadow,
                hidden,
                style,
                lightmap: atlases.for_slot(state, slot)?,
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
