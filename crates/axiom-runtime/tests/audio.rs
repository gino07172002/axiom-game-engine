//! Positional audio (`audio.source` / `audio.listener` + `audio.spatial`): attenuation and
//! constant-power panning through the runtime, listener selection, the voice budget and
//! deterministic stealing, one-shots and loops, playback from rules and bindings, authoring
//! errors and budgets, hot reload, spawns and checkpoints, and allocation-free steady steps and
//! mixing. Everything runs headless: no audio device is opened.
use axiom_core::{audio, gameplay::RuntimeCommand, Diagnostic, World};
use axiom_official::installed_registry;
use axiom_runtime::{
    audio_mix::{ClipTable, Mixer, VoiceParams, MAX_VOICES},
    ActionMap, WorldRuntime,
};
use serde_json::{json, Value};
use std::{
    alloc::{GlobalAlloc, Layout, System},
    cell::Cell,
};

/// Counts allocations of the current thread only (tests run in parallel).
struct Counting;
thread_local! {
    static ALLOCS: Cell<u64> = const { Cell::new(0) };
}
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        ALLOCS.with(|c| c.set(c.get() + 1));
        unsafe { System.alloc(layout) }
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        ALLOCS.with(|c| c.set(c.get() + 1));
        unsafe { System.realloc(ptr, layout, new_size) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }
}
#[global_allocator]
static GLOBAL: Counting = Counting;
fn allocations() -> u64 {
    ALLOCS.with(Cell::get)
}

/// A listener `ear` at the origin (facing -Z, right = +X) plus `entities`.
fn world(entities: Value) -> World {
    let mut all = vec![json!({"id":"ear","components":{"core.transform":{},"audio.listener":{}}})];
    all.extend(entities.as_array().cloned().unwrap_or_default());
    serde_json::from_value(json!({
        "schema_version":2,"id":"audio-test","title":"Audio test",
        "capabilities":{"core":1,"render":1,"audio":1,"motion":1},
        "systems":["motion.integrate","audio.spatial"],
        "entities":all,
        "resources":{"audio.library":{"clips":{
            "hum":{"frequency":110,"seconds":1,"attack":0,"release":0},
            "click":{"wave":"noise","seconds":0.25,"lowpass_hz":900},
            "other":{"frequency":220,"seconds":1}
        }}}
    }))
    .unwrap()
}

fn source(id: &str, at: [f32; 3], extra: Value) -> Value {
    let mut s = json!({"clip":"hum","loop":true,"autoplay":true});
    s.as_object_mut()
        .unwrap()
        .extend(extra.as_object().cloned().unwrap_or_default());
    json!({"id":id,"components":{"core.transform":{"position":at},"audio.source":s}})
}

fn runtime(w: World) -> WorldRuntime {
    WorldRuntime::new(w, 1, installed_registry()).unwrap()
}

fn steps(r: &mut WorldRuntime, n: usize) {
    for _ in 0..n {
        r.step(&ActionMap::default());
    }
}

fn call(r: &mut WorldRuntime, action: &str, args: Value) -> anyhow::Result<Value> {
    r.command(&RuntimeCommand::Call {
        capability: "audio".into(),
        action: action.into(),
        args,
    })
    .map(|v| v["result"].clone())
}

fn inspect(r: &mut WorldRuntime, id: &str) -> Value {
    call(r, "inspect", json!({ "id": id })).unwrap()
}

fn summary(r: &WorldRuntime) -> Value {
    r.observation().metrics["audio"].clone()
}

fn f(v: &Value) -> f32 {
    v.as_f64().unwrap() as f32
}

fn close(a: f32, b: f32) -> bool {
    (a - b).abs() < 2e-4
}

fn code(e: &anyhow::Error) -> String {
    e.chain()
        .find_map(|c| c.downcast_ref::<Diagnostic>())
        .map(|d| d.code.clone())
        .unwrap_or_else(|| format!("{e:#}"))
}

#[test]
fn attenuation_and_panning_follow_the_listener() {
    let mut r = runtime(world(json!([
        source("right", [5.0, 0.0, 0.0], json!({"max_distance":31})),
        source("left", [-5.0, 0.0, 0.0], json!({"max_distance":31})),
        source(
            "front",
            [0.0, 0.0, -2.0],
            json!({"rolloff":"linear","max_distance":5})
        ),
        source("far", [0.0, 0.0, 40.0], json!({"max_distance":31})),
        source(
            "flat",
            [30.0, 0.0, 0.0],
            json!({"spatial":false,"volume":0.5})
        ),
    ])));
    steps(&mut r, 1);
    let right = inspect(&mut r, "right");
    assert!(close(f(&right["gain"]), 0.2), "{right}");
    assert!(close(f(&right["pan"]), 1.0) && close(f(&right["left"]), 0.0));
    assert!(close(f(&right["right"]), 0.2));
    let left = inspect(&mut r, "left");
    assert!(close(f(&left["pan"]), -1.0) && close(f(&left["left"]), 0.2));
    assert!(close(f(&left["right"]), 0.0));
    let front = inspect(&mut r, "front");
    let want = audio::attenuation(audio::Rolloff::Linear, 1.0, 5.0, 2.0);
    assert!(close(want, 0.75) && close(f(&front["gain"]), want));
    let c = std::f32::consts::FRAC_1_SQRT_2 * 0.75;
    assert!(close(f(&front["left"]), c) && close(f(&front["right"]), c));
    let far = inspect(&mut r, "far");
    assert_eq!(far["gain"], 0.0);
    assert_eq!(
        far["voice"],
        Value::Null,
        "beyond max_distance takes no voice"
    );
    let flat = inspect(&mut r, "flat");
    assert!(close(f(&flat["gain"]), 0.5) && close(f(&flat["pan"]), 0.0));
    let s = summary(&r);
    assert_eq!(
        (s["audible"].clone(), s["culled"].clone()),
        (json!(4), json!(1))
    );
    assert_eq!(s["listener"]["id"], "ear");
    assert_eq!(s["listener"]["from"], "audio.listener");
    // The voice block the host publishes carries the same gains.
    let sys = r
        .system::<axiom_runtime::spatial_audio::AudioSpatialSystem>()
        .unwrap();
    let v = right["voice"].as_u64().unwrap() as usize;
    assert!(close(sys.voices()[v].right, 0.2) && sys.voices()[v].looping);
    // Turning the listener around swaps the ears.
    let ear = r.state().compiled.indices["ear"];
    r.edit_state(ear, |s, ear| {
        s.transforms[ear].as_mut().unwrap().rotation =
            glam::Quat::from_rotation_y(std::f32::consts::PI).to_array()
    });
    steps(&mut r, 1);
    assert!(close(f(&inspect(&mut r, "right")["pan"]), -1.0));
}

#[test]
fn moving_past_the_listener_rises_falls_and_sweeps_the_pan() {
    // A car drives along x at 10 m/s, 3 m in front of the listener.
    let car = json!({"id":"car","components":{"core.transform":{"position":[-20,0,-3]},
        "core.motion":{"velocity":[10,0,0]},
        "audio.source":{"clip":"hum","loop":true,"autoplay":true,"max_distance":25}}});
    let mut r = runtime(world(json!([car])));
    let mut samples = vec![];
    for _ in 0..40 {
        steps(&mut r, 12);
        let s = inspect(&mut r, "car");
        samples.push((f(&s["gain"]), f(&s["pan"])));
    }
    let loudest = samples
        .iter()
        .enumerate()
        .max_by(|a, b| a.1 .0.total_cmp(&b.1 .0))
        .unwrap()
        .0;
    assert!(samples[..loudest].windows(2).all(|w| w[1].0 >= w[0].0));
    assert!(samples[loudest..].windows(2).all(|w| w[1].0 <= w[0].0));
    assert!(samples[0].1 < -0.9 && samples[39].1 > 0.9, "{samples:?}");
    assert!(
        samples.windows(2).all(|w| w[1].1 >= w[0].1 - 1e-6),
        "pan sweeps left to right"
    );
}

#[test]
fn listener_falls_back_to_the_camera_and_conflicts_are_errors() {
    let mut w = world(json!([
        {"id":"cam/off","components":{"core.transform":{"position":[50,0,0]},
            "render.camera":{"projection":{"kind":"perspective","fov_degrees":60},"near":0.1,"far":100,"viewport":[0,0,1,1],"active":false}}},
        {"id":"cam","components":{"core.transform":{"position":[2,0,0]},
            "render.camera":{"projection":{"kind":"perspective","fov_degrees":60},"near":0.1,"far":100,"viewport":[0,0,1,1],"active":true}}},
        source("s", [4.0, 0.0, 0.0], json!({})),
        source("flat", [0.0, 0.0, 0.0], json!({"spatial":false})),
    ]));
    w.entities[0].components.remove("audio.listener");
    let mut r = runtime(w.clone());
    steps(&mut r, 1);
    let s = summary(&r);
    assert_eq!(s["listener"]["id"], "cam");
    assert_eq!(s["listener"]["from"], "camera");
    assert!(
        close(f(&inspect(&mut r, "s")["gain"]), 0.5),
        "2 m from the camera"
    );
    // No listener and no active camera: spatial sources are silent and observe says why.
    let mut silent = w.clone();
    silent.entities.retain(|e| !e.id.starts_with("cam"));
    let mut r = runtime(silent);
    steps(&mut r, 1);
    let s = summary(&r);
    assert_eq!(s["listener"], Value::Null);
    assert!(s["listener_note"].as_str().unwrap().contains("silent"));
    assert_eq!(inspect(&mut r, "s")["gain"], 0.0);
    assert!(
        close(f(&inspect(&mut r, "flat")["gain"]), 1.0),
        "2D still plays"
    );
    // Two active listeners are an authoring error; an inactive second one is fine.
    let mut two =
        world(json!([{"id":"ear2","components":{"core.transform":{},"audio.listener":{}}}]));
    let e = WorldRuntime::new(two.clone(), 1, installed_registry())
        .err()
        .unwrap();
    assert_eq!(code(&e), "audio_listener_conflict");
    two.entities[1]
        .components
        .insert("audio.listener".into(), json!({"active":false}));
    runtime(two);
}

#[test]
fn voice_budget_steals_by_priority_then_distance_deterministically() {
    let n = MAX_VOICES + 8;
    let mut entities: Vec<Value> = (0..n)
        .map(|k| {
            source(
                &format!("s/{k:02}"),
                [k as f32 + 1.0, 0.0, 0.0],
                json!({"max_distance":200}),
            )
        })
        .collect();
    // The farthest source outranks everything.
    entities[n - 1]["components"]["audio.source"]["priority"] = json!(5);
    let w = world(Value::Array(entities));
    let mut a = runtime(w.clone());
    steps(&mut a, 1);
    let s = summary(&a);
    assert_eq!(s["voiced"], MAX_VOICES);
    assert_eq!(s["virtual"], 8);
    let voiced = |r: &mut WorldRuntime, k: usize| {
        call(r, "inspect", json!({"id":format!("s/{k:02}")})).unwrap()["voice"].clone()
    };
    assert_ne!(voiced(&mut a, n - 1), Value::Null, "priority first");
    assert_ne!(voiced(&mut a, MAX_VOICES - 2), Value::Null);
    assert_eq!(voiced(&mut a, MAX_VOICES - 1), Value::Null, "then distance");
    assert_ne!(voiced(&mut a, 3), Value::Null);
    let slot = voiced(&mut a, 20);
    // The listener moves to the far end: near sources lose their voices (steals) and voices
    // still held keep their slots.
    let ear = a.state().compiled.indices["ear"];
    a.edit_state((ear, n), |s, (ear, n)| {
        s.transforms[ear].as_mut().unwrap().position = [n as f32, 0.0, 0.0]
    });
    steps(&mut a, 1);
    let s = summary(&a);
    assert_eq!(s["steals"], 8);
    assert_eq!(voiced(&mut a, 3), Value::Null);
    assert_ne!(voiced(&mut a, MAX_VOICES - 1), Value::Null);
    assert_eq!(voiced(&mut a, 20), slot, "a kept voice keeps its slot");
    // Same input, same result (the clip cache size is process-wide; leave it out).
    let mut b = runtime(w);
    steps(&mut b, 1);
    let ear = b.state().compiled.indices["ear"];
    b.edit_state((ear, n), |s, (ear, n)| {
        s.transforms[ear].as_mut().unwrap().position = [n as f32, 0.0, 0.0]
    });
    steps(&mut b, 1);
    let strip = |mut v: Value| {
        v.as_object_mut().unwrap().remove("clips");
        v
    };
    assert_eq!(strip(summary(&b)), strip(summary(&a)));
}

#[test]
fn one_shots_stop_at_the_clip_end_and_loops_wrap() {
    let mut r = runtime(world(json!([
        source(
            "shot",
            [1.0, 0.0, 0.0],
            json!({"clip":"click","loop":false,"autoplay":false})
        ),
        source("loop", [1.0, 0.0, 0.0], json!({"pitch":2.0})),
    ])));
    steps(&mut r, 1);
    assert_eq!(inspect(&mut r, "shot")["playing"], false);
    assert_eq!(
        call(&mut r, "play", json!({"id":"shot"})).unwrap()["playing"],
        true
    );
    // The first step after play publishes the clip start (offset 0), then time advances.
    steps(&mut r, 1);
    let v = inspect(&mut r, "shot")["voice"].as_u64().unwrap() as usize;
    let sys = r
        .system::<axiom_runtime::spatial_audio::AudioSpatialSystem>()
        .unwrap();
    assert_eq!(sys.voices()[v].offset, 0.0);
    steps(&mut r, 28); // 0.2333 s of 0.25
    let s = inspect(&mut r, "shot");
    assert_eq!(s["playing"], true);
    assert_ne!(s["voice"], Value::Null);
    steps(&mut r, 3);
    let s = inspect(&mut r, "shot");
    assert_eq!(
        (s["playing"].clone(), s["voice"].clone()),
        (json!(false), Value::Null)
    );
    assert!(close(f(&s["time"]), 0.25));
    assert_eq!(summary(&r)["finished"], 1);
    // play again restarts a finished one-shot; stop rewinds.
    call(&mut r, "play", json!({"id":"shot"})).unwrap();
    steps(&mut r, 7);
    assert!(close(f(&inspect(&mut r, "shot")["time"]), 0.05));
    let stopped = call(&mut r, "stop", json!({"id":"shot"})).unwrap();
    assert_eq!(
        (stopped["playing"].clone(), stopped["time"].clone()),
        (json!(false), json!(0.0))
    );
    // The loop at pitch 2 covers its 1 s clip every 0.5 s: 151 steps = 150 advances (1.25 s): 0.5.
    steps(&mut r, 151 - 40);
    let l = inspect(&mut r, "loop");
    assert_eq!(l["playing"], true);
    assert!(close(f(&l["time"]), 0.5), "{l}");
    // Errors are explicit.
    assert_eq!(
        code(&call(&mut r, "play", json!({"id":"ear"})).unwrap_err()),
        "not_found"
    );
    assert!(call(&mut r, "play", json!({})).is_err());
}

#[test]
fn a_one_shot_that_ends_within_one_frame_still_reaches_the_mixer() {
    // 0.01 s at pitch 4 ends on the step after its start: two fixed steps in one frame leave
    // no voice in the block the host publishes, so the start must arrive as a shot.
    let mut w = world(json!([source(
        "blip",
        [1.0, 0.0, 0.0],
        json!({"clip":"blip","loop":false,"autoplay":false,"pitch":4.0})
    )]));
    w.resources.get_mut("audio.library").unwrap()["clips"]["blip"] =
        json!({"frequency":440,"seconds":0.01,"attack":0,"release":0});
    let mut r = runtime(w);
    steps(&mut r, 1);
    call(&mut r, "play", json!({"id":"blip"})).unwrap();
    steps(&mut r, 2);
    let s = inspect(&mut r, "blip");
    assert_eq!(
        (s["playing"].clone(), s["voice"].clone()),
        (json!(false), Value::Null)
    );
    assert_eq!(summary(&r)["finished"], 1);
    let sys = r
        .system::<axiom_runtime::spatial_audio::AudioSpatialSystem>()
        .unwrap();
    assert!(sys.voices().iter().all(|v| !v.active()), "no voice left");
    let shots: Vec<VoiceParams> = sys.shots(0).map(|(_, p)| *p).collect();
    assert_eq!(shots.len(), 1, "{shots:?}");
    assert_eq!(sys.shots(1).count(), 0, "the cursor skips delivered shots");
    // What the host delivers: the latest (silent) block and the shot.
    let mut mixer = Mixer::default();
    mixer.set_clips(sys.clip_table().clone());
    mixer.set_params(sys.voices());
    mixer.play_shot(&shots[0]);
    let mut out = vec![0i16; 2 * 256];
    mixer.render(&mut out);
    assert!(out.iter().any(|&x| x != 0), "the one-shot sounds");
    assert_eq!(mixer.stats.shots_started, 1);
    assert_eq!(summary(&r)["shots"], 1);
}

#[test]
fn rules_bindings_and_tween_finish_play_sounds() {
    let mut w = world(json!([
        {"id":"door","components":{"core.transform":{},
            "interact.target":{"range":2.0,"event":"use_door"},
            "tween.clips":{"clips":{"swing":{"on_finish":"door_moved","tracks":[
                {"property":"core.transform/yaw","keys":[{"t":0,"v":0},{"t":1,"v":90}]}]}}},
            "audio.source":{"clip":"click"}}},
        {"id":"latch","components":{"core.transform":{},"audio.source":{"clip":"click"}}},
        {"id":"hero","tags":["player"],"components":{"core.transform":{"position":[1,0,0]}}},
    ]));
    for c in ["tween", "interact", "behavior"] {
        w.capabilities.insert(c.into(), 1);
    }
    w.systems = vec![
        "behavior.execute".into(),
        "interact.focus".into(),
        "tween.animate".into(),
        "audio.spatial".into(),
    ];
    w.resources.insert(
        "input.bindings".into(),
        json!({"buttons":{"interact":"KeyE"}}),
    );
    w.resources.insert(
        "behavior.program".into(),
        json!({"events":{"use_door":{"fields":{}},"open_door":{"fields":{}},"door_moved":{"fields":{}}},
            "rules":[{"id":"open","event":"use_door","actions":[{"kind":"emit","event":"open_door"}]}]}),
    );
    w.resources.insert(
        "runtime.bindings".into(),
        json!({"events":[
            {"event":"open_door","calls":[
                {"kind":"call","capability":"tween","action":"play","args":{"id":"door","clip":"swing"}},
                {"kind":"call","capability":"audio","action":"play","args":{"id":"door"}}]},
            {"event":"door_moved","calls":[{"kind":"call","capability":"audio","action":"play","args":{"id":"latch"}}]}
        ]}),
    );
    let mut r = runtime(w);
    steps(&mut r, 1);
    let mut input = ActionMap::default();
    input.0.insert("interact".into(), 1.0);
    r.step(&input);
    assert_eq!(
        inspect(&mut r, "door")["playing"],
        true,
        "interact -> rule -> binding"
    );
    assert_eq!(inspect(&mut r, "latch")["playing"], false);
    steps(&mut r, 125);
    assert_eq!(
        inspect(&mut r, "latch")["playing"],
        true,
        "tween on_finish -> binding"
    );
    assert_eq!(r.observation().metrics["bindings"]["fault"], Value::Null);
}

#[test]
fn authoring_errors_and_budgets_are_explicit() {
    let compile = |w: World| WorldRuntime::new(w, 1, installed_registry()).err().unwrap();
    let e = compile(world(json!([source(
        "s",
        [0.0; 3],
        json!({"clip":"nope"})
    )])));
    assert_eq!(code(&e), "missing_clip");
    assert!(format!("{e:#}").contains("click, hum, other"), "{e:#}");
    let mut w = world(json!([source("s", [0.0; 3], json!({}))]));
    w.systems.retain(|s| s != "audio.spatial");
    assert_eq!(code(&compile(w)), "invalid_audio");
    let mut w = world(json!([{"id":"s","components":{"audio.source":{"clip":"hum"}}}]));
    assert_eq!(code(&compile(w.clone())), "invalid_audio");
    w.entities[1]
        .components
        .insert("audio.source".into(), json!({"clip":"hum","spatial":false}));
    runtime(w);
    let many: Vec<Value> = (0..=audio::MAX_AUDIO_SOURCES)
        .map(|k| source(&format!("s/{k}"), [0.0; 3], json!({})))
        .collect();
    assert_eq!(code(&compile(world(Value::Array(many)))), "audio_budget");
    let mut w = world(json!([]));
    let clips: serde_json::Map<String, Value> = (0..30)
        .map(|k| (format!("c{k}"), json!({"seconds":audio::MAX_CLIP_SECONDS})))
        .collect();
    w.resources
        .insert("audio.library".into(), json!({ "clips": clips }));
    assert!(format!("{:#}", compile(w)).contains("memory budget"));
}

#[test]
fn hot_reload_keeps_playback_unless_the_clip_changes() {
    let w = world(json!([
        source("s", [1.0, 0.0, 0.0], json!({})),
        source("quiet", [1.0, 0.0, 0.0], json!({"autoplay":false})),
        source("near", [0.5, 0.0, 0.0], json!({"autoplay":false})),
    ]));
    let mut r = runtime(w.clone());
    steps(&mut r, 60);
    // `near` starts later and ranks first, but `s` keeps voice 0 and `near` takes voice 1;
    // a reload must keep both slots (not re-deal them in rank order).
    call(&mut r, "play", json!({"id":"near"})).unwrap();
    steps(&mut r, 1);
    let near = inspect(&mut r, "near")["voice"].clone();
    assert_eq!(near, 1);
    let before = inspect(&mut r, "s");
    let voice = before["voice"].clone();
    let token = r
        .system::<axiom_runtime::spatial_audio::AudioSpatialSystem>()
        .unwrap()
        .voices()[voice.as_u64().unwrap() as usize]
        .token;
    let mut louder = w.clone();
    louder.entities[1]
        .components
        .get_mut("audio.source")
        .unwrap()["volume"] = json!(2.0);
    r.reconcile(louder.clone(), 2).unwrap();
    steps(&mut r, 1);
    let after = inspect(&mut r, "s");
    assert!(close(f(&after["time"]), f(&before["time"]) + 1.0 / 120.0));
    assert!(close(f(&after["gain"]), 2.0));
    assert_eq!(after["voice"], voice, "same voice slot");
    assert_eq!(inspect(&mut r, "near")["voice"], near);
    let sys = r
        .system::<axiom_runtime::spatial_audio::AudioSpatialSystem>()
        .unwrap();
    let v = after["voice"].as_u64().unwrap() as usize;
    assert_eq!(
        sys.voices()[v].token,
        token,
        "the audio thread continues the same voice"
    );
    assert_eq!(inspect(&mut r, "quiet")["playing"], false);
    // A different clip restarts as authored (autoplay from 0).
    let mut swapped = louder;
    swapped.entities[1]
        .components
        .get_mut("audio.source")
        .unwrap()["clip"] = json!("other");
    r.reconcile(swapped, 3).unwrap();
    steps(&mut r, 1);
    let s = inspect(&mut r, "s");
    assert_eq!(s["clip"], "other");
    assert_eq!(
        f(&s["time"]),
        0.0,
        "restarted: the first step plays the clip start"
    );
}

#[test]
fn checkpoint_restores_audio_and_refuses_runtime_spawns() {
    let mut w = world(json!([source("s", [1.0, 0.0, 0.0], json!({}))]));
    w.capabilities.insert("save".into(), 1);
    let mut r = runtime(w);
    steps(&mut r, 8);
    let saved = r.checkpoint().unwrap();
    let before = inspect(&mut r, "s");
    steps(&mut r, 12);
    let later = inspect(&mut r, "s");
    r.restore_checkpoint(&saved).unwrap();
    assert_eq!(inspect(&mut r, "s"), before);
    steps(&mut r, 12);
    assert_eq!(inspect(&mut r, "s"), later);
    let template = r.state().compiled.entities[r.state().compiled.indices["s"]].clone();
    r.spawn(&template, "s/2".into(), [0.0; 3]).unwrap();
    steps(&mut r, 1);
    let s = summary(&r);
    assert!(s["halted"].as_str().unwrap().contains("s/2"), "{s}");
    assert_eq!(s["voiced"], 0);
    assert!(call(&mut r, "play", json!({"id":"s"})).is_err());
    let error = format!("{:#}", r.checkpoint().unwrap_err());
    assert!(
        error.contains("cannot checkpoint with runtime-spawned entities"),
        "{error}"
    );
}

/// The same with saved games.
fn rooms(entities: Value) -> World {
    let mut w = world(entities);
    w.capabilities.insert("physics".into(), 1);
    w.capabilities.insert("save".into(), 1);
    w
}
fn zone(id: &str, at: [f32; 3], zone: Value) -> Value {
    json!({"id":id,"components":{"core.transform":{"position":at,"scale":[9,9,9]},"audio.zone":zone}})
}
fn place(r: &mut WorldRuntime, id: &str, at: [f32; 3]) {
    r.set_position(id, at);
}

#[test]
fn the_listener_hears_the_echo_of_the_zone_it_is_in() {
    let echo = |seconds: f32| json!({"seconds":seconds,"level":0.5,"damping":0.25});
    let mut r = runtime(rooms(json!([
        zone(
            "hall",
            [0.0, 0.0, 0.0],
            json!({"half_extents":[10,3,10],"reverb":echo(3.0)})
        ),
        zone(
            "booth",
            [5.0, 0.0, 0.0],
            json!({"half_extents":[1,3,1],"reverb":echo(0.5)})
        ),
        zone(
            "top",
            [-5.0, 0.0, 0.0],
            json!({"half_extents":[1,3,1],"reverb":echo(6.0)})
        ),
        zone(
            "over",
            [-5.0, 0.0, 0.0],
            json!({"half_extents":[2,3,2],"reverb":echo(7.0),"priority":1})
        ),
        zone(
            "plain",
            [0.0, 0.0, 5.0],
            json!({"half_extents":[1,3,1],"walls":1,"priority":9})
        ),
        zone(
            "off",
            [0.0, 0.0, -5.0],
            json!({"half_extents":[1,3,1],"reverb":echo(9.0),"enabled":false})
        ),
    ])));
    for (at, zone, seconds) in [
        ([0.0; 3], Some("hall"), 3.0),
        ([9.9, 2.9, 0.0], Some("hall"), 3.0),
        ([5.5, 0.0, 0.5], Some("booth"), 0.5),
        ([-5.0, 0.0, 0.0], Some("over"), 7.0),
        ([0.0, 0.0, 5.0], Some("hall"), 3.0),
        ([0.0, 0.0, -5.0], Some("hall"), 3.0),
        ([10.1, 0.0, 0.0], None, 1.0),
        ([0.0, 3.1, 0.0], None, 1.0),
    ] {
        place(&mut r, "ear", at);
        steps(&mut r, 1);
        let s = summary(&r);
        assert_eq!(s["room"]["zone"].as_str(), zone, "{at:?}");
        let room = r
            .system::<axiom_runtime::spatial_audio::AudioSpatialSystem>()
            .unwrap()
            .room();
        assert_eq!(room.seconds, seconds);
        assert_eq!(room.level > 0.0, zone.is_some());
        if zone.is_some() {
            assert_eq!((room.level, room.damping), (0.5, 0.25));
        }
    }
}

#[test]
fn zone_walls_muffle_what_is_on_their_other_side() {
    let mut r = runtime(rooms(json!([
        zone(
            "pool",
            [0.0, 0.0, 0.0],
            json!({"half_extents":[3,3,3],"walls":0.5})
        ),
        source(
            "splash",
            [0.0, 0.0, -1.0],
            json!({"min_distance":50,"max_distance":100})
        ),
        source(
            "street",
            [0.0, 0.0, -20.0],
            json!({"min_distance":50,"max_distance":100})
        ),
        source("tune", [0.0, 0.0, -20.0], json!({"spatial":false})),
    ])));
    steps(&mut r, 1);
    // Inside with the splash: at once as it is, the street through the wall.
    let got = |r: &mut WorldRuntime, id: &str| {
        let s = inspect(r, id);
        let sys = r.system::<axiom_runtime::spatial_audio::AudioSpatialSystem>();
        let v = sys.unwrap().voices()[s["voice"].as_u64().unwrap() as usize];
        (f(&s["muffle"]), f(&s["gain"]), v.cutoff, v.left)
    };
    assert_eq!(
        got(&mut r, "splash"),
        (0.0, 1.0, 0.0, got(&mut r, "tune").3)
    );
    let (gain, cutoff) = audio::muffled(0.5);
    let street = got(&mut r, "street");
    assert!(close(street.0, 0.5) && close(street.1, gain), "{street:?}");
    assert!((street.2 - cutoff).abs() < 1.0);
    assert!(close(street.3, gain * std::f32::consts::FRAC_1_SQRT_2));
    // Out to the street: both change over a little, not at once.
    place(&mut r, "ear", [0.0, 0.0, -10.0]);
    steps(&mut r, 1);
    let first = got(&mut r, "splash").0;
    assert!(first > 0.0 && first < 0.1, "{first}");
    steps(&mut r, 20);
    assert!(close(got(&mut r, "splash").0, 0.5));
    assert_eq!(got(&mut r, "street").0, 0.0);
    assert_eq!(got(&mut r, "tune").0, 0.0, "a 2D sound has no place");
}

#[test]
fn a_wall_in_between_muffles_a_source_with_occlusion() {
    let wall = json!({"id":"door","components":{"core.transform":{"position":[0,0,-2]},
        "physics.collider":{"shape":{"shape":"box","half_extents":[2,2,0.1]}}}});
    let far = json!({"min_distance":50,"max_distance":100,"occlusion":0.8});
    let mut entities = vec![
        wall,
        source(
            "plain",
            [0.0, 0.0, -4.0],
            json!({"min_distance":50,"max_distance":100}),
        ),
        // Its own box does not count.
        {
            let mut s = source("near", [0.0, 0.0, -1.0], far.clone());
            s["components"]["physics.collider"] =
                json!({"shape":{"shape":"box","half_extents":[0.2,0.2,0.2]}});
            s
        },
    ];
    // More than are tested in one step.
    for k in 0..10 {
        entities.push(source(&format!("s/{k}"), [0.0, 0.0, -4.0], far.clone()));
    }
    let w = rooms(Value::Array(entities));
    let mut r = runtime(w.clone());
    steps(&mut r, 1);
    for k in 0..10 {
        let s = inspect(&mut r, &format!("s/{k}"));
        assert!(close(f(&s["muffle"]), 0.8) && s["blocked"] == true, "{s}");
    }
    assert_eq!(f(&inspect(&mut r, "plain")["muffle"]), 0.0);
    assert_eq!(f(&inspect(&mut r, "near")["muffle"]), 0.0);
    // Beside the door: all are heard again within a moment, each tested in its turn.
    place(&mut r, "ear", [9.0, 0.0, -4.0]);
    steps(&mut r, 1);
    let open = |r: &mut WorldRuntime| {
        (0..10)
            .filter(|k| inspect(r, &format!("s/{k}"))["blocked"] == false)
            .count()
    };
    assert!((1..=4).contains(&open(&mut r)));
    let (saved, before) = (r.checkpoint().unwrap(), summary(&r));
    steps(&mut r, 3);
    assert_eq!(open(&mut r), 10);
    let later = summary(&r);
    steps(&mut r, 20);
    for k in 0..10 {
        assert_eq!(f(&inspect(&mut r, &format!("s/{k}"))["muffle"]), 0.0);
    }
    // A saved game goes on with the same sound, step for step.
    r.restore_checkpoint(&saved).unwrap();
    assert_eq!(summary(&r)["voices"], before["voices"]);
    steps(&mut r, 3);
    assert_eq!(summary(&r)["voices"], later["voices"]);
    // And so does a reload, which does not jump to the end.
    let muffled = f(&inspect(&mut r, "s/0")["muffle"]);
    assert!(muffled > 0.1);
    r.reconcile(w, 2).unwrap();
    place(&mut r, "ear", [9.0, 0.0, -4.0]);
    steps(&mut r, 1);
    let next = f(&inspect(&mut r, "s/0")["muffle"]);
    assert!(
        (next - muffled).abs() < 0.1 && next != 0.0,
        "{muffled} {next}"
    );
}

#[test]
fn steady_steps_and_mixing_do_not_allocate() {
    // 256 moving sources compete for 32 voices.
    let sources: Vec<Value> = (0..256)
        .map(|k| {
            let mut s = source(
                &format!("s/{k}"),
                [
                    (k % 16) as f32 * 3.0 - 24.0,
                    0.0,
                    (k / 16) as f32 * 3.0 - 24.0,
                ],
                json!({"max_distance":60,"priority":k % 3,"occlusion":1}),
            );
            s["components"]["core.motion"] = json!({"velocity":[0.5,0,0.25]});
            s
        })
        .collect();
    let mut all = sources;
    all.push(zone(
        "hall",
        [0.0; 3],
        json!({"half_extents":[20,5,20],"walls":0.5,"reverb":{"seconds":2}}),
    ));
    all.push(
        json!({"id":"wall","components":{"core.transform":{"position":[0,0,-4]},
        "physics.collider":{"shape":{"shape":"box","half_extents":[9,2,0.1]}}}}),
    );
    let mut r = runtime(rooms(Value::Array(all)));
    steps(&mut r, 10);
    let before = allocations();
    steps(&mut r, 200);
    assert_eq!(allocations() - before, 0, "steady steps allocate");
    assert_eq!(summary(&r)["voiced"], MAX_VOICES);
    // The mixer with every voice busy.
    let sys = r
        .system::<axiom_runtime::spatial_audio::AudioSpatialSystem>()
        .unwrap();
    let table: std::sync::Arc<ClipTable> = sys.clip_table().clone();
    let voices: [VoiceParams; MAX_VOICES] = *sys.voices();
    assert!(voices.iter().all(VoiceParams::active));
    let mut mixer = Mixer::default();
    mixer.set_clips(table);
    assert!(voices.iter().any(|v| v.cutoff > 0.0) && sys.room().level > 0.0);
    mixer.set_room(sys.room());
    mixer.set_params(&voices);
    let mut out = vec![0i16; 1024];
    mixer.render(&mut out);
    let before = allocations();
    for _ in 0..200 {
        mixer.set_params(&voices);
        mixer.render(&mut out);
    }
    assert_eq!(allocations() - before, 0, "the mixer allocates");
    assert_eq!(mixer.stats.voices as usize, MAX_VOICES);
    assert!(out.iter().any(|&s| s != 0));
}

#[test]
fn mixing_a_stream_does_not_allocate() {
    use axiom_runtime::{audio_file::StreamSource, audio_mix::ClipData, audio_stream};
    use std::sync::Arc;
    let song = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../content/audio-lab/sounds/song.ogg");
    let source = StreamSource::new(std::fs::read(song).unwrap(), 1.0).unwrap();
    let table = Arc::new(ClipTable::new(vec![(
        1,
        ClipData::Stream(Arc::new(source)),
    )]));
    let mut voices = [VoiceParams::default(); MAX_VOICES];
    voices[0] = VoiceParams {
        clip: 1,
        token: 1,
        pitch: 1.0,
        left: 1.0,
        right: 1.0,
        looping: true,
        ..VoiceParams::default()
    };
    let streams = Arc::new(audio_stream::Streams::default());
    let mut streamer = audio_stream::Streamer::new(streams.clone());
    let mut mixer = Mixer::new(streams);
    mixer.set_clips(table.clone());
    mixer.set_params(&voices);
    let mut out = vec![0i16; 2048];
    for _ in 0..100 {
        while streamer.pump(&table, &voices, std::time::Instant::now()) {}
        let before = allocations();
        mixer.render(&mut out);
        assert_eq!(allocations() - before, 0, "the mixer allocates");
        assert!(out.iter().any(|&s| s != 0));
    }
}
