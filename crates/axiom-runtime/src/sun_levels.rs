//! Sun shadows that reach far (`render.settings.shadow_distance`): up to [`MAX`] maps around one
//! centre, each wider and coarser than the one before. A point is looked up in the finest map
//! that has it; toward its edge a map gives way to the next, and the last one to the light.
//!
//! All maps of a frame have the same depth range, so which one a point uses goes only by where
//! it is across the light. A caster that lies well inside a map is therefore in no wider one.
use crate::presentation::RenderFrame;
use crate::probe_reach::{Bounds, FILTER_TEXELS};
use glam::{Mat4, Vec3};

/// Maps of a frame at most (`sun_shadow` in shadow.wgsl).
pub const MAX: usize = 3;
/// The outer share of a map in which it gives way to the next (as in shadow.wgsl).
const FADE: f32 = 0.1;
/// A map this many times as wide as the one before gets another in between.
const STEP: f32 = 4.0;
/// How far in front of a map, and how far beyond the ground it covers, its depth reaches (m).
const DEPTH: f32 = 95.0;

/// The shadow maps of sun 0 in a frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SunLevels {
    maps: [Mat4; MAX],
    count: usize,
    /// Of each map: the share around its middle where no wider one is read.
    inner: [f32; MAX],
}

/// Half the widths of the maps, narrow to wide, when there is more than one.
fn extents(frame: &RenderFrame) -> Option<([f32; MAX], usize)> {
    let near = frame.settings.shadow_extent;
    let far = frame.settings.shadow_distance.filter(|far| *far > near)?;
    if !crate::lighting::authored(frame) || crate::lighting::shadow_suns(frame)[0].is_none() {
        return None;
    }
    Some(if far <= STEP * near {
        ([near, far, 0.0], 2)
    } else {
        ([near, (near * far).sqrt(), far], 3)
    })
}

/// Whether the sun shadows of the frame reach beyond `shadow_extent`.
pub(crate) fn reach_far(frame: &RenderFrame) -> bool {
    extents(frame).is_some()
}

fn map(frame: &RenderFrame, extent: f32, far: f32, texels: u32) -> Option<Mat4> {
    let toward = crate::lighting::shadow_suns(frame)[0]?;
    let center = frame.shadow_center.unwrap_or(Vec3::ZERO);
    let depth = far + DEPTH;
    Some(crate::lighting::sun_light_vp_deep(
        toward, extent, center, texels, depth,
    ))
}

/// The widest map of a frame that has more than one, `larger` than it is to each side.
pub(crate) fn widest(frame: &RenderFrame, larger: f32, texels: u32) -> Option<Mat4> {
    let (extents, count) = extents(frame)?;
    let far = extents[count - 1];
    map(frame, far + larger, far, texels)
}

impl SunLevels {
    /// Only `map`.
    pub(crate) fn one(map: Mat4) -> Self {
        Self {
            maps: [map; MAX],
            count: 1,
            inner: [0.0; MAX],
        }
    }
    /// The maps of a frame that has more than one.
    pub(crate) fn of(frame: &RenderFrame, texels: u32) -> Option<Self> {
        let (extents, count) = extents(frame)?;
        let far = extents[count - 1];
        let mut levels = Self::one(map(frame, extents[0], far, texels)?);
        levels.count = count;
        for i in 1..count {
            levels.maps[i] = map(frame, extents[i], far, texels)?;
            // What the filter of the wider map reads beside a point where this one gives way.
            let beside = FILTER_TEXELS * 2.0 / texels as f32 * extents[i] / extents[i - 1];
            levels.inner[i - 1] = 1.0 - FADE - beside;
        }
        Some(levels)
    }
    pub(crate) fn maps(&self) -> &[Mat4] {
        &self.maps[..self.count]
    }
    /// The wider maps for the globals, and how many there are.
    pub(crate) fn uniform(&self) -> ([[[f32; 4]; 4]; MAX - 1], [f32; 4]) {
        let wider = [1, 2].map(|i| self.maps[i].to_cols_array_2d());
        (wider, [(self.count - 1) as f32, 0.0, 0.0, 0.0])
    }
    /// The first and the last map a caster has to be drawn into; `None` when it is in none.
    pub(crate) fn holding(&self, item: Bounds) -> Option<(u8, u8)> {
        let mut first = None;
        for (i, map) in self.maps().iter().enumerate() {
            let (low, high) = crate::static_mesh::transform_aabb(*map, item.0, item.1);
            let across = low
                .truncate()
                .abs()
                .max(high.truncate().abs())
                .max_element();
            let apart = low.cmpgt(Vec3::ONE) | high.cmplt(Vec3::new(-1.0, -1.0, 0.0));
            if first.is_none() && !apart.any() {
                first = Some(i as u8);
            }
            if let Some(first) = first.filter(|_| across <= self.inner[i]) {
                return Some((first, i as u8));
            }
        }
        first.map(|first| (first, self.count as u8 - 1))
    }
}

/// The depth textures of the maps: layers of one array.
pub(crate) struct SunMap {
    /// All layers, to read them.
    pub(crate) all: wgpu::TextureView,
    /// Each layer, to draw into it.
    pub(crate) layers: Vec<wgpu::TextureView>,
}

impl SunMap {
    pub(crate) fn new(device: &wgpu::Device, texels: u32, layers: usize) -> Self {
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("sun shadow"),
            size: wgpu::Extent3d {
                width: texels,
                height: texels,
                depth_or_array_layers: layers as u32,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Depth32Float,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let view = |dimension, base_array_layer, count| {
            texture.create_view(&wgpu::TextureViewDescriptor {
                dimension: Some(dimension),
                base_array_layer,
                array_layer_count: Some(count),
                ..Default::default()
            })
        };
        let layer = |i| view(wgpu::TextureViewDimension::D2, i, 1);
        Self {
            all: view(wgpu::TextureViewDimension::D2Array, 0, layers as u32),
            layers: (0..layers as u32).map(layer).collect(),
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::lighting::tests::{gpu, light, sun_shadow_at};
    use bytemuck::Zeroable;
    use serde_json::json;

    /// Maps of 10, 28.3 and 80 m to each side, seen along `toward`.
    pub(crate) fn frame(toward: Vec3) -> RenderFrame {
        let mut frame = crate::lighting::tests::frame();
        let sun =
            json!({"kind": "directional", "color": [1, 1, 1], "intensity": 1, "shadows": true});
        frame.scene_lights = vec![light("sun", sun, Vec3::ZERO, -toward)];
        frame.settings.shadow_extent = 10.0;
        frame.settings.shadow_distance = Some(80.0);
        frame
    }
    fn at(place: Vec3) -> Bounds {
        (place - Vec3::ONE, place + Vec3::ONE)
    }

    #[test]
    fn there_are_as_many_maps_as_the_distance_needs() {
        let mut frame = frame(Vec3::Z);
        let count = |frame: &RenderFrame| SunLevels::of(frame, 2048).map(|l| l.maps().len());
        assert_eq!(count(&frame), Some(3));
        for (far, maps) in [
            (Some(40.0), Some(2)),
            (Some(41.0), Some(3)),
            (Some(10.0), None),
            (None, None),
        ] {
            frame.settings.shadow_distance = far;
            assert_eq!(count(&frame), maps, "{far:?}");
            assert_eq!(reach_far(&frame), maps.is_some());
            let packed = crate::lighting::pack(&frame);
            assert_eq!(packed.sun_levels.maps().len(), maps.unwrap_or(1));
            assert_eq!(packed.light_vp, packed.sun_levels.maps()[0]);
            if maps.is_none() {
                assert_eq!(
                    packed.light_vp,
                    crate::lighting::sun_light_vp(Vec3::Z, 10.0)
                );
            }
        }
        frame.settings.shadow_distance = Some(80.0);
        frame.scene_lights[0].light.shadows = false;
        assert_eq!(count(&frame), None);
        // The look of a world that authors no lighting has one map.
        frame.scene_lights.clear();
        assert_eq!(count(&frame), None);
    }

    /// The real shader: which map a point is looked up in, and how one gives way to the next.
    #[test]
    fn a_point_is_looked_up_in_the_finest_map_that_has_it() {
        let Some(gpu) = gpu() else {
            return;
        };
        let packed = crate::lighting::pack(&frame(Vec3::Z));
        let mut globals = crate::render::Globals::zeroed();
        globals.light_vp = packed.light_vp.to_cols_array_2d();
        (globals.sun_far, globals.sun_levels) = packed.sun_levels.uniform();
        globals.suns = packed.suns;
        globals.ambient[1][3] = 1.0;
        let middle = 800.0_f32.sqrt();
        let across = [5.0, 8.9, 9.5, 15.0, 0.95 * middle, 40.0, 71.0, 76.0, 90.0];
        let points: Vec<_> = (across.iter())
            .map(|x| [[-x, 3.0, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0]])
            .collect();
        // A map is all in the shadow (0) or empty (1).
        for (maps, want) in [
            (
                [0.0, 1.0, 1.0],
                [0.0, 0.0, 0.5, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0],
            ),
            (
                [1.0, 0.0, 1.0],
                [1.0, 1.0, 0.5, 0.0, 0.5, 1.0, 1.0, 1.0, 1.0],
            ),
            (
                [1.0, 1.0, 0.0],
                [1.0, 1.0, 1.0, 1.0, 0.5, 0.0, 0.0, 0.5, 1.0],
            ),
        ] {
            let lit = sun_shadow_at(&gpu, &globals, &maps, &points);
            let close = lit
                .iter()
                .zip(want)
                .all(|(a, b): (&f32, f32)| (a - b).abs() < 0.02);
            assert!(close, "{maps:?}: {lit:?}");
        }
        // A wall in the wide map: what stands on it is lit, what is half a metre behind is not.
        let wall = packed.sun_levels.maps()[2].project_point3(Vec3::ZERO).z;
        let points = [0.0, -0.05, -0.5].map(|z| [[40.0, 3.0, z, 0.0], [0.0, 0.0, 1.0, 0.0]]);
        let lit = sun_shadow_at(&gpu, &globals, &[1.0, 1.0, wall], &points);
        assert_eq!(lit, [1.0, 1.0, 0.0]);
    }

    #[test]
    fn a_caster_is_only_in_the_maps_that_can_show_its_shadow() {
        let frame = frame(Vec3::Z);
        let levels = SunLevels::of(&frame, 2048).unwrap();
        let held = |x: f32| levels.holding(at(Vec3::X * x));
        assert_eq!(held(0.0), Some((0, 0)));
        assert_eq!(held(8.5), Some((0, 1)), "where the first gives way");
        assert_eq!(held(10.5), Some((0, 1)), "over the edge");
        assert_eq!(held(-15.0), Some((1, 1)));
        assert_eq!(held(26.0), Some((1, 2)));
        assert_eq!(held(50.0), Some((2, 2)));
        assert_eq!(held(80.5), Some((2, 2)));
        assert_eq!(held(82.0), None);
        // As deep as the ground of the widest map can lie.
        assert_eq!(levels.holding(at(Vec3::Z * 170.0)), Some((0, 0)));
        assert_eq!(levels.holding(at(Vec3::Z * -170.0)), Some((0, 0)));
        assert_eq!(levels.holding(at(Vec3::Z * 180.0)), None);
        assert_eq!(levels.holding(at(Vec3::Z * -180.0)), None);
        let everything = (Vec3::splat(-500.0), Vec3::splat(500.0));
        assert_eq!(levels.holding(everything), Some((0, 2)));
        // The coarser the maps, the further beside a point they are read.
        let coarse = SunLevels::of(&frame, 256).unwrap();
        assert_eq!(levels.holding(at(Vec3::X * 7.5)), Some((0, 0)));
        assert_eq!(coarse.holding(at(Vec3::X * 7.5)), Some((0, 1)));
        // Culled before by the widest map, a little larger.
        let culled_by = crate::lighting::sun_map_for_culling(&frame);
        let casting = crate::probe_reach::Casting::of_meshes(&frame);
        for (x, kept) in [(82.0, true), (88.0, true), (90.0, false)] {
            assert_eq!(casting.maps(culled_by, at(Vec3::X * x)), kept, "{x}");
        }
        let lighting = crate::lighting::pack(&frame);
        let passes = crate::probe_reach::MainPasses::of(&frame, &[], [64, 64], &lighting);
        assert!(passes.shadow(at(Vec3::X * 80.5)) && !passes.shadow(at(Vec3::X * 82.0)));
    }

    /// A probe near the origin otherwise uses the map of the frame, whose depth is another now.
    #[test]
    fn a_probe_capture_does_not_depend_on_how_far_the_shadows_reach() {
        let mut frame = frame(Vec3::Z);
        let scene = |f: &RenderFrame| crate::ibl::frame_world_signature_with_shadow(f, 2048).scene;
        let far = scene(&frame);
        frame.settings.shadow_distance = Some(90.0);
        assert_eq!(scene(&frame), far);
        frame.settings.shadow_distance = None;
        assert_ne!(scene(&frame), far, "then it has a shadow map of its own");
        frame.shadow_center = Some(Vec3::X);
        assert_eq!(scene(&frame), far);
    }

    #[test]
    fn a_scene_can_have_a_distance_of_its_own() {
        let mut world = axiom_core::World::empty("test");
        world.capabilities.insert("render".into(), 1);
        world.resources.insert(
            "render.settings".into(),
            json!({"accent": [1, 1, 1], "shadow_extent": 13, "shadow_distance": 60}),
        );
        world.scenes = ["room", "yard"]
            .map(|id| {
                let far = if id == "room" { 0 } else { 120 };
                let scene =
                    json!({"id": id, "entities": [], "active": false, "shadow_distance": far});
                serde_json::from_value(scene).unwrap()
            })
            .into();
        let registry = crate::installed_registry();
        let mut rt = crate::world::WorldRuntime::new(&world, 1, registry).unwrap();
        assert_eq!(rt.render_frame().settings.shadow_distance, Some(60.0));
        for (scene, far) in [("room", None), ("yard", Some(120.0))] {
            rt.set_active_scenes(Some(&[scene.into()]));
            assert_eq!(rt.render_frame().settings.shadow_distance, far, "{scene}");
        }
    }
}
