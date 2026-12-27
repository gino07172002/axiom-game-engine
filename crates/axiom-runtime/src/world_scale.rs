//! Player `display.render_scale`: the world is drawn with fewer pixels than the window has and
//! enlarged to it, before the interface, which keeps every pixel. At 1 nothing here is allocated
//! or drawn.
use crate::gpu_timing::{GpuTimer, Section};

pub(crate) struct WorldScale {
    format: wgpu::TextureFormat,
    layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    pipeline: wgpu::RenderPipeline,
    scale: f32,
    /// The finished world, in the format of the window.
    target: Option<(wgpu::Texture, wgpu::TextureView, wgpu::BindGroup)>,
}

/// The pixels of the world on a window of `window` pixels.
pub(crate) fn world_size(window: [u32; 2], scale: f32) -> [u32; 2] {
    window.map(|n| ((n as f32 * scale).round() as u32).clamp(1, n.max(1)))
}

impl WorldScale {
    pub(crate) fn new(device: &wgpu::Device, format: wgpu::TextureFormat) -> Self {
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("upscale"),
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
            label: Some("upscale"),
            source: wgpu::ShaderSource::Wgsl(include_str!("upscale.wgsl").into()),
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("upscale"),
            bind_group_layouts: &[&layout],
            push_constant_ranges: &[],
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("upscale"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vertex"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fragment"),
                compilation_options: Default::default(),
                targets: &[Some(format.into())],
            }),
            primitive: Default::default(),
            depth_stencil: None,
            multisample: Default::default(),
            multiview: None,
            cache: None,
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("upscale"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        Self {
            format,
            layout,
            sampler,
            pipeline,
            scale: 1.0,
            target: None,
        }
    }

    pub(crate) fn scale(&self) -> f32 {
        self.scale
    }

    /// Whether this is another scale. The caller then calls [`Self::resize`].
    pub(crate) fn set(&mut self, scale: f32) -> bool {
        let scale = scale.clamp(0.5, 1.0);
        std::mem::replace(&mut self.scale, scale) != scale
    }

    /// Makes the target for a window of `window` pixels.
    pub(crate) fn resize(&mut self, device: &wgpu::Device, window: [u32; 2]) {
        self.target = None;
        let [width, height] = world_size(window, self.scale);
        if [width, height] == window {
            return;
        }
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("scaled world"),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: self.format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                | wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let view = texture.create_view(&Default::default());
        let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("upscale"),
            layout: &self.layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&self.sampler),
                },
            ],
        });
        self.target = Some((texture, view, bind));
    }

    /// Where the finished world goes instead of the window.
    pub(crate) fn view(&self) -> Option<&wgpu::TextureView> {
        self.target.as_ref().map(|(_, view, _)| view)
    }

    /// The texture of [`Self::view`].
    pub(crate) fn texture(&self) -> Option<&wgpu::Texture> {
        self.target.as_ref().map(|(texture, ..)| texture)
    }

    /// Draws the world over the whole of `window`. Returns the draw count.
    pub(crate) fn draw(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        timer: &mut GpuTimer,
        window: &wgpu::TextureView,
    ) -> u32 {
        let Some((.., bind)) = &self.target else {
            return 0;
        };
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("upscale"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: window,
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
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, bind, &[]);
        pass.draw(0..3, 0..1);
        drop(pass);
        timer.mark(encoder, Section::Upscale);
        1
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_world_has_a_share_of_the_pixels_of_the_window() {
        assert_eq!(world_size([1920, 1080], 1.0), [1920, 1080]);
        assert_eq!(world_size([1920, 1080], 0.5), [960, 540]);
        assert_eq!(world_size([1281, 721], 0.75), [961, 541]);
        assert_eq!(world_size([1, 1], 0.5), [1, 1]);
    }
}
