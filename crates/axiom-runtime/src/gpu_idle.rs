//! The first texture made after the GPU had nothing to do for a while can be a dead one: what is
//! drawn on it or cleared never arrives, for as long as it lives. Seen with an NVIDIA MX150
//! (driver 566.14, Vulkan) after some 10 to 15 seconds: a window that was minimized, or a long
//! load. The next texture is a good one, so a small one goes first.
//!
//! With several devices at a time it does not take seconds: of six that each waited for the GPU
//! (`Maintain::Wait`, or for the submission before the last) and then made a texture and wrote to
//! it, 66 of some 1,800 such textures stayed empty, and none of some 600 with the small one first.
use std::time::{Duration, Instant};

/// Shorter than any idle time that gave a dead texture.
const IDLE: Duration = Duration::from_secs(5);

/// When the device was last given work.
pub(crate) struct Idle(Instant);

impl Idle {
    pub(crate) fn new() -> Self {
        Self(Instant::now())
    }

    /// It was given work now.
    pub(crate) fn worked(&mut self, now: Instant) {
        self.0 = now;
    }

    /// Before the first texture of a frame: takes the dead one, if the device was idle.
    /// `true`: it was.
    pub(crate) fn end(&self, device: &wgpu::Device, now: Instant) -> bool {
        let idle = now.duration_since(self.0) >= IDLE;
        if idle {
            take_dead_texture(device);
        }
        idle
    }
}

pub(crate) fn take_dead_texture(device: &wgpu::Device) {
    let dead = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("first after idle"),
        size: wgpu::Extent3d {
            width: 1,
            height: 1,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Bgra8UnormSrgb,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    drop(dead);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::content_hud::other_target;

    #[test]
    fn a_small_texture_goes_first_after_an_idle_time_only() {
        let Some((device, ..)) = other_target([64, 64]) else {
            return;
        };
        let mut idle = Idle::new();
        let start = idle.0;
        let at = |secs| start + Duration::from_secs(secs);
        assert!(!idle.end(&device, at(4)));
        // A frame without work (a minimized window) is still idle.
        assert!(idle.end(&device, at(6)) && idle.end(&device, at(7)));
        idle.worked(at(7));
        assert!(!idle.end(&device, at(11)) && idle.end(&device, at(12)));
    }

    /// `cargo test -p axiom-runtime --lib gpu_idle -- --ignored --nocapture`
    #[test]
    #[ignore = "waits until the GPU sleeps, 40 s"]
    fn the_first_texture_after_an_idle_time_can_be_drawn_on() {
        let Some((device, queue, _)) = other_target([64, 64]) else {
            return;
        };
        let red = || {
            let texture = crate::content_hud::test_texture(&device, [448, 640]);
            let view = texture.create_view(&Default::default());
            let mut encoder = device.create_command_encoder(&Default::default());
            encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: None,
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::RED),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
            });
            queue.submit([encoder.finish()]);
            crate::editor::panel::testing::read(&device, &queue, &texture)[2]
        };
        assert_eq!(red(), 255);
        std::thread::sleep(Duration::from_secs(20));
        println!("without the small one: {}", red());
        std::thread::sleep(Duration::from_secs(20));
        take_dead_texture(&device);
        assert_eq!(red(), 255);
    }
}
