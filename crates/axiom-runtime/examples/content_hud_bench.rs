//! Axiom UI migration M2 cost check: CPU time and heap allocations of one frame of the
//! `ui.document` HUD drawn by Axiom UI (`ContentHud`), against the egui HUD it replaces, for
//! `content/adv` and `content/axiom-town` in a 1280x720 window.
//!
//! - `steady`: `prepare` with nothing changed (the snapshot is built and compared, the last
//!   lowering is kept): the per-frame cost of a HUD that does not change.
//! - `relayout`: `prepare` with the output line changing every frame (a full lowering).
//! - `render_cpu` / `render_wait`: `render` onto a 1280x720 texture, the call alone and until
//!   the GPU has finished; skipped without a GPU adapter.
//! - `egui`: the egui HUD's pass and tessellation (`ui_layout_bench`); not the same stages:
//!   egui's GPU upload and paint are not included.
//!
//! `cargo run -p axiom-runtime --example content_hud_bench [--release]`; prints one JSON line.
//! Label results debug / release.
use axiom_core::ContentPackage;
use axiom_official::installed_registry;
use axiom_runtime::content_hud::{ContentHud, HudInput};
use axiom_runtime::plugin_hud::{HudView, PluginHuds};
use axiom_runtime::{ui::UiState, ActionMap, WorldRuntime};
use egui::{Pos2, Rect, Vec2};
use serde_json::{json, Value};
use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::time::Instant;

struct Counting;
static ALLOCS: AtomicU64 = AtomicU64::new(0);
static BYTES: AtomicU64 = AtomicU64::new(0);
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        ALLOCS.fetch_add(1, Relaxed);
        BYTES.fetch_add(layout.size() as u64, Relaxed);
        System.alloc(layout)
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        System.dealloc(ptr, layout)
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        ALLOCS.fetch_add(1, Relaxed);
        BYTES.fetch_add(new_size as u64, Relaxed);
        System.realloc(ptr, layout, new_size)
    }
}
#[global_allocator]
static GLOBAL: Counting = Counting;

const WARMUP: usize = 20;
const FRAMES: usize = 300;
const SIZE: [u32; 2] = [1280, 720];

fn runtime(content: &str) -> WorldRuntime {
    let world = ContentPackage::load(
        format!("{}/../../content/{content}", env!("CARGO_MANIFEST_DIR")),
        &installed_registry().authoring,
    )
    .unwrap()
    .world;
    let mut r = WorldRuntime::new(world, 1, installed_registry()).unwrap();
    r.step(&ActionMap::default());
    r
}

fn input(output: Option<&str>) -> HudInput<'_> {
    HudInput {
        live: true,
        output,
        ..Default::default()
    }
}

/// Mean and 95th percentile (ms), and allocations and bytes per frame, of `frame`.
fn measure(mut frame: impl FnMut(usize)) -> Value {
    for k in 0..WARMUP {
        frame(k);
    }
    let mut times = Vec::with_capacity(FRAMES);
    let (allocs, bytes) = (ALLOCS.load(Relaxed), BYTES.load(Relaxed));
    for k in 0..FRAMES {
        let start = Instant::now();
        frame(k);
        times.push(start.elapsed().as_secs_f64() * 1000.0);
    }
    let (allocs, bytes) = (ALLOCS.load(Relaxed) - allocs, BYTES.load(Relaxed) - bytes);
    times.sort_by(f64::total_cmp);
    json!({
        "mean_ms": times.iter().sum::<f64>() / FRAMES as f64,
        "p95_ms": times[FRAMES * 95 / 100],
        "allocs_per_frame": allocs as f64 / FRAMES as f64,
        "bytes_per_frame": bytes as f64 / FRAMES as f64,
    })
}

fn gpu() -> Option<(wgpu::Device, wgpu::Queue, wgpu::Texture)> {
    let instance = wgpu::Instance::new(&wgpu::InstanceDescriptor::default());
    let adapter =
        pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default()))?;
    let (device, queue) =
        pollster::block_on(adapter.request_device(&Default::default(), None)).ok()?;
    let target = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("content hud bench target"),
        size: wgpu::Extent3d {
            width: SIZE[0],
            height: SIZE[1],
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Bgra8UnormSrgb,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
        view_formats: &[],
    });
    Some((device, queue, target))
}

fn scene(content: &str, gpu: Option<&(wgpu::Device, wgpu::Queue, wgpu::Texture)>) -> Value {
    let r = runtime(content);
    let g = r.state().gameplay.as_ref();
    let mut hud = ContentHud::new();
    let steady = measure(|_| {
        hud.prepare(g, SIZE[0], SIZE[1], 1.0, input(None)).unwrap();
    });
    let relayout = measure(|k| {
        let line = if k % 2 == 0 { "OK a" } else { "OK b" };
        hud.prepare(g, SIZE[0], SIZE[1], 1.0, input(Some(line)))
            .unwrap();
    });
    let commands = hud.observation().map_or(0, |o| o.widgets.len());
    let (render_cpu, render_wait) = match gpu {
        Some((device, queue, target)) => {
            hud.prepare(g, SIZE[0], SIZE[1], 1.0, input(None)).unwrap();
            let cpu = measure(|_| {
                hud.render(device, queue, target, 1.0).unwrap();
            });
            let wait = measure(|_| {
                hud.render(device, queue, target, 1.0).unwrap();
                device.poll(wgpu::Maintain::Wait);
            });
            (cpu, wait)
        }
        None => (Value::Null, Value::Null),
    };
    let ctx = egui::Context::default();
    let mut ui = UiState {
        playing: true,
        ..Default::default()
    };
    let egui = measure(|_| {
        let raw = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(
                Pos2::ZERO,
                Vec2::new(SIZE[0] as f32, SIZE[1] as f32),
            )),
            ..Default::default()
        };
        let out = ctx.run(raw, |ctx| {
            let _ = r.draw_ui(ctx, &mut ui);
        });
        let _ = ctx.tessellate(out.shapes, out.pixels_per_point);
    });
    json!({
        "widgets_observed": commands,
        "steady": steady,
        "relayout": relayout,
        "render_cpu": render_cpu,
        "render_wait": render_wait,
        "egui": egui,
    })
}

/// The same stages for a system's HUD (plan M3): `content/action`, whose HUD Axiom UI draws from
/// an AUL document. `relayout` switches between a world with a target locked and one without.
fn plugin(gpu: Option<&(wgpu::Device, wgpu::Queue, wgpu::Texture)>) -> Value {
    let free = runtime("action");
    let mut locked = runtime("action");
    locked
        .command(&axiom_core::gameplay::RuntimeCommand::Call {
            capability: "action".into(),
            action: "lock".into(),
            args: json!({}),
        })
        .unwrap();
    locked.step(&ActionMap::default());
    let view = HudView {
        playing: true,
        ..Default::default()
    };
    let mut huds = PluginHuds::default();
    let start = Instant::now();
    huds.prepare(&free, view, SIZE[0], SIZE[1], 1.0).unwrap();
    let first_ms = start.elapsed().as_secs_f64() * 1000.0;
    let steady = measure(|_| huds.prepare(&free, view, SIZE[0], SIZE[1], 1.0).unwrap());
    let relayout = measure(|k| {
        let world = if k % 2 == 0 { &locked } else { &free };
        huds.prepare(world, view, SIZE[0], SIZE[1], 1.0).unwrap();
    });
    let render_cpu = gpu.map(|(device, queue, target)| {
        measure(|_| {
            huds.render_or_fail(device, queue, target, 1.0, 16.0);
            assert!(!huds.failed());
        })
    });
    json!({"first_prepare_ms": first_ms, "steady": steady, "relayout": relayout, "render_cpu": render_cpu})
}

/// What systems paint every frame (plan M3), with the world still: name tags in
/// `content/axiom-town`, bars and minimap in `content/rts`, the map of `content/effects-tour`.
/// `frame` is painting and drawing it, with the HUD's unchanged document.
fn marks(content: &str, gpu: Option<&(wgpu::Device, wgpu::Queue, wgpu::Texture)>) -> Value {
    let town = runtime(content);
    let mut huds = PluginHuds::default();
    let view = HudView::default();
    let paint = measure(|_| huds.prepare(&town, view, SIZE[0], SIZE[1], 1.0).unwrap());
    let frame = gpu.map(|(device, queue, target)| {
        measure(|_| {
            huds.prepare(&town, view, SIZE[0], SIZE[1], 1.0).unwrap();
            assert!(huds.render_or_fail(device, queue, target, 1.0, 16.0) > 0);
        })
    });
    json!({"paint": paint, "frame": frame})
}

/// The atlas goes to the next exhibit, whose HUD is another document.
fn next_exhibit() -> Value {
    let mut atlas = runtime("effects-tour");
    let mut huds = PluginHuds::default();
    let view = HudView::default();
    huds.prepare(&atlas, view, SIZE[0], SIZE[1], 1.0).unwrap();
    measure(|_| {
        atlas
            .command(&axiom_core::gameplay::RuntimeCommand::Call {
                capability: "showcase".into(),
                action: "next".into(),
                args: json!({"direction": 1}),
            })
            .unwrap();
        huds.prepare(&atlas, view, SIZE[0], SIZE[1], 1.0).unwrap();
    })
}

fn main() {
    let gpu = gpu();
    println!(
        "{}",
        json!({
            "profile": if cfg!(debug_assertions) { "debug" } else { "release" },
            "window": SIZE, "frames": FRAMES, "gpu": gpu.is_some(),
            "adv": scene("adv", gpu.as_ref()),
            "axiom_town": scene("axiom-town", gpu.as_ref()),
            "action_plugin": plugin(gpu.as_ref()),
            "town_marks": marks("axiom-town", gpu.as_ref()),
            "rts_plugin": marks("rts", gpu.as_ref()),
            "atlas_plugin": marks("effects-tour", gpu.as_ref()),
            "atlas_next": next_exhibit(),
        })
    );
}
