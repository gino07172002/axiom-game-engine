use axiom_core::{gameplay::RuntimeCommand, *};
use axiom_runtime::{
    world::{PointerKind, WorldRuntime},
    ActionMap,
};
use serde_json::{json, Value};
fn runtime() -> WorldRuntime {
    WorldRuntime::new(
        axiom_rts::content::demo_world(64).unwrap(),
        1,
        axiom_official::installed_registry(),
    )
    .unwrap()
}
fn call(r: &mut WorldRuntime, action: &str, args: Value) -> Value {
    r.command(&RuntimeCommand::Call {
        capability: "rts".into(),
        action: action.into(),
        args,
    })
    .unwrap()
}
fn stats(r: &WorldRuntime) -> Value {
    json!(r.observation())["rts"]["summary"].clone()
}
#[test]
fn native_capability_dispatch_is_typed_and_scoped() {
    let mut r = runtime();
    assert_eq!(stats(&r)["units_total"], 64);
    let first = call(
        &mut r,
        "inspect",
        json!({"ids":["unit/0/0"],"fields":["id","position"]}),
    );
    assert_eq!(first["result"]["units"][0]["id"], "unit/0/0");
    for command in [
        RuntimeCommand::Call {
            capability: "rts".into(),
            action: "train".into(),
            args: json!({"building":"base/0","recipe":"worker","count":99}),
        },
        RuntimeCommand::Call {
            capability: "rts".into(),
            action: "unknown".into(),
            args: json!({}),
        },
    ] {
        assert!(r.command(&command).is_err());
    }
    assert_eq!(stats(&r)["balance"], json!([300, 300]));
    let mut fps = WorldRuntime::new(
        axiom_fps::demo_world().unwrap(),
        1,
        axiom_official::installed_registry(),
    )
    .unwrap();
    assert!(fps
        .command(&RuntimeCommand::Call {
            capability: "rts".into(),
            action: "inspect".into(),
            args: json!({})
        })
        .is_err());
}
#[test]
fn normalized_pointer_rays_box_select_and_right_click_use_real_camera() {
    let mut r = runtime();
    let frame = r.render_frame();
    let view = &frame.views[0];
    let height = match view.camera.projection {
        Projection::Orthographic { height } => height,
        _ => unreachable!(),
    };
    let aspect = 1.6;
    let matrix = glam::Mat4::orthographic_rh(
        -height * aspect * 0.5,
        height * aspect * 0.5,
        -height * 0.5,
        height * 0.5,
        view.camera.near,
        view.camera.far,
    ) * glam::Mat4::look_at_rh(view.eye, view.eye + view.forward, view.up);
    let screen = |p: [f32; 2]| {
        let p = matrix.project_point3(glam::Vec3::new(p[0], 0.0, p[1]));
        [(p.x + 1.0) * 0.5, (1.0 - p.y) * 0.5]
    };
    r.screen_pointer(
        PointerKind::PrimaryDown,
        screen([-25.0, -9.0]),
        aspect,
        false,
    )
    .unwrap();
    r.screen_pointer(PointerKind::Move, screen([-14.0, -2.0]), aspect, false)
        .unwrap();
    r.screen_pointer(PointerKind::PrimaryUp, screen([-14.0, -2.0]), aspect, false)
        .unwrap();
    assert_eq!(stats(&r)["selected"], 32);
    r.screen_pointer(
        PointerKind::SecondaryDown,
        screen([9.5, 0.5]),
        aspect,
        false,
    )
    .unwrap();
    assert_eq!(stats(&r)["stats"]["orders"], 1);
    for _ in 0..60 {
        r.step(&ActionMap::default());
    }
    r.assert_valid().unwrap();
}
#[test]
fn production_creates_real_generation_ids_and_survives_data_reload() {
    let mut r = runtime();
    let initial = r.state().compiled.len();
    call(
        &mut r,
        "train",
        json!({"building":"base/0","recipe":"worker","count":1}),
    );
    for _ in 0..120 {
        r.step(&ActionMap::default());
    }
    r.assert_valid().unwrap();
    assert_eq!(r.state().compiled.len(), initial + 1);
    let slot = r.state().compiled.indices["produced/0/1"];
    let handle = r.state().ids[slot];
    let mut w = r.state().compiled.source.clone();
    w.title = "Hot reload RTS".into();
    r.reconcile(w, 2).unwrap();
    assert_eq!(stats(&r)["stats"]["produced"], 1);
    let new_slot = r.state().compiled.indices["produced/0/1"];
    assert_eq!(r.state().ids[new_slot], handle);
    assert!(r.state().resolve(handle).is_some());
    assert_eq!(
        axiom_core::health::value(r.state().extension(axiom_core::health::KEY), new_slot).unwrap(),
        60.0
    );
    assert_eq!(stats(&r)["balance"], json!([260, 300]));
}
#[test]
fn grid_edit_failure_retains_last_good_running_rts() {
    let mut r = runtime();
    let mut w = r.state().compiled.source.clone();
    w.resources.get_mut("rts.session").unwrap()["grid"]["blocked"]
        .as_array_mut()
        .unwrap()
        .push(json!([0, 0]));
    assert!(r.reconcile(w, 2).is_err());
    assert_eq!(r.rev, 1);
    assert_eq!(r.requested_rev, 2);
    assert_eq!(r.observation().activation, "activation_failed");
    r.step(&ActionMap::default());
    r.assert_valid().unwrap();
}
#[test]
fn attack_and_victory_follow_data_and_normal_group_command() {
    let mut w = axiom_rts::content::demo_world(64).unwrap();
    w.entity_mut("unit/0/20")
        .unwrap()
        .set(
            "core.transform",
            Transform {
                position: [26.5, 0.0, 0.5],
                ..Default::default()
            },
        )
        .unwrap();
    w.entity_mut("unit/0/20")
        .unwrap()
        .components
        .get_mut("rts.unit")
        .unwrap()["damage"] = json!(200);
    let mut r = WorldRuntime::new(w, 1, axiom_official::installed_registry()).unwrap();
    call(
        &mut r,
        "attack",
        json!({"units":["unit/0/20"],"target":"base/1"}),
    );
    for _ in 0..600 {
        r.step(&ActionMap::default());
    }
    r.assert_valid().unwrap();
    assert_eq!(stats(&r)["victory"], true);
    let slot = r.state().compiled.indices["base/1"];
    assert_eq!(
        axiom_core::health::value(r.state().extension(axiom_core::health::KEY), slot).unwrap(),
        0.0
    );
    assert!(!r.state().compiled.enabled[slot]);
}
#[test]
fn stress_reports_real_samples_with_all_units_active() {
    let report =
        axiom_devtools::rts_stress::run(128, 240, axiom_official::installed_registry()).unwrap();
    assert_eq!(report["ok"], true);
    assert_eq!(report["initial_units"], 128);
    assert_eq!(report["state"]["units_alive"], 128);
    assert!(report["step_ms"]["p95"].as_f64().unwrap() > 0.0);
    assert_eq!(report["overlaps"], 0);
    if cfg!(windows) {
        assert!(report["memory"]["working_set_bytes"].as_u64().unwrap() > 0);
    }
}
#[test]
fn runtime_spawns_preserve_custom_columns_and_reject_duplicate_ids() {
    let mut world = axiom_rts::content::demo_world(64).unwrap();
    world.component_schemas.insert(
        "test.flag".into(),
        serde_json::from_value(json!({"fields":{"enabled":{"ty":"bool"}}})).unwrap(),
    );
    world
        .entity_mut("unit/0/0")
        .unwrap()
        .set("test.flag", json!({"enabled":false}))
        .unwrap();
    let mut r = WorldRuntime::new(world, 1, axiom_official::installed_registry()).unwrap();
    let mut template = r.state().compiled.entities[r.state().compiled.indices["unit/0/0"]].clone();
    template.id = "template".into();
    template.components.get_mut("test.flag").unwrap()["enabled"] = json!(true);
    let handle = r
        .spawn(&template, "test-spawn".into(), [-40.5, 0.0, -20.5])
        .unwrap();
    assert!(r.state().resolve(handle).is_some());
    assert!(
        matches!(&r.state().columns["test.flag"].fields["enabled"],Column::Bool(v) if v.last()==Some(&Some(true)))
    );
    assert!(r
        .spawn(&template, "test-spawn".into(), [-39.5, 0.0, -20.5])
        .is_err());
}

#[test]
fn rts_hud_is_data_bound_and_buttons_use_shared_capability_commands() {
    let mut r = runtime();
    assert!(
        r.state()
            .gameplay
            .as_ref()
            .unwrap()
            .compiled
            .ui
            .as_ref()
            .unwrap()
            .flow
    );
    let ctx = egui::Context::default();
    axiom_runtime::ui::configure(&ctx);
    let mut ui = axiom_runtime::ui::UiState {
        playing: true,
        ..Default::default()
    };
    let raw = || egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(960.0, 600.0),
        )),
        ..Default::default()
    };
    for _ in 0..2 {
        let _ = ctx.run(raw(), |ctx| {
            r.draw_ui(ctx, &mut ui);
        });
    }
    let pos = ui.targets["button/workers"].center();
    for (id, rect) in &ui.targets {
        assert!(
            rect.max.x <= 960.0,
            "HUD target {id} must stay inside the view: {rect:?}"
        );
    }
    assert!(
        ctx.available_rect().height() > 350.0,
        "RTS HUD must leave most of the game view visible"
    );
    let mut actions = vec![];
    for pressed in [true, false] {
        let mut input = raw();
        input.events = vec![
            egui::Event::PointerMoved(pos),
            egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: Default::default(),
            },
        ];
        let _ = ctx.run(input, |ctx| {
            actions = r.draw_ui(ctx, &mut ui);
        });
    }
    let command = actions
        .into_iter()
        .find_map(|a| {
            if let axiom_runtime::ui::Action::Gameplay(c) = a {
                Some(c)
            } else {
                None
            }
        })
        .unwrap();
    r.command(&command).unwrap();
    assert_eq!(stats(&r)["selected"], 16);
    assert_eq!(
        r.state().gameplay.as_ref().unwrap().observation()["bindings"]["value/selected"],
        "16"
    );
}

#[test]
fn full_64_unit_functional_scenario_passes() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let scenario = serde_json::from_str(
        &std::fs::read_to_string(root.join("examples/rts-functional.scenario.json")).unwrap(),
    )
    .unwrap();
    let result = axiom_runtime::scenario::run(
        axiom_rts::content::demo_world(64).unwrap(),
        1,
        axiom_official::installed_registry(),
        scenario,
    )
    .unwrap();
    assert_eq!(result["ok"], true);
    assert_eq!(result["observation"]["rts"]["summary"]["units_total"], 66);
}

/// Codex review round 7: a produced unit another system despawns is dead in the simulation,
/// is not respawned by a hot reload, and an entity that reuses its ID is left alone.
#[test]
fn a_despawned_produced_unit_stays_gone_across_a_reload() {
    let mut r = runtime();
    call(
        &mut r,
        "train",
        json!({"building":"base/0","recipe":"worker","count":1}),
    );
    for _ in 0..120 {
        r.step(&ActionMap::default());
    }
    let slot = r.state().compiled.indices["produced/0/1"];
    let handle = r.state().ids[slot];
    // A plain entity (no RTS components) takes the ID later.
    let mut template = r.state().compiled.entities[slot].clone();
    template
        .components
        .retain(|name, _| name == "core.transform");
    r.despawn(handle).unwrap();
    r.step(&ActionMap::default());
    let unit = |r: &WorldRuntime| {
        let rts = r.system::<axiom_plugin_rts::RtsSystem>().unwrap();
        rts.sim
            .units
            .iter()
            .find(|u| u.id == "produced/0/1")
            .map(|u| u.health)
    };
    assert_eq!(unit(&r), Some(0.0));
    // Another entity takes the ID: the simulation does not move it.
    let reused = r
        .spawn(&template, "produced/0/1".into(), [30.0, 0.0, 30.0])
        .unwrap();
    for _ in 0..10 {
        r.step(&ActionMap::default());
    }
    let at = r.state().resolve(reused).unwrap();
    assert_eq!(
        r.state().transforms[at].as_ref().unwrap().position,
        [30.0, 0.0, 30.0]
    );
    r.despawn(reused).unwrap();
    let mut w = r.state().compiled.source.clone();
    w.title = "Hot reload RTS".into();
    r.reconcile(w, 2).unwrap();
    assert!(!r.state().compiled.indices.contains_key("produced/0/1"));
    assert_eq!(unit(&r), Some(0.0));
}

/// Codex review round 7: shared combat schedules on a host with RTS and no Action plugin.
#[test]
fn shared_combat_schedules_without_the_action_plugin() {
    // No bodies: this checks the schedule, not the RTS demo layout.
    let mut w = axiom_core::World::empty("combat-only");
    w.capabilities.insert("combat".into(), 1);
    w.resources.insert(
        "combat.session".into(),
        json!({"obstacles":[],"bounds":{"min":[-500.0,-500.0],"max":[500.0,500.0]}}),
    );
    w.systems.push("combat.resolve".into());
    let mut host = axiom_runtime::standard_registry();
    host.try_add(axiom_plugin_stats::StatsPlugin).unwrap();
    host.try_add(axiom_plugin_combat::CombatPlugin).unwrap();
    host.try_add(axiom_plugin_rts::RtsPlugin).unwrap();
    assert!(!host.authoring.systems.contains_key("action.simulate"));
    let mut r = WorldRuntime::new(w, 1, host).unwrap();
    for _ in 0..30 {
        r.step(&ActionMap::default());
    }
    r.assert_valid().unwrap();
}

/// Codex review round 8: a despawned unit leaves the selection, so an order for the rest of
/// the selection still goes through.
#[test]
fn a_despawned_unit_leaves_the_selection() {
    let mut r = runtime();
    call(
        &mut r,
        "train",
        json!({"building":"base/0","recipe":"worker","count":1}),
    );
    for _ in 0..120 {
        r.step(&ActionMap::default());
    }
    call(&mut r, "select", json!({"ids":["produced/0/1","unit/0/0"]}));
    assert_eq!(stats(&r)["selected"], 2);
    let slot = r.state().compiled.indices["produced/0/1"];
    let handle = r.state().ids[slot];
    r.despawn(handle).unwrap();
    r.step(&ActionMap::default());
    assert_eq!(stats(&r)["selected"], 1);
    call(&mut r, "move", json!({"destination":[10.0,10.0]}));
}

static SWAP_AT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(u64::MAX);
/// Despawns `produced/0/1` and spawns a plain entity under its ID at tick `SWAP_AT`,
/// during the step phase before `rts.simulate`.
struct Swapper;
impl axiom_runtime::world::RuntimeSystem for Swapper {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
    fn step(&mut self, state: &mut axiom_runtime::world::RuntimeState, _: &ActionMap) {
        if state.tick != SWAP_AT.load(std::sync::atomic::Ordering::SeqCst) {
            return;
        }
        let slot = state.compiled.indices["produced/0/1"];
        let mut template = state.compiled.entities[slot].clone();
        template
            .components
            .retain(|name, _| name == "core.transform");
        state.despawn(state.ids[slot]).unwrap();
        state
            .spawn(&template, "produced/0/1".into(), [30.0, 0.0, 30.0])
            .unwrap();
    }
}
/// Codex review round 8: a despawn by a system that steps before RTS, in the tick another
/// unit finishes training, is noticed (the replacement is left alone).
#[test]
fn a_despawn_in_the_tick_another_unit_finishes_training_is_noticed() {
    let host = || {
        let mut host = axiom_official::installed_registry();
        host.authoring.systems.insert(
            "test.swap".into(),
            SystemDescriptor {
                id: "test.swap".into(),
                capability: "rts".into(),
                phase: 1,
                reads: vec![],
                writes: vec![],
                after: vec![],
            },
        );
        host.factories.insert("test.swap".into(), |_| {
            Ok(Box::new(Swapper) as Box<dyn axiom_runtime::world::RuntimeSystem>)
        });
        let mut w = axiom_rts::content::demo_world(64).unwrap();
        w.systems.insert(0, "test.swap".into());
        WorldRuntime::new(w, 1, host).unwrap()
    };
    // The tick the second worker appears (the simulation is deterministic).
    let mut probe = host();
    call(
        &mut probe,
        "train",
        json!({"building":"base/0","recipe":"worker","count":2}),
    );
    let mut second = None;
    for _ in 0..400 {
        probe.step(&ActionMap::default());
        if probe.state().compiled.indices.contains_key("produced/0/2") {
            second = Some(probe.state().tick);
            break;
        }
    }
    let second = second.expect("the second worker is trained");
    assert!(probe.state().compiled.indices.contains_key("produced/0/1"));
    let mut r = host();
    call(
        &mut r,
        "train",
        json!({"building":"base/0","recipe":"worker","count":2}),
    );
    // `step` advances `state.tick` before the systems run: the step that produced the
    // second worker ran its systems at tick `second`.
    SWAP_AT.store(second, std::sync::atomic::Ordering::SeqCst);
    while r.state().tick < second + 5 {
        r.step(&ActionMap::default());
    }
    SWAP_AT.store(u64::MAX, std::sync::atomic::Ordering::SeqCst);
    assert!(r.state().compiled.indices.contains_key("produced/0/2"));
    let at = r.state().compiled.indices["produced/0/1"];
    assert_eq!(
        r.state().transforms[at].as_ref().unwrap().position,
        [30.0, 0.0, 30.0]
    );
    let rts = r.system::<axiom_plugin_rts::RtsSystem>().unwrap();
    assert_eq!(
        rts.sim
            .units
            .iter()
            .find(|u| u.id == "produced/0/1")
            .map(|u| u.health),
        Some(0.0)
    );
}

/// Codex review round 9: a worker despawned while carrying minerals loses its cargo the way a
/// killed worker does, so the resource ledger still balances and a reload works.
#[test]
fn a_despawned_loaded_worker_keeps_resources_conserved() {
    let mut r = runtime();
    call(
        &mut r,
        "train",
        json!({"building":"base/0","recipe":"worker","count":1}),
    );
    for _ in 0..120 {
        r.step(&ActionMap::default());
    }
    call(&mut r, "select", json!({"ids":["produced/0/1"]}));
    call(&mut r, "gather", json!({"target":"mineral/0"}));
    let carried = |r: &WorldRuntime| {
        r.system::<axiom_plugin_rts::RtsSystem>()
            .unwrap()
            .sim
            .units
            .iter()
            .find(|u| u.id == "produced/0/1")
            .map_or(0, |u| u.carried)
    };
    let mut loaded = false;
    for _ in 0..3000 {
        r.step(&ActionMap::default());
        if carried(&r) > 0 {
            loaded = true;
            break;
        }
    }
    assert!(loaded, "the worker picked up minerals");
    let slot = r.state().compiled.indices["produced/0/1"];
    r.despawn(r.state().ids[slot]).unwrap();
    r.step(&ActionMap::default());
    r.assert_valid().unwrap();
    let mut w = r.state().compiled.source.clone();
    w.title = "Hot reload RTS".into();
    r.reconcile(w, 2).unwrap();
    r.assert_valid().unwrap();
}

/// Codex review round 14: units produced in the same tick appear together, through one
/// structural batch (the plugin no longer copies the whole state to stage them).
#[test]
fn units_finished_in_the_same_tick_appear_together() {
    let mut r = two_bases(axiom_official::installed_registry());
    let before = r.state().live_entities();
    for _ in 0..400 {
        r.step(&ActionMap::default());
        if r.state().live_entities() > before {
            break;
        }
    }
    assert_eq!(r.state().live_entities(), before + 2);
    assert!(r.state().events.fault.is_none());
}

/// The demo world with a second base of the player's faction, both training a worker: the
/// two units finish in the same tick (`produced/0/1` and `produced/0/2`).
fn two_bases(registry: axiom_runtime::world::RuntimeRegistry) -> WorldRuntime {
    two_bases_in(axiom_rts::content::demo_world(64).unwrap(), registry)
}
fn two_bases_in(
    mut w: axiom_core::World,
    registry: axiom_runtime::world::RuntimeRegistry,
) -> WorldRuntime {
    let mut second = w
        .entities
        .iter()
        .find(|e| e.id == "base/0")
        .unwrap()
        .clone();
    second.id = "base/0b".into();
    second.components.get_mut("core.transform").unwrap()["position"] = json!([-29.5, 0.0, 14.5]);
    w.entities.push(second);
    let mut r = WorldRuntime::new(w, 1, registry).unwrap();
    for building in ["base/0", "base/0b"] {
        call(
            &mut r,
            "train",
            json!({"building":building,"recipe":"worker","count":1}),
        );
    }
    r
}
/// From the spawn hook of the first produced unit: despawns the second (placed in the same
/// batch, so already visible).
fn despawn_second_hook(state: &mut axiom_runtime::world::RuntimeState, slot: usize) {
    if state.compiled.entities[slot].id != "produced/0/1" {
        return;
    }
    if let Some(&second) = state.compiled.indices.get("produced/0/2") {
        state.despawn(state.ids[second]).unwrap();
    }
}
/// Codex review round 15: a produced unit that a spawn hook despawns in its own batch is
/// dead in the simulation (it is tracked by the handle the batch returned) and does not come
/// back on a reload.
#[test]
fn a_unit_despawned_by_a_hook_in_its_own_batch_is_dead() {
    use axiom_runtime::extension::{ExtensionCheckpoint, ExtensionSpec};
    let mut registry = axiom_official::installed_registry();
    let mut hook = ExtensionSpec::new(|_| Ok(None), ExtensionCheckpoint::Transient);
    hook.spawned = Some(despawn_second_hook);
    registry.extension("zz.despawn_second", hook);
    let mut r = two_bases(registry);
    for _ in 0..400 {
        r.step(&ActionMap::default());
        if r.state().compiled.indices.contains_key("produced/0/1") {
            break;
        }
    }
    assert!(r.state().compiled.indices.contains_key("produced/0/1"));
    assert!(!r.state().compiled.indices.contains_key("produced/0/2"));
    let health = |r: &WorldRuntime, id: &str| {
        let rts = r.system::<axiom_plugin_rts::RtsSystem>().unwrap();
        rts.sim.units.iter().find(|u| u.id == id).map(|u| u.health)
    };
    assert_eq!(health(&r, "produced/0/2"), Some(0.0));
    assert!(health(&r, "produced/0/1").unwrap() > 0.0);
    let mut w = r.state().compiled.source.clone();
    w.title = "Hot reload RTS".into();
    r.reconcile(w, 2).unwrap();
    assert!(!r.state().compiled.indices.contains_key("produced/0/2"));
}
/// Codex review round 16: in a world with the `rts.produced` contract, the unit a hook
/// despawned in its own batch is not announced; the other one is.
#[test]
fn a_unit_despawned_by_a_hook_in_its_own_batch_is_not_announced() {
    use axiom_runtime::extension::{ExtensionCheckpoint, ExtensionSpec};
    let mut w = axiom_rts::content::demo_world(64).unwrap();
    // The event contract of the m4 squad package, as the only package of this world.
    let m4 = axiom_core::ContentPackage::load(
        concat!(env!("CARGO_MANIFEST_DIR"), "/../../content/m4"),
        &axiom_official::installed_registry().authoring,
    )
    .unwrap()
    .world;
    let mut lock = m4.packages.unwrap();
    let mut squad = lock.packages.remove("m4.squad").unwrap();
    squad.dependencies.clear();
    squad.imports = Default::default();
    squad.exports.resources.clear();
    squad.exports.events.retain(|id, _| id == "rts.produced");
    assert_eq!(squad.exports.events.len(), 1);
    lock.packages = [("m4.squad".to_owned(), squad)].into();
    lock.root = "m4.squad".into();
    w.packages = Some(lock);
    for hooked in [false, true] {
        let mut registry = axiom_official::installed_registry();
        if hooked {
            let mut hook = ExtensionSpec::new(|_| Ok(None), ExtensionCheckpoint::Transient);
            hook.spawned = Some(despawn_second_hook);
            registry.extension("zz.despawn_second", hook);
        }
        let mut r = two_bases_in(w.clone(), registry);
        for _ in 0..400 {
            r.step(&ActionMap::default());
            if r.state().compiled.indices.contains_key("produced/0/1") {
                break;
            }
        }
        let announced: Vec<String> = r
            .state()
            .events
            .recent()
            .filter(|e| e.event == "rts.produced")
            .map(|e| format!("{:?}", e.fields["entity"]))
            .collect();
        let expected: &[&str] = if hooked {
            &["Text(\"produced/0/1\")"]
        } else {
            &["Text(\"produced/0/1\")", "Text(\"produced/0/2\")"]
        };
        assert_eq!(announced, expected, "hooked: {hooked}");
    }
}
/// Codex review round 15: the units of one tick appear all together or not at all (one
/// structural batch): with the second ID taken, the first unit is not placed either.
#[test]
fn units_of_one_tick_are_placed_all_or_nothing() {
    let mut r = two_bases(axiom_official::installed_registry());
    let mut squatter = r.state().compiled.entities[r.state().compiled.indices["base/0"]].clone();
    squatter
        .components
        .retain(|name, _| name == "core.transform");
    r.spawn(&squatter, "produced/0/2".into(), [40.0, 0.0, 40.0])
        .unwrap();
    let before = r.state().live_entities();
    let mut refused = false;
    for _ in 0..400 {
        r.step(&ActionMap::default());
        let rts = r.system::<axiom_plugin_rts::RtsSystem>().unwrap();
        if rts
            .sim
            .last_error
            .as_deref()
            .is_some_and(|e| e.starts_with("runtime_spawn_failed"))
        {
            refused = true;
            break;
        }
    }
    assert!(refused, "the batch is refused");
    assert_eq!(r.state().live_entities(), before);
    assert!(!r.state().compiled.indices.contains_key("produced/0/1"));
}
