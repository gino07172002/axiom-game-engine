use axiom_action::{simulation::Simulation, Session};
use axiom_core::{
    gameplay::RuntimeCommand, local::Target, ContentPackage, CoreEdit, Edit, Request, Store, World,
};
use axiom_official::installed_registry;
use axiom_plugin_action::ActionSystem;
use axiom_runtime::{
    scenario,
    world::{ControlFlags, RuntimeSystem},
    ActionMap, WorldRuntime,
};
use serde_json::json;
use std::collections::BTreeMap;

fn source() -> World {
    ContentPackage::load(
        concat!(env!("CARGO_MANIFEST_DIR"), "/../../content/action"),
        &installed_registry().authoring,
    )
    .unwrap()
    .world
}
fn idle() -> World {
    let mut w = source();
    w.prefabs
        .get_mut("sentinel")
        .unwrap()
        .components
        .get_mut("action.actor")
        .unwrap()["ai"] = json!(false);
    w
}
fn command(r: &mut WorldRuntime, name: &str) {
    r.command(&RuntimeCommand::Call {
        capability: "action".into(),
        action: name.into(),
        args: json!({}),
    })
    .unwrap();
}
fn steps(r: &mut WorldRuntime, ticks: u32) {
    for _ in 0..ticks {
        r.step(&ActionMap::default());
    }
}
#[test]
fn normal_package_runs_combo_dodge_enemy_and_actual_imported_clips() {
    let scenario = serde_json::from_str(include_str!(
        "../../../examples/action-functional.scenario.json"
    ))
    .unwrap();
    let result = scenario::run(source(), 1, installed_registry(), scenario).unwrap();
    assert_eq!(result["ok"], true);
}
#[test]
fn native_input_edges_move_follow_camera_and_drive_synced_animation_and_audio() {
    let mut r = WorldRuntime::new(idle(), 1, installed_registry()).unwrap();
    let before = r.state().transforms[r.state().compiled.indices["camera"]].clone();
    let input = ActionMap(BTreeMap::from([("move_x".into(), 1.0)]));
    for _ in 0..20 {
        r.step(&input);
    }
    let hero = r.state().compiled.indices["hero"];
    assert!(r.state().transforms[hero].as_ref().unwrap().position[0] > 0.5);
    assert_ne!(
        r.state().transforms[r.state().compiled.indices["camera"]],
        before
    );
    let attack = ActionMap([("attack".into(), 1.0)].into());
    r.step(&attack);
    assert_eq!(
        r.observation().metrics["animation"]["players"]["hero"]["clip"],
        "slash1"
    );
    let mut source = r.state().compiled.source.clone();
    source.capabilities.insert("save".into(), 1);
    r.reconcile(source, 3).unwrap();
    assert!(r.checkpoint().is_err());
    for _ in 0..75 {
        r.step(&attack);
    }
    assert_eq!(r.observation().metrics["action"]["stats"]["attacks"], 1);
    assert!(
        r.observation().metrics["audio"]["emitted"]
            .as_u64()
            .unwrap()
            > 0
    );
    let frame = r.render_frame();
    assert_eq!(frame.meshes.len(), 4);
    r.assert_valid().unwrap();
}
#[test]
fn unrelated_reload_preserves_timeline_and_sequence_change_restarts_it() {
    let mut r = WorldRuntime::new(idle(), 1, installed_registry()).unwrap();
    command(&mut r, "attack");
    steps(&mut r, 20);
    let mut w = r.state().compiled.source.clone();
    w.title = "Edited label".into();
    r.reconcile(w, 2).unwrap();
    steps(&mut r, 1);
    assert_eq!(r.system::<ActionSystem>().unwrap().sim.tick, r.state().tick);
    assert_eq!(r.observation().metrics["action"]["hero"]["elapsed"], 21);
    assert_eq!(
        r.observation().metrics["animation"]["players"]["hero"]["clip"],
        "slash1"
    );
    let mut w = r.state().compiled.source.clone();
    w.resources.get_mut("action.abilities").unwrap()["abilities"]["slash2"]["cost"] = json!(14);
    r.reconcile(w, 3).unwrap();
    assert_eq!(
        r.observation().metrics["action"]["hero"]["ability"],
        serde_json::Value::Null
    );
    assert_eq!(r.observation().metrics["action"]["stats"]["attacks"], 0);
    steps(&mut r, 1);
    assert_eq!(
        r.observation().metrics["animation"]["players"]["hero"]["clip"],
        "idle"
    );
}
#[test]
fn timeline_preview_is_atomic_and_invalid_clip_activation_retains_the_previous_world() {
    let registry = installed_registry();
    let w = idle();
    let mut store = Store::memory_with(registry.authoring.clone(), w.clone()).unwrap();
    let mut r = WorldRuntime::new(w, 1, registry).unwrap();
    let field = |field: &str, value| {
        Edit::Core(CoreEdit::SetField {
            target: Target::Resource {
                id: "action.abilities".into(),
            },
            field: field.into(),
            value,
        })
    };
    let err = store
        .execute(Request::Preview {
            expected_rev: Some(1),
            edits: vec![field(
                "/abilities/slash2/dodge_window",
                json!({"start":50,"end":90}),
            )],
        })
        .unwrap_err();
    assert_eq!(
        axiom_core::error_response(&err)["diagnostics"][0]["path"],
        "/resources/action.abilities/abilities/slash2/dodge_window"
    );
    assert_eq!(store.revision().unwrap(), 1);
    store
        .apply(
            Some(1),
            vec![field("/abilities/slash2/clip", json!("missing"))],
        )
        .unwrap();
    let (rev, w) = store.current().unwrap();
    assert!(r.reconcile(w, rev).is_err());
    assert_eq!(r.rev, 1);
    assert_eq!(r.requested_rev, 2);
    r.assert_valid().unwrap();
}
#[test]
fn replacing_asset_and_fixed_frame_batches_preserve_simulation_results() {
    let w = idle();
    let mut a = WorldRuntime::new(w.clone(), 1, installed_registry()).unwrap();
    let mut b = WorldRuntime::new(w, 1, installed_registry()).unwrap();
    for frame in 0..120 {
        if frame == 0 {
            command(&mut a, "attack");
            command(&mut b, "attack");
        }
        steps(&mut a, 2);
        // A slower presentation can batch four fixed steps.
        if frame % 2 == 1 {
            steps(&mut b, 4);
        }
    }
    assert_eq!(
        a.observation().metrics["action"],
        b.observation().metrics["action"]
    );
    let mut w = a.state().compiled.source.clone();
    let lib = w.resources.get_mut("animation.library").unwrap();
    lib["assets"]["alternate"] = lib["assets"]["sentinel"].clone();
    w.entity_mut("hero")
        .unwrap()
        .set(
            "animation.player",
            json!({"asset":"alternate","clip":"idle"}),
        )
        .unwrap();
    a.reconcile(w, 2).unwrap();
    command(&mut a, "dodge");
    steps(&mut a, 2);
    assert_eq!(
        a.observation().metrics["animation"]["players"]["hero"]["clip"],
        "dodge"
    );
}

fn exploration(position: [f32; 3]) -> World {
    let mut w = source();
    w.entities.retain(|e| !e.id.starts_with("enemy/"));
    for scene in &mut w.scenes {
        scene.entities.retain(|id| !id.starts_with("enemy/"));
    }
    set_position(&mut w, "hero", position);
    w.resources.get_mut("action.session").unwrap()["obstacles"] = json!([]);
    w
}

fn add_decks(w: &mut World, ramp: bool) {
    w.resources.insert(
        "nav.walkable_surfaces".into(),
        json!({
            "floors": [
                {"id":"lower","y":0,"min":[-7,-7],"max":[7,7]},
                {"id":"upper","y":4,"min":[-7,-7],"max":[7,7]}
            ],
            "ramps": if ramp { json!([{
                "id":"ramp","min":[0,-1],"max":[4,1],
                "start":[0,0,0],"end":[4,4,0],"max_step_delta":0.2
            }]) } else { json!([]) }
        }),
    );
}

fn position(r: &WorldRuntime, id: &str) -> [f32; 3] {
    r.state().transforms[r.state().compiled.indices[id]]
        .as_ref()
        .unwrap()
        .position
}

fn set_position(w: &mut World, id: &str, position: [f32; 3]) {
    w.entity_mut(id)
        .unwrap()
        .components
        .get_mut("core.transform")
        .unwrap()["position"] = json!(position);
}

fn walk_x(r: &mut WorldRuntime, ticks: u32) {
    let input = ActionMap([("move_x".into(), 1.0)].into());
    for _ in 0..ticks {
        r.step(&input);
    }
}

#[test]
fn move_suppression_stops_action_walking_and_dodge_travel_until_cleared() {
    let mut r = WorldRuntime::new(idle(), 1, installed_registry()).unwrap();
    let start = position(&r, "hero");
    r.edit_state((), |s, ()| {
        s.set_control_suppressed("hero", ControlFlags::MOVE, true)
    })
    .unwrap();
    walk_x(&mut r, 2);
    assert_eq!(position(&r, "hero"), start);
    command(&mut r, "dodge");
    walk_x(&mut r, 2);
    assert_eq!(position(&r, "hero"), start);
    assert_eq!(r.observation().metrics["action"]["stats"]["rolls"], 1);
    r.edit_state((), |s, ()| {
        s.set_control_suppressed("hero", ControlFlags::MOVE, false)
    })
    .unwrap();
    steps(&mut r, 1);
    assert_ne!(position(&r, "hero"), start);
}

#[test]
fn targeting_suppression_prevents_and_drops_action_lock() {
    let mut w = idle();
    w.entities
        .retain(|e| e.id != "enemy/left" && e.id != "enemy/right");
    w.scenes[0]
        .entities
        .retain(|id| id != "enemy/left" && id != "enemy/right");
    set_position(&mut w, "hero", [0.0, 0.0, 0.0]);
    set_position(&mut w, "enemy/guard", [0.0, 0.0, 2.0]);
    let mut r = WorldRuntime::new(w, 1, installed_registry()).unwrap();
    let lock = |r: &WorldRuntime| r.observation().metrics["action"]["target"].clone();
    command(&mut r, "lock");
    assert_eq!(lock(&r)["id"], "enemy/guard");
    r.edit_state((), |s, ()| {
        s.set_control_suppressed("enemy/guard", ControlFlags::TARGETABLE, true)
    })
    .unwrap();
    steps(&mut r, 1);
    assert!(lock(&r).is_null());
    command(&mut r, "lock");
    assert!(lock(&r).is_null());
    let input = ActionMap([("lock".into(), 1.0)].into());
    r.step(&input);
    assert!(lock(&r).is_null());
    r.edit_state((), |s, ()| {
        s.set_control_suppressed("enemy/guard", ControlFlags::TARGETABLE, false)
    })
    .unwrap();
    command(&mut r, "lock");
    assert_eq!(lock(&r)["id"], "enemy/guard");
}

#[test]
fn look_at_suppression_preserves_the_action_heros_facing_while_walking() {
    let mut r = WorldRuntime::new(idle(), 1, installed_registry()).unwrap();
    let hero = r.state().compiled.indices["hero"];
    let start = r.state().transforms[hero].clone().unwrap();
    r.edit_state((), |s, ()| {
        s.set_control_suppressed("hero", ControlFlags::LOOK_AT, true)
    })
    .unwrap();
    walk_x(&mut r, 2);
    let walking = r.state().transforms[hero].as_ref().unwrap();
    assert_ne!(walking.position, start.position);
    assert_eq!(walking.rotation, start.rotation);
    r.edit_state((), |s, ()| {
        s.set_control_suppressed("hero", ControlFlags::LOOK_AT, false)
    })
    .unwrap();
    walk_x(&mut r, 1);
    assert_ne!(
        r.state().transforms[hero].as_ref().unwrap().rotation,
        start.rotation
    );
}

#[test]
fn orbit_clamps_on_both_decks_and_recovers_only_on_fixed_steps() {
    for (height, wall_z) in [(0.0, 2.0), (4.0, 3.5)] {
        let mut world = exploration([0.0, height, 0.0]);
        add_decks(&mut world, false);
        for (id, active) in [("walls", true), ("inactive", false)] {
            world.scenes.push(
                serde_json::from_value(json!({
                    "id":id,"active":active,"entities":[]
                }))
                .unwrap(),
            );
        }
        let session = world.resources.get_mut("action.session").unwrap();
        session["camera_tuning"] = json!({
            "orbit":{"pitch":0.1,"min_pitch":-0.8,"max_pitch":0.55},
            "obstruction":{"clearance":0.2,"recovery":0.25}
        });
        session["obstacles"] = json!([
            {"min":[-1,2],"max":[1,2.3],"min_y":0,"max_y":3,"scene":"walls"},
            {"min":[-1,3.5],"max":[1,3.8],"min_y":4,"max_y":7,"scene":"walls"},
            {"min":[-1,0.9],"max":[1,1.1],"scene":"inactive"}
        ]);
        let mut r = WorldRuntime::new(world, 1, installed_registry()).unwrap();
        let clamped = position(&r, "camera");
        assert!((clamped[2] - (wall_z - 0.2)).abs() < 1e-5, "{clamped:?}");
        assert!((clamped[1] - (height + 1.0 + clamped[2] * 0.1_f32.tan())).abs() < 1e-5);
        assert!((camera_metric(&r, "clamp_distance") - clamped[2] / 0.1_f32.cos()).abs() < 1e-5);
        assert_eq!(camera_metric(&r, "distance"), 5.5);

        r.set_active_scenes(Some(&["court".into()]));
        steps(&mut r, 1);
        let recovering = position(&r, "camera");
        let clear_z = 5.5_f32.hypot(2.2) * 0.1_f32.cos();
        assert!((recovering[2] - (clamped[2] + (clear_z - clamped[2]) * 0.25)).abs() < 1e-5);
        command(&mut r, "lock");
        assert_eq!(position(&r, "camera"), recovering);

        let mut edited = r.state().compiled.source.clone();
        edited.title = "Orbit reload".into();
        r.reconcile(edited, 2).unwrap();
        assert_eq!(position(&r, "camera"), recovering);
        steps(&mut r, 40);
        assert!((position(&r, "camera")[2] - clear_z).abs() < 1e-5);

        r.set_active_scenes(Some(&["court".into(), "walls".into()]));
        steps(&mut r, 1);
        assert_eq!(position(&r, "camera"), clamped);

        // A downward boom crosses the surface on each deck before reaching the wall.
        r.pointer(0.0, -1000.0);
        steps(&mut r, 1);
        assert!((camera_metric(&r, "pitch") + 0.8).abs() < 1e-5);
        assert!((position(&r, "camera")[1] - height - 0.2).abs() < 1e-5);
    }
}

fn camera_metric(r: &WorldRuntime, key: &str) -> f32 {
    r.observation().metrics["action"]["camera"][key]
        .as_f64()
        .unwrap() as f32
}

#[test]
fn orbit_pitch_and_zoom_transfer_and_legacy_camera_keeps_its_bits() {
    let mut planar = idle();
    planar.resources.get_mut("action.session").unwrap()["obstacles"] =
        json!([{"min":[-1,4.5],"max":[1,5]}]);
    let mut legacy = WorldRuntime::new(planar.clone(), 1, installed_registry()).unwrap();
    legacy.pointer(0.0, 800.0);
    steps(&mut legacy, 1);
    assert_eq!(
        position(&legacy, "camera").map(f32::to_bits),
        [0.0_f32, 3.2, 7.5].map(f32::to_bits)
    );
    let camera = legacy.state().transforms[legacy.state().compiled.indices["camera"]]
        .as_ref()
        .unwrap();
    let eye = glam::Vec3::new(0.0, 3.2, 7.5);
    let legacy_rotation = glam::Quat::from_mat4(
        &glam::Mat4::look_at_rh(eye, glam::Vec3::new(0.0, 1.0, 2.0), glam::Vec3::Y).inverse(),
    )
    .normalize();
    assert_eq!(
        camera.rotation.map(f32::to_bits),
        legacy_rotation.to_array().map(f32::to_bits)
    );
    assert!(legacy.observation().metrics["action"]
        .get("camera")
        .is_none());

    planar.resources.get_mut("action.session").unwrap()["camera_tuning"] =
        json!({"obstruction":{}});
    let obstructed = WorldRuntime::new(planar, 1, installed_registry()).unwrap();
    assert!((position(&obstructed, "camera")[2] - 4.32).abs() < 1e-5);

    let mut world = idle();
    world.capabilities.insert("save".into(), 1);
    let session = world.resources.get_mut("action.session").unwrap();
    session["camera_tuning"] = json!({
        "orbit":{"min_pitch":-0.4,"max_pitch":0.65},"zoom_ease":0.5
    });
    let mut runtime = WorldRuntime::new(world, 1, installed_registry()).unwrap();
    assert!((camera_metric(&runtime, "pitch") - 2.2_f32.atan2(5.5)).abs() < 1e-5);
    runtime.pointer(-100.0, 1000.0);
    runtime.step(&ActionMap([("zoom".into(), -1.0)].into()));
    assert!((camera_metric(&runtime, "pitch") - 0.65).abs() < 1e-5);
    assert!((camera_metric(&runtime, "distance") - 4.95).abs() < 1e-5);
    let before = position(&runtime, "camera");
    let mut edited = runtime.state().compiled.source.clone();
    edited.title = "Reloaded orbit".into();
    runtime.reconcile(edited, 2).unwrap();
    assert_eq!(position(&runtime, "camera"), before);
    assert!((camera_metric(&runtime, "target_distance") - 4.4).abs() < 1e-5);
    assert!((camera_metric(&runtime, "pitch") - 0.65).abs() < 1e-5);
    assert!(!runtime
        .system::<ActionSystem>()
        .unwrap()
        .checkpoint_supported());
    let error = runtime.checkpoint().err().unwrap();
    assert!(
        format!("{error:#}").contains("does not implement checkpoints"),
        "{error:#}"
    );
}

#[test]
fn invalid_orbit_and_obstruction_tuning_is_rejected_at_authoring() {
    for (tuning, field) in [
        (
            json!({"orbit":{"min_pitch":0.5,"max_pitch":0.3}}),
            "camera_tuning.orbit",
        ),
        (json!({"orbit":{"min_pitch":-1.6}}), "camera_tuning.orbit"),
        (json!({"orbit":{"pitch":1.45}}), "camera_tuning.orbit"),
        (
            json!({"obstruction":{"clearance":0}}),
            "camera_tuning.obstruction",
        ),
        (
            json!({"obstruction":{"recovery":1.01}}),
            "camera_tuning.obstruction",
        ),
    ] {
        let mut world = idle();
        world.resources.get_mut("action.session").unwrap()["camera_tuning"] = tuning;
        let error = Store::memory_with(installed_registry().authoring, world)
            .err()
            .unwrap();
        assert!(format!("{error:#}").contains(field), "{error:#}");
    }
}

#[test]
fn headless_ramp_traverses_overlapping_decks_in_both_directions() {
    let mut world = exploration([-1.0, 0.0, 0.0]);
    add_decks(&mut world, true);
    let scenario = serde_json::from_value(json!({
        "ticks":370,
        "inputs":[
            {"tick":0,"actions":{"move_x":1}},
            {"tick":185,"actions":{"move_x":-1}}
        ],
        "commands":[
            {"tick":95,"operation":{"op":"assert","assertion":
                {"kind":"position","entity":"hero","axis":1,"min":2,"max":2.02}}},
            {"tick":185,"operation":{"op":"assert","assertion":
                {"kind":"position","entity":"hero","axis":1,"min":4,"max":4}}},
            {"tick":185,"operation":{"op":"assert","assertion":
                {"kind":"position","entity":"camera","axis":1,"min":7.19,"max":7.21}}},
            {"tick":275,"operation":{"op":"assert","assertion":
                {"kind":"position","entity":"hero","axis":1,"min":2,"max":2.02}}}
        ],
        "assertions":[
            {"kind":"finite"},
            {"kind":"position","entity":"hero","axis":0,"min":-1.01,"max":-0.99},
            {"kind":"equals","pointer":"/action/hero_y","value":0.0}
        ]
    }))
    .unwrap();
    let result = scenario::run(world, 1, installed_registry(), scenario).unwrap();
    assert_eq!(result["ok"], true);
    assert_eq!(
        result["intermediate_assertions"].as_array().unwrap().len(),
        4
    );
}

#[test]
fn blocker_activation_and_clearance_use_the_proposed_height_in_the_same_tick() {
    for (height_field, height, advances) in [("min_y", 3.25, false), ("max_y", 1.5, true)] {
        let mut world = exploration([1.49, 1.49, 0.0]);
        add_decks(&mut world, true);
        let mut wall = json!({"min":[1.77,-1],"max":[2,1]});
        wall[height_field] = json!(height);
        world.resources.get_mut("action.session").unwrap()["obstacles"] = json!([wall]);
        let mut r = WorldRuntime::new(world, 1, installed_registry()).unwrap();
        assert_eq!(
            r.system::<ActionSystem>()
                .unwrap()
                .sim
                .session
                .obstacles
                .len(),
            usize::from(advances)
        );
        walk_x(&mut r, 1);
        let [x, y, _] = position(&r, "hero");
        assert_eq!(x > 1.5, advances);
        assert_eq!(y, x);
        r.assert_valid().unwrap();
    }
}

#[test]
fn identical_xz_blockers_are_filtered_by_floor_and_active_scene() {
    for (y, other_scene, own_scene) in [(0.0, "upper", "lower"), (4.0, "lower", "upper")] {
        let mut w = exploration([-1.0, y, 0.0]);
        add_decks(&mut w, false);
        for id in ["lower", "upper"] {
            w.scenes.push(
                serde_json::from_value(json!({
                    "id":id,"entities":[],"active":true
                }))
                .unwrap(),
            );
        }
        w.resources.get_mut("action.session").unwrap()["obstacles"] = json!([
            {"min":[0,-1],"max":[0.4,1],"min_y":0,"max_y":2,"scene":"lower"},
            {"min":[0,-1],"max":[0.4,1],"min_y":4,"max_y":6,"scene":"upper"}
        ]);
        let mut r = WorldRuntime::new(w, 1, installed_registry()).unwrap();
        r.set_active_scenes(Some(&[own_scene.into(), other_scene.into()]));
        walk_x(&mut r, 40);
        assert!(position(&r, "hero")[0] <= -0.27);
        r.set_active_scenes(Some(&[other_scene.into()]));
        walk_x(&mut r, 40);
        assert!(position(&r, "hero")[0] > 0.67);
        assert_eq!(position(&r, "hero")[1], y);
        r.assert_valid().unwrap();
    }
}

#[test]
fn spatial_spawn_uses_the_nearest_clear_exit_and_elevation_survives_reload() {
    let mut w = exploration([0.0, 4.0, 0.0]);
    add_decks(&mut w, false);
    w.resources.get_mut("action.session").unwrap()["obstacles"] =
        json!([{"min":[-0.2,-0.5],"max":[0.8,0.5],"min_y":4,"max_y":6}]);
    let mut r = WorldRuntime::new(w, 1, installed_registry()).unwrap();
    let p = position(&r, "hero");
    assert!((-0.471..=-0.47).contains(&p[0]), "{p:?}");
    assert_eq!([p[1], p[2]], [4.0, 0.0]);
    let mut w = r.state().compiled.source.clone();
    w.title = "Updated".into();
    r.reconcile(w, 2).unwrap();
    assert_eq!(position(&r, "hero"), p);
    r.assert_valid().unwrap();
}

#[test]
fn elevated_camera_clamps_before_a_near_thin_wall_only_when_it_is_active() {
    let mut w = exploration([0.0, 4.0, 0.0]);
    add_decks(&mut w, false);
    w.scenes.push(
        serde_json::from_value(json!({
            "id":"walls","entities":[],"active":false
        }))
        .unwrap(),
    );
    w.resources.get_mut("action.session").unwrap()["obstacles"] = json!([
        {"min":[-0.15,0.31],"max":[0.15,0.32],"min_y":0,"max_y":3},
        {"min":[-0.15,0.31],"max":[0.15,0.32],"min_y":5,"max_y":6,"scene":"walls"}
    ]);
    let mut r = WorldRuntime::new(w, 1, installed_registry()).unwrap();
    assert_eq!(position(&r, "camera"), [0.0, 7.2, 5.5]);
    r.set_active_scenes(Some(&["walls".into()]));
    steps(&mut r, 1);
    let eye = position(&r, "camera");
    assert!(eye[2] > 0.0 && eye[2] < 0.31, "{eye:?}");
    assert!(eye[1] > 5.0 && eye[1] < 5.124, "{eye:?}");
    r.assert_valid().unwrap();
}

fn elevated_duel(hero_x: f32, enemy_x: f32, wall_active: bool) -> World {
    let mut w = source();
    w.entities
        .retain(|e| e.id != "enemy/left" && e.id != "enemy/right");
    w.scenes[0]
        .entities
        .retain(|id| id != "enemy/left" && id != "enemy/right");
    set_position(&mut w, "hero", [hero_x, 4.0, 0.0]);
    set_position(&mut w, "enemy/guard", [enemy_x, 0.0, 0.0]);
    add_decks(&mut w, false);
    w.scenes.push(
        serde_json::from_value(json!({"id":"wall","entities":[],"active":wall_active})).unwrap(),
    );
    w.resources.get_mut("action.session").unwrap()["obstacles"] = json!([
        {"min":[0,-7],"max":[0.1,7],"min_y":0,"max_y":2,"scene":"wall"}
    ]);
    w
}

#[test]
fn m3a_ground_enemy_cannot_walk_through_a_wall_below_the_hero() {
    let w = elevated_duel(3.0, -2.5, true);
    let mut r = WorldRuntime::new(w, 1, installed_registry()).unwrap();
    steps(&mut r, 500);
    let [x, y, _] = position(&r, "enemy/guard");
    assert!(
        (-0.31..=-0.29).contains(&x),
        "ground enemy crossed the wall: {x}"
    );
    assert_eq!(y, 0.0);
    assert_eq!(r.observation().metrics["action"]["stats"]["hits"], 0);
    r.assert_valid().unwrap();
}

#[test]
fn m3a_ground_wall_blocks_an_enemy_hit_after_windup_begins() {
    // Let an attack wind up with a clear segment, then close it before the active window.
    let w = elevated_duel(0.55, -0.45, false);
    let mut r = WorldRuntime::new(w, 1, installed_registry()).unwrap();
    steps(&mut r, 1);
    assert_eq!(r.observation().metrics["action"]["stats"]["attacks"], 1);
    r.set_active_scenes(Some(&["court".into(), "wall".into()]));
    steps(&mut r, 150);
    assert_eq!(r.observation().metrics["action"]["stats"]["attacks"], 1);
    assert_eq!(r.observation().metrics["action"]["stats"]["hits"], 0);
    r.assert_valid().unwrap();
}

#[test]
fn m3a_max_scene_index_blocks_movement_until_a_later_placement_succeeds() {
    let mut w = exploration([0.0, 0.0, 0.0]);
    for i in 0..127 {
        w.scenes.push(
            serde_json::from_value(json!({
                "id":format!("walls/{i}"),"entities":[],"active":false
            }))
            .unwrap(),
        );
    }
    let mut obstacles = vec![json!({"min":[-1,-1],"max":[1,1],"scene":"walls/126"}); 127];
    obstacles.push(json!({"min":[-7,-7],"max":[7,7],"scene":"walls/126"}));
    w.resources.get_mut("action.session").unwrap()["obstacles"] = json!(obstacles);
    let mut r = WorldRuntime::new(w, 1, installed_registry()).unwrap();

    r.set_active_scenes(Some(&["court".into(), "walls/126".into()]));
    walk_x(&mut r, 50);
    assert_eq!(position(&r, "hero"), [0.0, 0.0, 0.0]);
    assert_eq!(
        r.observation().metrics["action"]["placement_blocked"],
        true,
        "{}",
        r.observation().metrics["action"]
    );
    r.assert_valid().unwrap();

    r.set_active_scenes(Some(&[
        "court".into(),
        "walls/126".into(),
        "walls/0".into(),
    ]));
    assert_eq!(
        r.observation().metrics["action"]["placement_blocked"],
        true,
        "{}",
        r.observation().metrics["action"]
    );

    r.set_active_scenes(Some(&["court".into()]));
    // Collision follows a scene switch at the next fixed step.
    steps(&mut r, 1);
    assert!(r.observation().metrics["action"]["placement_blocked"].is_null());
    walk_x(&mut r, 50);
    assert!(position(&r, "hero")[0] > 1.4);
    r.assert_valid().unwrap();
}

#[test]
fn m3a_scene_switch_moves_hero_to_nearest_safe_point_and_updates_the_frame() {
    let mut w = unplaceable_wall_scene();
    w.resources.get_mut("action.session").unwrap()["obstacles"] = json!([
        {"min":[-0.2,-0.5],"max":[0.8,0.5],"min_y":0,"max_y":2,"scene":"blocked"}
    ]);
    let mut r = WorldRuntime::new(w, 1, installed_registry()).unwrap();
    let instances = r.render_frame().instances.len();

    r.set_active_scenes(Some(&["court".into(), "blocked".into()]));

    assert_eq!(r.state().active_scene_flags(), [true, true]);
    assert!(r.state().compiled.enabled[r.state().compiled.indices["court/walls"]]);
    assert!(r.render_frame().instances.len() > instances);
    // Collision follows a scene switch at the next fixed step.
    steps(&mut r, 1);
    let p = position(&r, "hero");
    assert!((-0.471..=-0.47).contains(&p[0]), "{p:?}");
    assert_eq!([p[1], p[2]], [0.0, 0.0]);
    assert_eq!(position(&r, "camera")[0], p[0]);
    assert!(r.observation().metrics["action"]["placement_blocked"].is_null());
    r.assert_valid().unwrap();
}

#[test]
fn runtime_state_scene_switch_matches_the_host_and_remaps_on_reload() {
    let mut w = unplaceable_wall_scene();
    for scene in &mut w.scenes {
        scene.exclusive_group = Some("variant".into());
    }
    let mut service = WorldRuntime::new(w.clone(), 1, installed_registry()).unwrap();
    let mut host = WorldRuntime::new(w.clone(), 1, installed_registry()).unwrap();
    let ids = [String::from("court"), String::from("blocked")];
    let invalid = [
        ids[0].clone(),
        String::from("unknown-scene"),
        ids[1].clone(),
    ];
    assert_eq!(service.state().active_scene_flags(), [true, false]);

    service
        .edit_state((ids,), |s, (ids,)| s.set_active_scenes(Some(&ids)))
        .unwrap();
    host.set_active_scenes(Some(&invalid));
    assert_eq!(service.state().active_scene_flags(), [false, true]);
    assert_eq!(
        service.state().active_scene_flags(),
        host.state().active_scene_flags()
    );
    assert_eq!(
        service.state().compiled.enabled,
        host.state().compiled.enabled
    );
    assert!(service.state().compiled.enabled[service.state().compiled.indices["court/walls"]]);
    assert_eq!(position(&service, "hero"), [0.0; 3]);
    assert!(service.observation().metrics["action"]["placement_blocked"].is_null());
    for r in [&mut service, &mut host] {
        steps(r, 1);
        assert_eq!(r.observation().metrics["action"]["placement_blocked"], true);
        assert_eq!(position(r, "hero"), [0.0; 3]);
    }

    w.scenes.reverse();
    service.reconcile(w, 2).unwrap();
    assert_eq!(service.state().active_scene_flags(), [true, false]);
    assert!(service.state().compiled.enabled[service.state().compiled.indices["court/walls"]]);
}

fn unplaceable_wall_scene() -> World {
    let mut w = exploration([0.0, 0.0, 0.0]);
    w.scenes[0].entities.retain(|id| id != "court/walls");
    // Gameplay scene switches are exclusive, so the walled variant repeats the court.
    let mut entities = w.scenes[0].entities.clone();
    entities.push("court/walls".into());
    w.scenes.push(
        serde_json::from_value(json!({"id":"blocked","entities":entities,"active":false})).unwrap(),
    );
    w.resources.get_mut("action.session").unwrap()["obstacles"] =
        json!([{"min":[-7,-7],"max":[7,7],"min_y":0,"max_y":2,"scene":"blocked"}]);
    w
}

fn behavior_wall_scene() -> World {
    let mut w = unplaceable_wall_scene();
    w.capabilities.insert("behavior".into(), 1);
    w.systems.push("behavior.execute".into());
    w.resources.get_mut("input.bindings").unwrap()["buttons"]["switch"] = json!("KeyT");
    w.resources.insert(
        "behavior.program".into(),
        json!({
            "variables":{"switches":0},
            "events":{"switch":{"fields":{}}},
            "inputs":{"switch":"switch"},
            "rules":[{"id":"switch","event":"switch","actions":[
                {"kind":"add","variable":"switches","value":{"kind":"literal","value":1}},
                {"kind":"scene","scene":"blocked"}
            ]}]
        }),
    );
    w
}

#[test]
fn m3a_blocked_scene_command_updates_visibility_collision_camera_and_observe() {
    let mut r = WorldRuntime::new(behavior_wall_scene(), 1, installed_registry()).unwrap();
    let camera = position(&r, "camera");
    let instances = r.render_frame().instances.len();

    let reply = r
        .command(&RuntimeCommand::Emit {
            event: "switch".into(),
            fields: BTreeMap::new(),
        })
        .unwrap();

    assert_eq!(reply["gameplay"]["variables"]["switches"], 1);
    assert_eq!(reply["gameplay"]["active_scenes"], json!(["blocked"]));
    assert_eq!(r.state().active_scene_flags(), [false, true]);
    assert!(r.state().compiled.enabled[r.state().compiled.indices["court/walls"]]);
    assert!(r.render_frame().instances.len() > instances);
    // Collision follows a scene switch at the next fixed step.
    steps(&mut r, 1);
    assert_ne!(position(&r, "camera"), camera);
    assert_eq!(
        r.observation().metrics["action"]["placement_blocked"],
        true,
        "{}",
        r.observation().metrics["action"]
    );
    assert_eq!(
        r.observation().metrics["action"]["placement_scene_ids"],
        json!(["blocked"])
    );
    walk_x(&mut r, 50);
    assert_eq!(position(&r, "hero"), [0.0, 0.0, 0.0]);
    r.assert_valid().unwrap();
}

#[test]
fn m3a_narrative_choice_advances_once_when_hero_placement_is_blocked() {
    let mut w = behavior_wall_scene();
    w.capabilities.insert("narrative".into(), 1);
    w.resources.insert(
        "narrative.graph".into(),
        json!({
            "start":"arrival","nodes":[
                {"id":"arrival","speaker":"hero","text":"arrival","choices":[
                    {"id":"enter","text":"enter","next":"inside"}
                ]},
                {"id":"inside","speaker":"hero","text":"inside","on_enter":[
                    {"kind":"emit","event":"switch"}
                ],"ending":"inside"}
            ]
        }),
    );
    let mut r = WorldRuntime::new(w, 1, installed_registry()).unwrap();
    let choose = RuntimeCommand::Choose {
        node: "arrival".into(),
        choice: "enter".into(),
    };

    let reply = r.command(&choose).unwrap();
    assert_eq!(reply["gameplay"]["node"], "inside");
    assert_eq!(reply["gameplay"]["variables"]["switches"], 1);
    // Collision follows a scene switch at the next fixed step.
    steps(&mut r, 1);
    assert_eq!(
        r.observation().metrics["action"]["placement_blocked"],
        true,
        "{}",
        r.observation().metrics["action"]
    );
    assert!(r.command(&choose).is_err());
    steps(&mut r, 2);
    assert_eq!(r.observation().metrics["gameplay"]["ending"], "inside");
    assert_eq!(
        r.observation().metrics["gameplay"]["variables"]["switches"],
        1
    );
    r.assert_valid().unwrap();
}

#[test]
fn m3a_title_reload_keeps_blocked_scene_and_hero_position() {
    let mut w = behavior_wall_scene();
    let mut r = WorldRuntime::new(w.clone(), 1, installed_registry()).unwrap();
    r.step(&ActionMap([("switch".into(), 1.0)].into()));
    assert_eq!(
        r.observation().metrics["action"]["placement_blocked"],
        true,
        "{}",
        r.observation().metrics["action"]
    );
    let hero = position(&r, "hero");
    let camera = position(&r, "camera");

    w.title = "Reloaded court".into();
    r.reconcile(w, 2).unwrap();

    assert_eq!(r.observation().rev, 2);
    assert_eq!(r.observation().activation, "applied");
    assert_eq!(r.state().active_scene_flags(), [false, true]);
    assert_eq!(position(&r, "hero"), hero);
    assert_eq!(position(&r, "camera"), camera);
    assert_eq!(
        r.observation().metrics["action"]["placement_blocked"],
        true,
        "{}",
        r.observation().metrics["action"]
    );
    r.assert_valid().unwrap();
}

#[test]
fn m3a_scene_override_keeps_its_floor_when_scenes_are_reordered_on_reload() {
    let mut w = exploration([0.0, 0.0, 0.0]);
    add_decks(&mut w, false);
    for (i, id) in ["lower", "upper"].into_iter().enumerate() {
        let mut deck = w.entity("court/floor").unwrap().clone();
        deck.id = format!("deck/{id}");
        deck.components.get_mut("core.transform").unwrap()["position"] =
            json!([0.0, i as f32 * 4.0 - 0.18, 0.0]);
        w.scenes.push(
            serde_json::from_value(json!({"id":id,"entities":[deck.id],"active":true})).unwrap(),
        );
        w.entities.push(deck);
        w.resources.get_mut("nav.walkable_surfaces").unwrap()["floors"][i]["scene"] = json!(id);
    }
    w.scenes[0].entities.retain(|id| id != "court/floor");
    w.entities.retain(|e| e.id != "court/floor");
    let mut r = WorldRuntime::new(w.clone(), 1, installed_registry()).unwrap();
    assert!(r.state().gameplay.is_none());
    r.set_active_scenes(Some(&["court".into(), "lower".into()]));
    steps(&mut r, 1);
    assert_eq!(position(&r, "hero"), [0.0, 0.0, 0.0]);
    let instances = r.render_frame().instances.len();

    w.scenes.swap(1, 2);
    r.reconcile(w, 2).unwrap();
    assert_eq!(position(&r, "hero"), [0.0, 0.0, 0.0]);
    assert!(r.state().compiled.enabled[r.state().compiled.indices["deck/lower"]]);
    assert!(!r.state().compiled.enabled[r.state().compiled.indices["deck/upper"]]);
    assert_eq!(r.render_frame().instances.len(), instances);
    steps(&mut r, 1);
    assert_eq!(r.state().active_scene_flags(), vec![true, false, true]);
    assert_eq!(position(&r, "hero"), [0.0, 0.0, 0.0]);
    r.assert_valid().unwrap();
}

#[test]
fn m3a_planar_validation_keeps_the_legacy_actor_diagnostic() {
    let w = exploration([0.0, 0.01, 0.0]);
    let err = axiom_action::validate_world(&w).unwrap_err();
    assert!(format!("{err:#}").contains("actors start alive on the xz plane"));
}

#[test]
fn legacy_planar_fixture_preserves_serialization_motion_and_unclamped_camera() {
    let packaged = source();
    let session: Session = packaged.resource("action.session").unwrap();
    let serialized: serde_json::Value =
        serde_json::from_str(&serde_json::to_string(&session).unwrap()).unwrap();
    assert_eq!(
        serialized["obstacles"],
        packaged.resources["action.session"]["obstacles"]
    );

    let mut w = exploration([0.0, 0.0, 0.0]);
    w.resources.get_mut("action.session").unwrap()["obstacles"] =
        json!([{"min":[0.5,-1],"max":[0.6,1]},{"min":[-1,0.4],"max":[1,0.5]}]);
    let mut r = WorldRuntime::new(w, 1, installed_registry()).unwrap();
    let mut reference = Simulation::new(&r.state().compiled).unwrap();
    for _ in 0..40 {
        reference.step(glam::Vec2::X);
        walk_x(&mut r, 1);
    }
    assert_eq!(r.observation().metrics["action"], reference.observation());
    let [x, y, z] = position(&r, "hero");
    assert!((0.19..=0.23).contains(&x), "{x}");
    assert_eq!([y, z], [0.0, 0.0]);
    assert_eq!(position(&r, "camera"), [x, 3.2, 5.5]);
    r.assert_valid().unwrap();
}
