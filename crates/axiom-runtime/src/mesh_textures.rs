//! The textures of the mesh materials: one on the GPU per image content and use, however many
//! assets hold the image, each with all its mip levels.
use axiom_animation::Texture;
use std::collections::HashMap;
use std::sync::{Arc, Weak};

/// What a material reads from an image, which decides how its smaller levels are made.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Use {
    Color,
    /// Colour of a masked or blended material: what is transparent does not tint its neighbours.
    Cutout,
    Linear,
    /// Tangent-space normals, of length 1 in every level.
    Normal,
}

impl Use {
    fn format(self) -> wgpu::TextureFormat {
        match self {
            Use::Color | Use::Cutout => wgpu::TextureFormat::Rgba8UnormSrgb,
            Use::Linear | Use::Normal => wgpu::TextureFormat::Rgba8Unorm,
        }
    }
}

/// A texture on the GPU. It lives as long as some mesh holds it.
pub(crate) struct Shared {
    pub(crate) view: wgpu::TextureView,
    bytes: u64,
    /// Keeps the address of the pixels, which is the key, from being used again.
    _pixels: Weak<Vec<u8>>,
}

pub(crate) struct MeshTextures {
    /// By the address of the pixels: `Texture::new` gives equal images the same.
    shared: HashMap<(usize, Use), Weak<Shared>>,
    pub(crate) white: wgpu::TextureView,
    pub(crate) white_linear: wgpu::TextureView,
    pub(crate) flat_normal: wgpu::TextureView,
    pub(crate) sampler: wgpu::Sampler,
    halve_layout: wgpu::BindGroupLayout,
    halve_sampler: wgpu::Sampler,
    halve_color: wgpu::RenderPipeline,
    halve_cutout: wgpu::RenderPipeline,
    halve_linear: wgpu::RenderPipeline,
    halve_normal: wgpu::RenderPipeline,
    /// The levels of the textures made since the last [`Self::submit`].
    encoder: Option<wgpu::CommandEncoder>,
}

impl MeshTextures {
    pub(crate) fn new(device: &wgpu::Device, queue: &wgpu::Queue) -> Self {
        let pixel = |rgba: [u8; 4], format| upload(device, queue, 1, 1, &rgba, format, 1).1;
        let halve_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("mesh texture level"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("mesh texture level"),
            source: wgpu::ShaderSource::Wgsl(include_str!("mesh_textures.wgsl").into()),
        });
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("mesh texture level"),
            bind_group_layouts: &[&halve_layout],
            push_constant_ranges: &[],
        });
        let halve = |entry: &str, format: wgpu::TextureFormat| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("mesh texture level"),
                layout: Some(&layout),
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some("vertex"),
                    compilation_options: Default::default(),
                    buffers: &[],
                },
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some(entry),
                    compilation_options: Default::default(),
                    targets: &[Some(format.into())],
                }),
                primitive: Default::default(),
                depth_stencil: None,
                multisample: Default::default(),
                multiview: None,
                cache: None,
            })
        };
        Self {
            shared: HashMap::new(),
            white: pixel([255; 4], Use::Color.format()),
            white_linear: pixel([255; 4], Use::Linear.format()),
            flat_normal: pixel([128, 128, 255, 255], Use::Normal.format()),
            sampler: device.create_sampler(&wgpu::SamplerDescriptor {
                label: Some("material sampler"),
                address_mode_u: wgpu::AddressMode::Repeat,
                address_mode_v: wgpu::AddressMode::Repeat,
                mag_filter: wgpu::FilterMode::Linear,
                min_filter: wgpu::FilterMode::Linear,
                mipmap_filter: wgpu::FilterMode::Linear,
                anisotropy_clamp: 8,
                ..Default::default()
            }),
            halve_sampler: device.create_sampler(&wgpu::SamplerDescriptor {
                label: Some("mesh texture level"),
                mag_filter: wgpu::FilterMode::Linear,
                min_filter: wgpu::FilterMode::Linear,
                ..Default::default()
            }),
            halve_color: halve("average", Use::Color.format()),
            halve_cutout: halve("average_opaque", Use::Cutout.format()),
            halve_linear: halve("average", Use::Linear.format()),
            halve_normal: halve("average_normal", Use::Normal.format()),
            halve_layout,
            encoder: None,
        }
    }

    /// The texture of `image`, made when no mesh has it yet.
    pub(crate) fn get(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        image: &Texture,
        usage: Use,
    ) -> Arc<Shared> {
        let key = (Arc::as_ptr(&image.rgba) as usize, usage);
        if let Some(texture) = self.shared.get(&key).and_then(Weak::upgrade) {
            return texture;
        }
        let (width, height) = (image.width, image.height);
        let levels = width.max(height).max(1).ilog2() + 1;
        let format = usage.format();
        let (texture, view) = upload(device, queue, width, height, &image.rgba, format, levels);
        self.make_levels(device, &texture, usage);
        let bytes = (0..levels)
            .map(|l| u64::from((width >> l).max(1)) * u64::from((height >> l).max(1)) * 4)
            .sum();
        let texture = Arc::new(Shared {
            view,
            bytes,
            _pixels: Arc::downgrade(&image.rgba),
        });
        self.shared.insert(key, Arc::downgrade(&texture));
        texture
    }

    fn make_levels(&mut self, device: &wgpu::Device, texture: &wgpu::Texture, usage: Use) {
        let pipeline = match usage {
            Use::Color => &self.halve_color,
            Use::Cutout => &self.halve_cutout,
            Use::Linear => &self.halve_linear,
            Use::Normal => &self.halve_normal,
        };
        let level = |base_mip_level| {
            texture.create_view(&wgpu::TextureViewDescriptor {
                base_mip_level,
                mip_level_count: Some(1),
                ..Default::default()
            })
        };
        let encoder = self
            .encoder
            .get_or_insert_with(|| device.create_command_encoder(&Default::default()));
        for to in 1..texture.mip_level_count() {
            let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("mesh texture level"),
                layout: &self.halve_layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureView(&level(to - 1)),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::Sampler(&self.halve_sampler),
                    },
                ],
            });
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("mesh texture level"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &level(to),
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
            });
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, &bind, &[]);
            pass.draw(0..3, 0..1);
        }
    }

    /// Makes the levels of the new textures, before anything reads them.
    pub(crate) fn submit(&mut self, queue: &wgpu::Queue) {
        if let Some(encoder) = self.encoder.take() {
            queue.submit([encoder.finish()]);
        }
    }

    /// Forgets the textures no mesh holds any more.
    pub(crate) fn prune(&mut self) {
        self.shared.retain(|_, t| t.strong_count() > 0);
    }

    /// `(textures, bytes, bytes if every mesh had its own)`.
    pub(crate) fn usage(&self) -> (usize, u64, u64) {
        let live = self.shared.values().filter_map(Weak::upgrade);
        live.fold((0, 0, 0), |(n, bytes, separate), t| {
            // One of the strong references is the one just made.
            let holders = Arc::strong_count(&t) as u64 - 1;
            (n + 1, bytes + t.bytes, separate + t.bytes * holders)
        })
    }
}

/// A texture with `rgba` in its largest level.
pub(crate) fn upload(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    width: u32,
    height: u32,
    rgba: &[u8],
    format: wgpu::TextureFormat,
    levels: u32,
) -> (wgpu::Texture, wgpu::TextureView) {
    let size = wgpu::Extent3d {
        width,
        height,
        depth_or_array_layers: 1,
    };
    let mut usage = wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST;
    if levels > 1 {
        usage |= wgpu::TextureUsages::RENDER_ATTACHMENT;
    }
    if cfg!(test) {
        usage |= wgpu::TextureUsages::COPY_SRC;
    }
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("mesh texture"),
        size,
        mip_level_count: levels,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage,
        view_formats: &[],
    });
    queue.write_texture(
        wgpu::TexelCopyTextureInfo {
            texture: &texture,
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
        size,
    );
    let view = texture.create_view(&Default::default());
    (texture, view)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn device() -> Option<(wgpu::Device, wgpu::Queue)> {
        let instance = wgpu::Instance::default();
        let adapter = pollster::block_on(instance.request_adapter(&Default::default()))?;
        pollster::block_on(adapter.request_device(&Default::default(), None)).ok()
    }

    /// The pixels of a small level, read back.
    fn level(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        texture: &wgpu::Texture,
        mip_level: u32,
    ) -> Vec<[u8; 4]> {
        let size = wgpu::Extent3d {
            width: (texture.width() >> mip_level).max(1),
            height: (texture.height() >> mip_level).max(1),
            depth_or_array_layers: 1,
        };
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: u64::from(256 * size.height),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = device.create_command_encoder(&Default::default());
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture,
                mip_level,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(256),
                    rows_per_image: None,
                },
            },
            size,
        );
        queue.submit([encoder.finish()]);
        buffer
            .slice(..)
            .map_async(wgpu::MapMode::Read, |r| r.unwrap());
        device.poll(wgpu::Maintain::Wait);
        let bytes = buffer.slice(..).get_mapped_range();
        let rows = bytes.chunks(256);
        rows.flat_map(|row| row[..size.width as usize * 4].chunks(4))
            .map(|p| [p[0], p[1], p[2], p[3]])
            .collect()
    }

    /// The smaller levels of a 4x4 checkerboard of `a` and `b`: every texel is their mean.
    fn halves(usage: Use, a: [u8; 4], b: [u8; 4]) -> Option<[Vec<[u8; 4]>; 2]> {
        let (device, queue) = device()?;
        let mut textures = MeshTextures::new(&device, &queue);
        let pixels = (0..16).flat_map(|i| if (i + i / 4) % 2 == 0 { a } else { b });
        let pixels: Vec<u8> = pixels.collect();
        let (texture, _) = upload(&device, &queue, 4, 4, &pixels, usage.format(), 3);
        textures.make_levels(&device, &texture, usage);
        textures.submit(&queue);
        Some([1, 2].map(|l| level(&device, &queue, &texture, l)))
    }

    fn near(a: [u8; 4], b: [u8; 4]) -> bool {
        a.iter().zip(b).all(|(a, b)| a.abs_diff(b) <= 2)
    }

    #[test]
    fn smaller_levels_average_light_normals_and_what_is_opaque() {
        let (black, white) = ([0, 0, 0, 255], [255; 4]);
        let Some(levels) = halves(Use::Color, black, white) else {
            return;
        };
        // Half the light of white is 188 in sRGB, not 128.
        for (count, texels) in [4, 1].into_iter().zip(&levels) {
            assert_eq!(texels.len(), count);
            assert!(
                texels.iter().all(|t| near(*t, [188, 188, 188, 255])),
                "{texels:?}"
            );
        }
        let [linear, _] = halves(Use::Linear, black, white).unwrap();
        assert!(near(linear[0], [128, 128, 128, 255]), "{linear:?}");
        // Leaves of (40, 200, 40) between black holes stay as bright, half covered.
        let [cutout, last] = halves(Use::Cutout, [40, 200, 40, 255], [0; 4]).unwrap();
        for texel in cutout.iter().chain(&last) {
            assert!(near(*texel, [40, 200, 40, 128]), "{texel:?}");
        }
        // With an odd size a texel is made of parts of the ones around: the red in the middle of
        // three, whose neighbours are invisible, stays red.
        let (device, queue) = device().unwrap();
        let mut textures = MeshTextures::new(&device, &queue);
        let row = [[0, 255, 0, 0], [255, 0, 0, 255], [0, 255, 0, 0]].concat();
        let format = Use::Cutout.format();
        let (texture, _) = upload(&device, &queue, 3, 1, &row, format, 2);
        textures.make_levels(&device, &texture, Use::Cutout);
        textures.submit(&queue);
        let red = level(&device, &queue, &texture, 1)[0];
        assert!(red[0] > 250 && red[1] < 5 && red[3] > 0, "{red:?}");
        // Normals leaning 45 degrees left and right average to one straight up, of length 1.
        let [normal, _] = halves(Use::Normal, [38, 128, 218, 255], [218, 128, 218, 255]).unwrap();
        assert!(near(normal[0], [128, 128, 255, 255]), "{normal:?}");
    }

    #[test]
    fn equal_images_of_different_assets_are_one_texture() {
        let Some((device, queue)) = device() else {
            return;
        };
        let image = |v: u8| Texture::new(8, 2, vec![v; 64]);
        let (a, b, other) = (image(7), image(7), image(8));
        assert!(Arc::ptr_eq(&a.rgba, &b.rgba) && !Arc::ptr_eq(&a.rgba, &other.rgba));
        let mut textures = MeshTextures::new(&device, &queue);
        let mut get = |image, usage| textures.get(&device, &queue, image, usage);
        let first = get(&a, Use::Color);
        let same = get(&b, Use::Color);
        let normal = get(&b, Use::Normal);
        let third = get(&other, Use::Color);
        assert!(Arc::ptr_eq(&first, &same) && !Arc::ptr_eq(&first, &normal));
        // 8x2, 4x1, 2x1, 1x1.
        let bytes = (16 + 4 + 2 + 1) * 4;
        assert_eq!(textures.usage(), (3, 3 * bytes, 4 * bytes));
        drop((first, same, third));
        textures.submit(&queue);
        textures.prune();
        assert_eq!(textures.usage(), (1, bytes, bytes));
        assert_eq!(textures.shared.len(), 1);
        device.poll(wgpu::Maintain::Wait);
    }
}
