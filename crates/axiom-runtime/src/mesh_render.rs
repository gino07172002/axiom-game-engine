//! Textured indexed triangles from immutable mesh snapshots; independent of animation/gameplay.
use crate::blended::Surface;
use crate::lightmap::{DrawLayers, FrameLightmaps, LightmapLayer, LightmapWeight};
use crate::mesh_textures::{upload, MeshTextures, Shared, Use};
use crate::presentation::{DrawnBy, MeshFrame};
use anyhow::{ensure, Result};
use axiom_animation::AlphaMode;
use axiom_core::lightmap::MAX_LIGHTMAP_LAYERS;
use bytemuck::{Pod, Zeroable};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use wgpu::util::DeviceExt;
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Vertex {
    position: [f32; 3],
    normal: [f32; 3],
    uv: [f32; 2],
    tangent: [f32; 4],
    uv1: [f32; 2],
}
/// Where an instance of a mesh stands (`AxiomPlace` in mesh.wgsl).
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Place {
    model: [[f32; 4]; 4],
    normal: [[f32; 3]; 3],
}
/// The vertices, and the [`Place`] of each instance.
pub(crate) fn mesh_vertex_layouts() -> [wgpu::VertexBufferLayout<'static>; 2] {
    const ATTRIBUTES: [wgpu::VertexAttribute; 7] = wgpu::vertex_attr_array![5=>Float32x4,6=>Float32x4,7=>Float32x4,8=>Float32x4,9=>Float32x3,10=>Float32x3,11=>Float32x3];
    let places = wgpu::VertexBufferLayout {
        array_stride: std::mem::size_of::<Place>() as u64,
        step_mode: wgpu::VertexStepMode::Instance,
        attributes: &ATTRIBUTES,
    };
    [mesh_vertex_layout(), places]
}
fn mesh_vertex_layout() -> wgpu::VertexBufferLayout<'static> {
    const ATTRIBUTES: [wgpu::VertexAttribute; 5] =
        wgpu::vertex_attr_array![0=>Float32x3,1=>Float32x3,2=>Float32x2,3=>Float32x4,4=>Float32x2];
    wgpu::VertexBufferLayout {
        array_stride: std::mem::size_of::<Vertex>() as u64,
        step_mode: wgpu::VertexStepMode::Vertex,
        attributes: &ATTRIBUTES,
    }
}

/// The transform of each instance in the shadow pass (`vs_mesh_shadow`).
fn transform_layout() -> wgpu::VertexBufferLayout<'static> {
    const ATTRIBUTES: [wgpu::VertexAttribute; 4] =
        wgpu::vertex_attr_array![5=>Float32x4,6=>Float32x4,7=>Float32x4,8=>Float32x4];
    wgpu::VertexBufferLayout {
        array_stride: std::mem::size_of::<glam::Mat4>() as u64,
        step_mode: wgpu::VertexStepMode::Instance,
        attributes: &ATTRIBUTES,
    }
}

/// The lit triangle pipelines (blend x double-sided) and the outline hull for colour `format`
/// (the surface format, or `hdr::HDR_FORMAT` while HDR is on).
pub(crate) fn color_pipelines(
    device: &wgpu::Device,
    layout: &wgpu::PipelineLayout,
    shader: &wgpu::ShaderModule,
    format: wgpu::TextureFormat,
) -> (Vec<wgpu::RenderPipeline>, wgpu::RenderPipeline) {
    let mut pipelines = vec![];
    for blend in [false, true] {
        for double_sided in [false, true] {
            pipelines.push(
                device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                    label: Some("textured triangle pipeline"),
                    layout: Some(layout),
                    vertex: wgpu::VertexState {
                        module: shader,
                        entry_point: Some("vertex_main"),
                        compilation_options: Default::default(),
                        buffers: &mesh_vertex_layouts(),
                    },
                    fragment: Some(wgpu::FragmentState {
                        module: shader,
                        entry_point: Some("fragment_main"),
                        compilation_options: Default::default(),
                        targets: &[Some(wgpu::ColorTargetState {
                            format,
                            blend: if blend {
                                Some(wgpu::BlendState::ALPHA_BLENDING)
                            } else {
                                None
                            },
                            write_mask: wgpu::ColorWrites::ALL,
                        })],
                    }),
                    primitive: wgpu::PrimitiveState {
                        cull_mode: if double_sided {
                            None
                        } else {
                            Some(wgpu::Face::Back)
                        },
                        ..Default::default()
                    },
                    depth_stencil: Some(wgpu::DepthStencilState {
                        format: wgpu::TextureFormat::Depth32Float,
                        depth_write_enabled: !blend,
                        depth_compare: wgpu::CompareFunction::LessEqual,
                        stencil: Default::default(),
                        bias: Default::default(),
                    }),
                    multisample: Default::default(),
                    multiview: None,
                    cache: None,
                }),
            );
        }
    }
    // Same layout and camera group as the lit pipelines; position-only vertex stage.
    let outline_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("mesh outline pipeline"),
        layout: Some(layout),
        vertex: wgpu::VertexState {
            module: shader,
            entry_point: Some("vs_outline"),
            compilation_options: Default::default(),
            buffers: &mesh_vertex_layouts(),
        },
        fragment: Some(wgpu::FragmentState {
            module: shader,
            entry_point: Some("fs_outline"),
            compilation_options: Default::default(),
            targets: &[Some(wgpu::ColorTargetState {
                format,
                blend: None,
                write_mask: wgpu::ColorWrites::ALL,
            })],
        }),
        primitive: wgpu::PrimitiveState {
            cull_mode: Some(wgpu::Face::Front),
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
    });
    (pipelines, outline_pipeline)
}

/// Wireframe pipeline for meshes in `format` (`hdr_build` calls this for `HDR_FORMAT` off-thread).
pub(crate) fn wireframe_pipeline(
    device: &wgpu::Device,
    layout: &wgpu::PipelineLayout,
    shader: &wgpu::ShaderModule,
    format: wgpu::TextureFormat,
) -> wgpu::RenderPipeline {
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("mesh wireframe pipeline"),
        layout: Some(layout),
        vertex: wgpu::VertexState {
            module: shader,
            entry_point: Some("vertex_main"),
            compilation_options: Default::default(),
            buffers: &mesh_vertex_layouts(),
        },
        fragment: Some(wgpu::FragmentState {
            module: shader,
            entry_point: Some("fragment_main"),
            compilation_options: Default::default(),
            targets: &[Some(wgpu::ColorTargetState {
                format,
                blend: None,
                write_mask: wgpu::ColorWrites::ALL,
            })],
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
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Draw {
    color: [f32; 4],
    params: [f32; 4],
    /// Stylized look (mesh.wgsl documents each field; all zero = none).
    toon: [f32; 4],
    style: [f32; 4],
    face: [f32; 4],
    decal: [[f32; 4]; 3],
    colors: [u32; 4],
    /// PBR / Emissive / Unlit / Per-texture UV set & KHR_texture_transform (G-02 / G-13).
    emissive: [f32; 4],
    pbr: [f32; 4],
    pbr_flags: [f32; 4],
    uv_base: [f32; 4],
    uv_normal: [f32; 4],
    uv_mr: [f32; 4],
    uv_ao: [f32; 4],
    uv_emissive: [f32; 4],
    uv_rot0: [f32; 4],
    uv_rot1: [f32; 4],
    /// `render.lightmap` (`crate::lightmap::DrawLayers`; its `baked` is `uv_rot1[3]`).
    lightmap: [[f32; 4]; MAX_LIGHTMAP_LAYERS],
    lightmap_amount: [f32; MAX_LIGHTMAP_LAYERS],
}
/// Bytes between two draws' uniforms (dynamic offsets are multiples of 256).
const DRAW_STRIDE: usize = 512;
const _: () = assert!(std::mem::size_of::<Draw>() <= DRAW_STRIDE);
/// Shown mesh parts per frame; the uniform buffer starts with room for `FIRST_DRAWS` and doubles.
const MAX_DRAWS: usize = 65536;
const FIRST_DRAWS: usize = 8192;
fn draw_buffer(device: &wgpu::Device, draws: usize) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("triangle draws"),
        size: (draws * DRAW_STRIDE) as u64,
        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    })
}
const FIRST_TRANSFORMS: usize = 1024;
fn place_buffer(device: &wgpu::Device, count: usize) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("mesh places"),
        size: (count * std::mem::size_of::<Place>()) as u64,
        usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    })
}
fn transform_buffer(device: &wgpu::Device, count: usize) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("shadow caster transforms"),
        size: (count * std::mem::size_of::<glam::Mat4>()) as u64,
        usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    })
}
struct Material {
    name: Option<String>,
    bind: wgpu::BindGroup,
    range: std::ops::Range<u32>,
    alpha: AlphaMode,
    double_sided: bool,
    color: [f32; 4],
    pbr: axiom_animation::PbrMaterial,
    /// The box around its vertices in model space.
    bounds: (glam::Vec3, glam::Vec3),
}
/// Materials per frame that are made again because a texture of theirs was compressed.
const MATERIAL_CHANGES: usize = 256;

struct Mesh {
    vertices: wgpu::Buffer,
    /// Vertex data last written to `vertices`; an identical shared buffer is not re-uploaded.
    uploaded: Option<std::sync::Arc<Vec<axiom_animation::SkinnedVertex>>>,
    indices: wgpu::Buffer,
    materials: Vec<Material>,
    /// What the bind groups of the materials read, held for the other meshes to share.
    textures: Vec<std::sync::Arc<Shared>>,
    /// The box around the uploaded vertices.
    bounds: (glam::Vec3, glam::Vec3),
    /// The decal image bound into materials (rebuilt when the entity's decal changes).
    decal: Option<std::sync::Arc<crate::mesh_style::DecalImage>>,
    /// The turn of [`MeshRenderer::forget_unseen`] in which no frame had it any more.
    left: u64,
}
/// Bytes that models no frame shows may have on the GPU beside those of the frame. They are there
/// for the camera to turn back to: uploading some again takes longer than a frame has.
const SPARE_BYTES: u64 = 256 << 20;
/// Every how many frames it is looked whether the world still has them.
const LOOK: u64 = 256;
/// What the keys in `meshes` of immutable models start with.
const SHARED: &str = "shared:";
pub struct MeshRenderer {
    camera: wgpu::BindGroup,
    camera_layout: wgpu::BindGroupLayout,
    /// Uniform-only camera group and depth-only pipeline of the sun shadow pass.
    shadow_camera: wgpu::BindGroup,
    shadow_pipeline: wgpu::RenderPipeline,
    material_layout: wgpu::BindGroupLayout,
    draws: wgpu::Buffer,
    pipelines: Vec<wgpu::RenderPipeline>,
    /// `render.outline` inverted hull (front faces culled).
    outline_pipeline: wgpu::RenderPipeline,
    /// Layout and module of the colour pipelines, kept to build their HDR variants on demand.
    color_layout: wgpu::PipelineLayout,
    shader: wgpu::ShaderModule,
    /// `color_pipelines` for `hdr::HDR_FORMAT` (built on first use) and whether draws use them.
    hdr: Option<(Vec<wgpu::RenderPipeline>, wgpu::RenderPipeline)>,
    use_hdr: bool,
    format: wgpu::TextureFormat,
    wireframe_ldr: Option<wgpu::RenderPipeline>,
    wireframe_hdr: Option<wgpu::RenderPipeline>,
    /// Clamped sampler of decal images (no repeat bleeding at the image border).
    decal_sampler: wgpu::Sampler,
    meshes: BTreeMap<String, Mesh>,
    /// Those of `meshes` that the last frame had.
    seen: BTreeSet<String>,
    turn: u64,
    spare_bytes: u64,
    textures: MeshTextures,
    active: Vec<ActiveMesh>,
    /// The meshes that cast shadows, those with one geometry together: first the `casting` that
    /// the shadow maps of the frame need. `transforms`: of each, by instance.
    casters: Vec<Caster>,
    casting: usize,
    /// The first of them are for no probe.
    for_cameras: usize,
    transforms: wgpu::Buffer,
    /// The meshes in view in the order they are drawn, `shown` of them per camera.
    near_first: Vec<Near>,
    shown: usize,
    /// The [`Place`] of each of `active`, then of each of `near_first`.
    places: wgpu::Buffer,
    /// While meshes are prepared: the first of `active` by [`look`].
    looks: std::collections::HashMap<u64, u32>,
    /// The entities whose meshes fade close to some view ([`Self::fade`]).
    fading: Vec<(Arc<BTreeSet<String>>, Vec<String>)>,
    /// `@group(2)` of the built-in lit, outline, wireframe and capture pipelines, `@group(3)` of
    /// custom surfaces that read it.
    lightmaps: LightmapAtlases,
}
type AtlasIds = [u64; MAX_LIGHTMAP_LAYERS];
/// Uploaded `render.lightmaps` atlases by canonical path, decoded off-thread by the IBL image
/// loader (`IblGpu::request_atlas`; headless captures revalidate them first), and the black
/// default group of primitives without a bound atlas.
struct LightmapAtlases {
    layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    black: wgpu::TextureView,
    none: wgpu::BindGroup,
    atlases: BTreeMap<String, LightmapAtlas>,
    /// Those that could not be shown, with the epoch they were last asked for.
    lost: BTreeMap<String, u64>,
    /// The atlases together on the meshes, by `LightmapAtlas::id` of each layer (0 = none), and
    /// the epoch they were last used in.
    groups: BTreeMap<AtlasIds, (wgpu::BindGroup, u64)>,
    /// The last `LightmapAtlas::id` given.
    last_id: u64,
    /// Incremented per `prepare`; atlases unused for `LIGHTMAP_GRACE` of them, and the least
    /// recently used beyond `MAX_LIGHTMAPS`, are released.
    epoch: u64,
    /// The last `prepare`'s use of `render.lightmap`, for `observe`.
    stats: LightmapStats,
}
/// Why an entity's `render.lightmap` did not light (some of) its primitives in the last
/// `prepare`; `observe` reports each with a count of entities and one example ID.
const LIGHTMAP_UNUSED: [&str; 8] = [
    "pending",
    "over_budget",
    "custom_material",
    "legacy_look",
    "unlit",
    "toon",
    "missing_uv1",
    "failed",
];
const PENDING: usize = 0;
const OVER_BUDGET: usize = 1;
const CUSTOM_MATERIAL: usize = 2;
const LEGACY_LOOK: usize = 3;
const UNLIT: usize = 4;
const TOON: usize = 5;
const MISSING_UV1: usize = 6;
const FAILED: usize = 7;
/// The layer of an entity's lightmap that each reason of `LIGHTMAP_UNUSED` applies to, if any.
type UnusedLayers = [Option<usize>; LIGHTMAP_UNUSED.len()];
/// Per `LIGHTMAP_UNUSED` reason: entities, the first entity ID (buffer reused), its lightmap and
/// the layer.
type UnusedLightmaps = (
    u32,
    String,
    Option<(Arc<crate::lightmap::MeshLightmap>, usize)>,
);
fn unused_layer(unused: &UnusedLightmaps) -> Option<&LightmapLayer> {
    let (lightmap, layer) = unused.2.as_ref()?;
    lightmap.layers.get(*layer)
}
#[derive(Default)]
struct LightmapStats {
    /// Entities with at least one primitive sampling its atlas.
    bound: u32,
    unused: [UnusedLightmaps; LIGHTMAP_UNUSED.len()],
}
impl LightmapStats {
    fn reset(&mut self) {
        self.bound = 0;
        for (count, _, lightmap) in &mut self.unused {
            *count = 0;
            *lightmap = None;
        }
    }
    fn count(
        &mut self,
        reasons: UnusedLayers,
        id: &str,
        lightmap: Option<&Arc<crate::lightmap::MeshLightmap>>,
    ) {
        for (layer, (count, example, example_lightmap)) in reasons.into_iter().zip(&mut self.unused)
        {
            if let Some(layer) = layer {
                if *count == 0 {
                    example.clear();
                    example.push_str(id);
                    *example_lightmap = lightmap.map(|l| (l.clone(), layer));
                }
                *count += 1;
            }
        }
    }
    /// The first entity whose atlas could not be sampled (failed, over budget, then still
    /// loading): its reason, ID and layer. Strict headless captures refuse such a frame.
    fn unready(&self) -> Option<(&'static str, &str, &LightmapLayer)> {
        [FAILED, OVER_BUDGET, PENDING]
            .into_iter()
            .find_map(|reason| {
                let unused = &self.unused[reason];
                let layer = unused_layer(unused).filter(|_| unused.0 > 0)?;
                Some((LIGHTMAP_UNUSED[reason], unused.1.as_str(), layer))
            })
    }
}
/// Atlases to release, least recently used first, so `need` more texels fit beside the
/// resident `(path, texels, last used)` atlases other than `path`; never one used in `epoch`
/// (bound, or wanted by a primitive of this `prepare`).
/// None (nothing released) when even releasing all the others would not make room.
fn lightmap_evictions<'a>(
    resident: impl Iterator<Item = (&'a str, u64, u64)> + Clone,
    path: &str,
    need: u64,
    epoch: u64,
) -> Option<Vec<&'a str>> {
    use axiom_core::lightmap::MAX_LIGHTMAP_TEXELS;
    let others = resident.filter(|(p, ..)| *p != path);
    let (mut total, mut bound) = (0u64, 0u64);
    for (_, texels, used) in others.clone() {
        total += texels;
        bound += if used == epoch { texels } else { 0 };
    }
    // Checked before collecting: a rejected atlas is retried every frame without allocating.
    if bound + need > MAX_LIGHTMAP_TEXELS {
        return None;
    }
    if total + need <= MAX_LIGHTMAP_TEXELS {
        return Some(vec![]);
    }
    let mut others: Vec<_> = others.filter(|(.., used)| *used != epoch).collect();
    others.sort_by_key(|(.., used)| std::cmp::Reverse(epoch.wrapping_sub(*used)));
    let mut evict = vec![];
    for (p, texels, _) in others {
        if total + need <= MAX_LIGHTMAP_TEXELS {
            break;
        }
        total -= texels;
        evict.push(p);
    }
    (total + need <= MAX_LIGHTMAP_TEXELS).then_some(evict)
}
/// Why a primitive does not sample its entity's atlas: UV1 copied from UV0 does not address
/// the atlas rect; unlit and toon shading have no ambient term to replace.
/// The shader branch decides first: unlit and toon never sample, whatever UV1 holds.
fn lightmap_skip(pbr: &axiom_animation::PbrMaterial, toon_bands: f32) -> Option<usize> {
    if pbr.unlit {
        Some(UNLIT)
    } else if toon_bands > 0.5 {
        Some(TOON)
    } else if !pbr.has_uv1 {
        Some(MISSING_UV1)
    } else {
        None
    }
}
/// The `render.toon` bands of primitive `i` (0 = no toon look).
fn toon_bands(frame: &MeshFrame, i: usize) -> f32 {
    frame
        .style
        .as_ref()
        .and_then(|s| s.primitives.get(i))
        .map_or(0.0, |p| p.toon[0])
}
/// Why primitive `i` of `frame` does not sample the atlases of its entity. `reads`: whether a
/// custom material does.
fn skips_lightmap(
    frame: &MeshFrame,
    i: usize,
    pbr: &axiom_animation::PbrMaterial,
    reads: &dyn Fn(&str) -> bool,
) -> Option<usize> {
    match frame.material_for(i) {
        Some(id) if !reads(id) => Some(CUSTOM_MATERIAL),
        Some(_) => (!pbr.has_uv1).then_some(MISSING_UV1),
        None => lightmap_skip(pbr, toon_bands(frame, i)),
    }
}
/// Some drawn primitive of `frame` samples a bound atlas (asset materials map one-to-one to
/// the uploaded primitives).
fn samples_lightmap(frame: &MeshFrame, reads: &dyn Fn(&str) -> bool) -> bool {
    frame.asset.materials.iter().enumerate().any(|(i, m)| {
        m.index_count > 0
            && !axiom_animation::part_set(&frame.hidden, i)
            && skips_lightmap(frame, i, &m.pbr, reads).is_none()
    })
}
/// Result of binding an atlas for this `prepare`.
enum AtlasBind {
    /// `LightmapAtlas::id`.
    Bound(u64),
    /// Not decoded yet (the IBL image loader decodes it off-thread).
    Pending,
    /// The decode failed (`IblGpu::failed_paths` has the error); nothing stays uploaded.
    Failed,
    /// Larger than `MAX_LIGHTMAP_SIDE` per side or past `MAX_LIGHTMAP_TEXELS` with the atlases
    /// this `prepare` uses: not uploaded.
    OverBudget,
}
/// `prepare` calls an unused atlas stays uploaded (about 10 s at 60 fps), so meshes culled
/// for a moment do not re-upload it.
const LIGHTMAP_GRACE: u64 = 600;
/// Bind groups of combinations of atlases that stay without being used; past it only the used.
const SPARE_LIGHTMAP_GROUPS: usize = 64;
struct LightmapAtlas {
    /// Width, height and content hash of the uploaded decode (the pixels are not retained).
    source: (u32, u32, u64),
    /// One of its own for every upload, never 0.
    id: u64,
    view: wgpu::TextureView,
    used: u64,
    /// Image publish sequence when this decode was taken: a newer publish of the path (a hot
    /// reload) is requested even if the shared cache evicted it before this renderer saw it.
    token: u64,
    /// Epoch of the last `prepare` whose drawn primitives sample this atlas (marked before any
    /// atlas is bound, so a budget eviction never releases one needed later in the same frame).
    wanted: u64,
}
impl LightmapAtlases {
    fn new(device: &wgpu::Device) -> Self {
        let entry = |binding, ty| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty,
            count: None,
        };
        let atlas = wgpu::BindingType::Texture {
            sample_type: wgpu::TextureSampleType::Float { filterable: true },
            view_dimension: wgpu::TextureViewDimension::D2,
            multisampled: false,
        };
        let sampler = wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering);
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("lightmap atlases"),
            entries: &[
                entry(0, sampler),
                entry(1, atlas),
                entry(2, atlas),
                entry(3, atlas),
                entry(4, atlas),
            ],
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("lightmap sampler"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        // wgpu zero-initializes texture contents: a never-written 1x1 atlas is black.
        let black = device
            .create_texture(&lightmap_texture(1, 1))
            .create_view(&Default::default());
        let none = lightmap_bind(device, &layout, &sampler, [&black; MAX_LIGHTMAP_LAYERS]);
        Self {
            layout,
            sampler,
            black,
            none,
            atlases: BTreeMap::new(),
            lost: BTreeMap::new(),
            groups: BTreeMap::new(),
            last_id: 0,
            epoch: 0,
            stats: LightmapStats::default(),
        }
    }
    /// The layers of `lightmap` that show, on the GPU: their group and what goes into the uniform
    /// of the parts that sample them. None (the ambient light stays) while nothing shows because
    /// its atlas is not there; a light that was switched on and still loads only comes later, or
    /// a dark room would flash up in the ambient light. `unused` gets the layers that are missing.
    #[allow(clippy::too_many_arguments)]
    fn bind_layers(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        lightmap: &crate::lightmap::MeshLightmap,
        weights: &[LightmapWeight],
        frame_images: &BTreeMap<String, Arc<crate::ibl::EquirectImage>>,
        load: &mut dyn FnMut(&str) -> crate::ibl::AtlasLoad,
        unused: &mut UnusedLayers,
    ) -> Option<(wgpu::BindGroup, DrawLayers)> {
        let mut ids: AtlasIds = Default::default();
        let mut draw = DrawLayers::NONE;
        let (mut shown, mut keep_ambient) = (false, false);
        let layers = lightmap.layers.iter().take(MAX_LIGHTMAP_LAYERS);
        for (i, layer) in layers.enumerate() {
            if !layer.wanted(weights) {
                continue;
            }
            let bound = self.bind(device, queue, &layer.path, frame_images, load);
            let weight = layer.amount(weights);
            // One that only waits for its weight to rise is not missed.
            if weight.value <= 0.0 {
                continue;
            }
            let reason = match bound {
                AtlasBind::Bound(id) => {
                    ids[i] = id;
                    draw.scale_offset[i] = layer.scale_offset;
                    draw.amount[i] = weight.value * layer.intensity;
                    shown = true;
                    continue;
                }
                AtlasBind::Pending => PENDING,
                AtlasBind::Failed => FAILED,
                AtlasBind::OverBudget => OVER_BUDGET,
            };
            unused[reason].get_or_insert(i);
            let since_the_start = weight.settled > 0.0 && weight.changes == 0;
            keep_ambient |= reason != PENDING || since_the_start;
        }
        if keep_ambient && !shown {
            return None;
        }
        draw.baked = 1.0 + lightmap.ambient(weights);
        Some((self.group(device, ids), draw))
    }
    fn group(&mut self, device: &wgpu::Device, ids: AtlasIds) -> wgpu::BindGroup {
        if ids == AtlasIds::default() {
            return self.none.clone();
        }
        if let Some((group, used)) = self.groups.get_mut(&ids) {
            *used = self.epoch;
            return group.clone();
        }
        let views = ids.map(|id| {
            let atlas = self.atlases.values().find(|a| a.id == id);
            atlas.map_or(&self.black, |a| &a.view)
        });
        let group = lightmap_bind(device, &self.layout, &self.sampler, views);
        self.groups.insert(ids, (group.clone(), self.epoch));
        group
    }
    /// Releases what has not been used for a while, and the groups that hold on to a texture
    /// that is no longer an atlas.
    fn prune(&mut self) {
        let epoch = self.epoch;
        self.atlases
            .retain(|_, a| epoch.wrapping_sub(a.used) < LIGHTMAP_GRACE);
        self.lost
            .retain(|_, last| epoch.wrapping_sub(*last) < LIGHTMAP_GRACE);
        // Atlases replaced by edits within the grace period: keep the most recently used.
        while self.atlases.len() > axiom_core::lightmap::MAX_LIGHTMAPS {
            let Some(oldest) = (self.atlases.iter())
                .filter(|(_, a)| a.used != epoch)
                .max_by_key(|(_, a)| epoch.wrapping_sub(a.used))
                .map(|(path, _)| path.clone())
            else {
                break;
            };
            self.atlases.remove(&oldest);
        }
        let atlases = &self.atlases;
        let grace = if self.groups.len() > SPARE_LIGHTMAP_GROUPS {
            1
        } else {
            LIGHTMAP_GRACE
        };
        self.groups.retain(|ids, (_, used)| {
            epoch.wrapping_sub(*used) < grace
                && ids
                    .iter()
                    .all(|id| *id == 0 || atlases.values().any(|a| a.id == *id))
        });
    }
    /// What a probe sees of the atlas of `path`: none while it loads. One that cannot be shown
    /// counts as something else, because the ambient light comes back for it.
    fn content(&self, path: &str) -> Option<(u32, u32, u64)> {
        let atlas = self.atlases.get(path).map(|atlas| atlas.source);
        atlas.or_else(|| self.lost.contains_key(path).then_some((0, 0, 0)))
    }
    /// [`Self::upload`], and remembers whether it cannot be shown.
    fn bind(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        path: &str,
        frame_images: &BTreeMap<String, Arc<crate::ibl::EquirectImage>>,
        load: &mut dyn FnMut(&str) -> crate::ibl::AtlasLoad,
    ) -> AtlasBind {
        let bound = self.upload(device, queue, path, frame_images, load);
        if matches!(bound, AtlasBind::Bound(_) | AtlasBind::Pending) {
            self.lost.remove(path);
        } else if let Some(last) = self.lost.get_mut(path) {
            *last = self.epoch;
        } else {
            self.lost.insert(path.to_owned(), self.epoch);
        }
        bound
    }
    /// The atlas of `path`: uploads the decode when it differs from the uploaded one.
    /// `frame_images` (a strict capture's revalidated decodes) come first. Otherwise an atlas
    /// not uploaded yet is requested from `load`, and an uploaded one is only compared with the
    /// shared image cache (hot reload publishes there): an eviction keeps it without decoding
    /// again, a failed reload requests it, and a failed decode releases it.
    fn upload(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        path: &str,
        frame_images: &BTreeMap<String, Arc<crate::ibl::EquirectImage>>,
        load: &mut dyn FnMut(&str) -> crate::ibl::AtlasLoad,
    ) -> AtlasBind {
        use crate::ibl::AtlasLoad;
        use axiom_core::lightmap::MAX_LIGHTMAP_SIDE;
        // Many meshes share an atlas: it is looked at once per `prepare`.
        if let Some(atlas) = self.atlases.get(path).filter(|a| a.used == self.epoch) {
            return AtlasBind::Bound(atlas.id);
        }
        // Taken before the lookup: a publish racing it stays newer than the recorded token.
        let token = crate::ibl::publish_token();
        let cached = match frame_images.get(path) {
            Some(image) => Some(image.clone()),
            None => crate::ibl::try_cached_equirectangular(path),
        };
        let image = match cached {
            Some(image) => Some(image),
            None if self.atlases.get(path).is_some_and(|a| {
                !crate::ibl::published_since(path, a.token)
                    && !crate::ibl::env_path_needs_recovery(std::path::Path::new(path))
            }) =>
            {
                None
            }
            None => match load(path) {
                AtlasLoad::Ready(image) => Some(image),
                AtlasLoad::Pending => None,
                AtlasLoad::Failed => {
                    self.atlases.remove(path);
                    return AtlasBind::Failed;
                }
            },
        };
        if let Some(image) = image {
            let source = (image.width, image.height, image.bytes_hash);
            if let Some(atlas) = self.atlases.get_mut(path) {
                atlas.token = token;
            }
            if self.atlases.get(path).is_none_or(|a| a.source != source) {
                // Commit checks the budget; this guards images replaced on disk afterwards.
                if image.width > MAX_LIGHTMAP_SIDE || image.height > MAX_LIGHTMAP_SIDE {
                    // The stale upload would otherwise stay `wanted` and hold budget.
                    self.atlases.remove(path);
                    return AtlasBind::OverBudget;
                }
                let need = u64::from(image.width) * u64::from(image.height);
                let epoch = self.epoch;
                let resident = self.atlases.iter().map(move |(p, a)| {
                    (
                        p.as_str(),
                        u64::from(a.source.0) * u64::from(a.source.1),
                        if a.wanted == epoch { epoch } else { a.used },
                    )
                });
                let Some(evict) = lightmap_evictions(resident, path, need, self.epoch) else {
                    self.atlases.remove(path);
                    return AtlasBind::OverBudget;
                };
                let evict: Vec<String> = evict.into_iter().map(str::to_owned).collect();
                for p in &evict {
                    self.atlases.remove(p);
                }
                let view =
                    upload_lightmap(device, queue, image.width, image.height, &image.rgba16f);
                self.last_id += 1;
                self.atlases.insert(
                    path.to_string(),
                    LightmapAtlas {
                        source,
                        id: self.last_id,
                        view,
                        used: self.epoch,
                        token,
                        wanted: self.epoch,
                    },
                );
            }
        }
        let Some(atlas) = self.atlases.get_mut(path) else {
            return AtlasBind::Pending;
        };
        atlas.used = self.epoch;
        AtlasBind::Bound(atlas.id)
    }
}
fn upload_lightmap(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    width: u32,
    height: u32,
    rgba16f: &[u16],
) -> wgpu::TextureView {
    let mut texels = vec![0; rgba16f.len() / 4];
    // 4M texels on one thread would hold up the frame.
    let share = (width as usize * 128).max(texels.len() / 4 + 1);
    std::thread::scope(|scope| {
        let mut parts = rgba16f.chunks(share * 4).zip(texels.chunks_mut(share));
        let first = parts.next();
        for (from, to) in parts {
            scope.spawn(move || axiom_texture::pack_light(from, to));
        }
        if let Some((from, to)) = first {
            axiom_texture::pack_light(from, to);
        }
    });
    let descriptor = lightmap_texture(width, height);
    let texture = device.create_texture(&descriptor);
    queue.write_texture(
        wgpu::TexelCopyTextureInfo {
            texture: &texture,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        bytemuck::cast_slice(&texels),
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(width * LIGHTMAP_TEXEL_BYTES),
            rows_per_image: Some(height),
        },
        descriptor.size,
    );
    texture.create_view(&Default::default())
}
/// Of `Rgb9e5Ufloat`.
const LIGHTMAP_TEXEL_BYTES: u32 = 4;
fn lightmap_texture(width: u32, height: u32) -> wgpu::TextureDescriptor<'static> {
    wgpu::TextureDescriptor {
        label: Some("lightmap atlas"),
        size: wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgb9e5Ufloat,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    }
}
fn lightmap_bind(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    sampler: &wgpu::Sampler,
    [a, b, c, d]: [&wgpu::TextureView; MAX_LIGHTMAP_LAYERS],
) -> wgpu::BindGroup {
    let entry = |binding, resource| wgpu::BindGroupEntry { binding, resource };
    let atlas = |binding, view| entry(binding, wgpu::BindingResource::TextureView(view));
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("lightmap atlases"),
        layout,
        entries: &[
            entry(0, wgpu::BindingResource::Sampler(sampler)),
            atlas(1, a),
            atlas(2, b),
            atlas(3, c),
            atlas(4, d),
        ],
    })
}
/// Which shadows [`MeshRenderer::draw_shadow`] draws.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Casts {
    /// Those in a map of the sun ([`crate::sun_levels`]).
    Sun(u8),
    /// Those in the maps of the local lights: all that are in any map of the frame.
    Lamps,
    /// Those a probe capture may show, also what the maps of the frame leave out.
    Probe,
}
/// Sorts by what draws together ([`MeshRenderer::sort_casters`]).
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Caster {
    for_whom: DrawnBy,
    /// The first and the last map of the sun it is in.
    levels: (u8, u8),
    geometry: usize,
    active: u32,
}
/// A mesh in the view of a camera. Those that follow each other with the same `alike` and
/// `from` are one draw.
#[derive(Clone, Copy)]
struct Near {
    /// The squared distance of the nearest mesh of that draw.
    from: f32,
    alike: u32,
    distance: f32,
    active: u32,
}
/// Meshes that look alike are one draw up to this many times as far away as the nearest of them,
/// and always up to so many meters: farther ones would be shaded before what hides them.
const TOGETHER: f32 = 2.0;
/// Of the uniforms of the first part of a mesh: equal for meshes that look alike.
fn look(geometry: usize, hidden: &axiom_animation::PartMask, uniforms: &[u8]) -> u64 {
    let part = &uniforms[..uniforms.len().min(std::mem::size_of::<Draw>())];
    let part = part.as_chunks::<8>().0.iter();
    let words = part.map(|w| u64::from_ne_bytes(*w));
    let words = words.chain(hidden.iter().copied());
    words.fold(geometry as u64, |hash, word| {
        (hash.rotate_left(5) ^ word).wrapping_mul(0x517c_c1b7_2722_0a95)
    })
}
struct ActiveMesh {
    key: String,
    /// The address of its vertices: meshes that share them have the same.
    geometry: usize,
    first: usize,
    /// The first mesh with the same uniforms, textures and geometry (itself without one). Only
    /// their places differ.
    alike: u32,
    material: Option<String>,
    material_slots: Option<std::sync::Arc<axiom_core::MaterialSlots>>,
    /// Primitives not drawn (`MeshFrame::hidden`).
    hidden: axiom_animation::PartMask,
    /// The style when some primitive has a `render.outline` width.
    outline: Option<std::sync::Arc<crate::mesh_style::MeshStyle>>,
    /// False disables shadow casting for this mesh (`render.static_mesh.cast_shadow = false`).
    cast_shadow: bool,
    /// False: no picture has it, only shadow maps ([`MeshFrame::shown`]).
    shown: bool,
    drawn_by: DrawnBy,
    /// World model transform of this mesh (used to transform per-primitive centers for capture sort).
    model: glam::Mat4,
    normal: glam::Mat3,
    /// The box around its vertices in model space.
    bounds: (glam::Vec3, glam::Vec3),
    /// The bound `render.lightmap` atlases (else the black default group).
    lightmap: Option<wgpu::BindGroup>,
    /// `MeshFrame::pass_bounds`, and by it: whether the cameras and the frame's shadow maps
    /// need the mesh. Probe captures draw it anyway.
    pass_bounds: Option<(glam::Vec3, glam::Vec3)>,
    in_view: bool,
    in_shadow_map: bool,
}

impl ActiveMesh {
    /// A camera can show it.
    fn for_cameras(&self) -> bool {
        self.shown && self.drawn_by != DrawnBy::Probes
    }
    /// A probe capture shows it.
    fn captured(&self) -> bool {
        self.shown && self.drawn_by != DrawnBy::Cameras
    }
    fn place(&self) -> Place {
        Place {
            model: self.model.to_cols_array_2d(),
            normal: self.normal.to_cols_array_2d(),
        }
    }
    /// The same parts of the same buffers cast a shadow.
    fn casts_like(&self, other: &Self) -> bool {
        self.geometry == other.geometry
            && self.key == other.key
            && self.hidden == other.hidden
            && self.material == other.material
            && self.material_slots == other.material_slots
    }
    /// Where the uniforms of the shown part `i` are.
    fn slot(&self, i: usize) -> u32 {
        let hidden = axiom_animation::parts_set_before(&self.hidden, i);
        ((self.first + i - hidden) * DRAW_STRIDE) as u32
    }
    fn material_for(&self, m: &Material, index: usize) -> Option<&str> {
        crate::presentation::mesh_material(
            self.material.as_deref(),
            self.material_slots.as_deref(),
            m.name.as_deref(),
            index,
        )
    }
}
/// How many draw slots `frames` take, see [`ActiveMesh::slot`].
fn shown_parts(frames: &[MeshFrame]) -> usize {
    let drawn = frames
        .iter()
        .filter(|f| !f.vertices.is_empty() && !f.asset.indices.is_empty());
    drawn
        .map(|f| {
            let parts = f.asset.materials.len();
            parts - axiom_animation::parts_set_before(&f.hidden, parts)
        })
        .sum()
}
/// The box around the vertices a part uses; empty at the origin without any.
fn part_bounds(
    asset: &axiom_animation::Asset,
    vertices: &[axiom_animation::SkinnedVertex],
    range: std::ops::Range<u32>,
) -> (glam::Vec3, glam::Vec3) {
    let used = asset.indices.get(range.start as usize..range.end as usize);
    let used = used.unwrap_or_default().iter();
    used.filter_map(|i| Some(vertices.get(*i as usize)?.position))
        .map(|p| (p, p))
        .reduce(|(low, high), (p, _)| (low.min(p), high.max(p)))
        .unwrap_or_default()
}
/// The index ranges of `parts` with those that follow each other as one.
fn joined(
    parts: impl Iterator<Item = std::ops::Range<u32>>,
) -> impl Iterator<Item = std::ops::Range<u32>> {
    let mut parts = parts.filter(|range| !range.is_empty()).peekable();
    std::iter::from_fn(move || {
        let mut range = parts.next()?;
        while let Some(next) = parts.next_if(|next| next.start == range.end) {
            range.end = next.end;
        }
        Some(range)
    })
}
/// From `eye` to the world box around `bounds` in `model` space; 0 inside it.
pub(crate) fn distance_squared(
    eye: glam::Vec3,
    model: &glam::Mat4,
    (low, high): (glam::Vec3, glam::Vec3),
) -> f32 {
    let center = model.transform_point3((low + high) * 0.5);
    let half = (high - low) * 0.5;
    let half = model.x_axis.truncate().abs() * half.x
        + model.y_axis.truncate().abs() * half.y
        + model.z_axis.truncate().abs() * half.z;
    ((eye - center).abs() - half)
        .max(glam::Vec3::ZERO)
        .length_squared()
}
impl MeshRenderer {
    pub fn layouts(&self) -> [&wgpu::BindGroupLayout; 3] {
        [
            &self.camera_layout,
            &self.material_layout,
            &self.lightmaps.layout,
        ]
    }
    /// Rebuilds the camera group after the local shadow maps or IBL cubemaps were allocated.
    pub(crate) fn rebind_camera(
        &mut self,
        device: &wgpu::Device,
        globals: &wgpu::Buffer,
        shadow: &wgpu::TextureView,
        shadow_sampler: &wgpu::Sampler,
        local: &crate::shadow_local::LocalShadowGpu,
        ibl: &crate::ibl::IblGpu,
    ) {
        self.camera = camera_bind(
            device,
            &self.camera_layout,
            globals,
            shadow,
            shadow_sampler,
            local,
            ibl,
        );
    }
    /// `shadow` / `shadow_sampler`: the sun shadow map the meshes sample (bindings 1 and 2 of
    /// the camera group, like the cube pipeline) and cast into (`draw_shadow`).
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        format: wgpu::TextureFormat,
        globals: &wgpu::Buffer,
        shadow: &wgpu::TextureView,
        shadow_sampler: &wgpu::Sampler,
        local: &crate::shadow_local::LocalShadowGpu,
        ibl: &crate::ibl::IblGpu,
    ) -> Self {
        let [local3, local4, local5] = crate::shadow_local::LocalShadowGpu::layout_entries();
        let [ibl6, ibl7, ibl8, ibl9, ibl10] = crate::ibl::IblGpu::layout_entries();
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
        let camera_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("triangle camera"),
            entries: &[
                uniform_entry,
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
        });
        let globals_binding = || {
            wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                buffer: globals,
                offset: 0,
                size: std::num::NonZeroU64::new(crate::render::GLOBALS_SIZE),
            })
        };
        let camera = camera_bind(
            device,
            &camera_layout,
            globals,
            shadow,
            shadow_sampler,
            local,
            ibl,
        );
        // The depth pass writes the shadow map, so its camera group must not also bind it.
        let shadow_camera_layout =
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("triangle shadow camera"),
                entries: &[uniform_entry],
            });
        let shadow_camera = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("triangle shadow camera"),
            layout: &shadow_camera_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: globals_binding(),
            }],
        });
        let material_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("triangle material"),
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
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 3,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 4,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 5,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 6,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 7,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 8,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
            ],
        });
        let lightmaps = LightmapAtlases::new(device);
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("textured triangles"),
            bind_group_layouts: &[&camera_layout, &material_layout, &lightmaps.layout],
            push_constant_ranges: &[],
        });
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("triangle shader"),
            source: wgpu::ShaderSource::Wgsl(crate::lighting::MESH_WGSL.into()),
        });
        let (pipelines, outline_pipeline) = color_pipelines(device, &layout, &shader, format);
        let shadow_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("triangle shadow"),
            bind_group_layouts: &[&shadow_camera_layout],
            push_constant_ranges: &[],
        });
        // Same depth bias as the cube shadow pipeline; no culling so open / double-sided
        // imported meshes still cast.
        let shadow_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("triangle shadow pipeline"),
            layout: Some(&shadow_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_mesh_shadow"),
                compilation_options: Default::default(),
                buffers: &[mesh_vertex_layout(), transform_layout()],
            },
            fragment: None,
            primitive: Default::default(),
            depth_stencil: Some(wgpu::DepthStencilState {
                format: wgpu::TextureFormat::Depth32Float,
                depth_write_enabled: true,
                depth_compare: wgpu::CompareFunction::Less,
                stencil: Default::default(),
                bias: wgpu::DepthBiasState {
                    constant: 2,
                    slope_scale: 2.0,
                    clamp: 0.0,
                },
            }),
            multisample: Default::default(),
            multiview: None,
            cache: None,
        });
        let decal_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("decal sampler"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let draws = draw_buffer(device, FIRST_DRAWS);
        let transforms = transform_buffer(device, FIRST_TRANSFORMS);
        Self {
            camera,
            camera_layout,
            shadow_camera,
            shadow_pipeline,
            material_layout,
            draws,
            pipelines,
            outline_pipeline,
            color_layout: layout,
            shader,
            hdr: None,
            use_hdr: false,
            format,
            wireframe_ldr: None,
            wireframe_hdr: None,
            decal_sampler,
            meshes: BTreeMap::new(),
            seen: BTreeSet::new(),
            turn: 0,
            spare_bytes: SPARE_BYTES,
            textures: MeshTextures::new(device, queue),
            active: vec![],
            places: place_buffer(device, FIRST_TRANSFORMS),
            looks: Default::default(),
            casters: vec![],
            casting: 0,
            for_cameras: 0,
            transforms,
            near_first: vec![],
            shown: 0,
            fading: vec![],
            lightmaps,
        }
    }
    /// The entities that the next [`Self::prepare`] marks as fading close to a view.
    pub(crate) fn fade(&mut self, fades: &[crate::presentation::NearFade]) {
        self.fading.clear();
        let fades = fades.iter().map(|f| (f.meshes.clone(), f.held.clone()));
        self.fading.extend(fades);
    }
    /// Ensures the surface-format (LDR) wireframe pipeline is built. Never builds HDR wireframe
    /// inline: `wireframe_hdr` is built off-thread by `PostBuild` alongside `hdr_mesh`.
    pub fn ensure_wireframe_ldr(&mut self, device: &wgpu::Device) {
        if self.wireframe_ldr.is_none() {
            self.wireframe_ldr = Some(wireframe_pipeline(
                device,
                &self.color_layout,
                &self.shader,
                self.format,
            ));
        }
    }
    /// Draws into the HDR target (`on`) once its pipeline variants are installed
    /// (`install_hdr`); until then, and with `on` false, the surface-format pipelines.
    pub fn set_hdr(&mut self, on: bool) {
        self.use_hdr = on;
    }
    /// Layout, shader module, and wireframe capability for `PostBuild` off-thread HDR creation.
    pub(crate) fn hdr_inputs(
        &self,
        polygon_mode_line: bool,
    ) -> (wgpu::PipelineLayout, wgpu::ShaderModule, bool) {
        (
            self.color_layout.clone(),
            self.shader.clone(),
            polygon_mode_line,
        )
    }
    pub(crate) fn install_hdr(
        &mut self,
        pipelines: (Vec<wgpu::RenderPipeline>, wgpu::RenderPipeline),
        wireframe_hdr: Option<wgpu::RenderPipeline>,
    ) {
        self.hdr = Some(pipelines);
        if let Some(w) = wireframe_hdr {
            if self.wireframe_hdr.is_none() {
                self.wireframe_hdr = Some(w);
            } else {
                crate::jobs::drop_off_thread(w);
            }
        }
    }
    pub(crate) fn has_hdr(&self) -> bool {
        self.hdr.is_some()
    }
    /// `observe` -> `metrics.lightmaps` (None when no atlas is uploaded and no entity of the
    /// last `prepare` had a lightmap). `unused` counts entities by reason, with the example's
    /// map ID and, for `failed`, the decode error from `failures` (`IblGpu::failed_paths`).
    pub fn lightmap_observation(
        &self,
        failures: &BTreeMap<String, String>,
    ) -> Option<serde_json::Value> {
        let lm = &self.lightmaps;
        let unused = LIGHTMAP_UNUSED
            .iter()
            .zip(&lm.stats.unused)
            .filter(|(_, (count, ..))| *count > 0)
            .map(|(reason, unused)| {
                let mut entry = serde_json::json!({"entities":unused.0,"example":unused.1});
                if let Some(layer) = unused_layer(unused) {
                    entry["map"] = layer.map.clone().into();
                    if let Some(error) = failures.get(&layer.path) {
                        entry["error"] = error.clone().into();
                    }
                }
                ((*reason).to_string(), entry)
            })
            .collect::<serde_json::Map<_, _>>();
        if lm.atlases.is_empty() && lm.stats.bound == 0 && unused.is_empty() {
            return None;
        }
        let texels: u64 = lm
            .atlases
            .values()
            .map(|a| u64::from(a.source.0) * u64::from(a.source.1))
            .sum();
        Some(serde_json::json!({
            "atlases": lm.atlases.len(),
            "texels": texels,
            "gpu_bytes": texels * u64::from(LIGHTMAP_TEXEL_BYTES),
            "budget_texels": axiom_core::lightmap::MAX_LIGHTMAP_TEXELS,
            "bound_entities": lm.stats.bound,
            "unused": unused,
        }))
    }
    pub(crate) fn lightmaps_pending(&self) -> bool {
        self.lightmaps.stats.unused[PENDING].0 > 0
    }
    /// `(width, height, bytes hash)` of the uploaded atlas of `path`; zeros for one that cannot be
    /// shown, none for one that is still loading.
    pub fn lightmap_content(&self, path: &str) -> Option<(u32, u32, u64)> {
        self.lightmaps.content(path)
    }
    /// An entity of the last `prepare` whose atlas failed, was over budget or was still
    /// loading: `(reason, entity ID, layer)`.
    pub fn lightmap_unready(&self) -> Option<(&'static str, &str, &LightmapLayer)> {
        self.lightmaps.stats.unready()
    }
    fn lightmap_group<'a>(&'a self, active: &'a ActiveMesh) -> &'a wgpu::BindGroup {
        active.lightmap.as_ref().unwrap_or(&self.lightmaps.none)
    }
    /// The lit pipelines and the outline pipeline of the current colour target.
    fn color(&self) -> (&[wgpu::RenderPipeline], &wgpu::RenderPipeline) {
        match &self.hdr {
            Some((pipelines, outline)) if self.use_hdr => (pipelines, outline),
            _ => (&self.pipelines, &self.outline_pipeline),
        }
    }
    /// `lightmaps`: `RenderFrame::lightmaps`. `authored_lighting`: the world authors lighting, the
    /// only look that samples lightmaps.
    /// `frame_images`: atlas decodes this frame must use (a strict capture's revalidated
    /// images); `load_atlas` decodes an atlas that is not uploaded (`IblGpu::request_atlas`).
    #[allow(clippy::too_many_arguments)]
    pub fn prepare(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        frames: &[MeshFrame],
        lightmaps: &FrameLightmaps,
        authored_lighting: bool,
        frame_images: &BTreeMap<String, Arc<crate::ibl::EquirectImage>>,
        load_atlas: &mut dyn FnMut(&str) -> crate::ibl::AtlasLoad,
        reads_lightmap: &dyn Fn(&str) -> bool,
    ) -> Result<()> {
        let weights = lightmaps.weights.as_slice();
        self.looks.clear();
        let mut active: Vec<ActiveMesh> = vec![];
        let mut keep = BTreeSet::new();
        let mut uniforms = vec![];
        let mut draw_index = 0;
        // The materials bind the buffer, so with a larger one they are made again. The old ones
        // keep their textures alive meanwhile; the geometry stays.
        let mut replaced = BTreeMap::new();
        let needed = shown_parts(frames);
        ensure!(
            needed <= MAX_DRAWS,
            "{needed} mesh parts are shown; the limit is {MAX_DRAWS}"
        );
        if (needed * DRAW_STRIDE) as u64 > self.draws.size() {
            self.draws = draw_buffer(device, needed.next_power_of_two());
            replaced = std::mem::take(&mut self.meshes);
        }
        self.textures.poll(device, queue);
        // Materials that change over to compressed textures in this frame.
        let mut changes = MATERIAL_CHANGES;
        self.lightmaps.epoch = self.lightmaps.epoch.wrapping_add(1);
        self.lightmaps.stats.reset();
        if authored_lighting {
            let epoch = self.lightmaps.epoch;
            for frame in frames {
                let Some(lm) = frame.lightmap.as_deref() else {
                    continue;
                };
                if !samples_lightmap(frame, reads_lightmap) {
                    continue;
                }
                for layer in lm.layers.iter().filter(|l| l.wanted(weights)) {
                    if let Some(atlas) = self.lightmaps.atlases.get_mut(&layer.path) {
                        atlas.wanted = epoch;
                    }
                }
            }
        }
        // Also while no mesh in view shows them, or no light is authored for the frame.
        for path in lightmaps.kept.iter() {
            if let Some(atlas) = self.lightmaps.atlases.get_mut(path) {
                atlas.wanted = self.lightmaps.epoch;
            }
        }
        for path in lightmaps.kept.iter() {
            self.lightmaps
                .bind(device, queue, path, frame_images, load_atlas);
        }
        for frame in frames {
            if frame.vertices.is_empty() || frame.asset.indices.is_empty() {
                continue;
            }
            ensure!(
                frame.vertices.len() == frame.asset.vertices.len()
                    || (frame.static_geometry && frame.asset.vertices.is_empty()),
                "mesh snapshot vertex mismatch"
            );
            let decal = frame.style.as_ref().and_then(|s| s.decal.as_ref());
            let image = decal.map(|d| d.image.clone());
            // Repeated immutable static meshes without a per-entity decal share ONE GPU buffer
            // and texture/bind-group set keyed by asset key instead of duplicating per entity.
            let key = if frame.static_geometry && image.is_none() {
                format!("{SHARED}{}", frame.asset.key)
            } else {
                format!("{}:{}", frame.id, frame.asset.key)
            };
            keep.insert(key.clone());
            if self.meshes.get(&key).is_some_and(|m| {
                m.decal.as_ref().map(std::sync::Arc::as_ptr)
                    != image.as_ref().map(std::sync::Arc::as_ptr)
            }) {
                // The entity's decal image changed (edit or file reload): rebind its materials.
                self.meshes.remove(&key);
            }
            let mut old = replaced.remove(&key);
            if old.is_none() && self.textures.replacing() && changes > 0 {
                let outdated = |m: &Mesh| m.textures.iter().any(|t| t.outdated());
                if self.meshes.get(&key).is_some_and(outdated) {
                    // As with a larger buffer: other bindings, the same geometry.
                    old = self.meshes.remove(&key);
                    changes = changes.saturating_sub(frame.asset.materials.len());
                }
            }
            let mesh = self.meshes.entry(key.clone()).or_insert_with(|| {
                let asset = &frame.asset;
                let mut textures = vec![];
                let overlay = image.as_ref().map(|i| {
                    let format = wgpu::TextureFormat::Rgba8UnormSrgb;
                    upload(device, queue, i.width, i.height, &i.rgba, format, 1).1
                });
                let shared = &mut self.textures;
                let materials = asset
                    .materials
                    .iter()
                    .enumerate()
                    .map(|(i, m)| {
                        let mut get = |index: Option<usize>, usage| {
                            let texture =
                                shared.get(device, queue, asset.textures.get(index?)?, usage);
                            if !textures.iter().any(|t| Arc::ptr_eq(t, &texture)) {
                                textures.push(texture.clone());
                            }
                            Some(texture)
                        };
                        let color = match m.alpha {
                            AlphaMode::Opaque => Use::Color,
                            AlphaMode::Mask(_) | AlphaMode::Blend => Use::Cutout,
                        };
                        let base = get(m.texture, color);
                        let normal = get(m.pbr.normal_texture, Use::Normal);
                        let mr = get(m.pbr.metallic_roughness_texture, Use::Linear);
                        let ao = get(m.pbr.occlusion_texture, Use::Linear);
                        let emissive = get(m.pbr.emissive_texture, Use::Color);
                        let or = |t: &Option<std::sync::Arc<Shared>>, none: &wgpu::TextureView| {
                            t.as_ref().map_or_else(|| none.clone(), |t| t.view.clone())
                        };
                        let texture = &or(&base, &shared.white);
                        let normal_tex = &or(&normal, &shared.flat_normal);
                        let mr_tex = &or(&mr, &shared.white_linear);
                        let ao_tex = &or(&ao, &shared.white_linear);
                        let emissive_tex = &or(&emissive, &shared.white);
                        let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
                            label: Some("mesh material"),
                            layout: &self.material_layout,
                            entries: &[
                                wgpu::BindGroupEntry {
                                    binding: 0,
                                    resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                                        buffer: &self.draws,
                                        offset: 0,
                                        size: std::num::NonZeroU64::new(
                                            std::mem::size_of::<Draw>() as u64,
                                        ),
                                    }),
                                },
                                wgpu::BindGroupEntry {
                                    binding: 1,
                                    resource: wgpu::BindingResource::TextureView(texture),
                                },
                                wgpu::BindGroupEntry {
                                    binding: 2,
                                    resource: wgpu::BindingResource::Sampler(&shared.sampler),
                                },
                                wgpu::BindGroupEntry {
                                    binding: 3,
                                    resource: wgpu::BindingResource::TextureView(
                                        overlay.as_ref().unwrap_or(&shared.white),
                                    ),
                                },
                                wgpu::BindGroupEntry {
                                    binding: 4,
                                    resource: wgpu::BindingResource::Sampler(&self.decal_sampler),
                                },
                                wgpu::BindGroupEntry {
                                    binding: 5,
                                    resource: wgpu::BindingResource::TextureView(normal_tex),
                                },
                                wgpu::BindGroupEntry {
                                    binding: 6,
                                    resource: wgpu::BindingResource::TextureView(mr_tex),
                                },
                                wgpu::BindGroupEntry {
                                    binding: 7,
                                    resource: wgpu::BindingResource::TextureView(ao_tex),
                                },
                                wgpu::BindGroupEntry {
                                    binding: 8,
                                    resource: wgpu::BindingResource::TextureView(emissive_tex),
                                },
                            ],
                        });
                        let end = m.first_index + m.index_count;
                        Material {
                            name: m.name.clone(),
                            bind,
                            range: m.first_index..end,
                            alpha: m.alpha,
                            double_sided: m.double_sided,
                            color: m.color,
                            pbr: m.pbr.clone(),
                            bounds: old.as_ref().map_or_else(
                                || part_bounds(asset, &frame.vertices, m.first_index..end),
                                |old| old.materials[i].bounds,
                            ),
                        }
                    })
                    .collect();
                if let Some(old) = old {
                    return Mesh {
                        materials,
                        textures,
                        decal: image,
                        ..old
                    };
                }
                let vertices = device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("deformed vertices"),
                    size: (frame.vertices.len() * std::mem::size_of::<Vertex>()) as u64,
                    usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                });
                let indices = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some("mesh indices"),
                    contents: bytemuck::cast_slice(&asset.indices),
                    usage: wgpu::BufferUsages::INDEX,
                });
                Mesh {
                    vertices,
                    uploaded: None,
                    indices,
                    materials,
                    textures,
                    bounds: Default::default(),
                    decal: image,
                    left: 0,
                }
            });
            if !mesh
                .uploaded
                .as_ref()
                .is_some_and(|last| std::sync::Arc::ptr_eq(last, &frame.vertices))
            {
                let mut low = glam::Vec3::INFINITY;
                let mut high = glam::Vec3::NEG_INFINITY;
                let vertices = frame
                    .vertices
                    .iter()
                    .map(|v| {
                        low = low.min(v.position);
                        high = high.max(v.position);
                        Vertex {
                            position: v.position.to_array(),
                            normal: v.normal.to_array(),
                            uv: v.uv.to_array(),
                            tangent: v.tangent,
                            uv1: v.uv1.to_array(),
                        }
                    })
                    .collect::<Vec<_>>();
                mesh.bounds = (low, high);
                queue.write_buffer(&mesh.vertices, 0, bytemuck::cast_slice(&vertices));
                // The parts of a skinned mesh move with its pose.
                if mesh.uploaded.is_some() && !frame.static_geometry {
                    for mat in &mut mesh.materials {
                        mat.bounds = part_bounds(&frame.asset, &frame.vertices, mat.range.clone());
                    }
                }
                mesh.uploaded = Some(frame.vertices.clone());
            }
            let mut unused: UnusedLayers = Default::default();
            // The legacy look and most custom surface materials do not sample the atlas group; an
            // atlas is bound only for a drawn primitive that samples it.
            let baked = match frame.lightmap.as_deref() {
                None => None,
                Some(_)
                    if frame.material_slots.is_none()
                        && (frame.material.as_deref()).is_some_and(|id| !reads_lightmap(id)) =>
                {
                    unused[CUSTOM_MATERIAL] = Some(0);
                    None
                }
                Some(_) if !authored_lighting => {
                    unused[LEGACY_LOOK] = Some(0);
                    None
                }
                Some(lm) => {
                    let mut eligible = false;
                    for (i, m) in mesh.materials.iter().enumerate() {
                        if m.range.is_empty() || axiom_animation::part_set(&frame.hidden, i) {
                            continue;
                        }
                        match skips_lightmap(frame, i, &m.pbr, reads_lightmap) {
                            Some(reason) => unused[reason] = Some(0),
                            None => eligible = true,
                        }
                    }
                    if !eligible {
                        None
                    } else {
                        self.lightmaps.bind_layers(
                            device,
                            queue,
                            lm,
                            weights,
                            frame_images,
                            load_atlas,
                            &mut unused,
                        )
                    }
                }
            };
            let (lightmap_bind, layers) = match baked {
                Some((bind, layers)) => (Some(bind), layers),
                None => (None, DrawLayers::NONE),
            };
            let mut sampled = false;
            let fades = (self.fading.iter())
                .any(|(meshes, held)| meshes.contains(&frame.id) || held.contains(&frame.id));
            let first = draw_index;
            let normal = frame.model.inverse().transpose();
            ensure!(normal.is_finite(), "singular mesh model transform");
            let normal = glam::Mat3::from_mat4(normal);
            let face =
                frame
                    .style
                    .as_ref()
                    .and_then(|s| s.face)
                    .map_or(glam::Vec3::ZERO, |(_, axis)| {
                        frame.style_space[0]
                            .transform_vector3(axis)
                            .try_normalize()
                            .unwrap_or(glam::Vec3::ZERO)
                    });
            let decal_rows = decal.map(|d| {
                crate::mesh_style::decal_rows(&d.mapping, frame.style_space[1])
                    .map(|r| r.to_array())
            });
            let mut outline = false;
            for (i, m) in mesh.materials.iter().enumerate() {
                // A hidden part takes no slot (`ActiveMesh::slot`).
                if axiom_animation::part_set(&frame.hidden, i) {
                    continue;
                }
                let [metallic, smooth] = crate::presentation::surface_params(frame.surface);
                let params = match m.alpha {
                    AlphaMode::Opaque => [0., 0., metallic, smooth],
                    AlphaMode::Mask(c) => [1., c, metallic, smooth],
                    AlphaMode::Blend => [2., 0., metallic, smooth],
                };
                let style = frame
                    .style
                    .as_ref()
                    .and_then(|s| s.primitives.get(i))
                    .copied()
                    .unwrap_or_default();
                outline |= style.outline != 0.0;
                let (decal_mode, decal_opacity, rows) = match (decal, decal_rows) {
                    (Some(d), Some(rows)) if style.decal => {
                        let projected = matches!(d.mapping, crate::mesh_style::Mapping::Project(_));
                        (d.blend + if projected { 4.0 } else { 0.0 }, d.opacity, rows)
                    }
                    _ => (0.0, 0.0, [[0.0; 4]; 3]),
                };
                let pbr = &m.pbr;
                let samples = lightmap_bind.is_some()
                    && !m.range.is_empty()
                    && skips_lightmap(frame, i, pbr, reads_lightmap).is_none();
                // A group without any atlas is not one: all its layers are at 0.
                sampled |= samples && lightmap_bind.as_ref() != Some(&self.lightmaps.none);
                let layers = if samples { layers } else { DrawLayers::NONE };
                let es = pbr.emissive_strength;
                let uv4 = |u: &axiom_animation::UvTransform| {
                    [u.offset[0], u.offset[1], u.scale[0], u.scale[1]]
                };
                let bits = ((pbr.uv_transform.tex_coord == 1) as u32)
                    | (((pbr.uv_normal.tex_coord == 1) as u32) << 1)
                    | (((pbr.uv_mr.tex_coord == 1) as u32) << 2)
                    | (((pbr.uv_ao.tex_coord == 1) as u32) << 3)
                    | (((pbr.uv_emissive.tex_coord == 1) as u32) << 4)
                    | (u32::from(fades) << 5);
                let draw = Draw {
                    color: m.color,
                    params,
                    toon: style.toon,
                    style: [
                        style.rim_power,
                        style.face_blend,
                        style.outline,
                        decal_opacity,
                    ],
                    face: [face.x, face.y, face.z, decal_mode],
                    decal: rows,
                    colors: style.colors,
                    emissive: [
                        pbr.emissive_factor[0] * es,
                        pbr.emissive_factor[1] * es,
                        pbr.emissive_factor[2] * es,
                        f32::from(pbr.unlit),
                    ],
                    pbr: [
                        pbr.metallic_factor,
                        pbr.roughness_factor,
                        pbr.normal_scale,
                        pbr.occlusion_strength,
                    ],
                    pbr_flags: [
                        f32::from(pbr.has_pbr_factors),
                        f32::from(pbr.normal_texture.is_some()),
                        f32::from(pbr.metallic_roughness_texture.is_some()),
                        f32::from(pbr.occlusion_texture.is_some()),
                    ],
                    uv_base: uv4(&pbr.uv_transform),
                    uv_normal: uv4(&pbr.uv_normal),
                    uv_mr: uv4(&pbr.uv_mr),
                    uv_ao: uv4(&pbr.uv_ao),
                    uv_emissive: uv4(&pbr.uv_emissive),
                    uv_rot0: [
                        pbr.uv_transform.rotation,
                        pbr.uv_normal.rotation,
                        pbr.uv_mr.rotation,
                        pbr.uv_ao.rotation,
                    ],
                    uv_rot1: [
                        pbr.uv_emissive.rotation,
                        bits as f32,
                        f32::from(pbr.emissive_texture.is_some()),
                        layers.baked,
                    ],
                    lightmap: layers.scale_offset,
                    lightmap_amount: layers.amount,
                };
                uniforms.resize((draw_index + 1) * DRAW_STRIDE, 0);
                let bytes = bytemuck::bytes_of(&draw);
                uniforms[draw_index * DRAW_STRIDE..draw_index * DRAW_STRIDE + bytes.len()]
                    .copy_from_slice(bytes);
                draw_index += 1;
            }
            self.lightmaps.stats.bound += u32::from(sampled);
            self.lightmaps
                .stats
                .count(unused, &frame.id, frame.lightmap.as_ref());
            let mut mesh = ActiveMesh {
                key,
                geometry: Arc::as_ptr(&frame.vertices) as usize,
                first,
                alike: active.len() as u32,
                material: frame.material.clone(),
                material_slots: frame.material_slots.clone(),
                hidden: frame.hidden,
                outline: frame.style.clone().filter(|_| outline),
                cast_shadow: frame.cast_shadow,
                shown: frame.shown,
                drawn_by: frame.drawn_by,
                model: frame.model,
                normal,
                bounds: mesh.bounds,
                lightmap: lightmap_bind,
                pass_bounds: frame.pass_bounds,
                in_view: frame.shown && frame.drawn_by != DrawnBy::Probes,
                in_shadow_map: frame.drawn_by != DrawnBy::Probes,
            };
            let of = |first: usize| first * DRAW_STRIDE;
            let own = &uniforms[of(first)..];
            if !own.is_empty() {
                let look = look(mesh.geometry, &mesh.hidden, own);
                let alike = *self.looks.entry(look).or_insert(mesh.alike);
                if let Some(other) = active.get(alike as usize) {
                    // Whatever a part shows is in its uniforms, its textures or its lightmaps.
                    if other.casts_like(&mesh)
                        && other.lightmap == mesh.lightmap
                        && uniforms[of(other.first)..].starts_with(own)
                    {
                        mesh.alike = alike;
                        mesh.first = other.first;
                        uniforms.truncate(of(first));
                        draw_index = first;
                    }
                }
            }
            active.push(mesh);
        }
        if !uniforms.is_empty() {
            queue.write_buffer(&self.draws, 0, &uniforms);
        }
        drop(replaced);
        self.textures.submit(queue);
        self.forget_unseen(keep);
        self.lightmaps.prune();
        self.active = active;
        Ok(())
    }
    /// Keeps the meshes of a frame, and of the others those that can come back soon: the shared
    /// ones that were there last, as many as `spare_bytes` hold.
    fn forget_unseen(&mut self, keep: BTreeSet<String>) {
        // Those that stay are as before until the frame changes, or a texture of theirs does. A
        // world that is gone is freed some time after that.
        let now = self.lightmaps.epoch.is_multiple_of(LOOK);
        if now {
            self.textures.prune();
        }
        let look = self.textures.replacing() || now;
        if keep == self.seen && !(look && self.meshes.len() > keep.len()) {
            return;
        }
        self.turn += 1;
        for key in self.seen.difference(&keep) {
            if let Some(mesh) = self.meshes.get_mut(key) {
                mesh.left = self.turn;
            }
        }
        self.seen = keep;
        let before = self.meshes.len();
        // With an old texture it would hold that beside the compressed one.
        let lasts = |key: &String, mesh: &Mesh| {
            key.starts_with(SHARED)
                && (mesh.uploaded.as_ref()).is_some_and(|v| Arc::strong_count(v) > 1)
                && !mesh.textures.iter().any(|t| t.outdated())
        };
        self.meshes
            .retain(|key, mesh| self.seen.contains(key) || lasts(key, mesh));
        let (shown, mut spare): (Vec<_>, Vec<_>) =
            (self.meshes.iter()).partition(|(key, _)| self.seen.contains(*key));
        spare.sort_by_key(|(_, mesh)| std::cmp::Reverse(mesh.left));
        // A texture counts once, and not when the frame has it too.
        let textures = shown.iter().flat_map(|(_, mesh)| &mesh.textures);
        let mut counted: BTreeSet<_> = textures.map(Arc::as_ptr).collect();
        let mut bytes = 0;
        let over = spare.iter().filter(|(_, mesh)| {
            bytes += mesh.vertices.size() + mesh.indices.size();
            for texture in &mesh.textures {
                if counted.insert(Arc::as_ptr(texture)) {
                    bytes += texture.bytes;
                }
            }
            bytes > self.spare_bytes
        });
        let over: Vec<String> = over.map(|(key, _)| (*key).clone()).collect();
        for key in &over {
            self.meshes.remove(key);
        }
        if self.meshes.len() < before {
            self.textures.prune();
        }
    }
    /// Models on the GPU that the last frame did not show.
    pub(crate) fn spare(&self) -> usize {
        self.meshes.len().saturating_sub(self.seen.len())
    }
    pub(crate) fn textures(&self) -> &MeshTextures {
        &self.textures
    }
    pub(crate) fn texture_jobs(&mut self) -> &mut crate::texture_jobs::TextureJobs {
        &mut self.textures.jobs
    }
    /// Textures that will still change over to compressed ones.
    pub(crate) fn textures_pending(&self) -> bool {
        self.textures.jobs.waiting() > 0 || self.textures.replacing()
    }
    /// Leaves the meshes with `pass_bounds` out of the passes that cannot show them. `passes` is
    /// only asked for when there are such meshes.
    pub(crate) fn cull(&mut self, passes: impl FnOnce() -> crate::probe_reach::MainPasses) {
        if self.active.iter().all(|a| a.pass_bounds.is_none()) {
            return;
        }
        let passes = passes();
        for active in &mut self.active {
            if let Some(bounds) = active.pass_bounds {
                active.in_view = active.for_cameras() && passes.show(bounds);
                active.in_shadow_map = active.drawn_by != DrawnBy::Probes && passes.shadow(bounds);
            }
        }
    }
    /// Sorts the meshes for [`Self::draw_shadow`], after [`Self::cull`]: those that share their
    /// geometry follow each other.
    pub(crate) fn sort_casters(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        sun: &crate::sun_levels::SunLevels,
    ) {
        const NO_LEVEL: (u8, u8) = (u8::MAX, u8::MAX);
        let levels = |a: &ActiveMesh| {
            if sun.maps().len() == 1 || !a.in_shadow_map {
                return (0, 0);
            }
            // No shadow pass moves vertices as a hook does: the box is that of the caster.
            let (low, high) = a.bounds;
            let item = crate::static_mesh::transform_aabb(a.model, low, high);
            sun.holding(item).unwrap_or(NO_LEVEL)
        };
        self.casters.clear();
        let casts =
            |a: &ActiveMesh| a.cast_shadow && (a.in_shadow_map || a.drawn_by != DrawnBy::Cameras);
        let casters = self.active.iter().zip(0..).filter(|(a, _)| casts(a));
        self.casters.extend(casters.map(|(a, active)| Caster {
            for_whom: if a.in_shadow_map {
                a.drawn_by
            } else {
                DrawnBy::Probes
            },
            levels: levels(a),
            geometry: a.geometry,
            active,
        }));
        self.casters.sort_unstable();
        // In the order of `DrawnBy`.
        self.for_cameras = self.casters.partition_point(|c| c.for_whom < DrawnBy::All);
        self.casting = self
            .casters
            .partition_point(|c| c.for_whom < DrawnBy::Probes);
        let needed = self.casters.len() * std::mem::size_of::<glam::Mat4>();
        let Some(size) = std::num::NonZeroU64::new(needed as u64) else {
            return;
        };
        if size.get() > self.transforms.size() {
            self.transforms = transform_buffer(device, self.casters.len().next_power_of_two());
        }
        if let Some(mut to) = queue.write_buffer_with(&self.transforms, 0, size) {
            for (to, caster) in to.as_chunks_mut::<64>().0.iter_mut().zip(&self.casters) {
                let model = self.active[caster.active as usize].model.to_cols_array();
                to.copy_from_slice(bytemuck::bytes_of(&model));
            }
        }
    }
    /// Sorts the meshes for [`Self::draw`], after [`Self::cull`]: what is near hides what is
    /// behind it before that is shaded. Those that look alike follow the nearest of them, as far
    /// as [`TOGETHER`] goes. Of surfaces at exactly the same depth the one drawn first stays.
    pub(crate) fn sort_near_first(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        eyes: impl Iterator<Item = glam::Vec3>,
    ) {
        self.near_first.clear();
        self.shown = 0;
        for eye in eyes {
            let start = self.near_first.len();
            for (active, i) in self.active.iter().zip(0..).filter(|(a, _)| a.in_view) {
                let distance = distance_squared(eye, &active.model, active.bounds);
                self.near_first.push(Near {
                    from: distance,
                    alike: active.alike,
                    distance,
                    active: i,
                });
            }
            self.shown = self.near_first.len() - start;
            let seen = &mut self.near_first[start..];
            let nearer = |a: &Near, b: &Near| {
                let nearer = a.distance.total_cmp(&b.distance);
                nearer.then(a.active.cmp(&b.active))
            };
            seen.sort_unstable_by(|a, b| a.alike.cmp(&b.alike).then_with(|| nearer(a, b)));
            for alike in seen.chunk_by_mut(|a, b| a.alike == b.alike) {
                let mut from = alike[0].distance;
                for near in alike {
                    if near.distance > from.max(1.0) * TOGETHER * TOGETHER {
                        from = near.distance;
                    }
                    near.from = from;
                }
            }
            seen.sort_unstable_by(|a, b| {
                let first = a.from.total_cmp(&b.from).then(a.alike.cmp(&b.alike));
                first.then_with(|| nearer(a, b))
            });
        }
        self.place(device, queue);
    }
    fn place(&mut self, device: &wgpu::Device, queue: &wgpu::Queue) {
        let count = self.active.len() + self.near_first.len();
        let size = (count * std::mem::size_of::<Place>()) as u64;
        let Some(size) = std::num::NonZeroU64::new(size) else {
            return;
        };
        if size.get() > self.places.size() {
            self.places = place_buffer(device, count.next_power_of_two());
        }
        let near_first = self.near_first.iter();
        let near_first = near_first.map(|near| &self.active[near.active as usize]);
        if let Some(mut to) = queue.write_buffer_with(&self.places, 0, size) {
            let to = to.as_chunks_mut::<{ std::mem::size_of::<Place>() }>().0;
            for (to, active) in to.iter_mut().zip(self.active.iter().chain(near_first)) {
                to.copy_from_slice(bytemuck::bytes_of(&active.place()));
            }
        }
    }
    /// The opaque parts, nearest meshes first ([`Self::sort_near_first`]), then their outlines.
    pub fn draw(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        camera: u32,
        shaders: &crate::shader_gpu::ShaderGpu,
        wireframe: bool,
    ) -> (u32, u64) {
        let (mut calls, mut triangles) = (0, 0);
        if self.active.is_empty() {
            return (calls, triangles);
        }
        pass.set_bind_group(0, &self.camera, &[camera * crate::render::GLOBALS_STRIDE]);
        let run = camera as usize * self.shown..(camera as usize + 1) * self.shown;
        pass.set_vertex_buffer(1, self.places.slice(..));
        let mut instances = 0..(self.active.len() + run.start) as u32;
        let near_first = self.near_first.get(run).unwrap_or_default();
        let together = |a: &Near, b: &Near| a.alike == b.alike && a.from == b.from;
        for alike in near_first.chunk_by(together) {
            instances = instances.end..instances.end + alike.len() as u32;
            let active = &self.active[alike[0].active as usize];
            let mesh = &self.meshes[&active.key];
            pass.set_vertex_buffer(0, mesh.vertices.slice(..));
            pass.set_index_buffer(mesh.indices.slice(..), wgpu::IndexFormat::Uint32);
            for (i, m) in mesh.materials.iter().enumerate() {
                let surface = active
                    .material_for(m, i)
                    .and_then(|id| shaders.materials.get(id));
                if blends(surface.map(|s| s.alpha), m.alpha)
                    || m.range.is_empty()
                    || axiom_animation::part_set(&active.hidden, i)
                {
                    continue;
                }
                let part = (i, m, instances.clone());
                self.draw_part(pass, active, part, shaders, None, wireframe);
                calls += 1;
                triangles += m.range.len() as u64 / 3 * alike.len() as u64;
            }
        }
        if self.wireframe(wireframe).is_none() {
            let (c, t) = self.draw_outlines(pass, shaders);
            calls += c;
            triangles += t;
        }
        (calls, triangles)
    }
    fn wireframe(&self, on: bool) -> Option<&wgpu::RenderPipeline> {
        let pipeline = if self.use_hdr {
            &self.wireframe_hdr
        } else {
            &self.wireframe_ldr
        };
        pipeline.as_ref().filter(|_| on)
    }
    /// One part of a mesh, at `instances` of the places, whose buffers and camera are set.
    /// `blended`: it is blended, over the picture of [`crate::scene_behind`] if there is one.
    fn draw_part(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        active: &ActiveMesh,
        (i, m, instances): (usize, &Material, std::ops::Range<u32>),
        shaders: &crate::shader_gpu::ShaderGpu,
        blended: Option<Option<&wgpu::BindGroup>>,
        wireframe: bool,
    ) {
        let blend = blended.is_some();
        let surface = active
            .material_for(m, i)
            .and_then(|id| shaders.materials.get(id));
        if let Some(wireframe) = self.wireframe(wireframe) {
            pass.set_pipeline(wireframe);
            pass.set_bind_group(2, self.lightmap_group(active), &[]);
        } else if let Some(surface) = surface {
            pass.set_pipeline(surface.pipeline(
                true,
                blend,
                surface.double_sided.unwrap_or(m.double_sided),
            ));
            let lightmaps = Some(self.lightmap_group(active));
            shaders.bind_material(pass, surface, lightmaps, blended.flatten());
        } else {
            let pipeline = usize::from(blend) * 2 + usize::from(m.double_sided);
            pass.set_pipeline(&self.color().0[pipeline]);
            pass.set_bind_group(2, self.lightmap_group(active), &[]);
        }
        pass.set_bind_group(1, &m.bind, &[active.slot(i)]);
        pass.draw_indexed(m.range.clone(), 0, instances);
    }
    /// The blended `part` of `mesh` ([`Surface::Part`]) for a camera.
    pub(crate) fn draw_blended(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        camera: u32,
        shaders: &crate::shader_gpu::ShaderGpu,
        (mesh, part): (u32, u32),
        behind: Option<&wgpu::BindGroup>,
        wireframe: bool,
    ) -> (u32, u64) {
        let place = mesh..mesh + 1;
        let active = &self.active[mesh as usize];
        let mesh = &self.meshes[&active.key];
        let m = &mesh.materials[part as usize];
        pass.set_bind_group(0, &self.camera, &[camera * crate::render::GLOBALS_STRIDE]);
        pass.set_vertex_buffer(1, self.places.slice(..));
        pass.set_vertex_buffer(0, mesh.vertices.slice(..));
        pass.set_index_buffer(mesh.indices.slice(..), wgpu::IndexFormat::Uint32);
        let blended = Some(behind);
        self.draw_part(
            pass,
            active,
            (part as usize, m, place),
            shaders,
            blended,
            wireframe,
        );
        (1, m.range.len() as u64 / 3)
    }
    /// Whether the `part` of `mesh` ([`Surface::Part`]) sees the picture behind it.
    pub(crate) fn sees_behind(
        &self,
        shaders: &crate::shader_gpu::ShaderGpu,
        (mesh, part): (u32, u32),
    ) -> bool {
        let active = &self.active[mesh as usize];
        let m = &self.meshes[&active.key].materials[part as usize];
        let id = active.material_for(m, part as usize);
        id.and_then(|id| shaders.materials.get(id))
            .is_some_and(|m| m.sees_behind())
    }
    /// `render.outline` hulls of the opaque primitives (after any surface material's alpha,
    /// the rule of [casts_shadow]), after the opaque meshes so they fill only around them.
    fn draw_outlines(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        shaders: &crate::shader_gpu::ShaderGpu,
    ) -> (u32, u64) {
        let (mut calls, mut triangles) = (0, 0);
        let mut bound = false;
        for (active, place) in self.active.iter().zip(0..).filter(|(a, _)| a.in_view) {
            let Some(style) = &active.outline else {
                continue;
            };
            let mesh = &self.meshes[&active.key];
            if !bound {
                pass.set_pipeline(self.color().1);
                // Same layout as the lit pipelines; slot 2 may hold a surface material group.
                pass.set_bind_group(2, &self.lightmaps.none, &[]);
                bound = true;
            }
            pass.set_vertex_buffer(0, mesh.vertices.slice(..));
            pass.set_index_buffer(mesh.indices.slice(..), wgpu::IndexFormat::Uint32);
            for (i, m) in mesh.materials.iter().enumerate() {
                let width = style.primitives.get(i).map_or(0.0, |p| p.outline);
                let surface = active
                    .material_for(m, i)
                    .and_then(|id| shaders.materials.get(id));
                let double_sided = surface
                    .and_then(|s| s.double_sided)
                    .unwrap_or(m.double_sided);
                // A hidden part (W2a visibility) draws no hull either.
                if !outlined(width, surface.map(|s| s.alpha), m.alpha, double_sided)
                    || m.range.is_empty()
                    || axiom_animation::part_set(&active.hidden, i)
                {
                    continue;
                }
                pass.set_bind_group(1, &m.bind, &[active.slot(i)]);
                pass.draw_indexed(m.range.clone(), 0, place..place + 1);
                calls += 1;
                triangles += m.range.len() as u64 / 3;
            }
        }
        (calls, triangles)
    }
    /// Draws the opaque mesh primitives (after any surface material's alpha) into a depth pass
    /// whose `light_vp` is in the globals slot at `camera_offset` (0 = the sun). Masked and
    /// blended primitives do not cast.
    pub(crate) fn draw_shadow(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        shaders: &crate::shader_gpu::ShaderGpu,
        camera_offset: u32,
        casts: Casts,
    ) -> (u32, u64) {
        let (mut calls, mut triangles) = (0, 0);
        let shown = match casts {
            Casts::Probe => self.for_cameras..self.casters.len(),
            Casts::Sun(_) | Casts::Lamps => 0..self.casting,
        };
        let in_pass = |(first, last): (u8, u8)| match casts {
            Casts::Sun(level) => (first..=last).contains(&level),
            Casts::Lamps | Casts::Probe => true,
        };
        if shown.is_empty() {
            return (calls, triangles);
        }
        pass.set_pipeline(&self.shadow_pipeline);
        pass.set_bind_group(0, &self.shadow_camera, &[camera_offset]);
        pass.set_vertex_buffer(1, self.transforms.slice(..));
        let active = |c: &Caster| &self.active[c.active as usize];
        let mut instances = 0..shown.start as u32;
        let together =
            |a: &Caster, b: &Caster| a.levels == b.levels && active(a).casts_like(active(b));
        for alike in self.casters[shown].chunk_by(together) {
            instances = instances.end..instances.end + alike.len() as u32;
            if !in_pass(alike[0].levels) {
                continue;
            }
            let active = active(&alike[0]);
            let mesh = &self.meshes[&active.key];
            pass.set_vertex_buffer(0, mesh.vertices.slice(..));
            pass.set_index_buffer(mesh.indices.slice(..), wgpu::IndexFormat::Uint32);
            let casts = mesh.materials.iter().enumerate().filter(|(i, m)| {
                let surface = active
                    .material_for(m, *i)
                    .and_then(|id| shaders.materials.get(id))
                    .map(|s| s.alpha);
                casts_shadow(surface, m.alpha) && !axiom_animation::part_set(&active.hidden, *i)
            });
            // The pass reads nothing of the materials.
            for range in joined(casts.map(|(_, m)| m.range.clone())) {
                triangles += range.len() as u64 / 3 * alike.len() as u64;
                pass.draw_indexed(range, 0, instances.clone());
                calls += 1;
            }
        }
        (calls, triangles)
    }
    /// Adds the blended parts as seen from `eye`, unsorted. `probe`: for a probe capture, which
    /// also shows what the cameras leave out.
    pub(crate) fn blended_parts(
        &self,
        shaders: &crate::shader_gpu::ShaderGpu,
        from: crate::blended::Viewer,
        probe: bool,
        out: &mut Vec<(f32, Surface)>,
    ) {
        for (mesh, active) in (0..).zip(&self.active) {
            if !(if probe {
                active.captured()
            } else {
                active.in_view
            }) {
                continue;
            }
            for (part, m) in (0..).zip(&self.meshes[&active.key].materials) {
                let i = part as usize;
                let surface = active
                    .material_for(m, i)
                    .and_then(|id| shaders.materials.get(id));
                if blends(surface.map(|s| s.alpha), m.alpha)
                    && !m.range.is_empty()
                    && !axiom_animation::part_set(&active.hidden, i)
                {
                    let far = crate::blended::distance(from, &active.model, m.bounds);
                    out.push((far, Surface::Part { mesh, part }));
                }
            }
        }
    }

    /// Draws one specific primitive of an active mesh into an `Rgba16Float` capture face.
    pub(crate) fn draw_hdr_capture_primitive(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        camera_slot: u32,
        shaders: &crate::shader_gpu::ShaderGpu,
        active_idx: usize,
        prim_idx: usize,
        blend: bool,
    ) -> (u32, u64) {
        let Some((hdr_pipes, _)) = &self.hdr else {
            return (0, 0);
        };
        let Some(active) = self.active.get(active_idx) else {
            return (0, 0);
        };
        let mesh = &self.meshes[&active.key];
        let Some(m) = mesh.materials.get(prim_idx) else {
            return (0, 0);
        };
        if m.range.is_empty() || axiom_animation::part_set(&active.hidden, prim_idx) {
            return (0, 0);
        }
        pass.set_bind_group(
            0,
            &self.camera,
            &[camera_slot * crate::render::GLOBALS_STRIDE],
        );
        let mat_id = active.material_for(m, prim_idx);
        let surface_meta = mat_id.and_then(|id| shaders.materials.get(id));
        pass.set_vertex_buffer(1, self.places.slice(..));
        pass.set_vertex_buffer(0, mesh.vertices.slice(..));
        pass.set_index_buffer(mesh.indices.slice(..), wgpu::IndexFormat::Uint32);
        let double_sided = surface_meta
            .and_then(|s| s.double_sided)
            .unwrap_or(m.double_sided);
        if let Some((pipe, mat)) =
            mat_id.and_then(|id| shaders.hdr_pipeline(id, true, blend, double_sided))
        {
            pass.set_pipeline(pipe);
            shaders.bind_material(pass, mat, Some(self.lightmap_group(active)), None);
        } else {
            let pipeline = usize::from(blend) * 2 + usize::from(double_sided);
            pass.set_pipeline(&hdr_pipes[pipeline]);
            pass.set_bind_group(2, self.lightmap_group(active), &[]);
        }
        pass.set_bind_group(1, &m.bind, &[active.slot(prim_idx)]);
        let place = active_idx as u32;
        pass.draw_indexed(m.range.clone(), 0, place..place + 1);
        (1, m.range.len() as u64 / 3)
    }

    /// Draws all opaque mesh primitives into an `Rgba16Float` reflection-probe capture face.
    pub(crate) fn draw_hdr_capture_opaque(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        camera_slot: u32,
        shaders: &crate::shader_gpu::ShaderGpu,
    ) -> (u32, u64) {
        let Some((hdr_pipes, _)) = &self.hdr else {
            return (0, 0);
        };
        let (mut calls, mut triangles) = (0, 0);
        if self.active.is_empty() {
            return (calls, triangles);
        }
        pass.set_bind_group(
            0,
            &self.camera,
            &[camera_slot * crate::render::GLOBALS_STRIDE],
        );
        pass.set_vertex_buffer(1, self.places.slice(..));
        for (active, place) in self.active.iter().zip(0..).filter(|(a, _)| a.captured()) {
            let mesh = &self.meshes[&active.key];
            pass.set_vertex_buffer(0, mesh.vertices.slice(..));
            pass.set_index_buffer(mesh.indices.slice(..), wgpu::IndexFormat::Uint32);
            for (i, m) in mesh.materials.iter().enumerate() {
                let mat_id = active.material_for(m, i);
                let surface_meta = mat_id.and_then(|id| shaders.materials.get(id));
                if blends(surface_meta.map(|s| s.alpha), m.alpha)
                    || m.range.is_empty()
                    || axiom_animation::part_set(&active.hidden, i)
                {
                    continue;
                }
                let double_sided = surface_meta
                    .and_then(|s| s.double_sided)
                    .unwrap_or(m.double_sided);
                if let Some((pipe, mat)) =
                    mat_id.and_then(|id| shaders.hdr_pipeline(id, true, false, double_sided))
                {
                    pass.set_pipeline(pipe);
                    shaders.bind_material(pass, mat, Some(self.lightmap_group(active)), None);
                } else {
                    pass.set_pipeline(&hdr_pipes[usize::from(double_sided)]);
                    pass.set_bind_group(2, self.lightmap_group(active), &[]);
                }
                pass.set_bind_group(1, &m.bind, &[active.slot(i)]);
                pass.draw_indexed(m.range.clone(), 0, place..place + 1);
                calls += 1;
                triangles += m.range.len() as u64 / 3;
            }
        }
        (calls, triangles)
    }
}
/// The mesh camera group: globals, sun shadow map + sampler, local shadows (3-5), IBL (6-10).
fn camera_bind(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    globals: &wgpu::Buffer,
    shadow: &wgpu::TextureView,
    shadow_sampler: &wgpu::Sampler,
    local: &crate::shadow_local::LocalShadowGpu,
    ibl: &crate::ibl::IblGpu,
) -> wgpu::BindGroup {
    let [local3, local4, local5] = local.bind_entries();
    let [ibl6, ibl7, ibl8, ibl9, ibl10] = ibl.bind_entries();
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("triangle camera"),
        layout,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                    buffer: globals,
                    offset: 0,
                    size: std::num::NonZeroU64::new(crate::render::GLOBALS_SIZE),
                }),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::TextureView(shadow),
            },
            wgpu::BindGroupEntry {
                binding: 2,
                resource: wgpu::BindingResource::Sampler(shadow_sampler),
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
/// Whether a part is drawn over what is behind it: its surface material decides, or the glTF one.
fn blends(surface: Option<crate::shader::Alpha>, primitive: AlphaMode) -> bool {
    match surface.unwrap_or(crate::shader::Alpha::Inherit) {
        crate::shader::Alpha::Inherit => matches!(primitive, AlphaMode::Blend),
        alpha => alpha.blended(),
    }
}
/// A primitive gets its `render.outline` hull when it has a width, is opaque after any surface
/// material (the [`casts_shadow`] rule) and is single-sided: a double-sided sheet has no inside,
/// so the hull of a sheet wound away from the camera would cover the sheet itself.
pub(crate) fn outlined(
    width: f32,
    surface: Option<crate::shader::Alpha>,
    primitive: AlphaMode,
    double_sided: bool,
) -> bool {
    width != 0.0 && !double_sided && casts_shadow(surface, primitive)
}
/// A mesh primitive casts into the sun depth pass when it is opaque after any surface material
/// (`inherit` keeps the primitive's own glTF alpha); masked and blended primitives do not.
pub(crate) fn casts_shadow(surface: Option<crate::shader::Alpha>, primitive: AlphaMode) -> bool {
    use crate::shader::Alpha;
    match surface.unwrap_or(Alpha::Inherit) {
        Alpha::Inherit => matches!(primitive, AlphaMode::Opaque),
        Alpha::Opaque => true,
        Alpha::Mask | Alpha::Blend | Alpha::Additive | Alpha::Multiply => false,
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::shader::Alpha;

    #[test]
    fn meshes_are_as_far_as_the_nearest_side_of_their_box() {
        use glam::{Mat4, Quat, Vec3};
        let bounds = (Vec3::new(-1.0, 0.0, -3.0), Vec3::new(1.0, 2.0, 3.0));
        let at = |eye, model: Mat4| super::distance_squared(eye, &model, bounds);
        let moved = Mat4::from_translation(Vec3::X * 10.0);
        assert_eq!(at(Vec3::ZERO, moved), 81.0);
        assert_eq!(at(Vec3::new(10.5, 1.0, 2.0), moved), 0.0, "inside");
        // Turned by 90 degrees the long side is along x; twice as large it is 6 from the middle.
        let turned = Mat4::from_scale_rotation_translation(
            Vec3::splat(2.0),
            Quat::from_rotation_y(std::f32::consts::FRAC_PI_2),
            Vec3::X * 10.0,
        );
        assert!((at(Vec3::Y, turned) - 16.0).abs() < 1e-3);
    }

    fn lightmap(maps: &[&str]) -> Arc<crate::lightmap::MeshLightmap> {
        let layer = |map: &&str| LightmapLayer {
            map: map.to_string(),
            path: format!("D:/nowhere/{map}.hdr"),
            scale_offset: [1.0, 1.0, 0.0, 0.0],
            intensity: 1.0,
            weight: None,
        };
        Arc::new(crate::lightmap::MeshLightmap {
            layers: maps.iter().map(layer).collect(),
            ambient: None,
        })
    }

    /// Layers with a weight of 0 take no memory, one that is not there yet only misses its own
    /// light, and what is no longer used goes.
    #[test]
    fn the_layers_that_show_are_on_the_gpu() {
        use crate::ibl::{AtlasLoad, EquirectImage};
        let Some((device, queue)) = crate::mesh_textures::tests::device() else {
            return;
        };
        let mut atlases = LightmapAtlases::new(&device);
        let mut lightmap = Arc::unwrap_or_clone(lightmap(&["layers_sky", "layers_lamp"]));
        lightmap.layers[1].weight = Some(0);
        lightmap.layers[1].intensity = 2.0;
        lightmap.ambient = Some(1);
        let image = |bytes_hash| {
            Arc::new(EquirectImage {
                width: 1,
                height: 1,
                rgba16f: vec![0; 4],
                file_sig: 0,
                bytes_hash,
            })
        };
        let path = |i: usize| lightmap.layers[i].path.clone();
        let mut images = BTreeMap::from([(path(0), image(1)), (path(1), image(2))]);
        let bind = |atlases: &mut LightmapAtlases,
                    images: &BTreeMap<String, Arc<EquirectImage>>,
                    lamp: f32,
                    keep: bool| {
            atlases.epoch += 1;
            let weight = |value, keep| LightmapWeight {
                name: 1,
                value,
                settled: value,
                changes: 0,
                keep,
            };
            let weights = [weight(lamp, keep), weight(0.25, false)];
            let mut unused: UnusedLayers = Default::default();
            let mut load = |_: &str| AtlasLoad::Pending;
            let draw = atlases
                .bind_layers(
                    &device,
                    &queue,
                    &lightmap,
                    &weights,
                    images,
                    &mut load,
                    &mut unused,
                )
                .map(|(_, draw)| draw);
            atlases.prune();
            (draw, unused[PENDING])
        };
        let (draw, pending) = bind(&mut atlases, &images, 0.0, false);
        let draw = draw.unwrap();
        assert_eq!((draw.amount, draw.baked), ([1.0, 0.0, 0.0, 0.0], 1.25));
        assert_eq!((atlases.atlases.len(), pending), (1, None));
        let (draw, _) = bind(&mut atlases, &images, 0.5, false);
        assert_eq!(draw.unwrap().amount, [1.0, 1.0, 0.0, 0.0]);
        assert_eq!((atlases.atlases.len(), atlases.groups.len()), (2, 2));
        bind(&mut atlases, &images, 0.75, false);
        assert_eq!(
            atlases.groups.len(),
            2,
            "the weight is not part of the group"
        );

        // A new decode of the sky: the groups with the old texture are gone.
        images.insert(path(0), image(3));
        bind(&mut atlases, &images, 0.5, false);
        assert_eq!((atlases.atlases.len(), atlases.groups.len()), (2, 1));

        // More combinations than are worth keeping: only those of the last frame stay.
        let ids: Vec<u64> = (atlases.atlases.values().map(|a| a.id)).collect();
        let ids = [0, ids[0], ids[1]];
        for i in 1..81 {
            let combination = [i / 27, i / 9 % 3, i / 3 % 3, i % 3].map(|n| ids[n]);
            atlases.group(&device, combination);
        }
        atlases.prune();
        assert_eq!(atlases.groups.len(), 80);
        bind(&mut atlases, &images, 0.5, false);
        assert_eq!(atlases.groups.len(), 1);

        // Off for as long as unused atlases stay, then the lamp is released, unless it is kept.
        atlases.epoch += LIGHTMAP_GRACE;
        bind(&mut atlases, &images, 0.0, false);
        assert_eq!((atlases.atlases.len(), atlases.groups.len()), (1, 1));
        let lamp = images.remove(&path(1)).unwrap();
        let (draw, pending) = bind(&mut atlases, &images, 0.0, true);
        assert!(draw.is_some() && pending.is_none(), "nothing waits for it");
        let (draw, pending) = bind(&mut atlases, &images, 1.0, true);
        assert_eq!(draw.unwrap().amount, [1.0, 0.0, 0.0, 0.0]);
        assert_eq!(pending, Some(1));
        images.insert(path(1), lamp);
        let (draw, _) = bind(&mut atlases, &images, 0.0, true);
        assert_eq!(draw.unwrap().amount, [1.0, 0.0, 0.0, 0.0]);
        assert_eq!(atlases.atlases.len(), 2, "kept at 0");

        // While nothing that should show is there, the ambient light stays.
        let mut empty = LightmapAtlases::new(&device);
        let (draw, pending) = bind(&mut empty, &BTreeMap::new(), 1.0, false);
        assert_eq!((draw, pending), (None, Some(0)));
        // But not in a dark room whose lamp has just been switched on, unless it cannot be read.
        lightmap.layers.remove(0);
        lightmap.ambient = None;
        let switched_on = |settled, changes, load: fn() -> AtlasLoad| {
            let mut empty = LightmapAtlases::new(&device);
            let weights = [LightmapWeight {
                name: 1,
                value: 0.5,
                settled,
                changes,
                keep: false,
            }];
            let mut load = |_: &str| load();
            let mut unused: UnusedLayers = Default::default();
            let images = BTreeMap::new();
            let baked = empty.bind_layers(
                &device,
                &queue,
                &lightmap,
                &weights,
                &images,
                &mut load,
                &mut unused,
            );
            baked.map(|(_, draw)| (draw.amount, draw.baked))
        };
        let dark = Some(([0.0; 4], 1.0));
        assert_eq!(switched_on(0.0, 0, || AtlasLoad::Pending), dark);
        assert_eq!(switched_on(0.5, 1, || AtlasLoad::Pending), dark);
        assert_eq!(switched_on(0.5, 0, || AtlasLoad::Pending), None);
        assert_eq!(switched_on(0.5, 1, || AtlasLoad::Failed), None);
        // One that is kept but cannot be read is not missed before it is switched on.
        let weights = [LightmapWeight {
            name: 1,
            value: 0.0,
            settled: 0.0,
            changes: 0,
            keep: true,
        }];
        let mut unused: UnusedLayers = Default::default();
        let baked = LightmapAtlases::new(&device).bind_layers(
            &device,
            &queue,
            &lightmap,
            &weights,
            &BTreeMap::new(),
            &mut |_: &str| AtlasLoad::Failed,
            &mut unused,
        );
        assert_eq!(unused, UnusedLayers::default());
        assert_eq!(baked.map(|(_, draw)| draw.baked), Some(1.0));
    }

    /// The ambient light comes back for an atlas that fails, so a probe has to be baked again.
    #[test]
    fn an_atlas_that_fails_is_not_one_that_loads() {
        use crate::ibl::AtlasLoad;
        let Some((device, queue)) = crate::mesh_textures::tests::device() else {
            return;
        };
        let mut atlases = LightmapAtlases::new(&device);
        let path = "D:/nowhere/layers_lost.hdr";
        let mut content = |load: fn() -> AtlasLoad| {
            atlases.epoch += 1;
            let mut load = |_: &str| load();
            atlases.bind(&device, &queue, path, &BTreeMap::new(), &mut load);
            atlases.prune();
            atlases.content(path)
        };
        assert_eq!(content(|| AtlasLoad::Pending), None);
        assert_eq!(content(|| AtlasLoad::Failed), Some((0, 0, 0)));
        assert_eq!(content(|| AtlasLoad::Failed), Some((0, 0, 0)));
        assert_eq!(content(|| AtlasLoad::Pending), None);
        let image = || {
            AtlasLoad::Ready(Arc::new(crate::ibl::EquirectImage {
                width: 1,
                height: 1,
                rgba16f: vec![0; 4],
                file_sig: 0,
                bytes_hash: 5,
            }))
        };
        content(|| AtlasLoad::Failed);
        assert_eq!(content(image), Some((1, 1, 5)));
    }

    /// Unused-lightmap counts are per entity and reason, keep the first example of a
    /// `prepare` and reset (reusing the example buffer) on the next one.
    #[test]
    fn lightmap_stats_count_entities_per_reason() {
        let mut stats = LightmapStats::default();
        let mut hits: UnusedLayers = Default::default();
        hits[MISSING_UV1] = Some(1);
        hits[TOON] = Some(0);
        let (a, b) = (lightmap(&["other", "a"]), lightmap(&["b"]));
        stats.count(hits, "panel/a", Some(&a));
        stats.count(hits, "panel/b", Some(&b));
        stats.count(Default::default(), "floor", None);
        let unused = &stats.unused[MISSING_UV1];
        assert_eq!((unused.0, unused.1.as_str()), (2, "panel/a"));
        assert_eq!(unused_layer(unused).map(|l| l.map.as_str()), Some("a"));
        assert_eq!(stats.unused[TOON].0, 2);
        assert_eq!(stats.unused[PENDING].0, 0);
        stats.reset();
        assert!(stats
            .unused
            .iter()
            .all(|(count, _, lightmap)| *count == 0 && lightmap.is_none()));
        let mut hits: UnusedLayers = Default::default();
        hits[MISSING_UV1] = Some(0);
        stats.count(hits, "x", Some(&b));
        assert_eq!(stats.unused[MISSING_UV1].0, 1);
        assert_eq!(stats.unused[MISSING_UV1].1, "x");
        assert_eq!(LIGHTMAP_UNUSED[MISSING_UV1], "missing_uv1");
        assert_eq!(LIGHTMAP_UNUSED[OVER_BUDGET], "over_budget");
        assert_eq!(LIGHTMAP_UNUSED[FAILED], "failed");
    }

    /// Strict captures report a failed atlas before an over-budget one, and that before one
    /// still loading; skipped looks (toon, missing UV1, ...) are never unready.
    #[test]
    fn lightmap_unready_prefers_failed_then_over_budget_then_pending() {
        let lightmap = |map: &str| lightmap(&[map]);
        let hit = |reason: usize| {
            let mut hits: UnusedLayers = Default::default();
            hits[reason] = Some(0);
            hits
        };
        let mut stats = LightmapStats::default();
        stats.count(hit(TOON), "toon", Some(&lightmap("t")));
        stats.count(hit(MISSING_UV1), "flat", Some(&lightmap("m")));
        assert!(stats.unready().is_none());
        stats.count(hit(PENDING), "loading", Some(&lightmap("p")));
        assert_eq!(
            stats.unready().map(|(r, e, l)| (r, e, l.map.as_str())),
            Some(("pending", "loading", "p"))
        );
        stats.count(hit(OVER_BUDGET), "huge", Some(&lightmap("o")));
        assert_eq!(stats.unready().map(|(r, ..)| r), Some("over_budget"));
        stats.count(hit(FAILED), "broken", Some(&lightmap("f")));
        assert_eq!(
            stats.unready().map(|(r, e, l)| (r, e, l.map.as_str())),
            Some(("failed", "broken", "f"))
        );
        stats.reset();
        assert!(stats.unready().is_none());
    }

    pub(crate) fn renderer(device: &wgpu::Device, queue: &wgpu::Queue) -> MeshRenderer {
        renderer_seen_from(device, queue, &[bytemuck::Zeroable::zeroed()])
    }
    fn renderer_seen_from(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        cameras: &[crate::render::Globals],
    ) -> MeshRenderer {
        let mut contents = vec![0; cameras.len() * crate::render::GLOBALS_STRIDE as usize];
        for (to, camera) in contents
            .chunks_mut(crate::render::GLOBALS_STRIDE as usize)
            .zip(cameras)
        {
            let camera = bytemuck::bytes_of(camera);
            to[..camera.len()].copy_from_slice(camera);
        }
        let globals = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: None,
            contents: &contents,
            usage: wgpu::BufferUsages::UNIFORM,
        });
        MeshRenderer::new(
            device,
            queue,
            wgpu::TextureFormat::Rgba8UnormSrgb,
            &globals,
            &crate::sun_levels::SunMap::new(device, 4, 1).all,
            &device.create_sampler(&wgpu::SamplerDescriptor {
                compare: Some(wgpu::CompareFunction::LessEqual),
                ..Default::default()
            }),
            &crate::shadow_local::LocalShadowGpu::new(device),
            &crate::ibl::IblGpu::new(device),
        )
    }

    /// The atlas of a weight with `keep` stays however long no mesh in view shows it.
    #[test]
    fn a_kept_atlas_stays_out_of_view() {
        let Some((device, queue)) = crate::mesh_textures::tests::device() else {
            return;
        };
        let mut meshes = renderer(&device, &queue);
        let lamp = "D:/nowhere/layers_kept.hdr".to_string();
        let image = Arc::new(crate::ibl::EquirectImage {
            width: 1,
            height: 1,
            rgba16f: vec![0; 4],
            file_sig: 0,
            bytes_hash: 1,
        });
        let mut lightmaps = FrameLightmaps {
            kept: Arc::new([lamp].into()),
            ..Default::default()
        };
        let mut loads = 0;
        let mut frames = 0;
        let mut prepare = |meshes: &mut MeshRenderer, lightmaps: &FrameLightmaps| {
            // Whether the frame has authored lights or not.
            frames += 1;
            let lit = frames < 10;
            let mut load = |_: &str| {
                loads += 1;
                crate::ibl::AtlasLoad::Ready(image.clone())
            };
            let images = BTreeMap::new();
            meshes
                .prepare(
                    &device,
                    &queue,
                    &[],
                    lightmaps,
                    lit,
                    &images,
                    &mut load,
                    &|_| false,
                )
                .unwrap();
            meshes.lightmaps.atlases.len()
        };
        for _ in 0..LIGHTMAP_GRACE + 10 {
            assert_eq!(prepare(&mut meshes, &lightmaps), 1);
        }
        lightmaps.kept = Default::default();
        for _ in 0..LIGHTMAP_GRACE {
            prepare(&mut meshes, &lightmaps);
        }
        assert_eq!(prepare(&mut meshes, &lightmaps), 0);
        // Other tests may clear the shared image cache, which asks for it again.
        assert!((1..LIGHTMAP_GRACE).contains(&loads), "{loads}");
    }

    /// A sphere of one part.
    fn ball() -> crate::world::WorldRuntime {
        let mut world = axiom_core::World::empty("many");
        world.capabilities.insert("render".into(), 1);
        world.systems.push("geometry.prepare".into());
        let mut ball = axiom_core::Entity::new("ball");
        for (component, value) in [
            ("core.transform", serde_json::json!({})),
            ("render.geometry", serde_json::json!({"shape": "sphere"})),
        ] {
            ball.components.insert(component.into(), value);
        }
        world.entities.push(ball);
        crate::world::WorldRuntime::new(&world, 1, crate::installed_registry()).unwrap()
    }

    /// A part with a custom material samples the lightmap when its shader asks for it.
    #[test]
    fn a_custom_material_skips_the_lightmap_unless_it_reads_it() {
        let mut frame = ball().render_frame().meshes.remove(0);
        let mut pbr = axiom_animation::PbrMaterial {
            has_uv1: true,
            ..Default::default()
        };
        let reads = |id: &str| id == "baked";
        let skips = |frame: &MeshFrame, pbr: &_| skips_lightmap(frame, 0, pbr, &reads);
        assert_eq!(skips(&frame, &pbr), None);
        frame.material = Some("plain".into());
        assert_eq!(skips(&frame, &pbr), Some(CUSTOM_MATERIAL));
        frame.material = Some("baked".into());
        assert_eq!(skips(&frame, &pbr), None);
        // The look of the built-in shader does not matter to it, the second UV does.
        pbr.unlit = true;
        assert_eq!(skips(&frame, &pbr), None);
        pbr.has_uv1 = false;
        assert_eq!(skips(&frame, &pbr), Some(MISSING_UV1));
    }

    #[test]
    fn more_parts_than_the_buffer_holds_keep_the_geometry() {
        let Some((device, queue)) = crate::mesh_textures::tests::device() else {
            return;
        };
        let mut meshes = renderer(&device, &queue);
        let ball = ball();
        let mut prepare = |count: usize| {
            let frames: Vec<_> = (0..count)
                .map(|_| {
                    let mut frame = ball.render_frame().meshes.remove(0);
                    frame.static_geometry = true;
                    frame
                })
                .collect();
            let mut no_atlas = |_: &str| unreachable!("no lightmap");
            meshes
                .prepare(
                    &device,
                    &queue,
                    &frames,
                    &Default::default(),
                    true,
                    &BTreeMap::new(),
                    &mut no_atlas,
                    &|_| false,
                )
                .unwrap();
            // Each has its place, once for itself and once for the camera.
            meshes.sort_near_first(&device, &queue, [glam::Vec3::ZERO].into_iter());
            let places = 2 * count * std::mem::size_of::<Place>();
            assert!(meshes.places.size() >= places as u64);
            let mesh = meshes.meshes.values().next().unwrap();
            let geometry = (mesh.vertices.clone(), mesh.indices.clone(), mesh.bounds);
            let bounds = mesh.materials[0].bounds;
            (
                geometry,
                bounds,
                mesh.uploaded.is_some(),
                meshes.draws.size(),
            )
        };
        let few = prepare(1);
        let many = prepare(FIRST_DRAWS + 1);
        assert_eq!(many.3, 2 * few.3);
        assert_eq!((many.0, many.1, many.2), (few.0, few.1, true));
        device.poll(wgpu::Maintain::Wait);
    }

    /// Meshes change over to a compressed texture some at a time, and keep their geometry.
    #[test]
    fn meshes_change_over_to_a_compressed_texture() {
        use crate::mesh_textures::tests::{compressing_device, waves};
        let Some((device, queue)) = compressing_device() else {
            return;
        };
        let mut meshes = renderer(&device, &queue);
        let ball = ball();
        let image = waves(64);
        let count = MATERIAL_CHANGES + 10;
        let frames: Vec<_> = (0..count)
            .map(|i| {
                let mut frame = ball.render_frame().meshes.remove(0);
                let mut asset = (*frame.asset).clone();
                asset.key = format!("ball{i}");
                asset.textures = vec![image.clone()];
                assert_eq!(asset.materials.len(), 1);
                asset.materials[0].texture = Some(0);
                frame.asset = Arc::new(asset);
                frame.static_geometry = true;
                frame
            })
            .collect();
        let prepare = |meshes: &mut MeshRenderer| {
            let mut no_atlas = |_: &str| unreachable!("no lightmap");
            meshes
                .prepare(
                    &device,
                    &queue,
                    &frames,
                    &Default::default(),
                    true,
                    &BTreeMap::new(),
                    &mut no_atlas,
                    &|_| false,
                )
                .unwrap();
        };
        prepare(&mut meshes);
        let geometry = |meshes: &MeshRenderer| -> Vec<_> {
            let of = |m: &Mesh| (m.vertices.clone(), m.indices.clone(), m.bounds);
            meshes.meshes.values().map(of).collect()
        };
        let before = geometry(&meshes);
        let old = |meshes: &MeshRenderer| {
            let old = |m: &&Mesh| m.textures.iter().any(|t| t.outdated());
            meshes.meshes.values().filter(old).count()
        };
        let started = std::time::Instant::now();
        while meshes.textures.jobs.waiting() > 0 {
            assert!(started.elapsed().as_secs() < 60);
            assert!(meshes.textures_pending());
            std::thread::sleep(std::time::Duration::from_millis(1));
            prepare(&mut meshes);
        }
        // The frame that took the texture over changed as many as one may.
        assert_eq!(old(&meshes), 10);
        assert!(meshes.textures_pending());
        prepare(&mut meshes);
        assert_eq!(old(&meshes), 0);
        prepare(&mut meshes);
        assert!(!meshes.textures_pending());
        assert_eq!(geometry(&meshes), before);
        let usage = meshes.textures.usage();
        assert_eq!((usage.textures, usage.compressed), (1, 1));
        device.poll(wgpu::Maintain::Wait);
    }

    /// A static model comes without the vertices it was made of; another has as many as its own.
    #[test]
    fn a_frame_has_the_vertices_of_its_model() {
        let Some((device, queue)) = crate::mesh_textures::tests::device() else {
            return;
        };
        let mut meshes = renderer(&device, &queue);
        let mut prepare = |fixed: bool, own: usize| {
            let mut frame = ball().render_frame().meshes.remove(0);
            let mut asset = (*frame.asset).clone();
            asset.vertices.truncate(own);
            asset.key = format!("{fixed} {own}");
            frame.asset = Arc::new(asset);
            frame.static_geometry = fixed;
            meshes
                .prepare(
                    &device,
                    &queue,
                    &[frame],
                    &Default::default(),
                    true,
                    &BTreeMap::new(),
                    &mut |_: &str| unreachable!("no lightmap"),
                    &|_| false,
                )
                .is_ok()
        };
        let all = usize::MAX;
        assert!(prepare(true, 0) && prepare(true, all) && prepare(false, all));
        assert!(!prepare(true, 3) && !prepare(false, 3) && !prepare(false, 0));
        device.poll(wgpu::Maintain::Wait);
    }

    /// The compressed texture of a model that left stays while the world has the model, and goes
    /// some time after that without a change of the frame.
    #[test]
    fn a_resting_texture_goes_with_its_asset() {
        use crate::mesh_textures::tests::{compressing_device, picture};
        let Some((device, queue)) = compressing_device() else {
            return;
        };
        let mut meshes = renderer(&device, &queue);
        let mut frame = ball().render_frame().meshes.remove(0);
        let mut asset = (*frame.asset).clone();
        asset.textures = vec![picture(6)];
        asset.materials[0].texture = Some(0);
        frame.asset = Arc::new(asset);
        assert!(!frame.static_geometry);
        let prepare = |meshes: &mut MeshRenderer, frames: &[MeshFrame]| {
            meshes
                .prepare(
                    &device,
                    &queue,
                    frames,
                    &Default::default(),
                    true,
                    &BTreeMap::new(),
                    &mut |_: &str| unreachable!("no lightmap"),
                    &|_| false,
                )
                .unwrap();
            let usage = meshes.textures.usage();
            (usage.textures, usage.from_file)
        };
        let started = std::time::Instant::now();
        let frames = [frame];
        while prepare(&mut meshes, &frames) != (1, 1) || meshes.textures_pending() {
            assert!(started.elapsed().as_secs() < 60);
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        for _ in 0..=LOOK {
            assert_eq!(prepare(&mut meshes, &[]), (1, 1));
        }
        assert!(meshes.meshes.is_empty());
        drop(frames);
        let mut later = 0;
        while prepare(&mut meshes, &[]) != (0, 0) {
            later += 1;
            assert!(later <= LOOK);
        }
        device.poll(wgpu::Maintain::Wait);
    }

    /// Nothing is released for an atlas that cannot fit; otherwise the oldest unbound go first.
    #[test]
    fn lightmap_evictions_admit_only_what_fits() {
        const MI: u64 = 1024 * 1024;
        // Prepare order base, a, b, c, d: base, a and b are bound this prepare (epoch 10) when c is replaced.
        let resident = [
            ("base", 8 * MI, 10),
            ("a", 4 * MI, 10),
            ("b", MI / 2, 10),
            ("c", MI / 2, 9),
            ("d", 3 * MI, 9),
        ];
        // 4 Mi beside base, a and b (12.5) cannot fit: d must not be released for nothing.
        assert_eq!(
            lightmap_evictions(resident.into_iter(), "c", 4 * MI, 10),
            None
        );
        assert_eq!(
            lightmap_evictions(resident.into_iter(), "c", 3 * MI + MI / 2, 10),
            Some(vec!["d"])
        );
        assert_eq!(
            lightmap_evictions(resident.into_iter(), "c", MI / 2, 10),
            Some(vec![])
        );
        let older = [("base", 8 * MI, 10), ("x", 4 * MI, 2), ("y", 4 * MI, 5)];
        assert_eq!(
            lightmap_evictions(older.into_iter(), "z", MI, 10),
            Some(vec!["x"])
        );
        let mut pbr = axiom_animation::PbrMaterial {
            has_uv1: true,
            ..Default::default()
        };
        assert_eq!(lightmap_skip(&pbr, 0.0), None);
        assert_eq!(lightmap_skip(&pbr, 3.0), Some(TOON));
        pbr.unlit = true;
        assert_eq!(lightmap_skip(&pbr, 0.0), Some(UNLIT));
        pbr.has_uv1 = false;
        assert_eq!(lightmap_skip(&pbr, 0.0), Some(UNLIT));
        pbr.unlit = false;
        assert_eq!(lightmap_skip(&pbr, 3.0), Some(TOON));
        assert_eq!(lightmap_skip(&pbr, 0.0), Some(MISSING_UV1));
    }

    /// The Rust `Draw` and the WGSL `Draw` have the same size, and the mesh module (with the
    /// outline and decal entry points / bindings) validates, also as a custom-material
    /// template.
    #[test]
    fn rust_and_wgsl_draw_match_and_the_mesh_module_validates() {
        let validate = |source: &str| {
            let module = naga::front::wgsl::parse_str(source).unwrap();
            naga::valid::Validator::new(
                naga::valid::ValidationFlags::all(),
                naga::valid::Capabilities::empty(),
            )
            .validate(&module)
            .unwrap();
            module
        };
        let module = validate(crate::lighting::MESH_WGSL);
        let (_, ty) = module
            .types
            .iter()
            .find(|(_, t)| t.name.as_deref() == Some("Draw"))
            .unwrap();
        let naga::TypeInner::Struct { span, .. } = ty.inner else {
            panic!("Draw is not a struct");
        };
        assert_eq!(span as usize, std::mem::size_of::<Draw>());
        for entry in [
            "vertex_main",
            "fragment_main",
            "vs_mesh_shadow",
            "vs_outline",
            "fs_outline",
        ] {
            assert!(
                module.entry_points.iter().any(|e| e.name == entry),
                "{entry}"
            );
        }
        // The lightmap atlas is @group(2) of the built-in module only.
        let groups = |module: &naga::Module| {
            module
                .global_variables
                .iter()
                .filter_map(|(_, g)| g.binding.as_ref().map(|b| b.group))
                .max()
        };
        assert_eq!(groups(&module), Some(2));
        let stubbed = validate(crate::lighting::MESH_SURFACE_WGSL);
        assert_eq!(groups(&stubbed), Some(1));
        // A custom surface material compiles the stubbed module plus its wrapper (decal applied).
        let toon = "fn surface(s: SurfaceInput) -> vec4<f32> { return s.base_color; }";
        validate(&crate::shader::fragment(
            crate::lighting::MESH_SURFACE_WGSL,
            toon,
            &format!(
                "{}\n{}",
                include_str!("surface_material.wgsl"),
                include_str!("mesh_surface.wgsl")
            ),
        ));
    }

    #[test]
    fn outlines_skip_empty_widths_double_sided_and_non_opaque_primitives() {
        assert!(outlined(-2.0, None, AlphaMode::Opaque, false));
        assert!(outlined(0.01, Some(Alpha::Opaque), AlphaMode::Blend, false));
        assert!(!outlined(0.0, None, AlphaMode::Opaque, false));
        assert!(!outlined(-2.0, None, AlphaMode::Opaque, true));
        assert!(!outlined(-2.0, None, AlphaMode::Mask(0.5), false));
        assert!(!outlined(
            -2.0,
            Some(Alpha::Blend),
            AlphaMode::Opaque,
            false
        ));
    }

    /// What the camera turned away from is still there when it turns back, as long as the world
    /// has it and it is not too much.
    #[test]
    fn models_out_of_view_stay_for_a_while() {
        let Some((device, queue)) = crate::mesh_textures::tests::device() else {
            return;
        };
        let mut meshes = renderer(&device, &queue);
        let ball = ball();
        let image = |v: u8| axiom_animation::Texture::new(8, 8, vec![v; 256]);
        // Each with a texture of its own, the last two with the same.
        let mut assets: Vec<_> = [31, 32, 33, 33]
            .into_iter()
            .zip(0..)
            .map(|(v, i)| {
                let frame = ball.render_frame().meshes.remove(0);
                let mut asset = (*frame.asset).clone();
                asset.key = format!("model {i}");
                asset.textures = vec![image(v)];
                asset.materials[0].texture = Some(0);
                (Arc::new(asset), Arc::new((*frame.vertices).clone()))
            })
            .collect();
        let show = |meshes: &mut MeshRenderer, assets: &[(Arc<_>, Arc<_>)], which: &[usize]| {
            let frame = |i: &usize| {
                let mut frame = ball.render_frame().meshes.remove(0);
                frame.static_geometry = true;
                (frame.asset, frame.vertices) = assets[*i].clone();
                frame
            };
            let frames: Vec<_> = which.iter().map(frame).collect();
            meshes
                .prepare(
                    &device,
                    &queue,
                    &frames,
                    &Default::default(),
                    true,
                    &BTreeMap::new(),
                    &mut |_: &str| unreachable!("no lightmap"),
                    &|_| false,
                )
                .unwrap();
            let held = meshes.meshes.keys();
            let held: Vec<_> = held.map(|k| k[k.len() - 1..].to_owned()).collect();
            (held.concat(), meshes.spare())
        };
        let held = |keys: &str, spare| (keys.to_owned(), spare);
        assert_eq!(show(&mut meshes, &assets, &[0, 1]), held("01", 0));
        let first = meshes.meshes["shared:model 0"].vertices.clone();
        assert_eq!(show(&mut meshes, &assets, &[1, 2]), held("012", 1));
        assert_eq!(show(&mut meshes, &assets, &[0]), held("012", 2));
        assert!(meshes.meshes["shared:model 0"].vertices == first);
        // Less room: the one that left first goes.
        let one = &meshes.meshes["shared:model 1"];
        let geometry = one.vertices.size() + one.indices.size();
        let texture = one.textures[0].bytes;
        assert_eq!(show(&mut meshes, &assets, &[1]), held("012", 2));
        assert_eq!(show(&mut meshes, &assets, &[1, 3]), held("0123", 2));
        // The texture of 2 is in the frame already.
        meshes.spare_bytes = 3 * geometry + 2 * texture;
        assert_eq!(show(&mut meshes, &assets, &[3]), held("0123", 3));
        meshes.spare_bytes = 2 * geometry + 2 * texture;
        assert_eq!(show(&mut meshes, &assets, &[1, 3]), held("0123", 2));
        assert_eq!(show(&mut meshes, &assets, &[3]), held("013", 2));
        meshes.spare_bytes = geometry + texture;
        assert_eq!(show(&mut meshes, &assets, &[1, 3]), held("013", 1));
        assert_eq!(show(&mut meshes, &assets, &[3]), held("13", 1));
        assert_eq!(meshes.textures().usage().textures, 2);
        // The world is gone: found out after a while without a change of the frame.
        assets.remove(1);
        let mut frames = 0;
        while show(&mut meshes, &assets, &[2]).1 > 0 {
            frames += 1;
            assert!(frames <= LOOK);
        }
        // Nor does one stay whose texture has a compressed one in its place.
        assert_eq!(show(&mut meshes, &assets, &[0]), held("03", 1));
        let texture = |name| meshes.meshes[name].textures[0].clone();
        let (old, new) = (texture("shared:model 3"), texture("shared:model 0"));
        meshes.textures.outdate(&old, new);
        assert_eq!(show(&mut meshes, &assets, &[0]), held("0", 0));
        drop(old);
        // One of an entity itself does not stay.
        let mut own = ball.render_frame().meshes;
        assert!(!own[0].static_geometry);
        own[0].id = "own".into();
        let mut prepare = |frames: &[MeshFrame]| {
            meshes
                .prepare(
                    &device,
                    &queue,
                    frames,
                    &Default::default(),
                    true,
                    &BTreeMap::new(),
                    &mut |_: &str| unreachable!("no lightmap"),
                    &|_| false,
                )
                .unwrap();
            meshes.spare()
        };
        assert_eq!(prepare(&own), 1);
        assert_eq!(prepare(&[]), 1);
        assert!(meshes.meshes.contains_key("shared:model 0"));
        device.poll(wgpu::Maintain::Wait);
    }

    /// Meshes with the same geometry and the same casting parts are one draw of the shadow pass;
    /// those that the frame's maps do not need are only in a probe's.
    #[test]
    fn meshes_that_cast_alike_are_one_shadow_draw() {
        let Some((device, queue)) = crate::mesh_textures::tests::device() else {
            return;
        };
        // The shadow passes look along -Z at the five side by side.
        let mut camera: crate::render::Globals = bytemuck::Zeroable::zeroed();
        let across = glam::Mat4::orthographic_rh(-0.5, 4.5, -0.5, 0.5, -5.0, 5.0);
        camera.light_vp = across.to_cols_array_2d();
        let mut meshes = renderer_seen_from(&device, &queue, &[camera]);
        let shaders = crate::shader_gpu::ShaderGpu::new(
            &device,
            &queue,
            wgpu::TextureFormat::Rgba8UnormSrgb,
            &meshes.camera_layout,
            meshes.layouts(),
        );
        let ball = ball();
        let mut frames = vec![];
        for x in 0..5 {
            let mut frame = ball.render_frame().meshes.remove(0);
            frame.static_geometry = true;
            frame.model = glam::Mat4::from_translation(glam::Vec3::X * x as f32);
            frame.cast_shadow = x != 1;
            frame.shown = x != 3;
            frames.push(frame);
        }
        let mut no_atlas = |_: &str| unreachable!("no lightmap");
        let none = BTreeMap::new();
        meshes
            .prepare(
                &device,
                &queue,
                &frames,
                &Default::default(),
                true,
                &none,
                &mut no_atlas,
                &|_| false,
            )
            .unwrap();
        // What is only there for its shadow is in no picture.
        let shown: Vec<_> = meshes.active.iter().map(|a| a.in_view).collect();
        assert_eq!(shown, [true, true, true, false, true]);
        meshes.sort_near_first(&device, &queue, [glam::Vec3::ZERO; 2].into_iter());
        assert_eq!((meshes.shown, meshes.near_first.len()), (4, 8));
        assert!(meshes.near_first.iter().all(|near| near.active != 3));
        for active in &mut meshes.active {
            active.pass_bounds = Some((glam::Vec3::splat(-1.0), glam::Vec3::splat(1.0)));
        }
        let view = crate::world::CameraOverride {
            eye: glam::Vec3::Z * 5.0,
            target: glam::Vec3::ZERO,
            fov_degrees: 45.0,
            near: 0.1,
            far: 100.0,
        };
        let frame = ball.render_frame();
        let lighting = crate::lighting::pack(&frame);
        meshes.cull(|| {
            crate::probe_reach::MainPasses::of(&frame, &[view.view()], [64, 64], &lighting)
        });
        let shown: Vec<_> = meshes.active.iter().map(|a| a.in_view).collect();
        assert_eq!(shown, [true, true, true, false, true]);
        meshes
            .active
            .iter_mut()
            .for_each(|a| a.in_shadow_map = true);
        meshes.active[2].in_shadow_map = false;
        let map = device.create_texture(&wgpu::TextureDescriptor {
            label: None,
            size: wgpu::Extent3d {
                width: SIDE,
                height: SIDE,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Depth32Float,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let depth = map.create_view(&Default::default());
        let one = lighting.sun_levels;
        let draw = |meshes: &mut MeshRenderer, sun, casts| {
            meshes.sort_casters(&device, &queue, sun);
            let mut encoder = device.create_command_encoder(&Default::default());
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: None,
                color_attachments: &[],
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
            let drawn = meshes.draw_shadow(&mut pass, &shaders, 0, casts);
            drop(pass);
            queue.submit([encoder.finish()]);
            drawn
        };
        // Which of the five the map has.
        let there = || -> Vec<u32> {
            let pixels = read_back(&device, &queue, &map);
            let depths: &[f32] = bytemuck::cast_slice(&pixels);
            let middle = |i: u32| (SIDE / 2 * SIDE + (2 * i + 1) * SIDE / 10) as usize;
            (0..5).filter(|i| depths[middle(*i)] < 1.0).collect()
        };
        let ball = frames[0].asset.indices.len() as u64 / 3;
        let sun = Casts::Sun(0);
        assert_eq!(draw(&mut meshes, &one, sun), (1, 3 * ball));
        assert_eq!(draw(&mut meshes, &one, Casts::Lamps), (1, 3 * ball));
        assert_eq!(draw(&mut meshes, &one, Casts::Probe), (1, 4 * ball));
        let order: Vec<_> = meshes.casters.iter().map(|c| c.active).collect();
        assert_eq!((order, meshes.casting), (vec![0, 3, 4, 2], 3));
        // Another material may cast where this one does not.
        meshes.active[3].material = Some("other".into());
        assert_eq!(draw(&mut meshes, &one, sun), (3, 3 * ball));
        // Nor is a mesh drawn whose only part is hidden.
        meshes.active[3].material = None;
        meshes.active[4].hidden = [1, 0, 0, 0];
        assert_eq!(draw(&mut meshes, &one, sun), (1, 2 * ball));
        meshes.active[4].hidden = [0; 4];
        // With more than one map of the sun a mesh is in those that can show its shadow, by where
        // it is itself: only one lies in the first map, and one reaches into two.
        let far = crate::sun_levels::tests::frame(glam::Vec3::Z);
        let far = crate::lighting::pack(&far).sun_levels;
        for (active, x) in [(0, 0.0), (2, 5.0), (3, 15.0), (4, 27.0)] {
            meshes.active[active].model = glam::Mat4::from_translation(glam::Vec3::X * x);
        }
        for (casts, drawn) in [
            (Casts::Sun(0), 1),
            (Casts::Sun(1), 2),
            (Casts::Sun(2), 1),
            (Casts::Lamps, 3),
            (Casts::Probe, 4),
        ] {
            let (_, triangles) = draw(&mut meshes, &far, casts);
            assert_eq!(triangles, drawn * ball, "{casts:?}");
        }
        // The light of a lamp can fall on one that is in no map of the sun.
        meshes.active[0].model = glam::Mat4::from_translation(glam::Vec3::X * 200.0);
        assert_eq!(draw(&mut meshes, &far, sun).1, 0);
        assert_eq!(draw(&mut meshes, &far, Casts::Lamps).1, 3 * ball);
        // A simpler model for the cameras, the full one for the probes.
        for (i, drawn_by) in [(0, DrawnBy::Cameras), (4, DrawnBy::Probes)] {
            frames[i].drawn_by = drawn_by;
        }
        // None reaches over the middle of the next.
        for frame in &mut frames {
            frame.model *= glam::Mat4::from_scale(glam::Vec3::splat(0.4));
        }
        meshes
            .prepare(
                &device,
                &queue,
                &frames,
                &Default::default(),
                true,
                &none,
                &mut no_atlas,
                &|_| false,
            )
            .unwrap();
        let of = |meshes: &MeshRenderer, which: fn(&ActiveMesh) -> bool| -> Vec<bool> {
            meshes.active.iter().map(which).collect()
        };
        let (seen, shaded) = (
            vec![true, true, true, false, false],
            [true, true, true, true, false],
        );
        assert_eq!(of(&meshes, |a| a.in_view), seen);
        assert_eq!(of(&meshes, |a| a.in_shadow_map), shaded);
        assert_eq!(
            of(&meshes, ActiveMesh::captured),
            [false, true, true, false, true]
        );
        for active in &mut meshes.active {
            active.pass_bounds = Some((glam::Vec3::splat(-1.0), glam::Vec3::splat(1.0)));
        }
        meshes.cull(|| {
            crate::probe_reach::MainPasses::of(&frame, &[view.view()], [64, 64], &lighting)
        });
        assert_eq!(of(&meshes, |a| a.in_view), seen);
        assert!(!meshes.active[4].in_shadow_map);
        meshes
            .active
            .iter_mut()
            .for_each(|a| a.in_shadow_map = a.drawn_by != DrawnBy::Probes);
        assert_eq!(draw(&mut meshes, &one, Casts::Lamps), (1, 3 * ball));
        assert_eq!(there(), [0, 2, 3]);
        assert_eq!(draw(&mut meshes, &one, Casts::Probe), (1, 3 * ball));
        assert_eq!(there(), [2, 3, 4]);
        let order: Vec<_> = meshes.casters.iter().map(|c| c.active).collect();
        assert_eq!(order, [0, 2, 3, 4]);
        // One that no map of the frame needs is not one for the probes.
        meshes.active[0].in_shadow_map = false;
        assert_eq!(draw(&mut meshes, &one, Casts::Lamps), (1, 2 * ball));
        assert_eq!(draw(&mut meshes, &one, Casts::Probe), (1, 3 * ball));
        device.poll(wgpu::Maintain::Wait);
    }

    fn read_back(device: &wgpu::Device, queue: &wgpu::Queue, texture: &wgpu::Texture) -> Vec<u8> {
        let row = SIDE * texture.format().block_copy_size(None).unwrap();
        let read = device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: u64::from(SIDE * row),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = device.create_command_encoder(&Default::default());
        encoder.copy_texture_to_buffer(
            texture.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &read,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(row),
                    rows_per_image: None,
                },
            },
            texture.size(),
        );
        queue.submit([encoder.finish()]);
        read.slice(..)
            .map_async(wgpu::MapMode::Read, |mapped| mapped.unwrap());
        device.poll(wgpu::Maintain::Wait);
        let pixels = read.slice(..).get_mapped_range().to_vec();
        pixels
    }
    const SIDE: u32 = 64;
    /// How [`picture`] draws.
    #[derive(Clone, Copy, Debug, PartialEq)]
    enum How {
        Camera(u32),
        Capture,
    }
    const EYES: [glam::Vec3; 2] = [glam::Vec3::ZERO, glam::Vec3::new(9.0, 1.0, -5.0)];
    fn cameras() -> [crate::render::Globals; 2] {
        let targets = [glam::Vec3::NEG_Z, glam::Vec3::new(0.0, 0.0, -5.0)];
        [0, 1].map(|i| {
            let from = glam::Mat4::look_at_rh(EYES[i], targets[i], glam::Vec3::Y);
            let view = glam::Mat4::perspective_rh(1.5, 1.0, 0.1, 100.0) * from;
            let mut globals: crate::render::Globals = bytemuck::Zeroable::zeroed();
            globals.view_proj = view.to_cols_array_2d();
            globals.inv_view_proj = view.inverse().to_cols_array_2d();
            globals.eye_time = EYES[i].extend(0.0).to_array();
            globals.sky_viewport = [0.0, 0.0, SIDE as f32, SIDE as f32];
            globals.view_params = [0.1, 100.0, 0.0, 0.0];
            globals.ambient = [
                [0.9, 0.2, 0.1, 0.0],
                [0.1, 0.6, 0.2, 1.0],
                [0.1, 0.1, 0.8, 0.0],
            ];
            globals
        })
    }
    /// The opaque parts of each of `groups` after the other, then the blended ones likewise: the
    /// pixels, and the draws and triangles.
    fn picture(
        device: &(wgpu::Device, wgpu::Queue),
        groups: &[Vec<MeshFrame>],
        how: How,
    ) -> (Vec<u8>, (u32, u64)) {
        picture_seen_from(device, &cameras(), groups, how)
    }
    fn picture_seen_from(
        (device, queue): &(wgpu::Device, wgpu::Queue),
        cameras: &[crate::render::Globals],
        groups: &[Vec<MeshFrame>],
        how: How,
    ) -> (Vec<u8>, (u32, u64)) {
        let mut meshes = renderer_seen_from(device, queue, cameras);
        let mut format = wgpu::TextureFormat::Rgba8UnormSrgb;
        if how == How::Capture {
            format = crate::hdr::HDR_FORMAT;
            let (layout, shader, _) = meshes.hdr_inputs(false);
            meshes.install_hdr(color_pipelines(device, &layout, &shader, format), None);
        }
        let shaders = crate::shader_gpu::ShaderGpu::new(
            device,
            queue,
            format,
            &meshes.camera_layout,
            meshes.layouts(),
        );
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
        let view = target.create_view(&Default::default());
        let depth = crate::render::depth_view(device, SIDE, SIDE, "test depth", false);
        let mut drawn = (0, 0);
        let mut first = true;
        for blend in [false, true] {
            for frames in groups {
                let mut no_atlas = |_: &str| unreachable!("no lightmap");
                meshes
                    .prepare(
                        device,
                        queue,
                        frames,
                        &Default::default(),
                        true,
                        &BTreeMap::new(),
                        &mut no_atlas,
                        &|_| false,
                    )
                    .unwrap();
                meshes.sort_near_first(device, queue, EYES.into_iter());
                let mut encoder = device.create_command_encoder(&Default::default());
                let load = if first {
                    wgpu::LoadOp::Clear(wgpu::Color::BLACK)
                } else {
                    wgpu::LoadOp::Load
                };
                let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: None,
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &view,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load,
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                        view: &depth,
                        depth_ops: Some(wgpu::Operations {
                            load: if first {
                                wgpu::LoadOp::Clear(1.0)
                            } else {
                                wgpu::LoadOp::Load
                            },
                            store: wgpu::StoreOp::Store,
                        }),
                        stencil_ops: None,
                    }),
                    timestamp_writes: None,
                    occlusion_query_set: None,
                });
                first = false;
                let mut count = |(calls, triangles)| {
                    drawn.0 += calls;
                    drawn.1 += triangles;
                };
                let glass = |f: &MeshFrame| f.asset.materials[0].alpha == AlphaMode::Blend;
                let glass = (0..).zip(frames).filter(|(_, f)| glass(f));
                match (blend, how) {
                    (false, How::Camera(camera)) => {
                        count(meshes.draw(&mut pass, camera, &shaders, false));
                    }
                    (false, How::Capture) => {
                        count(meshes.draw_hdr_capture_opaque(&mut pass, 0, &shaders));
                    }
                    (true, How::Camera(camera)) => {
                        for (i, _) in glass {
                            let part = (i, 0);
                            count(
                                meshes.draw_blended(&mut pass, camera, &shaders, part, None, false),
                            );
                        }
                    }
                    (true, How::Capture) => {
                        for (i, _) in glass {
                            count(meshes.draw_hdr_capture_primitive(
                                &mut pass, 0, &shaders, i as usize, 0, true,
                            ));
                        }
                    }
                }
                drop(pass);
                queue.submit([encoder.finish()]);
            }
        }
        let pixels = read_back(device, queue, &target);
        (pixels, drawn)
    }

    /// Meshes that look alike are one draw, and the picture is that of each drawn alone.
    #[test]
    fn meshes_drawn_together_look_as_if_drawn_alone() {
        let Some(device) = crate::mesh_textures::tests::device() else {
            return;
        };
        let ball = ball();
        let mesh = |place: [f32; 3], turn: f32, scale: [f32; 3]| {
            let mut frame = ball.render_frame().meshes.remove(0);
            frame.static_geometry = true;
            let turn = glam::Quat::from_axis_angle(glam::Vec3::new(0.6, 0.0, 0.8), turn);
            frame.model =
                glam::Mat4::from_scale_rotation_translation(scale.into(), turn, place.into());
            frame
        };
        let glass = |place| {
            let mut frame = mesh(place, 0.0, [1.5; 3]);
            let mut asset = axiom_animation::Asset::clone(&frame.asset);
            asset.key = "glass".into();
            asset.materials[0].alpha = AlphaMode::Blend;
            asset.materials[0].color = [0.2, 0.9, 0.4, 0.5];
            frame.asset = Arc::new(asset);
            frame
        };
        let outlined = |place| {
            let mut frame = mesh(place, 0.4, [1.0, 1.4, 1.0]);
            let look = crate::mesh_style::PrimitiveStyle {
                outline: 0.1,
                colors: [0, 0, 0, 0xff00_80ff],
                ..Default::default()
            };
            frame.style = Some(Arc::new(crate::mesh_style::MeshStyle {
                primitives: vec![look],
                face: None,
                decal: None,
                decal_bone: None,
            }));
            frame
        };
        let shiny = || {
            let mut frame = mesh([1.6, -1.0, -3.0], 0.3, [1.0; 3]);
            frame.surface = Some(axiom_core::RenderSurface {
                metallic: 0.9,
                smoothness: 0.1,
            });
            frame
        };
        // From the first camera the third is behind the second, and the fourth far away.
        let frames = || {
            vec![
                mesh([-1.5, 0.0, -4.0], 0.7, [1.0, 2.0, 0.5]),
                mesh([0.0, 1.0, -3.5], 1.9, [1.2, 0.5, 0.8]),
                shiny(),
                mesh([0.4, 1.0, -4.5], 0.0, [1.6; 3]),
                mesh([1.0, 1.0, -30.0], 0.2, [9.0; 3]),
                outlined([-1.4, 1.8, -4.0]),
                outlined([-1.2, -1.8, -4.4]),
                glass([0.2, 0.2, -2.5]),
                glass([-0.8, 0.1, -2.0]),
            ]
        };
        let triangles = frames()[0].asset.indices.len() as u64 / 3;
        for (how, calls) in [
            // The near ones, the far one, the shiny one, the outlined ones and two outlines.
            (How::Camera(0), 4 + 2 + 2),
            (How::Camera(1), 4 + 2 + 2),
            // Each for itself, without outlines.
            (How::Capture, 7 + 2),
        ] {
            let together = picture(&device, &[frames()], how);
            let single: Vec<_> = frames().into_iter().map(|f| vec![f]).collect();
            let single = picture(&device, &single, how);
            let outlines = if how == How::Capture { 0 } else { 2 };
            assert_eq!(together.1, (calls, (9 + outlines) * triangles), "{how:?}");
            assert_eq!(single.1, (9 + outlines as u32, together.1 .1), "{how:?}");
            let differs = |a: &[u8], b: &[u8]| a.iter().zip(b).filter(|(a, b)| a != b).count();
            assert_eq!(differs(&together.0, &single.0), 0, "{how:?}");
            // So does a mesh at the origin whose vertices are where the transform puts them.
            let mut there = frames();
            for frame in &mut there {
                let normal = frame.model.inverse().transpose();
                let place = |v: &axiom_animation::SkinnedVertex| axiom_animation::SkinnedVertex {
                    position: frame.model.transform_point3(v.position),
                    normal: normal.transform_vector3(v.normal),
                    ..*v
                };
                frame.vertices = Arc::new(frame.vertices.iter().map(place).collect());
                frame.static_geometry = false;
                frame.model = glam::Mat4::IDENTITY;
            }
            // Each has vertices of its own.
            for (i, frame) in there.iter_mut().enumerate() {
                frame.id = format!("there{i}");
            }
            if how != How::Capture {
                let there = picture(&device, &[there], how);
                let far = |(a, b): &(&u8, &u8)| a.abs_diff(**b) > 3;
                let far = together.0.iter().zip(&there.0).filter(far).count();
                assert!(far < 40, "{how:?}: {far}");
            }
            // Each of them is in the picture; from the side they hide each other.
            for left_out in (0..9).filter(|_| how != How::Camera(1)) {
                let mut frames = frames();
                frames.remove(left_out);
                let without = picture(&device, &[frames], how);
                let seen = differs(&together.0, &without.0);
                assert!(seen > 40, "{how:?} {left_out}: {seen}");
            }
        }
    }

    /// A local light with `specular` shows its highlight where the ball reflects it, on glossy
    /// surfaces only.
    #[test]
    fn a_local_light_has_a_highlight_where_it_is_reflected() {
        use crate::lighting::{GpuLocalLight, KIND_DISK, KIND_POINT, KIND_RECT, KIND_SPOT};
        let Some(device) = crate::mesh_textures::tests::device() else {
            return;
        };
        let ball = ball();
        // Black, so that all light it gives back is the highlight.
        let mut black = axiom_animation::Asset::clone(&ball.render_frame().meshes[0].asset);
        black.materials[0].color = [0.0, 0.0, 0.0, 1.0];
        let black = Arc::new(black);
        let middle = glam::Vec3::NEG_Z * 3.0;
        let look = |light: GpuLocalLight, glossy: bool| {
            let mut camera = cameras()[0];
            camera.ambient[..3].copy_from_slice(&[
                [0.0, 0.0, 0.0, 0.0],
                [0.0, 0.0, 0.0, 1.0],
                [0.0; 4],
            ]);
            camera.lights[0] = light;
            camera.accent[3] = 1.0;
            camera.cells = crate::lighting::LightCells::of(&camera.lights[..1]);
            let mut frame = ball.render_frame().meshes.remove(0);
            frame.model = glam::Mat4::from_scale_rotation_translation(
                glam::Vec3::splat(1.8),
                glam::Quat::IDENTITY,
                middle,
            );
            frame.asset = black.clone();
            frame.surface = glossy.then_some(axiom_core::RenderSurface {
                metallic: 0.0,
                smoothness: 0.75,
            });
            let how = How::Camera(0);
            picture_seen_from(&device, &[camera], &[vec![frame]], how).0
        };
        let radius = {
            let frame = ball.render_frame().meshes.remove(0);
            let far = frame.vertices.iter().map(|v| v.position.length());
            1.8 * far.fold(0.0, f32::max)
        };
        // Where the ball is hit by the ray through a pixel, and where that ray goes on.
        let tangent = (1.5f32 * 0.5).tan();
        let bounce = |x: f32, y: f32| {
            let ndc = glam::vec2(x + 0.5, y + 0.5) / SIDE as f32 * 2.0 - 1.0;
            let ray = glam::vec3(ndc.x * tangent, -ndc.y * tangent, -1.0).normalize();
            let along = ray.dot(middle);
            let root = along * along - middle.length_squared() + radius * radius;
            (root > 0.0).then(|| {
                let at = ray * (along - root.sqrt());
                (at, ray.reflect((at - middle) / radius))
            })
        };
        let brighter = |plain: &[u8], shiny: &[u8]| -> Vec<i32> {
            let more = plain.iter().zip(shiny);
            let more = more.map(|(a, b)| i32::from(*b) - i32::from(*a));
            more.step_by(4).collect()
        };
        let lamp = glam::vec3(1.5, 1.8, 0.6);
        let axis = (middle - lamp).normalize();
        let right = axis.any_orthonormal_vector();
        for (kind, params, source) in [
            (KIND_POINT, [0.0; 4], 0.0),
            (KIND_POINT, [0.0; 4], 0.3),
            (KIND_SPOT, [0.9, 0.3, 0.0, 0.0], 0.0),
            (KIND_RECT, [0.0, 0.0, 0.4, 0.2], 0.0),
            (KIND_DISK, [0.0, 0.0, 0.3, 0.3], 0.0),
        ] {
            let light = |specular| GpuLocalLight {
                position_range: lamp.extend(9.0).to_array(),
                color_intensity: [1.0, 1.0, 1.0, 1.0],
                direction_kind: axis.extend(kind).to_array(),
                params,
                axis: right.extend(source).to_array(),
                clip_middle: [0.0, 0.0, 0.0, specular],
                clip_half: [0.0; 4],
            };
            let plain = look(light(0.0), true);
            let shiny = look(light(1.0), true);
            let more = brighter(&plain, &shiny);
            assert!(more.iter().all(|m| *m >= 0), "{kind} {source}");
            let brightest = (0..more.len()).max_by_key(|i| more[*i]).unwrap();
            assert!(more[brightest] > 8, "{kind} {source}: {}", more[brightest]);
            // The brightest pixel shows the lamp: the ray that bounces off there goes to it.
            let seen = [brightest as u32 % SIDE, brightest as u32 / SIDE].map(|v| v as f32);
            let (at, way) = bounce(seen[0], seen[1]).unwrap();
            let off = way.angle_between(lamp - at).to_degrees();
            // As wide as the lamp is from there, and a pixel or two.
            let wide = (params[2].hypot(params[3]).max(source) / lamp.distance(at)).atan();
            assert!(off < 8.0 + wide.to_degrees(), "{kind} {source}: {off}");
            // Half as strong is less, and a matte ball has none.
            let half = look(light(0.5), true);
            assert!(half[brightest * 4] < shiny[brightest * 4]);
            assert!(half[brightest * 4] > plain[brightest * 4]);
            assert_eq!(look(light(1.0), false), look(light(0.0), false));
        }

        // The highlight has the shape of the lamp.
        let glow = |kind, params, source, power| {
            let light = |specular| GpuLocalLight {
                position_range: lamp.extend(9.0).to_array(),
                color_intensity: [1.0, 1.0, 1.0, power],
                direction_kind: axis.extend(kind).to_array(),
                params,
                axis: right.extend(source).to_array(),
                clip_middle: [0.0, 0.0, 0.0, specular],
                clip_half: [0.0; 4],
            };
            brighter(&look(light(0.0), true), &look(light(1.0), true))
        };
        let up = right.cross(axis);
        for (kind, half, power) in [
            (KIND_RECT, glam::vec2(1.5, 0.15), 3.0),
            (KIND_RECT, glam::vec2(0.15, 1.5), 3.0),
            (KIND_DISK, glam::vec2(1.0, 1.0), 25.0),
        ] {
            let more = glow(kind, [0.0, 0.0, half.x, half.y], 0.0, power);
            let most = *more.iter().max().unwrap();
            // Fine enough steps to compare, and not cut off.
            assert!((20..230).contains(&most), "{kind} {half}: {most}");
            let (mut on, mut off) = (0, 0);
            for (i, more) in (0..).zip(more) {
                let Some((at, way)) = bounce((i % SIDE) as f32, (i / SIDE) as f32) else {
                    continue;
                };
                // Where that ray meets the plane of the lamp, in halves of the lamp.
                let along = (lamp - at).dot(axis) / way.dot(axis);
                let hit = at + way * along - lamp;
                let hit = glam::vec2(hit.dot(right), hit.dot(up));
                let far = if kind == KIND_DISK {
                    hit.length() - half.x
                } else {
                    (hit.abs() - half).max_element()
                };
                if way.dot(axis) < -0.1 && far < -0.05 {
                    on += 1;
                    assert!(more * 10 > most * 3, "{kind} {half} {i}: {more} of {most}");
                } else if way.dot(axis) < -0.1 && far > 2.0 {
                    off += 1;
                    assert!(more * 10 < most * 3, "{kind} {half} {i}: {more} of {most}");
                }
            }
            assert!(on > 4 && off > 100, "{kind} {half}: {on} {off}");
        }
        // The light of a larger lamp is spread.
        let brightest = |source| glow(KIND_POINT, [0.0; 4], source, 1.0).into_iter().max();
        assert!(brightest(0.4) < brightest(0.0));
        // At the edge of the cone of a spot there is less of it.
        let edge = glow(KIND_SPOT, [1.05, 0.95, 0.0, 0.0], 0.0, 1.0);
        assert!(edge.into_iter().max().map(|m| m * 3 / 2) < brightest(0.0));
    }

    /// A cut-out of which a fifth is there shows a fifth at any distance: it neither goes away nor
    /// closes when many texels fall on a pixel.
    #[test]
    fn a_cut_out_covers_as_much_from_afar() {
        let Some(device) = crate::mesh_textures::tests::device() else {
            return;
        };
        // Squares of 8 texels, one in five of them.
        let side = 320;
        let texel = |i: u32| {
            let there = (i % side / 8 + i / side / 8 * 2).is_multiple_of(5);
            [255, 255, 255, if there { 255 } else { 0 }]
        };
        let image =
            axiom_animation::Texture::new(side, side, (0..side * side).flat_map(texel).collect());
        let ball = ball();
        // The part of the view that a sheet over all of it covers.
        let covered = |alpha, texels_per_pixel: f32| {
            let mut frame = ball.render_frame().meshes.remove(0);
            let mut asset = axiom_animation::Asset::clone(&frame.asset);
            asset.key = "sheet".into();
            asset.vertices = vec![];
            asset.indices = vec![0, 1, 2, 0, 2, 3];
            asset.textures = vec![image.clone()];
            let material = &mut asset.materials[0];
            (material.first_index, material.index_count) = (0, 6);
            material.color = [1.0; 4];
            material.texture = Some(0);
            material.alpha = alpha;
            material.pbr.unlit = true;
            let half = (1.5f32 * 0.5).tan();
            let repeats = texels_per_pixel * SIDE as f32 / side as f32;
            let corners = [[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]];
            let corners = corners.map(glam::Vec2::from);
            let sheet = corners.map(|at| axiom_animation::SkinnedVertex {
                position: ((at * 2.0 - 1.0) * half).extend(-1.0),
                normal: glam::Vec3::Z,
                uv: at * repeats,
                tangent: [1.0, 0.0, 0.0, 1.0],
                uv1: glam::Vec2::ZERO,
            });
            frame.vertices = Arc::new(sheet.to_vec());
            frame.asset = Arc::new(asset);
            frame.model = glam::Mat4::IDENTITY;
            frame.static_geometry = true;
            let (pixels, _) = picture(&device, &[vec![frame]], How::Camera(0));
            let there = pixels.iter().step_by(4).filter(|red| **red > 127).count();
            there as f32 / (SIDE * SIDE) as f32
        };
        assert_eq!(covered(AlphaMode::Opaque, 6.0), 1.0);
        for texels in [1.5, 6.0, 23.7, 47.3] {
            let part = covered(AlphaMode::Mask(0.5), texels);
            assert!((0.18..0.22).contains(&part), "{texels}: {part}");
        }
    }

    /// Only what differs in nothing but its place is drawn together.
    #[test]
    fn meshes_that_look_different_are_drawn_alone() {
        let Some((device, queue)) = crate::mesh_textures::tests::device() else {
            return;
        };
        let mut meshes = renderer(&device, &queue);
        let ball = ball();
        let mut asset = axiom_animation::Asset::clone(&ball.render_frame().meshes.remove(0).asset);
        asset.materials[0].pbr.has_uv1 = true;
        // A second part, so that one can be hidden.
        asset.materials.push(asset.materials[0].clone());
        let asset = Arc::new(asset);
        let frame = |change: &dyn Fn(&mut MeshFrame)| {
            let mut frame = ball.render_frame().meshes.remove(0);
            frame.static_geometry = true;
            frame.asset = asset.clone();
            change(&mut frame);
            frame
        };
        let baked = |name: &str, x: f32| {
            let mut lightmap = Arc::unwrap_or_clone(lightmap(&[name]));
            lightmap.layers[0].scale_offset[2] = x;
            Some(Arc::new(lightmap))
        };
        let moved = |f: &mut MeshFrame| f.model = glam::Mat4::from_translation(glam::Vec3::X);
        let frames = [
            frame(&|_| {}),
            frame(&moved),
            frame(&|f| f.material = Some("other".into())),
            frame(&|f| f.hidden = [1, 0, 0, 0]),
            frame(&|f| f.hidden = [2, 0, 0, 0]),
            frame(&|f| f.surface = Some(Default::default())),
            frame(&|f| f.lightmap = baked("alike_a", 0.0)),
            frame(&|f| f.lightmap = baked("alike_b", 0.0)),
            frame(&|f| f.lightmap = baked("alike_a", 0.5)),
            frame(&|f| {
                moved(f);
                f.lightmap = baked("alike_a", 0.0);
            }),
            frame(&|f| f.static_geometry = false),
            frame(&|f| f.hidden = [3, 0, 0, 0]),
            frame(&|f| f.hidden = [3, 0, 0, 0]),
            frame(&moved),
        ];
        let image = |bytes_hash| {
            Arc::new(crate::ibl::EquirectImage {
                width: 1,
                height: 1,
                rgba16f: vec![0; 4],
                file_sig: 0,
                bytes_hash,
            })
        };
        let images = [image(1), image(2)];
        let mut load = |path: &str| {
            crate::ibl::AtlasLoad::Ready(images[usize::from(path.contains("alike_b"))].clone())
        };
        meshes
            .prepare(
                &device,
                &queue,
                &frames,
                &Default::default(),
                true,
                &BTreeMap::new(),
                &mut load,
                &|_| false,
            )
            .unwrap();
        let alike: Vec<_> = meshes.active.iter().map(|a| a.alike).collect();
        assert_eq!(alike, [0, 0, 2, 3, 4, 5, 6, 7, 8, 6, 10, 11, 12, 0]);
        // Those that are drawn together share their uniforms.
        let slots: Vec<_> = meshes.active.iter().map(|a| a.first).collect();
        assert_eq!(slots, [0, 0, 2, 4, 5, 6, 8, 10, 12, 8, 14, 16, 16, 0]);

        // Together only as far as twice the distance of the nearest, or 2 m. Those at negative
        // places look different.
        let mut runs = |distances: &[f32]| {
            let other = |x: f32| (x < 0.0).then(|| "other".to_string());
            let frames = distances.iter().map(|x| frame(&|f| f.material = other(*x)));
            let frames: Vec<_> = frames.collect();
            let (none, images) = (Default::default(), BTreeMap::new());
            meshes
                .prepare(
                    &device,
                    &queue,
                    &frames,
                    &none,
                    true,
                    &images,
                    &mut load,
                    &|_| false,
                )
                .unwrap();
            for (active, x) in meshes.active.iter_mut().zip(distances) {
                active.model = glam::Mat4::from_translation(glam::Vec3::X * *x);
                active.bounds = Default::default();
            }
            meshes.sort_near_first(&device, &queue, [glam::Vec3::ZERO].into_iter());
            let runs = (meshes.near_first).chunk_by(|a, b| a.alike == b.alike && a.from == b.from);
            runs.map(|run| run.iter().map(|near| near.active).collect())
                .collect::<Vec<Vec<u32>>>()
        };
        assert_eq!(runs(&[9.0, 5.0, 10.1, 10.0]), [vec![1, 0, 3], vec![2]]);
        assert_eq!(runs(&[0.1, 2.0, 2.1, 0.0]), [vec![3, 0, 1], vec![2]]);
        // Whatever begins nearer is drawn first.
        assert_eq!(runs(&[9.0, -7.0, 5.0]), [vec![2, 0], vec![1]]);
        assert_eq!(runs(&[9.0, -4.0, 5.0]), [vec![1], vec![2, 0]]);
        device.poll(wgpu::Maintain::Wait);
    }

    #[test]
    fn parts_that_follow_each_other_are_one_draw() {
        let join =
            |parts: &[std::ops::Range<u32>]| -> Vec<_> { joined(parts.iter().cloned()).collect() };
        assert_eq!(join(&[0..6, 6..9, 9..9, 9..12, 20..26]), [0..12, 20..26]);
        assert_eq!(join(&[0..6, 9..12, 12..15]), [0..6, 9..15]);
        assert_eq!(join(&[6..9, 0..6]), [6..9, 0..6]);
        assert_eq!(join(&[0..0, 3..3]), []);
    }

    #[test]
    fn only_opaque_primitives_cast_sun_shadows() {
        assert!(casts_shadow(None, AlphaMode::Opaque));
        assert!(!casts_shadow(None, AlphaMode::Mask(0.5)));
        assert!(!casts_shadow(None, AlphaMode::Blend));
        assert!(casts_shadow(Some(Alpha::Inherit), AlphaMode::Opaque));
        assert!(!casts_shadow(Some(Alpha::Inherit), AlphaMode::Blend));
        // A surface material's own alpha wins over the primitive's.
        assert!(casts_shadow(Some(Alpha::Opaque), AlphaMode::Blend));
        for alpha in [Alpha::Mask, Alpha::Blend, Alpha::Additive, Alpha::Multiply] {
            assert!(!casts_shadow(Some(alpha), AlphaMode::Opaque));
        }
    }
}
