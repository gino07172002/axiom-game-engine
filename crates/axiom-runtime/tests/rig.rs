//! Secondary motion (`animation.spring`, `animation.look_at`, IK sockets) on the procedural
//! `content/rig-lab` puppets: visible spring motion, deterministic replay, one-step socket
//! lag, look-at limits, checkpoints, hot reload, typed build errors and allocation-free
//! stepping.
use axiom_core::{gameplay::RuntimeCommand, ContentPackage, World};
use axiom_runtime::world::{ActionMap, ControlFlags, WorldRuntime};
use glam::{Mat4, Quat, Vec3};
use serde_json::{json, Value};
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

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
        concat!(env!("CARGO_MANIFEST_DIR"), "/../../content/rig-lab"),
        &axiom_official::installed_registry().authoring,
    )
    .unwrap()
    .world
}

fn runtime(w: World) -> WorldRuntime {
    WorldRuntime::new(w, 1, axiom_official::installed_registry()).unwrap()
}

fn run(r: &mut WorldRuntime, ticks: u32) {
    for _ in 0..ticks {
        r.step(&ActionMap::default());
    }
}

fn call(r: &mut WorldRuntime, action: &str, args: Value) -> Result<Value, String> {
    r.command(&RuntimeCommand::Call {
        capability: "animation".into(),
        action: action.into(),
        args,
    })
    .map_err(|e| format!("{e:#}"))
}

fn component<'a>(w: &'a mut World, entity: &str, id: &str) -> &'a mut Value {
    w.entities
        .iter_mut()
        .find(|e| e.id == entity)
        .unwrap()
        .components
        .get_mut(id)
        .unwrap()
}

fn rig(r: &WorldRuntime, entity: &str) -> Value {
    r.observation().metrics["animation"]["players"][entity]["rig"].clone()
}

fn vec3(v: &Value) -> Vec3 {
    Vec3::new(
        v[0].as_f64().unwrap() as f32,
        v[1].as_f64().unwrap() as f32,
        v[2].as_f64().unwrap() as f32,
    )
}

/// Model-space position and rotation of `bone` (`animation.inspect`).
fn bone(r: &mut WorldRuntime, entity: &str, bone: &str) -> (Vec3, Quat) {
    let v = call(r, "inspect", json!({"entity":entity,"bones":[bone]})).unwrap();
    let b = &v["result"]["bones"][bone];
    let q = &b["rotation"];
    (
        vec3(&b["position"]),
        Quat::from_xyzw(
            q[0].as_f64().unwrap() as f32,
            q[1].as_f64().unwrap() as f32,
            q[2].as_f64().unwrap() as f32,
            q[3].as_f64().unwrap() as f32,
        ),
    )
}

/// Entity world matrices of the lab (static transforms).
fn model(w: &World, entity: &str) -> Mat4 {
    let t: axiom_core::Transform =
        serde_json::from_value(w.entity(entity).unwrap().components["core.transform"].clone())
            .unwrap();
    t.matrix()
}

fn hash(r: &WorldRuntime) -> String {
    axiom_runtime::scenario::state_hash(r).unwrap()
}

#[test]
fn the_ponytail_swings_with_the_sway_and_replays_identically() {
    let mut springy = runtime(lab());
    let mut stiff = {
        let mut w = lab();
        component(&mut w, "puppet/a", "animation.spring")["chains"]["ponytail"]["enabled"] =
            json!(false);
        runtime(w)
    };
    let mut lag = 0.0f32;
    for _ in 0..8 {
        run(&mut springy, 30);
        run(&mut stiff, 30);
        let a = bone(&mut springy, "puppet/a", "hair.5").0;
        let b = bone(&mut stiff, "puppet/a", "hair.5").0;
        lag = lag.max(a.distance(b));
    }
    // The tip trails the animated ponytail by centimeters while the body sways.
    assert!(lag > 0.03, "spring tip only {lag} m from the animated tip");
    let tips = rig(&springy, "puppet/a");
    assert!(tips["spring"]["ponytail"].is_array(), "{tips}");
    // Same content, same steps: same state (spring points and look-at angles are hashed).
    let mut again = runtime(lab());
    run(&mut again, 240);
    assert_eq!(hash(&again), hash(&springy));
    // A different stiffness gives a different simulation.
    let mut w = lab();
    component(&mut w, "puppet/a", "animation.spring")["chains"]["ponytail"]["stiffness"] =
        json!(3.0);
    let mut other = runtime(w);
    run(&mut other, 240);
    assert_ne!(hash(&other), hash(&springy));
}

#[test]
fn scenario_replay_is_deterministic() {
    let scenario = || -> axiom_runtime::scenario::Scenario {
        serde_json::from_value(json!({
            "ticks": 360,
            "commands": [
                {"tick":120,"operation":{"op":"command","command":{"kind":"call","capability":"animation","action":"speed","args":{"entity":"puppet/a","speed":1.6}}}}
            ],
            "assertions": []
        }))
        .unwrap()
    };
    let run = || {
        axiom_runtime::scenario::run(lab(), 1, axiom_official::installed_registry(), scenario())
            .unwrap()
    };
    let (a, b) = (run(), run());
    assert_eq!(a["ok"], true, "{a}");
    assert_eq!(a["state_hash"], b["state_hash"]);
}

#[test]
fn the_hand_follows_the_other_puppets_hand_one_step_late() {
    let w = lab();
    let (a_model, b_model) = (model(&w, "puppet/a"), model(&w, "puppet/b"));
    let mut r = runtime(w);
    run(&mut r, 60);
    // A's left hand (plus the socket offset) at the end of this step, in world space...
    let (p, q) = bone(&mut r, "puppet/a", "hand.L");
    let socket = a_model.transform_point3(p + q * Vec3::new(0.05, 0.14, 0.06));
    run(&mut r, 1);
    // ...is exactly B's IK target during the next step (in B's model space).
    let resolved = vec3(&rig(&r, "puppet/b")["sockets"]["hand"]);
    let expected = b_model.inverse().transform_point3(socket);
    assert!(
        resolved.distance(expected) < 1e-5,
        "{resolved} vs {expected}"
    );
    // B's hand reached it (the sway keeps it inside the arm's reach).
    let ik = &r.observation().metrics["animation"]["players"]["puppet/b"]["ik"]["hand"];
    assert_eq!(ik["reachable"], true, "{ik}");
    assert!(ik["residual"].as_f64().unwrap() < 1e-3, "{ik}");
    let hand = bone(&mut r, "puppet/b", "hand.R").0;
    assert!(hand.distance(expected) < 1e-3);
    // ..through a whole 2 s sway cycle.
    for _ in 0..24 {
        run(&mut r, 10);
        let ik = &r.observation().metrics["animation"]["players"]["puppet/b"]["ik"]["hand"];
        assert_eq!(ik["reachable"], true, "{ik}");
    }
    // Rebinding at runtime: a fixed target unbinds, a socket binds again.
    call(
        &mut r,
        "ik",
        json!({"entity":"puppet/b","id":"hand","target":[-0.21,0.45,0.1]}),
    )
    .unwrap();
    assert!(rig(&r, "puppet/b").get("sockets").is_none());
    let e = call(
        &mut r,
        "ik",
        json!({"entity":"puppet/b","id":"hand","socket":{"entity":"puppet/a","bone":"tail"}}),
    )
    .unwrap_err();
    assert!(e.contains("bone not found: tail"), "{e}");
    call(
        &mut r,
        "ik",
        json!({"entity":"puppet/b","id":"hand","socket":{"entity":"puppet/a","bone":"hand.L"}}),
    )
    .unwrap();
    run(&mut r, 1);
    assert!(rig(&r, "puppet/b")["sockets"]["hand"].is_array());
}

#[test]
fn the_head_turns_toward_its_target_within_the_limits() {
    let mut w = lab();
    // A stands still and looks at a point; B keeps looking at A's head.
    component(&mut w, "puppet/a", "animation.player")["clip"] = Value::Null;
    let look = component(&mut w, "puppet/a", "animation.look_at");
    look["chains"]["gaze"]["target"] = json!({"kind":"point","position":[1.8,1.4,1.0]});
    look["chains"]["gaze"]["smoothing"] = json!(0.1);
    let a_model = model(&w, "puppet/a");
    let mut r = runtime(w.clone());
    run(&mut r, 240);
    let angles = &rig(&r, "puppet/a")["look_at"]["gaze"];
    // Yaw toward +X is positive and below the 70 degree limit; pitch is small and upward.
    let yaw = angles[0].as_f64().unwrap();
    let pitch = angles[1].as_f64().unwrap();
    let head = a_model.transform_point3(bone(&mut r, "puppet/a", "head").0);
    let to = Vec3::new(1.8, 1.4, 1.0) - head;
    let expected = to.x.atan2(to.z).to_degrees() as f64;
    assert!(
        (yaw - expected).abs() < 1.5,
        "yaw {yaw} expected {expected}"
    );
    assert!(pitch.abs() < 10.0, "pitch {pitch}");
    let facing = bone(&mut r, "puppet/a", "head").1 * Vec3::Z;
    assert!(
        facing.angle_between(to.normalize()) < 0.15,
        "{facing} vs {to}"
    );
    // Behind the puppet: clamped at max_yaw.
    let look = component(&mut w, "puppet/a", "animation.look_at");
    look["chains"]["gaze"]["target"] = json!({"kind":"point","position":[-1.0,1.3,-2.0]});
    let mut r = runtime(w.clone());
    run(&mut r, 240);
    let yaw = rig(&r, "puppet/a")["look_at"]["gaze"][0].as_f64().unwrap();
    assert!((yaw.abs() - 70.0).abs() < 0.01, "{yaw}");
    // Weight 0: no turn.
    component(&mut w, "puppet/a", "animation.look_at")["chains"]["gaze"]["weight"] = json!(0.0);
    let mut r = runtime(w);
    run(&mut r, 60);
    assert_eq!(rig(&r, "puppet/a")["look_at"]["gaze"], json!([0.0, 0.0]));
    // B (entity bone target) looks toward A, i.e. to its -X: negative yaw.
    let yaw = rig(&r, "puppet/b")["look_at"]["gaze"][0].as_f64().unwrap();
    assert!(yaw < -45.0, "{yaw}");
}

#[test]
fn look_at_suppression_leaves_the_head_in_its_animated_pose() {
    let mut w = lab();
    component(&mut w, "puppet/a", "animation.player")["clip"] = Value::Null;
    let gaze = &mut component(&mut w, "puppet/a", "animation.look_at")["chains"]["gaze"];
    gaze["target"] = json!({"kind":"point","position":[1.8,1.4,1.0]});
    gaze["smoothing"] = json!(0.0);
    let mut r = runtime(w);
    let rest = bone(&mut r, "puppet/a", "head").1;
    r.edit_state((), |s, ()| {
        s.set_control_suppressed("puppet/a", ControlFlags::LOOK_AT, true)
    })
    .unwrap();
    run(&mut r, 1);
    assert!(rest.angle_between(bone(&mut r, "puppet/a", "head").1) < 1e-4);
    r.edit_state((), |s, ()| {
        s.set_control_suppressed("puppet/a", ControlFlags::LOOK_AT, false)
    })
    .unwrap();
    run(&mut r, 1);
    assert!(rest.angle_between(bone(&mut r, "puppet/a", "head").1) > 0.2);
}

#[test]
fn the_camera_target_follows_the_active_camera() {
    let mut w = lab();
    component(&mut w, "puppet/a", "animation.player")["clip"] = Value::Null;
    let mut r = runtime(w.clone());
    run(&mut r, 240);
    let right = rig(&r, "puppet/a")["look_at"]["gaze"][0].as_f64().unwrap();
    // The camera is to A's front right: positive yaw. Move it to the left: negative yaw.
    component(&mut w, "camera/main", "core.transform")["position"] = json!([-1.6, 1.35, 2.6]);
    let mut r = runtime(w);
    run(&mut r, 240);
    let left = rig(&r, "puppet/a")["look_at"]["gaze"][0].as_f64().unwrap();
    assert!(right > 10.0 && left < -10.0, "right {right} left {left}");
}

fn savable() -> World {
    let mut w = lab();
    w.capabilities.insert("save".into(), 1);
    w
}

#[test]
fn checkpoints_carry_springs_look_at_and_sockets() {
    let mut r = runtime(savable());
    run(&mut r, 75);
    let saved = r.checkpoint().unwrap();
    let text = serde_json::to_string(&saved).unwrap();
    let saved: axiom_runtime::checkpoint::Checkpoint = serde_json::from_str(&text).unwrap();
    let player = &saved.systems["animation.evaluate"]["players"]["puppet/b"]["rig"];
    assert!(
        player["springs"]["ponytail"].is_array() && player["sockets"]["hand"].is_array(),
        "{player}"
    );
    let mut restored = runtime(savable());
    restored.restore_checkpoint(&saved).unwrap();
    assert_eq!(hash(&restored), hash(&r), "restored state differs");
    run(&mut r, 200);
    run(&mut restored, 200);
    assert_eq!(
        hash(&restored),
        hash(&r),
        "replay after the checkpoint differs"
    );
    // A save without the rig state (as an older build wrote it) is refused, not reset.
    let mut old = saved.clone();
    old.systems.get_mut("animation.evaluate").unwrap()["players"]["puppet/a"]
        .as_object_mut()
        .unwrap()
        .remove("rig");
    let e = format!(
        "{:#}",
        runtime(savable()).restore_checkpoint(&old).unwrap_err()
    );
    assert!(
        e.contains("lacks spring / look-at / IK socket state"),
        "{e}"
    );
    // ..and so is one whose chain state does not match the content's chain.
    let mut short = saved.clone();
    short.systems.get_mut("animation.evaluate").unwrap()["players"]["puppet/a"]["rig"]["springs"]
        ["ponytail"]
        .as_array_mut()
        .unwrap()
        .pop();
    let e = format!(
        "{:#}",
        runtime(savable()).restore_checkpoint(&short).unwrap_err()
    );
    assert!(e.contains("spring chain ponytail does not match"), "{e}");
}

#[test]
fn hot_reload_keeps_an_unchanged_simulation_and_restarts_an_edited_one() {
    let mut a = runtime(lab());
    let mut b = runtime(lab());
    run(&mut a, 90);
    run(&mut b, 90);
    // An unrelated edit (the floor colour): the springs carry on as if nothing happened.
    let mut w = lab();
    component(&mut w, "stage/floor", "render.mesh")["parts"][0]["color"] = json!([0.2, 0.2, 0.2]);
    a.reconcile(w, 2).unwrap();
    run(&mut a, 30);
    run(&mut b, 30);
    assert_eq!(rig(&a, "puppet/a"), rig(&b, "puppet/a"));
    // Editing the chain restarts it from the animated pose (documented).
    let mut w = lab();
    component(&mut w, "puppet/a", "animation.spring")["chains"]["ponytail"]["drag"] = json!(0.5);
    a.reconcile(w, 3).unwrap();
    assert_ne!(rig(&a, "puppet/a")["spring"], rig(&b, "puppet/a")["spring"]);
}

#[test]
fn bad_rigs_fail_at_build_with_the_component_path() {
    let build = |edit: &dyn Fn(&mut World)| {
        let mut w = lab();
        edit(&mut w);
        match WorldRuntime::new(w, 1, axiom_official::installed_registry()) {
            Ok(_) => String::new(),
            Err(e) => format!("{e:#}"),
        }
    };
    let e = build(&|w| {
        component(w, "puppet/a", "animation.spring")["chains"]["ponytail"]["root"] = json!("hair.9")
    });
    assert!(
        e.contains("animation.spring") && e.contains("bone not found: hair.9"),
        "{e}"
    );
    let e = build(&|w| {
        component(w, "puppet/b", "animation.player")["ik"]["hand"]["socket"]["bone"] = json!("nope")
    });
    assert!(
        e.contains("/ik/hand/socket") && e.contains("bone not found: nope"),
        "{e}"
    );
    let e = build(&|w| {
        component(w, "puppet/b", "animation.look_at")["chains"]["gaze"]["target"]["bone"] =
            json!("nope")
    });
    assert!(e.contains("animation.look_at/chains/gaze/target"), "{e}");
    let e = build(&|w| {
        component(w, "puppet/a", "animation.look_at")["chains"]["gaze"]["bones"] =
            json!([{"bone":"head","weight":0.5},{"bone":"neck","weight":0.5}])
    });
    assert!(e.contains("descendant of the previous"), "{e}");
}

/// Allocations of 240 steady steps of `w` after a warm-up.
fn step_allocations(w: World) -> u64 {
    let mut r = runtime(w);
    run(&mut r, 30);
    ALLOCATIONS.with(|a| a.set(0));
    COUNTING.with(|c| c.set(true));
    run(&mut r, 240);
    COUNTING.with(|c| c.set(false));
    ALLOCATIONS.with(Cell::get)
}

#[test]
fn springs_and_look_at_do_not_allocate_while_stepping() {
    // Puppet A alone (B's IK solver allocates, as before this feature).
    let only_a = || {
        let mut w = lab();
        w.entities.retain(|e| e.id != "puppet/b");
        w
    };
    let mut plain = only_a();
    let a = w_entity(&mut plain, "puppet/a");
    a.components.remove("animation.spring");
    a.components.remove("animation.look_at");
    let baseline = step_allocations(plain);
    let rigged = step_allocations(only_a());
    println!("allocations in 240 steps: clip player {baseline}, with spring + look-at {rigged}");
    assert_eq!(
        rigged, baseline,
        "springs / look-at allocated while stepping"
    );
}

fn w_entity<'a>(w: &'a mut World, id: &str) -> &'a mut axiom_core::Entity {
    w.entities.iter_mut().find(|e| e.id == id).unwrap()
}

#[test]
fn springs_start_at_rest_where_the_entity_stands() {
    // A still puppet away from the origin, no gravity, no look-at, no
    // colliders: the ponytail must not move
    // (the first state is taken in world space, not at the origin).
    let mut w = lab();
    component(&mut w, "puppet/a", "animation.player")["clip"] = Value::Null;
    component(&mut w, "puppet/a", "core.transform")["position"] = json!([-0.6, 0.0, 0.4]);
    component(&mut w, "puppet/a", "core.transform")["rotation"] = json!([0.0, 1.0, 0.0, 0.0]);
    component(&mut w, "puppet/a", "animation.spring")["chains"]["ponytail"]["gravity"] =
        json!([0, 0, 0]);
    component(&mut w, "puppet/a", "animation.look_at")["chains"]["gaze"]["weight"] = json!(0.0);
    // (The head collider overlaps the authored ponytail and would push it out.)
    component(&mut w, "puppet/a", "animation.spring")["colliders"] = json!({});
    let mut still = w.clone();
    component(&mut still, "puppet/a", "animation.spring")["chains"]["ponytail"]["enabled"] =
        json!(false);
    let (mut r, mut s) = (runtime(w), runtime(still));
    for _ in 0..6 {
        run(&mut r, 10);
        run(&mut s, 10);
        let a = bone(&mut r, "puppet/a", "hair.5").0;
        let b = bone(&mut s, "puppet/a", "hair.5").0;
        assert!(a.distance(b) < 1e-4, "{a} vs {b}");
    }
}

fn ground_lab() -> World {
    ContentPackage::load(
        concat!(env!("CARGO_MANIFEST_DIR"), "/../../content/ground-ik-lab"),
        &axiom_official::installed_registry().authoring,
    )
    .unwrap()
    .world
}

fn ground_metrics(r: &WorldRuntime) -> Value {
    rig(r, "puppet")["ground_ik"].clone()
}

fn two_meter_limb() -> World {
    let mut world = ground_lab();
    let puppet = world
        .entities
        .iter_mut()
        .find(|e| e.id == "puppet")
        .unwrap();
    puppet.components.remove("animation.spring");
    puppet.components.insert("core.transform".into(), json!({}));
    puppet.components.insert(
        "animation.player".into(),
        json!({"asset":"puppet","clip":"limb","playing":false}),
    );
    puppet.components.insert(
        "animation.ground_ik".into(),
        json!({"hips":"root","smoothing":0.0,"chains":{"leg":{
            "root":"thigh.L","middle":"shin.L","end":"foot.L",
            "foot_height":0.0,"min_middle_y":0.0
        }}}),
    );
    world.resources.get_mut("animation.library").unwrap()["clips"] = json!({
        "limb":{"id":"limb","duration":1.0,"tracks":[
            {"bone":"thigh.L","property":"translation","times":[0],"values":[[0,1,0,0]]},
            {"bone":"shin.L","property":"translation","times":[0],"values":[[0,-0.6,0.8,0]]},
            {"bone":"foot.L","property":"translation","times":[0],"values":[[0,-0.8,-0.6,0]]}
        ]}
    });
    world
}

fn assert_planted(r: &mut WorldRuntime) -> Vec3 {
    let ground = ground_metrics(r);
    assert_eq!(ground["active_chains"], 1, "{ground}");
    let foot = bone(r, "puppet", "foot.L").0;
    assert!(foot.y.abs() < 1e-4, "foot at {foot} with {ground}");
    foot
}

#[test]
fn ground_ik_owns_a_planted_limb_over_the_aim_resolve() {
    let mut world = two_meter_limb();
    component(&mut world, "puppet", "animation.player")["ik"] = json!({"aim":{
        "root":"thigh.L","middle":"shin.L","end":"foot.L",
        "target":[0.6,0.2,0.0],"pole":[0,0,1],"aim_only":true
    }});
    let mut r = runtime(world);
    run(&mut r, 1);
    let foot = assert_planted(&mut r);
    let aim = &r.observation().metrics["animation"]["players"]["puppet"]["ik"]["aim"];
    assert_eq!(aim["applied_weight"], 0.0, "{aim}");
    let residual = aim["residual"].as_f64().unwrap() as f32;
    assert!((residual - foot.distance(Vec3::new(0.6, 0.2, 0.0))).abs() < 1e-5);
}

#[test]
fn ground_ik_protects_a_planted_limb_from_an_ancestor_spring() {
    let mut world = two_meter_limb();
    let puppet = world
        .entities
        .iter_mut()
        .find(|e| e.id == "puppet")
        .unwrap();
    puppet.components.insert(
        "animation.spring".into(),
        json!({"chains":{"parent":{"root":"root","tip":"thigh.L","gravity":[0,0,6]}}}),
    );
    let mut r = runtime(world);
    run(&mut r, 8);
    assert_planted(&mut r);
    let saved = r.checkpoint().unwrap();
    let points =
        &saved.systems["animation.evaluate"]["players"]["puppet"]["rig"]["springs"]["parent"][0];
    assert_eq!(points[0], points[1], "yielding spring gained velocity");
}

#[test]
fn ground_ik_protects_a_planted_limb_from_an_ancestor_look_at() {
    let mut world = two_meter_limb();
    let puppet = world
        .entities
        .iter_mut()
        .find(|e| e.id == "puppet")
        .unwrap();
    puppet.components.insert(
        "animation.look_at".into(),
        json!({"chains":{"parent":{"bones":[{"bone":"root","weight":1.0}],
            "target":{"kind":"point","position":[0,1,1]},"smoothing":0.0
        }}}),
    );
    let mut r = runtime(world);
    run(&mut r, 1);
    assert_planted(&mut r);
    assert_eq!(rig(&r, "puppet")["look_at"]["parent"], json!([0.0, 0.0]));
}

#[test]
fn ground_ik_reloads_with_the_transferred_live_scale() {
    let mut world = ground_lab();
    *component(&mut world, "puppet", "animation.player") =
        json!({"asset":"puppet","clip":"contact","playing":false});
    world.resources.get_mut("animation.library").unwrap()["clips"] = json!({
        "contact":{"id":"contact","duration":1.0,"tracks":[
            {"bone":"root","property":"translation","times":[0],"values":[[0,0.2,0,0]]}
        ]}
    });
    *component(&mut world, "puppet", "animation.ground_ik") = json!({
        "hips":"root","floor_y":0.10,"smoothing":0.0,
        "contacts":[{"bone":"root","radius":0.0}]
    });
    let mut r = runtime(world.clone());
    let puppet = r.state().compiled.indices["puppet"];
    r.edit_state(puppet, |s, puppet| {
        s.transforms[puppet].as_mut().unwrap().scale[1] = 2.0
    });
    run(&mut r, 1);
    let before = ground_metrics(&r);
    assert!((before["min_clearance"].as_f64().unwrap() - 0.30).abs() < 1e-5);
    let pose = bone(&mut r, "puppet", "root");
    world
        .entities
        .iter_mut()
        .find(|e| e.id == "puppet")
        .unwrap()
        .label = Some("Reloaded puppet".into());
    r.reconcile(world, 2).unwrap();
    assert_eq!(ground_metrics(&r), before);
    assert_eq!(bone(&mut r, "puppet", "root"), pose);
}

#[test]
fn ground_ik_missing_bones_are_rejected_by_authoring() {
    let registry = &axiom_official::installed_registry().authoring;
    let world = ground_lab();
    let mut store = axiom_core::Store::memory_with(registry.clone(), world.clone()).unwrap();
    let rev = store.revision().unwrap();
    let mut invalid = world;
    let ground = component(&mut invalid, "puppet", "animation.ground_ik");
    ground["hips"] = json!("missing");
    let edits = vec![axiom_core::Edit::Core(axiom_core::CoreEdit::SetComponent {
        entity: "puppet".into(),
        component: "animation.ground_ik".into(),
        value: ground.clone(),
    })];
    let preview = store.execute(axiom_core::Request::Preview {
        expected_rev: Some(rev),
        edits: edits.clone(),
    });
    let apply = store.apply(Some(rev), edits);
    for (operation, result) in [("preview", preview), ("apply", apply)] {
        let error = format!("{:#}", result.expect_err(operation));
        assert!(
            error.contains("/entities/@puppet/components/animation.ground_ik")
                && error.contains("ground_ik hips")
                && error.contains("bone not found: missing"),
            "{error}"
        );
    }
    let verify = store.verify_world(rev, &invalid).unwrap();
    let warning = &verify["diagnostics"][0];
    assert_eq!(warning["severity"], "warning", "{verify}");
    assert_eq!(
        warning["path"], "/entities/@puppet/components/animation.ground_ik",
        "{verify}"
    );
    assert!(
        warning["message"]
            .as_str()
            .unwrap()
            .contains("bone not found: missing"),
        "{verify}"
    );
    assert_eq!(store.revision().unwrap(), rev);
}

#[test]
fn ground_ik_legacy_revision_opens_and_accepts_a_repair() {
    let mut world = ground_lab();
    world.capabilities.remove("save");
    let good_ground = component(&mut world, "puppet", "animation.ground_ik").clone();
    component(&mut world, "puppet", "animation.ground_ik")["hips"] = json!("missing");

    let database =
        std::env::temp_dir().join(format!("axiom-legacy-ground-{}.sqlite", std::process::id()));
    let mut legacy = axiom_core::Registry::core();
    axiom_animation::authoring::register(&mut legacy);
    drop(axiom_core::Store::open_with(&database, legacy, world.clone()).unwrap());

    let mut store = axiom_core::Store::open_with(
        &database,
        axiom_official::installed_registry().authoring,
        world,
    )
    .expect("open the stored revision with a missing hips bone");
    let (rev, stored) = store.current().unwrap();
    let mut running = runtime(stored);
    run(&mut running, 1);
    let ground = ground_metrics(&running);
    assert!(
        ground["fault"]
            .as_str()
            .unwrap()
            .contains("bone not found: missing"),
        "{ground}"
    );
    running.assert_valid().unwrap();

    store
        .apply(
            Some(rev),
            vec![axiom_core::Edit::Core(axiom_core::CoreEdit::SetComponent {
                entity: "puppet".into(),
                component: "animation.ground_ik".into(),
                value: good_ground,
            })],
        )
        .unwrap();
    let (new_rev, fixed) = store.current().unwrap();
    assert!(new_rev > rev);
    running.reconcile(fixed, new_rev).unwrap();
    run(&mut running, 30);
    let ground = ground_metrics(&running);
    assert!(ground["fault"].is_null(), "{ground}");
    assert_eq!(ground["active_chains"], 2);
    drop(store);
    std::fs::remove_file(database).unwrap();
}

#[test]
fn ground_ik_plants_both_feet_at_the_authored_raised_plane() {
    let mut world = ground_lab();
    component(&mut world, "puppet", "animation.ground_ik")["smoothing"] = json!(0.0);
    // A conflicting spring cannot pull a planted ankle off the floor.
    component(&mut world, "puppet", "animation.spring")["chains"]["leg"] =
        json!({"root":"thigh.R","gravity":[3,2,1]});
    world.entities.push(
        serde_json::from_value(json!({
            "id":"anchor","components":{"core.transform":{"position":[0,0,0]}}
        }))
        .unwrap(),
    );
    world.relations.push(
        serde_json::from_value(json!({"kind":"parent","source":"puppet","target":"anchor"}))
            .unwrap(),
    );
    let mut r = runtime(world);
    for entity_y in [0.65, 2.0] {
        r.set_position("anchor", [0.0, entity_y - 0.65, 0.0]);
        run(&mut r, 30);
        let floor_y = entity_y + 0.16;
        for id in ["foot.L", "foot.R"] {
            let foot = bone(&mut r, "puppet", id).0 + Vec3::Y * entity_y;
            assert!(
                (foot.y - (floor_y + 0.04)).abs() < 1e-4,
                "{id} at {foot} above floor Y={floor_y}"
            );
        }
        let ground = ground_metrics(&r);
        assert_eq!(ground["active_chains"], json!(2));
        assert!((ground["pelvis_shift"].as_f64().unwrap() - 0.10).abs() < 1e-5);
        assert!((ground["min_clearance"].as_f64().unwrap() + 0.10).abs() < 1e-5);
    }
}

#[test]
fn ground_ik_suppression_leaves_feet_unadjusted_until_cleared() {
    let mut w = ground_lab();
    component(&mut w, "puppet", "animation.ground_ik")["smoothing"] = json!(0.0);
    w.entity_mut("puppet")
        .unwrap()
        .components
        .remove("animation.spring");
    let mut no_ground = w.clone();
    no_ground
        .entity_mut("puppet")
        .unwrap()
        .components
        .remove("animation.ground_ik");
    let mut baseline = runtime(no_ground);
    let mut r = runtime(w);
    r.edit_state((), |s, ()| {
        s.set_control_suppressed("puppet", ControlFlags::GROUND_IK, true)
    })
    .unwrap();
    run(&mut r, 1);
    run(&mut baseline, 1);
    assert_eq!(ground_metrics(&r)["active_chains"], 0);
    for id in ["foot.L", "foot.R"] {
        assert!(
            bone(&mut r, "puppet", id)
                .0
                .distance(bone(&mut baseline, "puppet", id).0)
                < 1e-4
        );
    }
    r.edit_state((), |s, ()| {
        s.set_control_suppressed("puppet", ControlFlags::GROUND_IK, false)
    })
    .unwrap();
    run(&mut r, 1);
    assert_eq!(ground_metrics(&r)["active_chains"], 2);
    for id in ["foot.L", "foot.R"] {
        let foot = bone(&mut r, "puppet", id).0;
        assert!((foot.y - 0.20).abs() < 1e-4, "{id} at {foot}");
    }
}

#[test]
fn ground_ik_smoothing_survives_checkpoint_and_hot_reload_mid_shift() {
    let mut running = runtime(ground_lab());
    run(&mut running, 5);
    let metrics = ground_metrics(&running);
    let shift = metrics["pelvis_shift"].as_f64().unwrap();
    assert!(shift > 0.0 && shift < 0.09, "{metrics}");
    let pose = bone(&mut running, "puppet", "root");
    let saved = running.checkpoint().unwrap();
    let saved: axiom_runtime::checkpoint::Checkpoint =
        serde_json::from_slice(&serde_json::to_vec(&saved).unwrap()).unwrap();
    let mut restored = runtime(ground_lab());
    restored.restore_checkpoint(&saved).unwrap();
    assert_eq!(ground_metrics(&restored), metrics);
    assert_eq!(bone(&mut restored, "puppet", "root"), pose);
    assert_eq!(hash(&restored), hash(&running));

    let mut reloaded = runtime(ground_lab());
    reloaded.restore_checkpoint(&saved).unwrap();
    let mut edited = ground_lab();
    component(&mut edited, "stage/platform", "render.mesh")["parts"][0]["color"] =
        json!([0.2, 0.4, 0.6]);
    reloaded.reconcile(&edited, 2).unwrap();
    assert_eq!(ground_metrics(&reloaded), metrics);
    for _ in 0..30 {
        run(&mut restored, 1);
        run(&mut running, 1);
        run(&mut reloaded, 1);
        assert_eq!(hash(&restored), hash(&running));
        assert_eq!(ground_metrics(&reloaded), ground_metrics(&running));
    }
    component(&mut edited, "puppet", "animation.ground_ik")["smoothing"] = json!(0.25);
    reloaded.reconcile(edited, 3).unwrap();
    assert_eq!(ground_metrics(&reloaded)["pelvis_shift"], json!(0.0));

    let mut incomplete = saved;
    incomplete.systems.get_mut("animation.evaluate").unwrap()["players"]["puppet"]["rig"]
        .as_object_mut()
        .unwrap()
        .remove("ground_shift");
    let error = format!(
        "{:#}",
        restored.restore_checkpoint(&incomplete).unwrap_err()
    );
    assert!(error.contains("checkpoint ground_ik state"), "{error}");
}

#[test]
fn grounding_resolves_close_moving_aim_and_only_the_conflicting_spring_yields() {
    let mut world = ground_lab();
    component(&mut world, "puppet", "animation.spring")["chains"]["arm"] =
        json!({"root":"upper.L","gravity":[3,2,-4],"drag":0.0});
    let mut stiff_world = world.clone();
    component(&mut stiff_world, "puppet", "animation.spring")["chains"]["ponytail"]["enabled"] =
        json!(false);
    let mut stiff = runtime(stiff_world);
    let mut mixed = runtime(world);
    let mut max_spring_motion = 0.0f32;
    let mut previous_shift = 0.0;
    for step in 0..24 {
        let target = [0.34 + step as f32 * 0.003, 1.68, 0.18 - step as f32 * 0.004];
        for runtime in [&mut mixed, &mut stiff] {
            runtime.set_position("target", target);
            run(runtime, 1);
        }
        let shift = ground_metrics(&mixed)["pelvis_shift"].as_f64().unwrap();
        assert!(shift > previous_shift);
        previous_shift = shift;
        let root = bone(&mut mixed, "puppet", "upper.L").0;
        let middle = bone(&mut mixed, "puppet", "fore.L").0;
        let end = bone(&mut mixed, "puppet", "hand.L").0;
        let goal = Vec3::from_array(target) - Vec3::Y * 0.65;
        assert!(root.distance(goal) < 0.4);
        let direction = (goal - root).normalize();
        assert!((middle - root).distance(direction * 0.24) < 1e-4);
        assert!((end - middle).distance(direction * 0.23) < 1e-4);
        let sprung = bone(&mut mixed, "puppet", "hair.5").0;
        let animated = bone(&mut stiff, "puppet", "hair.5").0;
        max_spring_motion = max_spring_motion.max(sprung.distance(animated));
    }
    assert!(
        max_spring_motion > 0.01,
        "spring displacement {max_spring_motion}"
    );
    let saved = mixed.checkpoint().unwrap();
    let springs = &saved.systems["animation.evaluate"]["players"]["puppet"]["rig"]["springs"];
    for points in springs["arm"].as_array().unwrap() {
        assert_eq!(points[0], points[1], "conflicting spring gained velocity");
    }
    assert!(springs["ponytail"]
        .as_array()
        .unwrap()
        .iter()
        .any(|p| p[0] != p[1]));
}

#[test]
fn grounding_aim_reapplies_the_authored_weight_once() {
    let mut poses = [Quat::IDENTITY; 3];
    for (slot, weight) in poses.iter_mut().zip([0.0, 0.4, 1.0]) {
        let mut world = ground_lab();
        component(&mut world, "puppet", "animation.player")["ik"]["arm"]["weight"] = json!(weight);
        let mut r = runtime(world);
        run(&mut r, 12);
        *slot = bone(&mut r, "puppet", "upper.L").1;
    }
    let expected = poses[0].slerp(poses[2], 0.4);
    assert!(poses[0].dot(poses[2]).abs() < 0.95);
    assert!(expected.dot(poses[1]).abs() > 1.0 - 1e-6);
}

#[test]
fn ground_ik_validates_budgets_and_reports_skeleton_faults() {
    let limits = axiom_animation::rig::MAX_GROUND_CONTACTS;
    let chains = axiom_animation::rig::MAX_GROUND_CHAINS;
    let oversized_chains = (0..=chains)
        .map(|i| {
            (
                format!("leg-{i}"),
                json!({"root":"thigh.L","middle":"shin.L","end":"foot.L"}),
            )
        })
        .collect::<serde_json::Map<_, _>>();
    for (field, value, message) in [
        (
            "contacts",
            json!(vec![json!({"bone":"foot.L"}); limits + 1]),
            "at most 16 contacts",
        ),
        ("chains", json!(oversized_chains), "at most 8 chains"),
    ] {
        let mut world = ground_lab();
        component(&mut world, "puppet", "animation.ground_ik")[field] = value;
        let Err(error) = WorldRuntime::new(world, 1, axiom_official::installed_registry()) else {
            panic!("invalid ground_ik {field} accepted");
        };
        let error = format!("{error:#}");
        assert!(
            error.contains("animation.ground_ik") && error.contains(message),
            "{error}"
        );
    }
    for (field, value, message) in [
        ("hips", json!("unknown"), "bone not found: unknown"),
        (
            "chains",
            json!({"broken":{"root":"thigh.L","middle":"shin.R","end":"foot.L"}}),
            "invalid bone hierarchy",
        ),
    ] {
        let mut world = ground_lab();
        component(&mut world, "puppet", "animation.ground_ik")[field] = value;
        let mut r = runtime(world);
        run(&mut r, 1);
        let ground = ground_metrics(&r);
        let error = ground["fault"].as_str().expect("ground_ik fault");
        assert!(
            error.contains("animation.ground_ik") && error.contains(message),
            "{error}"
        );
        r.assert_valid().unwrap();
    }
}

// ---- animation.attachment ----

/// The lab with a cup (its own scale) that waits, and a straw that hangs on the cup. The straw
/// comes first, so that the order of the entities is not the order of placing them.
fn table() -> World {
    let mut w = savable();
    for (id, scale, attach) in [
        (
            "a-straw",
            1.0,
            json!({"to": {"entity": "cup", "position": [0, 1, 0]}}),
        ),
        ("cup", 0.1, json!({})),
    ] {
        let mut e = axiom_core::Entity::new(id);
        let place = json!({"position": [2, 0, 1], "scale": [scale, scale, scale]});
        e.components.insert("core.transform".into(), place);
        e.components.insert("animation.attachment".into(), attach);
        w.entities.insert(0, e);
    }
    w.entities.sort_by_key(|e| e.id != "a-straw");
    w
}

/// Holds the cup in A's left hand from the start.
fn held() -> World {
    let mut w = table();
    *component(&mut w, "cup", "animation.attachment") = json!({"to": {
        "entity": "puppet/a", "bone": "hand.L", "position": [0, 0.1, 0.02], "rotation": [0, 1, 0, 0],
    }});
    w
}

fn placed(r: &WorldRuntime, id: &str) -> axiom_core::Transform {
    let slot = r.state().compiled.indices[id];
    r.state().transforms[slot].clone().unwrap()
}

/// How far the cup is from where `on` puts it, and the straw from the top of the cup.
fn apart(r: &mut WorldRuntime, w: &World, on: &str, offset: Vec3) -> (f32, f32) {
    let (at, turn) = bone(r, on, "hand.L");
    let hand = model(w, on) * Mat4::from_rotation_translation(turn, at);
    let cup = placed(r, "cup");
    let straw = placed(r, "a-straw");
    let top = cup.matrix().transform_point3(Vec3::Y);
    (
        hand.transform_point3(offset).distance(cup.position.into()),
        top.distance(straw.position.into()),
    )
}

#[test]
fn what_hangs_on_a_bone_is_there_in_the_same_step() {
    let w = held();
    let mut r = runtime(w.clone());
    let offset = Vec3::new(0.0, 0.1, 0.02);
    let start = placed(&r, "cup").position;
    let mut path = 0.0f32;
    for _ in 0..40 {
        // From the very first picture on, and while the body sways.
        let (cup, straw) = apart(&mut r, &w, "puppet/a", offset);
        assert!(cup < 1e-4 && straw < 1e-4, "{cup} m, {straw} m apart");
        run(&mut r, 3);
        path = path.max(Vec3::from(placed(&r, "cup").position).distance(start.into()));
    }
    assert!(path > 0.01, "the hand moved only {path} m");
    let (_, hand) = bone(&mut r, "puppet/a", "hand.L");
    let turn = hand * Quat::from_rotation_y(std::f32::consts::PI);
    let cup = placed(&r, "cup");
    let off = turn.angle_between(Quat::from_array(cup.rotation));
    assert!(off < 1e-3, "{off} rad off");
    assert_eq!(cup.scale, [0.1; 3], "it keeps its own size");
    // Nothing to follow: it stays where it is.
    r.edit_state((), |s, ()| {
        let slot = s.compiled.indices["puppet/a"];
        s.compiled.enabled[slot] = false;
    });
    run(&mut r, 30);
    assert_eq!(placed(&r, "cup").position, cup.position);
}

#[test]
fn the_game_hands_things_over_and_lets_go() {
    let w = table();
    let mut r = runtime(w.clone());
    run(&mut r, 20);
    assert_eq!(placed(&r, "cup").position, [2.0, 0.0, 1.0], "it waits");
    let take = |by: &str| json!({"entity": "cup", "to": {"entity": by, "bone": "hand.L"}});
    // At once, not after the next step.
    call(&mut r, "attach", take("puppet/a")).unwrap();
    assert!(apart(&mut r, &w, "puppet/a", Vec3::ZERO).0 < 1e-4);
    run(&mut r, 20);
    call(&mut r, "attach", take("puppet/b")).unwrap();
    run(&mut r, 20);
    assert!(apart(&mut r, &w, "puppet/b", Vec3::ZERO).0 < 1e-4);
    let metrics = r.observation().metrics["animation"]["attached"].clone();
    assert_eq!(
        metrics["cup"],
        json!({"entity": "puppet/b", "bone": "hand.L"})
    );
    // What cannot be changes nothing.
    let before = hash(&r);
    for (args, why) in [
        (json!({"entity": "cup"}), "to is required"),
        (json!({"entity": "stage/floor", "to": null}), "no component"),
        (
            json!({"entity": "cup", "to": {"entity": "ghost"}}),
            "not in the content",
        ),
        (
            json!({"entity": "cup", "to": {"entity": "cup"}}),
            "each other",
        ),
        (
            json!({"entity": "cup", "to": {"entity": "a-straw"}}),
            "each other",
        ),
        (
            json!({"entity": "cup", "to": {"entity": "stage/floor", "bone": "x"}}),
            "no animation.player",
        ),
        (
            json!({"entity": "cup", "to": {"entity": "puppet/a", "bone": "x"}}),
            "bone not found",
        ),
    ] {
        let e = call(&mut r, "attach", args).unwrap_err();
        assert!(e.contains(why), "{why}: {e}");
    }
    assert_eq!(hash(&r), before);
    // A checkpoint knows who holds it, not only where it was.
    let saved = r.checkpoint().unwrap();
    let mut again = runtime(w.clone());
    again.restore_checkpoint(&saved).unwrap();
    assert_eq!(hash(&again), hash(&r));
    run(&mut again, 25);
    run(&mut r, 25);
    assert_eq!(hash(&again), hash(&r));
    assert!(apart(&mut again, &w, "puppet/b", Vec3::ZERO).0 < 1e-4);
    // An edit elsewhere keeps it in the hand; an edit of the component decides anew.
    let mut other = w.clone();
    component(&mut other, "stage/floor", "render.mesh")["parts"][0]["color"] = json!([1, 0, 0]);
    r.reconcile(other, 2).unwrap();
    run(&mut r, 5);
    assert!(apart(&mut r, &w, "puppet/b", Vec3::ZERO).0 < 1e-4);
    let metrics = r.observation().metrics["animation"]["attached"].clone();
    assert_eq!(metrics["cup"]["entity"], "puppet/b");
    r.reconcile(held(), 3).unwrap();
    assert!(apart(&mut r, &w, "puppet/a", Vec3::new(0.0, 0.1, 0.02)).0 < 1e-4);
    call(&mut r, "attach", json!({"entity": "cup", "to": null})).unwrap();
    let at = placed(&r, "cup");
    run(&mut r, 30);
    assert_eq!(placed(&r, "cup"), at, "let go, it stays");
}

#[test]
fn an_attachment_that_cannot_work_is_refused() {
    let build = |edit: &dyn Fn(&mut World)| {
        let mut w = held();
        edit(&mut w);
        match WorldRuntime::new(w, 1, axiom_official::installed_registry()) {
            Ok(_) => String::new(),
            Err(e) => format!("{e:#}"),
        }
    };
    assert_eq!(build(&|_| {}), "");
    let to = |w: &mut World, id: &str, to: Value| {
        *component(w, id, "animation.attachment") = json!({ "to": to });
    };
    let child_of_the_cup = |w: &mut World| {
        w.relations.push(axiom_core::Relation {
            kind: "parent".into(),
            source: "stage/backdrop".into(),
            target: "cup".into(),
        });
    };
    assert_eq!(build(&child_of_the_cup), "", "things can hang below it");
    for (why, e) in [
        (
            "does not exist",
            build(&|w| to(w, "cup", json!({"entity": "ghost"}))),
        ),
        (
            "bone not found",
            build(&|w| to(w, "cup", json!({"entity": "puppet/a", "bone": "x"}))),
        ),
        (
            "no animation.player",
            build(&|w| to(w, "cup", json!({"entity": "camera/main", "bone": "x"}))),
        ),
        (
            "each other",
            build(&|w| to(w, "cup", json!({"entity": "a-straw"}))),
        ),
        (
            "each other",
            build(&|w| {
                child_of_the_cup(w);
                to(w, "cup", json!({"entity": "stage/backdrop"}));
            }),
        ),
        (
            "already follows",
            build(&|w| {
                w.relations.push(axiom_core::Relation {
                    kind: "parent".into(),
                    source: "cup".into(),
                    target: "stage/floor".into(),
                });
            }),
        ),
        (
            "requires core.transform",
            build(&|w| {
                w_entity(w, "cup").components.remove("core.transform");
            }),
        ),
        (
            "animation.attachment",
            build(&|w| {
                w.capabilities.insert("camera".into(), 1);
                w.systems.push("camera.rig".into());
                let follow = json!({"target": "puppet/a"});
                w_entity(w, "camera/main")
                    .components
                    .insert("camera.follow".into(), follow);
                let attach = json!({"to": {"entity": "puppet/a"}});
                w_entity(w, "camera/main")
                    .components
                    .insert("animation.attachment".into(), attach);
            }),
        ),
    ] {
        assert!(e.contains(why), "{why}: {e}");
    }
}

// ---- animation.ik weight ramps ----

fn hand_weight(r: &WorldRuntime) -> f64 {
    let players = &r.observation().metrics["animation"]["players"];
    players["puppet/b"]["ik"]["hand"]["applied_weight"]
        .as_f64()
        .unwrap()
}

#[test]
fn the_hand_lets_go_and_takes_hold_over_a_time() {
    let mut r = runtime(savable());
    run(&mut r, 10);
    let ik = |v: Value| {
        let mut args = json!({"entity": "puppet/b", "id": "hand"});
        args.as_object_mut()
            .unwrap()
            .extend(v.as_object().unwrap().clone());
        args
    };
    call(&mut r, "ik", ik(json!({"weight": 0, "ramp_seconds": 0.5}))).unwrap();
    assert_eq!(hand_weight(&r), 1.0, "nothing jumps");
    run(&mut r, 30);
    assert!((hand_weight(&r) - 0.5).abs() < 1e-3, "{}", hand_weight(&r));
    // Half way, over a checkpoint.
    let saved = r.checkpoint().unwrap();
    let mut again = runtime(savable());
    again.restore_checkpoint(&saved).unwrap();
    for r in [&mut r, &mut again] {
        run(r, 15);
        assert!((hand_weight(r) - 0.25).abs() < 1e-3, "{}", hand_weight(r));
    }
    assert_eq!(hash(&again), hash(&r));
    run(&mut r, 15);
    assert_eq!(hand_weight(&r), 0.0);
    // A new weight takes over from where the old one had got to.
    call(&mut r, "ik", ik(json!({"weight": 1, "ramp_seconds": 1}))).unwrap();
    run(&mut r, 60);
    call(&mut r, "ik", ik(json!({"weight": 0.2}))).unwrap();
    run(&mut r, 90);
    assert!((hand_weight(&r) - 0.2).abs() < 1e-6, "{}", hand_weight(&r));
    // Only the weight changed: the hand still follows the other one's.
    let socket = &rig(&r, "puppet/b")["sockets"]["hand"];
    assert!(socket.is_array(), "{socket}");
    for (args, why) in [
        (json!({}), "nothing to change"),
        (json!({"ramp_seconds": 1}), "nothing to change"),
        (
            json!({"pole": [0, 1, 0], "ramp_seconds": 1}),
            "needs the weight",
        ),
        (json!({"weight": 1, "ramp_seconds": 61}), "0..60"),
        (
            json!({"target": [0, 0, 0], "socket": {"entity": "puppet/a"}}),
            "either",
        ),
    ] {
        let e = call(&mut r, "ik", ik(args)).unwrap_err();
        assert!(e.contains(why), "{why}: {e}");
    }
}

// ---- animation.grounding ----

#[test]
fn the_game_switches_grounding() {
    let world = || {
        let mut w = ground_lab();
        w.capabilities.insert("save".into(), 1);
        w
    };
    let mut r = runtime(world());
    run(&mut r, 120);
    let planted = ground_metrics(&r);
    assert!(
        planted["pelvis_shift"].as_f64().unwrap().abs() > 1e-3,
        "{planted}"
    );
    let set = |on: bool| json!({"entity": "puppet", "enabled": on});
    call(&mut r, "grounding", set(false)).unwrap();
    run(&mut r, 10);
    let off = ground_metrics(&r);
    assert_eq!(
        (&off["pelvis_shift"], &off["enabled"]),
        (&json!(0.0), &json!(false))
    );
    let saved = r.checkpoint().unwrap();
    let mut again = runtime(world());
    again.restore_checkpoint(&saved).unwrap();
    run(&mut again, 10);
    assert_eq!(ground_metrics(&again)["enabled"], json!(false));
    r.reconcile(world(), 2).unwrap();
    run(&mut r, 10);
    assert_eq!(ground_metrics(&r)["enabled"], json!(false), "over a reload");
    call(&mut r, "grounding", set(true)).unwrap();
    run(&mut r, 240);
    let on = ground_metrics(&r);
    assert!(on.get("enabled").is_none(), "as the content says: {on}");
    assert!(on["pelvis_shift"].as_f64().unwrap().abs() > 1e-3, "{on}");
    let mut lab = runtime(lab());
    let e = call(
        &mut lab,
        "grounding",
        json!({"entity": "puppet/a", "enabled": true}),
    );
    assert!(e.unwrap_err().contains("no working animation.ground_ik"));
}

// ---- spring colliders of other entities ----

#[test]
fn hair_lands_on_other_characters_and_on_the_floor() {
    // B's ponytail hangs freely; then something of another entity stands where it hangs.
    let world = |collider: Value| {
        let mut w = lab();
        for id in ["puppet/a", "puppet/b"] {
            component(&mut w, id, "animation.player")["clip"] = Value::Null;
        }
        let spring = component(&mut w, "puppet/b", "animation.spring");
        spring["colliders"] = json!({});
        if !collider.is_null() {
            spring["colliders"]["other"] = collider;
        }
        w
    };
    let tip = |w: World| {
        let mut r = runtime(w.clone());
        run(&mut r, 240);
        let tip = vec3(&rig(&r, "puppet/b")["spring"]["ponytail"]);
        let (head, _) = bone(&mut r, "puppet/a", "head");
        (tip, model(&w, "puppet/a").transform_point3(head))
    };
    let (free, head) = tip(world(Value::Null));
    // A big ball around the other one's head reaches the hair.
    let radius = free.distance(head) + 0.05;
    let ball = json!({"entity": "puppet/a", "bone": "head", "radius": radius});
    let (pushed, _) = tip(world(ball.clone()));
    assert!(
        pushed.distance(head) > radius - 0.01,
        "{} < {radius}",
        pushed.distance(head)
    );
    // A plane a little above where the tip hangs, on an entity without bones.
    let mut w = world(json!({"entity": "stage/floor", "offset": [0, 0, 0], "normal": [0, 1, 0]}));
    let height = free.y + 0.04;
    *component(&mut w, "stage/floor", "core.transform") =
        json!({"position": [0, height, 0], "scale": [6, 0.1, 5]});
    let (lifted, _) = tip(w.clone());
    assert!(lifted.y > height, "{} is below {height}", lifted.y);
    // Facing down it is on the other side of the hair and lets it be.
    component(&mut w, "puppet/b", "animation.spring")["colliders"]["other"]["normal"] =
        json!([0, -1, 0]);
    component(&mut w, "stage/floor", "core.transform")["position"][1] = json!(free.y + 1.0);
    assert!(tip(w.clone()).0.distance(free) < 1e-3);
    // One that is not there does not push (nor does B look at it, which moves the hair too).
    let alone = |collider: Value| {
        let mut w = world(collider);
        w.scenes = serde_json::from_value(json!([
            {"id": "off", "active": false, "entities": ["puppet/a"]}
        ]))
        .unwrap();
        let mut r = runtime(w);
        run(&mut r, 240);
        vec3(&rig(&r, "puppet/b")["spring"]["ponytail"])
    };
    let (without, with) = (alone(Value::Null), alone(ball));
    assert!(with.distance(without) < 1e-4, "{with} {without}");
    let refused = |collider: Value| match WorldRuntime::new(
        world(collider),
        1,
        axiom_official::installed_registry(),
    ) {
        Ok(_) => String::new(),
        Err(e) => format!("{e:#}"),
    };
    for (collider, why) in [
        (json!({"entity": "ghost"}), "does not exist"),
        (json!({"entity": "puppet/b", "bone": "head"}), "of its own"),
        (json!({"entity": "puppet/a", "bone": "x"}), "bone not found"),
        (
            json!({"entity": "stage/floor", "bone": "x"}),
            "no animation.player",
        ),
        (json!({"bone": "head", "normal": [0, 0, 0]}), "normal"),
        (
            json!({"bone": "head", "normal": [0, 1, 0], "tail": [0, 1, 0]}),
            "no tail",
        ),
        (json!({"radius": 1}), "bone required"),
    ] {
        let e = refused(collider);
        assert!(e.contains(why), "{why}: {e}");
    }
}
