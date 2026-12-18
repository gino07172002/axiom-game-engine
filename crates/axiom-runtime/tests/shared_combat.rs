use axiom_core::{gameplay::RuntimeCommand, ContentPackage, Entity, Health, Transform, World};
use axiom_official::installed_registry;
use axiom_runtime::{world::ControlFlags, ActionMap, WorldRuntime};
use serde_json::{json, Value};

fn world() -> World {
    ContentPackage::load(
        concat!(env!("CARGO_MANIFEST_DIR"), "/../../content/m4"),
        &installed_registry().authoring,
    )
    .unwrap()
    .world
}
fn position(w: &mut World, id: &str, p: [f32; 2]) {
    w.entities
        .iter_mut()
        .find(|e| e.id == id)
        .unwrap()
        .set(
            "core.transform",
            Transform {
                position: [p[0], 0.0, p[1]],
                ..Default::default()
            },
        )
        .unwrap();
}
fn actor(w: &mut World, id: &str, field: &str, value: Value) {
    let e = w.entity(id).unwrap();
    let mut def = w.resolved_components(e)["action.actor"].clone();
    def[field] = value;
    w.entities
        .iter_mut()
        .find(|e| e.id == id)
        .unwrap()
        .components
        .insert("action.actor".into(), def);
}
fn stage() -> World {
    let mut w = world();
    position(&mut w, "hero", [0.0, 0.0]);
    position(&mut w, "enemy/guard", [0.0, -1.5]);
    position(&mut w, "squad/soldier/4", [1.2, -1.5]);
    position(&mut w, "squad/soldier/5", [-1.2, -1.5]);
    actor(&mut w, "enemy/guard", "ai", json!(false));
    w
}
fn call(r: &mut WorldRuntime, cap: &str, action: &str, args: Value) -> Value {
    r.command(&RuntimeCommand::Call {
        capability: cap.into(),
        action: action.into(),
        args,
    })
    .unwrap()
}
fn step(r: &mut WorldRuntime, n: u32) {
    for _ in 0..n {
        r.step(&ActionMap::default());
        r.assert_valid().unwrap();
        assert!(
            r.state().events.fault.is_none(),
            "{:?}",
            r.state().events.fault
        );
    }
}
fn hp(r: &WorldRuntime, id: &str) -> f32 {
    r.state()
        .extension::<axiom_core::health::HealthColumn>(axiom_core::health::KEY)
        .unwrap()
        .value(r.state().compiled.indices[id])
        .unwrap()
}
fn raider(w: &mut World, p: [f32; 2], health: f32) {
    let mut e = Entity::new("enemy/raider");
    e.prefab = Some("squad.soldier".into());
    let mut def = w.prefabs["squad.soldier"].components["rts.unit"].clone();
    def["faction"] = json!(1);
    e.components.insert("rts.unit".into(), def);
    e.set(
        "core.health",
        Health {
            value: health,
            max: health,
        },
    )
    .unwrap();
    e.set(
        "core.transform",
        Transform {
            position: [p[0], 0.0, p[1]],
            ..Default::default()
        },
    )
    .unwrap();
    w.entities.push(e);
}
#[test]
fn hero_and_squad_share_guard_health_and_death_without_duplicate_events() {
    let mut r = WorldRuntime::new(stage(), 1, installed_registry()).unwrap();
    call(
        &mut r,
        "rts",
        "attack",
        json!({"units":["squad/soldier/4"],"target":"enemy/guard"}),
    );
    call(&mut r, "action", "lock", json!({}));
    call(&mut r, "action", "attack", json!({}));
    step(&mut r, 40);
    let scene = &axiom_plugin_combat::combat(r.state()).unwrap().scene;
    assert_eq!(scene.bodies["enemy/guard"].health, hp(&r, "enemy/guard"));
    assert!(hp(&r, "enemy/guard") < 52.0);
    let recent = r.observation().metrics["combat"]["recent"]
        .as_array()
        .unwrap()
        .clone();
    assert!(recent.iter().any(|v| v["receipt"]["source"] == "hero"));
    assert!(recent
        .iter()
        .any(|v| v["receipt"]["source"] == "squad/soldier/4"));
    let before = hp(&r, "enemy/guard");
    let mut edited = r.state().compiled.source.clone();
    edited.title = "Shared damage retained".into();
    r.reconcile(edited, 2).unwrap();
    assert_eq!(hp(&r, "enemy/guard"), before);
    step(&mut r, 1000);
    assert_eq!(hp(&r, "enemy/guard"), 0.0);
    assert_eq!(r.observation().metrics["combat"]["deaths"], 1);
    assert_eq!(r.observation().metrics["action"]["victory"], true);
    let seq = r.observation().metrics["combat"]["sequence"].clone();
    step(&mut r, 120);
    assert_eq!(r.observation().metrics["combat"]["sequence"], seq);
}
#[test]
fn hit_burst_beyond_the_event_queue_defers_events_instead_of_freezing() {
    // R5 F1: 200 valid hits in one tick publish 200 `combat.hit` events, more than the
    // 128 per-tick cross-package queue. Damage commits once; the events are delivered in
    // order over the next ticks with their original tick, and the simulation keeps running.
    let mut r = WorldRuntime::new(stage(), 1, installed_registry()).unwrap();
    step(&mut r, 1);
    let before = hp(&r, "enemy/guard");
    let published = |r: &WorldRuntime| {
        r.observation().metrics["events"]["published"]
            .as_u64()
            .unwrap()
    };
    let start = published(&r);
    let burst_tick = r.state().tick + 1;
    let combat = r
        .extension_mut::<axiom_combat::session::Combat>(axiom_plugin_combat::KEY)
        .unwrap();
    let hit = combat
        .scene
        .attempt("hero", "enemy/guard", 0.1, 5.0, None)
        .unwrap();
    combat.submit(vec![hit; 200]).unwrap();
    step(&mut r, 1);
    let after = hp(&r, "enemy/guard");
    assert!((before - after - 20.0).abs() < 0.01, "{before} -> {after}");
    assert_eq!(published(&r) - start, 128);
    assert_eq!(r.observation().metrics["combat"]["queued_events"], 72);
    step(&mut r, 1);
    assert_eq!(published(&r) - start, 200);
    assert_eq!(r.observation().metrics["combat"]["queued_events"], 0);
    let recent = r.observation().metrics["events"]["recent"].clone();
    assert!(
        recent
            .as_array()
            .unwrap()
            .iter()
            .all(|e| e["event"] == "combat.hit" && e["tick"] == burst_tick),
        "{recent}"
    );
    // Damage was applied once, not again on delivery.
    assert_eq!(hp(&r, "enemy/guard"), after);
    assert!(r.observation().metrics["combat"]["error"].is_null());
}

#[test]
fn a_reload_that_changes_the_combat_contract_waits_for_the_event_backlog() {
    // R5 F1 (round 3): 200 hits leave 72 committed `combat.hit` events in the backlog. A
    // reload that removes the `combat.hit` export would have dropped them silently; it is
    // refused while they wait, the old runtime delivers all 200, and an unchanged contract
    // reloads with the backlog intact.
    for change_contract in [true, false] {
        let mut r = WorldRuntime::new(stage(), 1, installed_registry()).unwrap();
        step(&mut r, 1);
        let published = |r: &WorldRuntime| {
            r.observation().metrics["events"]["published"]
                .as_u64()
                .unwrap()
        };
        let start = published(&r);
        let combat = r
            .extension_mut::<axiom_combat::session::Combat>(axiom_plugin_combat::KEY)
            .unwrap();
        let hit = combat
            .scene
            .attempt("hero", "enemy/guard", 0.1, 5.0, None)
            .unwrap();
        combat.submit(vec![hit; 200]).unwrap();
        step(&mut r, 1);
        assert_eq!(r.observation().metrics["combat"]["queued_events"], 72);
        let mut edited = r.state().compiled.source.clone();
        edited.title = "Contract edit during a combat backlog".into();
        if change_contract {
            let lock = edited.packages.as_mut().unwrap();
            let removed = lock
                .packages
                .values_mut()
                .filter_map(|p| p.exports.events.remove("combat.hit"))
                .count();
            assert_eq!(removed, 1);
            let error = format!("{:#}", r.reconcile(edited, 2).unwrap_err());
            assert!(error.contains("72 queued combat events"), "{error}");
            assert_eq!(r.rev, 1, "the old runtime stays active");
        } else {
            r.reconcile(edited, 2).unwrap();
            assert_eq!(r.observation().metrics["combat"]["queued_events"], 72);
        }
        step(&mut r, 1);
        assert_eq!(
            published(&r) - start,
            200,
            "contract change {change_contract}"
        );
        assert_eq!(r.observation().metrics["combat"]["queued_events"], 0);
        assert!(r.observation().metrics["combat"]["error"].is_null());
    }
}

#[test]
fn checked_in_support_scenario_finishes_with_squad_kill_and_hero_damage() {
    let scenario =
        serde_json::from_str(include_str!("../../../examples/m4-support.scenario.json")).unwrap();
    let result = axiom_runtime::scenario::run(world(), 1, installed_registry(), scenario).unwrap();
    assert_eq!(result["ok"], true);
}
#[test]
fn moving_controllers_cannot_cross_each_others_live_bodies() {
    let mut w = stage();
    position(&mut w, "enemy/guard", [8.0, -8.0]);
    position(&mut w, "squad/soldier/4", [0.0, -1.0]);
    let mut r = WorldRuntime::new(w, 1, installed_registry()).unwrap();
    call(&mut r, "input", "activate", json!({"context":"hero"}));
    for _ in 0..90 {
        r.step(&ActionMap([("move_z".into(), 1.0)].into()));
        r.assert_valid().unwrap();
    }
    let scene = &axiom_plugin_combat::combat(r.state()).unwrap().scene;
    assert!(scene.bodies["hero"].position.y > -0.5);
    call(
        &mut r,
        "rts",
        "move",
        json!({"units":["squad/soldier/4"],"destination":[0.5,-0.5]}),
    );
    for _ in 0..240 {
        r.step(&ActionMap::default());
        r.assert_valid().unwrap();
        let scene = &axiom_plugin_combat::combat(r.state()).unwrap().scene;
        let (a, b) = (&scene.bodies["hero"], &scene.bodies["squad/soldier/4"]);
        assert!(a.position.distance(b.position) + 0.001 >= a.radius + b.radius);
    }
}
#[test]
fn production_avoids_foreign_bodies_and_keeps_generated_handles_on_reload() {
    let mut w = stage();
    position(&mut w, "hero", [-11.5, -1.5]);
    position(&mut w, "enemy/guard", [8.0, -8.0]);
    let mut r = WorldRuntime::new(w.clone(), 1, installed_registry()).unwrap();
    call(
        &mut r,
        "rts",
        "train",
        json!({"building":"squad/base","recipe":"worker","count":2}),
    );
    step(&mut r, 500);
    assert_eq!(
        r.observation().metrics["rts"]["summary"]["stats"]["produced"],
        2
    );
    let scene = &axiom_plugin_combat::combat(r.state()).unwrap().scene;
    scene.validate().unwrap();
    assert_ne!(
        scene.bodies["produced/0/1"].position,
        scene.bodies["hero"].position
    );
    let handle = scene.bodies["produced/0/1"].handle.clone();
    w.title = "Keep combat handles".into();
    r.reconcile(w, 2).unwrap();
    assert_eq!(
        axiom_plugin_combat::combat(r.state()).unwrap().scene.bodies["produced/0/1"].handle,
        handle
    );
}
#[test]
fn hero_locks_and_kills_rts_enemy_and_rts_removes_dead_selection_paths() {
    let mut w = stage();
    position(&mut w, "enemy/guard", [8.0, -8.0]);
    raider(&mut w, [0.0, -1.2], 10.0);
    let mut r = WorldRuntime::new(w, 1, installed_registry()).unwrap();
    call(&mut r, "action", "lock", json!({}));
    assert_eq!(
        r.observation().metrics["action"]["target"]["id"],
        "enemy/raider"
    );
    call(&mut r, "action", "attack", json!({}));
    step(&mut r, 45);
    assert_eq!(hp(&r, "enemy/raider"), 0.0);
    assert!(!r.state().compiled.enabled[r.state().compiled.indices["enemy/raider"]]);
    assert_eq!(r.observation().metrics["combat"]["deaths"], 1);
    assert_eq!(r.observation().metrics["action"]["victory"], false);
    assert_eq!(
        r.observation().metrics["rts"]["summary"]["stats"]["kills"],
        0
    );
}

#[test]
fn action_lock_skips_a_suppressed_rts_target_in_shared_combat() {
    let mut w = stage();
    position(&mut w, "enemy/guard", [0.0, -2.2]);
    raider(&mut w, [0.0, -1.2], 10.0);
    let mut r = WorldRuntime::new(w, 1, installed_registry()).unwrap();
    let target = |r: &WorldRuntime| r.observation().metrics["action"]["target"]["id"].clone();
    call(&mut r, "action", "lock", json!({}));
    assert_eq!(target(&r), "enemy/raider");
    r.edit_state((), |s, ()| {
        s.set_control_suppressed("enemy/raider", ControlFlags::TARGETABLE, true)
    })
    .unwrap();
    step(&mut r, 1);
    assert!(target(&r).is_null());
    call(&mut r, "action", "lock", json!({}));
    assert_eq!(target(&r), "enemy/guard");
}

#[test]
fn control_suppression_survives_reload_for_an_rts_produced_entity() {
    let mut w = stage();
    let mut r = WorldRuntime::new(w.clone(), 1, installed_registry()).unwrap();
    call(
        &mut r,
        "rts",
        "train",
        json!({"building":"squad/base","recipe":"worker","count":1}),
    );
    step(&mut r, 500);
    let id = "produced/0/1";
    r.edit_state((id,), |s, (id,)| {
        s.set_control_suppressed(id, ControlFlags::TARGETABLE, true)
    })
    .unwrap();
    w.entities.push(Entity::new("extra"));
    let old_slot = r.state().compiled.indices[id];
    r.reconcile(w, 2).unwrap();
    assert_ne!(r.state().compiled.indices[id], old_slot);
    assert_eq!(r.state().control_suppressed(id), ControlFlags::TARGETABLE);
    assert_eq!(r.state().control_suppressed("extra"), ControlFlags::empty());
}

#[test]
fn m3a_p2_title_reload_keeps_a_defeated_rts_unit_hidden() {
    let mut w = stage();
    position(&mut w, "enemy/guard", [8.0, -8.0]);
    raider(&mut w, [0.0, -1.2], 10.0);
    w.resources.get_mut("action.session").unwrap()["obstacles"] =
        json!([{"min":[9,9],"max":[10,10],"min_y":4}]);
    let mut r = WorldRuntime::new(w.clone(), 1, installed_registry()).unwrap();
    call(&mut r, "action", "lock", json!({}));
    call(&mut r, "action", "attack", json!({}));
    step(&mut r, 45);
    assert_eq!(hp(&r, "enemy/raider"), 0.0);
    assert!(!r.state().compiled.enabled[r.state().compiled.indices["enemy/raider"]]);
    let instances = r.render_frame().instances.len();

    w.title = "Renamed battlefield".into();
    r.reconcile(w, 2).unwrap();

    assert_eq!(hp(&r, "enemy/raider"), 0.0);
    assert!(!r.state().compiled.enabled[r.state().compiled.indices["enemy/raider"]]);
    assert_eq!(r.render_frame().instances.len(), instances);
}

#[test]
fn m3a_p2_decorative_switch_leaves_a_defeated_hero_under_an_rts_unit() {
    let mut w = stage();
    // RTS moves arrive at navigation cell centres; the hero stands on one.
    position(&mut w, "hero", [0.5, 0.5]);
    position(&mut w, "enemy/guard", [8.0, -8.0]);
    w.entity_mut("hero")
        .unwrap()
        .set(
            "core.health",
            Health {
                value: 1.0,
                max: 1.0,
            },
        )
        .unwrap();
    raider(&mut w, [0.5, -0.3], 100.0);
    w.resources.get_mut("rts.session").unwrap()["auto_combat"] = json!(true);
    w.resources.get_mut("action.session").unwrap()["obstacles"] =
        json!([{"min":[9,9],"max":[10,10],"min_y":4}]);
    let mut decoration = w.entity("alliance/floor").unwrap().clone();
    decoration.id = "decoration".into();
    w.entities.push(decoration);
    w.scenes.push(
        serde_json::from_value(json!({"id":"decoration","entities":["decoration"],"active":false}))
            .unwrap(),
    );
    let mut active: Vec<_> = w
        .scenes
        .iter()
        .filter(|s| s.active)
        .map(|s| s.id.clone())
        .collect();
    let mut r = WorldRuntime::new(w, 1, installed_registry()).unwrap();
    for _ in 0..240 {
        if hp(&r, "hero") == 0.0 {
            break;
        }
        step(&mut r, 1);
    }
    assert_eq!(hp(&r, "hero"), 0.0);
    let hero = axiom_plugin_combat::combat(r.state()).unwrap().scene.bodies["hero"].position;
    call(
        &mut r,
        "rts",
        "move",
        json!({"units":["squad/soldier/4"], "destination":hero.to_array()}),
    );
    step(&mut r, 240);
    let combat = &axiom_plugin_combat::combat(r.state()).unwrap().scene;
    let soldier = &combat.bodies["squad/soldier/4"];
    assert!(soldier.alive());
    assert!(
        soldier.position.distance(hero) < soldier.radius,
        "{:?} {hero:?}",
        soldier.position
    );
    let slot = r.state().compiled.indices["decoration"];
    assert!(!r.state().compiled.enabled[slot]);

    active.push("decoration".into());
    r.set_active_scenes(Some(&active));
    // The switch reaches collision at the next fixed step and does not touch scoped geometry.
    step(&mut r, 1);

    assert!(r.state().compiled.enabled[slot]);
    assert_eq!(
        axiom_plugin_combat::combat(r.state()).unwrap().scene.bodies["hero"].position,
        hero
    );
    assert_eq!(
        r.observation().metrics["action"]["placement_blocked"],
        Value::Null
    );
}
#[test]
fn action_enemy_targets_nearby_squad_instead_of_distant_hero() {
    let mut w = stage();
    position(&mut w, "hero", [6.0, 4.0]);
    actor(&mut w, "enemy/guard", "ai", json!(true));
    w.resources.get_mut("action.session").unwrap()["enemy_notice_range"] = json!(6.0);
    let mut r = WorldRuntime::new(w, 1, installed_registry()).unwrap();
    let before = hp(&r, "squad/soldier/4");
    step(&mut r, 240);
    assert!(hp(&r, "squad/soldier/4") < before || hp(&r, "squad/soldier/5") < before);
    assert_eq!(hp(&r, "hero"), 300.0);
}
#[test]
fn rts_attacks_obey_hero_roll_invulnerability() {
    let mut w = stage();
    position(&mut w, "enemy/guard", [8.0, -8.0]);
    raider(&mut w, [0.0, -1.2], 100.0);
    w.resources.get_mut("rts.session").unwrap()["auto_combat"] = json!(true);
    let mut r = WorldRuntime::new(w, 1, installed_registry()).unwrap();
    step(&mut r, 24);
    call(&mut r, "action", "dodge", json!({}));
    step(&mut r, 12);
    assert_eq!(hp(&r, "hero"), 300.0);
    assert!(
        r.observation().metrics["combat"]["evaded"]
            .as_u64()
            .unwrap()
            > 0
    );
}
#[test]
fn shared_wall_blocks_rts_damage_hero_motion_and_survives_hot_reload() {
    let mut w = stage();
    position(&mut w, "hero", [1.0, 0.0]);
    position(&mut w, "enemy/guard", [8.0, -8.0]);
    raider(&mut w, [-1.0, 0.0], 100.0);
    w.entities
        .iter_mut()
        .find(|e| e.id == "enemy/raider")
        .unwrap()
        .components
        .get_mut("rts.unit")
        .unwrap()["attack_range"] = json!(5.0);
    w.resources.get_mut("rts.session").unwrap()["auto_combat"] = json!(true);
    w.resources.get_mut("combat.session").unwrap()["obstacles"] =
        json!([{"min":[-0.2,-2.0],"max":[0.2,2.0]}]);
    let mut r = WorldRuntime::new(w.clone(), 1, installed_registry()).unwrap();
    call(&mut r, "input", "activate", json!({"context":"hero"}));
    for _ in 0..90 {
        r.step(&ActionMap([("move_x".into(), -1.0)].into()));
        r.assert_valid().unwrap();
    }
    assert!(
        r.state().transforms[r.state().compiled.indices["hero"]]
            .as_ref()
            .unwrap()
            .position[0]
            > 0.4
    );
    assert_eq!(hp(&r, "hero"), 300.0);
    assert!(
        r.observation().metrics["combat"]["rejected"]
            .as_u64()
            .unwrap()
            > 0
    );
    let old = r.observation().metrics["combat"].clone();
    let ids = r.state().ids.clone();
    w.title = "Shared combat reload".into();
    r.reconcile(w, 2).unwrap();
    assert_eq!(
        r.observation().metrics["combat"]["sequence"],
        old["sequence"]
    );
    assert_eq!(r.state().ids, ids);
    step(&mut r, 20);
    assert_eq!(hp(&r, "hero"), 300.0);
}
#[test]
fn activation_rejects_cross_controller_overlap_and_inspection_is_bounded() {
    let mut w = stage();
    position(&mut w, "squad/soldier/4", [0.0, 0.0]);
    assert!(WorldRuntime::new(w, 1, installed_registry()).is_err());
    let mut r = WorldRuntime::new(stage(), 1, installed_registry()).unwrap();
    let inspected = call(
        &mut r,
        "combat",
        "inspect",
        json!({"ids":["hero","enemy/guard"]}),
    );
    assert_eq!(inspected["result"]["bodies"][0]["owner"], "action.simulate");
    assert!(
        inspected["result"]["bodies"][0]["handle"]["generation"]
            .as_u64()
            .unwrap()
            > 0
    );
    assert!(r
        .command(&RuntimeCommand::Call {
            capability: "combat".into(),
            action: "inspect".into(),
            args: json!({"ids":vec!["hero";129]})
        })
        .is_err());
}
#[test]
fn a_full_grid_with_the_obstacle_budget_builds_its_shared_navigation_on_the_first_step() {
    // R7 F2 (round 3): a 128x128 RTS grid and 2048 shared obstacles through the real runtime.
    // The first fixed step merges them into the navigation grid (bounded raster, no panic);
    // the step time is printed for the record (debug or release as built).
    let mut w = stage();
    let session = w.resources.get_mut("rts.session").unwrap();
    session["grid"] =
        json!({"width":128,"height":128,"cell_size":1.0,"origin":[-64.0,-64.0],"blocked":[]});
    let combat = w.resources.get_mut("combat.session").unwrap();
    combat["bounds"] = json!({"min":[-64.0,-64.0],"max":[64.0,64.0]});
    let obstacles: Vec<Value> = (0..2048)
        .map(|i| {
            let (x, z) = (
                -60.0 + (i % 64) as f32 * 1.875,
                20.0 + (i / 64) as f32 * 1.25,
            );
            json!({"min":[x, z],"max":[x + 0.6, z + 0.4]})
        })
        .collect();
    combat["obstacles"] = json!(obstacles);
    let mut r = WorldRuntime::new(w, 1, installed_registry()).unwrap();
    let started = std::time::Instant::now();
    step(&mut r, 1);
    eprintln!(
        "first RTS step with 2048 shared obstacles on 128x128 ({}): {:.2} ms",
        if cfg!(debug_assertions) {
            "debug"
        } else {
            "release"
        },
        started.elapsed().as_secs_f64() * 1000.0
    );
    let sim = &r.system::<axiom_plugin_rts::RtsSystem>().unwrap().sim;
    assert!(sim.last_error.is_none(), "{:?}", sim.last_error);
    // Obstacle 0 covers x -60..-59.4, z 20..20.4: cell (4, 84) has its center at (-59.5, 20.5).
    assert!(!sim.grid.walkable([4, 84]));
    assert!(sim.grid.walkable([4, 70]));
}
