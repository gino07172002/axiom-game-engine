//! `physics.collider` made of a model (`mesh`, `convex`): rigid bodies, characters, follow
//! cameras and sight meet its surface; what is refused.
use axiom_core::{gameplay::RuntimeCommand, World};
use axiom_official::installed_registry;
use axiom_runtime::{ActionMap, WorldRuntime};
use glam::Vec3;
use serde_json::{json, Value};
use std::path::PathBuf;

/// A model file of quads (counter-clockwise from outside), each as two triangles.
fn model(name: &str, quads: &[[[f32; 3]; 4]]) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("model-colliders");
    std::fs::create_dir_all(&dir).unwrap();
    let mut bytes = vec![];
    let corners = quads.as_flattened();
    let (mut low, mut high) = (Vec3::INFINITY, Vec3::NEG_INFINITY);
    for p in corners {
        low = low.min((*p).into());
        high = high.max((*p).into());
        bytes.extend(p.iter().flat_map(|v| v.to_le_bytes()));
    }
    let places = bytes.len();
    for q in 0..quads.len() as u32 {
        let indices = [0, 1, 2, 0, 2, 3].map(|i| q * 4 + i);
        bytes.extend(indices.iter().flat_map(|v| v.to_le_bytes()));
    }
    let gltf = json!({"asset":{"version":"2.0"},"scene":0,"scenes":[{"nodes":[0]}],
        "nodes":[{"mesh":0}],
        "meshes":[{"primitives":[{"attributes":{"POSITION":0},"indices":1}]}],
        "buffers":[{"uri":format!("{name}.bin"),"byteLength":bytes.len()}],
        "bufferViews":[{"buffer":0,"byteOffset":0,"byteLength":places},
            {"buffer":0,"byteOffset":places,"byteLength":bytes.len()-places}],
        "accessors":[{"bufferView":0,"componentType":5126,"count":corners.len(),"type":"VEC3",
                "min":low.to_array(),"max":high.to_array()},
            {"bufferView":1,"componentType":5125,"count":quads.len()*6,"type":"SCALAR"}]});
    std::fs::write(dir.join(format!("{name}.bin")), bytes).unwrap();
    let path = dir.join(format!("{name}.gltf"));
    std::fs::write(&path, gltf.to_string()).unwrap();
    path
}

/// A level floor piece at height `y`.
fn level([x0, x1]: [f32; 2], [z0, z1]: [f32; 2], y: f32) -> [[f32; 3]; 4] {
    [[x0, y, z0], [x0, y, z1], [x1, y, z1], [x1, y, z0]]
}

/// An upright wall across Z that faces -Z.
fn upright([x0, x1]: [f32; 2], [y0, y1]: [f32; 2], z: f32) -> [[f32; 3]; 4] {
    [[x0, y0, z], [x0, y1, z], [x1, y1, z], [x1, y0, z]]
}

/// A trough open at the top along Z: 4 m wide, its floor at 0, its two walls 1 m thick and 2 m high.
fn trough() -> Vec<[[f32; 3]; 4]> {
    let long = [-4.0, 4.0];
    let side = |x: f32, right: bool, y: [f32; 2]| {
        let [a, b] = if right { [4.0, -4.0] } else { [-4.0, 4.0] };
        [[x, y[0], a], [x, y[0], b], [x, y[1], b], [x, y[1], a]]
    };
    vec![
        level([-2.0, 2.0], long, 0.0),
        level([-3.0, -2.0], long, 2.0),
        level([2.0, 3.0], long, 2.0),
        side(-2.0, true, [0.0, 2.0]),
        side(2.0, false, [0.0, 2.0]),
        side(-3.0, false, [0.0, 2.0]),
        side(3.0, true, [0.0, 2.0]),
    ]
}

fn solid(id: &str, at: [f32; 3], shape: &str, mesh: &str) -> Value {
    json!({"id":id,"components":{"core.transform":{"position":at},
        "physics.collider":{"shape":{"shape":shape,"mesh":mesh}}}})
}

fn world(systems: &[&str], models: &[(&str, &PathBuf)], entities: Vec<Value>) -> World {
    let meshes: serde_json::Map<_, _> = (models.iter())
        .map(|(id, path)| ((*id).to_owned(), json!({ "path": path })))
        .collect();
    serde_json::from_value(json!({
        "schema_version":2,"id":"models","title":"Models",
        "capabilities":{"core":1,"render":1,"camera":1,"physics":1,"character":1,"interact":1,"motion":1},
        "systems":systems,"entities":entities,
        "resources":{"render.mesh_library":{"meshes":meshes},
            "input.bindings":{"axes":{"walk":{"positive":"KeyW","negative":"KeyS"}},"buttons":{"interact":"KeyE"}}}
    }))
    .unwrap()
}

fn runtime(w: World) -> WorldRuntime {
    WorldRuntime::new(w, 1, installed_registry()).unwrap()
}

fn steps(r: &mut WorldRuntime, n: usize, input: &[(&str, f32)]) {
    let input = ActionMap(input.iter().map(|(k, v)| ((*k).to_owned(), *v)).collect());
    for _ in 0..n {
        r.step(&input);
    }
    r.assert_valid().unwrap();
}

fn at(r: &WorldRuntime, id: &str) -> Vec3 {
    let slot = r.state().compiled.indices[id];
    Vec3::from_array(r.state().transforms[slot].as_ref().unwrap().position)
}

fn call(r: &mut WorldRuntime, capability: &str, action: &str, args: Value) -> Value {
    let call = RuntimeCommand::Call {
        capability: capability.into(),
        action: action.into(),
        args,
    };
    r.command(&call).unwrap()["result"].clone()
}

fn body(id: &str, at: [f32; 3], shape: Value, more: Value) -> Value {
    json!({"id":id,"components":{"core.transform":{"position":at},
        "physics.collider":{"shape":shape,"friction":0.5},"physics.body":more}})
}

fn ball(id: &str, at: [f32; 3], more: Value) -> Value {
    body(id, at, json!({"shape":"sphere","radius":0.25}), more)
}

#[test]
fn bodies_fall_into_the_hollow_of_a_mesh_and_onto_the_hull_of_it() {
    let path = model("trough", &trough());
    for (shape, y) in [("mesh", 0.25), ("convex", 2.25)] {
        let entities = vec![
            solid("trough", [10.0, 1.0, 0.0], shape, "t"),
            ball("in", [10.0, 5.0, 0.0], json!({})),
            ball("rim", [12.5, 5.0, 0.0], json!({})),
        ];
        let mut r = runtime(world(&["physics.step"], &[("t", &path)], entities));
        steps(&mut r, 600, &[]);
        assert!(
            (at(&r, "in").y - 1.0 - y).abs() < 0.02,
            "{shape}: {}",
            at(&r, "in")
        );
        assert!(
            (at(&r, "rim").y - 3.25).abs() < 0.02,
            "{shape}: {}",
            at(&r, "rim")
        );
    }
}

#[test]
fn a_mesh_takes_the_scale_and_turn_of_its_entity_and_its_parent() {
    let path = model("trough", &trough());
    let mut trough = solid("trough", [0.0, 0.0, 0.0], "mesh", "t");
    // Twice as high; turned about Y, so its walls are across Z.
    trough["components"]["core.transform"] = json!({"position":[0,1,0],"scale":[1,2,1],
        "rotation":glam::Quat::from_rotation_y(std::f32::consts::FRAC_PI_2).to_array()});
    let base = json!({"id":"base","components":{"core.transform":{"position":[5,0,0],"scale":[1.5,1,1.5]}}});
    let entities = vec![
        base,
        trough,
        // The wall is over z = 3..4.5 and 4 m high.
        ball("rim", [5.0, 7.0, 3.75], json!({})),
        ball("in", [5.0, 7.0, 2.0], json!({})),
    ];
    let mut w = world(&["physics.step"], &[("t", &path)], entities);
    w.relations =
        serde_json::from_value(json!([{"kind":"parent","source":"trough","target":"base"}]))
            .unwrap();
    let mut r = runtime(w);
    steps(&mut r, 600, &[]);
    assert!((at(&r, "rim").y - 5.25).abs() < 0.02, "{}", at(&r, "rim"));
    assert!((at(&r, "in").y - 1.25).abs() < 0.02, "{}", at(&r, "in"));
}

#[test]
fn a_ball_rolls_over_the_edges_inside_a_flat_floor() {
    let tiles: Vec<_> = (0..40)
        .map(|i| level([-2.0, 2.0], [i as f32 * 0.5, i as f32 * 0.5 + 0.5], 0.0))
        .collect();
    let path = model("tiles", &tiles);
    let entities = vec![
        solid("floor", [0.0; 3], "mesh", "f"),
        ball("ball", [0.0, 0.25, 0.3], json!({"velocity":[0,0,6]})),
    ];
    let mut r = runtime(world(&["physics.step"], &[("f", &path)], entities));
    let mut high = 0.0f32;
    for _ in 0..240 {
        steps(&mut r, 1, &[]);
        high = high.max(at(&r, "ball").y);
    }
    let p = at(&r, "ball");
    assert!(high < 0.256, "hopped to {high}");
    assert!(p.z > 7.0 && p.x.abs() < 0.01, "{p}");
}

fn walker(at: [f32; 3]) -> Value {
    json!({"id":"me","components":{"core.transform":{"position":at},
        "character.controller":{"response":0.0,"input":{"forward":"walk"}}}})
}

#[test]
fn a_character_climbs_the_stairs_of_a_mesh_and_stops_at_its_wall() {
    let mut quads = vec![level([-50.0, 50.0], [-50.0, 2.0], 0.0)];
    for i in 0..6 {
        let (z, y) = (2.0 + 0.3 * i as f32, 0.2 * i as f32);
        quads.push(upright([-2.0, 2.0], [y, y + 0.2], z));
        quads.push(level([-2.0, 2.0], [z, z + 0.3], y + 0.2));
    }
    quads.push(level([-2.0, 2.0], [3.8, 8.0], 1.2));
    quads.push(upright([-2.0, 2.0], [1.2, 4.0], 7.0));
    let path = model("stairs", &quads);
    let entities = vec![solid("house", [0.0; 3], "mesh", "h"), walker([0.0; 3])];
    let mut r = runtime(world(&["character.move"], &[("h", &path)], entities));
    steps(&mut r, 100, &[("walk", 1.0)]);
    let p = at(&r, "me");
    assert!(p.y.abs() < 2e-3 && p.z > 1.0, "{p}");
    steps(&mut r, 600, &[("walk", 1.0)]);
    let p = at(&r, "me");
    assert!((p.y - 1.2).abs() < 5e-3 && p.x.abs() < 5e-3, "{p}");
    assert!((p.z - (7.0 - 0.265)).abs() < 5e-3, "{p}");
    // The very large floor holds, far from its edges and middle.
    r.set_position("me", [37.0, 0.0, -41.0]);
    steps(&mut r, 240, &[("walk", 1.0)]);
    let p = at(&r, "me");
    assert!(p.y.abs() < 2e-3 && (p.x - 37.0).abs() < 2e-3, "{p}");
}

#[test]
fn a_hull_is_filled_for_characters_and_bodies() {
    let path = model("trough", &trough());
    for (shape, y) in [("mesh", 0.0), ("convex", 2.0)] {
        let entities = vec![
            solid("trough", [0.0; 3], shape, "t"),
            walker([0.0, 2.5, 0.0]),
        ];
        let mut r = runtime(world(&["character.move"], &[("t", &path)], entities));
        steps(&mut r, 240, &[]);
        assert!(
            (at(&r, "me").y - y).abs() < 5e-3,
            "{shape}: {}",
            at(&r, "me")
        );
    }
    // What begins inside is pushed out at the nearest side, the top.
    let entities = vec![
        solid("trough", [0.0; 3], "convex", "t"),
        ball("ball", [0.0, 1.5, 0.0], json!({})),
    ];
    let mut r = runtime(world(&["physics.step"], &[("t", &path)], entities));
    steps(&mut r, 600, &[]);
    assert!((at(&r, "ball").y - 2.25).abs() < 0.02, "{}", at(&r, "ball"));
}

#[test]
fn a_wall_of_a_mesh_stops_the_camera_from_either_side() {
    let path = model("wall", &[upright([-1.0, 1.0], [0.0, 3.0], 3.0)]);
    for turned in [false, true] {
        let mut wall = solid("wall", [0.0; 3], "mesh", "w");
        if turned {
            wall["components"]["core.transform"] = json!({"position":[0,0,6],"rotation":[0,1,0,0]});
        }
        let camera = json!({"id":"cam","components":{"core.transform":{"position":[0,10,0]},
            "render.camera":{"projection":{"kind":"perspective","fov_degrees":60},"near":0.05,"far":200,"viewport":[0,0,1,1],"active":true},
            "camera.follow":{"target":"hero","distance":6,"pitch":0,"look_height":1,"position_smoothing":0,
                "rotation_smoothing":0,"collision":{"radius":0.25,"recover":0.25}}}});
        let hero = json!({"id":"hero","components":{"core.transform":{}}});
        let entities = vec![hero, wall, camera];
        let mut r = runtime(world(&["camera.rig"], &[("w", &path)], entities));
        steps(&mut r, 1, &[]);
        let seen = call(&mut r, "camera", "inspect", json!({"id":"cam"}));
        assert_eq!(seen["hit"], "wall", "{seen}");
        let actual = seen["actual"].as_f64().unwrap();
        assert!((actual - 2.75).abs() < 1e-4, "{seen}");
    }
}

#[test]
fn sight_goes_through_the_hole_of_a_mesh_and_aims_at_its_surface() {
    // A wall with an opening over x = 0..1, y = 1..2.
    let quads = [
        upright([-2.0, 0.0], [0.0, 3.0], 0.0),
        upright([1.0, 3.0], [0.0, 3.0], 0.0),
        upright([0.0, 1.0], [0.0, 1.0], 0.0),
        upright([0.0, 1.0], [2.0, 3.0], 0.0),
    ];
    let path = model("window", &quads);
    let run = |x: f32, shape: &str| {
        let hero = json!({"id":"hero","tags":["player"],"components":{"core.transform":{"position":[x,0,0]}}});
        let eye = json!({"id":"eye","components":{"core.transform":{"position":[0,1.6,0]},
            "render.camera":{"projection":{"kind":"perspective","fov_degrees":60},"near":0.05,"far":200,"viewport":[0,0,1,1],"active":true}}});
        let target = |aim: Value| json!({"range":5.0,"event":"talk","aim":aim});
        let mut wall = solid("window", [0.0, 0.0, -1.5], shape, "w");
        wall["components"]["interact.target"] = target(json!({}));
        let button = json!({"id":"button","components":{"core.transform":{"position":[x,1.6,-3]},
            "interact.target":target(json!({"size":[0.2,0.2,0.2]}))}});
        let mut w = world(
            &["interact.focus"],
            &[("w", &path)],
            vec![hero, eye, wall, button],
        );
        w.relations =
            serde_json::from_value(json!([{"kind":"parent","source":"eye","target":"hero"}]))
                .unwrap();
        w.resources.insert(
            "behavior.program".into(),
            json!({"variables":{},"rules":[],
            "events":{"talk":{"fields":{"interactor":"text","target":"text"}}}}),
        );
        w.capabilities.insert("behavior".into(), 1);
        w.systems.push("behavior.execute".into());
        let mut r = runtime(w);
        steps(&mut r, 1, &[]);
        let seen = call(&mut r, "interact", "inspect", json!({"id":"hero"}));
        let why = |id: &str| {
            let mut all = seen["targets"].as_array().unwrap().iter();
            let found = all.find(|t| t["id"] == id).unwrap();
            found["reason"].as_str().unwrap_or_default().to_owned()
        };
        (why("window"), why("button"))
    };
    let off = "the interactor's view is not on it (aim)";
    assert_eq!(run(0.5, "mesh"), (off.into(), String::new()));
    let hidden = "window is in the way (aim)";
    assert_eq!(run(-0.5, "mesh"), (String::new(), hidden.into()));
}

#[test]
fn what_cannot_be_a_collider_is_refused() {
    let path = model("trough", &trough());
    let flat = model("flat", &[level([0.0, 1.0], [0.0, 1.0], 0.0)]);
    let models = [("t", &path), ("flat", &flat)];
    let build = |systems: &[&str], entity: Value| {
        let w = world(systems, &models, vec![entity]);
        let made = WorldRuntime::new(w, 1, installed_registry());
        format!("{:#}", made.err().expect("refused"))
    };
    for shape in ["mesh", "convex"] {
        let named = |mesh: &str| solid("a", [0.0; 3], shape, mesh);
        let error = build(&[], named("nothing"));
        assert!(error.contains("unknown mesh 'nothing'"), "{error}");
        let mut sensor = named("t");
        sensor["components"]["physics.collider"]["sensor"] = json!(true);
        let error = build(&["physics.step"], sensor);
        assert!(error.contains("cannot be a sensor"), "{error}");
        let mut body = named("t");
        body["components"]["physics.body"] = json!({});
        let error = build(&["physics.step"], body);
        assert!(error.contains("a moves"), "{error}");
        let mut moving = named("t");
        moving["components"]["core.motion"] = json!({"velocity":[1,0,0]});
        let error = build(&["motion.integrate"], moving);
        assert!(error.contains("a moves"), "{error}");
        assert!(!build(&[], named("")).is_empty());
    }
    let error = build(&["physics.step"], solid("a", [0.0; 3], "convex", "flat"));
    assert!(error.contains("hull of the model is flat"), "{error}");
    let many: Vec<_> = (0..10_001)
        .map(|i| level([0.0, 1.0], [i as f32, i as f32 + 1.0], 0.0))
        .collect();
    let many = model("many", &many);
    let w = world(
        &["physics.step"],
        &[("m", &many)],
        vec![solid("a", [0.0; 3], "mesh", "m")],
    );
    let error = format!(
        "{:#}",
        WorldRuntime::new(w, 1, installed_registry()).err().unwrap()
    );
    assert!(error.contains("at most 20000 triangles"), "{error}");
    // Edges that are cut count too.
    let mut huge = solid("a", [0.0; 3], "mesh", "t");
    huge["components"]["core.transform"]["scale"] = json!([9000, 1, 9000]);
    let w = world(
        &["character.move"],
        &[("t", &path)],
        vec![huge, walker([0.0; 3])],
    );
    let error = format!(
        "{:#}",
        WorldRuntime::new(w, 1, installed_registry()).err().unwrap()
    );
    assert!(error.contains("65536 triangles"), "{error}");
}
