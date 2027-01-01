//! The editor's surfaces on the window: plain rectangles and the panels' pictures.
use super::{Color32, Rect, Vec2};
use wgpu::util::DeviceExt;

/// A picture that is on the GPU.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct TextureId(usize);

/// A rectangle on whole pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Mark {
    pub clip: Rect,
    pub rect: Rect,
    /// What is on it, and which part: 0 to 1 is all.
    pub image: Option<(TextureId, Rect)>,
    /// Its colour, or what the picture is multiplied by.
    pub color: Color32,
}

impl Mark {
    pub(crate) fn plain(rect: Rect, color: Color32) -> Self {
        Self {
            clip: Rect::EVERYTHING,
            rect,
            image: None,
            color,
        }
    }

    pub(crate) fn image(id: TextureId, rect: Rect, part: Rect) -> Self {
        Self {
            image: Some((id, part)),
            ..Self::plain(rect, Color32::WHITE)
        }
    }
}

/// A rectangle for the GPU: its edges on the target and in the picture, and its colour.
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct Quad {
    /// Left, top, right, bottom; -1 to 1, upwards.
    place: [f32; 4],
    part: [f32; 4],
    color: [u8; 4],
}

/// What is drawn with one call.
struct Call {
    /// x, y, width, height in pixels.
    clip: [u32; 4],
    image: usize,
}

pub(crate) struct Quads {
    pipeline: wgpu::RenderPipeline,
    layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    /// The first one is white; the others are by their `TextureId`.
    images: Vec<Option<wgpu::BindGroup>>,
    buffer: wgpu::Buffer,
    quads: Vec<Quad>,
    calls: Vec<Call>,
}

/// How many rectangles there is room for at first.
const ROOM: u64 = 64;

const SHADER: &str = r"
@group(0) @binding(0) var image: texture_2d<f32>;
@group(0) @binding(1) var nearest: sampler;

struct Corner {
    @builtin(position) at: vec4<f32>,
    @location(0) part: vec2<f32>,
    @location(1) color: vec4<f32>,
}

@vertex
fn corner(
    @builtin(vertex_index) n: u32,
    @location(0) place: vec4<f32>,
    @location(1) part: vec4<f32>,
    @location(2) color: vec4<f32>,
) -> Corner {
    let far = vec2(f32(n & 1u), f32(n >> 1u));
    return Corner(
        vec4(mix(place.xy, place.zw, far), 0.0, 1.0),
        mix(part.xy, part.zw, far),
        color,
    );
}

// The colours are multiplied and mixed as they are on the screen, not in linear light.
fn mixed(in: Corner) -> vec4<f32> {
    let light = textureSample(image, nearest, in.part);
    let low = light.rgb * 12.92;
    let high = 1.055 * pow(light.rgb, vec3(1.0 / 2.4)) - 0.055;
    let seen = select(high, low, light.rgb < vec3(0.0031308));
    return in.color * vec4(seen, light.a);
}

@fragment
fn paint(in: Corner) -> @location(0) vec4<f32> {
    return mixed(in);
}

// For a target that takes linear light.
@fragment
fn paint_light(in: Corner) -> @location(0) vec4<f32> {
    let seen = mixed(in);
    let low = seen.rgb / 12.92;
    let high = pow((seen.rgb + 0.055) / 1.055, vec3(2.4));
    return vec4(select(high, low, seen.rgb < vec3(0.04045)), seen.a);
}
";

fn buffer(device: &wgpu::Device, quads: u64) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("shell quads"),
        size: quads * size_of::<Quad>() as u64,
        usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    })
}

impl Quads {
    pub(crate) fn new(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        format: wgpu::TextureFormat,
    ) -> Self {
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("shell image"),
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
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("shell quads"),
            source: wgpu::ShaderSource::Wgsl(SHADER.into()),
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("shell quads"),
            bind_group_layouts: &[&layout],
            push_constant_ranges: &[],
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("shell quads"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &module,
                entry_point: Some("corner"),
                compilation_options: Default::default(),
                buffers: &[wgpu::VertexBufferLayout {
                    array_stride: size_of::<Quad>() as u64,
                    step_mode: wgpu::VertexStepMode::Instance,
                    attributes: &wgpu::vertex_attr_array![
                        0 => Float32x4, 1 => Float32x4, 2 => Unorm8x4
                    ],
                }],
            },
            fragment: Some(wgpu::FragmentState {
                module: &module,
                entry_point: Some(if format.is_srgb() {
                    "paint_light"
                } else {
                    "paint"
                }),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: Some(wgpu::BlendState {
                        color: wgpu::BlendComponent::OVER,
                        alpha: wgpu::BlendComponent::OVER,
                    }),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleStrip,
                ..Default::default()
            },
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview: None,
            cache: None,
        });
        let white = device.create_texture_with_data(
            queue,
            &wgpu::TextureDescriptor {
                label: Some("shell white"),
                size: wgpu::Extent3d::default(),
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba8Unorm,
                usage: wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            },
            wgpu::util::TextureDataOrder::LayerMajor,
            &[255; 4],
        );
        let mut quads = Self {
            pipeline,
            layout,
            sampler: device.create_sampler(&wgpu::SamplerDescriptor::default()),
            images: vec![],
            buffer: buffer(device, ROOM),
            quads: vec![],
            calls: vec![],
        };
        quads.add(device, &white.create_view(&Default::default()));
        quads
    }

    fn bind(&self, device: &wgpu::Device, view: &wgpu::TextureView) -> wgpu::BindGroup {
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("shell image"),
            layout: &self.layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&self.sampler),
                },
            ],
        })
    }

    /// A picture to draw with, until `remove`.
    pub(crate) fn add(&mut self, device: &wgpu::Device, view: &wgpu::TextureView) -> TextureId {
        let image = Some(self.bind(device, view));
        let free = self.images.iter().position(Option::is_none);
        let at = free.unwrap_or_else(|| {
            self.images.push(None);
            self.images.len() - 1
        });
        self.images[at] = image;
        TextureId(at)
    }

    /// Another picture under the same name.
    pub(crate) fn set(&mut self, device: &wgpu::Device, id: TextureId, view: &wgpu::TextureView) {
        self.images[id.0] = Some(self.bind(device, view));
    }

    pub(crate) fn remove(&mut self, id: TextureId) {
        self.images[id.0] = None;
    }

    /// Takes the rectangles of a frame, from below, for a target of `size` pixels. Returns how
    /// many draw calls they are.
    pub(crate) fn prepare(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        marks: &[Mark],
        scale: f32,
        size: [u32; 2],
    ) -> u32 {
        self.quads.clear();
        self.calls.clear();
        let all = Vec2::new(size[0] as f32, size[1] as f32);
        // A cast stops at 0.
        let pixel = |v: f32, most: u32| ((v * scale).round() as u32).min(most);
        for mark in marks {
            let (image, part) = match mark.image {
                Some((id, part)) => (id.0, part),
                None => (0, Rect::from_min_max((0.0, 0.0).into(), (1.0, 1.0).into())),
            };
            let (x, y) = (
                pixel(mark.clip.min.x, size[0]),
                pixel(mark.clip.min.y, size[1]),
            );
            let clip = [
                x,
                y,
                pixel(mark.clip.max.x, size[0]).saturating_sub(x),
                pixel(mark.clip.max.y, size[1]).saturating_sub(y),
            ];
            let there = self.images.get(image).is_some_and(Option::is_some);
            if clip[2] == 0 || clip[3] == 0 || !there {
                continue;
            }
            let min = (mark.rect.min.to_vec2() * scale).round() / all;
            let max = (mark.rect.max.to_vec2() * scale).round() / all;
            self.calls.push(Call { clip, image });
            self.quads.push(Quad {
                place: [
                    2.0 * min.x - 1.0,
                    1.0 - 2.0 * min.y,
                    2.0 * max.x - 1.0,
                    1.0 - 2.0 * max.y,
                ],
                part: [part.min.x, part.min.y, part.max.x, part.max.y],
                color: mark.color.to_array(),
            });
        }
        let count = self.quads.len() as u64;
        if count * size_of::<Quad>() as u64 > self.buffer.size() {
            self.buffer = buffer(device, count.next_power_of_two());
        }
        queue.write_buffer(&self.buffer, 0, bytemuck::cast_slice(&self.quads));
        count as u32
    }

    /// Draws what `prepare` took.
    pub(crate) fn draw(&self, pass: &mut wgpu::RenderPass<'_>) {
        if self.calls.is_empty() {
            return;
        }
        pass.set_pipeline(&self.pipeline);
        pass.set_vertex_buffer(0, self.buffer.slice(..));
        for (at, call) in (0..).zip(&self.calls) {
            let [x, y, w, h] = call.clip;
            pass.set_scissor_rect(x, y, w, h);
            pass.set_bind_group(0, &self.images[call.image], &[]);
            pass.draw(0..4, at..at + 1);
        }
    }
}
