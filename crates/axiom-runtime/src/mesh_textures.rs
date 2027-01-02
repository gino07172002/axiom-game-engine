//! The textures of the mesh materials: one on the GPU per image content and use, however many
//! assets hold the image, each with all its mip levels.
//!
//! A new texture is shown as it is. Meanwhile it is compressed ([`crate::texture_jobs`]), and
//! then the meshes that show it change over to the compressed one, some in every frame.
use crate::texture_jobs::{Ready, TextureJobs};
use axiom_animation::{Pixels, Texture};
/// What a material reads from an image.
pub(crate) use axiom_texture::Kind as Use;
use std::collections::HashMap;
use std::sync::{Arc, OnceLock, Weak};
use wgpu::util::DeviceExt;

fn plain_format(usage: Use) -> wgpu::TextureFormat {
    match usage {
        Use::Color | Use::Cutout => wgpu::TextureFormat::Rgba8UnormSrgb,
        Use::Linear | Use::Normal => wgpu::TextureFormat::Rgba8Unorm,
    }
}
fn compressed_format(usage: Use) -> wgpu::TextureFormat {
    match usage {
        Use::Color | Use::Cutout => wgpu::TextureFormat::Bc7RgbaUnormSrgb,
        Use::Linear => wgpu::TextureFormat::Bc7RgbaUnorm,
        // Without blue: `mesh.wgsl` works it out.
        Use::Normal => wgpu::TextureFormat::Bc5RgUnorm,
    }
}

/// A texture on the GPU. It lives as long as some mesh holds it.
pub(crate) struct Shared {
    pub(crate) view: wgpu::TextureView,
    #[cfg(test)]
    texture: wgpu::Texture,
    pub(crate) bytes: u64,
    compressed: bool,
    /// The compressed one that takes its place.
    next: OnceLock<Arc<Shared>>,
    /// Keeps the address of the pixels, which is the key, from being used again.
    pixels: Weak<Pixels>,
}

impl Shared {
    pub(crate) fn outdated(&self) -> bool {
        self.next.get().is_some()
    }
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
    /// Bytes handed to the GPU since it last took all there was, and how many at most.
    sent: usize,
    portion: usize,
    pub(crate) jobs: TextureJobs,
    /// Those with a compressed one in their place that some mesh still shows.
    outdated: Vec<Weak<Shared>>,
    /// The compressed ones whose pixels are no longer in memory, and when some mesh last had
    /// them. They stay when no mesh does, as making them again means decoding the picture.
    resting: Vec<(Arc<Shared>, u64)>,
    resting_bytes: u64,
    turn: u64,
}

/// Bytes of resting textures that no mesh has.
const RESTING_BYTES: u64 = 128 << 20;

/// Bytes of textures that one frame uploads before it waits for the GPU to have taken them. What
/// they pass through grows to what is under way at a time, and the driver keeps much of it: with
/// all of a large world in one go that was hundreds of megabytes.
const PORTION: usize = 32 << 20;

/// `observe` -> `metrics.mesh_textures`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Usage {
    pub(crate) textures: usize,
    pub(crate) bytes: u64,
    /// If every mesh had its own.
    pub(crate) separate_bytes: u64,
    pub(crate) compressed: usize,
    /// Those whose pixels are no longer in main memory.
    pub(crate) from_file: usize,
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
            white: pixel([255; 4], plain_format(Use::Color)),
            white_linear: pixel([255; 4], plain_format(Use::Linear)),
            flat_normal: pixel([128, 128, 255, 255], plain_format(Use::Normal)),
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
            halve_color: halve("average", plain_format(Use::Color)),
            halve_cutout: halve("average_opaque", plain_format(Use::Cutout)),
            halve_linear: halve("average", plain_format(Use::Linear)),
            halve_normal: halve("average_normal", plain_format(Use::Normal)),
            halve_layout,
            encoder: None,
            sent: 0,
            portion: PORTION,
            jobs: TextureJobs::new(
                (device.features()).contains(wgpu::Features::TEXTURE_COMPRESSION_BC),
            ),
            outdated: vec![],
            resting: vec![],
            resting_bytes: RESTING_BYTES,
            turn: 0,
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
        let key = (Arc::as_ptr(&image.pixels) as usize, usage);
        if let Some(texture) = self.shared.get(&key).and_then(Weak::upgrade) {
            return texture;
        }
        let (width, height) = (image.width, image.height);
        let levels = width.max(height).max(1).ilog2() + 1;
        let format = plain_format(usage);
        let rgba = image.pixels.read();
        if self.sent > 0 && self.sent + rgba.len() > self.portion {
            queue.submit([]);
            device.poll(wgpu::Maintain::Wait);
            self.sent = 0;
        }
        if self.sent == 0 {
            crate::gpu_idle::take_dead_texture(device);
        }
        self.sent += rgba.len();
        let (texture, view) = upload(device, queue, width, height, &rgba, format, levels);
        self.make_levels(device, &texture, usage);
        let bytes = (0..levels)
            .map(|l| u64::from((width >> l).max(1)) * u64::from((height >> l).max(1)) * 4)
            .sum();
        let texture = Arc::new(Shared {
            view,
            #[cfg(test)]
            texture,
            bytes,
            compressed: false,
            next: OnceLock::new(),
            pixels: Arc::downgrade(&image.pixels),
        });
        self.shared.insert(key, Arc::downgrade(&texture));
        self.jobs.request(key, &image.pixels, (width, height));
        texture
    }

    /// Takes over the textures that were compressed meanwhile.
    pub(crate) fn poll(&mut self, device: &wgpu::Device, queue: &wgpu::Queue) {
        let ready = self.jobs.poll();
        if !ready.is_empty() {
            crate::gpu_idle::take_dead_texture(device);
        }
        for ready in ready {
            self.replace(device, queue, ready);
        }
        self.outdated.retain(|t| t.strong_count() > 0);
    }

    /// Whether some mesh still shows a texture that has a compressed one in its place.
    pub(crate) fn replacing(&self) -> bool {
        !self.outdated.is_empty()
    }

    #[cfg(test)]
    pub(crate) fn outdate(&mut self, old: &Arc<Shared>, new: Arc<Shared>) {
        assert!(old.next.set(new).is_ok());
        self.outdated.push(Arc::downgrade(old));
    }

    fn replace(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, ready: Ready) {
        let Some(old) = self.shared.get(&ready.key).and_then(Weak::upgrade) else {
            // No mesh shows it any more.
            return;
        };
        let (width, height) = ready.size;
        let mut usage = wgpu::TextureUsages::TEXTURE_BINDING;
        if cfg!(test) {
            usage |= wgpu::TextureUsages::COPY_SRC;
        }
        let texture = device.create_texture_with_data(
            queue,
            &wgpu::TextureDescriptor {
                label: Some("compressed mesh texture"),
                size: wgpu::Extent3d {
                    width,
                    height,
                    depth_or_array_layers: 1,
                },
                mip_level_count: axiom_texture::levels(width, height),
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: compressed_format(ready.key.1),
                usage,
                view_formats: &[],
            },
            wgpu::util::TextureDataOrder::MipMajor,
            &ready.bytes,
        );
        let new = Arc::new(Shared {
            view: texture.create_view(&Default::default()),
            #[cfg(test)]
            texture,
            bytes: ready.bytes.len() as u64,
            compressed: true,
            next: OnceLock::new(),
            pixels: old.pixels.clone(),
        });
        self.shared.insert(ready.key, Arc::downgrade(&new));
        if old.next.set(new).is_ok() {
            self.outdated.push(Arc::downgrade(&old));
        }
        self.resting.retain(|(t, _)| !Arc::ptr_eq(t, &old));
        self.release(ready.key.0);
    }

    /// Lets go of the pixels at `address`, now that the GPU has what was made of them.
    fn release(&mut self, address: usize) {
        if self.jobs.wants(address) {
            return;
        }
        let uses = [Use::Color, Use::Cutout, Use::Linear, Use::Normal];
        let made = uses.map(|usage| self.shared.get(&(address, usage))?.upgrade());
        let made: Vec<_> = made.into_iter().flatten().collect();
        let pixels = made.first().and_then(|t| t.pixels.upgrade());
        if !pixels.is_some_and(|p| p.release()) {
            return;
        }
        for texture in made {
            if !self.resting.iter().any(|(t, _)| Arc::ptr_eq(t, &texture)) {
                self.resting.push((texture, self.turn));
            }
        }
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
        self.sent = 0;
    }

    /// Forgets the textures no mesh holds any more, but for some of the resting ones.
    pub(crate) fn prune(&mut self) {
        self.turn += 1;
        for (texture, last) in &mut self.resting {
            if Arc::strong_count(texture) > 1 {
                *last = self.turn;
            }
        }
        self.resting
            .sort_by_key(|(_, last)| std::cmp::Reverse(*last));
        let (turn, mut bytes) = (self.turn, 0);
        self.resting.retain(|(texture, last)| {
            // Those of an asset that is gone cannot come back.
            if texture.pixels.strong_count() == 0 {
                return false;
            }
            if *last < turn {
                bytes += texture.bytes;
            }
            bytes <= self.resting_bytes
        });
        self.shared.retain(|_, t| t.strong_count() > 0);
    }

    pub(crate) fn usage(&self) -> Usage {
        let mut usage = Usage::default();
        let resting: std::collections::HashSet<_> =
            self.resting.iter().map(|(t, _)| Arc::as_ptr(t)).collect();
        for t in self.shared.values().chain(&self.outdated) {
            let Some(t) = t.upgrade() else {
                continue;
            };
            // One of the strong references is the one just made.
            let held = 1 + u64::from(resting.contains(&Arc::as_ptr(&t)));
            let holders = Arc::strong_count(&t) as u64 - held;
            usage.textures += usize::from(!t.outdated());
            usage.bytes += t.bytes;
            usage.separate_bytes += t.bytes * holders;
            usage.compressed += usize::from(t.compressed);
            usage.from_file += usize::from(held > 1);
        }
        usage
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

    /// One that has compressed textures.
    pub(crate) fn compressing_device() -> Option<(wgpu::Device, wgpu::Queue)> {
        let instance = wgpu::Instance::default();
        let adapter = pollster::block_on(instance.request_adapter(&Default::default()))?;
        let descriptor = wgpu::DeviceDescriptor {
            required_features: wgpu::Features::TEXTURE_COMPRESSION_BC,
            ..Default::default()
        };
        pollster::block_on(adapter.request_device(&descriptor, None)).ok()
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
        let (texture, _) = upload(&device, &queue, 4, 4, &pixels, plain_format(usage), 3);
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
        let format = plain_format(Use::Cutout);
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
        assert!(Arc::ptr_eq(&a.pixels, &b.pixels) && !Arc::ptr_eq(&a.pixels, &other.pixels));
        let mut textures = MeshTextures::new(&device, &queue);
        let mut get = |image, usage| textures.get(&device, &queue, image, usage);
        let first = get(&a, Use::Color);
        let same = get(&b, Use::Color);
        let normal = get(&b, Use::Normal);
        let third = get(&other, Use::Color);
        assert!(Arc::ptr_eq(&first, &same) && !Arc::ptr_eq(&first, &normal));
        // 8x2, 4x1, 2x1, 1x1.
        let bytes = (16 + 4 + 2 + 1) * 4;
        let usage = |textures, bytes, separate_bytes| Usage {
            textures,
            bytes,
            separate_bytes,
            ..Default::default()
        };
        assert_eq!(textures.usage(), usage(3, 3 * bytes, 4 * bytes));
        drop((first, same, third));
        textures.submit(&queue);
        textures.prune();
        assert_eq!(textures.usage(), usage(1, bytes, bytes));
        assert_eq!(textures.shared.len(), 1);
        device.poll(wgpu::Maintain::Wait);
    }

    #[test]
    fn many_textures_of_a_frame_are_uploaded_in_portions() {
        let Some((device, queue)) = device() else {
            return;
        };
        let mut textures = MeshTextures::new(&device, &queue);
        textures.portion = 200;
        let image = |v: u8, width: u32| Texture::new(width, 4, vec![v; width as usize * 16]);
        let images = [
            image(21, 4),
            image(22, 4),
            image(23, 4),
            image(24, 4),
            // Larger than a portion.
            image(25, 16),
            image(26, 4),
        ];
        let mut made = vec![];
        for (image, sent) in images.iter().zip([64, 128, 192, 64, 256, 64]) {
            made.push(textures.get(&device, &queue, image, Use::Color));
            assert_eq!(textures.sent, sent);
        }
        // One that is there already is not sent again.
        textures.get(&device, &queue, &images[0], Use::Color);
        assert_eq!(textures.sent, 64);
        textures.submit(&queue);
        assert_eq!(textures.sent, 0);
        // Also those of the earlier portions have their smaller levels.
        for (texture, v) in made.iter().zip(21..) {
            for l in 0..2 {
                let texels = level(&device, &queue, &texture.texture, l);
                assert!(
                    texels.iter().all(|t| near(*t, [v; 4])),
                    "{v} level {l}: {texels:?}"
                );
            }
        }
    }

    /// Four numbers from 0 to 1 per texel of a level, as a shader reads them.
    fn seen(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        texture: &wgpu::Texture,
        level: u32,
    ) -> Vec<[f32; 4]> {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: None,
            source: wgpu::ShaderSource::Wgsl(
                "@group(0) @binding(0) var image: texture_2d<f32>;
@group(0) @binding(1) var<storage, read_write> out: array<vec4<f32>>;
@compute @workgroup_size(1) fn main(@builtin(global_invocation_id) at: vec3<u32>) {
 out[at.y * textureDimensions(image).x + at.x] = textureLoad(image, at.xy, 0);
}"
                .into(),
            ),
        });
        let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: None,
            layout: None,
            module: &module,
            entry_point: None,
            compilation_options: Default::default(),
            cache: None,
        });
        let (width, height) = (
            (texture.width() >> level).max(1),
            (texture.height() >> level).max(1),
        );
        let buffer = |usage| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: None,
                size: u64::from(width * height) * 16,
                usage,
                mapped_at_creation: false,
            })
        };
        let out = buffer(wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC);
        let back = buffer(wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST);
        let view = texture.create_view(&wgpu::TextureViewDescriptor {
            base_mip_level: level,
            mip_level_count: Some(1),
            ..Default::default()
        });
        let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &pipeline.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: out.as_entire_binding(),
                },
            ],
        });
        let mut encoder = device.create_command_encoder(&Default::default());
        let mut pass = encoder.begin_compute_pass(&Default::default());
        pass.set_pipeline(&pipeline);
        pass.set_bind_group(0, &bind, &[]);
        pass.dispatch_workgroups(width, height, 1);
        drop(pass);
        encoder.copy_buffer_to_buffer(&out, 0, &back, 0, back.size());
        queue.submit([encoder.finish()]);
        back.slice(..)
            .map_async(wgpu::MapMode::Read, |r| r.unwrap());
        device.poll(wgpu::Maintain::Wait);
        let bytes = back.slice(..).get_mapped_range();
        bytemuck::cast_slice::<u8, [f32; 4]>(&bytes).to_vec()
    }

    fn noise(seed: &mut u32) -> u8 {
        *seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (*seed >> 24) as u8
    }

    /// Blocks of all sorts: what the GPU makes of them is what the encoder meant.
    #[test]
    fn the_gpu_reads_a_block_as_it_was_meant() {
        let Some((device, queue)) = compressing_device() else {
            return;
        };
        let mut seed = 5;
        // Two colours apart, some of it see-through, then one line through all four channels:
        // every mode has a turn.
        let rgba: Vec<u8> = (0..64 * 64)
            .flat_map(|i: u32| {
                let (x, y) = (i % 64, i / 64);
                if y >= 48 {
                    let v = ((x % 4 * 4 + y % 4) * 16) as u8;
                    return [v, v, v / 2, 255 - v / 2];
                }
                let second = (x * 3 + y) / 7 % 2 == 0;
                let mut texel = if second {
                    [200, 40, 90, 255]
                } else {
                    [30, 90, 160, 255]
                };
                for c in &mut texel[..3] {
                    *c += noise(&mut seed) % 40;
                }
                if y >= 32 && x % 5 == 0 {
                    texel[3] = noise(&mut seed);
                }
                texel
            })
            .collect();
        let mut modes = std::collections::BTreeSet::new();
        for (usage, format) in [
            (Use::Linear, axiom_texture::Format::Bc7),
            (Use::Normal, axiom_texture::Format::Bc5),
        ] {
            let mut blocks = vec![];
            // Some of these are refused as pictures; the blocks are fine.
            for y in (0..64).step_by(4) {
                for x in (0..64).step_by(4) {
                    let texels = std::array::from_fn(|i| {
                        let at = ((y + i / 4) * 64 + x + i % 4) * 4;
                        rgba[at..at + 4].try_into().unwrap()
                    });
                    blocks.push(axiom_texture::encode(&texels, usage));
                }
            }
            if format == axiom_texture::Format::Bc7 {
                modes.extend(blocks.iter().map(|b| b[0].trailing_zeros()));
                blocks.extend(axiom_texture::every_division());
            }
            let height = blocks.len() as u32 / 16 * 4;
            let texture = device.create_texture_with_data(
                &queue,
                &wgpu::TextureDescriptor {
                    label: None,
                    size: wgpu::Extent3d {
                        width: 64,
                        height,
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: compressed_format(usage),
                    usage: wgpu::TextureUsages::TEXTURE_BINDING,
                    view_formats: &[],
                },
                Default::default(),
                blocks.as_flattened(),
            );
            let shown = seen(&device, &queue, &texture, 0);
            for (i, block) in blocks.iter().enumerate() {
                for (k, meant) in axiom_texture::decode(*block, format).iter().enumerate() {
                    let at = (i / 16 * 4 + k / 4) * 64 + i % 16 * 4 + k % 4;
                    for c in 0..4 {
                        let off = shown[at][c] * 255.0 - f32::from(meant[c]);
                        // Rounded to 8 bits here, and GPUs weigh the ends of BC5 with few bits:
                        // a GeForce MX150 is off by up to 1.12 % of the range between them
                        // (measured over 10240 pairs). A wrong step would be off by a seventh.
                        let range = match (format, c) {
                            (axiom_texture::Format::Bc5, 0 | 1) => {
                                f32::from(block[c * 8].abs_diff(block[c * 8 + 1]))
                            }
                            _ => 0.0,
                        };
                        assert!(
                            off.abs() < 0.51 + 0.012 * range,
                            "{usage:?} {i} {k} {c}: {off} of {range}"
                        );
                    }
                }
            }
        }
        assert_eq!(modes.into_iter().collect::<Vec<_>>(), [1, 5, 6]);
    }

    /// The compressor makes the levels itself; they are those of the GPU.
    #[test]
    fn both_ways_to_make_a_level_agree() {
        let Some((device, queue)) = device() else {
            return;
        };
        let mut seed = 9;
        for (width, height) in [(16, 16), (12, 7), (5, 1), (1, 3)] {
            let rgba: Vec<u8> = (0..width * height * 4).map(|_| noise(&mut seed)).collect();
            for usage in [Use::Color, Use::Cutout, Use::Linear, Use::Normal] {
                let mut textures = MeshTextures::new(&device, &queue);
                let format = plain_format(usage);
                let (texture, _) = upload(&device, &queue, width, height, &rgba, format, 2);
                textures.make_levels(&device, &texture, usage);
                textures.submit(&queue);
                let gpu = level(&device, &queue, &texture, 1);
                let cpu = axiom_texture::halve(width, height, &rgba, usage, &|| false).unwrap();
                for (i, (a, b)) in gpu.iter().zip(cpu.chunks(4)).enumerate() {
                    assert!(
                        near(*a, b.try_into().unwrap()),
                        "{usage:?} {width}x{height} {i}: {a:?} {b:?}"
                    );
                }
                assert_eq!(gpu.len() * 4, cpu.len());
            }
        }
    }

    pub(crate) fn waves(side: u32) -> Texture {
        let texel = |i: u32| [(i % side * 2) as u8, (i / side * 2) as u8, 90, 255];
        Texture::new(side, side, (0..side * side).flat_map(texel).collect())
    }

    /// As from a picture file.
    pub(crate) fn picture(shift: u32) -> Texture {
        let texel = |i: u32| [(i % 64 * 2) as u8, (i / 64 * 2 + shift) as u8, 90, 255];
        let rgba: Vec<u8> = (0..64 * 64).flat_map(texel).collect();
        let mut file = vec![];
        let mut encoder = png::Encoder::new(&mut file, 64, 64);
        encoder.set_color(png::ColorType::Rgba);
        let mut writer = encoder.write_header().unwrap();
        writer.write_image_data(&rgba).unwrap();
        writer.finish().unwrap();
        axiom_animation::import::texture(&file).unwrap()
    }

    fn finish(textures: &mut MeshTextures, device: &wgpu::Device, queue: &wgpu::Queue) {
        let started = std::time::Instant::now();
        while textures.jobs.waiting() > 0 {
            textures.poll(device, queue);
            assert!(started.elapsed().as_secs() < 60);
        }
        textures.submit(queue);
    }

    #[test]
    fn pixels_leave_main_memory_once_the_gpu_has_them_compressed() {
        let Some((device, queue)) = compressing_device() else {
            return;
        };
        let image = picture(1);
        let mut textures = MeshTextures::new(&device, &queue);
        let uses = [Use::Color, Use::Normal];
        let plain = uses.map(|usage| textures.get(&device, &queue, &image, usage));
        // One after the other: the second still needs them.
        textures.jobs.workers = 1;
        while textures.usage().compressed == 0 {
            textures.poll(&device, &queue);
        }
        assert!(image.pixels.kept() && textures.usage().from_file == 0);
        finish(&mut textures, &device, &queue);
        assert!(!image.pixels.kept());
        drop(plain);
        textures.poll(&device, &queue);
        assert!(!textures.replacing());
        let bytes = axiom_texture::compressed_bytes(64, 64);
        let usage = |separate_bytes| Usage {
            textures: 2,
            bytes: 2 * bytes,
            separate_bytes,
            compressed: 2,
            from_file: 2,
        };
        // No mesh has one; they wait for the next that does.
        textures.prune();
        assert_eq!(textures.usage(), usage(0));
        let color = textures.get(&device, &queue, &image, Use::Color);
        assert!(color.compressed && textures.jobs.waiting() == 0);
        assert_eq!(textures.usage(), usage(bytes));
        // Only the one that nobody has takes of the room.
        textures.resting_bytes = bytes;
        textures.prune();
        assert_eq!(textures.usage(), usage(bytes));
        // With less room the one that nobody has goes.
        textures.resting_bytes = bytes - 1;
        textures.prune();
        assert_eq!(textures.usage().textures, 1);
        drop(color);
        textures.prune();
        assert_eq!(textures.usage(), Usage::default());
        // Made again from the file, and compressed again.
        textures.resting_bytes = bytes;
        let color = textures.get(&device, &queue, &image, Use::Color);
        assert!(!color.compressed && !image.pixels.kept());
        textures.submit(&queue);
        let texels = level(&device, &queue, &color.texture, 0);
        assert_eq!(texels[64 * 3 + 5], [10, 7, 90, 255]);
        finish(&mut textures, &device, &queue);
        drop(color);
        textures.prune();
        assert_eq!(textures.usage().from_file, 1);
        // The asset is gone.
        drop(image);
        textures.prune();
        assert_eq!(textures.usage(), Usage::default());
        device.poll(wgpu::Maintain::Wait);
    }

    /// Both uses of an image are ready in the same frame.
    #[test]
    fn a_plain_texture_does_not_rest_beside_its_compressed_one() {
        let Some((device, queue)) = compressing_device() else {
            return;
        };
        let image = picture(5);
        let mut textures = MeshTextures::new(&device, &queue);
        textures.jobs.enabled = false;
        let uses = [Use::Color, Use::Normal];
        let plain = uses.map(|usage| textures.get(&device, &queue, &image, usage));
        textures.submit(&queue);
        for usage in uses {
            let ready = Ready {
                key: (Arc::as_ptr(&image.pixels) as usize, usage),
                size: (64, 64),
                bytes: vec![0; axiom_texture::compressed_bytes(64, 64) as usize],
            };
            textures.replace(&device, &queue, ready);
        }
        assert!(textures.replacing());
        drop(plain);
        textures.poll(&device, &queue);
        assert!(!textures.replacing());
        let usage = textures.usage();
        assert_eq!((usage.textures, usage.from_file), (2, 2));
        device.poll(wgpu::Maintain::Wait);
    }

    #[test]
    fn the_resting_textures_used_last_stay() {
        let Some((device, queue)) = compressing_device() else {
            return;
        };
        let images = [2, 3, 4].map(picture);
        let mut textures = MeshTextures::new(&device, &queue);
        textures.resting_bytes = 2 * axiom_texture::compressed_bytes(64, 64);
        let mut get = |i: usize| {
            let texture = textures.get(&device, &queue, &images[i], Use::Color);
            finish(&mut textures, &device, &queue);
            drop(texture);
            let texture = textures.get(&device, &queue, &images[i], Use::Color);
            assert!(texture.compressed);
            textures.prune();
            drop(texture);
            textures.prune();
            let there = |image: &Texture| {
                let key = (Arc::as_ptr(&image.pixels) as usize, Use::Color);
                textures.shared.contains_key(&key)
            };
            [0, 1, 2].map(|i| there(&images[i]))
        };
        assert_eq!(get(0), [true, false, false]);
        assert_eq!(get(1), [true, true, false]);
        assert_eq!(get(0), [true, true, false]);
        assert_eq!(get(2), [true, false, true]);
        device.poll(wgpu::Maintain::Wait);
    }

    #[test]
    fn a_compressed_texture_takes_the_place_of_the_plain_one() {
        let Some((device, queue)) = compressing_device() else {
            return;
        };
        let image = waves(64);
        let mut textures = MeshTextures::new(&device, &queue);
        let plain = textures.get(&device, &queue, &image, Use::Color);
        let (small, large) = (
            axiom_texture::compressed_bytes(64, 64),
            (0..7).map(|l| 4 * (64u64 >> l).pow(2)).sum::<u64>(),
        );
        assert!(!textures.replacing() && textures.jobs.waiting() == 1);
        assert_eq!(textures.usage().bytes, large);
        let started = std::time::Instant::now();
        while textures.jobs.waiting() > 0 {
            textures.poll(&device, &queue);
            assert!(started.elapsed().as_secs() < 60);
        }
        // Until the mesh takes the new one both are there.
        assert!(plain.outdated() && textures.replacing());
        let usage = textures.usage();
        assert_eq!((usage.textures, usage.compressed), (1, 1));
        assert_eq!(usage.bytes, small + large);
        let new = textures.get(&device, &queue, &image, Use::Color);
        assert!(new.compressed && !new.outdated() && !Arc::ptr_eq(&new, &plain));
        assert_eq!(textures.jobs.waiting(), 0);
        drop(plain);
        textures.poll(&device, &queue);
        assert!(!textures.replacing());
        let only = Usage {
            textures: 1,
            bytes: small,
            separate_bytes: small,
            compressed: 1,
            from_file: 0,
        };
        assert_eq!(textures.usage(), only);
        textures.submit(&queue);
        device.poll(wgpu::Maintain::Wait);
    }
}
