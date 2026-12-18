//! Animation controller (`animation.controllers` + `animation.controller`): parameter-driven
//! state changes, 1D blend by measured speed, triggers and exit time, protocol / gameplay
//! parameter commands, deterministic replay, explicit checkpoint refusal, hot reload, and
//! allocation-free steady stepping. Uses `content/animator-lab` (the mascot's own clips).
use axiom_core::{gameplay::RuntimeCommand, ContentPackage, World};
use axiom_runtime::world::{ActionMap, WorldRuntime};
use serde_json::{json, Value};
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

/// Counts allocations made by the current thread while `COUNTING` is set (the test harness
/// runs other tests on other threads).
struct Counting;
thread_local! {
    static COUNTING: Cell<bool> = const { Cell::new(false) };
    static ALLOCATIONS: Cell<u64> = const { Cell::new(0) };
}
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if COUNTING.with(Cell::get) {
            ALLOCATIONS.with(|a| a.set(a.get() + 1));
        }
        unsafe { System.alloc(layout) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        if COUNTING.with(Cell::get) {
            ALLOCATIONS.with(|a| a.set(a.get() + 1));
        }
        unsafe { System.realloc(ptr, layout, size) }
    }
}
#[global_allocator]
static GLOBAL: Counting = Counting;

fn lab() -> World {
    ContentPackage::load(
        concat!(env!("CARGO_MANIFEST_DIR"), "/../../content/animator-lab"),
        &axiom_official::installed_registry().authoring,
    )
    .unwrap()
    .world
}

fn run(r: &mut WorldRuntime, ticks: u32) {
    for _ in 0..ticks {
        r.step(&ActionMap::default());
    }
}

fn controller(r: &WorldRuntime) -> Value {
    r.observation().metrics["animation"]["players"]["walker"]["controller"].clone()
}

fn call(
    r: &mut WorldRuntime,
    capability: &str,
    action: &str,
    args: Value,
) -> Result<Value, String> {
    r.command(&RuntimeCommand::Call {
        capability: capability.into(),
        action: action.into(),
        args,
    })
    .map_err(|e| format!("{e:#}"))
}

fn set_speed(r: &mut WorldRuntime, speed: f32) {
    call(r, "path", "set_speed", json!({"id":"walker","speed":speed})).unwrap();
}

#[test]
fn measured_speed_drives_idle_walk_run_and_a_trigger_waves() {
    let mut r = WorldRuntime::new(lab(), 1, axiom_official::installed_registry()).unwrap();
    // The pack starts walking (1.2 m/s); stand still first.
    set_speed(&mut r, 0.0);
    run(&mut r, 10);
    let c = controller(&r);
    assert_eq!(c["controller"], "locomotion", "{c}");
    assert_eq!(c["state"], "idle", "{c}");
    // Walking along the path: the speed parameter follows the measured planar speed.
    set_speed(&mut r, 1.0);
    run(&mut r, 120);
    let c = controller(&r);
    assert_eq!(c["state"], "move", "{c}");
    let speed = c["params"]["speed"].as_f64().unwrap();
    assert!((speed - 1.0).abs() < 0.1, "{c}");
    assert_eq!(c["previous"], Value::Null, "the 0.25 s fade is over: {c}");
    // Running: the blend tree moves toward the run clip (no state change).
    set_speed(&mut r, 3.0);
    run(&mut r, 60);
    let c = controller(&r);
    assert_eq!(c["state"], "move", "{c}");
    assert!(c["params"]["speed"].as_f64().unwrap() > 2.8, "{c}");
    // Stopping fades back to idle.
    set_speed(&mut r, 0.0);
    run(&mut r, 2);
    let c = controller(&r);
    assert_eq!(c["state"], "idle", "{c}");
    assert_eq!(c["previous"], "move", "cross-fade in progress: {c}");
    run(&mut r, 60);
    // The wave trigger (a gameplay / protocol command) plays the one-shot, which returns
    // to idle at exit time 1.
    let reply = call(
        &mut r,
        "animation",
        "param",
        json!({"entity":"walker","name":"wave","value":true}),
    )
    .unwrap();
    assert_eq!(
        reply["result"]["controller"]["params"]["wave"], true,
        "{reply}"
    );
    run(&mut r, 1);
    let c = controller(&r);
    assert_eq!(c["state"], "wave", "{c}");
    assert_eq!(c["params"]["wave"], false, "a trigger is consumed: {c}");
    run(&mut r, 260);
    assert_eq!(controller(&r)["state"], "idle");
    assert_eq!(controller(&r)["transitions"], 4);
    r.assert_valid().unwrap();
}

#[test]
fn commands_on_the_wrong_kind_of_player_fail_with_reasons() {
    let mut r = WorldRuntime::new(lab(), 1, axiom_official::installed_registry()).unwrap();
    let play = call(
        &mut r,
        "animation",
        "play",
        json!({"entity":"walker","clip":"wave"}),
    )
    .unwrap_err();
    assert!(
        play.contains("driven by animation controller locomotion"),
        "{play}"
    );
    let unknown = call(
        &mut r,
        "animation",
        "param",
        json!({"entity":"walker","name":"jump","value":true}),
    )
    .unwrap_err();
    assert!(unknown.contains("unknown parameter jump"), "{unknown}");
    let kind = call(
        &mut r,
        "animation",
        "param",
        json!({"entity":"walker","name":"speed","value":true}),
    )
    .unwrap_err();
    assert!(kind.contains("is a float"), "{kind}");
    // Seek moves a clip's clock, which a controller does not read: refused, not reported as
    // a time the pose does not show.
    let before = controller(&r);
    let seek = call(
        &mut r,
        "animation",
        "seek",
        json!({"entity":"walker","seconds":0.4}),
    )
    .unwrap_err();
    assert!(
        seek.contains("driven by animation controller locomotion"),
        "{seek}"
    );
    assert_eq!(controller(&r), before);
    // An FSM / action clip cue on a controlled entity is counted, not silently lost.
    let mut w = lab();
    w.entities
        .iter_mut()
        .find(|e| e.id == "walker")
        .unwrap()
        .components
        .remove("animation.controller");
    let mut plain = WorldRuntime::new(w, 1, axiom_official::installed_registry()).unwrap();
    let e = call(
        &mut plain,
        "animation",
        "param",
        json!({"entity":"walker","name":"speed","value":1.0}),
    )
    .unwrap_err();
    assert!(e.contains("has no animation.controller"), "{e}");
}

#[test]
fn a_missing_clip_or_controller_is_an_explicit_error() {
    let mut w = lab();
    w.resources.get_mut("animation.controllers").unwrap()["controllers"]["locomotion"]["states"]
        ["idle"]["motion"]["clip"] = json!("nope");
    let e = WorldRuntime::new(w, 1, axiom_official::installed_registry())
        .err()
        .map(|e| format!("{e:#}"))
        .unwrap();
    assert!(e.contains("clip nope not found"), "{e}");
    let mut w = lab();
    w.entities
        .iter_mut()
        .find(|e| e.id == "walker")
        .unwrap()
        .components
        .insert("animation.controller".into(), json!({"controller":"ghost"}));
    let e = axiom_official::installed_registry()
        .authoring
        .validate_world(&w)
        .err()
        .map(|e| format!("{e:#}"))
        .unwrap();
    assert!(e.contains("animation controller ghost missing"), "{e}");
}

fn scenario() -> axiom_runtime::scenario::Scenario {
    let call = |tick: u32, capability: &str, action: &str, args: Value| json!({"tick":tick,"operation":{"op":"command","command":{"kind":"call","capability":capability,"action":action,"args":args}}});
    serde_json::from_value(json!({
        "ticks": 900,
        "commands": [
            call(30, "path", "set_speed", json!({"id":"walker","speed":1.5})),
            call(300, "path", "set_speed", json!({"id":"walker","speed":3})),
            call(500, "path", "set_speed", json!({"id":"walker","speed":0})),
            call(800, "animation", "param", json!({"entity":"walker","name":"wave","value":true}))
        ],
        "assertions": [
            {"kind":"equals","pointer":"/animation/players/walker/controller/state","value":"wave"}
        ]
    }))
    .unwrap()
}

#[test]
fn scenario_replay_has_the_same_state_hash() {
    let a =
        axiom_runtime::scenario::run(lab(), 1, axiom_official::installed_registry(), scenario())
            .unwrap();
    let b =
        axiom_runtime::scenario::run(lab(), 1, axiom_official::installed_registry(), scenario())
            .unwrap();
    assert_eq!(a["ok"], true, "{a}");
    assert_eq!(a["state_hash"], b["state_hash"]);
    // The controller state is part of the hash: a different trigger tick changes it.
    let mut later = scenario();
    later.commands[3].tick = 810;
    let c = axiom_runtime::scenario::run(lab(), 1, axiom_official::installed_registry(), later)
        .unwrap();
    assert_ne!(a["state_hash"], c["state_hash"]);
}

fn savable(controller: bool) -> World {
    let mut w = lab();
    w.capabilities.insert("save".into(), 1);
    // path.move has no checkpoint support; the walker stands still.
    w.systems.retain(|s| s != "path.move");
    let walker = w.entities.iter_mut().find(|e| e.id == "walker").unwrap();
    walker.components.remove("path.follow");
    if !controller {
        walker.components.remove("animation.controller");
    }
    w
}

fn hash(r: &WorldRuntime) -> String {
    axiom_runtime::scenario::state_hash(r).unwrap()
}

/// Checkpoints `r` now, runs both it and a runtime restored from the checkpoint for
/// `ticks` and checks they end in the same state.
fn round_trip(w: World, r: &mut WorldRuntime, ticks: u32) -> axiom_runtime::checkpoint::Checkpoint {
    let saved = r.checkpoint().unwrap();
    let text = serde_json::to_string(&saved).unwrap();
    let saved: axiom_runtime::checkpoint::Checkpoint = serde_json::from_str(&text).unwrap();
    let mut restored = WorldRuntime::new(w, 1, axiom_official::installed_registry()).unwrap();
    restored.restore_checkpoint(&saved).unwrap();
    assert_eq!(hash(&restored), hash(r), "restored state differs");
    run(r, ticks);
    run(&mut restored, ticks);
    assert_eq!(
        hash(&restored),
        hash(r),
        "replay after the checkpoint differs"
    );
    saved
}

#[test]
fn checkpoints_round_trip_controller_and_clip_playback() {
    // Controller: saved half way through the cross-fade into the wave one-shot.
    let mut r = WorldRuntime::new(savable(true), 1, axiom_official::installed_registry()).unwrap();
    run(&mut r, 20);
    call(
        &mut r,
        "animation",
        "param",
        json!({"entity":"walker","name":"wave","value":true}),
    )
    .unwrap();
    run(&mut r, 10);
    assert_eq!(controller(&r)["previous"], "idle", "mid cross-fade");
    let saved = round_trip(savable(true), &mut r, 240);
    assert!(saved.systems.contains_key("animation.evaluate"));
    assert_eq!(controller(&r)["state"], "idle");
    // Plain player: saved during a clip fade and a speed ramp, with a bone override.
    let mut r = WorldRuntime::new(savable(false), 1, axiom_official::installed_registry()).unwrap();
    run(&mut r, 20);
    call(
        &mut r,
        "animation",
        "play",
        json!({"entity":"walker","clip":"wave","fade_seconds":0.5,"looping":false}),
    )
    .unwrap();
    call(
        &mut r,
        "animation",
        "speed",
        json!({"entity":"walker","speed":0.5,"ramp_seconds":1.0}),
    )
    .unwrap();
    run(&mut r, 15);
    let saved = round_trip(savable(false), &mut r, 300);
    let player = &saved.systems["animation.evaluate"]["players"]["walker"];
    assert!(
        player["fade"].is_object() && player["ramp"].is_array(),
        "{player}"
    );
    // A checkpoint without the animation state (an older save) is refused, not half loaded.
    let mut old = saved.clone();
    old.systems.clear();
    old.system_versions.clear();
    let mut fresh =
        WorldRuntime::new(savable(false), 1, axiom_official::installed_registry()).unwrap();
    let e = format!("{:#}", fresh.restore_checkpoint(&old).unwrap_err());
    assert!(
        e.contains("lacks the state of system animation.evaluate"),
        "{e}"
    );
}

#[test]
fn hot_reload_keeps_the_current_state_and_parameters() {
    let mut r = WorldRuntime::new(lab(), 1, axiom_official::installed_registry()).unwrap();
    set_speed(&mut r, 2.0);
    run(&mut r, 90);
    assert_eq!(controller(&r)["state"], "move");
    // Edit the controller (a new state + slower fade) like a graph edit during Play.
    let mut w = lab();
    let c = &mut w.resources.get_mut("animation.controllers").unwrap()["controllers"]["locomotion"];
    c["states"]["sit"] = json!({"motion":{"kind":"clip","clip":"sit"}});
    c["transitions"][1]["duration"] = json!(0.5);
    r.reconcile(w, 2).unwrap();
    let c = controller(&r);
    assert_eq!(c["state"], "move", "{c}");
    assert!(c["params"]["speed"].as_f64().unwrap() > 1.5, "{c}");
}

/// Allocations made by 240 steady steps of `w` (after a 30-step warm-up; `poke` runs first).
fn step_allocations(w: World, poke: bool) -> u64 {
    let mut r = WorldRuntime::new(w, 1, axiom_official::installed_registry()).unwrap();
    if poke {
        call(
            &mut r,
            "animation",
            "param",
            json!({"entity":"walker","name":"wave","value":true}),
        )
        .unwrap();
    }
    run(&mut r, 30);
    ALLOCATIONS.with(|a| a.set(0));
    COUNTING.with(|c| c.set(true));
    // 240 steps cover the wave one-shot, its cross-fade back and looping idle.
    run(&mut r, 240);
    COUNTING.with(|c| c.set(false));
    if poke {
        assert_eq!(controller(&r)["state"], "idle");
        assert_eq!(controller(&r)["transitions"], 2);
    }
    ALLOCATIONS.with(Cell::get)
}

#[test]
fn steady_controller_steps_do_not_allocate() {
    // The same world with the walker standing still, without any animation player (the
    // baseline: the world step's own allocations), with a plain clip player, and driven by
    // the controller (wave trigger, exit time, cross-fade, idle loop).
    let still = || {
        let mut w = lab();
        let walker = w.entities.iter_mut().find(|e| e.id == "walker").unwrap();
        walker.components.remove("path.follow");
        w
    };
    let mut none = still();
    let walker = none.entities.iter_mut().find(|e| e.id == "walker").unwrap();
    walker.components.remove("animation.controller");
    walker.components.remove("animation.player");
    let mut plain = still();
    plain
        .entities
        .iter_mut()
        .find(|e| e.id == "walker")
        .unwrap()
        .components
        .remove("animation.controller");
    let baseline = step_allocations(none, false);
    let player = step_allocations(plain, false);
    let controlled = step_allocations(still(), true);
    println!("allocations in 240 steps: no player {baseline}, clip player {player}, controller {controlled}");
    assert_eq!(player, baseline, "a clip player allocated while stepping");
    assert_eq!(
        controlled, baseline,
        "the controller allocated while stepping"
    );
}

fn inspect(r: &mut WorldRuntime, entity: &str) -> Value {
    call(r, "animation", "inspect", json!({ "entity": entity })).unwrap()["result"].clone()
}

#[test]
fn speed_changes_the_rate_without_resetting_time_and_ramps() {
    // A plain clip player (no controller): sit loops for 3 s at speed 1 (no wrap below).
    let mut w = lab();
    let walker = w.entities.iter_mut().find(|e| e.id == "walker").unwrap();
    walker.components.remove("animation.controller");
    walker.components.remove("path.follow");
    walker.components.insert(
        "animation.player".into(),
        json!({"asset":"axiom-short","clip":"sit"}),
    );
    let mut r = WorldRuntime::new(w, 1, axiom_official::installed_registry()).unwrap();
    run(&mut r, 24);
    let t0 = inspect(&mut r, "walker")["time"].as_f64().unwrap();
    assert!((t0 - 0.2).abs() < 0.01, "{t0}");
    let reply = call(
        &mut r,
        "animation",
        "speed",
        json!({"entity":"walker","speed":2.0}),
    )
    .unwrap();
    assert!(
        (reply["result"]["time"].as_f64().unwrap() - t0).abs() < 1e-6,
        "time kept: {reply}"
    );
    run(&mut r, 24);
    let t1 = inspect(&mut r, "walker")["time"].as_f64().unwrap();
    assert!((t1 - t0 - 0.4).abs() < 0.01, "twice as fast: {t0} -> {t1}");
    // Ramp to 0 over 0.5 s: the average rate is 1 (2 -> 0), then time stops.
    call(
        &mut r,
        "animation",
        "speed",
        json!({"entity":"walker","speed":0.0,"ramp_seconds":0.5}),
    )
    .unwrap();
    assert!(inspect(&mut r, "walker")["ramp"]["to"] == 0.0);
    run(&mut r, 60);
    let t2 = inspect(&mut r, "walker")["time"].as_f64().unwrap();
    assert!((t2 - t1 - 0.5).abs() < 0.02, "ramped: {t1} -> {t2}");
    run(&mut r, 30);
    let i = inspect(&mut r, "walker");
    assert_eq!(i["speed"], 0.0);
    assert_eq!(i["ramp"], Value::Null);
    assert!(
        (i["time"].as_f64().unwrap() - t2).abs() < 1e-6,
        "stopped: {i}"
    );
    // Bad arguments are refused by the action schema.
    assert!(call(
        &mut r,
        "animation",
        "speed",
        json!({"entity":"walker","speed":20.0})
    )
    .is_err());
}

#[test]
fn a_controller_state_rate_follows_its_speed_parameter() {
    let mut w = lab();
    let c = &mut w.resources.get_mut("animation.controllers").unwrap()["controllers"]["locomotion"];
    c["parameters"]["rate"] = json!({"kind":"float","default":1.0});
    c["states"]["idle"]["speed_parameter"] = json!("rate");
    w.entities
        .iter_mut()
        .find(|e| e.id == "walker")
        .unwrap()
        .components
        .remove("path.follow");
    let mut r = WorldRuntime::new(w, 1, axiom_official::installed_registry()).unwrap();
    run(&mut r, 60);
    let a = controller(&r)["time"].as_f64().unwrap();
    call(
        &mut r,
        "animation",
        "param",
        json!({"entity":"walker","name":"rate","value":0.0}),
    )
    .unwrap();
    run(&mut r, 60);
    let b = controller(&r)["time"].as_f64().unwrap();
    assert!((a - b).abs() < 1e-3, "rate 0 holds the state: {a} {b}");
    call(
        &mut r,
        "animation",
        "param",
        json!({"entity":"walker","name":"rate","value":2.0}),
    )
    .unwrap();
    run(&mut r, 60);
    let c = controller(&r)["time"].as_f64().unwrap();
    // Twice the normalized progress of the first 60 steps at rate 1.
    assert!((c - b - 2.0 * a).abs() < 0.01, "{a}: {b} -> {c}");
}

/// `lab()` with a counting `behavior.program`, an audio cue and `walk` markers.
fn eventful(controller: bool) -> World {
    let mut w = lab();
    let walker = w.entities.iter_mut().find(|e| e.id == "walker").unwrap();
    walker.components.remove("path.follow");
    if !controller {
        walker.components.remove("animation.controller");
        walker.components.insert(
            "animation.player".into(),
            json!({"asset":"axiom-short","clip":"walk","on_end":"looped"}),
        );
    }
    w.capabilities.insert("audio".into(), 1);
    w.systems.push("audio.events".into());
    w.resources.insert(
        "audio.library".into(),
        json!({"cues":{"chime":{"frequency":880,"duration_ms":90,"gain":0.08}}}),
    );
    w.resources.insert(
        "behavior.program".into(),
        json!({"variables":{"beats":0,"loops":0,"who":""},
            "events":{"beat":{"fields":{"entity":"text","clip":"text"}},"looped":{"fields":{}}},
            "rules":[
                {"id":"beat","event":"beat","actions":[{"kind":"add","variable":"beats","value":{"kind":"literal","value":1}},{"kind":"set","variable":"who","value":{"kind":"event","field":"clip"}}]},
                {"id":"looped","event":"looped","actions":[{"kind":"add","variable":"loops","value":{"kind":"literal","value":1}}]}
            ]}),
    );
    w.resources.get_mut("animation.library").unwrap()["markers"] = json!({
        "walk":[{"at":0.1,"event":"beat","cue":"chime"}],
        "wave":[{"at":0.5,"event":"beat"}]
    });
    w
}

fn variable(r: &WorldRuntime, name: &str) -> Value {
    r.observation().metrics["gameplay"]["variables"][name].clone()
}

#[test]
fn clip_markers_emit_events_and_cues_once_per_loop_and_on_end_counts_cycles() {
    let mut r =
        WorldRuntime::new(eventful(false), 1, axiom_official::installed_registry()).unwrap();
    // walk is one second long: markers at 0.1, 1.1, 2.1; three completed cycles by 3.04 s.
    run(&mut r, 365);
    assert_eq!(variable(&r, "beats"), 3);
    assert_eq!(variable(&r, "loops"), 3);
    assert_eq!(variable(&r, "who"), "walk");
    let audio = &r.observation().metrics["audio"];
    assert_eq!(audio["emitted"], 3, "{audio}");
    assert_eq!(r.observation().metrics["animation"]["markers_fired"], 9);
    // Twice the speed: twice the markers in the same time.
    call(
        &mut r,
        "animation",
        "speed",
        json!({"entity":"walker","speed":2.0}),
    )
    .unwrap();
    run(&mut r, 120);
    assert_eq!(variable(&r, "beats"), 5);
}

#[test]
fn markers_follow_the_controller_state_and_undeclared_events_are_refused() {
    let mut r = WorldRuntime::new(eventful(true), 1, axiom_official::installed_registry()).unwrap();
    run(&mut r, 10);
    call(
        &mut r,
        "animation",
        "param",
        json!({"entity":"walker","name":"wave","value":true}),
    )
    .unwrap();
    run(&mut r, 120);
    assert_eq!(
        variable(&r, "beats"),
        1,
        "the wave marker at 0.5 s fired once"
    );
    assert_eq!(variable(&r, "who"), "wave");
    // A marker naming an event the program does not declare is an explicit error.
    let mut w = eventful(false);
    w.resources.get_mut("animation.library").unwrap()["markers"]["walk"][0]["event"] =
        json!("nope");
    let e = WorldRuntime::new(w, 1, axiom_official::installed_registry())
        .err()
        .map(|e| format!("{e:#}"))
        .unwrap();
    assert!(
        e.contains("nope, which behavior.program does not declare"),
        "{e}"
    );
    let mut w = eventful(false);
    w.resources.get_mut("animation.library").unwrap()["markers"]["walk"][0]["cue"] = json!("boom");
    let e = WorldRuntime::new(w, 1, axiom_official::installed_registry())
        .err()
        .map(|e| format!("{e:#}"))
        .unwrap();
    assert!(e.contains("cue boom is not in audio.library"), "{e}");
}

#[test]
fn an_fsm_continues_after_a_one_shot_clip_with_clip_finished() {
    let mut w = eventful(false);
    w.capabilities.insert("fsm".into(), 1);
    w.systems.push("fsm.step".into());
    w.resources.insert(
        "fsm.machines".into(),
        json!({"machines":{"show":{"initial":"greet","states":{
            "greet":{"action":{"kind":"stop"},"clip":"wave","clip_loop":false},
            "go":{"action":{"kind":"stop"},"clip":"walk"}},
            "transitions":[{"from":"greet","to":"go","when":{"kind":"clip_finished"}}]}}}),
    );
    w.entities
        .iter_mut()
        .find(|e| e.id == "walker")
        .unwrap()
        .components
        .insert("fsm.agent".into(), json!({"machine":"show"}));
    let mut r = WorldRuntime::new(w, 1, axiom_official::installed_registry()).unwrap();
    let state = |r: &mut WorldRuntime| {
        call(r, "fsm", "inspect", json!({"id":"walker"})).unwrap()["result"]["state"].clone()
    };
    run(&mut r, 60);
    assert_eq!(state(&mut r), "greet");
    // wave is 1.6 s: the agent moves on once it has played to its end.
    run(&mut r, 160);
    assert_eq!(state(&mut r), "go");
    assert_eq!(
        r.observation().metrics["animation"]["players"]["walker"]["clip"],
        "walk"
    );
}

#[test]
fn a_transition_finishes_the_left_state_and_edits_or_seeks_do_not_refire_markers() {
    // Controller + on_end: idle plays the 3 s sit clip, so in this window only the wave
    // one-shot completes, in the very step its exit-time transition leaves it.
    let mut w = eventful(true);
    let c = &mut w.resources.get_mut("animation.controllers").unwrap()["controllers"]["locomotion"];
    c["states"]["idle"]["motion"]["clip"] = json!("sit");
    w.entities
        .iter_mut()
        .find(|e| e.id == "walker")
        .unwrap()
        .components
        .get_mut("animation.player")
        .unwrap()["on_end"] = json!("looped");
    let mut r = WorldRuntime::new(w, 1, axiom_official::installed_registry()).unwrap();
    run(&mut r, 10);
    call(
        &mut r,
        "animation",
        "param",
        json!({"entity":"walker","name":"wave","value":true}),
    )
    .unwrap();
    run(&mut r, 240);
    assert_eq!(controller(&r)["state"], "idle");
    assert_eq!(variable(&r, "loops"), 1, "the wave completion fired on_end");
    // Plain player: a content edit during play keeps the markers already passed.
    let mut r =
        WorldRuntime::new(eventful(false), 1, axiom_official::installed_registry()).unwrap();
    run(&mut r, 60);
    assert_eq!(variable(&r, "beats"), 1);
    let mut edited = eventful(false);
    edited.resources.get_mut("animation.library").unwrap()["markers"]["walk"] =
        json!([{"at":0.1,"event":"beat","cue":"chime"},{"at":0.9,"event":"beat"}]);
    r.reconcile(edited, 2).unwrap();
    run(&mut r, 24);
    assert_eq!(
        variable(&r, "beats"),
        1,
        "the 0.1 marker did not fire again"
    );
    run(&mut r, 36);
    assert_eq!(variable(&r, "beats"), 2, "the new 0.9 marker fired");
    // play + seek in one tick: the jump fires nothing.
    call(
        &mut r,
        "animation",
        "play",
        json!({"entity":"walker","clip":"walk"}),
    )
    .unwrap();
    call(
        &mut r,
        "animation",
        "seek",
        json!({"entity":"walker","seconds":0.5}),
    )
    .unwrap();
    run(&mut r, 12);
    assert_eq!(variable(&r, "beats"), 2);
    // A marker past the end of a clip is refused.
    let mut w = eventful(false);
    w.resources.get_mut("animation.library").unwrap()["markers"]["walk"][0]["at"] = json!(5.0);
    let e = WorldRuntime::new(w, 1, axiom_official::installed_registry())
        .err()
        .map(|e| format!("{e:#}"))
        .unwrap();
    assert!(e.contains("past the end of walk"), "{e}");
}

/// The lab's walker standing still under an 8-direction 2D blend of the mascot's own clips
/// (directions: N walk, NE run, E sway, SE turn, S reach, SW finale, W dance, NW think; center
/// idle), driven by float parameters `mx` / `my`.
fn directional() -> World {
    let mut w = lab();
    let walker = w.entities.iter_mut().find(|e| e.id == "walker").unwrap();
    walker.components.remove("path.follow");
    let s = std::f32::consts::FRAC_1_SQRT_2;
    let points: Vec<Value> = [
        ([0.0, 1.0], "walk"),
        ([s, s], "run"),
        ([1.0, 0.0], "sway"),
        ([s, -s], "turn"),
        ([0.0, -1.0], "reach"),
        ([-s, -s], "finale"),
        ([-1.0, 0.0], "dance"),
        ([-s, s], "think"),
        ([0.0, 0.0], "idle"),
    ]
    .iter()
    .map(|(at, clip)| json!({"at":at,"clip":clip}))
    .collect();
    w.resources.get_mut("animation.controllers").unwrap()["controllers"]["locomotion"] = json!({
        "parameters": {"mx": {"kind":"float"}, "my": {"kind":"float"}},
        "initial": "move",
        "states": {"move": {"motion": {"kind":"blend2d","parameters":["mx","my"],"points":points}}}
    });
    w
}

fn steer(r: &mut WorldRuntime, x: f32, y: f32) {
    for (name, value) in [("mx", x), ("my", y)] {
        call(
            r,
            "animation",
            "param",
            json!({"entity":"walker","name":name,"value":value}),
        )
        .unwrap();
    }
}

#[test]
fn an_eight_direction_2d_blend_weighs_the_mascot_clips() {
    let mut r = WorldRuntime::new(directional(), 1, axiom_official::installed_registry()).unwrap();
    let s = std::f32::consts::FRAC_1_SQRT_2;
    for (x, y, clip) in [
        (0.0, 1.0, "walk"),
        (s, s, "run"),
        (1.0, 0.0, "sway"),
        (s, -s, "turn"),
        (0.0, -1.0, "reach"),
        (-s, -s, "finale"),
        (-1.0, 0.0, "dance"),
        (-s, s, "think"),
        (0.0, 0.0, "idle"),
        // Outside the hull: clamped onto the direction.
        (0.0, 5.0, "walk"),
    ] {
        steer(&mut r, x, y);
        run(&mut r, 1);
        assert_eq!(controller(&r)["blend"], json!([[clip, 1.0]]), "{x},{y}");
    }
    // Between N and NE, half way to the center.
    let (mx, my) = (s * 0.25, 0.25 + s * 0.25);
    steer(&mut r, mx, my);
    run(&mut r, 1);
    assert_eq!(
        controller(&r)["blend"],
        json!([["run", 0.25], ["walk", 0.25], ["idle", 0.5]])
    );
}

#[test]
fn an_eight_direction_blend_replays_identically_and_steps_without_allocating() {
    let scenario = || -> axiom_runtime::scenario::Scenario {
        let call = |tick: u32, name: &str, value: f32| json!({"tick":tick,"operation":{"op":"command","command":{"kind":"call","capability":"animation","action":"param","args":{"entity":"walker","name":name,"value":value}}}});
        serde_json::from_value(json!({
            "ticks": 600,
            "commands": [
                call(10, "my", 1.0), call(120, "mx", 0.7), call(240, "my", -0.7),
                call(360, "mx", -1.0), call(480, "my", 0.0)
            ],
            "assertions": [
                {"kind":"equals","pointer":"/animation/players/walker/controller/blend","value":[["dance",1.0]]}
            ]
        }))
        .unwrap()
    };
    let a = axiom_runtime::scenario::run(
        directional(),
        1,
        axiom_official::installed_registry(),
        scenario(),
    )
    .unwrap();
    let b = axiom_runtime::scenario::run(
        directional(),
        1,
        axiom_official::installed_registry(),
        scenario(),
    )
    .unwrap();
    assert_eq!(a["ok"], true, "{a}");
    assert_eq!(a["state_hash"], b["state_hash"]);
    // Steady 2D-blend steps allocate no more than the world without a player.
    let mut none = directional();
    let walker = none.entities.iter_mut().find(|e| e.id == "walker").unwrap();
    walker.components.remove("animation.controller");
    walker.components.remove("animation.player");
    let count = |w: World| {
        let mut r = WorldRuntime::new(w, 1, axiom_official::installed_registry()).unwrap();
        if r.state()
            .compiled
            .entities
            .iter()
            .any(|e| e.components.contains_key("animation.controller"))
        {
            steer(&mut r, 0.3, 0.2);
        }
        run(&mut r, 30);
        ALLOCATIONS.with(|a| a.set(0));
        COUNTING.with(|c| c.set(true));
        run(&mut r, 240);
        COUNTING.with(|c| c.set(false));
        ALLOCATIONS.with(Cell::get)
    };
    let baseline = count(none);
    let blended = count(directional());
    assert_eq!(blended, baseline, "the 2D blend allocated while stepping");
}
