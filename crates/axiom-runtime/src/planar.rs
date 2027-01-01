//! `render.planar_reflection`: a flat mirror. The camera is mirrored at the plane of the pane and
//! draws the world once more into a smaller picture, which the pane then shows. A camera mirrored
//! with its up and forward is a camera again, whose picture has left and right changed, so the
//! usual pipelines and the usual culling do for it.
use crate::presentation::{RenderFrame, RenderView};
use crate::static_mesh::{aabb_in_frustum, frustum_planes, widest_frustum};
use glam::{Mat4, Vec3, Vec4};

/// An enabled mirror of the active scenes.
#[derive(Clone, Debug)]
pub struct SceneMirror {
    pub id: String,
    pub mirror: axiom_core::RenderPlanarReflection,
    pub model: Mat4,
}

impl SceneMirror {
    /// The pane: a square of 1 x 1 in the plane z = 0.
    fn pane(&self) -> Mat4 {
        let [w, h] = self.mirror.size;
        self.model * Mat4::from_scale(Vec3::new(w, h, 1.0))
    }
    fn corners(&self) -> [Vec3; 4] {
        let pane = self.pane();
        [(-0.5, -0.5), (0.5, -0.5), (-0.5, 0.5), (0.5, 0.5)]
            .map(|(x, y)| pane.transform_point3(Vec3::new(x, y, 0.0)))
    }
    fn bounds(&self) -> (Vec3, Vec3) {
        let corners = self.corners();
        let low = corners.into_iter().reduce(Vec3::min);
        let high = corners.into_iter().reduce(Vec3::max);
        (low.unwrap_or_default(), high.unwrap_or_default())
    }
    /// The plane, whose normal points to where the mirror is looked at from. None for a pane
    /// that a scale has made flat.
    fn plane(&self) -> Option<Vec4> {
        let pane = self.pane();
        let (x, y) = (pane.x_axis.truncate(), pane.y_axis.truncate());
        let normal = x.cross(y).try_normalize()?;
        let through = pane.w_axis.truncate();
        Some(normal.extend(-normal.dot(through)))
    }
    /// How far the eye is from the nearest point of the pane.
    fn distance(&self, eye: Vec3) -> f32 {
        let pane = self.pane();
        let (x, y) = (pane.x_axis.truncate(), pane.y_axis.truncate());
        let from = eye - pane.w_axis.truncate();
        let along = |axis: Vec3| (from.dot(axis) / axis.length_squared()).clamp(-0.5, 0.5);
        (from - x * along(x) - y * along(y)).length()
    }
}

/// A mirror as a view sees it.
#[derive(Clone)]
pub(crate) struct Mirrored {
    pub index: usize,
    /// The mirrored camera.
    pub view: RenderView,
    pub plane: Vec4,
    /// Below 1 near `max_distance`.
    pub shown: f32,
    distance: f32,
}

/// What `view` sees of a mirror, if it is before it and not too far.
fn mirrored(index: usize, mirror: &SceneMirror, view: &RenderView) -> Option<Mirrored> {
    let plane = (mirror.plane()).filter(|_| mirror.mirror.intensity > 0.0)?;
    let normal = plane.truncate();
    let before = normal.dot(view.eye) + plane.w;
    // As good as in the plane there is nothing to see in it.
    if before < 0.01 {
        return None;
    }
    let distance = mirror.distance(view.eye);
    let far = mirror.mirror.max_distance;
    if distance >= far {
        return None;
    }
    let turned = |v: Vec3| v - normal * (2.0 * normal.dot(v));
    Some(Mirrored {
        index,
        view: RenderView {
            id: crate::world::ONLY_CULLS.into(),
            eye: view.eye - normal * (2.0 * before),
            forward: turned(view.forward),
            up: turned(view.up),
            camera: view.camera.clone(),
            instances: vec![],
        },
        plane,
        shown: ((far - distance) / (far * 0.2)).min(1.0),
        distance,
    })
}

/// The mirrored cameras of every mirror `view` may show on any screen.
pub(crate) fn views<'a>(
    mirrors: &'a [SceneMirror],
    view: &'a RenderView,
) -> impl Iterator<Item = RenderView> + 'a {
    let planes = (!mirrors.is_empty()).then(|| widest_frustum(view));
    let seen = move |mirror: &SceneMirror| {
        let (low, high) = mirror.bounds();
        planes.is_some_and(|planes| aabb_in_frustum(&planes, low, high))
    };
    (mirrors.iter().enumerate())
        .filter(move |(_, mirror)| seen(mirror))
        .filter_map(move |(i, mirror)| Some(mirrored(i, mirror, view)?.view))
}

/// The one mirror a frame has: the nearest that `view` can see.
pub(crate) fn choose(frame: &RenderFrame, view: &RenderView, aspect: f32) -> Option<Mirrored> {
    if frame.mirrors.is_empty() {
        return None;
    }
    let planes = frustum_planes(view, aspect);
    let seen = frame
        .rooms
        .as_ref()
        .and_then(|r| Some((r, r.seen_by(view)?)));
    let shows = |mirror: &SceneMirror| {
        let (low, high) = mirror.bounds();
        aabb_in_frustum(&planes, low, high)
            && (seen.as_ref()).is_none_or(|(rooms, seen)| rooms.shows(seen, (low, high)))
    };
    (frame.mirrors.iter().enumerate())
        .filter(|(_, mirror)| shows(mirror))
        .filter_map(|(i, mirror)| mirrored(i, mirror, view))
        .min_by(|a, b| a.distance.total_cmp(&b.distance))
}

/// `projection` with its near plane laid into `plane` (of the world), so that what is behind the
/// mirror does not stand before it. Where a point is on the picture stays the same.
pub(crate) fn cut_at(projection: Mat4, view: Mat4, plane: Vec4) -> Mat4 {
    let plane = view.inverse().transpose() * plane;
    let corner = Vec4::new(plane.x.signum(), plane.y.signum(), 1.0, 1.0);
    let far = plane.dot(projection.inverse() * corner);
    if far <= 1e-6 {
        return projection;
    }
    let mut rows = projection.transpose();
    rows.z_axis = plane / far;
    rows.transpose()
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct GpuMirror {
    model: [[f32; 4]; 4],
    tint: [f32; 4],
    look: [f32; 4],
    normal: [f32; 4],
}

struct Target {
    color: wgpu::TextureView,
    depth: wgpu::TextureView,
    group: wgpu::BindGroup,
    size: [u32; 2],
    format: wgpu::TextureFormat,
}

pub(crate) struct PlanarGpu {
    layout: wgpu::BindGroupLayout,
    uniform: wgpu::Buffer,
    sampler: wgpu::Sampler,
    shader: wgpu::ShaderModule,
    pipeline_layout: wgpu::PipelineLayout,
    /// For the formats used up to now: with and without HDR.
    pipelines: Vec<(wgpu::TextureFormat, wgpu::RenderPipeline)>,
    target: Option<Target>,
}

const SHADER: &str = concat!(
    include_str!("lighting.wgsl"),
    include_str!("shadow_local_none.wgsl"),
    include_str!("ibl_none.wgsl"),
    include_str!("mirror.wgsl")
);

impl PlanarGpu {
    pub(crate) fn new(device: &wgpu::Device, scene_layout: &wgpu::BindGroupLayout) -> Self {
        let fragment = wgpu::ShaderStages::FRAGMENT;
        let entry = |binding, visibility, ty| wgpu::BindGroupLayoutEntry {
            binding,
            visibility,
            ty,
            count: None,
        };
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("mirror"),
            entries: &[
                entry(
                    0,
                    wgpu::ShaderStages::VERTEX_FRAGMENT,
                    wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                ),
                entry(
                    1,
                    fragment,
                    wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                ),
                entry(
                    2,
                    fragment,
                    wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                ),
            ],
        });
        Self {
            uniform: device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("mirror"),
                size: std::mem::size_of::<GpuMirror>() as u64,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }),
            sampler: device.create_sampler(&wgpu::SamplerDescriptor {
                label: Some("mirror"),
                mag_filter: wgpu::FilterMode::Linear,
                min_filter: wgpu::FilterMode::Linear,
                ..Default::default()
            }),
            shader: device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("mirror"),
                source: wgpu::ShaderSource::Wgsl(SHADER.into()),
            }),
            pipeline_layout: device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("mirror"),
                bind_group_layouts: &[scene_layout, &layout],
                push_constant_ranges: &[],
            }),
            layout,
            pipelines: vec![],
            target: None,
        }
    }

    /// The pane of this frame, and a picture of `size` pixels for it.
    pub(crate) fn prepare(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        mirror: &SceneMirror,
        seen: &Mirrored,
        size: [u32; 2],
        format: wgpu::TextureFormat,
    ) {
        let look = &mirror.mirror;
        let [r, g, b] = look.tint;
        let ripple = look.ripple.unwrap_or_default();
        queue.write_buffer(
            &self.uniform,
            0,
            bytemuck::bytes_of(&GpuMirror {
                model: mirror.pane().to_cols_array_2d(),
                tint: [r, g, b, look.intensity * seen.shown],
                look: [look.fresnel, ripple.strength, ripple.density, ripple.speed],
                normal: seen.plane.to_array(),
            }),
        );
        if !self.pipelines.iter().any(|(f, _)| *f == format) {
            let pipeline = self.pipeline(device, format);
            self.pipelines.push((format, pipeline));
        }
        if (self.target.as_ref()).is_some_and(|t| t.size == size && t.format == format) {
            return;
        }
        let color = device
            .create_texture(&wgpu::TextureDescriptor {
                label: Some("mirror"),
                size: wgpu::Extent3d {
                    width: size[0],
                    height: size[1],
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                    | wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            })
            .create_view(&Default::default());
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("mirror"),
            layout: &self.layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: self.uniform.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&color),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::Sampler(&self.sampler),
                },
            ],
        });
        self.target = Some(Target {
            color,
            depth: crate::render::depth_view(device, size[0], size[1], "mirror depth", false),
            group,
            size,
            format,
        });
    }

    fn pipeline(&self, device: &wgpu::Device, format: wgpu::TextureFormat) -> wgpu::RenderPipeline {
        device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("mirror"),
            layout: Some(&self.pipeline_layout),
            vertex: wgpu::VertexState {
                module: &self.shader,
                entry_point: Some("vs_mirror"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            fragment: Some(wgpu::FragmentState {
                module: &self.shader,
                entry_point: Some("fs_mirror"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::COLOR,
                })],
            }),
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleStrip,
                ..Default::default()
            },
            depth_stencil: Some(wgpu::DepthStencilState {
                format: wgpu::TextureFormat::Depth32Float,
                depth_write_enabled: false,
                depth_compare: wgpu::CompareFunction::LessEqual,
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample: Default::default(),
            multiview: None,
            cache: None,
        })
    }

    /// The picture that the mirrored camera draws into, and its depth.
    pub(crate) fn picture(&self) -> Option<(&wgpu::TextureView, &wgpu::TextureView, [u32; 2])> {
        (self.target.as_ref()).map(|t| (&t.color, &t.depth, t.size))
    }

    /// Draws the pane. Group 0 is that of the view that looks at it.
    pub(crate) fn draw(&self, pass: &mut wgpu::RenderPass<'_>) -> (u32, u64) {
        let Some(target) = &self.target else {
            return (0, 0);
        };
        let Some((_, pipeline)) = self.pipelines.iter().find(|(f, _)| *f == target.format) else {
            return (0, 0);
        };
        pass.set_pipeline(pipeline);
        pass.set_bind_group(1, &target.group, &[]);
        pass.draw(0..4, 0..1);
        (1, 2)
    }
}

/// How far the pane is for the order of the blended surfaces.
pub(crate) fn far(mirror: &SceneMirror, from: crate::blended::Viewer) -> f32 {
    let half = Vec3::new(0.5, 0.5, 0.0);
    crate::blended::distance(from, &mirror.pane(), (-half, half))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mirror(at: [f32; 3], turn: glam::Quat) -> SceneMirror {
        SceneMirror {
            id: "mirror".into(),
            mirror: serde_json::from_value(serde_json::json!({"size": [2, 1]})).unwrap(),
            model: Mat4::from_rotation_translation(turn, at.into()),
        }
    }
    fn view(eye: Vec3, at: Vec3) -> RenderView {
        let forward = (at - eye).normalize();
        let right = forward.cross(Vec3::Y).normalize();
        RenderView {
            id: "main".into(),
            eye,
            forward,
            up: right.cross(forward),
            camera: axiom_core::Camera::perspective(),
            instances: vec![],
        }
    }
    fn frame(mirrors: Vec<SceneMirror>) -> RenderFrame {
        RenderFrame {
            mirrors,
            ..crate::lighting::tests::frame()
        }
    }
    fn look(view: &RenderView) -> Mat4 {
        Mat4::look_at_rh(view.eye, view.eye + view.forward, view.up)
    }

    #[test]
    fn the_mirrored_camera_sees_the_mirror_image_with_left_and_right_changed() {
        let mirror = mirror([0.5, 1.0, -2.0], glam::Quat::from_rotation_y(0.3));
        let eye = view(Vec3::new(0.2, 1.4, 3.0), Vec3::new(0.3, 1.0, -2.0));
        let seen = mirrored(0, &mirror, &eye).unwrap();
        let projection = Mat4::perspective_rh(1.0, 1.5, 0.1, 50.0);
        let cut = cut_at(projection, look(&seen.view), seen.plane);
        let normal = seen.plane.truncate();
        for point in [[0.0, 0.5, 1.0], [1.5, 2.0, 0.0], [-1.0, 1.0, 2.0]].map(Vec3::from) {
            let before = normal.dot(point) + seen.plane.w;
            assert!(before > 0.0);
            let image = point - normal * (2.0 * before);
            let direct = (projection * look(&eye)).project_point3(image);
            for projection in [projection, cut] {
                let seen = (projection * look(&seen.view)).project_point3(point);
                assert!((seen.x + direct.x).abs() < 1e-4, "{seen} {direct}");
                assert!((seen.y - direct.y).abs() < 1e-4, "{seen} {direct}");
                assert!((0.0..=1.0).contains(&seen.z), "{seen}");
            }
            // What is behind the mirror is cut off, and its plane is where the picture begins.
            let depth = |p: Vec3| (cut * look(&seen.view) * p.extend(1.0)).z;
            assert!(depth(image) < 0.0);
            assert!(depth(point - normal * before).abs() < 1e-4);
        }
    }

    #[test]
    fn the_nearest_mirror_before_the_camera_is_the_one() {
        let turned = glam::Quat::from_rotation_y(std::f32::consts::PI);
        let plain = glam::Quat::IDENTITY;
        let eye = view(Vec3::new(0.0, 1.0, 0.0), Vec3::new(0.0, 1.0, -1.0));
        let chosen = |mirrors: &[SceneMirror]| {
            choose(&frame(mirrors.to_vec()), &eye, 1.5).map(|seen| (seen.index, seen.shown))
        };
        let far = mirror([0.0, 1.0, -8.0], plain);
        let near = mirror([0.0, 1.0, -4.0], plain);
        assert_eq!(chosen(&[far.clone(), near.clone()]), Some((1, 1.0)));
        // One seen from its back, one behind the camera and one that is off.
        let back = mirror([0.0, 1.0, -2.0], turned);
        let behind = mirror([0.0, 1.0, 3.0], turned);
        assert_eq!(chosen(&[back, behind, far.clone()]), Some((2, 1.0)));
        assert_eq!(chosen(&[]), None);
        let mut unseen = near.clone();
        unseen.mirror.intensity = 0.0;
        assert_eq!(chosen(&[unseen, far.clone()]), Some((1, 1.0)));
        // It fades on the last fifth of its distance.
        let reaching = |metres| {
            let mut mirror = far.clone();
            mirror.mirror.max_distance = metres;
            chosen(&[mirror])
        };
        assert_eq!(reaching(7.9), None);
        let (_, shown) = reaching(8.8).unwrap();
        assert!((shown - 0.8 / 1.76).abs() < 1e-3, "{shown}");
    }

    #[test]
    fn a_light_behind_the_camera_stays_for_the_mirror() {
        let lamp: axiom_core::RenderLight = serde_json::from_value(serde_json::json!({
            "kind": "point", "range": 2.0, "intensity": 1.0
        }))
        .unwrap();
        let lit = |mirrors| {
            let mut frame = frame(mirrors);
            frame.views = vec![view(Vec3::Y, Vec3::new(0.0, 1.0, -1.0))];
            frame.scene_lights = vec![crate::presentation::SceneLight {
                id: "lamp".into(),
                light: lamp.clone(),
                position: Vec3::new(0.0, 1.0, 6.0),
                direction: -Vec3::Z,
                right: Vec3::X,
            }];
            crate::lighting::pack(&frame).local_count
        };
        assert_eq!(lit(vec![]), 0);
        let before = mirror([0.0, 1.0, -3.0], glam::Quat::IDENTITY);
        assert_eq!(lit(vec![before]), 1);
    }

    #[test]
    fn a_world_hands_its_mirrors_to_the_frame() {
        let mut w = axiom_core::World::empty("mirrors");
        w.capabilities.insert("render".into(), 1);
        for (id, enabled) in [("on", true), ("off", false)] {
            let entity = serde_json::json!({"id": id, "components": {
                "core.transform": {"position": [0, 1, -3]},
                "render.planar_reflection": {"size": [2, 2], "enabled": enabled}
            }});
            w.entities.push(serde_json::from_value(entity).unwrap());
        }
        let rt = crate::world::WorldRuntime::new(w, 1, crate::installed_registry()).unwrap();
        let frame = rt.render_frame();
        assert_eq!(frame.mirrors.len(), 1);
        assert_eq!(frame.mirrors[0].id, "on");
        // The mirrored cameras are only there while the systems cull.
        let eye = view(Vec3::Y, Vec3::new(0.0, 1.0, -1.0));
        assert!(rt.render_frame_seen_by(&[eye]).views.is_empty());
    }
}
