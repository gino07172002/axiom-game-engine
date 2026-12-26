//! Screen-Space Ambient Occlusion (SSAO) GPU pass (`render.environment.post.ssao`):
//! - Pass 1 (`fs_ssao`): depth-only 16-tap spiral horizon/hemisphere estimator with
//!   edge-preserving normal reconstruction into `ao_raw` (`R8Unorm`).
//! - Pass 2 (`fs_blur_h`): horizontal 9-tap cross-bilateral depth-aware blur into `ao_temp` (`R8Unorm`).
//! - Pass 3 (`fs_blur_v_apply`): vertical 9-tap cross-bilateral depth-aware blur composited directly
//!   onto `world_color` (both LDR surface format and `Rgba16Float` HDR) via hardware multiply blend.
//!
//! With player `quality.ssao` medium or low the targets have a quarter of the pixels: pass 3 blurs
//! back into `ao_raw` (`fs_blur_v`), and pass 4 (`fs_enlarge_apply`) enlarges that by depth onto the
//! world colour.
//!
//! Pipelines are compiled lazily on the `hdr_build` worker thread (never on the main thread);
//! targets are allocated only while SSAO is active and freed immediately when disabled.
use crate::gpu_timing::{GpuTimer, Section};
use crate::hdr::HDR_FORMAT;
use axiom_core::post::Ssao;
use axiom_core::settings::SsaoQuality;
use bytemuck::{Pod, Zeroable};
use glam::Mat4;

const UNIFORM_STRIDE: usize = 256;

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub(crate) struct SsaoUniform {
    proj: [[f32; 4]; 4],
    inv_proj: [[f32; 4]; 4],
    viewport: [f32; 4],
    scissor: [f32; 4],
    params: [f32; 4],
    grid: [f32; 4],
}
const _: () = assert!(std::mem::size_of::<SsaoUniform>() <= UNIFORM_STRIDE);

/// Per-camera view geometry needed by SSAO.
#[derive(Clone, Copy, Default)]
pub(crate) struct SsaoViewInput {
    pub proj: Mat4,
    pub inv_proj: Mat4,
    pub viewport: [f32; 4],
    pub scissor: [u32; 4],
}

/// Cheap cloned handles handed to `hdr_build` worker thread to compile SSAO pipelines off-thread.
#[derive(Clone)]
pub(crate) struct SsaoInputs {
    format: wgpu::TextureFormat,
    layout: wgpu::BindGroupLayout,
}

pub(crate) struct SsaoPipelines {
    raw: wgpu::RenderPipeline,
    blur_h: wgpu::RenderPipeline,
    apply_ldr: wgpu::RenderPipeline,
    apply_hdr: wgpu::RenderPipeline,
    blur_v: wgpu::RenderPipeline,
    enlarge_ldr: wgpu::RenderPipeline,
    enlarge_hdr: wgpu::RenderPipeline,
}

impl SsaoInputs {
    pub(crate) fn build_pipelines(&self, device: &wgpu::Device) -> Result<SsaoPipelines, String> {
        self.build_pipelines_with_source(device, include_str!("ssao.wgsl"))
    }

    pub(crate) fn build_pipelines_with_source(
        &self,
        device: &wgpu::Device,
        wgsl: &str,
    ) -> Result<SsaoPipelines, String> {
        let scope = crate::hdr_build::ThreadErrorScope::begin(crate::hdr_build::scope_mask::ALL);
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("ssao"),
            source: wgpu::ShaderSource::Wgsl(wgsl.into()),
        });
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("ssao pipeline layout"),
            bind_group_layouts: &[&self.layout],
            push_constant_ranges: &[],
        });
        let make = |label: &str,
                    entry: &str,
                    format: wgpu::TextureFormat,
                    blend: Option<wgpu::BlendState>| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(&layout),
                vertex: wgpu::VertexState {
                    module: &module,
                    entry_point: Some("vs_main"),
                    compilation_options: Default::default(),
                    buffers: &[],
                },
                fragment: Some(wgpu::FragmentState {
                    module: &module,
                    entry_point: Some(entry),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format,
                        blend,
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                primitive: Default::default(),
                depth_stencil: None,
                multisample: Default::default(),
                multiview: None,
                cache: None,
            })
        };
        // Hardware multiply composite: `out.rgb = dst.rgb * ao`, `out.a = dst.a`.
        // On sRGB targets the GPU decodes dst -> linear, multiplies by linear `ao`, and re-encodes.
        let multiply = wgpu::BlendState {
            color: wgpu::BlendComponent {
                src_factor: wgpu::BlendFactor::Zero,
                dst_factor: wgpu::BlendFactor::Src,
                operation: wgpu::BlendOperation::Add,
            },
            alpha: wgpu::BlendComponent {
                src_factor: wgpu::BlendFactor::Zero,
                dst_factor: wgpu::BlendFactor::One,
                operation: wgpu::BlendOperation::Add,
            },
        };
        let pipelines = SsaoPipelines {
            raw: make("ssao raw", "fs_ssao", wgpu::TextureFormat::R8Unorm, None),
            blur_h: make(
                "ssao blur h",
                "fs_blur_h",
                wgpu::TextureFormat::R8Unorm,
                None,
            ),
            apply_ldr: make(
                "ssao apply ldr",
                "fs_blur_v_apply",
                self.format,
                Some(multiply),
            ),
            apply_hdr: make(
                "ssao apply hdr",
                "fs_blur_v_apply",
                HDR_FORMAT,
                Some(multiply),
            ),
            blur_v: make(
                "ssao blur v",
                "fs_blur_v",
                wgpu::TextureFormat::R8Unorm,
                None,
            ),
            enlarge_ldr: make(
                "ssao enlarge ldr",
                "fs_enlarge_apply",
                self.format,
                Some(multiply),
            ),
            enlarge_hdr: make(
                "ssao enlarge hdr",
                "fs_enlarge_apply",
                HDR_FORMAT,
                Some(multiply),
            ),
        };
        if let Some(err) = scope.finish() {
            return Err(format!("SSAO pipeline build failed: {err}"));
        }
        Ok(pipelines)
    }
}

struct SsaoTargets {
    width: u32,
    height: u32,
    step: u32,
    depth_epoch: u64,
    _ao_raw: wgpu::Texture,
    ao_raw_view: wgpu::TextureView,
    _ao_temp: wgpu::Texture,
    ao_temp_view: wgpu::TextureView,
    bind_raw: wgpu::BindGroup,
    /// Reads `ao_raw`.
    bind_blur_h: wgpu::BindGroup,
    /// Reads `ao_temp`.
    bind_apply: wgpu::BindGroup,
    bytes: u64,
}

pub struct SsaoGpu {
    format: wgpu::TextureFormat,
    layout: wgpu::BindGroupLayout,
    uniform: wgpu::Buffer,
    scratch: Box<[u8]>,
    dummy_ao: wgpu::TextureView,
    pipelines: Option<SsaoPipelines>,
    targets: Option<SsaoTargets>,
    pub target_builds: u64,
    /// Player `quality.ssao`; [`Self::prepare`] is not asked for a pass when it is off.
    pub(crate) quality: SsaoQuality,
}

fn r8_target(device: &wgpu::Device, label: &str, width: u32, height: u32) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d {
            width: width.max(1),
            height: height.max(1),
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::R8Unorm,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
    })
}

impl SsaoGpu {
    pub fn new(device: &wgpu::Device, format: wgpu::TextureFormat) -> Self {
        crate::hdr_build::install_error_handler(device);
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("ssao"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Depth,
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: false },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: true,
                        min_binding_size: std::num::NonZeroU64::new(
                            std::mem::size_of::<SsaoUniform>() as u64,
                        ),
                    },
                    count: None,
                },
            ],
        });
        let uniform = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("ssao per view"),
            size: (UNIFORM_STRIDE * axiom_core::MAX_CAMERAS) as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let dummy_ao = r8_target(device, "ssao dummy", 1, 1).create_view(&Default::default());
        Self {
            format,
            layout,
            uniform,
            scratch: vec![0; UNIFORM_STRIDE * axiom_core::MAX_CAMERAS].into_boxed_slice(),
            dummy_ao,
            pipelines: None,
            targets: None,
            target_builds: 0,
            quality: SsaoQuality::High,
        }
    }

    pub(crate) fn inputs(&self) -> SsaoInputs {
        SsaoInputs {
            format: self.format,
            layout: self.layout.clone(),
        }
    }

    pub(crate) fn install(&mut self, pipelines: SsaoPipelines) {
        self.pipelines = Some(pipelines);
    }

    pub(crate) fn has_pipelines(&self) -> bool {
        self.pipelines.is_some()
    }

    pub fn target_bytes(&self) -> u64 {
        self.targets.as_ref().map_or(0, |t| t.bytes)
    }

    /// Immediately releases `ao_raw` and `ao_temp` GPU targets (called when SSAO is off,
    /// zero-intensity, hidden, or bypassed by unlit/debug shading modes).
    pub fn release_targets(&mut self) {
        self.targets = None;
    }

    fn bind(
        &self,
        device: &wgpu::Device,
        label: &str,
        depth: &wgpu::TextureView,
        ao: &wgpu::TextureView,
    ) -> wgpu::BindGroup {
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some(label),
            layout: &self.layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(depth),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(ao),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                        buffer: &self.uniform,
                        offset: 0,
                        size: std::num::NonZeroU64::new(std::mem::size_of::<SsaoUniform>() as u64),
                    }),
                },
            ],
        })
    }

    /// Allocates or frees SSAO `R8Unorm` targets and uploads per-view uniforms.
    /// Zero allocations when `ssao` is off or dimensions/depth epoch are unchanged.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn prepare(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        ssao: Option<Ssao>,
        views: &[SsaoViewInput],
        depth: &wgpu::TextureView,
        depth_epoch: u64,
        width: u32,
        height: u32,
    ) {
        let Some(cfg) = ssao.filter(|s| s.intensity > 0.0) else {
            self.targets = None;
            return;
        };
        if self.pipelines.is_none() || width == 0 || height == 0 {
            self.targets = None;
            return;
        }
        let step = self.quality.step();
        if self.targets.as_ref().is_none_or(|t| {
            (t.width, t.height, t.step, t.depth_epoch) != (width, height, step, depth_epoch)
        }) {
            self.targets = None;
            let [ao_width, ao_height] = [width, height].map(|n| n.div_ceil(step));
            let ao_raw = r8_target(device, "ssao raw", ao_width, ao_height);
            let ao_raw_view = ao_raw.create_view(&Default::default());
            let ao_temp = r8_target(device, "ssao blur temp", ao_width, ao_height);
            let ao_temp_view = ao_temp.create_view(&Default::default());
            let bind_raw = self.bind(device, "ssao bind raw", depth, &self.dummy_ao);
            let bind_blur_h = self.bind(device, "ssao bind blur h", depth, &ao_raw_view);
            let bind_apply = self.bind(device, "ssao bind apply", depth, &ao_temp_view);
            let bytes = 2 * u64::from(ao_width) * u64::from(ao_height);
            self.targets = Some(SsaoTargets {
                width,
                height,
                step,
                depth_epoch,
                _ao_raw: ao_raw,
                ao_raw_view,
                _ao_temp: ao_temp,
                ao_temp_view,
                bind_raw,
                bind_blur_h,
                bind_apply,
                bytes,
            });
            self.target_builds += 1;
        }
        let mut count = 0;
        for (i, v) in views.iter().take(axiom_core::MAX_CAMERAS).enumerate() {
            let [sx, sy, sw, sh] = v.scissor;
            let max_x = sx.saturating_add(sw.saturating_sub(1)).min(width - 1);
            let max_y = sy.saturating_add(sh.saturating_sub(1)).min(height - 1);
            let u = SsaoUniform {
                proj: v.proj.to_cols_array_2d(),
                inv_proj: v.inv_proj.to_cols_array_2d(),
                viewport: v.viewport,
                scissor: [sx as f32, sy as f32, max_x as f32, max_y as f32],
                params: [cfg.radius, cfg.bias, cfg.intensity, cfg.power],
                grid: [step as f32, self.quality.samples() as f32, 0.0, 0.0],
            };
            self.scratch
                [i * UNIFORM_STRIDE..i * UNIFORM_STRIDE + std::mem::size_of::<SsaoUniform>()]
                .copy_from_slice(bytemuck::bytes_of(&u));
            count = i + 1;
        }
        if count > 0 {
            queue.write_buffer(&self.uniform, 0, &self.scratch[..count * UNIFORM_STRIDE]);
        }
    }

    /// Runs SSAO (raw -> horizontal bilateral blur -> vertical bilateral blur + multiply composite
    /// onto `dest`) for camera view `index`. Returns draw calls recorded (`0`, `3`, or `4` with
    /// smaller targets).
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn apply_view(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        timer: &mut GpuTimer,
        dest: &wgpu::TextureView,
        hdr: bool,
        index: u32,
        viewport: [f32; 4],
        scissor: [u32; 4],
    ) -> u32 {
        let (Some(p), Some(t)) = (&self.pipelines, &self.targets) else {
            return 0;
        };
        let [sx, sy, sw, sh] = scissor;
        if sw == 0 || sh == 0 {
            return 0;
        }
        // A triangle over the viewport and the pixels of it: of the frame, or of the ao targets.
        let frame = (viewport, scissor);
        let ao = if t.step == 1 {
            frame
        } else {
            let (x, y) = (sx / t.step, sy / t.step);
            let (right, bottom) = ((sx + sw).div_ceil(t.step), (sy + sh).div_ceil(t.step));
            let size = [t.width, t.height].map(|n| n.div_ceil(t.step) as f32);
            ([0.0, 0.0, size[0], size[1]], [x, y, right - x, bottom - y])
        };
        let offset = [index * UNIFORM_STRIDE as u32];
        let mut run = |label: &str,
                       view: &wgpu::TextureView,
                       ([vx, vy, vw, vh], [sx, sy, sw, sh]): ([f32; 4], [u32; 4]),
                       load: wgpu::LoadOp<wgpu::Color>,
                       pipeline: &wgpu::RenderPipeline,
                       bind: &wgpu::BindGroup| {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some(label),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load,
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
            });
            pass.set_viewport(vx, vy, vw, vh, 0.0, 1.0);
            pass.set_scissor_rect(sx, sy, sw, sh);
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, bind, &offset);
            pass.draw(0..3, 0..1);
        };
        let load_ao = if index == 0 {
            wgpu::LoadOp::Clear(wgpu::Color::WHITE)
        } else {
            wgpu::LoadOp::Load
        };
        run("ssao raw", &t.ao_raw_view, ao, load_ao, &p.raw, &t.bind_raw);
        run(
            "ssao blur h",
            &t.ao_temp_view,
            ao,
            load_ao,
            &p.blur_h,
            &t.bind_blur_h,
        );
        let load = wgpu::LoadOp::Load;
        let draws = if t.step == 1 {
            let apply = if hdr { &p.apply_hdr } else { &p.apply_ldr };
            run("ssao blur v apply", dest, frame, load, apply, &t.bind_apply);
            3
        } else {
            let blur = &p.blur_v;
            run("ssao blur v", &t.ao_raw_view, ao, load, blur, &t.bind_apply);
            let apply = if hdr { &p.enlarge_hdr } else { &p.enlarge_ldr };
            run("ssao enlarge", dest, frame, load, apply, &t.bind_blur_h);
            4
        };
        timer.mark(encoder, Section::Ssao);
        draws
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ssao_wgsl_validates() {
        let module = naga::front::wgsl::parse_str(include_str!("ssao.wgsl")).unwrap();
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::empty(),
        )
        .validate(&module)
        .unwrap();
    }

    #[test]
    fn headless_gpu_ssao_darkens_corner_preserves_flat_and_sky_and_isolates_views() {
        let mut rows = vec![];
        for quality in [SsaoQuality::High, SsaoQuality::Medium, SsaoQuality::Low] {
            darkens_corner_preserves_flat_and_sky_and_isolates_views(quality, &mut rows);
        }
    }

    fn darkens_corner_preserves_flat_and_sky_and_isolates_views(
        quality: SsaoQuality,
        reference: &mut Vec<f32>,
    ) {
        println!("{quality:?}");
        let whole = quality == SsaoQuality::High;
        let instance = wgpu::Instance::new(&wgpu::InstanceDescriptor::default());
        let Some(adapter) = pollster::block_on(instance.request_adapter(&Default::default()))
        else {
            return;
        };
        let Ok((device, queue)) =
            pollster::block_on(adapter.request_device(&Default::default(), None))
        else {
            return;
        };
        let format = wgpu::TextureFormat::Rgba8UnormSrgb;
        let (w, h) = (128u32, 128u32);
        let depth_tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("test depth"),
            size: wgpu::Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Depth32Float,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let depth_view = depth_tex.create_view(&Default::default());
        let color_tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("test color"),
            size: wgpu::Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let color_view = color_tex.create_view(&Default::default());

        // Render an actual 3D 90-degree interior corner (floor y=0 + vertical wall z=-2)
        // with uniform lit gray color (0.8, 0.8, 0.8) and open sky above the wall.
        let scene_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("corner depth scene"),
            source: wgpu::ShaderSource::Wgsl(
                "struct Cam { vp: mat4x4<f32> }
                @group(0) @binding(0) var<uniform> cam: Cam;
                @vertex fn vs(@location(0) p: vec3<f32>) -> @builtin(position) vec4<f32> {
                    return cam.vp * vec4<f32>(p, 1.0);
                }
                @fragment fn fs() -> @location(0) vec4<f32> {
                    return vec4<f32>(0.8, 0.8, 0.8, 1.0);
                }"
                .into(),
            ),
        });
        use wgpu::util::DeviceExt;
        let verts: [[f32; 3]; 12] = [
            // Floor (y = 0, x in -6..6, z in -2..6)
            [-6.0, 0.0, 6.0],
            [6.0, 0.0, 6.0],
            [6.0, 0.0, -2.0],
            [-6.0, 0.0, 6.0],
            [6.0, 0.0, -2.0],
            [-6.0, 0.0, -2.0],
            // Back wall (z = -2, x in -6..6, y in 0..1.4; above y=1.4 is open sky!)
            [-6.0, 0.0, -2.0],
            [6.0, 0.0, -2.0],
            [6.0, 1.4, -2.0],
            [-6.0, 0.0, -2.0],
            [6.0, 1.4, -2.0],
            [-6.0, 1.4, -2.0],
        ];
        let vbuf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("corner verts"),
            contents: bytemuck::cast_slice(&verts),
            usage: wgpu::BufferUsages::VERTEX,
        });
        let proj = Mat4::perspective_rh(60.0_f32.to_radians(), 1.0, 0.1, 50.0);
        let view = Mat4::look_at_rh(
            glam::Vec3::new(0.0, 1.5, 2.5),
            glam::Vec3::new(0.0, 0.5, -2.0),
            glam::Vec3::Y,
        );
        let vp = proj * view;
        let cbuf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("corner cam"),
            contents: bytemuck::bytes_of(&vp.to_cols_array_2d()),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        });
        let scene_pipe = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("corner scene"),
            layout: None,
            vertex: wgpu::VertexState {
                module: &scene_shader,
                entry_point: Some("vs"),
                compilation_options: Default::default(),
                buffers: &[wgpu::VertexBufferLayout {
                    array_stride: 12,
                    step_mode: wgpu::VertexStepMode::Vertex,
                    attributes: &wgpu::vertex_attr_array![0 => Float32x3],
                }],
            },
            fragment: Some(wgpu::FragmentState {
                module: &scene_shader,
                entry_point: Some("fs"),
                compilation_options: Default::default(),
                targets: &[Some(format.into())],
            }),
            primitive: Default::default(),
            depth_stencil: Some(wgpu::DepthStencilState {
                format: wgpu::TextureFormat::Depth32Float,
                depth_write_enabled: true,
                depth_compare: wgpu::CompareFunction::Less,
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample: Default::default(),
            multiview: None,
            cache: None,
        });
        let scene_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &scene_pipe.get_bind_group_layout(0),
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: cbuf.as_entire_binding(),
            }],
        });

        let mut ssao = SsaoGpu::new(&device, format);
        ssao.quality = quality;
        let ao_pixels = u64::from(w * h / (quality.step() * quality.step()));
        // Zero targets allocated before enabling SSAO.
        assert_eq!(ssao.target_bytes(), 0);
        let pipelines = ssao.inputs().build_pipelines(&device).unwrap();
        ssao.install(pipelines);

        let mut timer = GpuTimer::new(wgpu::Features::empty(), wgpu::Features::empty(), &queue);

        let readback =
            |device: &wgpu::Device, queue: &wgpu::Queue, tex: &wgpu::Texture| -> Vec<u8> {
                let row = (w * 4).div_ceil(256) * 256;
                let buf = device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("ssao readback"),
                    size: u64::from(row) * u64::from(h),
                    usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                    mapped_at_creation: false,
                });
                let mut enc = device.create_command_encoder(&Default::default());
                enc.copy_texture_to_buffer(
                    wgpu::TexelCopyTextureInfo {
                        texture: tex,
                        mip_level: 0,
                        origin: wgpu::Origin3d::ZERO,
                        aspect: wgpu::TextureAspect::All,
                    },
                    wgpu::TexelCopyBufferInfo {
                        buffer: &buf,
                        layout: wgpu::TexelCopyBufferLayout {
                            offset: 0,
                            bytes_per_row: Some(row),
                            rows_per_image: None,
                        },
                    },
                    wgpu::Extent3d {
                        width: w,
                        height: h,
                        depth_or_array_layers: 1,
                    },
                );
                queue.submit(std::iter::once(enc.finish()));
                let slice = buf.slice(..);
                let (tx, rx) = std::sync::mpsc::channel();
                slice.map_async(wgpu::MapMode::Read, move |r| {
                    let _ = tx.send(r);
                });
                device.poll(wgpu::Maintain::Wait);
                rx.recv().unwrap().unwrap();
                let mapped = slice.get_mapped_range();
                let mut pixels = vec![0u8; (w * h * 4) as usize];
                for y in 0..h as usize {
                    let src = &mapped[y * row as usize..y * row as usize + (w * 4) as usize];
                    pixels[y * (w * 4) as usize..(y + 1) * (w * 4) as usize].copy_from_slice(src);
                }
                drop(mapped);
                buf.unmap();
                pixels
            };

        // 1. Perspective full-frame SSAO pass on the 90-degree corner.
        let view_input = SsaoViewInput {
            proj,
            inv_proj: proj.inverse(),
            viewport: [0.0, 0.0, w as f32, h as f32],
            scissor: [0, 0, w, h],
        };
        ssao.prepare(
            &device,
            &queue,
            Some(Ssao {
                intensity: 1.5,
                radius: 0.9,
                bias: 0.02,
                power: 1.5,
            }),
            &[view_input],
            &depth_view,
            1,
            w,
            h,
        );
        assert_eq!(ssao.target_bytes(), 2 * ao_pixels);
        {
            let mut enc = device.create_command_encoder(&Default::default());
            {
                let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("draw corner"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &color_view,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(wgpu::Color {
                                r: 0.8,
                                g: 0.8,
                                b: 0.8,
                                a: 1.0,
                            }),
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                        view: &depth_view,
                        depth_ops: Some(wgpu::Operations {
                            load: wgpu::LoadOp::Clear(1.0),
                            store: wgpu::StoreOp::Store,
                        }),
                        stencil_ops: None,
                    }),
                    timestamp_writes: None,
                    occlusion_query_set: None,
                });
                pass.set_pipeline(&scene_pipe);
                pass.set_bind_group(0, &scene_bg, &[]);
                pass.set_vertex_buffer(0, vbuf.slice(..));
                pass.draw(0..12, 0..1);
            }
            let draws = ssao.apply_view(
                &mut enc,
                &mut timer,
                &color_view,
                false,
                0,
                view_input.viewport,
                view_input.scissor,
            );
            assert_eq!(draws, if quality.step() == 1 { 3 } else { 4 });
            queue.submit(std::iter::once(enc.finish()));
        }
        let px = readback(&device, &queue, &color_tex);
        let at = |x: u32, y: u32| px[((y * w + x) * 4) as usize];
        // Find where the crease (0, 0, -2) projects in screen space:
        let crease_clip = vp * glam::Vec4::new(0.0, 0.0, -2.0, 1.0);
        let crease_ndc = crease_clip.truncate() / crease_clip.w;
        let crease_y = ((0.5 - crease_ndc.y * 0.5) * h as f32)
            .round()
            .clamp(4.0, (h - 5) as f32) as u32;
        let sky_px = at(w / 2, 4);
        let corner_px = at(w / 2, crease_y);
        let flat_floor_px = at(w / 2, h - 8);
        assert!(
            sky_px >= 225,
            "sky (depth == 1.0) must remain unoccluded (~0.8 linear -> ~231 sRGB), got {sky_px}"
        );
        assert!(
            flat_floor_px >= 220,
            "open flat floor far from corner must not self-occlude, got {flat_floor_px}"
        );
        assert!(
            corner_px + if whole { 20 } else { 10 } < flat_floor_px,
            "90-deg corner (y={crease_y}, px={corner_px}) must be significantly darker than open floor (px={flat_floor_px})"
        );

        // Around the crease, smaller targets give what the whole ones do.
        let rows: Vec<f32> = (crease_y - 12..crease_y + 12)
            .map(|y| (20..108).map(|x| f32::from(at(x, y))).sum::<f32>() / 88.0)
            .collect();
        if whole {
            *reference = rows;
        } else {
            for (row, (a, b)) in rows.iter().zip(reference.iter()).enumerate() {
                assert!((a - b).abs() < 4.0, "{quality:?} row {row}: {a}, high {b}");
            }
        }

        // 2. True 2-camera split-screen with populated adjacent depth across the seam (`x = w/2`)
        // AND dynamic uniform offset `index = 1`:
        // 2. True 2-camera split-screen with SIMULTANEOUSLY populated adjacent depth across the
        //    `x = w/2` seam:
        // - View 0 (left half, index 0): flat vertical wall at `z = -1.6` (0.4m IN FRONT of view 1's
        //   back wall at `z = -2.0` — strictly inside `radius = 0.9m`!).
        // - View 1 (right half, index 1): 90-degree corner (floor extending to `z = +6`, closer than
        //   view 0's `z = -1.6` wall, plus back wall at `z = -2.0`).
        // BOTH halves are drawn into the shared depth buffer WITHOUT clearing depth between them
        // BEFORE either `apply_view` runs. Thus:
        // - View 0's seam edge (`x = w/2 - 1`) sees view 1's closer floor right across the seam ->
        //   must stay unoccluded (`>= 220`).
        // - View 1's flat back wall seam (`x = w/2`) sees view 0's `0.4m`-closer wall right across
        //   the seam -> must stay unoccluded (`>= 220`).
        // - View 1's own concave crease (`x = w*3/4`) must darken via dynamic uniform slot `1`!
        let flat_wall_verts: [[f32; 3]; 6] = [
            [-6.0, -4.0, -1.6],
            [6.0, -4.0, -1.6],
            [6.0, 6.0, -1.6],
            [-6.0, -4.0, -1.6],
            [6.0, 6.0, -1.6],
            [-6.0, 6.0, -1.6],
        ];
        let wall_vbuf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("flat wall verts"),
            contents: bytemuck::cast_slice(&flat_wall_verts),
            usage: wgpu::BufferUsages::VERTEX,
        });
        let split_proj = Mat4::perspective_rh(60.0_f32.to_radians(), 0.5, 0.1, 50.0);
        let split_vp = split_proj * view;
        let split_cbuf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("split cam"),
            contents: bytemuck::bytes_of(&split_vp.to_cols_array_2d()),
            usage: wgpu::BufferUsages::UNIFORM,
        });
        let split_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &scene_pipe.get_bind_group_layout(0),
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: split_cbuf.as_entire_binding(),
            }],
        });
        let left_view = SsaoViewInput {
            proj: split_proj,
            inv_proj: split_proj.inverse(),
            viewport: [0.0, 0.0, (w / 2) as f32, h as f32],
            scissor: [0, 0, w / 2, h],
        };
        let right_view = SsaoViewInput {
            proj: split_proj,
            inv_proj: split_proj.inverse(),
            viewport: [(w / 2) as f32, 0.0, (w / 2) as f32, h as f32],
            scissor: [w / 2, 0, w / 2, h],
        };
        ssao.prepare(
            &device,
            &queue,
            Some(Ssao {
                intensity: 1.5,
                radius: 0.9,
                bias: 0.02,
                power: 1.5,
            }),
            &[left_view, right_view],
            &depth_view,
            1,
            w,
            h,
        );
        {
            let mut enc = device.create_command_encoder(&Default::default());
            // Populate BOTH halves of the shared color + depth targets in one pass (no clear between).
            {
                let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("draw split both halves"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &color_view,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(wgpu::Color {
                                r: 0.8,
                                g: 0.8,
                                b: 0.8,
                                a: 1.0,
                            }),
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                        view: &depth_view,
                        depth_ops: Some(wgpu::Operations {
                            load: wgpu::LoadOp::Clear(1.0),
                            store: wgpu::StoreOp::Store,
                        }),
                        stencil_ops: None,
                    }),
                    timestamp_writes: None,
                    occlusion_query_set: None,
                });
                pass.set_pipeline(&scene_pipe);
                pass.set_bind_group(0, &split_bg, &[]);
                // Left half (view 0): flat wall at z = -1.6
                pass.set_viewport(0.0, 0.0, (w / 2) as f32, h as f32, 0.0, 1.0);
                pass.set_scissor_rect(0, 0, w / 2, h);
                pass.set_vertex_buffer(0, wall_vbuf.slice(..));
                pass.draw(0..6, 0..1);
                // Right half (view 1): 90-degree corner (back wall z = -2.0, floor up to z = +6)
                pass.set_viewport((w / 2) as f32, 0.0, (w / 2) as f32, h as f32, 0.0, 1.0);
                pass.set_scissor_rect(w / 2, 0, w / 2, h);
                pass.set_vertex_buffer(0, vbuf.slice(..));
                pass.draw(0..12, 0..1);
            }
            // Now BOTH halves have live occluding depth across the seam during BOTH SSAO passes!
            ssao.apply_view(
                &mut enc,
                &mut timer,
                &color_view,
                false,
                0,
                left_view.viewport,
                left_view.scissor,
            );
            ssao.apply_view(
                &mut enc,
                &mut timer,
                &color_view,
                false,
                1,
                right_view.viewport,
                right_view.scissor,
            );
            queue.submit(std::iter::once(enc.finish()));
        }
        let split_px = readback(&device, &queue, &color_tex);
        // Project `(0.0, 1.1, -2.0)` on view 1's back wall (0.4m behind view 0's `z=-1.6` wall,
        // strictly within `radius=0.9m`) and `(0.0, 0.0, -1.2)` on view 1's floor (`~0.43m` in
        // front of view 0's `z=-1.6` wall, strictly within `radius=0.9m`!) so BOTH `sample_px.x <
        // i_min.x` AND `sample_px.x > i_max.x` scissor bounds are strictly exercised!
        let wall_clip = split_vp * glam::Vec4::new(0.0, 1.1, -2.0, 1.0);
        let wall_y = (((1.0 - (wall_clip.y / wall_clip.w)) * 0.5) * h as f32).round() as u32;
        let floor_near_clip = split_vp * glam::Vec4::new(0.0, 0.0, -1.2, 1.0);
        let floor_near_y =
            (((1.0 - (floor_near_clip.y / floor_near_clip.w)) * 0.5) * h as f32).round() as u32;
        let left_seam_within_r = split_px[((floor_near_y * w + (w / 2 - 1)) * 4) as usize];
        let left_mid = split_px[(((h / 2) * w + (w / 4)) * 4) as usize];
        let right_seam_wall = split_px[((wall_y * w + (w / 2)) * 4) as usize];
        let right_corner = split_px[((crease_y * w + (w * 3 / 4)) * 4) as usize];
        assert!(
            left_seam_within_r >= 220 && left_mid >= 220,
            "left flat view (index 0, seam_y={floor_near_y} val={left_seam_within_r}, mid={left_mid}) must not bleed from right 0.43m-closer floor"
        );
        assert!(
            right_seam_wall >= 220,
            "right flat back wall next to seam (index 1, seam={right_seam_wall}) must not bleed from left 0.4m-closer wall"
        );
        assert!(
            right_corner + 15 < right_seam_wall,
            "right view corner (index 1, corner={right_corner}) must darken independently of seam ({right_seam_wall})"
        );

        // 3. Overlapping Picture-in-Picture (PiP): fullscreen view 0 (flat wall) + inset view 1
        // (corner in top-right quadrant `w/2..w, 0..h/2`). Inset darkens at its own crease while
        // fullscreen view 0 outside the inset stays unoccluded!
        let pip_full = SsaoViewInput {
            proj,
            inv_proj: proj.inverse(),
            viewport: [0.0, 0.0, w as f32, h as f32],
            scissor: [0, 0, w, h],
        };
        let pip_inset = SsaoViewInput {
            proj,
            inv_proj: proj.inverse(),
            viewport: [(w / 2) as f32, 0.0, (w / 2) as f32, (h / 2) as f32],
            scissor: [w / 2, 0, w / 2, h / 2],
        };
        ssao.prepare(
            &device,
            &queue,
            Some(Ssao {
                intensity: 1.5,
                radius: 0.9,
                bias: 0.02,
                power: 1.5,
            }),
            &[pip_full, pip_inset],
            &depth_view,
            1,
            w,
            h,
        );
        {
            let mut enc = device.create_command_encoder(&Default::default());
            {
                let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("pip base"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &color_view,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(wgpu::Color {
                                r: 0.8,
                                g: 0.8,
                                b: 0.8,
                                a: 1.0,
                            }),
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                        view: &depth_view,
                        depth_ops: Some(wgpu::Operations {
                            load: wgpu::LoadOp::Clear(1.0),
                            store: wgpu::StoreOp::Store,
                        }),
                        stencil_ops: None,
                    }),
                    timestamp_writes: None,
                    occlusion_query_set: None,
                });
                pass.set_pipeline(&scene_pipe);
                pass.set_bind_group(0, &scene_bg, &[]);
                pass.set_vertex_buffer(0, wall_vbuf.slice(..));
                pass.draw(0..6, 0..1);
            }
            ssao.apply_view(
                &mut enc,
                &mut timer,
                &color_view,
                false,
                0,
                pip_full.viewport,
                pip_full.scissor,
            );
            {
                let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("pip inset"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &color_view,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Load,
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                        view: &depth_view,
                        depth_ops: Some(wgpu::Operations {
                            load: wgpu::LoadOp::Clear(1.0),
                            store: wgpu::StoreOp::Store,
                        }),
                        stencil_ops: None,
                    }),
                    timestamp_writes: None,
                    occlusion_query_set: None,
                });
                pass.set_viewport(
                    (w / 2) as f32,
                    0.0,
                    (w / 2) as f32,
                    (h / 2) as f32,
                    0.0,
                    1.0,
                );
                pass.set_scissor_rect(w / 2, 0, w / 2, h / 2);
                pass.set_pipeline(&scene_pipe);
                pass.set_bind_group(0, &scene_bg, &[]);
                pass.set_vertex_buffer(0, vbuf.slice(..));
                pass.draw(0..12, 0..1);
            }
            ssao.apply_view(
                &mut enc,
                &mut timer,
                &color_view,
                false,
                1,
                pip_inset.viewport,
                pip_inset.scissor,
            );
            queue.submit(std::iter::once(enc.finish()));
        }
        let pip_px = readback(&device, &queue, &color_tex);
        let inset_y = (crease_y / 2).clamp(2, h / 2 - 2);
        let inset_corner = pip_px[((inset_y * w + (w * 3 / 4)) * 4) as usize];
        let base_outside = pip_px[(((h * 3 / 4) * w + (w / 4)) * 4) as usize];
        assert!(
            base_outside >= 220,
            "fullscreen view 0 outside PiP inset must remain unoccluded, got {base_outside}"
        );
        assert!(
            inset_corner + if whole { 15 } else { 8 } < base_outside,
            "PiP inset corner ({inset_corner}) must darken cleanly over base ({base_outside})"
        );

        // 4. Orthographic P1-2 + P2-1 regression:
        // (a) Tilted 45-degree flat plane in a tiny 0.08m-tall orthographic view at 128x128:
        //     pixel step `dx = 6.25e-4`, so unnormalized `|cross(dy, dx)| ≈ 5.5e-7 < 1e-6` (and
        //     `dot(n, n) ≈ 3.0e-13 < 1e-12`), matching 0.8m @ 1080p. The old unnormalized cross
        //     product fell back to `+Z` and strongly self-occluded; normalized tangents MUST stay
        //     completely unoccluded (`>= 225`)!
        // (b) 90-degree corner at 25m distance in an orthographic view with minimum `radius = 0.05m`
        //     and `bias = 0.005m` MUST still darken cleanly (distance bias must NOT swallow radius!).
        let ortho_tiny_proj = Mat4::orthographic_rh(-0.04, 0.04, -0.04, 0.04, 0.1, 50.0);
        let ortho_small_proj = Mat4::orthographic_rh(-0.4, 0.4, -0.4, 0.4, 0.1, 50.0);
        let ortho_view = Mat4::look_at_rh(
            glam::Vec3::new(0.0, 0.0, 25.0),
            glam::Vec3::new(0.0, 0.0, 0.0),
            glam::Vec3::Y,
        );
        let ortho_tiny_vp = ortho_tiny_proj * ortho_view;
        let ortho_tiny_cbuf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("ortho tiny cam"),
            contents: bytemuck::bytes_of(&ortho_tiny_vp.to_cols_array_2d()),
            usage: wgpu::BufferUsages::UNIFORM,
        });
        let ortho_tiny_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &scene_pipe.get_bind_group_layout(0),
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: ortho_tiny_cbuf.as_entire_binding(),
            }],
        });
        let ortho_vp = ortho_small_proj * ortho_view;
        let ortho_cbuf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("ortho cam"),
            contents: bytemuck::bytes_of(&ortho_vp.to_cols_array_2d()),
            usage: wgpu::BufferUsages::UNIFORM,
        });
        let ortho_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &scene_pipe.get_bind_group_layout(0),
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: ortho_cbuf.as_entire_binding(),
            }],
        });
        // 45-degree tilted flat plane spanning the entire ortho frustum:
        let tilted_verts: [[f32; 3]; 6] = [
            [-2.0, -2.0, -2.0],
            [2.0, -2.0, -2.0],
            [2.0, 2.0, 2.0],
            [-2.0, -2.0, -2.0],
            [2.0, 2.0, 2.0],
            [-2.0, 2.0, 2.0],
        ];
        let tilted_vbuf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("tilted ortho plane"),
            contents: bytemuck::cast_slice(&tilted_verts),
            usage: wgpu::BufferUsages::VERTEX,
        });
        let ortho_tiny_input = SsaoViewInput {
            proj: ortho_tiny_proj,
            inv_proj: ortho_tiny_proj.inverse(),
            viewport: [0.0, 0.0, w as f32, h as f32],
            scissor: [0, 0, w, h],
        };
        ssao.prepare(
            &device,
            &queue,
            Some(Ssao {
                intensity: 2.0,
                radius: 0.05,
                bias: 0.001,
                power: 1.5,
            }),
            &[ortho_tiny_input],
            &depth_view,
            1,
            w,
            h,
        );
        {
            let mut enc = device.create_command_encoder(&Default::default());
            {
                let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("ortho tilted plane"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &color_view,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(wgpu::Color {
                                r: 0.8,
                                g: 0.8,
                                b: 0.8,
                                a: 1.0,
                            }),
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                        view: &depth_view,
                        depth_ops: Some(wgpu::Operations {
                            load: wgpu::LoadOp::Clear(1.0),
                            store: wgpu::StoreOp::Store,
                        }),
                        stencil_ops: None,
                    }),
                    timestamp_writes: None,
                    occlusion_query_set: None,
                });
                pass.set_pipeline(&scene_pipe);
                pass.set_bind_group(0, &ortho_tiny_bg, &[]);
                pass.set_vertex_buffer(0, tilted_vbuf.slice(..));
                pass.draw(0..6, 0..1);
            }
            ssao.apply_view(
                &mut enc,
                &mut timer,
                &color_view,
                false,
                0,
                ortho_tiny_input.viewport,
                ortho_tiny_input.scissor,
            );
            queue.submit(std::iter::once(enc.finish()));
        }
        let tilted_px = readback(&device, &queue, &color_tex);
        let tilted_center = tilted_px[(((h / 2) * w + (w / 2)) * 4) as usize];
        assert!(
            tilted_center >= 225,
            "45-deg tilted flat plane in 0.08m ortho view (|cross| < 1e-6) must have ZERO self-occlusion, got {tilted_center}"
        );

        let ortho_input = SsaoViewInput {
            proj: ortho_small_proj,
            inv_proj: ortho_small_proj.inverse(),
            viewport: [0.0, 0.0, w as f32, h as f32],
            scissor: [0, 0, w, h],
        };
        ssao.prepare(
            &device,
            &queue,
            Some(Ssao {
                intensity: 2.0,
                radius: 0.05,
                bias: 0.005,
                power: 1.5,
            }),
            &[ortho_input],
            &depth_view,
            1,
            w,
            h,
        );

        // (b) 90-degree interior V-corner at z=0 (25m from ortho camera!) with minimum radius 0.05m:
        let ortho_corner_verts: [[f32; 3]; 12] = [
            // Lower slope (y in -1..0, z rising from 0 at y=0 toward +1 at y=-1)
            [-2.0, -1.0, 1.0],
            [2.0, -1.0, 1.0],
            [2.0, 0.0, 0.0],
            [-2.0, -1.0, 1.0],
            [2.0, 0.0, 0.0],
            [-2.0, 0.0, 0.0],
            // Upper slope (y in 0..1, z rising from 0 at y=0 toward +1 at y=+1)
            [-2.0, 0.0, 0.0],
            [2.0, 0.0, 0.0],
            [2.0, 1.0, 1.0],
            [-2.0, 0.0, 0.0],
            [2.0, 1.0, 1.0],
            [-2.0, 1.0, 1.0],
        ];
        let ortho_corner_vbuf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("ortho v-corner"),
            contents: bytemuck::cast_slice(&ortho_corner_verts),
            usage: wgpu::BufferUsages::VERTEX,
        });
        {
            let mut enc = device.create_command_encoder(&Default::default());
            {
                let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("ortho corner 25m"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &color_view,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(wgpu::Color {
                                r: 0.8,
                                g: 0.8,
                                b: 0.8,
                                a: 1.0,
                            }),
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                        view: &depth_view,
                        depth_ops: Some(wgpu::Operations {
                            load: wgpu::LoadOp::Clear(1.0),
                            store: wgpu::StoreOp::Store,
                        }),
                        stencil_ops: None,
                    }),
                    timestamp_writes: None,
                    occlusion_query_set: None,
                });
                pass.set_pipeline(&scene_pipe);
                pass.set_bind_group(0, &ortho_bg, &[]);
                pass.set_vertex_buffer(0, ortho_corner_vbuf.slice(..));
                pass.draw(0..12, 0..1);
            }
            ssao.apply_view(
                &mut enc,
                &mut timer,
                &color_view,
                false,
                0,
                ortho_input.viewport,
                ortho_input.scissor,
            );
            queue.submit(std::iter::once(enc.finish()));
        }
        let ortho_corner_px = readback(&device, &queue, &color_tex);
        let oc_crease = ortho_corner_px[(((h / 2) * w + (w / 2)) * 4) as usize];
        let oc_flat = ortho_corner_px[(((h - 8) * w + (w / 2)) * 4) as usize];
        assert!(
            oc_flat >= 225,
            "ortho 90-deg corner flat slope away from crease must not self-occlude, got {oc_flat}"
        );
        assert!(
            oc_crease + 10 < oc_flat,
            "ortho 90-deg corner at 25m with radius=0.05m must darken (crease={oc_crease}, flat={oc_flat})"
        );

        // 5. HDR `Rgba16Float` compositing: linear radiance `(2.0, 1.0, 0.5, 0.75)` must preserve
        // exact RGB color ratio and destination alpha `0.75` while darkening the corner linearly!
        let hdr_tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("test hdr color"),
            size: wgpu::Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: HDR_FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let hdr_view = hdr_tex.create_view(&Default::default());
        let hdr_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("hdr corner"),
            source: wgpu::ShaderSource::Wgsl(
                "struct Cam { vp: mat4x4<f32> }
                @group(0) @binding(0) var<uniform> cam: Cam;
                @vertex fn vs(@location(0) p: vec3<f32>) -> @builtin(position) vec4<f32> {
                    return cam.vp * vec4<f32>(p, 1.0);
                }
                @fragment fn fs() -> @location(0) vec4<f32> {
                    return vec4<f32>(2.0, 1.0, 0.5, 0.75);
                }"
                .into(),
            ),
        });
        let hdr_pipe = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("hdr corner pipe"),
            layout: None,
            vertex: wgpu::VertexState {
                module: &hdr_shader,
                entry_point: Some("vs"),
                compilation_options: Default::default(),
                buffers: &[wgpu::VertexBufferLayout {
                    array_stride: 12,
                    step_mode: wgpu::VertexStepMode::Vertex,
                    attributes: &wgpu::vertex_attr_array![0 => Float32x3],
                }],
            },
            fragment: Some(wgpu::FragmentState {
                module: &hdr_shader,
                entry_point: Some("fs"),
                compilation_options: Default::default(),
                targets: &[Some(HDR_FORMAT.into())],
            }),
            primitive: Default::default(),
            depth_stencil: Some(wgpu::DepthStencilState {
                format: wgpu::TextureFormat::Depth32Float,
                depth_write_enabled: true,
                depth_compare: wgpu::CompareFunction::Less,
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample: Default::default(),
            multiview: None,
            cache: None,
        });
        let hdr_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &hdr_pipe.get_bind_group_layout(0),
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: cbuf.as_entire_binding(),
            }],
        });
        ssao.prepare(
            &device,
            &queue,
            Some(Ssao {
                intensity: 1.5,
                radius: 0.9,
                bias: 0.02,
                power: 1.5,
            }),
            &[view_input],
            &depth_view,
            1,
            w,
            h,
        );
        {
            let mut enc = device.create_command_encoder(&Default::default());
            {
                let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("draw hdr corner"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &hdr_view,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(wgpu::Color {
                                r: 2.0,
                                g: 1.0,
                                b: 0.5,
                                a: 0.75,
                            }),
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                        view: &depth_view,
                        depth_ops: Some(wgpu::Operations {
                            load: wgpu::LoadOp::Clear(1.0),
                            store: wgpu::StoreOp::Store,
                        }),
                        stencil_ops: None,
                    }),
                    timestamp_writes: None,
                    occlusion_query_set: None,
                });
                pass.set_pipeline(&hdr_pipe);
                pass.set_bind_group(0, &hdr_bg, &[]);
                pass.set_vertex_buffer(0, vbuf.slice(..));
                pass.draw(0..12, 0..1);
            }
            ssao.apply_view(
                &mut enc,
                &mut timer,
                &hdr_view,
                true,
                0,
                view_input.viewport,
                view_input.scissor,
            );
            queue.submit(std::iter::once(enc.finish()));
        }
        let hdr_row = (w * 8).div_ceil(256) * 256;
        let hdr_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("hdr ssao readback"),
            size: u64::from(hdr_row) * u64::from(h),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        {
            let mut enc = device.create_command_encoder(&Default::default());
            enc.copy_texture_to_buffer(
                wgpu::TexelCopyTextureInfo {
                    texture: &hdr_tex,
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                wgpu::TexelCopyBufferInfo {
                    buffer: &hdr_buf,
                    layout: wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(hdr_row),
                        rows_per_image: None,
                    },
                },
                wgpu::Extent3d {
                    width: w,
                    height: h,
                    depth_or_array_layers: 1,
                },
            );
            queue.submit(std::iter::once(enc.finish()));
        }
        let slice = hdr_buf.slice(..);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |r| {
            let _ = tx.send(r);
        });
        device.poll(wgpu::Maintain::Wait);
        rx.recv().unwrap().unwrap();
        let mapped = slice.get_mapped_range();
        let f16_to_f32 = |bits: u16| -> f32 {
            let sign = ((bits >> 15) & 1) as u32;
            let exp = ((bits >> 10) & 0x1f) as i32;
            let frac = (bits & 0x3ff) as u32;
            let f = if exp == 0 {
                (frac as f32) * 2.0_f32.powi(-24)
            } else {
                (1.0 + (frac as f32) / 1024.0) * 2.0_f32.powi(exp - 15)
            };
            if sign == 1 {
                -f
            } else {
                f
            }
        };
        let hdr_at = |x: u32, y: u32| -> [f32; 4] {
            let base = y as usize * hdr_row as usize + x as usize * 8;
            let mut out = [0.0f32; 4];
            for c in 0..4 {
                let bits = u16::from_le_bytes([mapped[base + c * 2], mapped[base + c * 2 + 1]]);
                out[c] = f16_to_f32(bits);
            }
            out
        };
        let hdr_sky = hdr_at(w / 2, 4);
        let hdr_corner = hdr_at(w / 2, crease_y);
        drop(mapped);
        hdr_buf.unmap();
        assert!((hdr_sky[0] - 2.0).abs() < 0.02 && (hdr_sky[3] - 0.75).abs() < 0.01);
        assert!(
            hdr_corner[0] < if whole { 1.65 } else { 1.75 } && hdr_corner[0] > 0.1,
            "HDR corner radiance must darken linearly, got {:?}",
            hdr_corner
        );
        assert!(
            (hdr_corner[0] / hdr_corner[1] - 2.0).abs() < 0.05
                && (hdr_corner[1] / hdr_corner[2] - 2.0).abs() < 0.05,
            "HDR SSAO must preserve exact RGB hue ratio, got {:?}",
            hdr_corner
        );
        assert!(
            (hdr_corner[3] - 0.75).abs() < 0.01,
            "HDR SSAO must preserve destination alpha 0.75, got {}",
            hdr_corner[3]
        );

        // 6. All three deallocation paths (`release_targets()`, zero intensity, and `prepare(None)`)
        //    independently free GPU targets immediately from a populated allocation.
        assert!(ssao.target_bytes() > 0);
        ssao.release_targets();
        assert_eq!(ssao.target_bytes(), 0);

        ssao.prepare(
            &device,
            &queue,
            Some(Ssao::default()),
            &[view_input],
            &depth_view,
            1,
            w,
            h,
        );
        assert!(ssao.target_bytes() > 0);
        ssao.prepare(
            &device,
            &queue,
            Some(Ssao {
                intensity: 0.0,
                ..Ssao::default()
            }),
            &[view_input],
            &depth_view,
            1,
            w,
            h,
        );
        assert_eq!(ssao.target_bytes(), 0);

        ssao.prepare(
            &device,
            &queue,
            Some(Ssao::default()),
            &[view_input],
            &depth_view,
            1,
            w,
            h,
        );
        assert!(ssao.target_bytes() > 0);
        ssao.prepare(&device, &queue, None, &[], &depth_view, 1, w, h);
        assert_eq!(ssao.target_bytes(), 0);
    }

    #[test]
    fn thread_local_error_scopes_isolate_concurrent_workers_and_live_shader_validation() {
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
        let format = wgpu::TextureFormat::Rgba8UnormSrgb;
        let ssao = SsaoGpu::new(&device, format);
        let inputs = ssao.inputs();

        // Build a real `ShaderGpu` (using real `MeshRenderer` + scene bind group layouts) so the
        // main thread exercises actual `ShaderGpu::prepare` -> `ShaderGpu::compile` full cube+mesh
        // render-pipeline validation concurrently with background workers!
        let uniform = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("test globals"),
            size: crate::render::GLOBALS_SIZE,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let shadow = device
            .create_texture(&wgpu::TextureDescriptor {
                label: Some("test shadow"),
                size: wgpu::Extent3d {
                    width: 4,
                    height: 4,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Depth32Float,
                usage: wgpu::TextureUsages::TEXTURE_BINDING
                    | wgpu::TextureUsages::RENDER_ATTACHMENT,
                view_formats: &[],
            })
            .create_view(&Default::default());
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("test shadow sampler"),
            compare: Some(wgpu::CompareFunction::LessEqual),
            ..Default::default()
        });
        let local_shadows = crate::shadow_local::LocalShadowGpu::new(&device);
        let ibl = crate::ibl::IblGpu::new(&device);
        let meshes = crate::mesh_render::MeshRenderer::new(
            &device,
            &queue,
            format,
            &uniform,
            &shadow,
            &sampler,
            &local_shadows,
            &ibl,
        );
        let mut shaders = crate::shader_gpu::ShaderGpu::new(
            &device,
            &queue,
            format,
            meshes.layouts()[0],
            meshes.layouts(),
        );
        let ibl_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("test ibl sampler"),
            ..Default::default()
        });

        // Panic-safe reusable barrier: if ANY participant panics or returns early, its RAII drop
        // guard marks the barrier aborted and wakes all remaining threads immediately (no hang!).
        struct AbortableBarrier {
            parties: usize,
            state: std::sync::Mutex<(usize, usize, bool)>,
            cvar: std::sync::Condvar,
        }
        struct BarrierGuard<'a>(&'a AbortableBarrier);
        impl Drop for BarrierGuard<'_> {
            fn drop(&mut self) {
                let mut st = self.0.state.lock().unwrap_or_else(|e| e.into_inner());
                st.2 = true;
                self.0.cvar.notify_all();
            }
        }
        impl AbortableBarrier {
            fn new(parties: usize) -> Self {
                Self {
                    parties,
                    state: std::sync::Mutex::new((0, 0, false)),
                    cvar: std::sync::Condvar::new(),
                }
            }
            fn wait(&self) -> bool {
                let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                if st.2 {
                    return false;
                }
                let generation = st.1;
                st.0 += 1;
                if st.0 == self.parties {
                    st.0 = 0;
                    st.1 += 1;
                    self.cvar.notify_all();
                    return true;
                }
                while !st.2 && st.1 == generation {
                    st = self.cvar.wait(st).unwrap_or_else(|e| e.into_inner());
                }
                // Preserve release whenever this barrier generation already completed, even if a
                // peer finished its final round and dropped its guard before we woke up.
                st.1 != generation
            }
        }

        // 3 concurrent threads synchronized on `AbortableBarrier` every iteration so all three
        // production paths genuinely overlap on the SAME `wgpu::Device` with ZERO shared mutex:
        // - Thread 1: `SsaoInputs::build_pipelines_with_source` / `build_pipelines`
        // - Thread 2: PRODUCTION `crate::ibl::build_ibl_worker` hitting a real wgpu validation error
        // - Thread 3: PRODUCTION `ShaderGpu::prepare` -> `ShaderGpu::compile` (full cube+mesh)
        const ITERS: usize = 6;
        let barrier = std::sync::Arc::new(AbortableBarrier::new(3));
        let ssao_runs = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let ibl_runs = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let mut shader_runs = 0usize;

        let dev_ssao = device.clone();
        let b_ssao = std::sync::Arc::clone(&barrier);
        let ssao_count = std::sync::Arc::clone(&ssao_runs);
        let ssao_worker = std::thread::spawn(move || {
            let _abort_on_exit = BarrierGuard(&b_ssao);
            for i in 0..ITERS {
                if !b_ssao.wait() {
                    return;
                }
                if i % 2 == 0 {
                    let err = inputs
                        .build_pipelines_with_source(&dev_ssao, "fn broken( -> not valid wgsl")
                        .err()
                        .expect("invalid SSAO WGSL must return Err without panicking");
                    assert!(err.contains("SSAO pipeline build failed"));
                } else {
                    inputs
                        .build_pipelines(&dev_ssao)
                        .expect("valid SSAO build must succeed cleanly");
                }
                ssao_count.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            }
        });

        let dev_ibl = device.clone();
        let b_ibl = std::sync::Arc::clone(&barrier);
        let ibl_count = std::sync::Arc::clone(&ibl_runs);
        let ibl_worker = std::thread::spawn(move || {
            let _abort_on_exit = BarrierGuard(&b_ibl);
            for i in 0..ITERS {
                if !b_ibl.wait() {
                    return;
                }
                if i % 2 == 0 {
                    let built = crate::ibl::build_ibl_worker_with_source(
                        &dev_ibl,
                        &ibl_sampler,
                        "fn broken_ibl( -> not valid wgsl",
                        &crate::jobs::Progress::default(),
                    );
                    assert!(
                        built.failed_core
                            && built.error.as_deref().is_some_and(|e| {
                                e.contains("core pipeline allocation failed")
                            }),
                        "production build_ibl_worker must capture its wgpu error without panicking or leaking, got {:?}",
                        built.error
                    );
                } else {
                    let built = crate::ibl::build_ibl_worker(
                        &dev_ibl,
                        &ibl_sampler,
                        &crate::jobs::Progress::default(),
                    );
                    assert!(
                        !built.failed_core && built.error.is_none(),
                        "valid build_ibl_worker must succeed cleanly, got {:?}",
                        built.error
                    );
                }
                ibl_count.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            }
        });

        {
            let _abort_on_exit = BarrierGuard(&barrier);
            for i in 0..ITERS {
                let mut programs = std::collections::BTreeMap::new();
                let hook = if i % 2 == 0 {
                    format!(
                        "fn surface(s: SurfaceInput) -> vec4<f32> {{ return vec4<f32>(s.base_color.rgb * {:.4}, s.base_color.a); }}",
                        0.5 + (i as f32) * 0.05
                    )
                } else {
                    format!(
                        "fn surface(s: SurfaceInput) -> vec4<f32> {{ return unknown_ident_{i}; }}"
                    )
                };
                programs.insert("live_mat".to_owned(), hook);
                let book = std::sync::Arc::new(crate::shader::Prepared {
                    programs,
                    materials: std::collections::BTreeMap::new(),
                });
                if !barrier.wait() {
                    break;
                }
                let res = shaders.prepare(&device, &queue, &book);
                if i % 2 == 0 {
                    res.expect(
                        "valid live ShaderGpu::compile must never catch SSAO/IBL worker errors",
                    );
                } else {
                    let err = res.expect_err(
                        "invalid live ShaderGpu::compile must never lose its error to workers",
                    );
                    let diag = err
                        .downcast_ref::<axiom_core::Diagnostic>()
                        .expect("expected Diagnostic from ShaderGpu::compile");
                    assert_eq!(diag.code, "shader_pipeline");
                }
                shader_runs += 1;
            }
        }
        ssao_worker.join().unwrap();
        ibl_worker.join().unwrap();
        assert_eq!(
            ssao_runs.load(std::sync::atomic::Ordering::Relaxed),
            ITERS,
            "SSAO worker must complete every configured iteration"
        );
        assert_eq!(
            ibl_runs.load(std::sync::atomic::Ordering::Relaxed),
            ITERS,
            "IBL worker must complete every configured iteration"
        );
        assert_eq!(
            shader_runs, ITERS,
            "ShaderGpu::compile must complete every configured iteration"
        );
    }
}
