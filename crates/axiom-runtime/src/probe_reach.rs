//! What a scene reflection probe can capture: the content signature of `refresh: on_change`.
//!
//! Every probe has its own signature, built only from what its capture can show: cubes and
//! meshes that touch the captured volume, casters whose shadow (of the sun or of a local light)
//! falls on something in it, and the local lights that light it. The signature does not depend on the camera (the frame's
//! mesh list and shadow centre do) nor on the order of the frame's lists, so walking or turning
//! never re-bakes a probe, and an object that moves somewhere else in the world does not either.
//!
//! Like the culling, this goes by the bounds of a mesh as authored: a `vertex_offset` hook that
//! moves something from outside into the volume is not seen.
use crate::presentation::{MeshFrame, RenderFrame, RenderView, SceneLight, SceneProbe};
use axiom_core::{
    LightKind, ProbeRefresh, ReflectionProbeSource, MAX_POINT_SHADOWS, MAX_SPOT_SHADOWS,
};
use glam::{Mat4, Vec3, Vec4};
use std::collections::hash_map::DefaultHasher;
use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::sync::{Arc, Mutex, Weak};

/// Depth range of the sun shadow projection (`crate::lighting::sun_light_vp_at`).
const SUN_SHADOW_RANGE: f32 = 190.0;
/// How many texels beside a point a shadow map is still read for it: the corner of the bilinear
/// 3x3 filter and the offset along the normal (shadow.wgsl, shadow_local.wgsl).
const FILTER_TEXELS: f32 = 4.5;
/// The smallest sun shadow map a renderer uses (`Renderer::set_shadow_texels`): the shadow
/// quality of the player decides nothing here.
const COARSEST_SUN_MAP: f32 = 512.0;

/// A world-space box `(min, max)`.
pub(crate) type Bounds = (Vec3, Vec3);

const EVERYWHERE: Bounds = (Vec3::NEG_INFINITY, Vec3::INFINITY);

/// Content of a lightmap atlas, `(width, height, bytes hash)`, by path; zeros for one that cannot
/// be shown, `None` when the renderer has not uploaded it yet.
pub type AtlasContent<'a> = &'a dyn Fn(&str) -> Option<(u32, u32, u64)>;

/// The volume around a scene probe whose content counts for its capture.
#[derive(Clone, Copy)]
pub(crate) struct Reach {
    center: Vec3,
    far: f32,
    /// How far beside a shadow of the sun its filtered edge reaches in the capture.
    sun_blur: f32,
}

impl Reach {
    /// `shadow_extent` is that of the frame's settings.
    pub(crate) fn of(sp: &SceneProbe, shadow_extent: f32) -> Option<Self> {
        match sp.probe.source {
            ReflectionProbeSource::Scene { far, .. } => Some(Self {
                center: sp.position,
                far,
                // A capture with a shadow map of its own widens it (render.rs).
                sun_blur: FILTER_TEXELS * 2.0 * shadow_extent.max(far.min(120.0))
                    / COARSEST_SUN_MAP,
            }),
            _ => None,
        }
    }

    /// The six 90-degree capture faces, each ending at a plane `far` away, fill a cube.
    fn cube(&self) -> Bounds {
        let r = Vec3::splat(self.far);
        (self.center - r, self.center + r)
    }

    /// Distance to the corners of the cube (`crate::lighting::pack_local_lights_for_point`).
    fn radius(&self) -> f32 {
        self.far * 1.732_050_8
    }

    /// Whether the static-mesh culling must keep a mesh for this probe: it is in the volume, or
    /// its shadow may fall into it. (Conservative: it does not know the receivers.)
    pub(crate) fn needs(&self, item: Bounds, casts: bool, casting: &Casting) -> bool {
        overlaps(item, self.cube()) || casts && casting.shades(item, self.cube(), self.sun_blur)
    }

    fn lit_by(&self, light: &SceneLight) -> bool {
        light.position.distance(self.center) <= self.radius() + crate::lighting::light_reach(light)
    }
}

/// The lights of a frame that cast shadows.
#[derive(Clone, Copy)]
pub(crate) struct Casting {
    /// Directions to the sun, by the shadow map a capture may use.
    suns: [Option<Vec3>; 2],
    /// The spot and point lights that got a shadow map.
    lamps: [Option<Lamp>; MAX_SPOT_SHADOWS + MAX_POINT_SHADOWS],
}

#[derive(Clone, Copy)]
struct Lamp {
    position: Vec3,
    range: f32,
    /// How far beside a shadow its filtered edge reaches, at most.
    blur: f32,
}

impl Casting {
    /// Those that cast shadows of meshes.
    pub(crate) fn of_meshes(frame: &RenderFrame) -> Self {
        Self::with_plan(frame, &crate::shadow_local::plan(&frame.scene_lights)).for_meshes(frame)
    }

    /// Without authored lighting only cubes are in the shadow map of the sun.
    fn for_meshes(mut self, frame: &RenderFrame) -> Self {
        if !crate::lighting::authored(frame) {
            self.suns = [None; 2];
        }
        self
    }

    /// Those that cast shadows of cubes.
    fn with_plan(frame: &RenderFrame, plan: &crate::shadow_local::LocalShadowPlan) -> Self {
        let mut lamps = [None; MAX_SPOT_SHADOWS + MAX_POINT_SHADOWS];
        let chosen = plan.spot.iter().chain(&plan.point);
        let texels = plan.spot_texel.iter().chain(&plan.point_texel);
        for ((lamp, index), texel) in lamps.iter_mut().zip(chosen).zip(texels) {
            *lamp = index.map(|i| {
                let light = &frame.scene_lights[i];
                let range = light.light.range.unwrap_or(1.0);
                Lamp {
                    position: light.position,
                    range,
                    blur: FILTER_TEXELS * texel * range,
                }
            });
        }
        Self {
            suns: crate::lighting::shadow_suns(frame),
            lamps,
        }
    }

    /// Whether `item` can be in the shadow map of a spot or point light.
    fn lamp_reaches(&self, item: Bounds) -> bool {
        self.lamps.iter().flatten().any(|lamp| {
            let reach = Vec3::splat(lamp.range);
            overlaps(item, (lamp.position - reach, lamp.position + reach))
        })
    }

    /// Whether a mesh can be in the shadow map of the sun (`sun_map` is its matrix, when meshes
    /// are in one) or of a local light: out of the first, no shadow of it falls into the map.
    pub(crate) fn maps(&self, sun_map: Option<Mat4>, item: Bounds) -> bool {
        let in_sun_map = sun_map.is_some_and(|map| {
            let (min, max) = crate::static_mesh::transform_aabb(map, item.0, item.1);
            let map = (Vec3::new(-1.0, -1.0, 0.0), Vec3::ONE);
            overlaps((min, max), map)
        });
        in_sun_map || self.lamp_reaches(item)
    }

    /// Whether a shadow of the box `item` can fall on the box `onto`.
    fn shades(&self, item: Bounds, onto: Bounds, sun_blur: f32) -> bool {
        let suns = || self.suns.iter().flatten();
        suns().any(|toward| shadow_falls_on(*toward, item, grown(onto, sun_blur)))
            || self.lamps.iter().flatten().any(|lamp| {
                lamp_shadow_falls_on(lamp.position, lamp.range, item, grown(onto, lamp.blur))
            })
    }
}

/// What the passes of a frame that are not probe captures can show.
pub(crate) struct MainPasses {
    views: Vec<([Vec4; 6], Option<crate::rooms::Seen>)>,
    rooms: Option<Arc<crate::rooms::Rooms>>,
    /// The matrix of the sun shadow map, when meshes are in one.
    sun_map: Option<Mat4>,
    casting: Casting,
}

impl MainPasses {
    /// `views` are those the renderer draws, on a target of `size` pixels: they can differ from
    /// `frame.views`, by which the static meshes were culled.
    pub(crate) fn of(
        frame: &RenderFrame,
        views: &[RenderView],
        size: [u32; 2],
        lighting: &crate::lighting::PackedLighting,
    ) -> Self {
        let views = views.iter().map(|view| {
            let (viewport, _) = crate::render::pixel_rect(view.camera.viewport, size[0], size[1]);
            let aspect = viewport[2] / viewport[3];
            let seen = frame.rooms.as_ref().and_then(|r| r.seen_by(view));
            (crate::static_mesh::frustum_planes(view, aspect), seen)
        });
        Self {
            views: views.collect(),
            rooms: frame.rooms.clone(),
            sun_map: (lighting.shadow && lighting.authored).then_some(lighting.light_vp),
            casting: Casting::with_plan(frame, &lighting.local_shadows),
        }
    }

    /// Whether a camera can see `item`.
    pub(crate) fn show(&self, item: Bounds) -> bool {
        self.views.iter().any(|(planes, seen)| {
            crate::static_mesh::aabb_in_frustum(planes, item.0, item.1)
                && (self.rooms.as_ref().zip(seen.as_ref()))
                    .is_none_or(|(rooms, seen)| rooms.shows(seen, item))
        })
    }

    /// Whether `item` can be in the shadow map of the sun or of a local light.
    pub(crate) fn shadow(&self, item: Bounds) -> bool {
        self.casting.maps(self.sun_map, item)
    }
}

fn grown(item: Bounds, by: f32) -> Bounds {
    (item.0 - Vec3::splat(by), item.1 + Vec3::splat(by))
}

fn overlaps(a: Bounds, b: Bounds) -> bool {
    a.1.cmpge(b.0).all() && a.0.cmple(b.1).all()
}

/// Whether the sun shadow of a box reaches the box `onto`. `toward` points to the sun.
fn shadow_falls_on(toward: Vec3, item: Bounds, onto: Bounds) -> bool {
    let (mut start, mut end) = (0.0_f32, SUN_SHADOW_RANGE);
    for axis in 0..3 {
        let step = -toward[axis];
        let low = onto.0[axis] - item.1[axis];
        let high = onto.1[axis] - item.0[axis];
        if step.abs() < 1e-6 {
            if low > 0.0 || high < 0.0 {
                return false;
            }
            continue;
        }
        let (a, b) = (low / step, high / step);
        start = start.max(a.min(b));
        end = end.min(a.max(b));
        if start > end {
            return false;
        }
    }
    true
}

/// Whether `item` can be between a lamp and the part of `onto` it lights: goes by the box round
/// both, so it can say yes for something beside the path.
fn lamp_shadow_falls_on(lamp: Vec3, range: f32, item: Bounds, onto: Bounds) -> bool {
    let lit = (lamp - Vec3::splat(range), lamp + Vec3::splat(range));
    overlaps(lit, onto)
        && overlaps(
            item,
            (lamp.min(onto.0.max(lit.0)), lamp.max(onto.1.min(lit.1))),
        )
}

/// Object-space bounds of static vertex buffers. A held `Weak` keeps the allocation, so an
/// address never names another buffer while its entry exists.
type StaticBounds = HashMap<usize, (Weak<Vec<axiom_animation::SkinnedVertex>>, Bounds)>;
static STATIC_BOUNDS: Mutex<Option<StaticBounds>> = Mutex::new(None);

fn vertex_bounds(vertices: &[axiom_animation::SkinnedVertex]) -> Bounds {
    let mut bounds = (Vec3::INFINITY, Vec3::NEG_INFINITY);
    let mut finite = true;
    for v in vertices {
        finite &= v.position.is_finite();
        bounds.0 = bounds.0.min(v.position);
        bounds.1 = bounds.1.max(v.position);
    }
    if finite && !vertices.is_empty() {
        bounds
    } else {
        EVERYWHERE
    }
}

/// World-space bounds of a mesh; those of a static one are a box round its turned box.
pub(crate) fn mesh_bounds(mesh: &MeshFrame) -> Bounds {
    let local = if mesh.static_geometry {
        let mut cache = STATIC_BOUNDS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let cache = cache.get_or_insert_with(HashMap::new);
        let key = Arc::as_ptr(&mesh.vertices) as usize;
        match cache.get(&key) {
            Some((_, bounds)) => *bounds,
            None => {
                let bounds = vertex_bounds(&mesh.vertices);
                cache.retain(|_, (buffer, _)| buffer.strong_count() > 0);
                cache.insert(key, (Arc::downgrade(&mesh.vertices), bounds));
                bounds
            }
        }
    } else {
        vertex_bounds(&mesh.vertices)
    };
    world_bounds(mesh.model, local)
}

fn world_bounds(model: Mat4, local: Bounds) -> Bounds {
    if local == EVERYWHERE {
        return EVERYWHERE;
    }
    let world = crate::static_mesh::transform_aabb(model, local.0, local.1);
    if world.0.is_finite() && world.1.is_finite() {
        world
    } else {
        EVERYWHERE
    }
}

fn hash_of(write: impl FnOnce(&mut DefaultHasher)) -> u64 {
    let mut h = DefaultHasher::new();
    write(&mut h);
    h.finish()
}

/// One probe being signed: where it looks, the box of what it sees, and the order-independent
/// sums over what reaches it.
struct Signed {
    reach: Reach,
    receivers: Option<Bounds>,
    sum: u64,
    count: u64,
    /// The local lights in the order of the frame, and how many they are.
    lights: DefaultHasher,
    light_count: usize,
}

impl Signed {
    fn sees(&mut self, item: Bounds) {
        let cube = self.reach.cube();
        if !overlaps(item, cube) {
            return;
        }
        let seen = (item.0.max(cube.0), item.1.min(cube.1));
        self.receivers = Some(match self.receivers {
            Some(all) => (all.0.min(seen.0), all.1.max(seen.1)),
            None => seen,
        });
    }

    /// `casting` are the lights that cast a shadow of the item.
    fn reached_by(&self, item: Bounds, casting: Option<&Casting>) -> bool {
        overlaps(item, self.reach.cube())
            || casting
                .zip(self.receivers)
                .is_some_and(|(casting, onto)| casting.shades(item, onto, self.reach.sun_blur))
    }

    fn add(&mut self, hash: u64) {
        self.sum = self.sum.wrapping_add(hash);
        self.count += 1;
    }

    fn add_light(&mut self, hash: u64) {
        self.add(hash);
        hash.hash(&mut self.lights);
        self.light_count += 1;
    }

    fn finish(&self) -> u64 {
        hash_of(|h| {
            self.sum.hash(h);
            self.count.hash(h);
            // Of more lights than fit, the order can decide which ones light the capture.
            if self.light_count > crate::lighting::GPU_LOCAL_LIGHTS {
                self.lights.finish().hash(h);
            }
        })
    }
}

/// The content signature of every probe in `probes` (0 for probes that do not follow the
/// scene: other sources and `on_load`).
pub(crate) fn signatures(
    frame: &RenderFrame,
    probes: &[SceneProbe],
    atlas: AtlasContent<'_>,
) -> Vec<u64> {
    let mut signed: Vec<Option<Signed>> = probes
        .iter()
        .map(|sp| {
            (sp.probe.refresh == ProbeRefresh::OnChange)
                .then(|| Reach::of(sp, frame.settings.shadow_extent))
                .flatten()
                .map(|reach| Signed {
                    reach,
                    receivers: None,
                    sum: 0,
                    count: 0,
                    lights: DefaultHasher::new(),
                    light_count: 0,
                })
        })
        .collect();
    if signed.iter().all(Option::is_none) {
        return vec![0; probes.len()];
    }
    let half = Vec3::splat(0.5);
    let bounds: Vec<Bounds> = frame
        .instances
        .iter()
        .map(|i| world_bounds(Mat4::from_cols_array_2d(&i.model), (-half, half)))
        .chain(frame.meshes.iter().map(mesh_bounds))
        .collect();
    for probe in signed.iter_mut().flatten() {
        for item in &bounds {
            probe.sees(*item);
        }
    }
    // `time` in a surface hook makes what it draws change every tick.
    let timed: Vec<&str> = frame
        .shaders
        .materials
        .iter()
        .filter(|(_, m)| {
            frame
                .shaders
                .programs
                .get(&m.shader)
                .is_some_and(|hook| hook.contains("time"))
        })
        .map(|(id, _)| id.as_str())
        .collect();
    // Values that the game changed. The authored ones count for every probe.
    let changed: Vec<(&str, &crate::material_values::MaterialValues)> = frame
        .materials
        .iter()
        .filter_map(|(index, values)| {
            let (id, _) = frame.shaders.materials.iter().nth(*index)?;
            Some((id.as_str(), values))
        })
        .collect();
    let material = |id: Option<&str>, h: &mut DefaultHasher| {
        id.hash(h);
        if id.is_some_and(|id| timed.contains(&id)) {
            frame.tick.hash(h);
        }
        if let Some((_, values)) = changed.iter().find(|(c, _)| Some(*c) == id) {
            values.hash(h);
        }
    };
    // A hook can move vertices by them, from anywhere into the reach of a probe.
    for (id, values) in &changed {
        if frame.shaders.displacing.contains(*id) {
            let value = hash_of(|h| {
                id.hash(h);
                values.hash(h);
            });
            for probe in signed.iter_mut().flatten() {
                probe.add(value);
            }
        }
    }
    let local_shadows = crate::shadow_local::plan(&frame.scene_lights);
    let casting = Casting::with_plan(frame, &local_shadows);
    let casting_meshes = casting.for_meshes(frame);
    let (cubes, meshes) = bounds.split_at(frame.instances.len());
    let mut add = |item: Bounds, casting: Option<&Casting>, hash: &dyn Fn() -> u64| {
        let mut value = None;
        for probe in signed.iter_mut().flatten() {
            if probe.reached_by(item, casting) {
                probe.add(*value.get_or_insert_with(hash));
            }
        }
    };
    let cube_material = |index: usize| {
        // In ascending order, as the renderer needs them to be.
        let ranges = &frame.cube_materials;
        let next = ranges.partition_point(|(range, _)| range.start as usize <= index);
        let (range, id) = ranges[..next].last()?;
        ((index as u32) < range.end).then_some(id.as_str())
    };
    for (index, (instance, item)) in frame.instances.iter().zip(cubes).enumerate() {
        add(*item, Some(&casting), &|| {
            hash_of(|h| {
                1u8.hash(h);
                bytemuck::bytes_of(instance).hash(h);
                material(cube_material(index), h);
            })
        });
    }
    for (mesh, item) in frame.meshes.iter().zip(meshes) {
        let casting = mesh.cast_shadow.then_some(&casting_meshes);
        add(*item, casting, &|| {
            hash_of(|h| {
                2u8.hash(h);
                let weights = &frame.lightmaps.weights;
                crate::ibl::hash_mesh(mesh, weights, h);
                for (part, primitive) in mesh.asset.materials.iter().enumerate() {
                    let hidden = axiom_animation::part_set(&mesh.hidden, part);
                    if primitive.index_count > 0 && !hidden {
                        material(mesh.material_for(part), h);
                    }
                }
                for layer in mesh.lightmap.iter().flat_map(|l| &l.layers) {
                    // One that fades in comes with its weight, not when it is uploaded.
                    if layer.amount(weights).settled > 0.0 {
                        atlas(&layer.path).hash(h);
                    }
                }
            })
        });
    }
    for probe in signed.iter_mut().flatten() {
        for (index, light) in frame.scene_lights.iter().enumerate() {
            if light.light.kind != LightKind::Directional && probe.reach.lit_by(light) {
                probe.add_light(hash_of(|h| {
                    3u8.hash(h);
                    crate::ibl::hash_scene_light(light, h);
                    // Lights elsewhere can take or free the few shadow maps.
                    local_shadows.params(index).is_some().hash(h);
                }));
            }
        }
        for light in &frame.lights {
            let distance = light.position.distance(probe.reach.center);
            if distance <= probe.reach.radius() + light.radius {
                probe.add_light(hash_of(|h| {
                    4u8.hash(h);
                    for v in light.position.to_array().into_iter().chain(light.color) {
                        v.to_bits().hash(h);
                    }
                    light.intensity.to_bits().hash(h);
                    light.radius.to_bits().hash(h);
                }));
            }
        }
    }
    signed
        .iter()
        .map(|probe| probe.as_ref().map_or(0, Signed::finish))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::presentation::Instance;
    use axiom_core::{Entity, World};
    use serde_json::json;
    use std::collections::BTreeSet;

    fn probe(position: Vec3, far: f32) -> SceneProbe {
        SceneProbe {
            id: "probe".into(),
            position,
            probe: serde_json::from_value(json!({
                "box_extents": [5.0, 5.0, 5.0],
                "source": {"mode": "scene", "near": 0.1, "far": far}
            }))
            .unwrap(),
        }
    }

    fn block(at: [f32; 3], size: [f32; 3]) -> Instance {
        Instance::new(
            Mat4::from_scale_rotation_translation(size.into(), glam::Quat::IDENTITY, at.into()),
            [1.0; 3],
            0.0,
            false,
        )
    }

    /// A floor, a pillar next to the probe and a walker, lit from +X at 45 degrees.
    fn frame(walker: [f32; 3]) -> RenderFrame {
        let mut frame = crate::lighting::tests::frame();
        frame.instances = vec![
            block([0.0, -0.05, 0.0], [200.0, 0.1, 200.0]),
            block([3.0, 1.0, 0.0], [1.0, 2.0, 1.0]),
            block(walker, [0.5, 1.8, 0.5]),
        ];
        frame.scene_lights = vec![light("sun", "directional", Vec3::ZERO)];
        frame.probes = vec![probe(Vec3::new(0.0, 2.0, 0.0), 10.0)];
        frame
    }

    fn light(id: &str, kind: &str, position: Vec3) -> SceneLight {
        let mut light = json!({"kind": kind, "color": [1.0, 1.0, 1.0], "intensity": 1.0,
            "shadows": kind == "directional"});
        if kind != "directional" {
            light["range"] = json!(5.0);
        }
        SceneLight {
            id: id.into(),
            light: serde_json::from_value(light).unwrap(),
            position,
            direction: Vec3::new(-1.0, -1.0, 0.0).normalize(),
            right: Vec3::Z,
        }
    }

    fn signature(frame: &RenderFrame) -> u64 {
        signatures(frame, &frame.probes, &|_| None)[0]
    }

    #[test]
    fn only_what_a_probe_can_capture_counts() {
        // The volume ends at 10 m.
        let base = signature(&frame([30.0, 0.9, 0.0]));
        for elsewhere in [[31.0, 0.9, 0.0], [-60.0, 0.9, 4.0], [0.0, 0.9, 12.0]] {
            assert_eq!(signature(&frame(elsewhere)), base, "{elsewhere:?}");
        }
        let near = signature(&frame([6.0, 0.9, 0.0]));
        assert_ne!(near, base);
        assert_ne!(signature(&frame([6.1, 0.9, 0.0])), near);

        // Something high outside of the volume, between it and the sun, throws its shadow in.
        let mut high = frame([30.0, 28.0, 0.0]);
        let shaded = signature(&high);
        assert_ne!(shaded, base);
        // On the other side it does not, nor does it without a sun shadow.
        assert_eq!(signature(&frame([-30.0, 28.0, 0.0])), base);
        high.scene_lights[0].light.shadows = false;
        assert_eq!(signature(&high), base);
    }

    #[test]
    fn the_order_of_the_lists_does_not_count_but_repeats_do() {
        let mut a = frame([6.0, 0.9, 0.0]);
        a.cube_materials = vec![(1..2, "stone".into())];
        a.scene_lights.push(light("a", "point", Vec3::X));
        a.scene_lights.push(light("b", "point", Vec3::Y));
        let base = signature(&a);
        a.instances.swap(0, 1);
        a.cube_materials = vec![(0..1, "stone".into())];
        a.scene_lights.swap(1, 2);
        assert_eq!(signature(&a), base);
        a.cube_materials = vec![(1..2, "stone".into())];
        assert_ne!(signature(&a), base, "the material went to another cube");
        a.cube_materials = vec![(0..1, "stone".into())];
        a.instances.push(a.instances[0]);
        assert_ne!(signature(&a), base);
    }

    /// The values that the game gave a material count for the probes that see it.
    #[test]
    fn changed_values_of_a_material_count_where_it_is_seen() {
        let mut a = frame([6.0, 0.9, 0.0]);
        let book = |displacing: &[&str]| {
            let mut book = crate::shader::Prepared {
                displacing: displacing.iter().map(|id| id.to_string()).collect(),
                ..Default::default()
            };
            for id in ["other", "stone"] {
                let material = crate::shader::PreparedMaterial {
                    shader: "lit".into(),
                    values: [0.0; crate::shader::PARAMETER_SLOTS],
                    tint: [1.0; 4],
                    alpha: Default::default(),
                    cutoff: 0.5,
                    double_sided: None,
                    textures: Default::default(),
                };
                book.materials.insert(id.into(), material);
            }
            std::sync::Arc::new(book)
        };
        a.shaders = book(&[]);
        a.cube_materials = vec![(0..1, "stone".into())];
        let base = signature(&a);
        a.set_material_tint("other", [0.5; 4]).unwrap();
        assert_eq!(signature(&a), base);
        a.set_material_tint("stone", [0.5; 4]).unwrap();
        let grey = signature(&a);
        assert_ne!(grey, base);
        a.set_material_tint("stone", [0.6; 4]).unwrap();
        assert_ne!(signature(&a), grey);
        // Far away it is not seen.
        let mut far = frame([6.0, 0.9, 0.0]);
        far.shaders = a.shaders.clone();
        far.instances.insert(0, block([500.0, 0.0, 0.0], [1.0; 3]));
        far.cube_materials = vec![(0..1, "stone".into())];
        let base = signature(&far);
        far.set_material_tint("stone", [0.5; 4]).unwrap();
        assert_eq!(signature(&far), base);
        // Unless its shader moves vertices: they may come into view.
        far.shaders = book(&["stone"]);
        let base = signature(&far);
        far.set_material_tint("stone", [0.4; 4]).unwrap();
        assert_ne!(signature(&far), base);
    }

    #[test]
    fn local_lights_count_as_far_as_they_shine() {
        let mut a = frame([6.0, 0.9, 0.0]);
        let base = signature(&a);
        a.scene_lights.push(light("lamp", "point", Vec3::X * 40.0));
        assert_eq!(signature(&a), base);
        // The corners of the volume are 17.3 m away, the lamp shines 5 m.
        a.scene_lights[1].position = Vec3::X * 21.0;
        let lit = signature(&a);
        assert_ne!(lit, base);
        a.scene_lights[1].light.intensity = 2.0;
        assert_ne!(signature(&a), lit);
        a.scene_lights.pop();
        let particle = |x: f32| crate::vfx::Light {
            position: Vec3::X * x,
            radius: 2.0,
            color: [1.0; 3],
            intensity: 1.0,
            attachment: None,
        };
        a.lights = vec![particle(30.0)];
        assert_eq!(signature(&a), base);
        a.lights = vec![particle(3.0)];
        assert_ne!(signature(&a), base);

        // The sun shines everywhere, from wherever it stands.
        let common = crate::ibl::frame_world_signature(&a);
        a.scene_lights[0].position = Vec3::X * 9.0;
        assert_eq!(crate::ibl::frame_world_signature(&a), common);
        a.scene_lights[0].direction = Vec3::NEG_Y;
        assert_ne!(crate::ibl::frame_world_signature(&a), common);
    }

    #[test]
    fn what_a_lamp_throws_shadows_of_counts() {
        // Lamp at 30 m, the volume ends at 10 m, the walker between them.
        let lit = |walker: [f32; 3], shadows: bool, range: f32| {
            let mut a = frame(walker);
            let mut lamp = light("lamp", "point", Vec3::new(30.0, 3.0, 0.0));
            lamp.light.shadows = shadows;
            lamp.light.range = Some(range);
            a.scene_lights.push(lamp);
            a
        };
        let between = signature(&lit([24.0, 0.9, 0.0], true, 40.0));
        assert_ne!(signature(&lit([25.0, 0.9, 0.0], true, 40.0)), between);
        let behind = signature(&lit([34.0, 0.9, 0.0], true, 40.0));
        assert_ne!(behind, between);
        assert_eq!(signature(&lit([35.0, 0.9, 0.0], true, 40.0)), behind);
        for (shadows, range) in [(false, 40.0), (true, 5.0)] {
            assert_eq!(
                signature(&lit([24.0, 0.9, 0.0], shadows, range)),
                signature(&lit([25.0, 0.9, 0.0], shadows, range)),
            );
        }

        // There are few shadow maps: a lamp far away that is listed first takes the one here.
        let mut a = lit([34.0, 0.9, 0.0], true, 40.0);
        let mut other = light("other", "point", Vec3::X * 500.0);
        a.scene_lights.insert(1, other.clone());
        assert_eq!(signature(&a), behind);
        other.light.shadows = true;
        a.scene_lights[1] = other;
        assert_ne!(signature(&a), behind);
    }

    /// The capture takes 32 lamps; of equal ones the first in the frame.
    #[test]
    fn the_order_of_more_lamps_than_fit_counts() {
        let lamps = |count: usize, swapped: bool| {
            let mut a = frame([6.0, 0.9, 0.0]);
            for i in 0..count {
                let mut lamp = light(&format!("lamp_{i}"), "point", Vec3::Y);
                lamp.light.color = [1.0, 0.0, (i + 1 == count) as u8 as f32];
                a.scene_lights.push(lamp);
            }
            if swapped {
                a.scene_lights.swap(count - 1, count);
            }
            let plan = crate::shadow_local::plan(&a.scene_lights);
            let at = a.probes[0].position;
            let (packed, _) = crate::lighting::pack_local_lights_for_point(&a, &plan, at, 10.0);
            let blue = packed.iter().any(|l| l.color_intensity[2] > 0.0);
            (signature(&a), blue)
        };
        let max = crate::lighting::GPU_LOCAL_LIGHTS;
        assert_eq!(lamps(max, false), lamps(max, true));
        let (last, first) = (lamps(max + 1, false), lamps(max + 1, true));
        assert_eq!((last.1, first.1), (false, true));
        assert_ne!(last.0, first.0);
    }

    /// Without a directional light a probe near the origin shares the legacy shadow map, which
    /// is not seen from quite where the other maps of that sun are.
    #[test]
    fn a_caster_on_the_axis_of_the_legacy_map_counts() {
        let cast = |x: f32, center: Option<Vec3>| {
            let mut a = frame([x, 50.0, 23.33]);
            a.scene_lights.clear();
            a.instances[0] = block([0.0, 0.0, 0.0], [0.5, 0.1, 0.5]);
            a.instances.remove(1);
            a.probes = vec![probe(Vec3::Y * 0.5, 5.0)];
            a.shadow_center = center;
            signature(&a)
        };
        assert_ne!(cast(-30.0, None), cast(-40.0, None));
        assert_eq!(cast(-40.0, None), cast(-41.0, None));
        // A map that follows the camera never is the legacy one.
        assert_eq!(cast(-30.0, Some(Vec3::ZERO)), cast(-40.0, Some(Vec3::ZERO)));
    }

    #[test]
    fn a_caster_beside_what_its_filtered_shadow_reaches_counts() {
        let cast = |edge: f32| {
            let mut a = frame([edge + 0.25, 20.0, 0.0]);
            a.scene_lights[0].direction = Vec3::NEG_Y;
            a.settings.shadow_extent = 33.0;
            a.instances[0] = block([0.0, 0.0, 0.0], [0.05, 0.1, 0.05]);
            a.instances.remove(1);
            a.probes = vec![probe(Vec3::Y * 0.5, 5.0)];
            signature(&a)
        };
        assert_ne!(cast(0.035), cast(0.085));
        assert_eq!(cast(1.0), cast(1.05));

        // As wide as the texels of a lamp are where it still shines.
        let lamp = |edge: f32| {
            let mut a = frame([edge + 0.25, 20.0, 0.0]);
            a.scene_lights = vec![light("lamp", "point", Vec3::Y * 30.0)];
            a.scene_lights[0].light.shadows = true;
            a.scene_lights[0].light.range = Some(40.0);
            a.instances[0] = block([0.0, 0.0, 0.0], [0.05, 0.1, 0.05]);
            a.instances.remove(1);
            a.probes = vec![probe(Vec3::Y * 0.5, 5.0)];
            // Out of the light of the legacy sun, which shines from -X.
            a.instances[1].model[3][2] = -0.2;
            signature(&a)
        };
        assert_ne!(lamp(0.1), lamp(0.15));
        assert_eq!(lamp(2.0), lamp(2.05));
    }

    #[test]
    fn a_first_sky_switches_the_lighting_also_for_an_indoor_probe() {
        let mut a = frame([6.0, 0.9, 0.0]);
        a.scene_lights.clear();
        let legacy = crate::ibl::frame_world_signature(&a);
        let sky = |zenith: f32| {
            serde_json::from_value(json!({"mode": "gradient",
                "zenith_color": [zenith, 0.4, 0.8], "horizon_color": [0.7, 0.8, 0.9],
                "ground_color": [0.3, 0.3, 0.3]}))
            .unwrap()
        };
        a.environment.sky = Some(sky(0.2));
        let lit = crate::ibl::frame_world_signature(&a);
        assert_ne!(lit.scene, legacy.scene);
        a.environment.sky = Some(sky(0.3));
        let other = crate::ibl::frame_world_signature(&a);
        assert_eq!(other.scene, lit.scene);
        assert_ne!(other.sky, lit.sky);
    }

    #[test]
    fn each_probe_has_its_own_signature_and_on_load_has_none() {
        let mut a = frame([6.0, 0.9, 0.0]);
        a.probes.push(probe(Vec3::new(80.0, 2.0, 0.0), 10.0));
        a.probes.push(probe(Vec3::new(0.0, 2.0, 0.0), 10.0));
        a.probes[2].probe.refresh = ProbeRefresh::OnLoad;
        let of = |frame: &RenderFrame| signatures(frame, &frame.probes, &|_| None);
        let before = of(&a);
        a.instances[2] = block([7.0, 0.9, 0.0], [0.5, 1.8, 0.5]);
        let after = of(&a);
        assert_ne!(before[0], after[0]);
        assert_eq!(before[1], after[1]);
        assert_eq!((before[2], after[2]), (0, 0));
    }

    /// The renderer's cameras can differ from those the meshes were culled by (`camera.override`,
    /// the editor's Scene view): it goes by its own.
    #[test]
    fn a_mesh_kept_for_a_probe_is_drawn_when_another_camera_sees_it() {
        let mut frame = frame([6.0, 0.9, 0.0]);
        frame.scene_lights.clear();
        // Authored lighting, and still the legacy sun.
        frame.environment.ambient = Some(axiom_core::light::Ambient::Color {
            color: [0.2; 3],
            intensity: 1.0,
        });
        frame.settings.shadow_extent = 10.0;
        let view = |forward: Vec3| RenderView {
            id: "camera".into(),
            eye: Vec3::new(0.0, 1.0, 0.0),
            forward,
            up: Vec3::Y,
            camera: axiom_core::Camera::perspective(),
            instances: vec![],
        };
        let lighting = crate::lighting::pack(&frame);
        let behind = (Vec3::new(-1.0, 0.0, 49.0), Vec3::new(1.0, 2.0, 51.0));
        let size = [1920, 1080];
        let away = MainPasses::of(&frame, &[view(-Vec3::Z)], size, &lighting);
        assert!(!away.show(behind) && !away.shadow(behind));
        let both = MainPasses::of(&frame, &[view(-Vec3::Z), view(Vec3::Z)], size, &lighting);
        assert!(both.show(behind));
        // Far out, but on the way of the sun light to the shadow map.
        let toward = crate::lighting::shadow_suns(&frame)[1].unwrap();
        let caster = |distance: f32| {
            let at = toward * distance;
            (at - Vec3::ONE, at + Vec3::ONE)
        };
        assert!(away.shadow(caster(60.0)));
        let ambient = frame.environment.ambient.take();
        let legacy = crate::lighting::pack(&frame);
        let without = MainPasses::of(&frame, &[view(-Vec3::Z)], size, &legacy);
        assert!(!without.shadow(caster(60.0)), "only cubes are in that map");
        assert!(crate::lighting::sun_map_for_culling(&frame).is_none());
        frame.environment.ambient = ambient;
        // The map ends somewhere, also up the light: 92 m before the origin and 77 m behind it.
        let culled_by = crate::lighting::sun_map_for_culling(&frame);
        let casting = Casting::of_meshes(&frame);
        for (distance, drawn, kept) in [
            (90.0, true, true),
            (96.0, false, true),
            (110.0, false, false),
            (-74.0, true, true),
            (-80.0, false, true),
            (-95.0, false, false),
        ] {
            let item = caster(distance);
            assert_eq!(away.shadow(item), drawn, "{distance}");
            assert_eq!(casting.maps(culled_by, item), kept, "{distance}");
        }

        // A third of the height at the full width: 5.33 to 1, and 26.7 m to each side.
        let mut flat = view(-Vec3::Z);
        flat.camera.projection = axiom_core::Projection::Orthographic { height: 10.0 };
        flat.camera.viewport = [0.0, 0.0, 1.0, 1.0 / 3.0];
        let beside = |x: f32| (Vec3::new(x, 0.0, -11.0), Vec3::new(x + 1.0, 2.0, -9.0));
        let widest = crate::static_mesh::widest_frustum(&flat);
        let flat = MainPasses::of(&frame, &[flat], size, &lighting);
        assert!(flat.show(beside(22.0)) && !flat.show(beside(28.0)));
        let (min, max) = beside(22.0);
        assert!(crate::static_mesh::aabb_in_frustum(&widest, min, max));
    }

    /// The shadow map follows the camera: what throws a shadow into it from behind the camera is
    /// kept there and not round the world origin.
    #[test]
    fn meshes_out_of_view_cast_into_the_shadow_map_that_follows_the_camera() {
        let glb = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../content/animation/rigify.glb");
        let mut world = World::empty("test");
        for capability in ["render", "camera"] {
            world.capabilities.insert(capability.into(), 1);
        }
        world.systems.push(crate::static_mesh::SYSTEM.into());
        world.resources.insert(
            crate::static_mesh::LIBRARY.into(),
            json!({"meshes": {"prop": {"path": glb}}}),
        );
        world.resources.insert(
            "render.settings".into(),
            json!({"accent": [1.0, 1.0, 1.0], "shadow_extent": 13.0, "shadow_follow_camera": true}),
        );
        let mut entity = |id: &str, components: serde_json::Value| {
            let mut e = Entity::new(id);
            e.components = serde_json::from_value(components).unwrap();
            world.entities.push(e);
        };
        let at = |x: f32, y: f32, z: f32| json!({"position": [x, y, z]});
        // Looks along -z from x = 200; the sun stands behind it, 9 degrees high.
        entity(
            "camera",
            json!({"core.transform": at(200.0, 1.6, 0.0),
                "render.camera": axiom_core::Camera::perspective()}),
        );
        let low = glam::Quat::from_rotation_x(-9.0_f32.to_radians());
        entity(
            "sun",
            json!({"core.transform": {"position": [0.0, 0.0, 0.0], "rotation": low.to_array()},
                "render.light": {"kind": "directional", "color": [1.0, 1.0, 1.0],
                    "intensity": 1.0, "shadows": true}}),
        );
        let rise = 9.0_f32.to_radians().tan();
        for (id, x, y, z) in [
            ("behind", 200.0, 0.0, 6.0),
            ("far_up_the_light", 200.0, 60.0 * rise, 60.0),
            ("beside", 240.0, 0.0, 6.0),
            ("origin", 0.0, 0.0, 6.0),
        ] {
            entity(
                id,
                json!({"core.transform": at(x, y, z), "render.static_mesh": {"mesh": "prop"}}),
            );
        }
        let registry = crate::installed_registry();
        let rt = crate::world::WorldRuntime::new(&world, 1, registry).unwrap();
        let frame = rt.render_frame();
        let ids: Vec<&str> = frame.meshes.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(ids, ["behind", "far_up_the_light"]);
        // Out of the view, but in the shadow map as it is drawn.
        let lighting = crate::lighting::pack(&frame);
        let passes = MainPasses::of(&frame, &frame.views, [1280, 720], &lighting);
        for mesh in &frame.meshes {
            let bounds = mesh.pass_bounds.unwrap();
            assert!(!passes.show(bounds) && passes.shadow(bounds), "{}", mesh.id);
        }
    }

    /// The bug this module exists for: static meshes are culled by the camera, and the sun
    /// shadow follows it, so a camera walk changed the signature in every frame.
    #[test]
    fn a_walking_and_turning_camera_changes_no_signature() {
        walk(true);
        walk(false);
    }

    fn walk(authored: bool) {
        let glb = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../content/animation/rigify.glb");
        let mut world = World::empty("test");
        for capability in ["render", "camera"] {
            world.capabilities.insert(capability.into(), 1);
        }
        world.systems.push(crate::static_mesh::SYSTEM.into());
        world.resources.insert(
            crate::static_mesh::LIBRARY.into(),
            json!({"meshes": {"prop": {"path": glb}}}),
        );
        world.resources.insert(
            "render.settings".into(),
            json!({"accent": [1.0, 1.0, 1.0], "shadow_extent": 20.0, "shadow_follow_camera": true}),
        );
        if authored {
            world.resources.insert(
                "render.environment".into(),
                json!({"fog": {"color": [0.1, 0.1, 0.1], "density": 0.01}}),
            );
        }
        let mut entity = |id: &str, at: [f32; 3], component: &str, value: serde_json::Value| {
            let mut e = Entity::new(id);
            e.components
                .insert("core.transform".into(), json!({"position": at}));
            e.components.insert(component.into(), value);
            world.entities.push(e);
        };
        let mesh = json!({"mesh": "prop"});
        entity("near", [2.0, 0.0, 0.0], "render.static_mesh", mesh.clone());
        for (i, x) in [60.0, 90.0, 120.0, 150.0].into_iter().enumerate() {
            let id = format!("far_{i}");
            entity(&id, [x, 0.0, 0.0], "render.static_mesh", mesh.clone());
        }
        // Towards the legacy sun and high up: its shadow falls next to the probe.
        let high = Vec3::new(-0.45, 0.85, 0.35).normalize() * 80.0;
        entity("high", high.to_array(), "render.static_mesh", mesh.clone());
        entity(
            "room",
            [0.0, 2.0, 0.0],
            "render.reflection_probe",
            json!({"box_extents": [5.0, 5.0, 5.0], "source": {"mode": "scene", "far": 10.0}}),
        );
        // A lamp out of the volume, and something between them that throws its shadow in.
        entity(
            "lamp",
            [40.0, 2.0, 40.0],
            "render.light",
            json!({"kind": "point", "color": [1.0, 1.0, 1.0], "intensity": 1.0,
                "range": 60.0, "shadows": true}),
        );
        entity("between", [25.0, 0.0, 25.0], "render.static_mesh", mesh);
        let mut seen = BTreeSet::new();
        let mut centers = Vec::new();
        let mut probe_only = BTreeSet::new();
        let mut plans = Vec::new();
        for step in 0..16 {
            let turn = glam::Quat::from_rotation_y(step as f32 * 0.7);
            let mut camera = Entity::new("camera");
            camera.components.insert(
                "core.transform".into(),
                json!({"position": [step as f32 * 10.0, 1.6, 0.0], "rotation": turn.to_array()}),
            );
            camera.components.insert(
                "render.camera".into(),
                json!(axiom_core::Camera::perspective()),
            );
            let mut world = world.clone();
            world.entities.push(camera);
            let registry = crate::installed_registry();
            let rt = crate::world::WorldRuntime::new(&world, 1, registry).unwrap();
            let frame = rt.render_frame();
            centers.push(frame.shadow_center.unwrap());
            // What only the probe needs is in no other pass.
            let lighting = crate::lighting::pack(&frame);
            let passes = MainPasses::of(&frame, &frame.views, [1280, 720], &lighting);
            for m in &frame.meshes {
                if let Some(item) = m.pass_bounds {
                    assert!(!passes.show(item), "{} at step {step}", m.id);
                    // The culling keeps a bit more than what is in the map as it is drawn.
                    let map = crate::lighting::sun_map_for_culling(&frame);
                    if !Casting::of_meshes(&frame).maps(map, item) {
                        assert!(!passes.shadow(item), "{} at step {step}", m.id);
                        probe_only.insert(m.id.clone());
                    }
                }
            }
            let ids: Vec<String> = frame.meshes.iter().map(|m| m.id.clone()).collect();
            for kept in ["near", "between"] {
                assert!(ids.contains(&kept.into()), "{kept}: {ids:?}");
            }
            // The map of the legacy sun has only cubes in it without authored lighting.
            assert!(!authored || ids.contains(&"high".into()), "{ids:?}");
            seen.insert(ids);
            let common = crate::ibl::frame_world_signature(&frame);
            let content = signatures(&frame, &frame.probes, &|_| None);
            plans.push((common, content));
        }
        // Where the camera is far away nothing but the probe needs "high". The other two are in
        // the shadow map of the lamp in every frame.
        let only = authored.then(|| "high".to_string());
        assert_eq!(probe_only, BTreeSet::from_iter(only));
        assert!(seen.len() > 2, "the camera must cull something: {seen:?}");
        assert!(centers.windows(2).all(|pair| pair[0] != pair[1]));
        assert!(plans.iter().all(|plan| *plan == plans[0]), "{plans:?}");
    }

    #[test]
    fn static_bounds_do_not_outlive_their_buffer() {
        use axiom_animation::SkinnedVertex;
        let buffer = |x: f32| {
            Arc::new(vec![SkinnedVertex {
                position: Vec3::X * x,
                normal: Vec3::Y,
                uv: Default::default(),
                tangent: [1.0, 0.0, 0.0, 1.0],
                uv1: Default::default(),
            }])
        };
        let asset = Arc::new(crate::geometry::Geometry::default().build().unwrap());
        let mesh = |vertices| MeshFrame {
            id: "m".into(),
            asset: asset.clone(),
            vertices,
            model: Mat4::IDENTITY,
            material: None,
            material_slots: None,
            surface: None,
            hidden: Default::default(),
            style: None,
            style_space: [Mat4::IDENTITY; 2],
            cast_shadow: true,
            static_geometry: true,
            lightmap: None,
            pass_bounds: None,
        };
        // Freed buffers are allocated again at the same addresses.
        for i in 0..200 {
            let x = i as f32;
            assert_eq!(mesh_bounds(&mesh(buffer(x))), (Vec3::X * x, Vec3::X * x));
        }
        assert_eq!(mesh_bounds(&mesh(Arc::new(vec![]))), EVERYWHERE);
        assert_eq!(mesh_bounds(&mesh(buffer(f32::NAN))), EVERYWHERE);
    }
}
