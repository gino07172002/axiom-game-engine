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

/// A world-space box `(min, max)`.
pub(crate) type Bounds = (Vec3, Vec3);

const EVERYWHERE: Bounds = (Vec3::NEG_INFINITY, Vec3::INFINITY);

/// Content of a lightmap atlas, `(width, height, bytes hash)`, by path; `None` when the
/// renderer has no such atlas uploaded.
pub type AtlasContent<'a> = &'a dyn Fn(&str) -> Option<(u32, u32, u64)>;

/// The volume around a scene probe whose content counts for its capture.
#[derive(Clone, Copy)]
pub(crate) struct Reach {
    center: Vec3,
    radius: f32,
}

impl Reach {
    pub(crate) fn of(sp: &SceneProbe) -> Option<Self> {
        match sp.probe.source {
            // sqrt(3) * far bounds the far corners of all 6 90-degree capture faces.
            ReflectionProbeSource::Scene { far, .. } => Some(Self {
                center: sp.position,
                radius: far * 1.732_050_8,
            }),
            _ => None,
        }
    }

    fn cube(&self) -> Bounds {
        let r = Vec3::splat(self.radius);
        (self.center - r, self.center + r)
    }

    /// Whether the static-mesh culling must keep a mesh for this probe: it is in the volume, or
    /// its shadow may fall into it. (Conservative: it does not know the receivers.)
    pub(crate) fn needs(&self, item: Bounds, casts: bool, casting: &Casting) -> bool {
        overlaps(item, self.cube()) || casts && casting.shades(item, self.cube())
    }

    fn lit_by(&self, light: &SceneLight) -> bool {
        light.position.distance(self.center) <= self.radius + crate::lighting::light_reach(light)
    }
}

/// The lights of a frame that cast shadows.
pub(crate) struct Casting {
    /// Direction to the sun.
    sun: Option<Vec3>,
    /// Position and range of the spot and point lights that got a shadow map.
    lamps: [Option<(Vec3, f32)>; MAX_SPOT_SHADOWS + MAX_POINT_SHADOWS],
}

impl Casting {
    pub(crate) fn of(frame: &RenderFrame) -> Self {
        Self::with_plan(frame, &crate::shadow_local::plan(&frame.scene_lights))
    }

    pub(crate) fn with_plan(
        frame: &RenderFrame,
        plan: &crate::shadow_local::LocalShadowPlan,
    ) -> Self {
        let mut lamps = [None; MAX_SPOT_SHADOWS + MAX_POINT_SHADOWS];
        let chosen = plan.spot.iter().chain(&plan.point);
        for (lamp, index) in lamps.iter_mut().zip(chosen) {
            *lamp = index.map(|i| {
                let light = &frame.scene_lights[i];
                (light.position, light.light.range.unwrap_or(1.0))
            });
        }
        Self {
            sun: crate::lighting::shadow_sun(frame),
            lamps,
        }
    }

    /// Whether `item` can be in the shadow map of a spot or point light.
    fn lamp_reaches(&self, item: Bounds) -> bool {
        self.lamps.iter().flatten().any(|(position, range)| {
            let reach = Vec3::splat(*range);
            overlaps(item, (*position - reach, *position + reach))
        })
    }

    /// Whether `item` can be in the shadow map of the sun (`sun_map` is its matrix, when there
    /// is one) or of a local light: beside the first, no shadow of it falls into the map.
    pub(crate) fn maps(&self, sun_map: Option<Mat4>, item: Bounds) -> bool {
        let in_sun_map = sun_map.is_some_and(|map| {
            let (min, max) = crate::static_mesh::transform_aabb(map, item.0, item.1);
            min.x <= 1.0 && max.x >= -1.0 && min.y <= 1.0 && max.y >= -1.0
        });
        in_sun_map || self.lamp_reaches(item)
    }

    /// Whether a shadow of the box `item` can fall on the box `onto`.
    fn shades(&self, item: Bounds, onto: Bounds) -> bool {
        self.sun
            .is_some_and(|toward| shadow_falls_on(toward, item, onto))
            || self
                .lamps
                .iter()
                .flatten()
                .any(|(position, range)| lamp_shadow_falls_on(*position, *range, item, onto))
    }
}

/// What the passes of a frame that are not probe captures can show.
pub(crate) struct MainPasses {
    views: [Option<[Vec4; 6]>; axiom_core::MAX_CAMERAS],
    /// The matrix of the sun shadow map, when there is one.
    sun_map: Option<Mat4>,
    casting: Casting,
}

impl MainPasses {
    /// `views` are those the renderer draws: they can differ from `frame.views`, by which the
    /// static meshes were culled.
    pub(crate) fn of(
        frame: &RenderFrame,
        views: &[RenderView],
        lighting: &crate::lighting::PackedLighting,
    ) -> Self {
        let mut planes = [None; axiom_core::MAX_CAMERAS];
        for (out, view) in planes.iter_mut().zip(views) {
            *out = Some(crate::static_mesh::frustum_planes(view, 3.6));
        }
        Self {
            views: planes,
            sun_map: lighting.shadow.then_some(lighting.light_vp),
            casting: Casting::with_plan(frame, &lighting.local_shadows),
        }
    }

    /// Whether a camera can see `item`.
    pub(crate) fn show(&self, item: Bounds) -> bool {
        self.views
            .iter()
            .flatten()
            .any(|planes| crate::static_mesh::aabb_in_frustum(planes, item.0, item.1))
    }

    /// Whether `item` can be in the shadow map of the sun or of a local light.
    pub(crate) fn shadow(&self, item: Bounds) -> bool {
        self.casting.maps(self.sun_map, item)
    }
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

fn mesh_bounds(mesh: &MeshFrame) -> Bounds {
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

    fn reached_by(&self, item: Bounds, casts: bool, casting: &Casting) -> bool {
        overlaps(item, self.reach.cube())
            || casts
                && self
                    .receivers
                    .is_some_and(|onto| casting.shades(item, onto))
    }

    fn add(&mut self, hash: u64) {
        self.sum = self.sum.wrapping_add(hash);
        self.count += 1;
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
                .then(|| Reach::of(sp))
                .flatten()
                .map(|reach| Signed {
                    reach,
                    receivers: None,
                    sum: 0,
                    count: 0,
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
    let material = |id: Option<&str>, h: &mut DefaultHasher| {
        id.hash(h);
        if id.is_some_and(|id| timed.contains(&id)) {
            frame.tick.hash(h);
        }
    };
    let local_shadows = crate::shadow_local::plan(&frame.scene_lights);
    let casting = Casting::with_plan(frame, &local_shadows);
    let (cubes, meshes) = bounds.split_at(frame.instances.len());
    let mut add = |item: Bounds, casts: bool, hash: &dyn Fn() -> u64| {
        let mut value = None;
        for probe in signed.iter_mut().flatten() {
            if probe.reached_by(item, casts, &casting) {
                probe.add(*value.get_or_insert_with(hash));
            }
        }
    };
    for (index, (instance, item)) in frame.instances.iter().zip(cubes).enumerate() {
        add(*item, true, &|| {
            hash_of(|h| {
                1u8.hash(h);
                bytemuck::bytes_of(instance).hash(h);
                let id = frame
                    .cube_materials
                    .iter()
                    .find(|(range, _)| range.contains(&(index as u32)))
                    .map(|(_, id)| id.as_str());
                material(id, h);
            })
        });
    }
    for (mesh, item) in frame.meshes.iter().zip(meshes) {
        add(*item, mesh.cast_shadow, &|| {
            hash_of(|h| {
                2u8.hash(h);
                crate::ibl::hash_mesh(mesh, h);
                material(mesh.material.as_deref(), h);
                if let Some(lightmap) = &mesh.lightmap {
                    atlas(&lightmap.path).hash(h);
                }
            })
        });
    }
    for probe in signed.iter_mut().flatten() {
        for (index, light) in frame.scene_lights.iter().enumerate() {
            if light.light.kind != LightKind::Directional && probe.reach.lit_by(light) {
                probe.add(hash_of(|h| {
                    3u8.hash(h);
                    crate::ibl::hash_scene_light(light, h);
                    // Lights elsewhere can take or free the few shadow maps.
                    local_shadows.params(index).is_some().hash(h);
                }));
            }
        }
        for light in &frame.lights {
            let distance = light.position.distance(probe.reach.center);
            if distance <= probe.reach.radius + light.radius {
                probe.add(hash_of(|h| {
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
        .map(|probe| {
            probe.as_ref().map_or(0, |p| {
                hash_of(|h| {
                    p.sum.hash(h);
                    p.count.hash(h);
                })
            })
        })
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
        // The volume ends at 17.3 m.
        let base = signature(&frame([30.0, 0.9, 0.0]));
        for elsewhere in [[31.0, 0.9, 0.0], [-60.0, 0.9, 4.0], [22.0, 0.9, 0.0]] {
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

    #[test]
    fn local_lights_count_as_far_as_they_shine() {
        let mut a = frame([6.0, 0.9, 0.0]);
        let base = signature(&a);
        a.scene_lights.push(light("lamp", "point", Vec3::X * 40.0));
        assert_eq!(signature(&a), base);
        // 17.3 m and a range of 5 m.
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
        // Lamp at 30 m, the volume ends at 17.3 m, the walker between them.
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
        let away = MainPasses::of(&frame, &[view(-Vec3::Z)], &lighting);
        assert!(!away.show(behind) && !away.shadow(behind));
        let both = MainPasses::of(&frame, &[view(-Vec3::Z), view(Vec3::Z)], &lighting);
        assert!(both.show(behind));
        // Far out, but on the way of the sun light to the shadow map.
        let toward = crate::lighting::shadow_sun(&frame).unwrap();
        let up = toward * 60.0;
        assert!(away.shadow((up - Vec3::ONE, up + Vec3::ONE)));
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
        assert!(frame.meshes.iter().all(|m| m.probe_bounds.is_none()));
    }

    /// The bug this module exists for: static meshes are culled by the camera, and the sun
    /// shadow follows it, so a camera walk changed the signature in every frame.
    #[test]
    fn a_walking_and_turning_camera_changes_no_signature() {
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
            let passes = MainPasses::of(&frame, &frame.views, &lighting);
            for m in &frame.meshes {
                if let Some(item) = m.probe_bounds {
                    let drawn = passes.show(item) || passes.shadow(item);
                    assert!(!drawn, "{} at step {step}", m.id);
                    probe_only.insert(m.id.clone());
                }
            }
            let ids: Vec<String> = frame.meshes.iter().map(|m| m.id.clone()).collect();
            for kept in ["near", "high", "between"] {
                assert!(ids.contains(&kept.into()), "{kept}: {ids:?}");
            }
            seen.insert(ids);
            let common = crate::ibl::frame_world_signature(&frame);
            let content = signatures(&frame, &frame.probes, &|_| None);
            plans.push((common, content));
        }
        // Where the camera is far away nothing but the probe needs "high". The other two are in
        // the shadow map of the lamp in every frame.
        assert_eq!(probe_only, BTreeSet::from(["high".to_string()]));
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
            probe_bounds: None,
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
