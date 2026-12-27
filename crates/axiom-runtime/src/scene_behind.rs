//! What a blended custom surface sees behind it (`axiom_scene_behind`): the picture of its camera
//! after everything opaque and the sky, copied once per camera, and the depth of the same pixels.
//! Nothing is allocated or copied while no surface in view asks for it.

pub(crate) fn layout(device: &wgpu::Device) -> wgpu::BindGroupLayout {
    let texture = |binding: u32, sample_type: wgpu::TextureSampleType| wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Texture {
            sample_type,
            view_dimension: wgpu::TextureViewDimension::D2,
            multisampled: false,
        },
        count: None,
    };
    device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("scene behind"),
        entries: &[
            texture(0, wgpu::TextureSampleType::Float { filterable: true }),
            texture(1, wgpu::TextureSampleType::Depth),
        ],
    })
}

fn bind(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    color: &wgpu::Texture,
    depth: &wgpu::TextureView,
) -> wgpu::BindGroup {
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("scene behind"),
        layout,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(
                    &color.create_view(&Default::default()),
                ),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::TextureView(depth),
            },
        ],
    })
}

fn texture(
    device: &wgpu::Device,
    size: wgpu::Extent3d,
    format: wgpu::TextureFormat,
) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some("scene behind"),
        size,
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    })
}

/// The group where there is no picture: a single pixel.
pub(crate) fn none(device: &wgpu::Device, layout: &wgpu::BindGroupLayout) -> wgpu::BindGroup {
    let color = texture(
        device,
        Default::default(),
        wgpu::TextureFormat::Rgba8UnormSrgb,
    );
    let depth = crate::render::depth_view(device, 1, 1, "no scene behind", true);
    bind(device, layout, &color, &depth)
}

pub(crate) struct SceneBehind {
    color: wgpu::Texture,
    pub(crate) group: wgpu::BindGroup,
}

impl SceneBehind {
    /// For pictures like `from`, whose depth is `depth`.
    pub(crate) fn new(
        device: &wgpu::Device,
        layout: &wgpu::BindGroupLayout,
        from: &wgpu::Texture,
        depth: &wgpu::TextureView,
    ) -> Self {
        let color = texture(device, from.size(), from.format());
        let group = bind(device, layout, &color, depth);
        Self { color, group }
    }

    pub(crate) fn fits(&self, from: &wgpu::Texture) -> bool {
        self.color.size() == from.size() && self.color.format() == from.format()
    }

    /// Copies the pixels `[x, y, width, height]` of `from`.
    pub(crate) fn copy(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        from: &wgpu::Texture,
        [x, y, width, height]: [u32; 4],
    ) {
        let part = |texture| wgpu::TexelCopyTextureInfo {
            texture,
            mip_level: 0,
            origin: wgpu::Origin3d { x, y, z: 0 },
            aspect: wgpu::TextureAspect::All,
        };
        encoder.copy_texture_to_texture(
            part(from),
            part(&self.color),
            wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
        );
    }

    pub(crate) fn bytes(&self) -> u64 {
        let texel = self.color.format().block_copy_size(None).unwrap_or(0);
        let size = self.color.size();
        u64::from(size.width) * u64::from(size.height) * u64::from(texel)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shader::{Alpha, Prepared, PreparedMaterial, PARAMETER_SLOTS};
    use std::sync::Arc;
    use wgpu::util::DeviceExt;

    const SIDE: u32 = 64;
    const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8UnormSrgb;

    fn device() -> Option<(wgpu::Device, wgpu::Queue)> {
        let instance = wgpu::Instance::default();
        let adapter = pollster::block_on(instance.request_adapter(&Default::default()))?;
        let descriptor = wgpu::DeviceDescriptor {
            required_limits: crate::render::surface_limits(&adapter.limits()),
            ..Default::default()
        };
        let got = pollster::block_on(adapter.request_device(&descriptor, None)).ok()?;
        crate::hdr_build::install_error_handler(&got.0);
        Some(got)
    }

    fn book(hook: &str) -> Arc<Prepared> {
        let mut book = Prepared::default();
        book.programs.insert("s".into(), hook.into());
        let material = PreparedMaterial {
            shader: "s".into(),
            values: [0.0; PARAMETER_SLOTS],
            tint: [1.0; 4],
            alpha: Alpha::Blend,
            cutoff: 0.5,
            double_sided: Some(true),
            textures: Default::default(),
        };
        book.materials.insert("m".into(), material);
        Arc::new(book)
    }

    /// The camera at the origin looks along -Z with a field of 90 degrees.
    fn globals(viewport: [f32; 4]) -> crate::render::Globals {
        let view = glam::Mat4::perspective_rh(std::f32::consts::FRAC_PI_2, 1.0, 0.5, 100.0);
        let mut globals: crate::render::Globals = bytemuck::Zeroable::zeroed();
        globals.view_proj = view.to_cols_array_2d();
        globals.inv_view_proj = view.inverse().to_cols_array_2d();
        globals.sky_viewport = viewport;
        globals.view_params = [0.5, 100.0, 0.0, 0.0];
        // Authored lighting: the surroundings are green, tone mapped to 0.5.
        globals.ambient = [
            [0.0, 0.7, 0.0, 0.0],
            [0.0, 0.7, 0.0, 1.0],
            [0.0, 0.7, 0.0, 0.0],
        ];
        globals
    }

    /// Draws a pane of glass at z = -2 over a picture that is red on the left and blue on the
    /// right, whose depth is that of z = -10. `rect`: the viewport. The pixels, linear.
    fn draw(hook: &str, rect: [f32; 4], copied: bool) -> Option<Vec<[f32; 4]>> {
        let (device, queue) = device()?;
        let target = |usage| {
            device.create_texture(&wgpu::TextureDescriptor {
                label: None,
                size: wgpu::Extent3d {
                    width: SIDE,
                    height: SIDE,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: FORMAT,
                usage,
                view_formats: &[],
            })
        };
        let picture = target(
            wgpu::TextureUsages::COPY_SRC
                | wgpu::TextureUsages::COPY_DST
                | wgpu::TextureUsages::RENDER_ATTACHMENT,
        );
        let pixels: Vec<u8> = (0..SIDE * SIDE)
            .flat_map(|i| {
                if i % SIDE < SIDE / 2 {
                    [255, 0, 0, 255]
                } else {
                    [0, 0, 255, 255]
                }
            })
            .collect();
        queue.write_texture(
            picture.as_image_copy(),
            &pixels,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(SIDE * 4),
                rows_per_image: None,
            },
            picture.size(),
        );
        let depth = crate::render::depth_view(&device, SIDE, SIDE, "test depth", true);

        // As the renderer does: whole pixels from the one the viewport starts in.
        let [x, y, w, h] = rect;
        let scissor = [x, y, x + w - x.floor(), y + h - y.floor()].map(|v| v.floor() as u32);
        let globals = globals(rect);
        let uniform = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: None,
            contents: bytemuck::bytes_of(&globals),
            usage: wgpu::BufferUsages::UNIFORM,
        });
        let ibl = crate::ibl::IblGpu::new(&device);
        let local = crate::shadow_local::LocalShadowGpu::new(&device);
        let shadow = crate::render::depth_view(&device, 4, 4, "test shadow", true);
        let compare = device.create_sampler(&wgpu::SamplerDescriptor {
            compare: Some(wgpu::CompareFunction::LessEqual),
            ..Default::default()
        });
        let scene = crate::render::scene_bind_layout(&device);
        let bind =
            crate::render::scene_bind(&device, &scene, &uniform, &shadow, &compare, &local, &ibl);
        let meshes = crate::mesh_render::tests::renderer(&device, &queue);
        let mut shaders =
            crate::shader_gpu::ShaderGpu::new(&device, &queue, FORMAT, &scene, meshes.layouts());
        if !shaders.stats.scene_inputs {
            return None;
        }
        shaders.prepare(&device, &queue, &book(hook)).unwrap();
        let material = &shaders.materials["m"];
        assert!(material.sees_behind() && shaders.sees_behind());

        let vertices = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: None,
            contents: bytemuck::cast_slice(&crate::render::cube_vertices()),
            usage: wgpu::BufferUsages::VERTEX,
        });
        let pane = crate::presentation::Instance::new(
            glam::Mat4::from_translation(glam::Vec3::NEG_Z * 2.0)
                * glam::Mat4::from_scale(glam::Vec3::new(20.0, 20.0, 0.001)),
            [1.0; 3],
            0.0,
            false,
        );
        let instances = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: None,
            contents: bytemuck::bytes_of(&pane),
            usage: wgpu::BufferUsages::VERTEX,
        });
        let behind = SceneBehind::new(&device, &shaders.behind_layout, &picture, &depth);
        assert!(behind.fits(&picture));
        assert_eq!(behind.bytes(), u64::from(SIDE * SIDE * 4));
        let place = glam::Mat4::from_cols_array_2d(&globals.view_proj)
            .project_point3(glam::Vec3::NEG_Z * 10.0);
        let mut encoder = device.create_command_encoder(&Default::default());
        encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("test depth"),
            color_attachments: &[],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: &depth,
                depth_ops: Some(wgpu::Operations {
                    load: wgpu::LoadOp::Clear(place.z),
                    store: wgpu::StoreOp::Store,
                }),
                stencil_ops: None,
            }),
            timestamp_writes: None,
            occlusion_query_set: None,
        });
        if copied {
            behind.copy(&mut encoder, &picture, scissor);
        }
        {
            let view = picture.create_view(&Default::default());
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("test glass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Load,
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &depth,
                    depth_ops: None,
                    stencil_ops: None,
                }),
                timestamp_writes: None,
                occlusion_query_set: None,
            });
            pass.set_viewport(x, y, w, h, 0.0, 1.0);
            let [sx, sy, sw, sh] = scissor;
            pass.set_scissor_rect(sx, sy, sw, sh);
            pass.set_bind_group(0, &bind, &[0]);
            pass.set_vertex_buffer(0, vertices.slice(..));
            pass.set_vertex_buffer(1, instances.slice(..));
            pass.set_pipeline(material.pipeline(false, true, true));
            shaders.bind_material(&mut pass, material, None, copied.then_some(&behind.group));
            pass.draw(0..36, 0..1);
        }
        let read = device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: u64::from(SIDE * SIDE * 4),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        encoder.copy_texture_to_buffer(
            picture.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &read,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(SIDE * 4),
                    rows_per_image: None,
                },
            },
            picture.size(),
        );
        device.push_error_scope(wgpu::ErrorFilter::Validation);
        queue.submit(Some(encoder.finish()));
        read.slice(..)
            .map_async(wgpu::MapMode::Read, |mapped| mapped.unwrap());
        device.poll(wgpu::Maintain::Wait);
        let problem = pollster::block_on(device.pop_error_scope());
        assert!(problem.is_none(), "{problem:?}");
        let linear = |v: u8| {
            let v = f32::from(v) / 255.0;
            if v <= 0.04045 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        };
        let bytes = read.slice(..).get_mapped_range();
        let (pixels, _) = bytes.as_chunks::<4>();
        Some(pixels.iter().map(|p| p.map(linear)).collect())
    }

    fn at(pixels: &[[f32; 4]], x: u32, y: u32) -> [f32; 3] {
        let [r, g, b, _] = pixels[(y * SIDE + x) as usize];
        [r, g, b]
    }

    fn near(a: [f32; 3], b: [f32; 3]) -> bool {
        a.iter().zip(b).all(|(a, b)| (a - b).abs() < 0.02)
    }

    const WHOLE: [f32; 4] = [0.0, 0.0, SIDE as f32, SIDE as f32];

    #[test]
    fn a_pane_shows_the_picture_behind_it_where_it_asks() {
        let hook = "fn surface(s: SurfaceInput) -> vec4<f32> { let b = axiom_scene_behind(axiom_screen_uv(s.world_position)); return vec4<f32>(b.color * 0.5, 1.0); }";
        let Some(pixels) = draw(hook, WHOLE, true) else {
            return;
        };
        for y in [0, 31, 63] {
            for (x, half) in [
                (0, [0.5, 0.0, 0.0]),
                (31, [0.5, 0.0, 0.0]),
                (32, [0.0, 0.0, 0.5]),
            ] {
                let seen = at(&pixels, x, y);
                assert!(near(seen, half), "{x} {y}: {seen:?}");
            }
        }
        // A quarter of the picture to the right.
        let hook = "fn surface(s: SurfaceInput) -> vec4<f32> { let b = axiom_scene_behind(axiom_screen_uv(s.world_position) + vec2<f32>(0.25, 0.0)); return vec4<f32>(b.color, 1.0); }";
        let pixels = draw(hook, WHOLE, true).unwrap();
        for (x, seen) in [(14, [1.0, 0.0, 0.0]), (17, [0.0, 0.0, 1.0])] {
            assert!(
                near(at(&pixels, x, 20), seen),
                "{x}: {:?}",
                at(&pixels, x, 20)
            );
        }
    }

    #[test]
    fn it_knows_where_that_is() {
        let hook = "fn surface(s: SurfaceInput) -> vec4<f32> { let b = axiom_scene_behind(axiom_screen_uv(s.world_position)); let deep = distance(b.position, s.world_position); return vec4<f32>(-b.position.z / 20.0, abs(b.distance - length(b.position)) * 9.0 + abs(b.position.x) / 20.0, deep / 20.0, 1.0); }";
        let Some(pixels) = draw(hook, WHOLE, true) else {
            return;
        };
        // In the middle: 10 m away, 8 m behind the pane. At the left edge 10 m to the side.
        let seen = at(&pixels, 32, 32);
        assert!(near(seen, [0.5, 0.01, 0.4]), "{seen:?}");
        let seen = at(&pixels, 0, 32);
        assert!(near(seen, [0.5, 0.49, 0.56]), "{seen:?}");
        // At the upper edge 10 m up.
        let seen = at(&pixels, 32, 0);
        assert!(near(seen, [0.5, 0.01, 0.56]), "{seen:?}");
        // Between two pixels it is one of them, not a mixture: red only on the left.
        let hook = "fn surface(s: SurfaceInput) -> vec4<f32> { let b = axiom_scene_behind(axiom_screen_uv(s.world_position) + vec2<f32>(0.4 / 64.0, 0.0)); return vec4<f32>(b.color.r, step(0.0, b.position.x), fract(b.position.x * 3.2), 1.0); }";
        let pixels = draw(hook, WHOLE, true).unwrap();
        // The place is that of its middle: 64 of them are 20 m there.
        for (x, seen) in [(31, [1.0, 0.0, 0.5]), (32, [0.0, 1.0, 0.5])] {
            let pixel = at(&pixels, x, 20);
            assert!(near(pixel, seen), "{x}: {pixel:?}");
        }
    }

    /// A camera beside another one sees its own part only.
    #[test]
    fn it_ends_at_the_viewport() {
        let hook = "fn surface(s: SurfaceInput) -> vec4<f32> { let b = axiom_scene_behind(axiom_screen_uv(s.world_position) - vec2<f32>(0.6, 0.0)); return vec4<f32>(b.color, 1.0); }";
        let side = SIDE as f32;
        // The second one starts inside a pixel that the camera on the left draws.
        for from in [32.0, 31.75] {
            let Some(pixels) = draw(hook, [from, 0.0, side - from, side], true) else {
                return;
            };
            for x in [32, 40, 50, 63] {
                let seen = at(&pixels, x, 30);
                assert!(near(seen, [0.0, 0.0, 1.0]), "{from} {x}: {seen:?}");
            }
            // That pixel is drawn by both.
            if from == 32.0 {
                assert!(near(at(&pixels, 31, 30), [1.0, 0.0, 0.0]));
            }
        }
    }

    #[test]
    fn without_a_picture_it_is_the_light_of_the_surroundings() {
        let hook = "fn surface(s: SurfaceInput) -> vec4<f32> { let b = axiom_scene_behind(axiom_screen_uv(s.world_position)); return vec4<f32>(b.color, 1.0); }";
        let Some(pixels) = draw(hook, WHOLE, false) else {
            return;
        };
        let seen = at(&pixels, 32, 32);
        assert!(near(seen, [0.0, 0.5, 0.0]), "{seen:?}");
    }
}
