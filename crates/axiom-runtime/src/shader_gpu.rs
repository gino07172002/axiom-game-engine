//! GPU material cache. Replacement pipelines and uniforms are staged as one revision.
use crate::material_values::{FrameMaterials, MaterialValues};
use crate::shader::{self, Alpha, Prepared, PreparedMaterial, SceneInputs};
use anyhow::Result;
use bytemuck::{Pod, Zeroable};
use std::{collections::BTreeMap, sync::Arc};

const STRIDE: u32 = 256;
/// What a mesh with [`SceneInputs`] needs of a device.
pub(crate) const MAX_BIND_GROUPS: u32 = 5;
pub(crate) const MAX_SAMPLED_TEXTURES: u32 = 22;
/// Each program is built for cube and mesh layouts x 4 blend modes x 2 cull modes.
pub const PIPELINES_PER_PROGRAM: usize = 16;
/// Distinct hooks one book can hold: `shader::MAX_PROGRAMS` custom + the built-ins.
const MAX_BOOK_PROGRAMS: usize = 19;
/// Programs the cache holds: the active book in BOTH colour formats (HDR worlds keep the LDR
/// variants so a live edit's LDR fallback compiles only the hooks it introduces), plus two
/// retained for undo.
const MAX_CACHED_PROGRAMS: usize = 2 * MAX_BOOK_PROGRAMS + 2;
/// Explicit bound on live render pipelines owned by the material cache.
pub const MAX_PIPELINE_VARIANTS: usize = MAX_CACHED_PROGRAMS * PIPELINES_PER_PROGRAM;

/// Result of the last `prepare` (observable through `observe` -> `shader_gpu`).
#[derive(Clone, Copy, Debug, Default, serde::Serialize)]
pub struct PrepareStats {
    pub compiled_programs: usize,
    pub active_programs: usize,
    pub cached_programs: usize,
    pub pipelines: usize,
    pub prepare_ms: f64,
    pub total_compiled: u64,
    /// Custom material textures uploaded by the last `prepare` (0 when only the format changed).
    pub uploaded_textures: usize,
    /// Materials written since the start because a frame showed other values of them.
    pub value_uploads: u64,
    /// Whether this GPU has room for `axiom_lightmap_light` and `axiom_scene_behind`. Without,
    /// they see no lightmap and the light of the surroundings.
    pub scene_inputs: bool,
}

fn upload_shader_tex(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    width: u32,
    height: u32,
    rgba: &[u8],
) -> wgpu::TextureView {
    let tex = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("custom shader texture"),
        size: wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8UnormSrgb,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    queue.write_texture(
        wgpu::TexelCopyTextureInfo {
            texture: &tex,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        rgba,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(width * 4),
            rows_per_image: Some(height),
        },
        wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
    );
    tex.create_view(&Default::default())
}

#[repr(C, align(16))]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Uniform {
    tint: [f32; 4],
    params: [f32; shader::PARAMETER_SLOTS],
    alpha: [f32; 4],
}

impl Uniform {
    fn of(m: &PreparedMaterial, values: &MaterialValues) -> Self {
        let mode = match m.alpha {
            Alpha::Inherit => -1.0,
            Alpha::Opaque => 0.0,
            Alpha::Mask => 1.0,
            Alpha::Blend | Alpha::Additive | Alpha::Multiply => 2.0,
        };
        let blend = match m.alpha {
            Alpha::Additive => 1.0,
            Alpha::Multiply => 2.0,
            _ => 0.0,
        };
        Self {
            tint: values.tint,
            params: values.parameters,
            alpha: [mode, m.cutoff, blend, 0.0],
        }
    }
}

pub struct GpuMaterial {
    shader: Arc<Program>,
    pub alpha: Alpha,
    pub double_sided: Option<bool>,
    pub offset: u32,
    /// Per-material bind group when custom textures are bound; `None` shares `ShaderGpu::bind`.
    pub bind: Option<wgpu::BindGroup>,
}
impl GpuMaterial {
    /// Whether a mesh that has it samples its lightmap.
    pub(crate) fn reads_lightmap(&self) -> bool {
        self.shader.inputs.lightmap
    }
    /// Whether it reads the picture behind it.
    pub(crate) fn sees_behind(&self) -> bool {
        self.shader.inputs.behind
    }
    pub fn pipeline(&self, mesh: bool, blend: bool, double_sided: bool) -> &wgpu::RenderPipeline {
        let variants = if mesh {
            &self.shader.mesh
        } else {
            &self.shader.cube
        };
        &variants[(if !blend {
            0
        } else {
            match self.alpha {
                Alpha::Additive => 2,
                Alpha::Multiply => 3,
                _ => 1,
            }
        }) * 2
            + usize::from(double_sided)]
    }
}

pub(crate) struct Program {
    cube: Vec<wgpu::RenderPipeline>,
    mesh: Vec<wgpu::RenderPipeline>,
    /// What it was compiled with.
    inputs: SceneInputs,
    #[cfg(test)]
    _drop_hook: Option<crate::jobs::DropHook>,
}

pub struct ShaderGpu {
    compiler: Compiler,
    layout: wgpu::BindGroupLayout,
    uniforms: wgpu::Buffer,
    default_tex: wgpu::TextureView,
    sampler: wgpu::Sampler,
    pub bind: wgpu::BindGroup,
    pub(crate) behind_layout: wgpu::BindGroupLayout,
    nothing_behind: wgpu::BindGroup,
    active: Option<Arc<Prepared>>,
    /// The materials whose uniforms hold other values than those of `active`.
    shown: FrameMaterials,
    programs: BTreeMap<String, Arc<Program>>,
    /// Compiled programs keyed by (HDR colour target, WGSL hook text), shared by ids with the
    /// same source and retained across revisions; value is (program, last use clock).
    cache: BTreeMap<(bool, String), (Arc<Program>, u64)>,
    clock: u64,
    pub stats: PrepareStats,
    pub materials: BTreeMap<String, GpuMaterial>,
    /// Build and use the pipelines for `hdr::HDR_FORMAT` (set by the renderer before `prepare`);
    /// `prepared_hdr` = the target of the active programs.
    pub hdr: bool,
    prepared_hdr: bool,
}
impl ShaderGpu {
    /// Binds all that the pipelines of `m` read after the groups of the geometry. `lightmaps`:
    /// the atlases of a mesh; None for cubes. `behind`: `SceneBehind::group`, for a blended
    /// surface of a camera.
    pub(crate) fn bind_material(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        m: &GpuMaterial,
        lightmaps: Option<&wgpu::BindGroup>,
        behind: Option<&wgpu::BindGroup>,
    ) {
        let own = m.bind.as_ref().unwrap_or(&self.bind);
        let behind = behind.unwrap_or(&self.nothing_behind);
        let inputs = m.shader.inputs.any();
        match lightmaps {
            Some(lightmaps) => {
                pass.set_bind_group(2, own, &[m.offset]);
                if inputs {
                    pass.set_bind_group(3, lightmaps, &[]);
                    pass.set_bind_group(4, behind, &[]);
                }
            }
            None => {
                pass.set_bind_group(1, own, &[m.offset]);
                if inputs {
                    pass.set_bind_group(2, behind, &[]);
                }
            }
        }
    }
    /// Whether a material sees the picture behind it.
    pub(crate) fn sees_behind(&self) -> bool {
        self.materials.values().any(GpuMaterial::sees_behind)
    }
    pub fn new(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        format: wgpu::TextureFormat,
        scene: &wgpu::BindGroupLayout,
        mesh_layouts: [&wgpu::BindGroupLayout; 3],
    ) -> Self {
        crate::hdr_build::install_error_handler(device);
        let size = std::num::NonZeroU64::new(std::mem::size_of::<Uniform>() as u64);
        let tex_entry = |binding: u32| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: true },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        };
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("surface material parameters"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: true,
                        min_binding_size: size,
                    },
                    count: None,
                },
                tex_entry(1),
                tex_entry(2),
                tex_entry(3),
                tex_entry(4),
                wgpu::BindGroupLayoutEntry {
                    binding: 5,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let uniforms = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("surface material bank"),
            size: shader::MAX_MATERIALS as u64 * u64::from(STRIDE),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let default_tex = upload_shader_tex(device, queue, 1, 1, &[255, 255, 255, 255]);
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("custom shader sampler"),
            address_mode_u: wgpu::AddressMode::Repeat,
            address_mode_v: wgpu::AddressMode::Repeat,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("surface material bank"),
            layout: &layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                        buffer: &uniforms,
                        offset: 0,
                        size,
                    }),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&default_tex),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::TextureView(&default_tex),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: wgpu::BindingResource::TextureView(&default_tex),
                },
                wgpu::BindGroupEntry {
                    binding: 4,
                    resource: wgpu::BindingResource::TextureView(&default_tex),
                },
                wgpu::BindGroupEntry {
                    binding: 5,
                    resource: wgpu::BindingResource::Sampler(&sampler),
                },
            ],
        });
        let pipeline_layout = |layouts: &[&wgpu::BindGroupLayout]| {
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("surface pipeline layout"),
                bind_group_layouts: layouts,
                push_constant_ranges: &[],
            })
        };
        let [camera, mesh, lightmaps] = mesh_layouts;
        let behind = crate::scene_behind::layout(device);
        let limits = device.limits();
        let room = limits.max_bind_groups >= MAX_BIND_GROUPS
            && limits.max_sampled_textures_per_shader_stage >= MAX_SAMPLED_TEXTURES;
        Self {
            compiler: Compiler {
                format,
                cube: pipeline_layout(&[scene, &layout]),
                mesh: pipeline_layout(&[camera, mesh, &layout]),
                with_inputs: room.then(|| {
                    [
                        pipeline_layout(&[scene, &layout, &behind]),
                        pipeline_layout(&[camera, mesh, &layout, lightmaps, &behind]),
                    ]
                }),
            },
            nothing_behind: crate::scene_behind::none(device, &behind),
            behind_layout: behind,
            layout,
            uniforms,
            default_tex,
            sampler,
            bind,
            active: None,
            shown: FrameMaterials::default(),
            programs: BTreeMap::new(),
            cache: BTreeMap::new(),
            clock: 0,
            stats: PrepareStats {
                scene_inputs: room,
                ..Default::default()
            },
            materials: BTreeMap::new(),
            hdr: false,
            prepared_hdr: false,
        }
    }

    pub fn prepare(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        book: &Arc<Prepared>,
    ) -> Result<()> {
        // Never compile `Rgba16Float` HDR material variants inline on the render/main thread (even
        // when a live edit arrives via `prepare_gpu` while HDR is active): only switch to HDR once
        // every program in `book` is already cached by `PostBuild`'s background worker; otherwise
        // prepare the surface-format (LDR) pipelines and let `PostBuild` build HDR off-thread.
        let use_hdr = self.hdr && book.programs.values().all(|hook| self.has_hdr_cached(hook));
        let same_book = self
            .active
            .as_ref()
            .is_some_and(|active| Arc::ptr_eq(active, book));
        if same_book && self.prepared_hdr == use_hdr {
            self.hdr = use_hdr;
            return Ok(());
        }
        let started = std::time::Instant::now();
        let distinct = book
            .programs
            .values()
            .collect::<std::collections::BTreeSet<_>>()
            .len();
        if distinct > MAX_BOOK_PROGRAMS {
            return Err(axiom_core::Diagnostic::error(
                "shader_variant_budget",
                "/resources/render.shaders/shaders",
                format!("{distinct} distinct programs; budget is {MAX_BOOK_PROGRAMS}"),
            ));
        }
        let mut compiled = 0;
        let mut uploaded_textures = 0;
        let mut programs = BTreeMap::new();
        let mut hit_keys: Vec<(bool, String)> = Vec::new();
        let mut newly_compiled: BTreeMap<String, Arc<Program>> = BTreeMap::new();
        for (id, hook) in &book.programs {
            let key = (use_hdr, hook.clone());
            let program = if let Some((p, _)) = self.cache.get(&key) {
                hit_keys.push(key);
                p.clone()
            } else if let Some(p) = newly_compiled.get(hook) {
                p.clone()
            } else {
                debug_assert!(
                    !use_hdr,
                    "HDR variants must be compiled by PostBuild, never inline in prepare"
                );
                match self.compile(device, id, hook) {
                    Ok(p) => {
                        let p = Arc::new(p);
                        compiled += 1;
                        newly_compiled.insert(hook.clone(), p.clone());
                        p
                    }
                    Err(err) => {
                        // Move BOTH `programs` and `newly_compiled` off the render thread so no
                        // freshly compiled prefix `Arc<Program>` can drop its last reference here,
                        // while leaving `self.cache` and `self.clock` completely untouched.
                        if !programs.is_empty() || !newly_compiled.is_empty() {
                            crate::jobs::drop_off_thread((programs, newly_compiled));
                        }
                        return Err(err);
                    }
                }
            };
            programs.insert(id.clone(), program);
        }
        // All hooks validated cleanly: now commit LRU timestamps and insert newly compiled entries.
        self.clock += 1;
        for key in hit_keys {
            if let Some((_, used)) = self.cache.get_mut(&key) {
                *used = self.clock;
            }
        }
        for (hook, p) in newly_compiled {
            self.cache.insert((use_hdr, hook), (p, self.clock));
        }
        // Retain unused programs (undo/redo, re-added materials) within the variant budget,
        // least recently used first out. Both formats of every hook of `book` are protected:
        // HDR variants for scene-probe capture and the HDR view, LDR variants so an HDR-world
        // edit's fallback recompiles only new hooks. Evicted entries drop off the render thread.
        let book_hooks: std::collections::BTreeSet<&str> =
            book.programs.values().map(String::as_str).collect();
        while self.cache.len() > MAX_CACHED_PROGRAMS {
            let oldest = self
                .cache
                .iter()
                .filter(|((_, h), (_, used))| {
                    *used != self.clock && !book_hooks.contains(h.as_str())
                })
                .min_by_key(|(_, (_, used))| *used)
                .or_else(|| {
                    self.cache
                        .iter()
                        .filter(|(_, (_, used))| *used != self.clock)
                        .min_by_key(|(_, (_, used))| *used)
                })
                .map(|(hook, _)| hook.clone());
            match oldest {
                Some(hook) => {
                    if let Some((evicted, _)) = self.cache.remove(&hook) {
                        crate::jobs::drop_off_thread(evicted);
                    }
                }
                None => break,
            }
        }
        let mut upload = vec![0_u8; book.materials.len() * STRIDE as usize];
        let mut materials = BTreeMap::new();
        // Same book, only the colour format changed: its textures are identical, so keep the
        // material bind groups instead of re-uploading every texture on the render thread.
        let mut reuse = if same_book {
            std::mem::take(&mut self.materials)
        } else {
            BTreeMap::new()
        };
        for (i, (id, m)) in book.materials.iter().enumerate() {
            let offset = i as u32 * STRIDE;
            let uniform = Uniform::of(m, &MaterialValues::authored(m));
            let bytes = bytemuck::bytes_of(&uniform);
            upload[offset as usize..offset as usize + bytes.len()].copy_from_slice(bytes);
            let reused_bind = reuse.get_mut(id).and_then(|old| old.bind.take());
            let mat_bind = if reused_bind.is_some() {
                reused_bind
            } else if m.textures.iter().any(Option::is_some) {
                uploaded_textures += m.textures.iter().flatten().count();
                let views: [Option<wgpu::TextureView>; 4] = std::array::from_fn(|slot| {
                    m.textures[slot]
                        .as_ref()
                        .map(|t| upload_shader_tex(device, queue, t.width, t.height, &t.rgba))
                });
                let size = std::num::NonZeroU64::new(std::mem::size_of::<Uniform>() as u64);
                Some(device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("custom shader material textures"),
                    layout: &self.layout,
                    entries: &[
                        wgpu::BindGroupEntry {
                            binding: 0,
                            resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                                buffer: &self.uniforms,
                                offset: 0,
                                size,
                            }),
                        },
                        wgpu::BindGroupEntry {
                            binding: 1,
                            resource: wgpu::BindingResource::TextureView(
                                views[0].as_ref().unwrap_or(&self.default_tex),
                            ),
                        },
                        wgpu::BindGroupEntry {
                            binding: 2,
                            resource: wgpu::BindingResource::TextureView(
                                views[1].as_ref().unwrap_or(&self.default_tex),
                            ),
                        },
                        wgpu::BindGroupEntry {
                            binding: 3,
                            resource: wgpu::BindingResource::TextureView(
                                views[2].as_ref().unwrap_or(&self.default_tex),
                            ),
                        },
                        wgpu::BindGroupEntry {
                            binding: 4,
                            resource: wgpu::BindingResource::TextureView(
                                views[3].as_ref().unwrap_or(&self.default_tex),
                            ),
                        },
                        wgpu::BindGroupEntry {
                            binding: 5,
                            resource: wgpu::BindingResource::Sampler(&self.sampler),
                        },
                    ],
                }))
            } else {
                None
            };
            materials.insert(
                id.clone(),
                GpuMaterial {
                    shader: programs[&m.shader].clone(),
                    alpha: m.alpha,
                    double_sided: m.double_sided,
                    offset,
                    bind: mat_bind,
                },
            );
        }
        if !upload.is_empty() {
            queue.write_buffer(&self.uniforms, 0, &upload);
        }
        self.shown = FrameMaterials::default();
        let old_programs = std::mem::replace(&mut self.programs, programs);
        let mut old_materials = std::mem::replace(&mut self.materials, materials);
        // Shells of reused materials still hold the previous format's programs.
        old_materials.append(&mut reuse);
        if !old_programs.is_empty() || !old_materials.is_empty() {
            // Move retired active maps off the render thread so any evicted `Arc<Program>` whose
            // last strong reference lived in `self.programs`/`self.materials` destroys off-thread.
            crate::jobs::drop_off_thread((old_programs, old_materials));
        }
        self.active = Some(book.clone());
        self.hdr = use_hdr;
        self.prepared_hdr = use_hdr;
        self.stats = PrepareStats {
            compiled_programs: compiled,
            uploaded_textures,
            active_programs: self.programs.len(),
            cached_programs: self.cache.len(),
            pipelines: self.cache.len() * PIPELINES_PER_PROGRAM,
            prepare_ms: started.elapsed().as_secs_f64() * 1000.0,
            total_compiled: self.stats.total_compiled + compiled as u64,
            value_uploads: self.stats.value_uploads,
            scene_inputs: self.stats.scene_inputs,
        };
        Ok(())
    }

    /// Makes the materials of `book` show what `frame` has of them, and the others their
    /// authored values; only those that differ from the last frame are written.
    pub(crate) fn show(
        &mut self,
        queue: &wgpu::Queue,
        book: &Arc<Prepared>,
        frame: &FrameMaterials,
    ) {
        let active = self.active.as_ref();
        if self.shown == *frame || !active.is_some_and(|active| Arc::ptr_eq(active, book)) {
            return;
        }
        for (index, material) in book.materials.values().enumerate() {
            let values = frame.get(index);
            if values == self.shown.get(index) {
                continue;
            }
            let authored = MaterialValues::authored(material);
            let uniform = Uniform::of(material, values.unwrap_or(&authored));
            let offset = index as u64 * u64::from(STRIDE);
            queue.write_buffer(&self.uniforms, offset, bytemuck::bytes_of(&uniform));
            self.stats.value_uploads += 1;
        }
        self.shown.clone_from(frame);
    }

    fn compile(&self, device: &wgpu::Device, id: &str, hook: &str) -> Result<Program> {
        let scope =
            crate::hdr_build::ThreadErrorScope::begin(crate::hdr_build::scope_mask::VALIDATION);
        let inputs = self.compiler.inputs(hook);
        let cube = self
            .compiler
            .variants(device, id, hook, (false, inputs), false);
        let mesh = self
            .compiler
            .variants(device, id, hook, (true, inputs), false);
        if let Some(err) = scope.finish() {
            crate::jobs::drop_off_thread((cube, mesh));
            let message = err.to_string();
            let compact = message
                .lines()
                .take(14)
                .collect::<Vec<_>>()
                .join("\n")
                .chars()
                .take(1400)
                .collect::<String>();
            return Err(axiom_core::Diagnostic::error(
                "shader_pipeline",
                shader::shader_path(id),
                compact,
            ));
        }
        Ok(Program {
            cube,
            mesh,
            inputs,
            #[cfg(test)]
            _drop_hook: None,
        })
    }
}

/// Pipeline layouts and surface format of the material programs; cloned into the HDR build
/// worker (`hdr_build`) so it can compile HDR variants off the main thread.
#[derive(Clone)]
pub(crate) struct Compiler {
    pub(crate) format: wgpu::TextureFormat,
    pub(crate) cube: wgpu::PipelineLayout,
    pub(crate) mesh: wgpu::PipelineLayout,
    /// The two for a hook with [`SceneInputs`]. None: the GPU has no room for them.
    pub(crate) with_inputs: Option<[wgpu::PipelineLayout; 2]>,
}

impl Compiler {
    fn inputs(&self, hook: &str) -> SceneInputs {
        match self.with_inputs {
            Some(_) => SceneInputs::of(hook),
            None => SceneInputs::default(),
        }
    }

    /// The HDR program of `hook`, without an error scope (worker thread: scopes are per
    /// device in wgpu 24). The hook already compiled for the surface format, and only the
    /// colour format differs.
    pub(crate) fn hdr_program(&self, device: &wgpu::Device, id: &str, hook: &str) -> Program {
        let inputs = self.inputs(hook);
        Program {
            cube: self.variants(device, id, hook, (false, inputs), true),
            mesh: self.variants(device, id, hook, (true, inputs), true),
            inputs,
            #[cfg(test)]
            _drop_hook: None,
        }
    }

    fn variants(
        &self,
        device: &wgpu::Device,
        id: &str,
        hook: &str,
        (mesh, inputs): (bool, SceneInputs),
        hdr: bool,
    ) -> Vec<wgpu::RenderPipeline> {
        let vertex = if mesh { "vertex_main" } else { "vs_main" };
        let layout = match &self.with_inputs {
            Some(layouts) if inputs.any() => &layouts[usize::from(mesh)],
            _ if mesh => &self.mesh,
            _ => &self.cube,
        };
        // The same assembly CPU validation checks (`shader::validate_hook`).
        let (source, _) = shader::material_module(mesh, hook, inputs);
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some(id),
            source: wgpu::ShaderSource::Wgsl(source.into()),
        });
        let triangle = [crate::mesh_render::mesh_vertex_layout()];
        let cube = crate::render::cube_vertex_layouts();
        let buffers = if mesh {
            triangle.as_slice()
        } else {
            cube.as_slice()
        };
        let mut variants = Vec::with_capacity(8);
        for blend_mode in 0..4 {
            let blend = blend_mode != 0;
            for double_sided in [false, true] {
                variants.push(
                    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                        label: Some(id),
                        layout: Some(layout),
                        vertex: wgpu::VertexState {
                            module: &module,
                            entry_point: Some(vertex),
                            compilation_options: Default::default(),
                            buffers,
                        },
                        fragment: Some(wgpu::FragmentState {
                            module: &module,
                            entry_point: Some("fs_surface"),
                            compilation_options: Default::default(),
                            targets: &[Some(wgpu::ColorTargetState {
                                format: if hdr {
                                    crate::hdr::HDR_FORMAT
                                } else {
                                    self.format
                                },
                                blend: match blend_mode {
                                    0 => None,
                                    2 => Some(wgpu::BlendState {
                                        color: wgpu::BlendComponent {
                                            src_factor: wgpu::BlendFactor::SrcAlpha,
                                            dst_factor: wgpu::BlendFactor::One,
                                            operation: wgpu::BlendOperation::Add,
                                        },
                                        alpha: wgpu::BlendComponent::OVER,
                                    }),
                                    3 => Some(wgpu::BlendState {
                                        color: wgpu::BlendComponent {
                                            src_factor: wgpu::BlendFactor::Dst,
                                            dst_factor: wgpu::BlendFactor::Zero,
                                            operation: wgpu::BlendOperation::Add,
                                        },
                                        alpha: wgpu::BlendComponent::OVER,
                                    }),
                                    _ => Some(wgpu::BlendState::ALPHA_BLENDING),
                                },
                                write_mask: wgpu::ColorWrites::ALL,
                            })],
                        }),
                        primitive: wgpu::PrimitiveState {
                            cull_mode: (!double_sided).then_some(wgpu::Face::Back),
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
        variants
    }
}

impl ShaderGpu {
    /// The active programs are `book`'s, prepared for HDR (nothing missing).
    pub(crate) fn prepared_hdr_for(&self, book: &Arc<Prepared>) -> bool {
        self.prepared_hdr && self.active.as_ref().is_some_and(|a| Arc::ptr_eq(a, book))
    }

    pub(crate) fn compiler(&self) -> Compiler {
        self.compiler.clone()
    }

    /// Allocation-free check whether `hook` already has an HDR variant cached (`cache.len() <= 32`).
    fn has_hdr_cached(&self, hook: &str) -> bool {
        self.cache
            .keys()
            .any(|(is_hdr, h)| *is_hdr && h.as_str() == hook)
    }

    /// Untruncated `(id, hook)` of `book`'s programs that have no HDR variant cached yet
    /// (used by main HDR `post_need` so it never reports false readiness).
    pub(crate) fn missing_hdr(&self, book: &Prepared) -> Vec<(String, String)> {
        let mut seen = std::collections::BTreeSet::new();
        book.programs
            .iter()
            .filter(|(_, hook)| !self.has_hdr_cached(hook) && seen.insert(hook.as_str()))
            .map(|(id, hook)| (id.clone(), hook.clone()))
            .collect()
    }

    /// Zero-allocation check whether any program referenced by `book.materials` lacks an HDR variant.
    pub(crate) fn has_missing_hdr_used(&self, book: &Prepared) -> bool {
        book.materials
            .values()
            .filter_map(|m| book.programs.get(&m.shader))
            .any(|hook| !self.has_hdr_cached(hook))
    }

    /// Untruncated `(id, hook)` of programs whose hook is referenced by `book.materials` and has
    /// no HDR variant cached yet (used by reflection-probe HDR capture in LDR worlds). Iterates
    /// `book.programs` in canonical shader-ID order so aliased shader IDs sharing the same hook
    /// ALWAYS select the exact same representative `(id, hook)` as [`Self::missing_hdr`].
    pub(crate) fn missing_hdr_used(&self, book: &Prepared) -> Vec<(String, String)> {
        let mut seen = std::collections::BTreeSet::new();
        book.programs
            .iter()
            .filter(|(_, hook)| {
                !self.has_hdr_cached(hook)
                    && book
                        .materials
                        .values()
                        .any(|m| book.programs.get(&m.shader) == Some(*hook))
                    && seen.insert(hook.as_str())
            })
            .map(|(id, hook)| (id.clone(), hook.clone()))
            .collect()
    }

    /// HDR programs compiled by the worker, as `(hook, program)`; enforces the
    /// `MAX_PIPELINE_VARIANTS` cache budget. Installs only hooks of `book` (results for a
    /// superseded book are dropped) and never evicts either format of `book`'s hooks, so
    /// valid worlds (at most `MAX_BOOK_PROGRAMS` distinct hooks, both formats fit in
    /// `MAX_CACHED_PROGRAMS`) never evict a variant the active book needs.
    /// Never overwrites an already-cached HDR variant, and moves every evicted entry, duplicate,
    /// and uninserted overflow tail off the render thread via `drop_off_thread`.
    pub(crate) fn install_hdr(&mut self, book: &Prepared, programs: Vec<(String, Program)>) {
        let max_programs = MAX_CACHED_PROGRAMS;
        let book_hooks: std::collections::BTreeSet<&str> =
            book.programs.values().map(String::as_str).collect();
        // Touch any already-cached HDR entries of `book` so LRU treats them as live this frame.
        for ((is_hdr, h), (_, used)) in &mut self.cache {
            if *is_hdr && book_hooks.contains(h.as_str()) {
                *used = self.clock;
            }
        }
        let mut iter = programs.into_iter();
        while let Some((hook, program)) = iter.next() {
            // Only `book`'s hooks are installed: a build finished for a superseded book carries
            // hooks the active book no longer uses, and caching them could evict its variants.
            if self.has_hdr_cached(&hook) || !book_hooks.contains(hook.as_str()) {
                crate::jobs::drop_off_thread(program);
                continue;
            }
            if self.cache.len() >= max_programs {
                // Evict order, never touching either format of `book`'s hooks: (1) LRU inactive
                // entry of a hook outside `book`, (2) LDR entry of a hook outside `book`, (3) HDR
                // entry of a hook outside `book`. An HDR-world live edit falls back to LDR and
                // must find the book's LDR variants cached (the cache holds both formats of a
                // full book, `MAX_CACHED_PROGRAMS`).
                let victim = self
                    .cache
                    .iter()
                    .filter(|((_, h), (_, used))| {
                        *used != self.clock && !book_hooks.contains(h.as_str())
                    })
                    .min_by_key(|(_, (_, used))| *used)
                    .or_else(|| {
                        self.cache
                            .iter()
                            .filter(|((is_hdr, h), _)| !*is_hdr && !book_hooks.contains(h.as_str()))
                            .min_by_key(|(_, (_, used))| *used)
                    })
                    .or_else(|| {
                        self.cache
                            .iter()
                            .filter(|((is_hdr, h), _)| *is_hdr && !book_hooks.contains(h.as_str()))
                            .min_by_key(|(_, (_, used))| *used)
                    })
                    .map(|(k, _)| k.clone());
                if let Some(k) = victim {
                    if let Some((evicted, _)) = self.cache.remove(&k) {
                        crate::jobs::drop_off_thread(evicted);
                    }
                } else {
                    crate::jobs::drop_off_thread(program);
                    let tail: Vec<_> = iter.collect();
                    if !tail.is_empty() {
                        crate::jobs::drop_off_thread(tail);
                    }
                    break;
                }
            }
            self.cache
                .insert((true, hook), (Arc::new(program), self.clock));
        }
        self.stats.cached_programs = self.cache.len();
        self.stats.pipelines = self.cache.len() * PIPELINES_PER_PROGRAM;
    }

    /// Returns the cached HDR pipeline for custom material `id` (whether the main view is HDR
    /// or LDR with worker-compiled HDR variants for reflection-probe capture).
    pub fn hdr_pipeline(
        &self,
        id: &str,
        mesh: bool,
        blend: bool,
        double_sided: bool,
    ) -> Option<(&wgpu::RenderPipeline, &GpuMaterial)> {
        let mat = self.materials.get(id)?;
        if self.prepared_hdr {
            return Some((mat.pipeline(mesh, blend, double_sided), mat));
        }
        let book = self.active.as_ref()?;
        let shader_id = &book.materials.get(id)?.shader;
        let hook = book.programs.get(shader_id)?;
        let (prog, _) = self.cache.get(&(true, hook.clone()))?;
        let variants = if mesh { &prog.mesh } else { &prog.cube };
        let idx = (if !blend {
            0
        } else {
            match mat.alpha {
                Alpha::Additive => 2,
                Alpha::Multiply => 3,
                _ => 1,
            }
        }) * 2
            + usize::from(double_sided);
        Some((&variants[idx], mat))
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// Materials whose uniforms can be read back.
    pub(crate) struct Bank<'a> {
        device: &'a wgpu::Device,
        queue: &'a wgpu::Queue,
        pub shaders: ShaderGpu,
    }

    impl<'a> Bank<'a> {
        pub fn new(device: &'a wgpu::Device, queue: &'a wgpu::Queue, book: &Arc<Prepared>) -> Self {
            let format = wgpu::TextureFormat::Rgba8UnormSrgb;
            let meshes = crate::mesh_render::tests::renderer(device, queue);
            let scene = crate::render::scene_bind_layout(device);
            let mut shaders = ShaderGpu::new(device, queue, format, &scene, meshes.layouts());
            shaders.uniforms = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("readable material bank"),
                size: shaders.uniforms.size(),
                usage: shaders.uniforms.usage() | wgpu::BufferUsages::COPY_SRC,
                mapped_at_creation: false,
            });
            shaders.prepare(device, queue, book).unwrap();
            Self {
                device,
                queue,
                shaders,
            }
        }

        /// The uniform of the material at `index`.
        pub fn read(&self, index: u64) -> Vec<f32> {
            let size = std::mem::size_of::<Uniform>() as u64;
            let copy = self.device.create_buffer(&wgpu::BufferDescriptor {
                label: None,
                size,
                usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                mapped_at_creation: false,
            });
            let mut encoder = self.device.create_command_encoder(&Default::default());
            let from = index * u64::from(STRIDE);
            encoder.copy_buffer_to_buffer(&self.shaders.uniforms, from, &copy, 0, size);
            self.queue.submit(Some(encoder.finish()));
            copy.slice(..)
                .map_async(wgpu::MapMode::Read, |mapped| mapped.unwrap());
            self.device.poll(wgpu::Maintain::Wait);
            let bytes = copy.slice(..).get_mapped_range();
            bytemuck::cast_slice(&bytes).to_vec()
        }
    }

    #[test]
    fn hdr_exclusion_deduplicates_and_install_hdr_preserves_existing_entry() {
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
        crate::hdr_build::install_error_handler(&device);
        let format = wgpu::TextureFormat::Bgra8UnormSrgb;
        let globals = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("test globals"),
            size: crate::render::GLOBALS_SIZE,
            usage: wgpu::BufferUsages::UNIFORM,
            mapped_at_creation: false,
        });
        let shadow_tex = device.create_texture(&wgpu::TextureDescriptor {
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
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        });
        let shadow_view = shadow_tex.create_view(&Default::default());
        let shadow_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            compare: Some(wgpu::CompareFunction::LessEqual),
            ..Default::default()
        });
        let local = crate::shadow_local::LocalShadowGpu::new(&device);
        let ibl = crate::ibl::IblGpu::new(&device);
        let mesh = crate::mesh_render::MeshRenderer::new(
            &device,
            &queue,
            format,
            &globals,
            &shadow_view,
            &shadow_sampler,
            &local,
            &ibl,
        );
        let camera_layout = mesh.layouts()[0];
        let mut shaders = ShaderGpu::new(&device, &queue, format, camera_layout, mesh.layouts());

        let hook_a =
            "fn surface(s: SurfaceInput) -> vec4<f32> { return vec4<f32>(1.0, 0.2, 0.1, 1.0); }"
                .to_string();
        let hook_b =
            "fn surface(s: SurfaceInput) -> vec4<f32> { return vec4<f32>(0.1, 0.9, 0.2, 1.0); }"
                .to_string();
        let mut book = Prepared::default();
        book.programs.insert("sa".into(), hook_a.clone());
        book.programs.insert("sb".into(), hook_b.clone());
        book.materials.insert(
            "ma".into(),
            crate::shader::PreparedMaterial {
                shader: "sa".into(),
                tint: [1.0; 4],
                values: [0.0; crate::shader::PARAMETER_SLOTS],
                alpha: Alpha::Opaque,
                cutoff: 0.5,
                double_sided: None,
                textures: [None, None, None, None],
            },
        );
        book.materials.insert(
            "mb".into(),
            crate::shader::PreparedMaterial {
                shader: "sb".into(),
                tint: [1.0; 4],
                values: [0.0; crate::shader::PARAMETER_SLOTS],
                alpha: Alpha::Opaque,
                cutoff: 0.5,
                double_sided: None,
                textures: [None, None, None, None],
            },
        );

        let main_tid = std::thread::current().id();
        let make_hooked_prog = || {
            let (tx, rx) = std::sync::mpsc::channel::<(std::thread::ThreadId, String)>();
            let prog = Program {
                cube: vec![],
                mesh: vec![],
                inputs: SceneInputs::default(),
                _drop_hook: Some(crate::jobs::DropHook::new(move || {
                    let _ = tx.send((
                        std::thread::current().id(),
                        std::thread::current().name().unwrap_or("").to_owned(),
                    ));
                })),
            };
            (prog, rx)
        };

        // 1. Compiling and installing the same HDR hook twice preserves the first Arc<Program>
        //    and drops the duplicate off-thread on the reaper thread.
        let compiler = shaders.compiler();
        let first = compiler.hdr_program(&device, "sa", &hook_a);
        let mut second = compiler.hdr_program(&device, "sa", &hook_a);
        let (dup_tx, dup_rx) = std::sync::mpsc::channel::<(std::thread::ThreadId, String)>();
        second._drop_hook = Some(crate::jobs::DropHook::new(move || {
            let _ = dup_tx.send((
                std::thread::current().id(),
                std::thread::current().name().unwrap_or("").to_owned(),
            ));
        }));
        shaders.install_hdr(&book, vec![(hook_a.clone(), first)]);
        let first_ptr = Arc::clone(&shaders.cache[&(true, hook_a.clone())].0);
        shaders.install_hdr(&book, vec![(hook_a.clone(), second)]);
        let after_ptr = Arc::clone(&shaders.cache[&(true, hook_a.clone())].0);
        assert!(
            Arc::ptr_eq(&first_ptr, &after_ptr),
            "install_hdr must preserve an already-cached HDR program rather than overwriting it"
        );
        let (dup_tid, dup_name) = dup_rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .unwrap();
        assert_ne!(dup_tid, main_tid);
        assert_eq!(dup_name, "axiom-gpu-drop");

        // 2. Evicting an inactive entry when cache is full drops it on `axiom-gpu-drop`, never
        //    inline on the render thread.
        let max_programs = MAX_PIPELINE_VARIANTS / PIPELINES_PER_PROGRAM;
        shaders.cache.clear();
        shaders.clock = 5;
        let (evict_prog, evict_rx) = make_hooked_prog();
        shaders
            .cache
            .insert((true, "stale_evict".into()), (Arc::new(evict_prog), 1));
        for i in 0..(max_programs - 1) {
            let hook = format!("protected_{i}");
            book.programs.insert(format!("p_{i}"), hook.clone());
            shaders.cache.insert(
                (true, hook),
                (
                    Arc::new(Program {
                        cube: vec![],
                        mesh: vec![],
                        inputs: SceneInputs::default(),
                        _drop_hook: None,
                    }),
                    5,
                ),
            );
        }
        book.programs.insert("p_new".into(), "new_entry".into());
        shaders.install_hdr(
            &book,
            vec![(
                "new_entry".into(),
                Program {
                    cube: vec![],
                    mesh: vec![],
                    inputs: SceneInputs::default(),
                    _drop_hook: None,
                },
            )],
        );
        let (ev_tid, ev_name) = evict_rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .unwrap();
        assert_ne!(ev_tid, main_tid);
        assert_eq!(ev_name, "axiom-gpu-drop");

        // 3. Results for hooks outside the active book (a superseded build) are never cached;
        //    each drops on `axiom-gpu-drop`, never inline on the render thread.
        let (over1, over1_rx) = make_hooked_prog();
        let (over2, over2_rx) = make_hooked_prog();
        shaders.install_hdr(
            &book,
            vec![("overflow_1".into(), over1), ("overflow_2".into(), over2)],
        );
        for rx in [over1_rx, over2_rx] {
            let (tid, name) = rx.recv_timeout(std::time::Duration::from_secs(5)).unwrap();
            assert_ne!(tid, main_tid);
            assert_eq!(name, "axiom-gpu-drop");
        }

        // 4. Live edit while HDR is active MUST NOT compile HDR variants inline on the render
        //    thread (`prepare` falls back to LDR validation and leaves HDR to `PostBuild`).
        let edited_hook =
            "fn surface(s: SurfaceInput) -> vec4<f32> { return vec4<f32>(0.4, 0.5, 0.9, 1.0); }"
                .to_string();
        let mut edited_book = Prepared::default();
        edited_book
            .programs
            .insert("a_unused_alias".into(), edited_hook.clone());
        edited_book
            .programs
            .insert("b_used_alias".into(), edited_hook.clone());
        edited_book.materials.insert(
            "m_alias".into(),
            crate::shader::PreparedMaterial {
                shader: "b_used_alias".into(),
                tint: [1.0; 4],
                values: [0.0; crate::shader::PARAMETER_SLOTS],
                alpha: Alpha::Opaque,
                cutoff: 0.5,
                double_sided: None,
                textures: [None, None, None, None],
            },
        );
        let edited_arc = Arc::new(edited_book);
        shaders.hdr = true;
        shaders.prepare(&device, &queue, &edited_arc).unwrap();
        assert!(
            !shaders.prepared_hdr && !shaders.hdr,
            "live edit with uncached HDR hook must not compile HDR inline on the render thread"
        );
        assert!(
            !shaders.has_hdr_cached(&edited_hook),
            "live edit must leave HDR variant uncached for PostBuild"
        );
        // Aliased shader IDs sharing the same hook MUST produce identical canonical `(id, hook)`
        // between `missing_hdr` (HDR post) and `missing_hdr_used` (scene probe)!
        assert_eq!(
            shaders.missing_hdr(&edited_arc),
            shaders.missing_hdr_used(&edited_arc),
            "aliased shader hooks must produce identical representative IDs across HDR and probe paths"
        );
        assert_eq!(
            shaders.missing_hdr_used(&edited_arc),
            vec![("a_unused_alias".to_owned(), edited_hook.clone())]
        );

        // 5. An ACTIVE LDR program whose last references are `self.programs` & `self.materials`
        //    (its cache copy already gone, e.g. evicted while its hook was outside an earlier
        //    book) MUST be destroyed on `"axiom-gpu-drop"` when `prepare()` retires those maps
        //    during the HDR transition, NEVER on the render thread!
        let (active_ldr, active_ldr_rx) = make_hooked_prog();
        let active_ldr_arc = Arc::new(active_ldr);
        let active_hook = "active_ldr_hook".to_string();
        let mut transition_book = Prepared::default();
        transition_book
            .programs
            .insert("s_act".into(), active_hook.clone());
        transition_book.materials.insert(
            "m_act".into(),
            crate::shader::PreparedMaterial {
                shader: "s_act".into(),
                tint: [1.0; 4],
                values: [0.0; crate::shader::PARAMETER_SLOTS],
                alpha: Alpha::Opaque,
                cutoff: 0.5,
                double_sided: None,
                textures: [None, None, None, None],
            },
        );
        let transition_arc = Arc::new(transition_book);
        shaders.cache.clear();
        shaders.programs.clear();
        shaders.materials.clear();
        shaders.clock = 10;
        shaders
            .programs
            .insert("s_act".into(), Arc::clone(&active_ldr_arc));
        shaders.materials.insert(
            "m_act".into(),
            GpuMaterial {
                shader: Arc::clone(&active_ldr_arc),
                alpha: Alpha::Opaque,
                double_sided: None,
                offset: 0,
                bind: None,
            },
        );
        drop(active_ldr_arc);
        // Fill the cache with HDR entries used this frame so installing `active_hook`'s HDR
        // variant must evict one of them.
        for i in 0..max_programs {
            let h = format!("prot_trans_{i}");
            shaders.cache.insert(
                (true, h.clone()),
                (
                    Arc::new(Program {
                        cube: vec![],
                        mesh: vec![],
                        inputs: SceneInputs::default(),
                        _drop_hook: None,
                    }),
                    10,
                ),
            );
        }
        shaders.install_hdr(
            &transition_arc,
            vec![(
                active_hook.clone(),
                Program {
                    cube: vec![],
                    mesh: vec![],
                    inputs: SceneInputs::default(),
                    _drop_hook: None,
                },
            )],
        );
        // `self.programs`/`self.materials` still keep it alive. Now transition to HDR via
        // `prepare()`: retiring the old maps MUST drop it on `"axiom-gpu-drop"`!
        shaders.active = None;
        shaders.hdr = true;
        shaders.prepare(&device, &queue, &transition_arc).unwrap();
        assert!(shaders.prepared_hdr);
        assert_eq!(shaders.stats.compiled_programs, 0);
        let (act_tid, act_name) = active_ldr_rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("retired active LDR Program must drop on reaper thread");
        assert_ne!(act_tid, main_tid);
        assert_eq!(act_name, "axiom-gpu-drop");

        // 6. Rejected live edit with a cache hit + valid new prefix + invalid shader MUST NOT
        //    mutate `self.cache`, `self.clock`, or LRU timestamps, and MUST NOT exceed
        //    `MAX_PIPELINE_VARIANTS` (even when cache is already at full capacity).
        shaders.cache.clear();
        shaders.clock = 20;
        let cached_hit_hook =
            "fn surface(s: SurfaceInput) -> vec4<f32> { return vec4<f32>(0.9, 0.8, 0.1, 1.0); }"
                .to_string();
        shaders.cache.insert(
            (false, cached_hit_hook.clone()),
            (
                Arc::new(Program {
                    cube: vec![],
                    mesh: vec![],
                    inputs: SceneInputs::default(),
                    _drop_hook: None,
                }),
                7,
            ),
        );
        for i in 0..(max_programs - 1) {
            shaders.cache.insert(
                (false, format!("filled_{i}")),
                (
                    Arc::new(Program {
                        cube: vec![],
                        mesh: vec![],
                        inputs: SceneInputs::default(),
                        _drop_hook: None,
                    }),
                    20,
                ),
            );
        }
        assert_eq!(shaders.cache.len(), max_programs);
        let mut rejected_book = Prepared::default();
        rejected_book
            .programs
            .insert("a_cached_hit".into(), cached_hit_hook.clone());
        rejected_book.programs.insert(
            "b_valid_prefix".into(),
            "fn surface(s: SurfaceInput) -> vec4<f32> { return vec4<f32>(0.2, 0.7, 0.3, 1.0); }"
                .into(),
        );
        rejected_book.programs.insert(
            "z_invalid_suffix".into(),
            "fn surface(s: SurfaceInput) -> vec4<f32> { return nonexistent_gpu_symbol; }".into(),
        );
        let rejected_arc = Arc::new(rejected_book);
        shaders.hdr = false;
        assert!(
            shaders.prepare(&device, &queue, &rejected_arc).is_err(),
            "invalid shader suffix must fail prepare"
        );
        assert_eq!(
            shaders.cache.len(),
            max_programs,
            "rejected live edit must never grow cache beyond MAX_PIPELINE_VARIANTS"
        );
        assert_eq!(
            shaders.clock, 20,
            "rejected live edit must not advance LRU clock"
        );
        assert_eq!(
            shaders.cache[&(false, cached_hit_hook)].1,
            7,
            "rejected live edit must not mutate LRU timestamps of cache hits"
        );
        assert!(
            !shaders
                .cache
                .contains_key(&(false, rejected_arc.programs["b_valid_prefix"].clone())),
            "rejected live edit must not leak compiled valid prefix into cache"
        );

        // 7. Switching HDR -> LDR under cache pressure protects used HDR variants needed by
        //    scene probes by evicting unreferenced entries first.
        shaders.cache.clear();
        shaders.clock = 30;
        let probe_hook =
            "fn surface(s: SurfaceInput) -> vec4<f32> { return vec4<f32>(0.8, 0.3, 0.5, 1.0); }"
                .to_string();
        // Insert used HDR variant with the OLDEST clock (1), plus 31 unreferenced LDR entries (2..=32).
        shaders.cache.insert(
            (true, probe_hook.clone()),
            (
                Arc::new(Program {
                    cube: vec![],
                    mesh: vec![],
                    inputs: SceneInputs::default(),
                    _drop_hook: None,
                }),
                1,
            ),
        );
        for i in 0..(max_programs - 1) {
            shaders.cache.insert(
                (false, format!("unused_ldr_{i}")),
                (
                    Arc::new(Program {
                        cube: vec![],
                        mesh: vec![],
                        inputs: SceneInputs::default(),
                        _drop_hook: None,
                    }),
                    2 + i as u64,
                ),
            );
        }
        let mut ldr_probe_book = Prepared::default();
        ldr_probe_book
            .programs
            .insert("s_probe".into(), probe_hook.clone());
        ldr_probe_book.materials.insert(
            "m_probe".into(),
            crate::shader::PreparedMaterial {
                shader: "s_probe".into(),
                tint: [1.0; 4],
                values: [0.0; crate::shader::PARAMETER_SLOTS],
                alpha: Alpha::Opaque,
                cutoff: 0.5,
                double_sided: None,
                textures: [None, None, None, None],
            },
        );
        let ldr_probe_arc = Arc::new(ldr_probe_book);
        shaders.active = None;
        shaders.hdr = false;
        shaders.prepare(&device, &queue, &ldr_probe_arc).unwrap();
        assert_eq!(shaders.cache.len(), max_programs);
        assert!(
            shaders.has_hdr_cached(&probe_hook),
            "LDR prepare under cache pressure must protect used HDR variants before evicting them"
        );

        // 8. A full book (MAX_BOOK_PROGRAMS distinct hooks) in an HDR world keeps its LDR
        //    variants when PostBuild installs the HDR ones, so a live edit of ONE hook (HDR miss
        //    -> whole-frame LDR fallback) compiles exactly one program on the render thread.
        let dummy = || {
            Arc::new(Program {
                cube: vec![],
                mesh: vec![],
                inputs: SceneInputs::default(),
                _drop_hook: None,
            })
        };
        shaders.cache.clear();
        shaders.programs.clear();
        shaders.materials.clear();
        shaders.active = None;
        shaders.clock = 40;
        let mut full_book = Prepared::default();
        for i in 0..MAX_BOOK_PROGRAMS {
            let hook = format!("full_hook_{i}");
            full_book.programs.insert(format!("f_{i:02}"), hook.clone());
            shaders.cache.insert((false, hook), (dummy(), 40));
        }
        // Three stale LDR entries from earlier revisions (undo retention) fill the cache.
        for i in 0..3 {
            shaders
                .cache
                .insert((false, format!("stale_rev_{i}")), (dummy(), 30 + i as u64));
        }
        let hdr_built: Vec<(String, Program)> = full_book
            .programs
            .values()
            .map(|hook| {
                (
                    hook.clone(),
                    Program {
                        cube: vec![],
                        mesh: vec![],
                        inputs: SceneInputs::default(),
                        _drop_hook: None,
                    },
                )
            })
            .collect();
        shaders.install_hdr(&full_book, hdr_built);
        assert_eq!(shaders.cache.len(), MAX_CACHED_PROGRAMS);
        for hook in full_book.programs.values() {
            assert!(
                shaders.cache.contains_key(&(false, hook.clone())),
                "install_hdr must keep the LDR variant of active hook {hook}"
            );
            assert!(shaders.has_hdr_cached(hook));
        }
        let mut edited_full = Prepared {
            programs: full_book.programs.clone(),
            ..Prepared::default()
        };
        edited_full.programs.insert(
            "f_00".into(),
            "fn surface(s: SurfaceInput) -> vec4<f32> { return vec4<f32>(0.3, 0.3, 0.7, 1.0); }"
                .into(),
        );
        let edited_full = Arc::new(edited_full);
        shaders.hdr = true;
        shaders.prepare(&device, &queue, &edited_full).unwrap();
        assert!(!shaders.prepared_hdr, "HDR miss falls back to LDR");
        assert_eq!(
            shaders.stats.compiled_programs, 1,
            "an HDR-world edit of one hook must compile only that hook on the render thread"
        );
        assert!(shaders.cache.len() <= MAX_CACHED_PROGRAMS);
        for hook in edited_full.programs.values() {
            assert!(shaders.cache.contains_key(&(false, hook.clone())));
        }

        // 9. A build that finished for a SUPERSEDED full book (PostBuild installs completed work
        //    after cancellation) never evicts the active book's LDR variants: its hooks are not
        //    cached at all.
        shaders.cache.clear();
        shaders.clock = 50;
        let mut book_b = Prepared::default();
        for i in 0..MAX_BOOK_PROGRAMS {
            let hook = format!("book_b_{i}");
            book_b.programs.insert(format!("b_{i:02}"), hook.clone());
            shaders.cache.insert((false, hook), (dummy(), 50));
        }
        for i in 0..(MAX_CACHED_PROGRAMS - MAX_BOOK_PROGRAMS) {
            shaders
                .cache
                .insert((false, format!("book_a_{i}")), (dummy(), 40));
        }
        assert_eq!(shaders.cache.len(), MAX_CACHED_PROGRAMS);
        let superseded: Vec<(String, Program)> = (0..MAX_BOOK_PROGRAMS)
            .map(|i| {
                (
                    format!("book_a_{i}"),
                    Program {
                        cube: vec![],
                        mesh: vec![],
                        inputs: SceneInputs::default(),
                        _drop_hook: None,
                    },
                )
            })
            .collect();
        shaders.install_hdr(&book_b, superseded);
        for hook in book_b.programs.values() {
            assert!(
                shaders.cache.contains_key(&(false, hook.clone())),
                "a superseded HDR build evicted active LDR variant {hook}"
            );
        }
        assert!(
            !shaders.cache.keys().any(|(is_hdr, _)| *is_hdr),
            "hooks outside the active book must not be cached"
        );

        // 10. Returning the SAME book to HDR (format change only) keeps the material bind
        //     groups: no texture is uploaded again on the render thread.
        shaders.cache.clear();
        shaders.programs.clear();
        shaders.materials.clear();
        shaders.active = None;
        shaders.clock = 60;
        let tex_hook = "textured_hook".to_string();
        let texture = Arc::new(crate::shader::ShaderTexture {
            width: 2,
            height: 2,
            rgba: vec![255; 16],
            content_hash: 1,
        });
        let mut tex_book = Prepared::default();
        tex_book.programs.insert("s_tex".into(), tex_hook.clone());
        tex_book.materials.insert(
            "m_tex".into(),
            crate::shader::PreparedMaterial {
                shader: "s_tex".into(),
                tint: [1.0; 4],
                values: [0.0; crate::shader::PARAMETER_SLOTS],
                alpha: Alpha::Opaque,
                cutoff: 0.5,
                double_sided: None,
                textures: [Some(texture.clone()), Some(texture), None, None],
            },
        );
        let tex_book = Arc::new(tex_book);
        shaders
            .cache
            .insert((false, tex_hook.clone()), (dummy(), 60));
        shaders.hdr = false;
        shaders.prepare(&device, &queue, &tex_book).unwrap();
        assert_eq!(shaders.stats.uploaded_textures, 2);
        shaders.cache.insert((true, tex_hook), (dummy(), 60));
        shaders.hdr = true;
        shaders.prepare(&device, &queue, &tex_book).unwrap();
        assert!(shaders.prepared_hdr);
        assert_eq!(
            shaders.stats.uploaded_textures, 0,
            "a format-only change must reuse the material bind groups"
        );
        assert!(shaders.materials["m_tex"].bind.is_some());
    }
}
