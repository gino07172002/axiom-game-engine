//! `character.controller`: walls, steps, slopes, edges, doors, lifts, views, saves, reloads and
//! allocation-free steady steps.
use axiom_core::{gameplay::RuntimeCommand, World};
use axiom_official::installed_registry;
use axiom_runtime::{world::FIXED_DT, ActionMap, WorldRuntime};
use glam::{Quat, Vec3};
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

fn world(entities: Vec<Value>) -> World {
    serde_json::from_value(json!({
        "schema_version":2,"id":"walk","title":"Walk",
        "capabilities":{"core":1,"render":1,"camera":1,"physics":1,"character":1,"tween":1,"save":1},
        "systems":["character.move","tween.animate"],
        "entities":entities,
        "resources":{"input.bindings":{
            "axes":{"walk":{"positive":"KeyW","negative":"KeyS"},"side":{"positive":"KeyD","negative":"KeyA"},
                "turn":{"positive":"KeyQ","negative":"KeyE"},"tilt":{"positive":"KeyR","negative":"KeyF"}},
            "buttons":{"run":"ShiftLeft","duck":"KeyC","jump":"Space"}}}
    }))
    .unwrap()
}

/// Somebody at `at` who faces +Z.
fn walker(at: [f32; 3], more: Value) -> Value {
    let mut c = json!({"response":0.0,"input":{"forward":"walk","right":"side","yaw":"turn","pitch":"tilt","run":"run","crouch":"duck","jump":"jump"}});
    axiom_core::merge_json(&mut c, &more);
    json!({"id":"me","components":{"core.transform":{"position":at},"character.controller":c}})
}

fn solid(id: &str, center: [f32; 3], half: [f32; 3]) -> Value {
    json!({"id":id,"components":{"core.transform":{"position":center},
        "physics.collider":{"shape":{"shape":"box","half_extents":half}}}})
}

fn floor() -> Value {
    solid("floor", [0.0, -0.5, 0.0], [100.0, 0.5, 100.0])
}

/// `entity` moved by a tween after half a second.
fn moving(mut entity: Value, seconds: f32, from: [f32; 3], to: [f32; 3]) -> Value {
    entity["components"]["tween.clips"] = json!({"clips":{"go":{"autoplay":true,"tracks":[
        {"property":"core.transform/position","keys":[{"t":0,"v":from},{"t":0.5,"v":from},{"t":0.5+seconds,"v":to}]}]}}});
    entity
}

fn runtime(w: World) -> WorldRuntime {
    WorldRuntime::new(w, 1, installed_registry()).unwrap()
}

fn go(r: &mut WorldRuntime, seconds: f32, input: &[(&str, f32)]) {
    let input = ActionMap(input.iter().map(|(k, v)| ((*k).to_owned(), *v)).collect());
    for _ in 0..(seconds / FIXED_DT).round() as usize {
        r.step(&input);
    }
}

fn at(r: &WorldRuntime, id: &str) -> Vec3 {
    let slot = r.state().compiled.indices[id];
    Vec3::from_array(r.state().transforms[slot].as_ref().unwrap().position)
}

fn call(r: &mut WorldRuntime, action: &str, args: Value) -> anyhow::Result<Value> {
    let call = RuntimeCommand::Call {
        capability: "character".into(),
        action: action.into(),
        args,
    };
    r.command(&call).map(|v| v["result"].clone())
}

fn me(r: &mut WorldRuntime) -> Value {
    call(r, "inspect", json!({"id":"me"})).unwrap()
}

const AHEAD: &[(&str, f32)] = &[("walk", 1.0)];

#[test]
fn walls_stop_and_let_slide_along() {
    let entities = vec![
        floor(),
        walker([0.0, 0.0, 0.0], json!({})),
        // A long wall across, nearest side at z = 2.
        solid("wall", [0.0, 1.5, 2.5], [100.0, 1.5, 0.5]),
        solid("side", [-6.0, 1.5, 0.0], [0.5, 1.5, 100.0]),
    ];
    let mut r = runtime(world(entities));
    go(&mut r, 2.0, AHEAD);
    let p = at(&r, "me");
    assert!((p.z - (2.0 - 0.25 - 0.015)).abs() < 4e-3, "{p}");
    assert!(p.x.abs() < 1e-3 && p.y.abs() < 1e-3, "{p}");
    assert_eq!(me(&mut r)["walls"], 1);
    // Half into the wall, half to the right (-X): the wall takes only the part into it.
    go(&mut r, 1.0, &[("walk", 1.0), ("side", 1.0)]);
    let q = at(&r, "me");
    assert!((q.z - p.z).abs() < 4e-3, "{q}");
    let slid = 2.3 / 2.0_f32.sqrt();
    assert!((p.x - q.x - slid).abs() < 0.02, "{} of {slid}", p.x - q.x);
    // Into the corner, and out of it again.
    go(&mut r, 4.0, &[("walk", 1.0), ("side", 1.0)]);
    let corner = at(&r, "me");
    assert!(
        (corner.x - (-5.5 + 0.265)).abs() < 4e-3 && (corner.z - p.z).abs() < 4e-3,
        "{corner}"
    );
    go(&mut r, 0.5, &[("walk", 1.0), ("side", 1.0)]);
    assert!(at(&r, "me").distance(corner) < 2e-3);
    go(&mut r, 0.5, &[("walk", -1.0)]);
    assert!(at(&r, "me").z < corner.z - 1.1);
}

#[test]
fn nobody_drifts_on_a_large_floor_or_along_a_long_wall() {
    for (k, half) in [20.0, 60.0, 100.0, 400.0].into_iter().enumerate() {
        let ground = solid("floor", [14.0, -0.5, 16.0], [half, 0.5, half]);
        let from = [3.7 + 1.37 * k as f32, 0.0, 2.1 + 0.83 * k as f32];
        let mut r = runtime(world(vec![ground, walker(from, json!({}))]));
        let yaw: f32 = [0.0, 33.0, 146.0, 270.0][k];
        call(
            &mut r,
            "place",
            json!({"id":"me","position":from,"yaw":yaw}),
        )
        .unwrap();
        // The smallest floor ends sooner.
        let seconds = if half < 30.0 { 5.0 } else { 10.0 };
        go(&mut r, seconds, AHEAD);
        let way = at(&r, "me") - Vec3::from_array(from);
        let ahead = Quat::from_rotation_y(yaw.to_radians()) * Vec3::Z;
        let on = way.dot(ahead);
        let aside = (way - ahead * on).length();
        assert!(
            aside < 0.01 && (on - 2.3 * seconds).abs() < 0.03,
            "{half} m: {on} on, {aside} aside"
        );
    }
    // Pressed against a wall of 200 m, along all of it.
    let wall = solid("wall", [0.6, 1.0, 0.0], [0.1, 1.0, 100.0]);
    let mut r = runtime(world(vec![
        floor(),
        wall,
        walker([0.0, 0.0, -20.0], json!({})),
    ]));
    go(&mut r, 10.0, &[("walk", 1.0), ("side", -0.2)]);
    let p = at(&r, "me");
    assert!((p.x - (0.5 - 0.265)).abs() < 5e-3, "{p}");
    let speed = 2.3 / 1.04_f32.sqrt();
    assert!((p.z + 20.0 - 10.0 * speed).abs() < 0.05, "{p}");
    // Into walls that stand askew: only the part of the way that goes into them is lost.
    for degrees in [17.0_f32, 33.0, 52.0, 71.0] {
        let turned = Quat::from_rotation_y(degrees.to_radians());
        let mut wall = solid("wall", (turned * Vec3::X * 0.6).into(), [0.1, 1.0, 50.0]);
        wall["components"]["core.transform"]["rotation"] = json!(turned.to_array());
        let mut r = runtime(world(vec![floor(), wall, walker([0.0; 3], json!({}))]));
        go(&mut r, 1.0, &[("side", -1.0)]);
        let from = at(&r, "me");
        go(&mut r, 4.0, &[("side", -1.0)]);
        let way = at(&r, "me") - from;
        let along = turned * Vec3::Z;
        let speed = 2.3 * along.dot(Vec3::X);
        assert!(
            (way.dot(along) - 4.0 * speed).abs() < 0.05,
            "{degrees}: {way} at {speed}"
        );
    }
}

fn stairs(rise: f32) -> Vec<Value> {
    (0..8)
        .map(|i| {
            let half = rise * (i + 1) as f32 / 2.0;
            let id = format!("step{i}");
            solid(&id, [0.0, half, 1.5 + 0.3 * i as f32], [1.0, half, 0.15])
        })
        .collect()
}

#[test]
fn stairs_are_walked_up_and_down_and_a_table_is_not() {
    let mut entities = vec![floor(), walker([0.0; 3], json!({"camera":"eyes"})), eyes()];
    entities.extend(stairs(0.17));
    entities.push(solid("landing", [0.0, 0.68, 6.75], [1.0, 0.68, 3.0]));
    let mut r = runtime(world(entities));
    let mut before = at(&r, "eyes").y;
    let mut most = 0.0_f32;
    go(&mut r, 0.1, &[]);
    for _ in 0..240 {
        go(&mut r, FIXED_DT, AHEAD);
        let y = at(&r, "eyes").y;
        if before > 1.0 {
            most = most.max((y - before).abs());
        }
        before = y;
    }
    let up = at(&r, "me");
    assert!(
        (up.y - 1.36).abs() < 2e-3 && (up.z - 4.6).abs() < 0.03,
        "{up}"
    );
    // The view goes up evenly, not by whole steps.
    assert!(most < 0.05, "{most}");
    go(&mut r, 2.0, &[("walk", -1.0)]);
    let down = at(&r, "me");
    assert!(down.y.abs() < 2e-3 && down.z.abs() < 0.03, "{down}");
    assert_eq!(me(&mut r)["grounded"], true);
    // Higher than a step.
    let table = solid("table", [0.0, 0.2, 2.0], [1.0, 0.2, 0.5]);
    let mut r = runtime(world(vec![floor(), table, walker([0.0; 3], json!({}))]));
    go(&mut r, 2.0, AHEAD);
    let p = at(&r, "me");
    assert!(p.y.abs() < 1e-3 && p.z < 1.5, "{p}");
}

fn ramp(degrees: f32) -> Value {
    let turn = Quat::from_rotation_x(-degrees.to_radians());
    // The upper side passes through the ground at z = 1.
    let middle = Vec3::Z + turn * Vec3::new(0.0, -0.1, 4.0);
    let mut ramp = solid("ramp", middle.to_array(), [2.0, 0.1, 4.0]);
    ramp["components"]["core.transform"]["rotation"] = json!(turn.to_array());
    ramp
}

#[test]
fn slopes_up_to_the_limit_are_walked_and_steeper_ones_slid_down() {
    let mut r = runtime(world(vec![
        floor(),
        ramp(30.0),
        walker([0.0; 3], json!({})),
    ]));
    go(&mut r, 2.0, AHEAD);
    let p = at(&r, "me");
    let up = (p.z - 1.0) * 30.0_f32.to_radians().tan();
    // As fast as on the flat, and the view does not lag behind.
    assert!(
        (p.z - 4.6).abs() < 0.03 && (p.y - up).abs() < 5e-3,
        "{p} {up}"
    );
    go(&mut r, 1.0, &[("walk", -1.0)]);
    let p = at(&r, "me");
    let up = (p.z - 1.0) * 30.0_f32.to_radians().tan();
    assert!(
        (p.y - up).abs() < 5e-3 && me(&mut r)["grounded"] == true,
        "{p} {up}"
    );
    // Standing still on it is standing still.
    go(&mut r, 1.0, &[]);
    assert!(at(&r, "me").distance(p) < 1e-3);

    let mut r = runtime(world(vec![
        floor(),
        ramp(55.0),
        walker([0.0; 3], json!({})),
    ]));
    go(&mut r, 2.0, AHEAD);
    let p = at(&r, "me");
    assert!(p.y < 0.1 && p.z < 1.1, "{p}");
    // Nor out of a fall: the ramp is 1.43 m high here, 1.65 m where the round foot touches it.
    call(
        &mut r,
        "place",
        json!({"id":"me","position":[0.0, 1.8, 2.0],"yaw":0}),
    )
    .unwrap();
    for _ in 0..120 {
        go(&mut r, FIXED_DT, AHEAD);
        assert!(at(&r, "me").y < 1.81, "{}", at(&r, "me"));
    }
    // Put onto it, it comes down.
    call(
        &mut r,
        "place",
        json!({"id":"me","position":[0.0, 4.4, 4.0]}),
    )
    .unwrap();
    go(&mut r, 0.3, &[]);
    let high = at(&r, "me").y;
    go(&mut r, 6.0, &[]);
    let p = at(&r, "me");
    assert!(high > 3.0 && p.y < 0.05 && p.z < 1.2, "{high} {p}");
}

#[test]
fn a_gap_is_stepped_over_an_edge_is_fallen_from() {
    let boards = vec![
        solid("a", [0.0, 0.9, 0.0], [1.0, 0.1, 1.0]),
        // 2 cm between the boards.
        solid("b", [0.0, 0.9, 2.02], [1.0, 0.1, 1.0]),
        floor(),
        walker([0.0, 1.0, 0.0], json!({})),
    ];
    let mut r = runtime(world(boards));
    for _ in 0..120 {
        go(&mut r, FIXED_DT, AHEAD);
        assert!((at(&r, "me").y - 1.0).abs() < 1e-4);
    }
    go(&mut r, 1.5, AHEAD);
    let p = at(&r, "me");
    assert!(p.y.abs() < 1e-3 && me(&mut r)["grounded"] == true, "{p}");
}

#[test]
fn the_edge_itself_is_as_level_as_the_top() {
    let box_ = solid("a", [0.0, 0.5, 0.0], [1.0, 0.5, 1.0]);
    let mut r = runtime(world(vec![
        box_,
        floor(),
        walker([1.0, 1.0, 0.0], json!({})),
    ]));
    for _ in 0..60 {
        go(&mut r, FIXED_DT, &[]);
        let p = at(&r, "me");
        assert!(p.distance(Vec3::new(1.0, 1.0, 0.0)) < 1e-3, "{p}");
        assert_eq!(me(&mut r)["grounded"], true);
    }
}

#[test]
fn nobody_hangs_on_the_edge_of_something() {
    // Beside a table the round body would still touch it, not the foot.
    for beside in [0.18, 0.22, 0.26] {
        let table = solid("table", [0.0, 0.5, 0.0], [1.0, 0.5, 1.0]);
        let from = [0.3, 1.0, 1.0 + beside];
        let mut r = runtime(world(vec![floor(), table, walker(from, json!({}))]));
        go(&mut r, 2.0, &[]);
        let p = at(&r, "me");
        assert!(p.y.abs() < 1e-3 && p.z < 1.3, "{beside}: {p}");
        assert_eq!(me(&mut r)["grounded"], true);
    }
}

#[test]
fn a_jump_goes_as_high_as_it_should_and_a_ceiling_ends_it() {
    let jump = json!({"jump_speed":4.0,"gravity":10.0});
    let highest = |r: &mut WorldRuntime| {
        go(r, 0.1, &[]);
        let mut top = 0.0_f32;
        for _ in 0..120 {
            // Held the whole time: one jump.
            go(r, FIXED_DT, &[("jump", 1.0)]);
            top = top.max(at(r, "me").y);
        }
        top
    };
    let mut r = runtime(world(vec![floor(), walker([0.0; 3], jump.clone())]));
    let top = highest(&mut r);
    assert!((top - 0.8).abs() < 0.03, "{top}");
    assert!(at(&r, "me").y.abs() < 1e-4);
    let ceiling = solid("ceiling", [0.0, 2.5, 0.0], [3.0, 0.5, 3.0]);
    let mut r = runtime(world(vec![floor(), ceiling, walker([0.0; 3], jump)]));
    let top = highest(&mut r);
    assert!((top - 0.285).abs() < 3e-3, "{top}");
}

#[test]
fn under_a_table_one_stays_crouched() {
    let table = solid("table", [0.0, 1.45, 2.0], [2.0, 0.05, 1.0]);
    let mut r = runtime(world(vec![floor(), table, walker([0.0; 3], json!({}))]));
    go(&mut r, 1.0, AHEAD);
    assert!(at(&r, "me").z < 1.0);
    go(&mut r, 1.5, &[("walk", 1.0), ("duck", 1.0)]);
    let below = at(&r, "me");
    assert!(below.z > 1.5, "{below}");
    go(&mut r, 0.5, &[]);
    assert_eq!(me(&mut r)["crouched"], true);
    go(&mut r, 3.0, AHEAD);
    assert_eq!(me(&mut r)["crouched"], false);
}

#[test]
fn a_door_pushes_and_a_wall_behind_holds() {
    // A door leaf comes along X.
    let door = |to: f32| {
        moving(
            solid("door", [2.0, 1.0, 0.0], [0.1, 1.0, 1.0]),
            2.0,
            [2.0, 1.0, 0.0],
            [to, 1.0, 0.0],
        )
    };
    let mut r = runtime(world(vec![
        floor(),
        door(-1.0),
        walker([0.0; 3], json!({})),
    ]));
    go(&mut r, 2.7, &[]);
    let p = at(&r, "me");
    assert!(
        (p.x - (-1.1 - 0.265)).abs() < 5e-3 && p.y.abs() < 1e-3,
        "{p}"
    );
    assert_eq!(me(&mut r)["squeezed"], false);
    // It is as solid as a wall for who walks against it.
    call(
        &mut r,
        "place",
        json!({"id":"me","position":[-3.0,0.0,0.0],"yaw":90.0}),
    )
    .unwrap();
    go(&mut r, 2.0, AHEAD);
    assert!((at(&r, "me").x - p.x).abs() < 5e-3);
    // Between the door and a wall there is no way out: it stays, and is not thrown anywhere.
    let wall = solid("wall", [-0.6, 1.0, 0.0], [0.1, 1.0, 5.0]);
    let mut r = runtime(world(vec![
        floor(),
        wall,
        door(-0.2),
        walker([0.0; 3], json!({})),
    ]));
    let mut squeezed = false;
    for _ in 0..324 {
        go(&mut r, FIXED_DT, &[]);
        let p = at(&r, "me");
        assert!(
            p.x > -0.26 && p.x < 0.01 && p.z.abs() < 0.3 && p.y.abs() < 1e-3,
            "{p}"
        );
        squeezed |= me(&mut r)["squeezed"] == true;
    }
    assert!(squeezed);
}

#[test]
fn lifts_and_platforms_take_people_along() {
    let lift = |to: [f32; 3]| {
        moving(
            solid("lift", [0.0, -0.1, 0.0], [1.0, 0.1, 1.0]),
            2.0,
            [0.0, -0.1, 0.0],
            to,
        )
    };
    for to in [[0.0, 2.9, 0.0], [0.0, -3.1, 0.0], [3.0, -0.1, 1.0]] {
        let mut r = runtime(world(vec![lift(to), walker([0.2, 0.0, 0.3], json!({}))]));
        for _ in 0..310 {
            go(&mut r, FIXED_DT, &[]);
            let on = at(&r, "me") - at(&r, "lift");
            assert!(
                (on - Vec3::new(0.2, 0.1, 0.3)).length() < 5e-3,
                "{to:?}: {on}"
            );
        }
        assert_eq!(me(&mut r)["on"], "lift");
    }
    // One that turns, on which nobody turns along.
    let mut table = solid("lift", [0.0, -0.1, 0.0], [1.0, 0.1, 1.0]);
    table["components"]["tween.clips"] = json!({"clips":{"go":{"autoplay":true,"tracks":[
        {"property":"core.transform/yaw","keys":[{"t":0,"v":0},{"t":2,"v":90}]}]}}});
    let mut r = runtime(world(vec![table, walker([0.0, 0.0, 0.8], json!({}))]));
    go(&mut r, 2.1, &[]);
    let p = at(&r, "me");
    assert!(p.distance(Vec3::new(0.8, 0.0, 0.0)) < 0.01, "{p}");
}

fn eyes() -> Value {
    json!({"id":"eyes","components":{"core.transform":{},
        "render.camera":{"projection":{"kind":"perspective","fov_degrees":60},"near":0.05,"far":200,"viewport":[0,0,1,1],"active":true}}})
}

fn looks(r: &WorldRuntime, id: &str) -> Vec3 {
    let slot = r.state().compiled.indices[id];
    Quat::from_array(r.state().transforms[slot].as_ref().unwrap().rotation) * Vec3::NEG_Z
}

#[test]
fn the_eyes_of_a_first_person_turn_and_crouch_with_it() {
    let input = json!({"camera":"eyes","input":{"mouse":true,"mouse_speed":0.5}});
    let mut r = runtime(world(vec![floor(), eyes(), walker([0.0; 3], input)]));
    go(&mut r, 0.1, &[]);
    assert!(at(&r, "eyes").distance(Vec3::Y * 1.55) < 1e-3);
    assert!(looks(&r, "eyes").distance(Vec3::Z) < 1e-3);
    // A quarter to the left by the axis (120 degrees a second), then back by the mouse and up.
    go(&mut r, 0.75, &[("turn", 1.0)]);
    assert!(
        looks(&r, "eyes").distance(Vec3::X) < 1e-2,
        "{}",
        looks(&r, "eyes")
    );
    r.pointer(180.0, -60.0);
    go(&mut r, FIXED_DT, &[]);
    let up = Vec3::new(0.0, 0.5, 0.75_f32.sqrt());
    assert!(
        looks(&r, "eyes").distance(up) < 1e-2,
        "{}",
        looks(&r, "eyes")
    );
    // Looking up does not make anybody walk up; to the right is -X.
    go(&mut r, 1.0, &[("side", 1.0), ("run", 1.0)]);
    let p = at(&r, "me");
    assert!(p.distance(Vec3::NEG_X * 4.8) < 0.05, "{p}");
    go(&mut r, 1.0, &[("duck", 1.0)]);
    assert!((at(&r, "eyes").y - 0.95).abs() < 1e-3);
}

#[test]
fn a_third_person_goes_where_the_picture_points_and_turns_there() {
    let mut camera = eyes();
    // On the +X side, looking to -X.
    camera["components"]["camera.follow"] =
        json!({"target":"me","yaw":90,"rotation_smoothing":0,"position_smoothing":0});
    let mut person = walker([0.0; 3], json!({"camera":"eyes"}));
    person["components"]["character.controller"]["input"]["yaw"] = json!("");
    person["components"]["character.controller"]["input"]["pitch"] = json!("");
    let mut w = world(vec![floor(), camera, person]);
    w.systems.push("camera.rig".into());
    let mut r = runtime(w);
    go(&mut r, 0.1, &[]);
    go(&mut r, 1.0, AHEAD);
    let p = at(&r, "me");
    assert!(p.distance(Vec3::NEG_X * 2.3) < 0.03, "{p}");
    assert!(
        looks(&r, "me").distance(Vec3::X) < 1e-2,
        "faces -X: {}",
        looks(&r, "me")
    );
    assert_eq!(me(&mut r)["view"], "third");
}

#[test]
fn control_and_place_and_who_puts_it_elsewhere() {
    let mut r = runtime(world(vec![
        floor(),
        walker([0.0; 3], json!({"restart_below":-5.0})),
    ]));
    call(&mut r, "control", json!({"id":"me","enabled":false})).unwrap();
    go(&mut r, 1.0, AHEAD);
    assert!(at(&r, "me").length() < 1e-3);
    call(&mut r, "control", json!({"id":"me","enabled":true})).unwrap();
    // The game sets the transform: it goes on from there.
    r.set_position("me", [5.0, 0.0, 5.0]);
    go(&mut r, 1.0, AHEAD);
    assert!(at(&r, "me").distance(Vec3::new(5.0, 0.0, 7.3)) < 0.03);
    // Off the floor and down: it starts again.
    call(
        &mut r,
        "place",
        json!({"id":"me","position":[150.0,0.0,0.0]}),
    )
    .unwrap();
    go(&mut r, 2.0, &[]);
    assert!(at(&r, "me").length() < 1e-3, "{}", at(&r, "me"));
    for (action, args) in [
        ("place", json!({"id":"me"})),
        ("place", json!({"id":"me","position":[0,0,0],"pitch":100})),
        ("place", json!({"id":"floor","position":[0,0,0]})),
        ("control", json!({"id":"me","enabled":1})),
        ("inspect", json!({"id":"nobody"})),
    ] {
        assert!(
            call(&mut r, action, args.clone()).is_err(),
            "{action} {args}"
        );
    }
}

#[test]
fn a_save_and_a_reload_in_the_middle_of_everything_change_nothing() {
    let lift = moving(
        solid("lift", [0.0, -0.1, 0.0], [1.0, 0.1, 4.0]),
        2.0,
        [0.0, -0.1, 0.0],
        [2.0, 0.9, 0.0],
    );
    let mut entities = vec![
        floor(),
        lift,
        eyes(),
        walker(
            [0.0; 3],
            json!({"camera":"eyes","response":0.1,"jump_speed":3.0}),
        ),
    ];
    entities.extend(stairs(0.17));
    let mut w = world(entities);
    // Tweens do not go into checkpoints.
    let mut still = w.clone();
    still.systems.retain(|s| s != "tween.animate");
    still
        .entity_mut("lift")
        .unwrap()
        .components
        .remove("tween.clips");
    let script: &[(&str, f32)] = &[("walk", 1.0), ("turn", 0.1), ("jump", 1.0)];
    let mut r = runtime(still.clone());
    go(&mut r, 0.35, script);
    let saved = r.checkpoint().unwrap();
    let mut other = runtime(still);
    other.restore_checkpoint(&saved).unwrap();
    for r in [&mut r, &mut other] {
        go(r, 0.6, script);
    }
    assert_eq!(me(&mut r), me(&mut other));
    assert_eq!(at(&r, "eyes"), at(&other, "eyes"));

    let mut r = runtime(w.clone());
    go(&mut r, 0.75, script);
    let before = me(&mut r);
    w.entity_mut("floor").unwrap().label = Some("Ground".into());
    r.reconcile(w, 2).unwrap();
    assert_eq!(me(&mut r), before);
}

#[test]
fn impossible_worlds_are_refused_with_a_reason() {
    let error = |w: World| {
        format!(
            "{:#}",
            w.compile(&installed_registry().authoring).unwrap_err()
        )
    };
    let person = |more: Value| walker([0.0; 3], more);
    let with = |change: &dyn Fn(&mut Value)| {
        let mut p = person(json!({}));
        change(&mut p["components"]);
        world(vec![floor(), eyes(), p])
    };
    let mut unscheduled = with(&|_| {});
    unscheduled
        .compile(&installed_registry().authoring)
        .unwrap();
    unscheduled.systems.clear();
    let mut moved = with(&|c| c["core.motion"] = json!({"velocity":[1,0,0]}));
    moved.capabilities.insert("motion".into(), 1);
    let followed = |more: Value| {
        let mut camera = eyes();
        camera["components"]["camera.follow"] = json!({"target":"me"});
        let mut w = world(vec![camera, person(more)]);
        w.systems.push("camera.rig".into());
        w
    };
    for (w, reason) in [
        (unscheduled, "needs the character.move system"),
        (moved, "takes one mover"),
        (
            with(&|c| c["character.controller"]["pushes"] = json!(true)),
            "collider of its own",
        ),
        (
            with(&|c| c["character.controller"]["input"]["forward"] = json!("fly")),
            "no axis fly",
        ),
        (
            with(&|c| c["character.controller"]["input"]["run"] = json!("walk")),
            "no button walk",
        ),
        (
            with(&|c| c["character.controller"]["camera"] = json!("floor")),
            "no render.camera",
        ),
        (
            with(&|c| c["character.controller"]["max_slope"] = json!(70)),
            "at most",
        ),
        (followed(json!({"camera":"eyes"})), "turns the view itself"),
    ] {
        let e = error(w);
        assert!(e.contains(reason), "{reason}: {e}");
    }
    let mut twice = world(vec![eyes(), person(json!({"camera":"eyes"}))]);
    let mut second = twice.entity("me").unwrap().clone();
    second.id = "you".into();
    twice.entities.push(second);
    assert!(error(twice).contains("already shows what me sees"));
}

#[test]
fn a_steady_step_does_not_allocate() {
    let count = |enabled: bool, input: &[(&str, f32)]| {
        let lift = moving(
            solid("lift", [0.0, -0.1, 0.0], [1.0, 0.1, 1.0]),
            20.0,
            [0.0, -0.1, 0.0],
            [9.0, 0.9, 0.0],
        );
        let mut entities = vec![
            floor(),
            lift,
            eyes(),
            walker([0.0; 3], json!({"camera":"eyes","enabled":enabled})),
        ];
        entities.extend(stairs(0.17));
        let mut r = runtime(world(entities));
        let input = ActionMap(input.iter().map(|(k, v)| ((*k).to_owned(), *v)).collect());
        // On the lift, or against the first of the stairs from below.
        for _ in 0..240 {
            r.step(&input);
        }
        ALLOCATIONS.with(|a| a.set(0));
        COUNTING.with(|c| c.set(true));
        for _ in 0..240 {
            r.step(&input);
        }
        COUNTING.with(|c| c.set(false));
        ALLOCATIONS.with(Cell::get)
    };
    let without = count(false, &[]);
    assert_eq!(count(true, &[]), without, "carried by the lift");
    assert_eq!(count(true, AHEAD), without, "walking");
}

#[test]
fn a_world_has_room_for_sixteen() {
    let people = |n: usize| {
        let mut entities = vec![floor()];
        for i in 0..n {
            let mut p = walker([i as f32, 0.0, 0.0], json!({}));
            p["id"] = json!(format!("p{i}"));
            entities.push(p);
        }
        world(entities)
    };
    let registry = installed_registry().authoring;
    people(16).compile(&registry).unwrap();
    let e = format!("{:#}", people(17).compile(&registry).unwrap_err());
    assert!(e.contains("character_budget"), "{e}");
}

#[test]
fn crates_are_pushed_only_by_who_has_a_body_for_it() {
    let crate_ = json!({"id":"crate","components":{"core.transform":{"position":[0.0,0.3,1.5]},
        "physics.collider":{"shape":{"shape":"box","half_extents":[0.3,0.3,0.3]}},
        "physics.body":{"kind":"dynamic","mass":5.0}}});
    for pushes in [false, true] {
        let mut person = walker([0.0; 3], json!({"pushes":pushes,"step_height":0.2}));
        person["components"]["physics.collider"] =
            json!({"shape":{"shape":"capsule","half_height":0.6,"radius":0.2}});
        let mut w = world(vec![floor(), crate_.clone(), person]);
        w.systems.push("physics.step".into());
        let mut r = runtime(w);
        go(&mut r, 2.0, AHEAD);
        let (p, c) = (at(&r, "me").z, at(&r, "crate").z);
        assert_eq!(pushes, c > 3.0, "{pushes}: {p} {c}");
        assert_eq!(pushes, p > 3.0, "{pushes}: {p} {c}");
    }
}
