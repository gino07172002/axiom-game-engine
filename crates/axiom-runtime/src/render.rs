use crate::blended::Surface;
use crate::mesh_render::Casts;
use crate::presentation::{Instance, RenderFrame, RenderView};
use crate::ui_shell;
use anyhow::{Context, Result};
use axiom_core::settings::SsaoQuality;
use bytemuck::{Pod, Zeroable};
use glam::{Mat4, Vec3};
use std::{path::Path, sync::Arc};
use wgpu::util::DeviceExt;
use winit::{dpi::PhysicalSize, window::Window};

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub(crate) struct Vertex {
    position: [f32; 3],
    normal: [f32; 3],
}
pub(crate) fn cube_vertex_layouts() -> [wgpu::VertexBufferLayout<'static>; 2] {
    const VERTEX: [wgpu::VertexAttribute; 2] = wgpu::vertex_attr_array![0=>Float32x3,1=>Float32x3];
    const INSTANCE: [wgpu::VertexAttribute; 6] = wgpu::vertex_attr_array![2=>Float32x4,3=>Float32x4,4=>Float32x4,5=>Float32x4,6=>Float32x4,7=>Float32x4];
    [
        wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<Vertex>() as u64,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: &VERTEX,
        },
        wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<crate::presentation::Instance>() as u64,
            step_mode: wgpu::VertexStepMode::Instance,
            attributes: &INSTANCE,
        },
    ]
}
/// Per-view uniform slot (dynamic offset); a multiple of the 256-byte offset alignment.
pub(crate) const GLOBALS_STRIDE: u32 = 8704;
/// Bytes of `Globals` (the WGSL struct in lighting.wgsl must match).
pub(crate) const GLOBALS_SIZE: u64 = std::mem::size_of::<Globals>() as u64;
const _: () = assert!(GLOBALS_SIZE <= GLOBALS_STRIDE as u64);
/// Byte offset of `light_vp` in `Globals` (the only field the depth passes read).
const LIGHT_VP_OFFSET: u64 = std::mem::offset_of!(Globals, light_vp) as u64;
/// The slots after those of the probe captures: the sun shadow maps wider than the first.
const SUN_LEVEL_SLOT_BASE: usize = crate::ibl::CAPTURE_SLOT_BASE + crate::ibl::CAPTURE_FACE_SLOTS;
/// The slot with the matrix of a sun shadow map; the first is that of the cameras.
fn sun_level_slot(level: usize) -> u32 {
    match level {
        0 => 0,
        _ => (SUN_LEVEL_SLOT_BASE + level - 1) as u32,
    }
}
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub(crate) struct Globals {
    pub(crate) view_proj: [[f32; 4]; 4],
    pub(crate) light_vp: [[f32; 4]; 4],
    pub(crate) eye_time: [f32; 4],
    pub(crate) accent: [f32; 4],
    pub(crate) lights: [crate::lighting::GpuLocalLight; crate::lighting::GPU_LOCAL_LIGHTS],
    pub(crate) view_params: [f32; 4],
    pub(crate) suns: [crate::lighting::GpuSun; crate::lighting::GPU_SUNS],
    pub(crate) ambient: [[f32; 4]; 3],
    pub(crate) fog: [f32; 4],
    pub(crate) inv_view_proj: [[f32; 4]; 4],
    pub(crate) sky: [[f32; 4]; 4],
    pub(crate) sky_viewport: [f32; 4],
    pub(crate) cells: crate::lighting::LightCells,
    pub(crate) near_fade: [f32; 4],
    pub(crate) sun_far: [[[f32; 4]; 4]; crate::sun_levels::MAX - 1],
    pub(crate) sun_levels: [f32; 4],
    pub(crate) sky_from: [[f32; 4]; 4],
}

/// Draw commands the last `Renderer::render` recorded, counted on the CPU while recording (no
/// GPU queries). World draws include shadow, sky, cubes, meshes, effects and post passes;
/// `triangles` counts their primitives x instances. Interface draws are draw calls.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FrameStats {
    pub draw_calls: u32,
    /// How many of them drew into shadow maps.
    pub shadow_draw_calls: u32,
    pub triangles: u64,
    pub ui_draw_calls: u32,
    pub local_lights_dropped: usize,
    pub local_lights_culled: usize,
}
impl FrameStats {
    pub(crate) fn add(&mut self, calls: u32, triangles: u64) {
        self.draw_calls += calls;
        self.triangles += triangles;
    }
}

pub struct Renderer {
    idle: crate::gpu_idle::Idle,
    pub surface: wgpu::Surface<'static>,
    pub device: wgpu::Device,
    pub queue: wgpu::Queue,
    pub config: wgpu::SurfaceConfiguration,
    /// Present modes this surface supports (player `display.vsync`, plan S3).
    present_modes: Vec<wgpu::PresentMode>,
    /// Sun shadow map size (player `quality.shadows`, plan S4).
    shadow_texels: u32,
    /// Player `display.render_scale`.
    world: crate::world_scale::WorldScale,
    /// Player `quality.fxaa`: false turns off the FXAA the world asks for (it never adds it).
    pub player_fxaa: bool,
    pub(crate) quads: crate::ui_shell::Quads,
    pub gpu: String,
    pipeline: wgpu::RenderPipeline,
    shadow_pipeline: wgpu::RenderPipeline,
    sky_pipeline: wgpu::RenderPipeline,
    sky_picture_pipeline: wgpu::RenderPipeline,
    sky_late_pipeline: wgpu::RenderPipeline,
    uniform: wgpu::Buffer,
    bind: wgpu::BindGroup,
    /// Kept to rebuild `bind` when the local shadow maps are allocated.
    scene_layout: wgpu::BindGroupLayout,
    shadow_sampler: wgpu::Sampler,
    local_shadows: crate::shadow_local::LocalShadowGpu,
    ibl: crate::ibl::IblGpu,
    shadow_bind: wgpu::BindGroup,
    vertices: wgpu::Buffer,
    instances: wgpu::Buffer,
    depth: wgpu::TextureView,
    depth_epoch: u64,
    shadow: crate::sun_levels::SunMap,
    can_capture: bool,
    /// While a blended surface sees the picture behind it.
    behind: Option<crate::scene_behind::SceneBehind>,
    vfx: crate::vfx_gpu::VfxGpu,
    post: crate::postfx_gpu::PostGpu,
    /// `render.environment.post`: HDR target, bloom, tone map and FXAA passes.
    pub(crate) finish: crate::hdr::Finish,
    /// `render.environment.post.ssao`: depth-based screen-space ambient occlusion.
    ssao: crate::ssao::SsaoGpu,
    /// Layout and module of the cube / sky pipelines, kept to build their HDR variants, and
    /// those variants (`scene_color_pipelines` for `hdr::HDR_FORMAT`, built on first use).
    pipeline_layout: wgpu::PipelineLayout,
    scene_shader: wgpu::ShaderModule,
    hdr_scene: Option<[wgpu::RenderPipeline; 4]>,
    /// Background build of the post / HDR pipelines (`hdr_build`).
    post_build: crate::hdr_build::PostBuild,
    /// Headless `--screenshot` runs: the capture frame waits (bounded) for a running build.
    pub wait_post_build: bool,
    /// The blended surfaces of the view being drawn (reused).
    blended: Vec<(f32, Surface)>,
    meshes: crate::mesh_render::MeshRenderer,
    shaders: crate::shader_gpu::ShaderGpu,
    /// While the world has a `render.planar_reflection`.
    mirror: Option<crate::planar::PlanarGpu>,
    /// Time the last `render` waited for the swapchain image (part of its wall time, not CPU
    /// work); reported separately in slow-frame phases.
    pub last_acquire: std::time::Duration,
    /// Counters of the last presented frame.
    pub stats: FrameStats,
    /// Local lights of the last world frame: `(packed, dropped)` (authored lights first,
    /// then VFX lights, `lighting::GPU_LOCAL_LIGHTS` slots).
    local_lights: (usize, usize),
    /// The local lights of the last frame and their cells, which stay while the lights do.
    light_cells: (
        Vec<crate::lighting::GpuLocalLight>,
        crate::lighting::LightCells,
    ),
    /// The adapter offers `TIMESTAMP_QUERY`.
    pub timestamp_query_supported: bool,
    /// Pass-group GPU times (editor Profiler); writes timestamps only while enabled.
    pub timer: crate::gpu_timing::GpuTimer,
    /// This process's video memory on the adapter (OS counters; see `vram.rs`).
    pub vram: crate::vram::VideoMemory,
    /// The view drawn unlit (editor Scene view display mode): see `unlit_globals`.
    pub unlit_view: Option<&'static str>,
    /// Read the next presented frame back (editor / loopback screenshot); `take_grab`
    /// returns it once the asynchronous map completes. Cleared when the copy is recorded.
    pub grab: bool,
    grab_readback: Option<Readback>,
    /// True if GPU supports `POLYGON_MODE_LINE` for hardware wireframe inspection (G-09).
    polygon_mode_line: bool,
    /// Lazily created LDR wireframe cube pipeline when `POLYGON_MODE_LINE` is supported;
    /// `wireframe_cube_hdr` and `debug_line_hdr` are built off-thread by `PostBuild`.
    wireframe_cube: Option<wgpu::RenderPipeline>,
    wireframe_cube_hdr: Option<wgpu::RenderPipeline>,
    debug_line_hdr: Option<wgpu::RenderPipeline>,
    /// Lazily created 3D debug line overlay vertex buffer and LDR pipeline (G-09).
    debug_lines_gpu: Option<DebugLineGpu>,
}

const MAX_DEBUG_LINE_VERTS: usize = 65_536;
struct DebugLineGpu {
    pipeline_ldr: Option<wgpu::RenderPipeline>,
    buffer: wgpu::Buffer,
}
impl DebugLineGpu {
    fn new(device: &wgpu::Device) -> Self {
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("debug line vertices"),
            size: (MAX_DEBUG_LINE_VERTS * std::mem::size_of::<crate::presentation::DebugVertex>())
                as u64,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        Self {
            pipeline_ldr: None,
            buffer,
        }
    }

    fn ensure_ldr(
        &mut self,
        device: &wgpu::Device,
        scene_layout: &wgpu::BindGroupLayout,
        ldr_format: wgpu::TextureFormat,
    ) -> &wgpu::RenderPipeline {
        self.pipeline_ldr
            .get_or_insert_with(|| debug_line_pipeline(device, scene_layout, ldr_format))
    }
}

/// 3D debug-line overlay pipeline for `format` (`hdr_build` calls this for `HDR_FORMAT` off-thread).
pub(crate) fn debug_line_pipeline(
    device: &wgpu::Device,
    scene_layout: &wgpu::BindGroupLayout,
    format: wgpu::TextureFormat,
) -> wgpu::RenderPipeline {
    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("debug lines"),
        source: wgpu::ShaderSource::Wgsl(include_str!("debug_line.wgsl").into()),
    });
    let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("debug line layout"),
        bind_group_layouts: &[scene_layout],
        push_constant_ranges: &[],
    });
    const ATTRS: [wgpu::VertexAttribute; 2] =
        wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x4];
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("debug line pipeline"),
        layout: Some(&layout),
        vertex: wgpu::VertexState {
            module: &shader,
            entry_point: Some("vs_debug_line"),
            buffers: &[wgpu::VertexBufferLayout {
                array_stride: std::mem::size_of::<crate::presentation::DebugVertex>() as u64,
                step_mode: wgpu::VertexStepMode::Vertex,
                attributes: &ATTRS,
            }],
            compilation_options: Default::default(),
        },
        fragment: Some(wgpu::FragmentState {
            module: &shader,
            entry_point: Some("fs_debug_line"),
            targets: &[Some(wgpu::ColorTargetState {
                format,
                blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                write_mask: wgpu::ColorWrites::ALL,
            })],
            compilation_options: Default::default(),
        }),
        primitive: wgpu::PrimitiveState {
            topology: wgpu::PrimitiveTopology::LineList,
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

pub(crate) fn cube_wireframe_pipeline(
    device: &wgpu::Device,
    layout: &wgpu::PipelineLayout,
    shader: &wgpu::ShaderModule,
    format: wgpu::TextureFormat,
) -> wgpu::RenderPipeline {
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("cube wireframe"),
        layout: Some(layout),
        vertex: wgpu::VertexState {
            module: shader,
            entry_point: Some("vs_main"),
            buffers: &cube_vertex_layouts(),
            compilation_options: Default::default(),
        },
        fragment: Some(wgpu::FragmentState {
            module: shader,
            entry_point: Some("fs_main"),
            targets: &[Some(wgpu::ColorTargetState {
                format,
                blend: None,
                write_mask: wgpu::ColorWrites::ALL,
            })],
            compilation_options: Default::default(),
        }),
        primitive: wgpu::PrimitiveState {
            polygon_mode: wgpu::PolygonMode::Line,
            cull_mode: None,
            ..Default::default()
        },
        depth_stencil: Some(wgpu::DepthStencilState {
            format: wgpu::TextureFormat::Depth32Float,
            depth_write_enabled: true,
            depth_compare: wgpu::CompareFunction::LessEqual,
            stencil: Default::default(),
            bias: Default::default(),
        }),
        multisample: Default::default(),
        multiview: None,
        cache: None,
    })
}

/// A grabbed frame being mapped for reading.
struct Readback {
    buffer: wgpu::Buffer,
    stride: u32,
    width: u32,
    height: u32,
    bgra: bool,
    /// 0 mapping, 1 mapped, 2 failed (set by the map callback).
    ready: std::sync::Arc<std::sync::atomic::AtomicU8>,
}

/// What is drawn last, over the panels, with the frame time in milliseconds.
pub(crate) enum Overlay<'a> {
    /// The frame-rate readout of a Play window, with its scale factor.
    Readout(&'a mut crate::ui_host::UiHost, f32, f64),
    /// The editor's bars.
    Bars(&'a mut crate::editor::bars::Bars, f64),
}

/// Draws the host's bars and the HUDs of plugins and content over `target`. One that cannot be
/// drawn does not end the game: it keeps the error for the host. Returns whether one failed.
fn draw_huds(
    (device, queue, target): (&wgpu::Device, &wgpu::Queue, &wgpu::Texture),
    bars: Option<(&mut crate::plugin_hud::PluginHuds, f32, f64)>,
    plugins: Option<(&mut crate::plugin_hud::PluginHuds, f32, f64)>,
    content: Option<(&mut crate::content_hud::ContentHud, f32)>,
    stats: &mut FrameStats,
) -> bool {
    let mut failed = false;
    for (huds, scale, dt_ms) in [bars, plugins].into_iter().flatten() {
        stats.ui_draw_calls += huds.render_or_fail(device, queue, target, scale, dt_ms);
        failed |= huds.failed();
    }
    if let Some((hud, scale)) = content {
        stats.ui_draw_calls += hud.render_or_fail(device, queue, target, scale);
        failed |= hud.failed();
    }
    failed
}

/// Cubes with the same material, by their place in the instance buffer.
type CubeRun<'a> = (
    std::ops::Range<u32>,
    Option<(&'a str, &'a crate::shader_gpu::GpuMaterial)>,
);
/// Adds the blended cubes as seen from `eye`, unsorted.
fn blended_cubes(
    runs: &[CubeRun<'_>],
    instances: &[Instance],
    from: crate::blended::Viewer,
    out: &mut Vec<(f32, Surface)>,
) {
    let bounds = (Vec3::splat(-0.5), Vec3::splat(0.5));
    for (run, (range, material)) in (0..).zip(runs) {
        if !material.is_some_and(|(_, m)| m.alpha.blended()) {
            continue;
        }
        for instance in range.clone() {
            let model = Mat4::from_cols_array_2d(&instances[instance as usize].model);
            let far = crate::blended::distance(from, &model, bounds);
            out.push((far, Surface::Cube { run, instance }));
        }
    }
}
impl Renderer {
    pub async fn new(window: Arc<Window>) -> Result<Self> {
        let size = window.inner_size();
        // Restrict to primary thread-safe GPU backends (Vulkan / DX12 / Metal / WebGPU); exclude
        // single-context OpenGL/WGL whose 1s global context lock conflicts with background builds.
        let instance = wgpu::Instance::new(&wgpu::InstanceDescriptor {
            backends: wgpu::Backends::PRIMARY,
            ..Default::default()
        });
        let surface = instance.create_surface(window)?;
        let adapter = instance
            .request_adapter(&wgpu::RequestAdapterOptions {
                power_preference: wgpu::PowerPreference::HighPerformance,
                compatible_surface: Some(&surface),
                force_fallback_adapter: false,
            })
            .await
            .context("no compatible GPU adapter")?;
        let info = adapter.get_info();
        // Reported by the editor Profiler, which measures pass times when the device has them.
        let timestamp_query_supported =
            adapter.features().contains(wgpu::Features::TIMESTAMP_QUERY);
        let timing_features = crate::gpu_timing::GpuTimer::features(adapter.features());
        let polygon_mode_line = adapter
            .features()
            .contains(wgpu::Features::POLYGON_MODE_LINE);
        // Compressed textures of meshes (`mesh_textures`), where the GPU has them.
        let optional_features = adapter.features()
            & (wgpu::Features::POLYGON_MODE_LINE | wgpu::Features::TEXTURE_COMPRESSION_BC);
        let gpu = format!("{} / {:?}", info.name, info.backend);
        let (device, queue) = adapter
            .request_device(
                &wgpu::DeviceDescriptor {
                    label: Some("axiom device"),
                    required_features: timing_features | optional_features,
                    required_limits: surface_limits(&adapter.limits()),
                    memory_hints: wgpu::MemoryHints::Performance,
                },
                None,
            )
            .await?;
        crate::hdr_build::install_error_handler(&device);
        let caps = surface.get_capabilities(&adapter);
        // The interface is drawn on 8-bit colours only.
        let drawn = (caps.formats.iter().copied()).filter(|f| crate::ui_host::UiHost::draws_on(*f));
        let format = (drawn.clone().find(|f| f.is_srgb()))
            .or_else(|| drawn.clone().next())
            .context("this window has no 8-bit RGBA or BGRA surface to draw on")?;
        let can_capture = caps.usages.contains(wgpu::TextureUsages::COPY_SRC);
        let present_modes = caps.present_modes.clone();
        let config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                | if can_capture {
                    wgpu::TextureUsages::COPY_SRC
                } else {
                    wgpu::TextureUsages::empty()
                },
            format,
            width: size.width.max(1),
            height: size.height.max(1),
            present_mode: wgpu::PresentMode::AutoVsync,
            alpha_mode: caps.alpha_modes[0],
            view_formats: vec![],
            desired_maximum_frame_latency: 2,
        };
        surface.configure(&device, &config);
        let timer = crate::gpu_timing::GpuTimer::new(adapter.features(), device.features(), &queue);
        let depth = depth_view(&device, config.width, config.height, "scene depth", true);
        let shadow = crate::sun_levels::SunMap::new(&device, 2048, 1);
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("shadow PCF"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            compare: Some(wgpu::CompareFunction::LessEqual),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let uniform = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("camera globals"),
            // Camera slots, then local shadow faces, then reflection probe cubemap capture faces,
            // then the wider sun shadow maps.
            size: u64::from(GLOBALS_STRIDE)
                * (SUN_LEVEL_SLOT_BASE + crate::sun_levels::MAX - 1) as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let uniform_entry = wgpu::BindGroupLayoutEntry {
            binding: 0,
            visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Uniform,
                has_dynamic_offset: true,
                min_binding_size: None,
            },
            count: None,
        };
        let local_shadows = crate::shadow_local::LocalShadowGpu::new(&device);
        let ibl = crate::ibl::IblGpu::new(&device);
        let layout = scene_bind_layout(&device);
        let shadow_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("shadow uniform only"),
            entries: &[uniform_entry],
        });
        let bind = scene_bind(
            &device,
            &layout,
            &uniform,
            &shadow.all,
            &sampler,
            &local_shadows,
            &ibl,
        );
        let shadow_bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("shadow bind"),
            layout: &shadow_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                    buffer: &uniform,
                    offset: 0,
                    size: std::num::NonZeroU64::new(GLOBALS_SIZE),
                }),
            }],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: None,
            bind_group_layouts: &[&layout],
            push_constant_ranges: &[],
        });
        let shadow_pipeline_layout =
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: None,
                bind_group_layouts: &[&shadow_layout],
                push_constant_ranges: &[],
            });
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("axiom scene WGSL"),
            source: wgpu::ShaderSource::Wgsl(crate::lighting::SCENE_WGSL.into()),
        });
        let buffers = cube_vertex_layouts();
        let depth_state = wgpu::DepthStencilState {
            format: wgpu::TextureFormat::Depth32Float,
            depth_write_enabled: true,
            depth_compare: wgpu::CompareFunction::Less,
            stencil: Default::default(),
            bias: Default::default(),
        };
        let shadow_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("instanced shadow"),
            layout: Some(&shadow_pipeline_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_shadow"),
                compilation_options: Default::default(),
                buffers: &buffers,
            },
            fragment: None,
            primitive: wgpu::PrimitiveState {
                cull_mode: Some(wgpu::Face::Back),
                ..Default::default()
            },
            depth_stencil: Some(wgpu::DepthStencilState {
                bias: wgpu::DepthBiasState {
                    constant: 2,
                    slope_scale: 2.0,
                    clamp: 0.0,
                },
                ..depth_state
            }),
            multisample: Default::default(),
            multiview: None,
            cache: None,
        });
        let [pipeline, sky_pipeline, sky_late_pipeline, sky_picture_pipeline] =
            scene_color_pipelines(&device, (&pipeline_layout, &layout), &shader, format);
        let vertices = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("shared unit cube"),
            contents: bytemuck::cast_slice(&cube_vertices()),
            usage: wgpu::BufferUsages::VERTEX,
        });
        let instances = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("instance SoA upload"),
            size: 8192 * 96,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let quads = crate::ui_shell::Quads::new(&device, &queue, format);
        let meshes = crate::mesh_render::MeshRenderer::new(
            &device,
            &queue,
            format,
            &uniform,
            &shadow.all,
            &sampler,
            &local_shadows,
            &ibl,
        );
        let shaders =
            crate::shader_gpu::ShaderGpu::new(&device, &queue, format, &layout, meshes.layouts());
        let vfx = crate::vfx_gpu::VfxGpu::new(&device, format, &uniform, &depth);
        let post =
            crate::postfx_gpu::PostGpu::new(&device, format, config.width, config.height, &depth);
        let finish = crate::hdr::Finish::new(&device, format);
        let world = crate::world_scale::WorldScale::new(&device, format);
        let ssao = crate::ssao::SsaoGpu::new(&device, format);
        Ok(Self {
            idle: crate::gpu_idle::Idle::new(),
            surface,
            vfx,
            post,
            finish,
            world,
            ssao,
            pipeline_layout,
            scene_shader: shader,
            hdr_scene: None,
            mirror: None,
            post_build: Default::default(),
            wait_post_build: false,
            blended: vec![],
            local_lights: (0, 0),
            light_cells: (vec![], crate::lighting::LightCells::of(&[])),
            device,
            queue,
            config,
            present_modes,
            shadow_texels: 2048,
            player_fxaa: true,
            quads,
            gpu,
            pipeline,
            shadow_pipeline,
            sky_pipeline,
            sky_picture_pipeline,
            sky_late_pipeline,
            uniform,
            bind,
            scene_layout: layout,
            shadow_sampler: sampler,
            local_shadows,
            ibl,
            shadow_bind,
            vertices,
            instances,
            depth,
            depth_epoch: 1,
            shadow,
            can_capture,
            behind: None,
            meshes,
            shaders,
            last_acquire: std::time::Duration::ZERO,
            stats: FrameStats::default(),
            timestamp_query_supported,
            timer,
            vram: crate::vram::VideoMemory::open(info.vendor, info.device),
            unlit_view: None,
            grab: false,
            grab_readback: None,
            polygon_mode_line,
            wireframe_cube: None,
            wireframe_cube_hdr: None,
            debug_line_hdr: None,
            debug_lines_gpu: None,
        })
    }

    /// Records a copy of the swapchain texture into a new MAP_READ buffer (`(buffer, padded
    /// bytes per row)`).
    fn readback_copy(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        texture: &wgpu::Texture,
    ) -> (wgpu::Buffer, u32) {
        let row = (self.config.width * 4).div_ceil(256) * 256;
        let buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("screenshot grab"),
            size: row as u64 * self.config.height as u64,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(row),
                    rows_per_image: None,
                },
            },
            wgpu::Extent3d {
                width: self.config.width,
                height: self.config.height,
                depth_or_array_layers: 1,
            },
        );
        (buffer, row)
    }

    /// A grab read-back is being mapped.
    pub fn grab_in_flight(&self) -> bool {
        self.grab_readback.is_some()
    }

    /// The grabbed frame once its buffer is mapped (never waits: one `Maintain::Poll`), or the
    /// reason there is none (surface without read-back, map failure).
    pub fn take_grab(&mut self) -> Option<Result<crate::screenshot::Frame, String>> {
        if self.grab && !self.can_capture {
            self.grab = false;
            return Some(Err(
                "this window surface does not support read-back (COPY_SRC)".into(),
            ));
        }
        let ready = self.grab_readback.as_ref()?.ready.clone();
        let load = || ready.load(std::sync::atomic::Ordering::Acquire);
        if load() == 0 {
            // Runs the map callback if the GPU is done; does not block.
            let _ = self.device.poll(wgpu::Maintain::Poll);
        }
        let state = load();
        if state == 0 {
            return None;
        }
        let r = self.grab_readback.take()?;
        Some(if state == 1 {
            Ok(crate::screenshot::Frame {
                width: r.width,
                height: r.height,
                bgra: r.bgra,
                stride: r.stride,
                data: crate::screenshot::FrameData::Mapped(r.buffer),
            })
        } else {
            Err("mapping the read-back buffer failed".into())
        })
    }

    /// Player `display.vsync` (plan S3): FIFO when on; otherwise mailbox, else immediate,
    /// else FIFO (the only mode every surface supports). Reconfigures only on a change.
    pub fn set_vsync(&mut self, on: bool) {
        use wgpu::PresentMode::{Fifo, Immediate, Mailbox};
        let mode = if on {
            Fifo
        } else {
            [Mailbox, Immediate]
                .into_iter()
                .find(|m| self.present_modes.contains(m))
                .unwrap_or(Fifo)
        };
        if self.config.present_mode != mode {
            self.config.present_mode = mode;
            self.surface.configure(&self.device, &self.config);
        }
    }

    /// Player `quality.shadows` (plan S4): the size of each sun shadow map. A change replaces the
    /// depth texture (allocation only, no upload) and rebinds the scene; the next frame's
    /// depth pass fills it.
    pub fn set_shadow_texels(&mut self, texels: u32) {
        let texels = texels.clamp(512, 8192);
        if texels == self.shadow_texels {
            return;
        }
        self.shadow_texels = texels;
        let layers = self.shadow.layers.len();
        self.shadow = crate::sun_levels::SunMap::new(&self.device, texels, layers);
        self.bind = scene_bind(
            &self.device,
            &self.scene_layout,
            &self.uniform,
            &self.shadow.all,
            &self.shadow_sampler,
            &self.local_shadows,
            &self.ibl,
        );
        self.meshes.rebind_camera(
            &self.device,
            &self.uniform,
            &self.shadow.all,
            &self.shadow_sampler,
            &self.local_shadows,
            &self.ibl,
        );
    }

    /// Player `display.render_scale`: the world is drawn with this share of the window's width and
    /// height (0.5 to 1) and enlarged; the interface keeps every pixel.
    pub fn set_render_scale(&mut self, scale: f32) {
        if self.world.set(scale) {
            self.resize_world();
        }
    }

    /// The pixels of the frame the world is drawn in.
    fn world_size(&self) -> [u32; 2] {
        let window = [self.config.width, self.config.height];
        crate::world_scale::world_size(window, self.world.scale())
    }

    /// Player `quality.ssao`: how the ambient occlusion the world asks for is drawn, if at all.
    pub fn set_ssao_quality(&mut self, quality: SsaoQuality) {
        self.ssao.quality = quality;
    }

    /// `observe` -> `metrics.quality`: the sun shadow map size and how many there are, whether the
    /// player allows FXAA, how ambient occlusion is drawn and the pixels of the world (`display.render_scale`).
    pub fn quality_observation(&self) -> serde_json::Value {
        serde_json::json!({"shadow_map":self.shadow_texels,"shadow_levels":self.shadow.layers.len(),"fxaa":self.player_fxaa,"ssao":self.ssao.quality.name(),"world_size":self.world_size()})
    }

    /// The present mode the surface is configured with, as `observe` reports it.
    pub fn present_mode(&self) -> &'static str {
        match self.config.present_mode {
            wgpu::PresentMode::Fifo | wgpu::PresentMode::AutoVsync => "fifo",
            wgpu::PresentMode::FifoRelaxed => "fifo_relaxed",
            wgpu::PresentMode::Mailbox => "mailbox",
            wgpu::PresentMode::Immediate => "immediate",
            wgpu::PresentMode::AutoNoVsync => "auto_no_vsync",
        }
    }

    pub fn resize(&mut self, size: PhysicalSize<u32>) {
        self.idle.end(&self.device, std::time::Instant::now());
        if size.width == 0 || size.height == 0 {
            return;
        }
        self.config.width = size.width;
        self.config.height = size.height;
        self.surface.configure(&self.device, &self.config);
        self.resize_world();
    }

    pub(crate) fn draw_loading(
        &self,
        window: &Window,
        ui: Option<&mut crate::ui_host::UiHost>,
    ) -> Result<()> {
        let size = window.inner_size();
        if size.width == 0 || size.height == 0 {
            return Ok(());
        }
        let frame = match self.surface.get_current_texture() {
            Ok(frame) => frame,
            Err(wgpu::SurfaceError::Lost | wgpu::SurfaceError::Outdated) => {
                self.surface.configure(&self.device, &self.config);
                return Ok(());
            }
            Err(wgpu::SurfaceError::Timeout) => return Ok(()),
            Err(error) => return Err(error.into()),
        };
        let view = frame.texture.create_view(&Default::default());
        let mut encoder = self.device.create_command_encoder(&Default::default());
        drop(encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("loading background"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &view,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color {
                        r: 0.008,
                        g: 0.011,
                        b: 0.017,
                        a: 1.0,
                    }),
                    store: wgpu::StoreOp::Store,
                },
            })],
            ..Default::default()
        }));
        self.queue.submit([encoder.finish()]);
        if let Some(ui) = ui {
            ui.render(
                &self.device,
                &self.queue,
                &frame.texture,
                window.scale_factor() as f32,
                0.0,
            )?;
        }
        window.pre_present_notify();
        frame.present();
        Ok(())
    }

    fn resize_world(&mut self) {
        let [width, height] = self.world_size();
        self.depth = depth_view(&self.device, width, height, "scene depth", true);
        self.depth_epoch = self.depth_epoch.wrapping_add(1);
        self.behind = None;
        self.vfx.resize(&self.device, &self.uniform, &self.depth);
        self.post.resize(&self.device, width, height, &self.depth);
        let window = [self.config.width, self.config.height];
        self.world.resize(&self.device, window);
    }

    /// What `requested` (and any active `source: scene` reflection probes) need that is not
    /// installed yet (`hdr_build`). Owned solely by `PostBuild` so Post and IBL never compile
    /// duplicate HDR variants or ping-pong failure latches.
    fn post_need(
        &self,
        requested: &crate::hdr::Settings,
        need_scene_capture: bool,
        book: &Arc<crate::shader::Prepared>,
    ) -> crate::hdr_build::Need {
        let programs = if requested.hdr.is_some() {
            if self.shaders.prepared_hdr_for(book) {
                vec![]
            } else {
                self.shaders.missing_hdr(book)
            }
        } else if need_scene_capture && self.shaders.has_missing_hdr_used(book) {
            self.shaders.missing_hdr_used(book)
        } else {
            vec![]
        };
        crate::hdr_build::need(
            requested,
            need_scene_capture,
            self.finish.has_pipelines(),
            self.ssao.has_pipelines(),
            self.hdr_scene.is_some(),
            self.meshes.has_hdr(),
            self.vfx.has_hdr(),
            programs,
        )
    }

    fn post_build_inputs(&self, need: &crate::hdr_build::Need) -> crate::hdr_build::Inputs {
        crate::hdr_build::Inputs {
            device: self.device.clone(),
            post: need.post.then(|| self.finish.post_inputs()),
            ssao: need.ssao.then(|| self.ssao.inputs()),
            scene: (need.hdr_scene && self.hdr_scene.is_none()).then(|| {
                (
                    self.pipeline_layout.clone(),
                    self.scene_shader.clone(),
                    self.scene_layout.clone(),
                    self.polygon_mode_line,
                )
            }),
            mesh: (need.hdr_mesh && !self.meshes.has_hdr())
                .then(|| self.meshes.hdr_inputs(self.polygon_mode_line)),
            vfx: (need.hdr_vfx && !self.vfx.has_hdr()).then(|| self.vfx.hdr_inputs()),
            compiler: self.shaders.compiler(),
            programs: need.programs.clone(),
        }
    }

    fn spawn_post_build(&mut self, need: crate::hdr_build::Need) {
        let inputs = self.post_build_inputs(&need);
        self.post_build.spawn(need, inputs);
    }

    /// The blended surfaces of a view, in the given order.
    fn draw_blended(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        (view, behind): (u32, Option<&wgpu::BindGroup>),
        surfaces: &[(f32, Surface)],
        runs: &[CubeRun<'_>],
        wireframe: bool,
        stats: &mut FrameStats,
    ) {
        let mut bound = None;
        for (_, surface) in surfaces {
            let (calls, triangles) = match *surface {
                Surface::Cube { run, instance } => {
                    let Some((_, material)) = runs[run as usize].1 else {
                        continue;
                    };
                    if bound != Some(run) {
                        pass.set_bind_group(0, &self.bind, &[view * GLOBALS_STRIDE]);
                        pass.set_vertex_buffer(0, self.vertices.slice(..));
                        pass.set_vertex_buffer(1, self.instances.slice(..));
                        let double_sided = material.double_sided.unwrap_or(false);
                        pass.set_pipeline(material.pipeline(false, true, double_sided));
                        self.shaders.bind_material(pass, material, None, behind);
                        bound = Some(run);
                    }
                    pass.draw(0..36, instance..instance + 1);
                    (1, 12)
                }
                Surface::Part { mesh, part } => {
                    bound = None;
                    let part = (mesh, part);
                    self.meshes
                        .draw_blended(pass, view, &self.shaders, part, behind, wireframe)
                }
                Surface::Mirror => {
                    bound = None;
                    pass.set_bind_group(0, &self.bind, &[view * GLOBALS_STRIDE]);
                    self.mirror.as_ref().map_or((0, 0), |m| m.draw(pass))
                }
            };
            stats.add(calls, triangles);
        }
    }
    /// Whether the picture still changes by itself: pipelines, images or probes are not ready.
    pub(crate) fn settling(&self) -> bool {
        self.post_build.running()
            || self.ibl.busy()
            || self.meshes.lightmaps_pending()
            || self.meshes.textures_pending()
    }
    fn record_post_build_frame(
        &mut self,
        render_started: std::time::Instant,
        started_build: bool,
        installed_build: bool,
    ) {
        // Main-thread work of this render (the swapchain acquire wait is GPU pacing, not work).
        let ms = render_started
            .elapsed()
            .saturating_sub(self.last_acquire)
            .as_secs_f64()
            * 1000.0;
        if started_build {
            self.post_build.request_frame_ms = ms;
            self.post_build.before_frame_ms = self.post_build.last_frame_ms;
        }
        if installed_build {
            self.post_build.install_frame_ms = ms;
        }
        self.post_build.last_frame_ms = ms;
    }

    fn install_post_build(
        &mut self,
        book: &crate::shader::Prepared,
        built: crate::hdr_build::Built,
    ) {
        if let Some(p) = built.post {
            if !self.finish.has_pipelines() {
                self.finish.install(p);
            } else {
                crate::jobs::drop_off_thread(p);
            }
        }
        if let Some(p) = built.ssao {
            if !self.ssao.has_pipelines() {
                self.ssao.install(p);
            } else {
                crate::jobs::drop_off_thread(p);
            }
        }
        if let Some(p) = built.scene {
            if self.hdr_scene.is_none() {
                self.hdr_scene = Some(p);
            } else {
                crate::jobs::drop_off_thread(p);
            }
        }
        if let Some(w) = built.scene_wireframe {
            if self.wireframe_cube_hdr.is_none() {
                self.wireframe_cube_hdr = Some(w);
            } else {
                crate::jobs::drop_off_thread(w);
            }
        }
        if let Some(dl) = built.debug_line {
            if self.debug_line_hdr.is_none() {
                self.debug_line_hdr = Some(dl);
            } else {
                crate::jobs::drop_off_thread(dl);
            }
        }
        if let Some(p) = built.mesh {
            if !self.meshes.has_hdr() {
                self.meshes.install_hdr(p, built.mesh_wireframe);
            } else {
                crate::jobs::drop_off_thread((p, built.mesh_wireframe));
            }
        } else if let Some(w) = built.mesh_wireframe {
            crate::jobs::drop_off_thread(w);
        }
        if let Some(p) = built.vfx {
            if !self.vfx.has_hdr() {
                self.vfx.install_hdr(p);
            } else {
                crate::jobs::drop_off_thread(p);
            }
        }
        self.shaders.install_hdr(book, built.programs);
        self.finish.stats.pipeline_ms += built.ms;
    }

    /// `observe` -> `render_post`: the active settings and pass times, plus the background
    /// pipeline build (`build`).
    pub fn post_observation(&self) -> Option<serde_json::Value> {
        let build = self.post_build.observation();
        match self
            .finish
            .observation_with_ssao(self.ssao.target_bytes(), self.ssao.target_builds)
        {
            Some(mut post) => {
                post["build"] = build;
                Some(post)
            }
            None if self.post_build.state != crate::hdr_build::State::Ready
                || self.post_build.running() =>
            {
                Some(serde_json::json!({"build": build}))
            }
            None => None,
        }
    }

    /// Status-bar text of background work: pipeline builds (`post` or `IBL`), compressed textures;
    /// `(text, is_error)`.
    pub fn post_status(&self) -> Option<(String, bool)> {
        match (self.post_build.status(), self.ibl.build_status()) {
            (Some(p @ (_, true)), _) => Some(p),
            (_, Some(i @ (_, true))) => Some(i),
            (Some(p), _) => Some(p),
            (None, Some(i)) => Some(i),
            (None, None) => {
                let waiting = self.meshes.textures().jobs.waiting();
                (waiting > 0).then(|| (format!("Compressing textures ({waiting} left)"), false))
            }
        }
    }

    /// Where compressed textures are kept.
    pub fn set_texture_cache(&mut self, dir: std::path::PathBuf) {
        self.meshes.texture_jobs().cache = Some(dir);
    }

    /// Player `quality.compress_textures`, for the textures of meshes loaded from now on.
    pub fn set_compress_textures(&mut self, enabled: bool) {
        self.meshes.texture_jobs().enabled = enabled;
    }

    pub fn prepare_shaders(&mut self, book: &Arc<crate::shader::Prepared>) -> Result<()> {
        self.shaders.prepare(&self.device, &self.queue, book)
    }

    /// The memory of the picture that blended surfaces see behind them.
    pub fn scene_behind_bytes(&self) -> u64 {
        self.behind.as_ref().map_or(0, |b| b.bytes())
    }

    /// Pipeline cache counters of the last material preparation.
    pub fn shader_stats(&self) -> crate::shader_gpu::PrepareStats {
        self.shaders.stats
    }

    /// Draws the world views and the panels (`output`), then the Axiom UI layers on top of everything: the host's `bars` and the `plugins`' HUDs
    /// (with their scale factor and the frame time in milliseconds), the `content` HUD (with its
    /// scale factor) and the `overlay`. `huds_below`: the HUDs are in the editor's Game tab, under
    /// its menus.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn render_with_overlay(
        &mut self,
        snapshot: &RenderFrame,
        output: &ui_shell::Output,
        panels: Option<&mut crate::editor::panel::Panels>,
        mut bars: Option<(&mut crate::plugin_hud::PluginHuds, f32, f64)>,
        mut plugins: Option<(&mut crate::plugin_hud::PluginHuds, f32, f64)>,
        mut content: Option<(&mut crate::content_hud::ContentHud, f32)>,
        huds_below: bool,
        overlay: Option<Overlay>,
        screenshot: Option<&Path>,
    ) -> Result<bool> {
        let render_started = std::time::Instant::now();
        self.idle.end(&self.device, render_started);
        let has_ibl_sources = snapshot.draw_world
            && (!snapshot.probes.is_empty()
                || matches!(
                    snapshot.environment.sky,
                    Some(axiom_core::Sky::Equirectangular { .. })
                ));
        // On strict headless `--screenshot` / `snapshot` frames (including interface-only editor
        // screenshots where `draw_world == false`), revalidate EVERY declared env image (including
        // disabled probes, inactive scenes, and previously failed probes) BEFORE
        // `IblPlan::build_filtered`, so a repaired probe is restored into the active bake plan
        // and any corrupt declaration (even disabled or UI-only) fails certification immediately.
        // Its decodes also give this frame's lightmap atlases, whatever the shared image cache
        // evicts meanwhile.
        let strict = screenshot.is_some() && self.wait_post_build;
        let mut strict_images = crate::ibl::HeadlessImages::default();
        if strict {
            match self.ibl.revalidate_headless_declared_images(snapshot) {
                Ok(images) => strict_images = images,
                Err((path, reason)) => {
                    if let Some(ptr) = snapshot.lightmaps.ptrs.get(&path) {
                        return Err(axiom_core::Diagnostic::error(
                            "render_lightmap_not_ready",
                            ptr.clone(),
                            format!(
                                "the --screenshot frame has an unavailable lightmap atlas; no PNG written: {reason}"
                            ),
                        ));
                    }
                    return Err(axiom_core::Diagnostic::error(
                        "render_ibl_not_ready",
                        "/resources/render.environment",
                        format!(
                            "the --screenshot frame has an unavailable IBL image; no PNG written: {reason}"
                        ),
                    ));
                }
            }
        }
        // Lightmap atlases are decoded by the same loader.
        let has_lightmaps = snapshot.draw_world
            && (!snapshot.lightmaps.kept.is_empty()
                || snapshot.meshes.iter().any(|m| m.lightmap.is_some()));
        if has_ibl_sources || has_lightmaps {
            self.ibl.poll_images(snapshot.probe_bake_epoch);
        }
        let ibl_plan = if has_ibl_sources {
            Some(crate::ibl::IblPlan::choose(
                snapshot,
                crate::ibl::frame_world_signature_with_shadow(snapshot, self.shadow_texels),
                self.ibl.failed_paths(),
                crate::ibl::ProbeChoice {
                    eyes: None,
                    owners: Some(self.ibl.layer_owners()),
                    strict,
                },
                // The atlases of the previous `prepare`: a probe captured while an atlas
                // was loading re-bakes on the next frame. A strict capture uses the atlases it
                // revalidated, so its probes never keep reflections of a replaced atlas.
                &|path| {
                    if strict {
                        let image = strict_images.atlases.get(path)?;
                        Some((image.width, image.height, image.bytes_hash))
                    } else {
                        self.meshes.lightmap_content(path)
                    }
                },
            ))
        } else {
            None
        };
        let need_scene_capture = ibl_plan.as_ref().is_some_and(|p| p.has_scene_probe());
        self.post_build
            .sync_probe_bake_epoch(snapshot.probe_bake_epoch);

        // Without a world pass the post state stays as it is (nothing to finish). The pipelines
        // a setting (or active scene reflection probe) needs are built on a single worker
        // (`hdr_build`); until all are installed the frame keeps the legacy output, then switches
        // in one frame.
        let mut requested = crate::hdr::Settings::of(snapshot.environment.post.as_ref());
        requested.fxaa &= self.player_fxaa;
        if self.ssao.quality == SsaoQuality::Off {
            requested.ssao = None;
        }
        let mut post = crate::hdr::Settings::default();
        let (mut started_build, mut installed_build) = (false, false);
        if !snapshot.draw_world {
            let need = self.post_need(&requested, false, &snapshot.shaders);
            if let Some(built) = self.post_build.sync_when_hidden(&need) {
                self.install_post_build(&snapshot.shaders, *built);
                installed_build = true;
                let need_after = self.post_need(&requested, false, &snapshot.shaders);
                let _ = self.post_build.sync_when_hidden(&need_after);
            }
            self.ssao.release_targets();
            self.finish.sync_when_hidden(requested);
        }
        if snapshot.draw_world {
            // When the main view renders in LDR (`requested.hdr.is_none()`), prepare LDR custom
            // shaders BEFORE computing `post_need` so any cache eviction under HDR->LDR transition
            // pressure is immediately seen and rebuilt by `PostBuild` before scene-probe capture.
            if requested.hdr.is_none() {
                self.shaders.hdr = false;
                self.prepare_shaders(&snapshot.shaders)?;
            }
            // Headless `--screenshot` frames (and headless scene-probe capture runs) wait up to
            // `HEADLESS_WAIT` (`BUILD_TIMEOUT + STOP_GRACE + 250ms`) so late-completing builds
            // inside `STOP_GRACE` still deliver `Outcome::Done`; interactive frames never wait.
            let waiting_screenshot = screenshot.is_some() && self.wait_post_build;
            let waiting = waiting_screenshot || (self.wait_post_build && need_scene_capture);
            for _ in 0..4 {
                let need = self.post_need(&requested, need_scene_capture, &snapshot.shaders);
                let wait = if waiting && (self.post_build.running() || !need.is_empty()) {
                    crate::hdr_build::HEADLESS_WAIT
                } else {
                    std::time::Duration::ZERO
                };
                match self.post_build.update(&need, wait) {
                    crate::hdr_build::Step::Start(need) => {
                        self.spawn_post_build(need);
                        started_build = true;
                        if !waiting {
                            break;
                        }
                    }
                    crate::hdr_build::Step::Install(built) => {
                        self.install_post_build(&snapshot.shaders, *built);
                        installed_build = true;
                    }
                    crate::hdr_build::Step::Nothing => break,
                }
            }
            let remaining = self.post_need(&requested, need_scene_capture, &snapshot.shaders);
            let post_remaining = remaining.post
                || remaining.ssao
                || (requested.hdr.is_some()
                    && (remaining.any_hdr_world() || !remaining.programs.is_empty()));
            if waiting_screenshot && post_remaining {
                // A smoke capture must show the requested post settings: fail with the build
                // state instead of writing the fallback frame as if it were the result.
                return Err(axiom_core::Diagnostic::error(
                    "render_post_not_ready",
                    "/resources/render.environment/post",
                    format!(
                        "the --screenshot frame needs post pipelines that are not built; no PNG written. build: {}",
                        self.post_build.observation()
                    ),
                ));
            }
            // Activate each post feature independently as soon as ITS OWN pipelines are installed,
            // so enabling SSAO never drops active HDR/bloom/FXAA (and vice versa).
            let finish_ready = self.finish.has_pipelines();
            let hdr_ready = finish_ready
                && requested.hdr.is_some()
                && !remaining.any_hdr_world()
                && remaining.programs.is_empty();
            let ssao_ready = self.ssao.has_pipelines();
            post = crate::hdr::Settings {
                hdr: if hdr_ready { requested.hdr } else { None },
                fxaa: finish_ready && requested.fxaa,
                ssao: if ssao_ready {
                    requested.ssao_active()
                } else {
                    None
                },
            };
            if post_remaining {
                self.post_build.fallback_frames += 1;
            }
            let hdr = post.hdr.is_some();
            self.shaders.hdr = hdr;
            self.meshes.set_hdr(hdr);
            self.vfx.set_hdr(hdr);
        }
        let hdr = post.hdr.is_some();
        self.prepare_shaders(&snapshot.shaders)?;
        self.shaders
            .show(&self.queue, &snapshot.shaders, &snapshot.materials);
        if snapshot.draw_world {
            self.vfx.prepare(&self.queue, &snapshot.vfx)?;
        }
        let fallback = vec![RenderView {
            id: "engine.preview".into(),
            eye: PREVIEW_EYE,
            forward: Vec3::new(0.0, -0.15, -1.0).normalize(),
            up: Vec3::Y,
            camera: axiom_core::Camera::perspective(),
            instances: vec![],
        }];
        let views: &[RenderView] = if !snapshot.draw_world {
            &[]
        } else if snapshot.views.is_empty() {
            &fallback
        } else {
            &snapshot.views
        };
        anyhow::ensure!(
            views.len() <= axiom_core::MAX_CAMERAS,
            "camera budget exceeded"
        );
        let [world_width, world_height] = self.world_size();
        if !snapshot.postfx.is_empty() {
            self.post.prepare(
                &self.queue,
                &snapshot.postfx,
                views,
                world_width,
                world_height,
                snapshot.tick,
            );
        }
        let ssao_runnable = snapshot.draw_world
            && post.ssao_active().is_some()
            && snapshot.debug_overlay.shading == crate::presentation::DebugShading::Lit
            && views.iter().any(|v| self.unlit_view != Some(v.id.as_str()));
        if snapshot.draw_world {
            let finish_settings = crate::hdr::Settings {
                ssao: if ssao_runnable {
                    post.ssao_active()
                } else {
                    None
                },
                ..post
            };
            self.finish.prepare(
                &self.device,
                &self.queue,
                finish_settings,
                views.iter().map(|v| v.camera.viewport),
                world_width,
                world_height,
            );
        }
        if snapshot.mirrors.is_empty() {
            self.mirror = None;
        }
        let wired = snapshot.debug_overlay.shading == crate::presentation::DebugShading::Wireframe;
        let mirrored = (views.first().filter(|_| !wired)).and_then(|view| {
            let window = [self.config.width, self.config.height];
            let ([.., w, h], _) = pixel_rect(view.camera.viewport, window[0], window[1]);
            crate::planar::choose(snapshot, view, w / h)
        });
        if let Some(seen) = &mirrored {
            let mirror = &snapshot.mirrors[seen.index];
            let (device, layout) = (&self.device, &self.scene_layout);
            let gpu =
                (self.mirror).get_or_insert_with(|| crate::planar::PlanarGpu::new(device, layout));
            let ([.., w, h], _) = pixel_rect(seen.view.camera.viewport, world_width, world_height);
            let size = [w, h].map(|side| (side * mirror.mirror.resolution).ceil().max(1.0) as u32);
            let format = if hdr {
                crate::hdr::HDR_FORMAT
            } else {
                self.config.format
            };
            gpu.prepare(device, &self.queue, mirror, seen, size, format);
        }
        let lighting = crate::lighting::pack_with_texels(snapshot, self.shadow_texels);
        if snapshot.draw_world {
            self.local_lights = (lighting.local_count, lighting.dropped);
        }
        let light_vp = lighting.light_vp;
        let (sun_far, sun_levels) = lighting.sun_levels.uniform();
        let sky = lighting.sky_uniform();
        let sky_from = lighting.sky_from_uniform();
        let locals = &lighting.locals[..lighting.local_count];
        if self.light_cells.0 != locals {
            self.light_cells.1 = crate::lighting::LightCells::of(locals);
            self.light_cells.0.clear();
            self.light_cells.0.extend_from_slice(locals);
        }
        let cells = self.light_cells.1;
        let mut uniforms = vec![0_u8; (views.len() + 1) * GLOBALS_STRIDE as usize];
        let mut geometry = snapshot.instances.clone();
        let shared = geometry.len() as u32;
        let mut ranges = vec![];
        let mut ssao_views = [crate::ssao::SsaoViewInput::default(); axiom_core::MAX_CAMERAS];
        let mut ssao_view_count = 0usize;
        for (i, v) in views.iter().enumerate() {
            let (viewport, scissor) = pixel_rect(v.camera.viewport, world_width, world_height);
            // That of the window, by which the pointer ray and the culling go: with a render scale
            // the world has whole pixels of its own.
            let (shown, _) = pixel_rect(v.camera.viewport, self.config.width, self.config.height);
            let aspect = shown[2] / shown[3];
            let projection = match v.camera.projection {
                axiom_core::Projection::Perspective { fov_degrees } => Mat4::perspective_rh(
                    fov_degrees.to_radians(),
                    aspect,
                    v.camera.near,
                    v.camera.far,
                ),
                axiom_core::Projection::Orthographic { height } => Mat4::orthographic_rh(
                    -height * aspect * 0.5,
                    height * aspect * 0.5,
                    -height * 0.5,
                    height * 0.5,
                    v.camera.near,
                    v.camera.far,
                ),
            };
            if ssao_runnable {
                ssao_views[ssao_view_count] = crate::ssao::SsaoViewInput {
                    proj: projection,
                    inv_proj: projection.inverse(),
                    viewport,
                    scissor,
                };
                ssao_view_count += 1;
            }
            let view_proj = projection * Mat4::look_at_rh(v.eye, v.eye + v.forward, v.up);
            let mut global = Globals {
                view_proj: view_proj.to_cols_array_2d(),
                light_vp: light_vp.to_cols_array_2d(),
                eye_time: [v.eye.x, v.eye.y, v.eye.z, snapshot.tick as f32 / 120.0],
                accent: [
                    snapshot.settings.accent[0],
                    snapshot.settings.accent[1],
                    snapshot.settings.accent[2],
                    lighting.local_count as f32,
                ],
                lights: lighting.locals,
                view_params: [
                    v.camera.near,
                    v.camera.far,
                    if matches!(
                        v.camera.projection,
                        axiom_core::Projection::Orthographic { .. }
                    ) {
                        1.0
                    } else {
                        0.0
                    },
                    0.0,
                ],
                suns: lighting.suns,
                ambient: lighting.ambient,
                fog: lighting.fog,
                inv_view_proj: view_proj.inverse().to_cols_array_2d(),
                sky,
                sky_viewport: viewport,
                cells,
                near_fade: [0.0; 4],
                sun_far,
                sun_levels,
                sky_from,
            };
            if let Some(fade) = snapshot.near_fades.iter().find(|f| f.view == v.id) {
                global.near_fade[..2].copy_from_slice(&fade.range);
            }
            global.sky[3][2] = shown[3] / viewport[3] - 1.0;
            if self.unlit_view == Some(v.id.as_str()) {
                unlit_globals(&mut global);
            } else if snapshot.debug_overlay.shading != crate::presentation::DebugShading::Lit {
                if snapshot.debug_overlay.shading == crate::presentation::DebugShading::Unlit {
                    unlit_globals(&mut global);
                } else {
                    global.view_params[3] = snapshot.debug_overlay.shading.as_shader_mode();
                }
            }
            // ambient_ground.w: lit shaders write linear radiance for the tone map pass.
            if hdr {
                global.ambient[2][3] = 1.0;
            }
            let bytes = bytemuck::bytes_of(&global);
            uniforms[i * GLOBALS_STRIDE as usize..i * GLOBALS_STRIDE as usize + bytes.len()]
                .copy_from_slice(bytes);
            let picture = (self.mirror.as_ref()).and_then(|m| m.picture());
            if let (0, Some(seen), Some((.., [w, h]))) = (i, &mirrored, picture) {
                let look = Mat4::look_at_rh(
                    seen.view.eye,
                    seen.view.eye + seen.view.forward,
                    seen.view.up,
                );
                let cut = crate::planar::cut_at(projection, look, seen.plane);
                global.view_proj = (cut * look).to_cols_array_2d();
                // For the direction of a pixel, which the cut does not change.
                global.inv_view_proj = (projection * look).inverse().to_cols_array_2d();
                global.eye_time[..3].copy_from_slice(&seen.view.eye.to_array());
                global.sky_viewport = [0.0, 0.0, w as f32, h as f32];
                global.sky[3][2] = shown[3] / h as f32 - 1.0;
                global.near_fade = [0.0; 4];
                let bytes = bytemuck::bytes_of(&global);
                let at = views.len() * GLOBALS_STRIDE as usize;
                uniforms[at..at + bytes.len()].copy_from_slice(bytes);
            }
            let first = geometry.len() as u32;
            geometry.extend_from_slice(&v.instances);
            ranges.push(first..geometry.len() as u32);
        }
        anyhow::ensure!(geometry.len() <= 8192, "instance budget exceeded");
        if snapshot.draw_world {
            if ssao_runnable {
                self.ssao.prepare(
                    &self.device,
                    &self.queue,
                    post.ssao_active(),
                    &ssao_views[..ssao_view_count],
                    &self.depth,
                    self.depth_epoch,
                    world_width,
                    world_height,
                );
            } else {
                self.ssao.release_targets();
            }
        }
        let mut probe_custom_shadow = [false; crate::ibl::MAX_PROBES];
        let mut prepared_ibl: Option<crate::ibl::PreparedIblFrame> = None;
        if ibl_plan.is_none() {
            if has_lightmaps {
                self.ibl
                    .reset_keeping_images(&self.queue, &snapshot.lightmaps.ptrs);
            } else {
                self.ibl.reset_if_active(&self.queue);
            }
        }
        // Without a world pass the GPU mesh and buffer contents stay as they are (no re-upload
        // when the view comes back).
        if snapshot.draw_world {
            self.queue.write_buffer(&self.uniform, 0, &uniforms);
            let sun_maps = lighting.sun_levels.maps();
            for (level, map) in sun_maps.iter().enumerate().skip(1) {
                let slot = u64::from(sun_level_slot(level) * GLOBALS_STRIDE);
                let map = map.to_cols_array();
                let at = slot + LIGHT_VP_OFFSET;
                (self.queue).write_buffer(&self.uniform, at, bytemuck::bytes_of(&map));
            }
            let mut need_rebind = self
                .local_shadows
                .ensure(&self.device, &lighting.local_shadows);
            if self.shadow.layers.len() != sun_maps.len() {
                self.shadow = crate::sun_levels::SunMap::new(
                    &self.device,
                    self.shadow_texels,
                    sun_maps.len(),
                );
                need_rebind = true;
            }
            if let Some(plan) = &ibl_plan {
                if self
                    .ibl
                    .step_prepare(&self.device, plan, self.wait_post_build)
                {
                    need_rebind = true;
                }
            }
            if need_rebind {
                self.bind = scene_bind(
                    &self.device,
                    &self.scene_layout,
                    &self.uniform,
                    &self.shadow.all,
                    &self.shadow_sampler,
                    &self.local_shadows,
                    &self.ibl,
                );
                self.meshes.rebind_camera(
                    &self.device,
                    &self.uniform,
                    &self.shadow.all,
                    &self.shadow_sampler,
                    &self.local_shadows,
                    &self.ibl,
                );
            }
            if let Some(plan) = &ibl_plan {
                let scene_capture_ready = self.hdr_scene.is_some()
                    && self.meshes.has_hdr()
                    && !self.shaders.has_missing_hdr_used(&snapshot.shaders);
                let prepared =
                    self.ibl
                        .prepare_frame(plan, self.wait_post_build, scene_capture_ready);
                if screenshot.is_some() && self.wait_post_build {
                    if let Some(reason) = self.ibl.validate_headless_frame_with(
                        snapshot,
                        plan,
                        &prepared,
                        scene_capture_ready,
                        Some(&strict_images),
                    ) {
                        return Err(axiom_core::Diagnostic::error(
                            "render_ibl_not_ready",
                            "/resources/render.environment",
                            format!(
                                "the --screenshot frame needs IBL resources that are not ready; no PNG written: {reason}"
                            ),
                        ));
                    }
                }
                if !prepared.scene_slots().is_empty() {
                    let res = axiom_core::IBL_CUBEMAP_RES as f32;
                    let mut cap_ambient = lighting.ambient;
                    // Linear HDR radiance output for Rgba16Float cubemap faces.
                    cap_ambient[2][3] = 1.0;
                    let uses_sky_ambient = snapshot.environment.sky_ambient().is_some()
                        || (snapshot.environment_fade.as_ref()).is_some_and(|f| f.sky_ambient());
                    let main_shadow_extent = snapshot.settings.shadow_extent;
                    let sun_dir = Vec3::from_slice(&lighting.suns[0].direction_shadow[..3]);
                    for &slot in prepared.scene_slots() {
                        let sp = &plan.probes[slot];
                        let (near, far, capture_sky, bg_color) = match sp.probe.source {
                            axiom_core::ReflectionProbeSource::Scene {
                                near,
                                far,
                                capture_sky,
                                background_color,
                            } => (near, far, capture_sky, background_color),
                            _ => (0.1, 120.0, true, [0.0; 3]),
                        };
                        let mut cap_sky = sky;
                        let mut face_ambient = cap_ambient;
                        if !capture_sky {
                            // Suppress outdoor sky reflections on captured indoor geometry when
                            // `capture_sky` is false so sealed rooms never reflect outdoor sky.
                            cap_sky[0][3] = crate::lighting::SKY_NONE;
                            if uses_sky_ambient {
                                face_ambient[0] =
                                    [bg_color[0], bg_color[1], bg_color[2], face_ambient[0][3]];
                                face_ambient[1] =
                                    [bg_color[0], bg_color[1], bg_color[2], face_ambient[1][3]];
                                face_ambient[2] =
                                    [bg_color[0], bg_color[1], bg_color[2], face_ambient[2][3]];
                            }
                        }
                        // A moving shadow centre (it follows the camera) must not decide what a
                        // capture shows: its signature leaves the centre out. Nor do the maps that
                        // reach far, whose depth goes further than `probe_reach` counts with.
                        let probe_light_vp = if lighting.shadow
                            && (snapshot.shadow_center.is_some()
                                || sun_levels[0] > 0.0
                                || sp.position.length() > main_shadow_extent * 0.25)
                        {
                            probe_custom_shadow[slot] = true;
                            crate::lighting::sun_light_vp_at(
                                sun_dir,
                                main_shadow_extent.max(far.min(120.0)),
                                sp.position,
                                self.shadow_texels,
                            )
                        } else {
                            light_vp
                        };
                        let (probe_locals, probe_local_count) =
                            crate::lighting::pack_local_lights_for_point(
                                snapshot,
                                &lighting.local_shadows,
                                sp.position,
                                far,
                            );
                        let probe_cells =
                            crate::lighting::LightCells::of(&probe_locals[..probe_local_count]);
                        let faces = crate::ibl::capture_face_cameras(sp.position, near, far);
                        for (face, (vp, inv_vp, _, _)) in faces.into_iter().enumerate() {
                            let global = Globals {
                                view_proj: vp.to_cols_array_2d(),
                                light_vp: probe_light_vp.to_cols_array_2d(),
                                eye_time: [
                                    sp.position.x,
                                    sp.position.y,
                                    sp.position.z,
                                    snapshot.tick as f32 / 120.0,
                                ],
                                accent: [
                                    snapshot.settings.accent[0],
                                    snapshot.settings.accent[1],
                                    snapshot.settings.accent[2],
                                    probe_local_count as f32,
                                ],
                                lights: probe_locals,
                                view_params: [near, far, 0.0, 0.0],
                                suns: lighting.suns,
                                ambient: face_ambient,
                                fog: lighting.fog,
                                inv_view_proj: inv_vp.to_cols_array_2d(),
                                sky: cap_sky,
                                sky_viewport: [0.0, 0.0, res, res],
                                cells: probe_cells,
                                near_fade: [0.0; 4],
                                sun_far,
                                sun_levels: [0.0; 4],
                                sky_from,
                            };
                            let slot_idx = (crate::ibl::CAPTURE_SLOT_BASE + slot * 6 + face) as u64;
                            self.queue.write_buffer(
                                &self.uniform,
                                slot_idx * u64::from(GLOBALS_STRIDE),
                                bytemuck::bytes_of(&global),
                            );
                        }
                    }
                }
                prepared_ibl = Some(prepared);
            }
            self.local_shadows.upload(
                &self.queue,
                &self.uniform,
                u64::from(GLOBALS_STRIDE),
                LIGHT_VP_OFFSET,
                &lighting.local_shadows,
                &snapshot.scene_lights,
            );
            let ibl = &mut self.ibl;
            self.meshes.fade(&snapshot.near_fades);
            self.meshes.prepare(
                &self.device,
                &self.queue,
                &snapshot.meshes,
                &snapshot.lightmaps,
                lighting.authored,
                &strict_images.atlases,
                &mut |path| ibl.request_atlas(path),
                &|id| (self.shaders.materials.get(id)).is_some_and(|m| m.reads_lightmap()),
            )?;
            if self.meshes.lightmaps_pending() {
                if let Some((prepared, plan)) = prepared_ibl.as_mut().zip(ibl_plan.as_ref()) {
                    prepared.wait_for_lightmaps(plan);
                }
            }
            let size = [self.config.width, self.config.height];
            let mirror_view = mirrored.as_ref().map(|m| &m.view);
            self.meshes.cull(|| {
                let aspect = mirror_view.map_or(1.0, |view| {
                    let ([.., w, h], _) = pixel_rect(view.camera.viewport, size[0], size[1]);
                    w / h
                });
                crate::probe_reach::MainPasses::of(snapshot, views, size, &lighting)
                    .with_mirror(mirror_view, aspect)
            });
            (self.meshes).sort_casters(&self.device, &self.queue, &lighting.sun_levels);
            let eyes = views.iter().chain(mirror_view).map(|v| v.eye);
            self.meshes.sort_near_first(&self.device, &self.queue, eyes);
            if strict {
                if let Some((reason, entity, layer)) = self.meshes.lightmap_unready() {
                    let error = self
                        .ibl
                        .failed_paths()
                        .get(&layer.path)
                        .map_or_else(String::new, |e| format!(": {e}"));
                    return Err(axiom_core::Diagnostic::error(
                        "render_lightmap_not_ready",
                        format!(
                            "/resources/render.lightmaps/maps/{}/path",
                            axiom_core::local::escape(&layer.map)
                        ),
                        format!(
                            "the --screenshot frame cannot sample lightmap '{}' of '{entity}' ({reason}); no PNG written{error}",
                            layer.map
                        ),
                    ));
                }
            }
            self.queue
                .write_buffer(&self.instances, 0, bytemuck::cast_slice(&geometry));
        }
        let mut blended = std::mem::take(&mut self.blended);
        let mut cube_runs: Vec<CubeRun<'_>> =
            Vec::with_capacity(snapshot.cube_materials.len() * 2 + 1);
        let mut first = 0;
        for (range, id) in &snapshot.cube_materials {
            if first < range.start {
                cube_runs.push((first..range.start, None));
            }
            let material = self
                .shaders
                .materials
                .get(id)
                .context("prepared cube material missing")?;
            cube_runs.push((range.clone(), Some((id.as_str(), material))));
            first = range.end;
        }
        if first < shared {
            cube_runs.push((first..shared, None));
        }
        let acquire = std::time::Instant::now();
        let current = self.surface.get_current_texture();
        self.last_acquire = acquire.elapsed();
        let frame = match current {
            Ok(f) => f,
            Err(error) => {
                if matches!(
                    error,
                    wgpu::SurfaceError::Lost | wgpu::SurfaceError::Outdated
                ) {
                    self.surface.configure(&self.device, &self.config);
                } else if !matches!(error, wgpu::SurfaceError::Timeout) {
                    return Err(error.into());
                }
                self.record_post_build_frame(render_started, started_build, installed_build);
                return Ok(false);
            }
        };
        let view = frame.texture.create_view(&Default::default());
        let mut stats = FrameStats {
            local_lights_dropped: lighting.dropped,
            local_lights_culled: lighting.culled_frustum,
            ..FrameStats::default()
        };
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("frame"),
            });
        self.timer.begin(&self.device, &mut encoder);
        if snapshot.draw_world {
            self.vfx.compute(&mut encoder);
            self.timer
                .mark(&mut encoder, crate::gpu_timing::Section::VfxCompute);
        }
        // Opaque cube runs into a depth pass (sun and local light shadow maps).
        let cast_cubes = |pass: &mut wgpu::RenderPass<'_>, stats: &mut FrameStats| {
            for (range, material) in &cube_runs {
                use crate::shader::Alpha;
                if material.is_none_or(|(_, m)| matches!(m.alpha, Alpha::Inherit | Alpha::Opaque)) {
                    pass.draw(0..36, range.clone());
                    stats.add(1, 12 * range.len() as u64);
                }
            }
        };
        let render_sun_shadow =
            |enc: &mut wgpu::CommandEncoder, level: usize, stats: &mut FrameStats| {
                let camera_offset = sun_level_slot(level) * GLOBALS_STRIDE;
                let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("sun depth"),
                    color_attachments: &[],
                    depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                        view: &self.shadow.layers[level],
                        depth_ops: Some(wgpu::Operations {
                            load: wgpu::LoadOp::Clear(1.0),
                            store: wgpu::StoreOp::Store,
                        }),
                        stencil_ops: None,
                    }),
                    timestamp_writes: None,
                    occlusion_query_set: None,
                });
                pass.set_pipeline(&self.shadow_pipeline);
                pass.set_bind_group(0, &self.shadow_bind, &[camera_offset]);
                pass.set_vertex_buffer(0, self.vertices.slice(..));
                pass.set_vertex_buffer(1, self.instances.slice(..));
                cast_cubes(&mut pass, stats);
                // Imported / procedural meshes cast only where they also receive (authored
                // lighting), so the legacy look keeps its cube-only shadow map.
                if lighting.authored {
                    let (calls, triangles) = self.meshes.draw_shadow(
                        &mut pass,
                        &self.shaders,
                        camera_offset,
                        Casts::Sun(level as u8),
                    );
                    stats.add(calls, triangles);
                }
            };
        // Sun 0 without shadows: the shadow map is not sampled, so skip its depth pass.
        if lighting.shadow && snapshot.draw_world {
            for level in 0..lighting.sun_levels.maps().len() {
                render_sun_shadow(&mut encoder, level, &mut stats);
            }
            self.timer
                .mark(&mut encoder, crate::gpu_timing::Section::Shadows);
        }
        // Spot / point shadow faces: the same casters (meshes always: no legacy look to keep).
        if snapshot.draw_world && lighting.local_shadows.face_count() > 0 {
            self.local_shadows.render(
                &mut encoder,
                &lighting.local_shadows,
                GLOBALS_STRIDE,
                |pass, offset| {
                    pass.set_pipeline(&self.shadow_pipeline);
                    pass.set_bind_group(0, &self.shadow_bind, &[offset]);
                    pass.set_vertex_buffer(0, self.vertices.slice(..));
                    pass.set_vertex_buffer(1, self.instances.slice(..));
                    cast_cubes(pass, &mut stats);
                    let (calls, triangles) =
                        self.meshes
                            .draw_shadow(pass, &self.shaders, offset, Casts::Lamps);
                    stats.add(calls, triangles);
                },
            );
            self.timer
                .mark(&mut encoder, crate::gpu_timing::Section::LocalShadows);
        }
        stats.shadow_draw_calls = stats.draw_calls;
        // Reflection probe & global HDRI IBL baking (Phase E1): runs after shadow maps so captured
        // faces receive real shadows, and before main world views so reflections are live on frame 1.
        let mut shadow_is_main = true;
        if let (Some(plan), Some(prepared)) = (&ibl_plan, prepared_ibl) {
            let hdr_scene = self.hdr_scene.as_ref();
            let late_sky = lighting.sky.mode != crate::lighting::SKY_NONE;
            let bind_ref = &self.bind;
            let verts_ref = &self.vertices;
            let insts_ref = &self.instances;
            let meshes_ref = &self.meshes;
            let shaders_ref = &self.shaders;
            let cube_runs_ref = &cube_runs;
            let geometry_ref = &geometry;
            let device_ref = &self.device;
            let queue_ref = &self.queue;
            let shadow_view_ref = &self.shadow.layers[0];
            let shadow_pipe_ref = &self.shadow_pipeline;
            let shadow_bind_ref = &self.shadow_bind;
            let authored_lighting = lighting.authored;
            let sun_shadow_enabled = lighting.shadow;
            let render_probe_shadow = |enc: &mut wgpu::CommandEncoder, cam_offset: u32| {
                let mut spass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("ibl probe sun depth"),
                    color_attachments: &[],
                    depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                        view: shadow_view_ref,
                        depth_ops: Some(wgpu::Operations {
                            load: wgpu::LoadOp::Clear(1.0),
                            store: wgpu::StoreOp::Store,
                        }),
                        stencil_ops: None,
                    }),
                    timestamp_writes: None,
                    occlusion_query_set: None,
                });
                spass.set_pipeline(shadow_pipe_ref);
                spass.set_bind_group(0, shadow_bind_ref, &[cam_offset]);
                spass.set_vertex_buffer(0, verts_ref.slice(..));
                spass.set_vertex_buffer(1, insts_ref.slice(..));
                for (range, material) in cube_runs_ref {
                    use crate::shader::Alpha;
                    if material
                        .is_none_or(|(_, m)| matches!(m.alpha, Alpha::Inherit | Alpha::Opaque))
                    {
                        spass.draw(0..36, range.clone());
                    }
                }
                if authored_lighting {
                    // Offset 0 is the frame's own shadow map again.
                    let casts = if cam_offset == 0 {
                        Casts::Sun(0)
                    } else {
                        Casts::Probe
                    };
                    meshes_ref.draw_shadow(&mut spass, shaders_ref, cam_offset, casts);
                }
            };
            let blended = &mut blended;
            self.ibl.bake_frame(
                device_ref,
                queue_ref,
                &mut encoder,
                plan,
                prepared,
                |enc, slot, face, color_view, depth_view, capture_sky, bg| {
                    let Some([hdr_cube, hdr_sky, hdr_sky_late, _]) = hdr_scene else {
                        return;
                    };
                    let slot_idx = (crate::ibl::CAPTURE_SLOT_BASE + slot * 6 + face) as u32;
                    let offset = slot_idx * GLOBALS_STRIDE;
                    if face == 0 && sun_shadow_enabled {
                        if probe_custom_shadow[slot] {
                            render_probe_shadow(enc, offset);
                            shadow_is_main = false;
                        } else if !shadow_is_main {
                            // Restore main sun shadow map before a nearby probe captures so it
                            // never samples a prior distant probe's depth projection.
                            render_probe_shadow(enc, 0);
                            shadow_is_main = true;
                        }
                    }
                    let probe_pos = plan.probes[slot].position;
                    let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                        label: Some("ibl probe scene face"),
                        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                            view: color_view,
                            resolve_target: None,
                            ops: wgpu::Operations {
                                load: wgpu::LoadOp::Clear(wgpu::Color {
                                    r: bg[0] as f64,
                                    g: bg[1] as f64,
                                    b: bg[2] as f64,
                                    a: 1.0,
                                }),
                                store: wgpu::StoreOp::Store,
                            },
                        })],
                        depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                            view: depth_view,
                            depth_ops: Some(wgpu::Operations {
                                load: wgpu::LoadOp::Clear(1.0),
                                store: wgpu::StoreOp::Store,
                            }),
                            stencil_ops: None,
                        }),
                        timestamp_writes: None,
                        occlusion_query_set: None,
                    });
                    pass.set_bind_group(0, bind_ref, &[offset]);
                    if capture_sky && !late_sky {
                        pass.set_pipeline(hdr_sky);
                        pass.draw(0..3, 0..1);
                    }
                    // Opaque cubes + opaque meshes.
                    pass.set_vertex_buffer(0, verts_ref.slice(..));
                    pass.set_vertex_buffer(1, insts_ref.slice(..));
                    for (range, material) in cube_runs_ref {
                        if material.is_some_and(|(_, m)| m.alpha.blended()) {
                            continue;
                        }
                        if let Some((mat_id, mat)) = material {
                            if let Some((pipe, gpu_mat)) = shaders_ref.hdr_pipeline(
                                mat_id,
                                false,
                                false,
                                mat.double_sided.unwrap_or(false),
                            ) {
                                pass.set_pipeline(pipe);
                                shaders_ref.bind_material(&mut pass, gpu_mat, None, None);
                            } else {
                                pass.set_pipeline(hdr_cube);
                            }
                        } else {
                            pass.set_pipeline(hdr_cube);
                        }
                        pass.draw(0..36, range.clone());
                    }
                    meshes_ref.draw_hdr_capture_opaque(&mut pass, slot_idx, shaders_ref);
                    // Late sky after opaque geometry, before blended transparent geometry.
                    if capture_sky && late_sky {
                        pass.set_bind_group(0, bind_ref, &[offset]);
                        pass.set_pipeline(hdr_sky_late);
                        pass.draw(0..3, 0..1);
                    }
                    blended.clear();
                    let from = crate::blended::Viewer {
                        eye: probe_pos,
                        flat: None,
                    };
                    blended_cubes(cube_runs_ref, geometry_ref, from, blended);
                    meshes_ref.blended_parts(shaders_ref, from, true, blended);
                    crate::blended::sort(blended);
                    for (_, surface) in blended.iter() {
                        match *surface {
                            Surface::Cube { run, instance } => {
                                if let (_, Some((mat_id, mat))) = &cube_runs_ref[run as usize] {
                                    if let Some((pipe, gpu_mat)) = shaders_ref.hdr_pipeline(
                                        mat_id,
                                        false,
                                        true,
                                        mat.double_sided.unwrap_or(false),
                                    ) {
                                        pass.set_bind_group(0, bind_ref, &[offset]);
                                        pass.set_vertex_buffer(0, verts_ref.slice(..));
                                        pass.set_vertex_buffer(1, insts_ref.slice(..));
                                        pass.set_pipeline(pipe);
                                        shaders_ref.bind_material(&mut pass, gpu_mat, None, None);
                                        pass.draw(0..36, instance..instance + 1);
                                    }
                                }
                            }
                            Surface::Part { mesh, part } => {
                                meshes_ref.draw_hdr_capture_primitive(
                                    &mut pass,
                                    slot_idx,
                                    shaders_ref,
                                    mesh as usize,
                                    part as usize,
                                    true,
                                );
                            }
                            Surface::Mirror => {}
                        }
                    }
                },
            );
        }
        // Restore main camera sun shadow map if a distant probe overwrote it during baking.
        if !shadow_is_main && lighting.shadow && snapshot.draw_world {
            render_sun_shadow(&mut encoder, 0, &mut stats);
        }
        // HDR: every view draws into the float target and is tone mapped (into the postfx
        // scene colour when there are volumes). FXAA: the low dynamic range frame is drawn
        // into its own target and filtered after the last view, into the swapchain or, with a
        // render scale, into the image that is enlarged to it.
        let world_out = self.world.view().unwrap_or(&view);
        let ldr_out = self.finish.ldr_view().unwrap_or(world_out);
        let world_color = if let Some(hdr_view) = self.finish.hdr_view() {
            hdr_view
        } else if !snapshot.postfx.is_empty() {
            &self.post.scene
        } else {
            ldr_out
        };
        let wireframe = snapshot.draw_world
            && snapshot.debug_overlay.shading == crate::presentation::DebugShading::Wireframe
            && self.polygon_mode_line;
        // The texture of `world_color`, for the surfaces that see the picture behind them.
        let seen_through = if wireframe || !self.shaders.sees_behind() {
            self.behind = None;
            None
        } else if let [Some(hdr), _] = self.finish.textures() {
            Some(hdr)
        } else if !snapshot.postfx.is_empty() {
            Some(&self.post.texture)
        } else {
            let window = self.can_capture.then_some(&frame.texture);
            let [_, ldr] = self.finish.textures();
            ldr.or(self.world.texture()).or(window)
        };
        if wireframe && !hdr {
            self.meshes.ensure_wireframe_ldr(&self.device);
            if self.wireframe_cube.is_none() {
                self.wireframe_cube = Some(cube_wireframe_pipeline(
                    &self.device,
                    &self.pipeline_layout,
                    &self.scene_shader,
                    self.config.format,
                ));
            }
        }
        let debug_vert_count: u32 = if !snapshot.debug_lines.is_empty() && snapshot.draw_world {
            let gpu = self
                .debug_lines_gpu
                .get_or_insert_with(|| DebugLineGpu::new(&self.device));
            if !hdr {
                gpu.ensure_ldr(&self.device, &self.scene_layout, self.config.format);
            }
            let cap = MAX_DEBUG_LINE_VERTS / 2;
            let count = snapshot.debug_lines.len().min(cap);
            let mut verts = Vec::with_capacity(count * 2);
            for l in &snapshot.debug_lines[..count] {
                verts.push(crate::presentation::DebugVertex {
                    position: l.start,
                    color: l.color,
                });
                verts.push(crate::presentation::DebugVertex {
                    position: l.end,
                    color: l.color,
                });
            }
            self.queue
                .write_buffer(&gpu.buffer, 0, bytemuck::cast_slice(&verts));
            verts.len() as u32
        } else {
            0
        };
        let (base_cube_pipeline, sky_pipeline, sky_late_pipeline, sky_picture_pipeline) =
            match &self.hdr_scene {
                Some([cube, sky, late, picture]) if hdr => (cube, sky, late, picture),
                _ => (
                    &self.pipeline,
                    &self.sky_pipeline,
                    &self.sky_late_pipeline,
                    &self.sky_picture_pipeline,
                ),
            };
        let sky_picture =
            (self.ibl.sky_picture()).filter(|_| lighting.sky.mode == crate::lighting::SKY_EQUIRECT);
        let draw_late_sky = |pass: &mut wgpu::RenderPass<'_>| {
            match sky_picture {
                Some(picture) => {
                    pass.set_pipeline(sky_picture_pipeline);
                    pass.set_bind_group(1, picture, &[]);
                }
                None => pass.set_pipeline(sky_late_pipeline),
            }
            pass.draw(0..3, 0..1);
        };
        let cube_pipeline = if wireframe {
            if hdr {
                self.wireframe_cube_hdr
                    .as_ref()
                    .unwrap_or(base_cube_pipeline)
            } else {
                self.wireframe_cube.as_ref().unwrap_or(base_cube_pipeline)
            }
        } else {
            base_cube_pipeline
        };
        let picture = (self.mirror.as_ref()).and_then(|m| m.picture());
        if let (Some(seen), Some((color, depth, _))) = (&mirrored, picture) {
            let slot = views.len() as u32;
            blended.clear();
            let from = crate::blended::Viewer::of(&seen.view);
            blended_cubes(&cube_runs, &geometry, from, &mut blended);
            self.meshes
                .blended_parts(&self.shaders, from, false, &mut blended);
            crate::blended::sort(&mut blended);
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("mirror"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: color,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: depth,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(1.0),
                        store: wgpu::StoreOp::Discard,
                    }),
                    stencil_ops: None,
                }),
                timestamp_writes: None,
                occlusion_query_set: None,
            });
            let late_sky = lighting.sky.mode != crate::lighting::SKY_NONE;
            pass.set_bind_group(0, &self.bind, &[slot * GLOBALS_STRIDE]);
            if !late_sky {
                pass.set_pipeline(sky_pipeline);
                pass.draw(0..3, 0..1);
                stats.add(1, 1);
            }
            pass.set_vertex_buffer(0, self.vertices.slice(..));
            pass.set_vertex_buffer(1, self.instances.slice(..));
            for (range, material) in &cube_runs {
                if let Some((_, material)) = material {
                    if material.alpha.blended() {
                        continue;
                    }
                    let double_sided = material.double_sided.unwrap_or(false);
                    pass.set_pipeline(material.pipeline(false, false, double_sided));
                    self.shaders.bind_material(&mut pass, material, None, None);
                } else {
                    pass.set_pipeline(cube_pipeline);
                }
                pass.draw(0..36, range.clone());
                stats.add(1, 12 * range.len() as u64);
            }
            let (calls, triangles) = self.meshes.draw(&mut pass, slot, &self.shaders, false);
            stats.add(calls, triangles);
            if late_sky {
                pass.set_bind_group(0, &self.bind, &[slot * GLOBALS_STRIDE]);
                draw_late_sky(&mut pass);
                stats.add(1, 1);
            }
            let from = (slot, None);
            self.draw_blended(&mut pass, from, &blended, &cube_runs, false, &mut stats);
        }
        for (i, camera_view) in views.iter().enumerate() {
            let ([x, y, w, h], [sx, sy, sw, sh]) =
                pixel_rect(camera_view.camera.viewport, world_width, world_height);
            let apply_ssao = ssao_runnable
                && self.unlit_view != Some(camera_view.id.as_str())
                && sw > 0
                && sh > 0;
            let late_sky = lighting.sky.mode != crate::lighting::SKY_NONE;
            blended.clear();
            let from = crate::blended::Viewer::of(camera_view);
            blended_cubes(&cube_runs, &geometry, from, &mut blended);
            self.meshes
                .blended_parts(&self.shaders, from, false, &mut blended);
            if let (0, Some(seen)) = (i, &mirrored) {
                let far = crate::planar::far(&snapshot.mirrors[seen.index], from);
                blended.push((far, Surface::Mirror));
            }
            crate::blended::sort(&mut blended);
            let seen_through = seen_through.filter(|_| {
                let sees = |surface: &Surface| match *surface {
                    Surface::Cube { run, .. } => {
                        (cube_runs[run as usize].1).is_some_and(|(_, m)| m.sees_behind())
                    }
                    Surface::Part { mesh, part } => {
                        self.meshes.sees_behind(&self.shaders, (mesh, part))
                    }
                    Surface::Mirror => false,
                };
                sw > 0 && sh > 0 && blended.iter().any(|(_, surface)| sees(surface))
            });
            if apply_ssao || seen_through.is_some() {
                // Pass A: opaque world geometry + sky into color & depth.
                {
                    let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                        label: Some("world view opaque"),
                        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                            view: world_color,
                            resolve_target: None,
                            ops: wgpu::Operations {
                                load: if i == 0 {
                                    wgpu::LoadOp::Clear(wgpu::Color::BLACK)
                                } else {
                                    wgpu::LoadOp::Load
                                },
                                store: wgpu::StoreOp::Store,
                            },
                        })],
                        depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                            view: &self.depth,
                            depth_ops: Some(wgpu::Operations {
                                load: wgpu::LoadOp::Clear(1.0),
                                store: wgpu::StoreOp::Store,
                            }),
                            stencil_ops: None,
                        }),
                        timestamp_writes: None,
                        occlusion_query_set: None,
                    });
                    pass.set_viewport(x, y, w, h, 0.0, 1.0);
                    pass.set_scissor_rect(sx, sy, sw, sh);
                    pass.set_bind_group(0, &self.bind, &[i as u32 * GLOBALS_STRIDE]);
                    if !late_sky {
                        pass.set_pipeline(sky_pipeline);
                        pass.draw(0..3, 0..1);
                        stats.add(1, 1);
                    }
                    pass.set_pipeline(cube_pipeline);
                    pass.set_vertex_buffer(0, self.vertices.slice(..));
                    pass.set_vertex_buffer(1, self.instances.slice(..));
                    for (range, material) in &cube_runs {
                        if material.is_some_and(|(_, m)| m.alpha.blended()) {
                            continue;
                        }
                        if let Some((_, material)) = material {
                            pass.set_pipeline(material.pipeline(
                                false,
                                false,
                                material.double_sided.unwrap_or(false),
                            ));
                            self.shaders.bind_material(&mut pass, material, None, None);
                        } else {
                            pass.set_pipeline(cube_pipeline);
                        }
                        pass.draw(0..36, range.clone());
                        stats.add(1, 12 * range.len() as u64);
                    }
                    if !ranges[i].is_empty() {
                        pass.set_pipeline(cube_pipeline);
                        pass.draw(0..36, ranges[i].clone());
                        stats.add(1, 12 * ranges[i].len() as u64);
                    }
                    let (calls, triangles) =
                        self.meshes
                            .draw(&mut pass, i as u32, &self.shaders, wireframe);
                    stats.add(calls, triangles);
                    if late_sky {
                        pass.set_bind_group(0, &self.bind, &[i as u32 * GLOBALS_STRIDE]);
                        draw_late_sky(&mut pass);
                        stats.add(1, 1);
                    }
                }
                self.timer
                    .mark(&mut encoder, crate::gpu_timing::Section::World);
                // SSAO runs over opaque depth before transparents, VFX, bloom & tone mapping.
                if apply_ssao {
                    let ssao_calls = self.ssao.apply_view(
                        &mut encoder,
                        &mut self.timer,
                        world_color,
                        hdr,
                        i as u32,
                        [x, y, w, h],
                        [sx, sy, sw, sh],
                    );
                    stats.add(ssao_calls, u64::from(ssao_calls));
                }
                if let Some(from) = seen_through {
                    if !self.behind.as_ref().is_some_and(|b| b.fits(from)) {
                        self.behind = Some(crate::scene_behind::SceneBehind::new(
                            &self.device,
                            &self.shaders.behind_layout,
                            from,
                            &self.depth,
                        ));
                    }
                    if let Some(behind) = &self.behind {
                        behind.copy(&mut encoder, from, [sx, sy, sw, sh]);
                    }
                }
                let behind = seen_through.and(self.behind.as_ref()).map(|b| &b.group);
                // Pass B: blended transparent geometry + debug lines (only when present).
                if !blended.is_empty() || debug_vert_count > 0 {
                    let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                        label: Some("world view transparent"),
                        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                            view: world_color,
                            resolve_target: None,
                            ops: wgpu::Operations {
                                load: wgpu::LoadOp::Load,
                                store: wgpu::StoreOp::Store,
                            },
                        })],
                        depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                            view: &self.depth,
                            // Read-only while a shader reads it. Nothing here writes it.
                            depth_ops: behind.is_none().then_some(wgpu::Operations {
                                load: wgpu::LoadOp::Load,
                                store: wgpu::StoreOp::Store,
                            }),
                            stencil_ops: None,
                        }),
                        timestamp_writes: None,
                        occlusion_query_set: None,
                    });
                    pass.set_viewport(x, y, w, h, 0.0, 1.0);
                    pass.set_scissor_rect(sx, sy, sw, sh);
                    pass.set_bind_group(0, &self.bind, &[i as u32 * GLOBALS_STRIDE]);
                    let from = (i as u32, behind);
                    self.draw_blended(&mut pass, from, &blended, &cube_runs, wireframe, &mut stats);
                    if debug_vert_count > 0 {
                        if let Some(gpu) = &self.debug_lines_gpu {
                            let pipe = if hdr {
                                self.debug_line_hdr.as_ref()
                            } else {
                                gpu.pipeline_ldr.as_ref()
                            };
                            if let Some(pipe) = pipe {
                                pass.set_bind_group(0, &self.bind, &[i as u32 * GLOBALS_STRIDE]);
                                pass.set_pipeline(pipe);
                                pass.set_vertex_buffer(0, gpu.buffer.slice(..));
                                pass.draw(0..debug_vert_count, 0..1);
                                stats.add(1, 0);
                            }
                        }
                    }
                    drop(pass);
                    self.timer
                        .mark(&mut encoder, crate::gpu_timing::Section::World);
                }
            } else {
                let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("world view"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: world_color,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: if i == 0 {
                                wgpu::LoadOp::Clear(wgpu::Color::BLACK)
                            } else {
                                wgpu::LoadOp::Load
                            },
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                        view: &self.depth,
                        depth_ops: Some(wgpu::Operations {
                            load: wgpu::LoadOp::Clear(1.0),
                            store: wgpu::StoreOp::Store,
                        }),
                        stencil_ops: None,
                    }),
                    timestamp_writes: None,
                    occlusion_query_set: None,
                });
                pass.set_viewport(x, y, w, h, 0.0, 1.0);
                pass.set_scissor_rect(sx, sy, sw, sh);
                pass.set_bind_group(0, &self.bind, &[i as u32 * GLOBALS_STRIDE]);
                if !late_sky {
                    pass.set_pipeline(sky_pipeline);
                    pass.draw(0..3, 0..1);
                    stats.add(1, 1);
                }
                pass.set_pipeline(cube_pipeline);
                pass.set_vertex_buffer(0, self.vertices.slice(..));
                pass.set_vertex_buffer(1, self.instances.slice(..));
                for (range, material) in &cube_runs {
                    if material.is_some_and(|(_, m)| m.alpha.blended()) {
                        continue;
                    }
                    if let Some((_, material)) = material {
                        pass.set_pipeline(material.pipeline(
                            false,
                            false,
                            material.double_sided.unwrap_or(false),
                        ));
                        self.shaders.bind_material(&mut pass, material, None, None);
                    } else {
                        pass.set_pipeline(cube_pipeline);
                    }
                    pass.draw(0..36, range.clone());
                    stats.add(1, 12 * range.len() as u64);
                }
                if !ranges[i].is_empty() {
                    pass.set_pipeline(cube_pipeline);
                    pass.draw(0..36, ranges[i].clone());
                    stats.add(1, 12 * ranges[i].len() as u64);
                }
                let (calls, triangles) =
                    self.meshes
                        .draw(&mut pass, i as u32, &self.shaders, wireframe);
                stats.add(calls, triangles);
                // After every opaque draw, before the transparent ones (they blend over it).
                if late_sky {
                    pass.set_bind_group(0, &self.bind, &[i as u32 * GLOBALS_STRIDE]);
                    draw_late_sky(&mut pass);
                    stats.add(1, 1);
                }
                let from = (i as u32, None);
                self.draw_blended(&mut pass, from, &blended, &cube_runs, wireframe, &mut stats);
                if debug_vert_count > 0 {
                    if let Some(gpu) = &self.debug_lines_gpu {
                        let pipe = if hdr {
                            self.debug_line_hdr.as_ref()
                        } else {
                            gpu.pipeline_ldr.as_ref()
                        };
                        if let Some(pipe) = pipe {
                            pass.set_bind_group(0, &self.bind, &[i as u32 * GLOBALS_STRIDE]);
                            pass.set_pipeline(pipe);
                            pass.set_vertex_buffer(0, gpu.buffer.slice(..));
                            pass.draw(0..debug_vert_count, 0..1);
                            stats.add(1, 0);
                        }
                    }
                }
                drop(pass);
                self.timer
                    .mark(&mut encoder, crate::gpu_timing::Section::World);
            }
            if !snapshot.vfx.batches.is_empty() || !snapshot.vfx.ribbons.is_empty() {
                let mut effects = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("VFX transparent read-only depth"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: world_color,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Load,
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                        view: &self.depth,
                        depth_ops: None,
                        stencil_ops: None,
                    }),
                    timestamp_writes: None,
                    occlusion_query_set: None,
                });
                effects.set_viewport(x, y, w, h, 0.0, 1.0);
                effects.set_scissor_rect(sx, sy, sw, sh);
                let (calls, triangles) = self.vfx.draw(&mut effects, i as u32);
                stats.add(calls, triangles);
                drop(effects);
                self.timer
                    .mark(&mut encoder, crate::gpu_timing::Section::VfxDraw);
            }
            if hdr {
                let dest = if snapshot.postfx.is_empty() {
                    ldr_out
                } else {
                    &self.post.scene
                };
                let calls = self.finish.resolve_view(
                    &mut encoder,
                    &mut self.timer,
                    dest,
                    i as u32,
                    camera_view.camera.viewport,
                );
                stats.add(calls, u64::from(calls));
            }
            if !snapshot.postfx.is_empty() {
                self.post.draw(
                    &mut encoder,
                    ldr_out,
                    i as u32,
                    camera_view.camera.viewport,
                    world_width,
                    world_height,
                );
                stats.add(1, 1);
                self.timer
                    .mark(&mut encoder, crate::gpu_timing::Section::Post);
            }
        }
        self.blended = blended;
        if post.fxaa && !views.is_empty() {
            let calls = self.finish.fxaa(&mut encoder, &mut self.timer, world_out);
            stats.add(calls, u64::from(calls));
        }
        if !views.is_empty() {
            let calls = self.world.draw(&mut encoder, &mut self.timer, &view);
            stats.add(calls, u64::from(calls));
        }
        // No world pass wrote the frame: the first interface pass starts from a cleared one.
        let mut cleared = !views.is_empty();
        let mut extra = vec![];
        let mut hud_failed = false;
        if huds_below && (bars.is_some() || plugins.is_some() || content.is_some()) {
            // The Game tab's HUDs: under the editor's menus and windows, drawn below.
            if !cleared {
                encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("no world"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &view,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    depth_stencil_attachment: None,
                    timestamp_writes: None,
                    occlusion_query_set: None,
                });
                cleared = true;
            }
            self.queue.submit(std::iter::once(encoder.finish()));
            hud_failed = draw_huds(
                (&self.device, &self.queue, &frame.texture),
                bars.take(),
                plugins.take(),
                content.take(),
                &mut stats,
            );
            encoder = self
                .device
                .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                    label: Some("after game HUDs"),
                });
            self.timer
                .mark(&mut encoder, crate::gpu_timing::Section::GameUi);
        }
        if let Some(panels) = panels {
            stats.ui_draw_calls += panels.render(&self.device, &self.queue, &mut self.quads);
        }
        stats.ui_draw_calls += self.quads.prepare(
            &self.device,
            &self.queue,
            &output.marks,
            output.pixels_per_point,
            [self.config.width, self.config.height],
        );
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("interface"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: if cleared {
                            wgpu::LoadOp::Load
                        } else {
                            wgpu::LoadOp::Clear(wgpu::Color::BLACK)
                        },
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
            });
            self.quads.draw(&mut pass);
        }
        self.timer
            .mark(&mut encoder, crate::gpu_timing::Section::Ui);
        if bars.is_some() || plugins.is_some() || content.is_some() || overlay.is_some() {
            // Axiom UI records and submits its own command buffers (GAPS G-1): what is recorded
            // so far goes first, then the plugins' HUDs, the content HUD and the readout, and the
            // read-backs below go in a new encoder after them.
            self.queue
                .submit(extra.drain(..).chain(std::iter::once(encoder.finish())));
            hud_failed |= draw_huds(
                (&self.device, &self.queue, &frame.texture),
                bars,
                plugins,
                content,
                &mut stats,
            );
            stats.ui_draw_calls += match overlay {
                Some(Overlay::Readout(host, scale, dt_ms)) => host
                    .render(&self.device, &self.queue, &frame.texture, scale, dt_ms)
                    .context("Axiom UI overlay")?,
                Some(Overlay::Bars(bars, dt_ms)) => {
                    bars.render_or_fail(&self.device, &self.queue, &frame.texture, dt_ms)
                }
                None => 0,
            };
            encoder = self
                .device
                .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                    label: Some("after overlay"),
                });
        }
        // Editor / loopback screenshot: copied into its own buffer and mapped asynchronously
        // (`take_grab` picks it up on a later frame), so the main thread never waits for the
        // GPU. One read-back in flight at a time; a `--screenshot` frame grabs on the next one.
        // A frame whose HUD could not be drawn is not what was asked for: the grab waits.
        let grab = screenshot.is_none()
            && !hud_failed
            && self.can_capture
            && self.grab_readback.is_none()
            && std::mem::take(&mut self.grab);
        let grab_copy = grab.then(|| self.readback_copy(&mut encoder, &frame.texture));
        let capture = if screenshot.is_some() {
            anyhow::ensure!(
                self.can_capture,
                "surface does not support screenshot readback"
            );
            let row = (self.config.width * 4).div_ceil(256) * 256;
            let buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("screenshot readback"),
                size: row as u64 * self.config.height as u64,
                usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                mapped_at_creation: false,
            });
            encoder.copy_texture_to_buffer(
                wgpu::TexelCopyTextureInfo {
                    texture: &frame.texture,
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                wgpu::TexelCopyBufferInfo {
                    buffer: &buffer,
                    layout: wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(row),
                        rows_per_image: None,
                    },
                },
                wgpu::Extent3d {
                    width: self.config.width,
                    height: self.config.height,
                    depth_or_array_layers: 1,
                },
            );
            Some((buffer, row))
        } else {
            None
        };
        self.timer.end(&mut encoder);
        self.queue
            .submit(extra.into_iter().chain(std::iter::once(encoder.finish())));
        self.timer.submitted();
        self.idle.worked(std::time::Instant::now());
        frame.present();
        self.stats = stats;
        if let Some((buffer, row)) = capture {
            let slice = buffer.slice(..);
            let (tx, rx) = std::sync::mpsc::channel();
            slice.map_async(wgpu::MapMode::Read, move |r| {
                let _ = tx.send(r);
            });
            self.device.poll(wgpu::Maintain::Wait);
            rx.recv()??;
            let mapped = slice.get_mapped_range();
            let mut pixels =
                Vec::with_capacity((self.config.width * self.config.height * 4) as usize);
            for chunk in mapped.chunks(row as usize) {
                pixels.extend_from_slice(&chunk[..self.config.width as usize * 4]);
            }
            if matches!(
                self.config.format,
                wgpu::TextureFormat::Bgra8UnormSrgb | wgpu::TextureFormat::Bgra8Unorm
            ) {
                for pixel in pixels.as_chunks_mut::<4>().0 {
                    pixel.swap(0, 2);
                }
            }
            let path = screenshot.unwrap();
            if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
                std::fs::create_dir_all(parent)?;
            }
            let mut png = png::Encoder::new(
                std::io::BufWriter::new(std::fs::File::create(path)?),
                self.config.width,
                self.config.height,
            );
            png.set_color(png::ColorType::Rgba);
            png.set_depth(png::BitDepth::Eight);
            png.write_header()?.write_image_data(&pixels)?;
            drop(mapped);
            buffer.unmap();
        }
        if let Some((buffer, stride)) = grab_copy {
            let ready = std::sync::Arc::new(std::sync::atomic::AtomicU8::new(0));
            let flag = ready.clone();
            buffer.slice(..).map_async(wgpu::MapMode::Read, move |r| {
                flag.store(
                    if r.is_ok() { 1 } else { 2 },
                    std::sync::atomic::Ordering::Release,
                );
            });
            self.grab_readback = Some(Readback {
                buffer,
                stride,
                width: self.config.width,
                height: self.config.height,
                bgra: matches!(
                    self.config.format,
                    wgpu::TextureFormat::Bgra8UnormSrgb | wgpu::TextureFormat::Bgra8Unorm
                ),
                ready,
            });
        }
        self.record_post_build_frame(render_started, started_build, installed_build);
        Ok(true)
    }
}

/// Pixel viewport `[x, y, w, h]` and scissor `[x, y, w, h]` of a camera's normalized
/// `rect` on a `width` x `height` target. Both stay inside the target: authoring accepts
/// `x + w <= 1.00001` and wgpu rejects (panics on) a viewport past the attachment. The world,
/// VFX, HDR resolve and volume post passes, the projection aspect and the sky / post uniforms
/// all use this one rectangle.
pub(crate) fn pixel_rect(rect: [f32; 4], width: u32, height: u32) -> ([f32; 4], [u32; 4]) {
    let v = crate::hdr::viewport(rect, [width, height]);
    let sx = (v[0].floor() as u32).min(width.saturating_sub(1));
    let sy = (v[1].floor() as u32).min(height.saturating_sub(1));
    let sw = (((v[0] + v[2]).ceil() as u32).min(width))
        .saturating_sub(sx)
        .max(1);
    let sh = (((v[1] + v[3]).ceil() as u32).min(height))
        .saturating_sub(sy)
        .max(1);
    (v, [sx, sy, sw, sh])
}

/// Bind group layout for `@group(0)`: camera globals, sun shadow map + sampler, local shadows (3-5), IBL (6-10).
pub(crate) fn scene_bind_layout(device: &wgpu::Device) -> wgpu::BindGroupLayout {
    let [local3, local4, local5] = crate::shadow_local::LocalShadowGpu::layout_entries();
    let [ibl6, ibl7, ibl8, ibl9, ibl10] = crate::ibl::IblGpu::layout_entries();
    device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("scene bindings"),
        entries: &[
            wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: true,
                    min_binding_size: None,
                },
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 1,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Depth,
                    view_dimension: wgpu::TextureViewDimension::D2Array,
                    multisampled: false,
                },
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 2,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Comparison),
                count: None,
            },
            local3,
            local4,
            local5,
            ibl6,
            ibl7,
            ibl8,
            ibl9,
            ibl10,
        ],
    })
}

/// The scene camera group: globals, sun shadow map + sampler, local shadows (3-5), IBL (6-10).
pub(crate) fn scene_bind(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    uniform: &wgpu::Buffer,
    shadow: &wgpu::TextureView,
    sampler: &wgpu::Sampler,
    local: &crate::shadow_local::LocalShadowGpu,
    ibl: &crate::ibl::IblGpu,
) -> wgpu::BindGroup {
    let [local3, local4, local5] = local.bind_entries();
    let [ibl6, ibl7, ibl8, ibl9, ibl10] = ibl.bind_entries();
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("scene bind"),
        layout,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                    buffer: uniform,
                    offset: 0,
                    size: std::num::NonZeroU64::new(GLOBALS_SIZE),
                }),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::TextureView(shadow),
            },
            wgpu::BindGroupEntry {
                binding: 2,
                resource: wgpu::BindingResource::Sampler(sampler),
            },
            local3,
            local4,
            local5,
            ibl6,
            ibl7,
            ibl8,
            ibl9,
            ibl10,
        ],
    })
}

impl Renderer {
    /// `observe` → `metrics.ibl` (None when no probes, sky IBL, bakes, or failures exist).
    pub fn ibl_observation(&self) -> Option<serde_json::Value> {
        self.ibl.observation()
    }
    /// `observe` → `metrics.local_shadows` (None without spot / point shadow casters).
    pub fn local_shadows_observation(&self) -> Option<serde_json::Value> {
        self.local_shadows.stats.observation()
    }

    /// `observe` -> `metrics.lighting`: local lights of the last world frame, when any were
    /// submitted. `dropped` > 0 = lights beyond the GPU slots (VFX lights go last) that did
    /// not light the frame.
    pub fn lighting_observation(&self) -> Option<serde_json::Value> {
        lighting_metrics(self.local_lights)
    }
    /// `observe` -> `metrics.mesh_textures`: the textures of mesh materials on the GPU, their
    /// bytes, and those they would have if every mesh had its own; how many are compressed, and
    /// what the background work for that has done since the start.
    pub fn mesh_texture_observation(&self) -> Option<serde_json::Value> {
        let textures = self.meshes.textures();
        let (usage, jobs) = (textures.usage(), &textures.jobs);
        if usage.textures == 0 {
            return None;
        }
        let stats = jobs.stats;
        let mut out = serde_json::json!({
            "textures": usage.textures,
            "bytes": usage.bytes,
            "separate_bytes": usage.separate_bytes,
            "compressed": usage.compressed,
            "from_file": usage.from_file,
            "spare_models": self.meshes.spare(),
            "waiting": jobs.waiting(),
            "encoded": stats.encoded,
            "from_cache": stats.from_cache,
            "kept": stats.kept,
            "failed": stats.failed,
            "worker_ms": stats.worker_ms,
        });
        if let Some(problem) = &jobs.problem {
            out["cache_problem"] = serde_json::json!(problem);
        }
        Some(out)
    }

    /// `observe` -> `metrics.lightmaps` (see `MeshRenderer::lightmap_observation`).
    pub fn lightmap_observation(&self) -> Option<serde_json::Value> {
        self.meshes.lightmap_observation(self.ibl.failed_paths())
    }
    pub fn local_light_counts(&self) -> (usize, usize) {
        self.local_lights
    }
}

/// Where `engine.preview` is, the camera of a world without one.
pub(crate) const PREVIEW_EYE: Vec3 = Vec3::new(0.0, 3.0, 8.0);

/// The defaults, and room for custom surfaces that read lightmaps and the picture behind them
/// where the GPU has it.
pub(crate) fn surface_limits(adapter: &wgpu::Limits) -> wgpu::Limits {
    use crate::shader_gpu::{MAX_BIND_GROUPS, MAX_SAMPLED_TEXTURES};
    let mut limits = wgpu::Limits::default();
    let groups = adapter.max_bind_groups.min(MAX_BIND_GROUPS);
    limits.max_bind_groups = limits.max_bind_groups.max(groups);
    let textures = adapter.max_sampled_textures_per_shader_stage;
    let textures = textures.min(MAX_SAMPLED_TEXTURES);
    limits.max_sampled_textures_per_shader_stage =
        (limits.max_sampled_textures_per_shader_stage).max(textures);
    limits
}

pub(crate) fn depth_view(
    device: &wgpu::Device,
    width: u32,
    height: u32,
    label: &str,
    sample: bool,
) -> wgpu::TextureView {
    device
        .create_texture(&wgpu::TextureDescriptor {
            label: Some(label),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Depth32Float,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                | if sample {
                    wgpu::TextureUsages::TEXTURE_BINDING
                } else {
                    wgpu::TextureUsages::empty()
                },
            view_formats: &[],
        })
        .create_view(&Default::default())
}

/// The cube pipeline and the background / sky pipelines for colour `format` (the surface
/// format, or `hdr::HDR_FORMAT` while HDR is on): `[cubes, legacy sky, authored sky, picture of a
/// sky]`. The layout of the first three, and that of their only bind group.
pub(crate) fn scene_color_pipelines(
    device: &wgpu::Device,
    (pipeline_layout, scene_layout): (&wgpu::PipelineLayout, &wgpu::BindGroupLayout),
    shader: &wgpu::ShaderModule,
    format: wgpu::TextureFormat,
) -> [wgpu::RenderPipeline; 4] {
    let buffers = cube_vertex_layouts();
    let depth_state = wgpu::DepthStencilState {
        format: wgpu::TextureFormat::Depth32Float,
        depth_write_enabled: true,
        depth_compare: wgpu::CompareFunction::Less,
        stencil: Default::default(),
        bias: Default::default(),
    };
    let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("instanced geometry"),
        layout: Some(pipeline_layout),
        vertex: wgpu::VertexState {
            module: shader,
            entry_point: Some("vs_main"),
            compilation_options: Default::default(),
            buffers: &buffers,
        },
        fragment: Some(wgpu::FragmentState {
            module: shader,
            entry_point: Some("fs_main"),
            compilation_options: Default::default(),
            targets: &[Some(wgpu::ColorTargetState {
                format,
                blend: None,
                write_mask: wgpu::ColorWrites::ALL,
            })],
        }),
        primitive: wgpu::PrimitiveState {
            cull_mode: Some(wgpu::Face::Back),
            ..Default::default()
        },
        depth_stencil: Some(depth_state),
        multisample: Default::default(),
        multiview: None,
        cache: None,
    });
    // Legacy background: drawn first, over everything (depth Always). An authored sky is
    // drawn after the opaque geometry instead (LessEqual against the cleared far depth),
    // so only the pixels where sky shows run its per-pixel direction and sky formula.
    let sky = |label: &'static str, layout, entry, depth_compare: wgpu::CompareFunction| {
        device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some(label),
            layout: Some(layout),
            vertex: wgpu::VertexState {
                module: shader,
                entry_point: Some("vs_sky"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            fragment: Some(wgpu::FragmentState {
                module: shader,
                entry_point: Some(entry),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            primitive: Default::default(),
            depth_stencil: Some(wgpu::DepthStencilState {
                format: wgpu::TextureFormat::Depth32Float,
                depth_write_enabled: false,
                depth_compare,
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample: Default::default(),
            multiview: None,
            cache: None,
        })
    };
    let picture_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("sky picture"),
        bind_group_layouts: &[scene_layout, &crate::ibl::sky_picture_layout(device)],
        push_constant_ranges: &[],
    });
    let far = wgpu::CompareFunction::LessEqual;
    [
        pipeline,
        sky(
            "sky",
            pipeline_layout,
            "fs_sky",
            wgpu::CompareFunction::Always,
        ),
        sky("authored sky", pipeline_layout, "fs_sky", far),
        sky("sky picture", &picture_layout, "fs_sky_picture", far),
    ]
}

pub(crate) fn cube_vertices() -> Vec<Vertex> {
    let mut vertices = vec![];
    for (normal, a, b) in [
        (Vec3::X, Vec3::Y, Vec3::Z),
        (-Vec3::X, Vec3::Z, Vec3::Y),
        (Vec3::Y, Vec3::Z, Vec3::X),
        (-Vec3::Y, Vec3::X, Vec3::Z),
        (Vec3::Z, Vec3::X, Vec3::Y),
        (-Vec3::Z, Vec3::Y, Vec3::X),
    ] {
        let p = [
            (normal - a - b) * 0.5,
            (normal + a - b) * 0.5,
            (normal + a + b) * 0.5,
            (normal - a + b) * 0.5,
        ];
        for index in [0, 1, 2, 0, 2, 3] {
            vertices.push(Vertex {
                position: p[index].to_array(),
                normal: normal.to_array(),
            });
        }
    }
    vertices
}

/// Editor "Unlit" display: every shader that reads the shared globals (cubes, meshes, custom
/// material hooks through `axiom_lighting`) sees one uniform white ambient and nothing else:
/// no suns (so no sun shadow or specular), no local lights, no fog. Colours still pass through
/// the shaders' tone curve, so this is flat base colour, not the raw texel value.
fn unlit_globals(global: &mut Globals) {
    const FLAT: f32 = 1.5;
    global.accent[3] = 0.0;
    global.cells = crate::lighting::LightCells::of(&[]);
    global.ambient = [
        [FLAT, FLAT, FLAT, 0.0],
        // w = 1: the authored-lighting path (meshes otherwise use the legacy key light).
        [FLAT, FLAT, FLAT, 1.0],
        [FLAT, FLAT, FLAT, 0.0],
    ];
    global.fog = [0.0; 4];
    // Mesh and cube shaders skip render.surface reflections and the toon look.
    global.view_params[3] = 1.0;
    // Material surface hooks read sun 0 directly (direction and shadow flag), not the count.
    for sun in &mut global.suns {
        *sun = bytemuck::Zeroable::zeroed();
    }
}

#[cfg(test)]
mod unlit_tests {
    #[test]
    fn unlit_globals_drop_every_light_and_the_fog() {
        let mut g: super::Globals = bytemuck::Zeroable::zeroed();
        g.accent = [1.0, 0.5, 0.5, 7.0];
        g.ambient = [
            [0.2, 0.3, 0.4, 2.0],
            [0.1, 0.1, 0.1, 0.0],
            [0.0, 0.0, 0.0, 0.0],
        ];
        g.fog = [0.5, 0.5, 0.5, 0.01];
        let mut lamp = <crate::lighting::GpuLocalLight as bytemuck::Zeroable>::zeroed();
        lamp.position_range[3] = 2.0;
        let none = g.cells;
        g.cells = crate::lighting::LightCells::of(&[lamp]);
        assert_ne!(g.cells, none);
        super::unlit_globals(&mut g);
        assert_eq!(g.cells, none);
        // accent.w = local light count, ambient_sky.w = sun count, ambient_equator.w = authored.
        assert_eq!(g.accent, [1.0, 0.5, 0.5, 0.0]);
        assert_eq!(g.ambient[0][3], 0.0);
        assert_eq!(g.ambient[1][3], 1.0);
        g.suns[0].direction_shadow = [0.0, 1.0, 0.0, 1.0];
        super::unlit_globals(&mut g);
        assert_eq!(g.suns[0].direction_shadow, [0.0; 4]);
        assert_eq!(g.fog[3], 0.0);
        assert_eq!(g.view_params[3], 1.0);
        assert!(g
            .ambient
            .iter()
            .all(|a| a[0] == a[1] && a[1] == a[2] && a[0] > 1.0));
    }
}

#[cfg(test)]
mod tests {
    /// The Rust `Globals` and the WGSL `Globals` of every shader that binds it have the
    /// same size (a mismatch either fails at draw time or silently misreads fields).
    #[test]
    fn rust_and_wgsl_globals_have_the_same_size() {
        for source in [
            crate::lighting::SCENE_WGSL,
            crate::lighting::MESH_WGSL,
            crate::lighting::VFX_DRAW_WGSL,
        ] {
            let module = naga::front::wgsl::parse_str(source).unwrap();
            let (_, ty) = module
                .types
                .iter()
                .find(|(_, t)| t.name.as_deref() == Some("Globals"))
                .unwrap();
            let naga::TypeInner::Struct { span, .. } = ty.inner else {
                panic!("Globals is not a struct");
            };
            assert_eq!(u64::from(span), super::GLOBALS_SIZE);
        }
    }

    /// Every camera rectangle authoring accepts (`x + w <= 1.00001`) maps to a viewport and
    /// a scissor inside the target (wgpu-core 24 rejects `x + w > width`, which panics),
    /// also for odd sizes; ordinary rectangles keep the plain `rect * size` values.
    #[test]
    fn camera_rects_stay_inside_odd_and_even_targets() {
        let rects = [
            [0.5, 0.0, 0.500005, 1.0],
            [0.0, 0.5, 1.00001, 0.500005],
            [0.999, 0.999, 0.001005, 0.001005],
            [0.3333333, 0.0, 0.6666767, 1.0],
            [0.0, 0.0, 0.001, 0.001],
            [0.998, 0.0, 0.002005, 1.0],
            [0.1234567, 0.7654321, 0.8765533, 0.2345779],
        ];
        for (width, height) in [(1, 1), (7, 5), (961, 541), (1440, 900), (2881, 1621)] {
            for rect in rects {
                axiom_core::Camera {
                    viewport: rect,
                    ..axiom_core::Camera::perspective()
                }
                .validate()
                .unwrap();
                let ([x, y, w, h], [sx, sy, sw, sh]) = super::pixel_rect(rect, width, height);
                let (fw, fh) = (width as f32, height as f32);
                assert!(x >= 0.0 && y >= 0.0 && w > 0.0 && h > 0.0, "{rect:?}");
                assert!(x + w <= fw && y + h <= fh, "{rect:?} {width}x{height}");
                assert!(sw >= 1 && sh >= 1, "{rect:?}");
                assert!(sx + sw <= width && sy + sh <= height, "{rect:?}");
                // The scissor covers the viewport.
                assert!(sx as f32 <= x && (sx + sw) as f32 >= (x + w).min(fw));
            }
        }
        let (full, scissor) = super::pixel_rect([0.0, 0.0, 1.0, 1.0], 1440, 900);
        assert_eq!(
            (full, scissor),
            ([0.0, 0.0, 1440.0, 900.0], [0, 0, 1440, 900])
        );
        let (left, scissor) = super::pixel_rect([0.0, 0.0, 0.5, 1.0], 961, 541);
        assert_eq!(
            (left, scissor),
            ([0.0, 0.0, 480.5, 541.0], [0, 0, 481, 541])
        );
        // R3 round 3: a sub-pixel view keeps `rect * size` (the pointer ray's rectangle), so
        // its projection aspect is `(W * w) / (H * h)`; only the scissor is at least 1 px.
        let (tiny, scissor) = super::pixel_rect([0.0, 0.0, 0.001, 0.001], 640, 480);
        assert_eq!(
            (tiny, scissor),
            ([0.0, 0.0, 0.001 * 640.0, 0.001 * 480.0], [0, 0, 1, 1])
        );
        for rect in [
            [0.0, 0.0, 0.001, 0.003],
            [0.25, 0.1, 0.5, 0.3],
            [0.1234567, 0.7654321, 0.8765433, 0.2345679],
        ] {
            let ([_, _, w, h], _) = super::pixel_rect(rect, 1440, 900);
            let expected = (1440.0 * rect[2]) / (900.0 * rect[3]);
            assert!((w / h - expected).abs() <= expected * 1e-5, "{rect:?}");
        }
    }

    /// The authored sky is drawn after opaque geometry with `LessEqual`: at depth 1.0 it only
    /// covers the cleared far depth. At 0.9999 it painted over opaque fragments whose depth
    /// lies in (0.9999, 1.0), i.e. distant objects the camera still keeps.
    #[test]
    fn the_sky_triangle_sits_on_the_far_plane() {
        let source = include_str!("scene.wgsl");
        let start = source.find("@vertex fn vs_sky").unwrap();
        let body = &source[start..start + source[start..].find('}').unwrap()];
        assert!(body.contains("vec4<f32>(p[i],1.0,1.0)"), "{body}");
    }

    /// A sky that fades to one of another mode.
    fn two_skies(from: &str, to: &str) -> crate::lighting::PackedLighting {
        let sky = |mode: &str| axiom_core::RenderEnvironment {
            sky: axiom_core::Sky::preset(mode),
            ..Default::default()
        };
        let mut frame = crate::lighting::tests::frame();
        frame.environment = sky(to);
        frame.environment_fade = Some(crate::presentation::EnvironmentFade {
            ends: [sky(from), sky(to)].into(),
            t: 0.4,
        });
        crate::lighting::pack(&frame)
    }

    /// Each direction shows the pixel of the picture that the reflections have there, over the
    /// seam behind and with the sky turned; without a picture, the two skies of a fade.
    #[test]
    fn the_background_is_the_picture_of_the_sky() {
        use super::*;
        let Some((device, queue)) = crate::mesh_textures::tests::device() else {
            return;
        };
        const SIDE: u32 = 64;
        let format = crate::hdr::HDR_FORMAT;
        let texture = |width, height, usage| {
            device.create_texture(&wgpu::TextureDescriptor {
                label: None,
                size: wgpu::Extent3d {
                    width,
                    height,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage,
                view_formats: &[],
            })
        };
        // Red and green go once around, so that there is no jump at the seam; blue goes down.
        const W: u32 = 256;
        const H: u32 = 128;
        let color = |x: f32, y: f32| {
            let around = x / W as f32 * std::f32::consts::TAU;
            [
                around.cos() + 1.5,
                around.sin() + 1.5,
                y / H as f32 + 0.5,
                1.0,
            ]
        };
        let mut texels: Vec<u16> = vec![];
        for y in 0..H {
            for x in 0..W {
                let color = color(x as f32 + 0.5, y as f32 + 0.5);
                texels.extend(color.map(crate::ibl::f32_to_f16));
            }
        }
        let usage = wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST;
        let picture = texture(W, H, usage);
        queue.write_texture(
            picture.as_image_copy(),
            bytemuck::cast_slice(&texels),
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(W * 8),
                rows_per_image: None,
            },
            picture.size(),
        );
        let picture = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &crate::ibl::sky_picture_layout(&device),
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(
                    &picture.create_view(&Default::default()),
                ),
            }],
        });
        let ibl = crate::ibl::IblGpu::new(&device);
        let turn = 0.7f32;
        // header.z = intensity; sky_info: there is a picture, and how far it is turned.
        let sky = [0.0, 1.0, 2.0, 0.0, 1.0, 4.0, 8.0, turn];
        queue.write_buffer(&ibl.uniform, 0, bytemuck::cast_slice(&sky));
        let layout = scene_bind_layout(&device);
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: None,
            bind_group_layouts: &[&layout],
            push_constant_ranges: &[],
        });
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: None,
            source: wgpu::ShaderSource::Wgsl(crate::lighting::SCENE_WGSL.into()),
        });
        let [.., pipeline] =
            scene_color_pipelines(&device, (&pipeline_layout, &layout), &shader, format);
        let depth = depth_view(&device, SIDE, SIDE, "test depth", false);
        let shadow = crate::sun_levels::SunMap::new(&device, 4, 1).all;
        let compare = device.create_sampler(&wgpu::SamplerDescriptor {
            compare: Some(wgpu::CompareFunction::LessEqual),
            ..Default::default()
        });
        let local = crate::shadow_local::LocalShadowGpu::new(&device);
        let picture_seen = [Vec3::X, Vec3::NEG_X, Vec3::NEG_Z, Vec3::new(0.3, 0.8, 0.4)];
        let to_day = two_skies("gradient", "procedural");
        let from_day = two_skies("procedural", "gradient");
        let sun = Vec3::from_slice(&to_day.suns[0].direction_shadow[..3]);
        let sky_seen = [(Vec3::X, &to_day), (sun, &to_day), (sun, &from_day)];
        let cases = (picture_seen.map(|toward| (toward, None)).into_iter())
            .chain(sky_seen.map(|(toward, sky)| (toward, Some(sky))));
        for (toward, analytic) in cases {
            let view = Mat4::perspective_rh(1.4, 1.0, 0.1, 100.0)
                * Mat4::look_at_rh(Vec3::ZERO, toward, Vec3::Y);
            let mut globals: Globals = bytemuck::Zeroable::zeroed();
            globals.inv_view_proj = view.inverse().to_cols_array_2d();
            globals.sky_viewport = [0.0, 0.0, SIDE as f32, SIDE as f32];
            // Linear, as with HDR.
            globals.ambient[2][3] = 1.0;
            if let Some(lighting) = analytic {
                queue.write_buffer(&ibl.uniform, 0, &[0; 32]);
                globals.suns = lighting.suns;
                globals.sky = lighting.sky_uniform();
                globals.sky_from = lighting.sky_from_uniform();
            }
            let uniform = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: None,
                contents: bytemuck::bytes_of(&globals),
                usage: wgpu::BufferUsages::UNIFORM,
            });
            let bind = scene_bind(&device, &layout, &uniform, &shadow, &compare, &local, &ibl);
            let usage = wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC;
            let target = texture(SIDE, SIDE, usage);
            let mut encoder = device.create_command_encoder(&Default::default());
            {
                let view = target.create_view(&Default::default());
                let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: None,
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &view,
                        resolve_target: None,
                        ops: wgpu::Operations::default(),
                    })],
                    depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                        view: &depth,
                        depth_ops: Some(wgpu::Operations {
                            load: wgpu::LoadOp::Clear(1.0),
                            store: wgpu::StoreOp::Store,
                        }),
                        stencil_ops: None,
                    }),
                    timestamp_writes: None,
                    occlusion_query_set: None,
                });
                pass.set_pipeline(&pipeline);
                pass.set_bind_group(0, &bind, &[0]);
                pass.set_bind_group(1, &picture, &[]);
                pass.draw(0..3, 0..1);
            }
            let read = device.create_buffer(&wgpu::BufferDescriptor {
                label: None,
                size: u64::from(SIDE * SIDE * 8),
                usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                mapped_at_creation: false,
            });
            encoder.copy_texture_to_buffer(
                target.as_image_copy(),
                wgpu::TexelCopyBufferInfo {
                    buffer: &read,
                    layout: wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(SIDE * 8),
                        rows_per_image: None,
                    },
                },
                target.size(),
            );
            queue.submit([encoder.finish()]);
            read.slice(..)
                .map_async(wgpu::MapMode::Read, |mapped| mapped.unwrap());
            device.poll(wgpu::Maintain::Wait);
            let bytes = read.slice(..).get_mapped_range();
            let pixels: &[[u16; 4]] = bytemuck::cast_slice(&bytes);
            for (i, pixel) in (0..).zip(pixels) {
                let at = glam::vec2((i % SIDE) as f32, (i / SIDE) as f32) + 0.5;
                let ndc = at / SIDE as f32 * 2.0 - 1.0;
                let from = view.inverse();
                let far = from.project_point3(Vec3::new(ndc.x, -ndc.y, 1.0));
                let w = (far - from.project_point3(Vec3::new(ndc.x, -ndc.y, 0.0))).normalize();
                // fs_equirect_to_cube
                let (c, s) = (turn.cos(), turn.sin());
                let d = Vec3::new(w.x * c - w.z * s, w.y, w.x * s + w.z * c);
                let u = d.z.atan2(d.x) / std::f32::consts::TAU + 0.5;
                let v = 0.5 - d.y.clamp(-1.0, 1.0).asin() / std::f32::consts::PI;
                let row = v * H as f32;
                if !(0.5..H as f32 - 0.5).contains(&row) {
                    continue;
                }
                let expected = color(u * W as f32, row);
                let expected = match analytic {
                    Some(lighting) => {
                        let (from, left) = lighting.sky_from.unwrap();
                        let [to, from] = [lighting.sky, from].map(|sky| sky.radiance(w, true));
                        Vec3::from(to).lerp(from.into(), left).to_array()
                    }
                    None => std::array::from_fn(|i| expected[i] * 2.0),
                };
                for (got, expected) in pixel.iter().zip(expected) {
                    // Of a half float between 2^-14 and 65504.
                    let got = f32::from_bits((u32::from(*got) << 13) + (112 << 23));
                    let off = (got - expected).abs();
                    assert!(
                        off < 0.008 + expected * 0.002,
                        "{toward} {at}: {got} {expected}"
                    );
                }
            }
        }
    }

    /// A pane shows the sky that is where the line of sight is turned to, left and right as in a
    /// mirror, and as much of it as it is asked to.
    #[test]
    fn a_mirror_shows_the_sky_of_the_mirrored_direction() {
        use super::*;
        let Some((device, queue)) = crate::mesh_textures::tests::device() else {
            return;
        };
        const SIDE: u32 = 64;
        let format = crate::hdr::HDR_FORMAT;
        let layout = scene_bind_layout(&device);
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: None,
            bind_group_layouts: &[&layout],
            push_constant_ranges: &[],
        });
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: None,
            source: wgpu::ShaderSource::Wgsl(crate::lighting::SCENE_WGSL.into()),
        });
        let [_, _, sky, _] =
            scene_color_pipelines(&device, (&pipeline_layout, &layout), &shader, format);
        let shadow = crate::sun_levels::SunMap::new(&device, 4, 1).all;
        let compare = device.create_sampler(&wgpu::SamplerDescriptor {
            compare: Some(wgpu::CompareFunction::LessEqual),
            ..Default::default()
        });
        let local = crate::shadow_local::LocalShadowGpu::new(&device);
        let ibl = crate::ibl::IblGpu::new(&device);
        let day = two_skies("procedural", "procedural");
        let sun = Vec3::from_slice(&day.suns[0].direction_shadow[..3]);

        // The sun is seen a little to the side of the middle of the pane.
        let eye = Vec3::new(0.0, 0.0, 2.0);
        let forward = Vec3::new(0.05, 0.02, -1.0).normalize();
        let normal = (sun - forward).normalize();
        let model = Mat4::from_quat(glam::Quat::from_rotation_arc(Vec3::Z, normal));
        let mirror = |intensity: f32, tint: [f32; 3]| crate::planar::SceneMirror {
            id: "mirror".into(),
            mirror: serde_json::from_value(
                serde_json::json!({"size": [20, 20], "intensity": intensity, "tint": tint}),
            )
            .unwrap(),
            model,
        };
        let right = forward.cross(Vec3::Y).normalize();
        let view = RenderView {
            id: "main".into(),
            eye,
            forward,
            up: right.cross(forward),
            camera: axiom_core::Camera::perspective(),
            instances: vec![],
        };
        let projection = Mat4::perspective_rh(0.8, 1.0, 0.1, 100.0);
        let bind = |eye: Vec3, view_proj: Mat4, all: Mat4| {
            let mut globals: Globals = bytemuck::Zeroable::zeroed();
            globals.view_proj = view_proj.to_cols_array_2d();
            globals.inv_view_proj = all.inverse().to_cols_array_2d();
            globals.eye_time[..3].copy_from_slice(&eye.to_array());
            globals.sky_viewport = [0.0, 0.0, SIDE as f32, SIDE as f32];
            globals.ambient[2][3] = 1.0;
            globals.suns = day.suns;
            globals.sky = day.sky_uniform();
            let uniform = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: None,
                contents: bytemuck::bytes_of(&globals),
                usage: wgpu::BufferUsages::UNIFORM,
            });
            scene_bind(&device, &layout, &uniform, &shadow, &compare, &local, &ibl)
        };
        for (intensity, tint) in [(1.0, [1.0; 3]), (0.25, [1.0, 0.5, 0.0])] {
            let mut frame = crate::lighting::tests::frame();
            frame.mirrors = vec![mirror(intensity, tint)];
            let seen = crate::planar::choose(&frame, &view, 1.0).unwrap();
            let mut gpu = crate::planar::PlanarGpu::new(&device, &layout);
            let size = [SIDE, SIDE];
            gpu.prepare(&device, &queue, &frame.mirrors[0], &seen, size, format);
            let look = |v: &RenderView| Mat4::look_at_rh(v.eye, v.eye + v.forward, v.up);
            let there = look(&seen.view);
            let cut = crate::planar::cut_at(projection, there, seen.plane);
            let mirrored = bind(seen.view.eye, cut * there, projection * there);
            let all = projection * look(&view);
            let main = bind(eye, all, all);
            let target = device.create_texture(&wgpu::TextureDescriptor {
                label: None,
                size: wgpu::Extent3d {
                    width: SIDE,
                    height: SIDE,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
                view_formats: &[],
            });
            let onto = target.create_view(&Default::default());
            let depth = depth_view(&device, SIDE, SIDE, "test depth", false);
            let mut encoder = device.create_command_encoder(&Default::default());
            let (picture, picture_depth, _) = gpu.picture().unwrap();
            for (color, depth, pane) in [(picture, picture_depth, false), (&onto, &depth, true)] {
                let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: None,
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: color,
                        resolve_target: None,
                        ops: wgpu::Operations::default(),
                    })],
                    depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                        view: depth,
                        depth_ops: Some(wgpu::Operations {
                            load: wgpu::LoadOp::Clear(1.0),
                            store: wgpu::StoreOp::Store,
                        }),
                        stencil_ops: None,
                    }),
                    timestamp_writes: None,
                    occlusion_query_set: None,
                });
                if pane {
                    pass.set_bind_group(0, &main, &[0]);
                    assert_eq!(gpu.draw(&mut pass), (1, 2));
                } else {
                    pass.set_bind_group(0, &mirrored, &[0]);
                    pass.set_pipeline(&sky);
                    pass.draw(0..3, 0..1);
                }
            }
            let read = device.create_buffer(&wgpu::BufferDescriptor {
                label: None,
                size: u64::from(SIDE * SIDE * 8),
                usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                mapped_at_creation: false,
            });
            encoder.copy_texture_to_buffer(
                target.as_image_copy(),
                wgpu::TexelCopyBufferInfo {
                    buffer: &read,
                    layout: wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(SIDE * 8),
                        rows_per_image: None,
                    },
                },
                target.size(),
            );
            queue.submit([encoder.finish()]);
            read.slice(..)
                .map_async(wgpu::MapMode::Read, |mapped| mapped.unwrap());
            device.poll(wgpu::Maintain::Wait);
            let bytes = read.slice(..).get_mapped_range();
            let pixels: &[[u16; 4]] = bytemuck::cast_slice(&bytes);
            let mut brightest = 0.0f32;
            for (i, pixel) in (0..).zip(pixels) {
                let at = glam::vec2((i % SIDE) as f32, (i / SIDE) as f32) + 0.5;
                let ndc = at / SIDE as f32 * 2.0 - 1.0;
                let through = all.inverse().project_point3(Vec3::new(ndc.x, -ndc.y, 0.5));
                let w = (through - eye).normalize();
                let w = w - normal * (2.0 * normal.dot(w));
                let expected = day.sky.radiance(w, true);
                for c in 0..3 {
                    let want = expected[c] * tint[c] * intensity;
                    brightest = brightest.max(want);
                    let got = match pixel[c] {
                        0 => 0.0,
                        bits => f32::from_bits((u32::from(bits) << 13) + (112 << 23)),
                    };
                    let off = (got - want).abs();
                    assert!(off < 0.01 + want * 0.02, "{intensity} {at}: {got} {want}");
                }
            }
            assert!(brightest > 2.0 * intensity, "the sun is in the picture");
        }
    }

    #[test]
    fn debug_line_wgsl_validates() {
        let module = naga::front::wgsl::parse_str(include_str!("debug_line.wgsl")).unwrap();
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::empty(),
        )
        .validate(&module)
        .unwrap();
    }
}

/// `metrics.lighting` of `(packed, dropped)` local lights (none submitted: no entry).
fn lighting_metrics((local, dropped): (usize, usize)) -> Option<serde_json::Value> {
    (local + dropped > 0).then(|| {
        serde_json::json!({
            "local_lights": local,
            "dropped": dropped,
            "capacity": crate::lighting::GPU_LOCAL_LIGHTS,
        })
    })
}

#[cfg(test)]
mod lighting_metrics_tests {
    /// Lights pushed out of the 32 GPU slots are visible to `observe` (they were only counted).
    #[test]
    fn dropped_local_lights_are_reported_with_the_capacity() {
        assert_eq!(super::lighting_metrics((0, 0)), None);
        let m = super::lighting_metrics((32, 8)).unwrap();
        assert_eq!(m["local_lights"], 32);
        assert_eq!(m["dropped"], 8);
        assert_eq!(m["capacity"], 32);
    }
}
