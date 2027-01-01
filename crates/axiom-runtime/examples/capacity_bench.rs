//! M3a CPU capacity check. See docs/m3a-capacity.zh-TW.md for the command and workload.
use axiom_animation::choreography::{MAX_ACTORS, MAX_ACTOR_PARAMS};
use axiom_core::{
    gameplay::{RuntimeCommand, Scalar, MAX_EVENTS, MAX_OPS},
    Diagnostic, Entity, World,
};
use axiom_official::installed_registry;
use axiom_runtime::{
    content_hud::{ContentHud, HudInput},
    gameplay::{Gameplay, PendingEvent},
    ActionMap, WorldRuntime,
};
use serde_json::{json, Map, Value};
use std::{
    alloc::{GlobalAlloc, Layout, System},
    collections::{BTreeMap, VecDeque},
    hint::black_box,
    sync::atomic::{AtomicBool, AtomicIsize, Ordering::Relaxed},
    time::Instant,
};

const RUNS: usize = 7;
const WARMUP: usize = 20;
const FRAMES: usize = 120;

// CPU Rust allocator traffic only. Counters are disabled during timed samples.
struct Meter;
static TRACKING: AtomicBool = AtomicBool::new(false);
static LIVE: AtomicIsize = AtomicIsize::new(0);
static PEAK: AtomicIsize = AtomicIsize::new(0);

fn account(delta: isize) {
    if TRACKING.load(Relaxed) {
        let live = LIVE.fetch_add(delta, Relaxed) + delta;
        PEAK.fetch_max(live, Relaxed);
    }
}

// SAFETY: all pointers and layouts are passed through to System. The counters are independent
// of the allocation and only record successful calls.
unsafe impl GlobalAlloc for Meter {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let ptr = unsafe { System.alloc(layout) };
        if !ptr.is_null() {
            account(layout.size() as isize);
        }
        ptr
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) };
        account(-(layout.size() as isize));
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        let ptr = unsafe { System.alloc_zeroed(layout) };
        if !ptr.is_null() {
            account(layout.size() as isize);
        }
        ptr
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        let ptr = unsafe { System.realloc(ptr, layout, size) };
        if !ptr.is_null() {
            account(size as isize - layout.size() as isize);
        }
        ptr
    }
}

#[global_allocator]
static ALLOCATOR: Meter = Meter;

fn memory<T>(f: impl FnOnce() -> T) -> (T, Value) {
    LIVE.store(0, Relaxed);
    PEAK.store(0, Relaxed);
    TRACKING.store(true, Relaxed);
    let value = f();
    TRACKING.store(false, Relaxed);
    (
        value,
        json!({"peak_extra_bytes": PEAK.load(Relaxed), "live_delta_bytes": LIVE.load(Relaxed)}),
    )
}

fn timed<T>(f: impl FnOnce() -> T) -> (T, f64) {
    let start = Instant::now();
    let value = f();
    (value, start.elapsed().as_secs_f64() * 1000.0)
}

fn samples<T>(
    state: &mut T,
    mut prepare: impl FnMut(&mut T),
    mut frame: impl FnMut(&mut T),
) -> Value {
    let mut samples = Vec::with_capacity(FRAMES);
    for i in 0..WARMUP + FRAMES {
        prepare(state);
        let (_, ms) = timed(|| frame(state));
        if i >= WARMUP {
            samples.push(ms);
        }
    }
    samples.sort_by(f64::total_cmp);
    prepare(state);
    let (_, bytes) = memory(|| frame(state));
    json!({"median_ms": samples[FRAMES / 2], "p95_ms": samples[FRAMES * 95 / 100 - 1],
        "max_ms": samples[FRAMES - 1], "allocator": bytes})
}

fn gameplay_world(events: usize, rules: usize) -> World {
    let mut w = World::empty("capacity-gameplay");
    w.capabilities.insert("behavior".into(), 1);
    w.systems.push("behavior.execute".into());
    let fields: Map<_, _> = (0..16)
        .map(|i| (format!("f{i:02}"), json!("text")))
        .collect();
    let events: Map<_, _> = (0..events)
        .map(|i| (format!("event_{i:03}"), json!({"fields":fields})))
        .collect();
    let rules: Vec<_> = (0..rules)
        .map(|i| {
            let (event, actions) = if i < 6 {
                ("event_001", (MAX_OPS - MAX_EVENTS) / 6 - 1)
            } else {
                ("event_000", 64)
            };
            let action =
                json!({"kind":"set","variable":"value","value":{"kind":"event","field":"f15"}});
            json!({"id": format!("rule_{i:03}"), "event":event, "actions": vec![action; actions]})
        })
        .collect();
    w.resources.insert(
        "behavior.program".into(),
        json!({"variables":{"value":""}, "events":events, "rules":rules}),
    );
    w
}

fn gameplay_tick(w: &World, events: usize, overflow: bool) -> Value {
    let fields: BTreeMap<_, _> = (0..16)
        .map(|i| (format!("f{i:02}"), Scalar::Text("x".repeat(4096))))
        .collect();
    let last = format!("event_{:03}", events - 1);
    let queue: VecDeque<_> = (0..MAX_EVENTS)
        .map(|i| PendingEvent {
            due: 1,
            event: if i == MAX_EVENTS - 1 {
                if overflow {
                    "event_000"
                } else {
                    "event_001"
                }
            } else {
                &last
            }
            .into(),
            fields: fields.clone(),
        })
        .collect();
    let mut g = Gameplay::new(w).unwrap();
    let input = ActionMap::default();
    let stats = samples(
        &mut g,
        |g| {
            g.pending = queue.clone();
            g.fault = None;
        },
        |g| {
            g.step(&input, 1);
        },
    );
    if overflow {
        assert_eq!(g.pending.len(), MAX_EVENTS);
        assert!(g.fault.unwrap()["error"]
            .as_str()
            .unwrap()
            .contains("instruction budget exceeded"));
    } else {
        assert!(g.fault.is_none() && g.pending.is_empty());
        assert_eq!(g.values[0], fields["f15"]);
    }
    stats
}

fn ui_world(widgets: usize, label_bytes: usize) -> World {
    let mut w = World::empty("capacity-ui");
    w.capabilities
        .extend([("behavior".into(), 1), ("ui".into(), 1)]);
    w.systems.push("behavior.execute".into());
    w.resources.insert("behavior.program".into(), json!({}));
    let catalog: Map<_, _> = (0..widgets)
        .map(|i| {
            (
                format!("label_{i:02}"),
                json!(format!("{i:02} {}", "W".repeat(label_bytes - 3))),
            )
        })
        .collect();
    let panels: Vec<_> = (0..32).map(|i| json!({
        "id": format!("panel_{i:02}"), "anchor":"top_left", "layout":"column", "style":"card",
        "width": 226, "height": 250, "offset": [(i % 8) * 240, (i / 8) * 270],
        "children": (i..widgets).step_by(32).map(|j| format!("widget_{j:02}")).collect::<Vec<_>>(),
    })).collect();
    let widgets: Vec<_> = (0..widgets).map(|i| json!({
        "kind":"text", "id": format!("widget_{i:02}"), "binding":{"kind":"key", "id": format!("label_{i:02}")},
    })).collect();
    w.resources.insert("ui.document".into(), json!({
        "locale":"en", "catalogs":{"en":catalog}, "widgets":widgets, "panels":panels,
        "theme":{"reference":[1920,1080],"panel":{"card":{"fill":[20,30,40,255],"corner":4,"padding":6}}},
    }));
    w
}

/// A frame whose output line changed, so the whole document is laid out.
fn ui_frame(rt: &WorldRuntime, hud: &mut ContentHud, odd: bool) {
    let input = HudInput {
        live: true,
        output: Some(if odd { "OK a" } else { "OK b" }),
        ..Default::default()
    };
    let gameplay = rt.state().gameplay.as_ref();
    hud.prepare(gameplay, 1920, 1080, 1.0, input).unwrap();
}

fn ui_frames(rt: &WorldRuntime, widgets: usize) -> Value {
    let mut hud = ContentHud::new();
    let mut odd = false;
    let (_, first_ms) = timed(|| ui_frame(rt, &mut hud, odd));
    let mut stats = samples(
        &mut hud,
        |_| {},
        |hud| {
            odd = !odd;
            ui_frame(rt, hud, odd)
        },
    );
    let layout = hud.ui_layout().unwrap();
    assert_eq!(layout["panels"].as_array().unwrap().len(), 32);
    assert_eq!(layout["widgets"].as_array().unwrap().len(), widgets);
    stats["first_ms"] = json!(first_ms);
    stats
}

fn stage_world(stages: usize) -> World {
    let mut w = World::empty("capacity-stages");
    w.capabilities.insert("animation".into(), 1);
    w.systems.push("animation.evaluate".into());
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../content/animator-lab/axiom-short.glb"
    );
    w.resources.insert("animation.library".into(), json!({
        "assets":{"actor":{"path":path}}, "clips":{"short":{"id":"short","duration":0.008,"tracks":[]}},
    }));
    let parameters: Map<_, _> = (0..MAX_ACTOR_PARAMS)
        .map(|i| (format!("param_{i}"), json!({"kind":"float"})))
        .collect();
    w.resources.insert(
        "animation.controllers".into(),
        json!({
            "controllers":{"driver":{"parameters":parameters, "initial":"loop", "states":{
                "loop":{"motion":{"kind":"clip","clip":"short"}}
            }}},
        }),
    );
    for i in 0..MAX_ACTORS {
        let mut actor = Entity::new(format!("actor_{i:02}"));
        actor.set("core.transform", json!({})).unwrap();
        actor
            .set("animation.player", json!({"asset":"actor"}))
            .unwrap();
        actor
            .set("animation.controller", json!({"controller":"driver"}))
            .unwrap();
        w.entities.push(actor);
    }
    let stages = (0..stages)
        .map(|i| {
            let params: Map<_, _> = (0..MAX_ACTOR_PARAMS)
                .map(|p| (format!("param_{p}"), json!((i % 2) as f32)))
                .collect();
            let actors: Vec<_> = w
                .entities
                .iter()
                .map(|actor| json!({"entity":actor.id,"params":params}))
                .collect();
            (
                format!("stage_{i:03}"),
                json!({"actors": actors,
            "after": {"entity":"actor_00", "next": format!("stage_{:03}", (i + 1) % stages)}}),
            )
        })
        .collect::<Map<_, _>>();
    w.resources
        .insert("animation.choreography".into(), json!({"stages":stages}));
    w
}

fn stage_ticks(rt: &mut WorldRuntime, stages: usize) -> Value {
    rt.command(&RuntimeCommand::Call {
        capability: "animation".into(),
        action: "stage".into(),
        args: json!({"stage":"stage_000"}),
    })
    .unwrap();
    let input = ActionMap::default();
    let stats = samples(rt, |_| {}, |rt| rt.step(&input));
    let obs = rt.observation();
    let stage = &obs.metrics["animation"]["stage"];
    assert_eq!(stage["runs"], json!(1 + WARMUP + FRAMES + 1), "{stage}");
    assert_eq!(
        stage["active"],
        format!("stage_{:03}", (WARMUP + FRAMES + 1) % stages)
    );
    assert!(stage["fault"].is_null());
    stats
}

fn authoring(w: &World, registry: &axiom_core::Registry) -> Value {
    let (compiled, ms) = timed(|| w.compile(registry).unwrap());
    drop(black_box(compiled));
    let (compiled, bytes) = memory(|| w.compile(registry).unwrap());
    drop(black_box(compiled));
    json!({"ms": ms, "allocator": bytes, "resource_json_bytes": serde_json::to_vec(&w.resources).unwrap().len()})
}

fn check_rejected(w: World, registry: &axiom_core::Registry, path: &str, cap: usize) {
    let (result, ms) = timed(|| w.compile(registry));
    let Err(err) = result else {
        panic!("over-cap world must be rejected");
    };
    let d = err
        .downcast_ref::<Diagnostic>()
        .unwrap_or_else(|| panic!("{err:#}"));
    assert_eq!(d.path, path);
    assert!(d.message.contains(&format!("at most {cap}")), "{d:?}");
    println!("{}", json!({"rejection":d, "ms":ms}));
}

fn main() {
    let reg = installed_registry();
    let profile = if cfg!(debug_assertions) {
        "debug"
    } else {
        "release"
    };
    println!(
        "{}",
        json!({"profile":profile, "runs":RUNS, "warmup_frames":WARMUP, "timed_frames":FRAMES})
    );
    for (w, path, cap) in [
        (
            gameplay_world(257, 512),
            "/resources/behavior.program/events",
            256,
        ),
        (
            gameplay_world(256, 513),
            "/resources/behavior.program/rules",
            512,
        ),
        (ui_world(97, 72), "/resources/ui.document/widgets", 96),
        (
            stage_world(129),
            "/resources/animation.choreography/stages",
            128,
        ),
    ] {
        check_rejected(w, &reg.authoring, path, cap);
    }
    let game = [gameplay_world(128, 256), gameplay_world(256, 512)];
    let hud = [
        [ui_world(64, 72), ui_world(64, 8192)],
        [ui_world(96, 72), ui_world(96, 8192)],
    ];
    let stage = [stage_world(64), stage_world(128)];
    for run in 0..RUNS {
        // Alternate baseline/candidate order so a sustained load does not always bias one side.
        for offset in 0..2 {
            let i = (run + offset) % 2;
            let events = [128, 256][i];
            let stages = [64, 128][i];
            let widgets = [64, 96][i];
            let case = ["baseline", "candidate"][i];
            let (_, build_ms) = timed(|| WorldRuntime::new(&stage[i], 1, reg.clone()).unwrap());
            let (mut animation, build_memory) =
                memory(|| WorldRuntime::new(&stage[i], 1, reg.clone()).unwrap());
            let ui = hud[i].iter().zip([72, 8192]).map(|(w, bytes)| {
                let rt = WorldRuntime::new(w, 1, reg.clone()).unwrap();
                json!({"label_bytes": bytes, "authoring": authoring(w, &reg.authoring), "frame": ui_frames(&rt, widgets)})
            }).collect::<Vec<_>>();
            println!(
                "{}",
                json!({"run": run + 1, "case": case,
                    "gameplay": {"events": events, "rules": events * 2, "authoring": authoring(&game[i], &reg.authoring),
                        "tick":gameplay_tick(&game[i], events, false), "overflow_tick":gameplay_tick(&game[i], events, true)},
                    "ui": {"widgets":widgets, "cases":ui},
                    "choreography": {"stages":stages, "authoring":authoring(&stage[i], &reg.authoring),
                        "runtime_build":{"ms":build_ms, "allocator":build_memory}, "tick":stage_ticks(&mut animation, stages)},
                })
            );
        }
    }
}
