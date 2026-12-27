//! `nav.agent` in buildings: floors and ramps of `nav.walkable_surfaces`, `nav.link`, and
//! `nav.open`.
use axiom_core::{gameplay::RuntimeCommand, World};
use axiom_official::installed_registry;
use axiom_runtime::{world::PointerKind, ActionMap, WorldRuntime};
use glam::Vec3;
use serde_json::{json, Value};

const UP: f32 = 3.0;

/// Two storeys of 20 x 12 m, 3 m apart. Stairs in the east (x 6..10, z -1..1) and longer ones in
/// the west (x -10..-4, z 3..5), both rising to the west.
fn building() -> Value {
    json!({
        "floors":[
            {"id":"ground","y":0.0,"min":[-12,-6],"max":[12,6]},
            {"id":"upper","y":UP,"min":[-12,-6],"max":[12,6]}
        ],
        "ramps":[
            {"id":"east","min":[6,-1],"max":[10,1],"start":[10,0,0],"end":[6,UP,0]},
            {"id":"west","min":[-10,3],"max":[-4,5],"start":[-4,0,4],"end":[-10,UP,4]}
        ]
    })
}

fn world(entities: Value, resources: Value) -> World {
    let mut all = json!({
        "behavior.program":{
            "variables":{"arrivals":0,"fails":0,"reason":""},
            "events":{
                "arrived":{"fields":{}},
                "failed":{"fields":{"reason":"text"}}
            },
            "rules":[
                {"id":"count","event":"arrived","actions":[
                    {"kind":"add","variable":"arrivals","value":{"kind":"literal","value":1}}]},
                {"id":"fail","event":"failed","actions":[
                    {"kind":"add","variable":"fails","value":{"kind":"literal","value":1}},
                    {"kind":"set","variable":"reason","value":{"kind":"event","field":"reason"}}]}
            ]
        }
    });
    let more = resources.as_object().unwrap().clone();
    all.as_object_mut().unwrap().extend(more);
    serde_json::from_value(json!({
        "schema_version":2,"id":"floors","title":"Floors",
        "capabilities":{"core":1,"nav":1,"behavior":1,"physics":1},
        "systems":["nav.steer","behavior.execute"],
        "entities":entities,
        "resources":all
    }))
    .unwrap()
}

fn agent(id: &str, at: [f32; 3], more: Value) -> Value {
    let mut nav = json!({"speed":3.0,"on_arrive":"arrived","on_fail":"failed"});
    let more = more.as_object().unwrap().clone();
    nav.as_object_mut().unwrap().extend(more);
    json!({"id":id,"components":{"core.transform":{"position":at},"nav.agent":nav}})
}

fn blocker(id: &str, at: [f32; 3], half: [f32; 2]) -> Value {
    json!({"id":id,"components":{"core.transform":{"position":at},"nav.blocker":{"half":half}}})
}

fn building_with(entities: Value) -> World {
    world(entities, json!({"nav.walkable_surfaces":building()}))
}

fn runtime(w: World) -> WorldRuntime {
    WorldRuntime::new(w, 1, installed_registry()).unwrap()
}

fn step(r: &mut WorldRuntime) {
    r.step(&ActionMap::default());
}

fn at(r: &WorldRuntime, id: &str) -> Vec3 {
    let slot = r.state().compiled.indices[id];
    Vec3::from_array(r.state().transforms[slot].as_ref().unwrap().position)
}

fn call(r: &mut WorldRuntime, action: &str, args: Value) -> anyhow::Result<Value> {
    r.command(&RuntimeCommand::Call {
        capability: "nav".into(),
        action: action.into(),
        args,
    })
    .map(|v| v["result"].clone())
}

fn inspect(r: &mut WorldRuntime, id: &str) -> Value {
    call(r, "inspect", json!({ "id": id })).unwrap()
}

fn go(r: &mut WorldRuntime, id: &str, point: [f32; 3]) {
    call(r, "go", json!({"id":id,"point":point})).unwrap();
}

/// Steps until `id` is in `state`; calls `each` after every step.
fn until(
    r: &mut WorldRuntime,
    id: &str,
    state: &str,
    limit: usize,
    mut each: impl FnMut(&WorldRuntime),
) -> usize {
    for n in 0..limit {
        let now = inspect(r, id);
        if now["state"] == state {
            return n;
        }
        step(r);
        each(r);
    }
    panic!("{id} never became {state}: {}", inspect(r, id));
}

/// The ramps `id` was on, in order.
struct Used(Vec<String>);
impl Used {
    fn see(&mut self, r: &WorldRuntime, id: &str) {
        let p = at(r, id);
        let on = |x: [f32; 2], z: [f32; 2]| {
            (x[0]..=x[1]).contains(&p.x)
                && (z[0]..=z[1]).contains(&p.z)
                && (0.5..2.5).contains(&p.y)
        };
        let name = if on([6.0, 10.0], [-1.0, 1.0]) {
            "east"
        } else if on([-10.0, -4.0], [3.0, 5.0]) {
            "west"
        } else {
            return;
        };
        if self.0.last().is_none_or(|l| l != name) {
            self.0.push(name.into());
        }
    }
}

#[test]
fn walks_upstairs_and_down_again() {
    let mut r = runtime(building_with(json!([agent(
        "bob",
        [11.0, 0.0, 3.0],
        json!({})
    )])));
    assert_eq!(inspect(&mut r, "bob")["floor"], "ground");
    go(&mut r, "bob", [2.0, UP, 0.0]);
    let mut used = Used(vec![]);
    let mut last = at(&r, "bob");
    until(&mut r, "bob", "arrived", 3000, |r| {
        used.see(r, "bob");
        let p = at(r, "bob");
        // No jumps: at most what it walks in a step, and on the ramp it is on the ramp.
        assert!(p.distance(last) < 3.0 / 120.0 + 1e-3, "{last} -> {p}");
        if (6.3..9.7).contains(&p.x) && p.z.abs() < 0.9 && p.y > 0.01 && p.y < UP - 0.01 {
            assert!((p.y - (10.0 - p.x) * 0.75).abs() < 0.25, "{p}");
        }
        last = p;
    });
    assert_eq!(used.0, ["east"]);
    let p = at(&r, "bob");
    assert!(p.distance(Vec3::new(2.0, UP, 0.0)) < 0.25, "{p}");
    assert_eq!(inspect(&mut r, "bob")["floor"], "upper");
    // The same place, one floor below: not reached by standing above it.
    go(&mut r, "bob", [2.0, 0.0, 0.0]);
    step(&mut r);
    assert_ne!(inspect(&mut r, "bob")["state"], "arrived");
    until(&mut r, "bob", "arrived", 3000, |r| used.see(r, "bob"));
    let p = at(&r, "bob");
    assert!(p.distance(Vec3::new(2.0, 0.0, 0.0)) < 0.25, "{p}");
    assert_eq!(used.0, ["east"], "down the same stairs");
}

#[test]
fn the_pivot_keeps_its_height_above_the_floor() {
    let mut r = runtime(building_with(json!([agent(
        "bob",
        [11.0, 0.9, 3.0],
        json!({})
    )])));
    go(&mut r, "bob", [2.0, UP, 0.0]);
    until(&mut r, "bob", "arrived", 3000, |_| {});
    assert!(
        (at(&r, "bob").y - UP - 0.9).abs() < 0.01,
        "{}",
        at(&r, "bob")
    );
}

#[test]
fn closed_stairs_send_agents_to_the_others_and_then_nowhere() {
    let mut r = runtime(building_with(json!([agent(
        "bob",
        [11.0, 0.0, 3.0],
        json!({})
    )])));
    go(&mut r, "bob", [2.0, UP, 0.0]);
    let mut used = Used(vec![]);
    // On its way to the near stairs these are closed.
    for _ in 0..30 {
        step(&mut r);
    }
    assert_eq!(inspect(&mut r, "bob")["state"], "moving");
    call(&mut r, "open", json!({"id":"east","open":false})).unwrap();
    until(&mut r, "bob", "arrived", 6000, |r| used.see(r, "bob"));
    assert_eq!(used.0, ["west"]);
    let grid = r.observation().metrics["nav"]["grid"].clone();
    assert_eq!(grid["links"], json!({"east":"closed","west":"open"}));
    assert_eq!(grid["layers"], 2);
    // Both closed: there is no way.
    call(&mut r, "open", json!({"id":"west","open":false})).unwrap();
    go(&mut r, "bob", [2.0, 0.0, 0.0]);
    until(&mut r, "bob", "failed", 600, |_| {});
    assert_eq!(inspect(&mut r, "bob")["reason"], "unreachable");
    // Open again.
    call(&mut r, "open", json!({"id":"east"})).unwrap();
    go(&mut r, "bob", [2.0, 0.0, 0.0]);
    until(&mut r, "bob", "arrived", 3000, |r| used.see(r, "bob"));
    assert_eq!(used.0, ["west", "east"]);
    assert!(call(&mut r, "open", json!({"id":"nobody"})).is_err());
}

/// Steps until the agent is in the middle of the east stairs.
fn halfway(r: &mut WorldRuntime) {
    for _ in 0..2000 {
        step(r);
        if at(r, "bob").y > 1.4 {
            assert_eq!(inspect(r, "bob")["link"], "east");
            return;
        }
    }
    panic!("never on the stairs");
}

#[test]
fn who_is_on_the_stairs_walks_to_their_end() {
    // Closed while on them: up to the end, then on.
    let bob = || json!([agent("bob", [11.0, 0.0, 3.0], json!({}))]);
    let mut r = runtime(building_with(bob()));
    go(&mut r, "bob", [2.0, UP, 0.0]);
    halfway(&mut r);
    call(&mut r, "open", json!({"id":"east","open":false})).unwrap();
    until(&mut r, "bob", "arrived", 2000, |_| {});
    assert!((at(&r, "bob").y - UP).abs() < 0.01);
    // Sent elsewhere while on them: no leap to another floor.
    let mut r = runtime(building_with(bob()));
    go(&mut r, "bob", [2.0, UP, 0.0]);
    halfway(&mut r);
    go(&mut r, "bob", [2.0, 0.0, 3.0]);
    let mut last = at(&r, "bob");
    until(&mut r, "bob", "arrived", 4000, |r| {
        let p = at(r, "bob");
        assert!(p.distance(last) < 3.0 / 120.0 + 1e-3, "{last} -> {p}");
        last = p;
    });
    assert!(at(&r, "bob").distance(Vec3::new(2.0, 0.0, 3.0)) < 0.25);
    // Stopped on them it stays there, and goes on from there.
    let mut r = runtime(building_with(bob()));
    go(&mut r, "bob", [2.0, UP, 0.0]);
    halfway(&mut r);
    call(&mut r, "stop", json!({"id":"bob"})).unwrap();
    let here = at(&r, "bob");
    for _ in 0..120 {
        step(&mut r);
    }
    assert!(at(&r, "bob").distance(here) < 1e-4);
    go(&mut r, "bob", [2.0, UP, 0.0]);
    until(&mut r, "bob", "arrived", 2000, |_| {});
    assert!((at(&r, "bob").y - UP).abs() < 0.01);
}

#[test]
fn nobody_walks_through_the_stairs_or_over_their_opening() {
    // Straight ahead both would cross the stairs in the east, at half their height.
    let mut r = runtime(building_with(json!([
        agent("low", [8.0, 0.0, -3.0], json!({"target":{"point":[8,0,3]}})),
        agent(
            "high",
            [8.0, UP, -3.0],
            json!({"target":{"point":[8,UP,3]}})
        ),
    ])));
    for _ in 0..1500 {
        step(&mut r);
        let (low, high) = (at(&r, "low"), at(&r, "high"));
        // Lower than 2 m they are from x = 7.3 on.
        assert!(low.z.abs() > 0.9 || !(7.5..9.5).contains(&low.x), "{low}");
        assert!(
            high.z.abs() > 0.9 || !(6.2..9.8).contains(&high.x),
            "{high}"
        );
    }
    for id in ["low", "high"] {
        assert_eq!(inspect(&mut r, id)["state"], "arrived");
    }
}

#[test]
fn agents_put_somewhere_else_go_on_from_there() {
    let mut r = runtime(building_with(json!([agent(
        "bob",
        [11.0, 0.0, 3.0],
        json!({})
    )])));
    go(&mut r, "bob", [2.0, 0.0, 0.0]);
    for _ in 0..20 {
        step(&mut r);
    }
    // Lifted to the upper floor: it comes down again to where it was sent.
    r.set_position("bob", [4.0, UP, 0.0]);
    let mut used = Used(vec![]);
    until(&mut r, "bob", "arrived", 4000, |r| used.see(r, "bob"));
    assert_eq!(used.0, ["east"]);
    assert!(at(&r, "bob").distance(Vec3::new(2.0, 0.0, 0.0)) < 0.25);
    // Put on the middle of the stairs.
    r.set_position("bob", [7.6, 1.8, 0.2]);
    step(&mut r);
    assert_eq!(inspect(&mut r, "bob")["link"], "east");
    go(&mut r, "bob", [2.0, UP, 0.0]);
    until(&mut r, "bob", "arrived", 2000, |_| {});
    assert!((at(&r, "bob").y - UP).abs() < 0.01);
}

#[test]
fn walls_and_blockers_belong_to_their_floor() {
    // A wall across the ground floor by its collider, one across the upper by a nav.blocker; each
    // leaves a gap at the south edge.
    let solid = json!({"id":"wall","components":{
        "core.transform":{"position":[0,1,1]},
        "physics.collider":{"shape":{"shape":"box","half_extents":[0.2,1.0,5.0]}}}});
    let w = building_with(json!([
        agent("low", [-3.0, 0.0, 0.0], json!({"target":{"point":[3,0,0]}})),
        agent(
            "high",
            [-3.0, UP, 0.0],
            json!({"target":{"point":[3,UP,0]}})
        ),
        solid,
        blocker("rail", [1.5, UP, -1.0], [0.2, 5.0]),
    ]));
    let mut r = runtime(w);
    let (mut low, mut high) = ([f32::MAX, f32::MIN], [f32::MAX, f32::MIN]);
    for _ in 0..1500 {
        step(&mut r);
        for (id, z) in [("low", &mut low), ("high", &mut high)] {
            let p = at(&r, id);
            *z = [z[0].min(p.z), z[1].max(p.z)];
        }
    }
    for id in ["low", "high"] {
        assert_eq!(inspect(&mut r, id)["state"], "arrived");
    }
    // Each goes round its own wall only.
    assert!(low[0] < -4.2 && low[1] < 1.0, "{low:?}");
    assert!(high[1] > 4.2 && high[0] > -1.0, "{high:?}");
}

#[test]
fn agents_on_different_floors_do_not_push_each_other() {
    let mut r = runtime(building_with(json!([
        agent("low", [0.0, 0.0, 0.0], json!({})),
        agent("high", [0.05, UP, 0.0], json!({})),
    ])));
    for _ in 0..60 {
        step(&mut r);
    }
    assert_eq!(at(&r, "low"), Vec3::ZERO);
    assert_eq!(at(&r, "high"), Vec3::new(0.05, UP, 0.0));
}

#[test]
fn nobody_is_pushed_off_a_gallery() {
    // A gallery one meter wide with two agents on the same spot, close to the edge.
    let floors = json!({"floors":[
        {"id":"ground","y":0.0,"min":[-12,-6],"max":[12,6]},
        {"id":"gallery","y":UP,"min":[-12,0],"max":[12,1]}]});
    let mut r = runtime(world(
        json!([
            agent("a", [0.0, UP, 0.1], json!({"target":{"point":[6,UP,0.1]}})),
            agent("b", [0.0, UP, 0.12], json!({"target":{"point":[6,UP,0.1]}})),
            agent("c", [6.0, UP, 0.1], json!({"target":{"point":[0,UP,0.1]}})),
        ]),
        json!({"nav.walkable_surfaces":floors}),
    ));
    for _ in 0..900 {
        step(&mut r);
        for id in ["a", "b", "c"] {
            let p = at(&r, id);
            assert!((-0.01..=1.01).contains(&p.z) && p.y == UP, "{id} {p}");
        }
    }
}

#[test]
fn nobody_is_pushed_down_the_opening_of_the_stairs() {
    let mut r = runtime(building_with(json!([
        agent("a", [5.0, UP, 1.4], json!({"target":{"point":[11,UP,1.4]}})),
        agent(
            "b",
            [5.0, UP, 1.42],
            json!({"target":{"point":[11,UP,1.4]}})
        ),
        agent("c", [11.0, UP, 1.4], json!({"target":{"point":[5,UP,1.4]}})),
        agent(
            "d",
            [11.0, UP, 1.42],
            json!({"target":{"point":[5,UP,1.4]}})
        ),
    ])));
    for _ in 0..900 {
        step(&mut r);
        for id in ["a", "b", "c", "d"] {
            let p = at(&r, id);
            assert_eq!(p.y, UP, "{id}");
            // Within a cell of its edge.
            let over = (6.5..9.75).contains(&p.x) && p.z.abs() < 0.75;
            assert!(!over, "{id} {p}");
        }
    }
}

#[test]
fn followers_change_floors_with_their_target() {
    let mut r = runtime(building_with(json!([
        agent("bob", [0.0, 0.0, 0.0], json!({"target":{"entity":"boss"},"follow_target":true})),
        {"id":"boss","components":{"core.transform":{"position":[4,0,0]}}}
    ])));
    until(&mut r, "bob", "arrived", 1000, |_| {});
    r.set_position("boss", [4.0, UP, 0.0]);
    step(&mut r);
    until(&mut r, "bob", "arrived", 3000, |_| {});
    assert!(at(&r, "bob").distance(Vec3::new(4.0, UP, 0.0)) < 0.3);
    // The target stands on the stairs, near their foot: it waits there, once.
    r.set_position("boss", [8.8, 0.9, 0.0]);
    step(&mut r);
    until(&mut r, "bob", "arrived", 3000, |_| {});
    let p = at(&r, "bob");
    assert!(p.y < 0.01 && p.x > 9.5, "{p}");
    let count =
        |r: &WorldRuntime| r.observation().metrics["gameplay"]["variables"]["arrivals"].clone();
    let before = count(&r);
    for _ in 0..240 {
        step(&mut r);
    }
    assert_eq!(count(&r), before, "it does not arrive again and again");
}

#[test]
fn links_open_and_close_a_doorway_on_one_ground() {
    // A wall with a doorway that is closed for everybody except by the link. The other way round
    // is long.
    let door = json!({"id":"door","components":{
        "core.transform":{"position":[0,0,0]},
        "nav.blocker":{"half":[0.1,0.5]},
        "nav.link":{"from":[-0.8,0,0],"to":[0.8,0,0]}}});
    let w = world(
        json!([
            agent("bob", [-3.0, 0.5, 0.0], json!({})),
            blocker("south", [0.0, 0.0, -3.5], [0.1, 3.0]),
            blocker("north", [0.0, 0.0, 6.5], [0.1, 6.0]),
            door
        ]),
        json!({"nav.grid":{"bounds":{"min":[-6,-10],"max":[6,16]}}}),
    );
    let mut r = runtime(w);
    go(&mut r, "bob", [3.0, 0.0, 0.0]);
    let mut far = 0.0f32;
    until(&mut r, "bob", "arrived", 1000, |r| {
        let p = at(r, "bob");
        far = far.max(p.z.abs());
        assert_eq!(p.y, 0.5, "without floors nobody changes height");
    });
    assert!(far < 0.5, "through the door: {far}");
    call(&mut r, "open", json!({"id":"door","open":false})).unwrap();
    go(&mut r, "bob", [-3.0, 0.0, 0.0]);
    until(&mut r, "bob", "arrived", 4000, |r| {
        far = far.max(at(r, "bob").z.abs());
    });
    assert!(far > 6.0, "around the wall: {far}");
}

#[test]
fn a_ladder_is_climbed_straight_up_and_a_one_way_link_only_down() {
    let floors = json!({"floors":[
        {"id":"ground","y":0.0,"min":[-12,-6],"max":[12,6]},
        {"id":"roof","y":UP,"min":[2,-3],"max":[8,3]}]});
    let link =
        |id: &str, link: Value| json!({"id":id,"components":{"core.transform":{},"nav.link":link}});
    let ladder = link(
        "ladder",
        json!({"from":[1.6,0,0],"via":[[1.6,UP,0]],"to":[2.4,UP,0]}),
    );
    let drop = link(
        "drop",
        json!({"from":[7.6,UP,2],"to":[8.6,0,2],"both_ways":false}),
    );
    let scene = |all: Vec<Value>| world(json!(all), json!({"nav.walkable_surfaces":floors}));
    let bob = agent("bob", [0.0, 0.0, 0.0], json!({}));
    let mut r = runtime(scene(vec![bob.clone(), ladder.clone(), drop.clone()]));
    go(&mut r, "bob", [6.0, UP, 2.0]);
    until(&mut r, "bob", "arrived", 2000, |r| {
        let p = at(r, "bob");
        if (0.05..UP - 0.05).contains(&p.y) {
            assert!((p.x - 1.6).abs() < 0.05 && p.z.abs() < 0.05, "{p}");
        }
    });
    go(&mut r, "bob", [10.0, 0.0, 2.0]);
    let mut dropped = false;
    until(&mut r, "bob", "arrived", 2000, |r| {
        let p = at(r, "bob");
        dropped |= p.x > 7.5 && p.y > 0.2 && p.y < UP - 0.2;
    });
    assert!(dropped);
    // Only the drop: no way up.
    let mut r = runtime(scene(vec![bob, drop]));
    go(&mut r, "bob", [6.0, UP, 2.0]);
    until(&mut r, "bob", "failed", 600, |_| {});
    assert_eq!(inspect(&mut r, "bob")["reason"], "unreachable");
}

#[test]
fn floors_and_links_close_with_their_scenes() {
    let mut surfaces = building();
    surfaces["ramps"][0]["scene"] = json!("fire_drill");
    let mut w = world(
        json!([agent("bob", [11.0, 0.0, 3.0], json!({}))]),
        json!({"nav.walkable_surfaces":surfaces}),
    );
    w.scenes = serde_json::from_value(json!([
        {"id":"fire_drill","active":false,"entities":[]}
    ]))
    .unwrap();
    let mut r = runtime(w);
    go(&mut r, "bob", [2.0, UP, 0.0]);
    let mut used = Used(vec![]);
    until(&mut r, "bob", "arrived", 6000, |r| used.see(r, "bob"));
    assert_eq!(used.0, ["west"]);
}

#[test]
fn clicks_reach_the_floor_that_is_seen() {
    // The camera looks straight down.
    let half = std::f32::consts::FRAC_1_SQRT_2;
    let camera = json!({"id":"camera","components":{
        "core.transform":{"position":[2,9,0],"rotation":[-half,0,0,half]},
        "render.camera":{"projection":{"kind":"orthographic","height":4},"near":0.1,"far":100,"viewport":[0,0,1,1],"active":true}}});
    let mut w = world(
        json!([agent("bob", [11.0, 0.0, 3.0], json!({})), camera]),
        json!({"nav.walkable_surfaces":building(),"nav.grid":{"pointer_agent":"bob"}}),
    );
    w.capabilities.insert("render".into(), 1);
    let mut r = runtime(w);
    let click = |r: &mut WorldRuntime, from: [f32; 3]| {
        r.set_position("camera", from);
        r.screen_pointer(PointerKind::PrimaryDown, [0.5; 2], 1.0, false)
            .unwrap();
        until(r, "bob", "arrived", 4000, |_| {});
        at(r, "bob")
    };
    // From above the roof it hits the upper floor, from between the floors the ground.
    let p = click(&mut r, [2.0, 9.0, 0.0]);
    assert!(p.distance(Vec3::new(2.0, UP, 0.0)) < 0.25, "{p}");
    let p = click(&mut r, [2.0, 2.0, 0.0]);
    assert!(p.distance(Vec3::new(2.0, 0.0, 0.0)) < 0.25, "{p}");
}

#[test]
fn hot_reload_keeps_the_way_and_closed_links() {
    let entities = json!([agent("bob", [11.0, 0.0, 3.0], json!({}))]);
    let w = building_with(entities.clone());
    let mut r = runtime(w.clone());
    call(&mut r, "open", json!({"id":"west","open":false})).unwrap();
    go(&mut r, "bob", [2.0, UP, 0.0]);
    halfway(&mut r);
    let before = at(&r, "bob");
    let mut edited = w.clone();
    edited.title = "Other".into();
    r.reconcile(edited, 2).unwrap();
    assert_eq!(inspect(&mut r, "bob")["link"], "east");
    let links = r.observation().metrics["nav"]["grid"]["links"].clone();
    assert_eq!(links["west"], "closed");
    step(&mut r);
    let links = r.observation().metrics["nav"]["grid"]["links"].clone();
    assert_eq!(links["west"], "closed", "nor does it open in the next step");
    assert!(at(&r, "bob").distance(before) < 0.05);
    // Another grid: it plans again from the stairs it stands on.
    let mut edited = w;
    let far = blocker("far", [-9.0, 0.0, -5.0], [0.5, 0.5]);
    edited.entities.push(serde_json::from_value(far).unwrap());
    r.reconcile(edited, 3).unwrap();
    until(&mut r, "bob", "arrived", 2000, |_| {});
    assert!(at(&r, "bob").distance(Vec3::new(2.0, UP, 0.0)) < 0.25);
}

#[test]
fn authoring_errors_name_what_is_wrong() {
    let error = |w: &World| {
        let e = w.compile(&installed_registry().authoring).unwrap_err();
        format!("{e:#}")
    };
    let bob = agent("bob", [11.0, 0.0, 3.0], json!({}));
    let with = |link: Value, more: Value| {
        let mut e = json!({"id":"l","components":{"core.transform":{},"nav.link":link}});
        let more = more.as_object().unwrap().clone();
        e["components"].as_object_mut().unwrap().extend(more);
        building_with(json!([bob.clone(), e]))
    };
    let good = json!({"from":[0,0,0],"to":[0,UP,0]});
    with(good.clone(), json!({}))
        .compile(&installed_registry().authoring)
        .unwrap();
    let e = error(&with(json!({"from":[0,0,0],"to":[0,1.5,0]}), json!({})));
    assert!(e.contains("no floor"), "{e}");
    let e = error(&with(good, json!({"nav.agent":{}})));
    assert!(e.contains("no system moves"), "{e}");
    let e = error(&with(json!({"from":[0,0,0],"to":[0,0,0]}), json!({})));
    assert!(e.contains("must differ"), "{e}");
    // Too many storeys above each other.
    let floors: Vec<Value> = (0..9)
        .map(|i| json!({"id":format!("f{i}"),"y":i as f32 * 3.0,"min":[-6,-6],"max":[6,6]}))
        .collect();
    let w = world(
        json!([bob]),
        json!({"nav.walkable_surfaces":{"floors":floors}}),
    );
    let e = error(&w);
    assert!(e.contains("8 storeys"), "{e}");
}

#[test]
fn a_ramp_that_ends_nowhere_is_reported() {
    let mut surfaces = building();
    surfaces["ramps"][1]["end"] = json!([-10, 9.0, 4]);
    let r = runtime(world(
        json!([agent("bob", [11.0, 0.0, 3.0], json!({}))]),
        json!({"nav.walkable_surfaces":surfaces}),
    ));
    let grid = r.observation().metrics["nav"]["grid"].clone();
    assert_eq!(grid["ramps_without_floor"], json!(["west"]));
    assert_eq!(grid["links"], json!({"east":"open"}));
}
