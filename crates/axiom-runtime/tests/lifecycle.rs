//! Runtime entity lifecycle (engine separation M4, LIFE-01..03): despawn, slot reuse with a
//! new generation, stale handles, refusal policies, atomic structural batches, and repeated
//! spawn/despawn leaving no references behind in tags, typed columns, plugin state or the
//! trigger and interaction systems. None of it creates an authoring revision.
use axiom_core::{
    health::{self, HealthColumn},
    CompiledEntity, World,
};
use axiom_official::installed_registry;
use axiom_runtime::world::{ActionMap, RuntimeEntityId, StructuralOp, WorldRuntime};
use serde_json::{json, Value};

/// A zone and an interactable at the origin, an authored player, and a `minion` prefab
/// (tag `player`, health, a typed component pointing at the player).
fn world() -> World {
    let mut w: World = serde_json::from_value(json!({
        "schema_version":2,"id":"lifecycle","title":"Lifecycle",
        "capabilities":{"core":1,"trigger":1,"interact":1,"behavior":1,"save":1},
        "systems":["trigger.detect","interact.focus","behavior.execute"],
        "entities":[
            {"id":"zone","components":{"core.transform":{"position":[0.0,0.0,0.0]},
                "trigger.zone":{"shape":"sphere","radius":2.0,"filter":{"tags":["player"]},"on_enter":"in","on_exit":"out"}}},
            {"id":"npc","components":{"core.transform":{"position":[0.0,0.0,0.0]},
                "interact.target":{"range":3.0,"event":"talk","interactor":{"tags":["player"]}}}},
            {"id":"hero","tags":["player"],"components":{"core.transform":{"position":[0.0,0.0,1.0]},
                "core.health":{"value":100.0,"max":100.0}}},
            {"id":"minion","tags":["player","minion"],"components":{"core.transform":{"position":[50.0,0.0,0.0]},
                "core.health":{"value":30.0,"max":30.0},"game.link":{"target":"hero","rank":1}}}
        ],
        "resources":{"input.bindings":{"buttons":{"interact":"KeyE"}},"behavior.program":{
            "variables":{"ins":0,"outs":0},
            "events":{"in":{"fields":{"trigger":"text","entity":"text"}},"out":{"fields":{"entity":"text"}},
                "talk":{"fields":{"interactor":"text","target":"text"}}},
            "rules":[
                {"id":"in","event":"in","actions":[{"kind":"add","variable":"ins","value":{"kind":"literal","value":1}}]},
                {"id":"out","event":"out","actions":[{"kind":"add","variable":"outs","value":{"kind":"literal","value":1}}]}
            ]}}
    }))
    .unwrap();
    w.component_schemas.insert(
        "game.link".into(),
        serde_json::from_value(json!({"fields":{"target":{"ty":"entity"},"rank":{"ty":"int"}}}))
            .unwrap(),
    );
    w
}

fn runtime() -> WorldRuntime {
    WorldRuntime::new(world(), 1, installed_registry()).unwrap()
}
fn minion(r: &WorldRuntime) -> CompiledEntity {
    r.state.compiled.entities[r.state.compiled.indices["minion"]].clone()
}
fn step(r: &mut WorldRuntime) {
    r.step(&ActionMap::default());
}
fn metrics(r: &WorldRuntime, key: &str) -> Value {
    r.observation().metrics[key].clone()
}
fn var(r: &WorldRuntime, name: &str) -> Value {
    metrics(r, "gameplay")["variables"][name].clone()
}
fn hp(r: &WorldRuntime, slot: usize) -> Option<f32> {
    health::value(r.state.extension::<HealthColumn>(health::KEY), slot)
}
fn link_rows(r: &WorldRuntime) -> Vec<usize> {
    r.state.columns["game.link"].entities.clone()
}

#[test]
fn a_stale_handle_never_reaches_the_entity_that_reuses_its_slot() {
    let mut r = runtime();
    let rev = r.state.revision;
    let template = minion(&r);
    let a = r.state.spawn(&template, "m/a".into(), [0.0; 3]).unwrap();
    let slot = a.slot as usize;
    assert_eq!(r.state.resolve(a), Some(slot));
    assert_eq!(hp(&r, slot), Some(30.0));
    r.state.despawn(a).unwrap();
    // Gone at once: handle, ID, tags, health, typed row; the slot is disabled.
    assert_eq!(r.state.resolve(a), None);
    assert!(!r.state.compiled.indices.contains_key("m/a"));
    assert!(r.state.is_retired(slot));
    assert!(!r.state.compiled.enabled[slot]);
    assert_eq!(
        r.state.entities_tagged("minion").count(),
        1,
        "only the prefab"
    );
    assert_eq!(hp(&r, slot), None);
    assert!(!link_rows(&r).contains(&slot));
    // A despawned handle is refused again, and does not touch anything.
    let error = format!("{:#}", r.state.despawn(a).unwrap_err());
    assert!(error.contains("stale"), "{error}");
    // The next spawn reuses the slot under a new generation; the old handle stays dead.
    let b = r.state.spawn(&template, "m/b".into(), [0.0; 3]).unwrap();
    assert_eq!(b.slot, a.slot);
    assert_ne!(b.generation, a.generation);
    assert_eq!(r.state.resolve(a), None);
    assert_eq!(r.state.resolve(b), Some(slot));
    assert!(r.state.despawn(a).is_err());
    assert_eq!(
        r.state.resolve(b),
        Some(slot),
        "the stale despawn left b alone"
    );
    assert_eq!(r.state.compiled.entities[slot].id, "m/b");
    assert_eq!(hp(&r, slot), Some(30.0));
    // A reused lower slot keeps typed rows in slot order, with references resolved.
    let rows = link_rows(&r);
    assert!(rows.windows(2).all(|w| w[0] < w[1]), "{rows:?}");
    // No authoring revision for runtime lifecycle.
    assert_eq!(r.state.revision, rev);
    // A forged handle (right slot, wrong generation) is refused too.
    let forged = RuntimeEntityId {
        slot: b.slot,
        generation: b.generation + 1000,
    };
    assert!(r.state.despawn(forged).is_err());
}

#[test]
fn a_free_slot_cannot_be_despawned_again_through_its_current_handle() {
    let mut r = runtime();
    let template = minion(&r);
    let a = r.state.spawn(&template, "m/a".into(), [0.0; 3]).unwrap();
    let slot = a.slot as usize;
    let live = r.state.live_entities();
    r.state.despawn(a).unwrap();
    // `ids[slot]` of a free slot carries a fresh generation (so trackers see the despawn),
    // but it names no entity: it resolves to nothing and cannot free the slot twice.
    let shown = r.state.ids[slot];
    assert_eq!(r.state.resolve(shown), None);
    let error = format!("{:#}", r.state.despawn(shown).unwrap_err());
    assert!(error.contains("stale"), "{error}");
    assert_eq!(r.state.live_entities(), live - 1);
    // Two spawns take two different slots: the free list held the slot once.
    let b = r.state.spawn(&template, "m/b".into(), [0.0; 3]).unwrap();
    let c = r.state.spawn(&template, "m/c".into(), [0.0; 3]).unwrap();
    assert_ne!(b.slot, c.slot);
    assert_eq!(r.state.compiled.indices["m/b"], b.slot as usize);
    assert_eq!(r.state.compiled.indices["m/c"], c.slot as usize);
    assert_eq!(r.state.live_entities(), live + 1);
}

#[test]
fn a_typed_reference_never_moves_to_the_entity_that_reuses_its_target_slot() {
    let mut r = runtime();
    // The target has no `game.link` row of its own; the holder points at it.
    let plain = r.state.compiled.entities[r.state.compiled.indices["hero"]].clone();
    let target = r.state.spawn(&plain, "t".into(), [0.0; 3]).unwrap();
    let mut holder = minion(&r);
    holder
        .components
        .insert("game.link".into(), json!({"target": "t", "rank": 2}));
    let h = r.state.spawn(&holder, "holder".into(), [0.0; 3]).unwrap();
    let link = |r: &WorldRuntime| {
        let table = &r.state.columns["game.link"];
        let row = table
            .entities
            .iter()
            .position(|&e| e == h.slot as usize)
            .unwrap();
        match &table.fields["target"] {
            axiom_core::ir::Column::Entity(c) => c[row],
            _ => unreachable!(),
        }
    };
    assert_eq!(link(&r), Some(target.slot as usize));
    r.state.despawn(target).unwrap();
    assert_eq!(link(&r), None, "the reference died with its target");
    let replacement = r.state.spawn(&plain, "r".into(), [0.0; 3]).unwrap();
    assert_eq!(replacement.slot, target.slot, "the slot was reused");
    assert_eq!(
        link(&r),
        None,
        "and the reference did not move to the replacement"
    );
}

#[test]
fn authored_entities_are_refused() {
    let mut r = runtime();
    let hero = r.state.ids[r.state.compiled.indices["hero"]];
    let error = format!("{:#}", r.state.despawn(hero).unwrap_err());
    assert!(error.contains("authored content"), "{error}");
    assert!(r.state.compiled.indices.contains_key("hero"));
}

#[test]
fn a_refused_batch_changes_nothing() {
    let mut r = runtime();
    let template = minion(&r);
    let a = r.state.spawn(&template, "m/a".into(), [0.0; 3]).unwrap();
    let before = (
        r.state.compiled.len(),
        r.state.live_entities(),
        r.state.structure(),
        link_rows(&r),
    );
    // The last operation is invalid (duplicate ID): the despawn and first spawn do not apply.
    let ops = [
        StructuralOp::Despawn(a),
        StructuralOp::Spawn {
            template: &template,
            id: "m/x".into(),
            position: [0.0; 3],
        },
        StructuralOp::Spawn {
            template: &template,
            id: "hero".into(),
            position: [0.0; 3],
        },
    ];
    let error = format!("{:#}", r.state.apply_structure(&ops).unwrap_err());
    assert!(error.contains("already in use"), "{error}");
    assert_eq!(r.state.resolve(a), Some(a.slot as usize));
    assert!(!r.state.compiled.indices.contains_key("m/x"));
    let after = (
        r.state.compiled.len(),
        r.state.live_entities(),
        r.state.structure(),
        link_rows(&r),
    );
    assert_eq!(before, after);
    // Non-finite position, double despawn: refused the same way.
    for ops in [
        vec![StructuralOp::Spawn {
            template: &template,
            id: "m/nan".into(),
            position: [f32::NAN, 0.0, 0.0],
        }],
        vec![StructuralOp::Despawn(a), StructuralOp::Despawn(a)],
    ] {
        assert!(r.state.apply_structure(&ops).is_err());
        assert_eq!(r.state.resolve(a), Some(a.slot as usize));
    }
    // A valid batch may free an ID and reuse it at once.
    let out = r
        .state
        .apply_structure(&[
            StructuralOp::Despawn(a),
            StructuralOp::Spawn {
                template: &template,
                id: "m/a".into(),
                position: [1.0, 0.0, 0.0],
            },
        ])
        .unwrap();
    let again = out[1].unwrap();
    assert_eq!(out[0], None);
    assert_eq!(again.slot, a.slot);
    assert_eq!(r.state.resolve(a), None);
    assert_eq!(r.state.compiled.indices["m/a"], again.slot as usize);
}

#[test]
fn spawn_despawn_cycles_leave_no_references_or_slot_leaks() {
    let mut r = runtime();
    let template = minion(&r);
    let authored = r.state.compiled.len();
    step(&mut r);
    let mut live: Vec<RuntimeEntityId> = vec![];
    for cycle in 0..200u32 {
        // Grow to 8, inside the zone and in interaction range, then shrink to 0.
        let id = format!("m/{cycle}");
        let pos = [0.0, 0.0, (cycle % 3) as f32 * 0.5];
        live.push(r.state.spawn(&template, id, pos).unwrap());
        step(&mut r);
        if live.len() == 8 || cycle == 199 {
            let ops: Vec<_> = live.drain(..).map(StructuralOp::Despawn).collect();
            r.state.apply_structure(&ops).unwrap();
            step(&mut r);
        }
    }
    // Bounded: at most 8 runtime slots ever existed, all free again.
    assert!(
        r.state.compiled.len() <= authored + 8,
        "{}",
        r.state.compiled.len()
    );
    assert_eq!(r.state.live_entities(), authored);
    assert_eq!(r.state.compiled.indices.len(), authored);
    let tagged: Vec<_> = r.state.entities_tagged("player").collect();
    assert_eq!(tagged, ["hero", "minion"]);
    for slot in authored..r.state.compiled.len() {
        assert!(r.state.is_retired(slot));
        assert_eq!(hp(&r, slot), None);
        assert!(r.state.transforms[slot].is_none());
    }
    assert_eq!(link_rows(&r), vec![r.state.compiled.indices["minion"]]);
    assert_eq!(
        r.state
            .extension::<HealthColumn>(health::KEY)
            .unwrap()
            .len(),
        r.state.compiled.len()
    );
    // Trigger and interaction systems hold only the authored candidates now.
    let trigger = metrics(&r, "trigger");
    assert!(trigger["halted"].is_null(), "{trigger}");
    assert_eq!(trigger["inside"]["zone"], json!(["hero"]), "{trigger}");
    let interact = metrics(&r, "interact");
    assert!(interact["halted"].is_null(), "{interact}");
    let focus = interact["focus"].as_object().unwrap();
    assert!(focus.keys().all(|k| !k.starts_with("m/")), "{interact}");
    // Spawned minions entered the zone (events) and left it silently when despawned.
    assert!(var(&r, "ins").as_i64().unwrap() > 1);
    step(&mut r);
}

#[test]
fn reused_slots_are_rescanned_by_systems_that_refuse_spawned_components() {
    let mut r = runtime();
    let template = minion(&r);
    let a = r.state.spawn(&template, "m/a".into(), [9.0; 3]).unwrap();
    step(&mut r);
    r.state.despawn(a).unwrap();
    // The interactable prefab spawned into the reused slot: interaction halts explicitly
    // (an append-only scan would have missed the reused slot).
    let npc = r.state.compiled.entities[r.state.compiled.indices["npc"]].clone();
    let b = r.state.spawn(&npc, "npc/2".into(), [9.0; 3]).unwrap();
    assert_eq!(b.slot, a.slot);
    step(&mut r);
    let halted = metrics(&r, "interact")["halted"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(halted.contains("npc/2"), "{halted}");
}

#[test]
fn hot_reload_after_despawns_keeps_authored_state_and_drops_free_slots() {
    let mut r = runtime();
    let template = minion(&r);
    let a = r.state.spawn(&template, "m/a".into(), [0.0; 3]).unwrap();
    let b = r.state.spawn(&template, "m/b".into(), [0.0; 3]).unwrap();
    step(&mut r);
    r.state.despawn(a).unwrap();
    step(&mut r);
    let hero = r.state.compiled.indices["hero"];
    r.state
        .extension_mut::<HealthColumn>(health::KEY)
        .unwrap()
        .set(hero, 60.0);
    let mut edited = world();
    edited.title = "Lifecycle (edited)".into();
    r.reconcile(edited, 2).unwrap();
    // Runtime-spawned entities do not survive a reload of authored content; authored
    // simulation state does.
    assert_eq!(
        r.state.compiled.len(),
        r.state.compiled.source.entities.len()
    );
    assert_eq!(r.state.resolve(a), None);
    assert_eq!(r.state.resolve(b), None);
    assert_eq!(hp(&r, r.state.compiled.indices["hero"]), Some(60.0));
    step(&mut r);
    let trigger = metrics(&r, "trigger");
    assert!(trigger["halted"].is_null(), "{trigger}");
}

#[test]
fn the_population_budget_refuses_whole_batches_and_counts_free_slots() {
    let mut r = runtime();
    let template = minion(&r);
    let authored = r.state.compiled.len();
    let spawn = |n: usize, from: usize| -> Vec<StructuralOp<'_>> {
        (from..from + n)
            .map(|i| StructuralOp::Spawn {
                template: &template,
                id: format!("m/{i}"),
                position: [0.0; 3],
            })
            .collect()
    };
    let room = axiom_core::MAX_ENTITIES - authored;
    // One over the budget: nothing is spawned.
    let error = format!(
        "{:#}",
        r.state.apply_structure(&spawn(room + 1, 0)).unwrap_err()
    );
    assert!(error.contains("population budget"), "{error}");
    assert_eq!(r.state.compiled.len(), authored);
    assert_eq!(r.state.compiled.indices.len(), authored);
    // Exactly the budget fits; then even one more is refused.
    let handles = r.state.apply_structure(&spawn(room, 0)).unwrap();
    assert_eq!(r.state.live_entities(), axiom_core::MAX_ENTITIES);
    assert!(r.state.spawn(&template, "late".into(), [0.0; 3]).is_err());
    // A despawn frees room for exactly one spawn, in the same slot.
    let first = handles[0].unwrap();
    r.state.despawn(first).unwrap();
    let late = r.state.spawn(&template, "late".into(), [0.0; 3]).unwrap();
    assert_eq!(late.slot, first.slot);
    assert_eq!(r.state.compiled.len(), axiom_core::MAX_ENTITIES);
    step(&mut r);
}

/// Codex review round 7: a structural batch resolves typed references to entities it spawns
/// later in the same batch.
#[test]
fn a_batch_resolves_references_to_entities_it_spawns_later() {
    let mut r = runtime();
    let mut holder = minion(&r);
    holder
        .components
        .insert("game.link".into(), json!({"target":"later","rank":2}));
    let target = minion(&r);
    let placed = r
        .state
        .apply_structure(&[
            StructuralOp::Spawn {
                template: &holder,
                id: "holder".into(),
                position: [60.0, 0.0, 0.0],
            },
            StructuralOp::Spawn {
                template: &target,
                id: "later".into(),
                position: [70.0, 0.0, 0.0],
            },
        ])
        .unwrap();
    let holder = placed[0].unwrap().slot as usize;
    let later = placed[1].unwrap().slot as usize;
    let table = &r.state.columns["game.link"];
    let row = table.entities.iter().position(|&e| e == holder).unwrap();
    let axiom_core::Column::Entity(targets) = &table.fields["target"] else {
        panic!("entity column")
    };
    assert_eq!(targets[row], Some(later));
}

/// Codex review round 7: `interact.use` with a despawned interactor's ID is refused even
/// before the next step rescans (its slot may already hold another entity).
#[test]
fn interact_use_never_acts_for_a_despawned_interactor() {
    let mut r = runtime();
    let template = minion(&r);
    let a = r.state.spawn(&template, "m/a".into(), [0.0; 3]).unwrap();
    step(&mut r);
    r.state.despawn(a).unwrap();
    let mut other = template.clone();
    other.tags = vec!["crate".into()];
    r.state.spawn(&other, "m/b".into(), [0.0; 3]).unwrap();
    let result = r.command(&axiom_core::gameplay::RuntimeCommand::Call {
        capability: "interact".into(),
        action: "use".into(),
        args: json!({"interactor":"m/a"}),
    });
    assert!(result.is_err(), "{result:?}");
}

/// Codex review round 7: spawn and despawn are refused while an extension is taken out by
/// `with_extension` (its slot hooks could not run).
#[test]
fn structural_changes_are_refused_inside_with_extension() {
    let mut r = runtime();
    let template = minion(&r);
    let refused = r
        .state
        .with_extension(health::KEY, |_: &mut HealthColumn, state| {
            state.spawn(&template, "m/inside".into(), [0.0; 3])
        })
        .unwrap();
    let error = format!("{:#}", refused.unwrap_err());
    assert!(error.contains("with_extension"), "{error}");
    assert!(!r.state.compiled.indices.contains_key("m/inside"));
    // Outside it works, and the hook gave the entity its health.
    let a = r
        .state
        .spawn(&template, "m/outside".into(), [0.0; 3])
        .unwrap();
    assert_eq!(hp(&r, a.slot as usize), Some(30.0));
}

/// Codex review round 7: a hit queued against a runtime entity that is despawned and whose ID
/// is reused before the resolve commits nothing and publishes nothing for the new entity.
#[test]
fn combat_never_commits_a_hit_against_a_replaced_target() {
    use axiom_combat::{Body, Handle, Outcome};
    let w: World = serde_json::from_value(json!({
        "schema_version":2,"id":"stale-combat","title":"Stale combat",
        "capabilities":{"core":1,"combat":1},
        "systems":["combat.resolve"],
        "entities":[{"id":"a","components":{"core.transform":{"position":[0.0,0.0,0.0]}}}],
        "resources":{"combat.session":{"obstacles":[],"bounds":{"min":[-10.0,-10.0],"max":[10.0,10.0]}}}
    }))
    .unwrap();
    let mut r = WorldRuntime::new(w, 1, installed_registry()).unwrap();
    let template = r.state.compiled.entities[0].clone();
    let t = r
        .state
        .spawn(&template, "t".into(), [1.0, 0.0, 0.0])
        .unwrap();
    let body = |id: &str, generation: u64, x: f32| Body {
        handle: Handle {
            id: id.into(),
            generation,
        },
        owner: id.into(),
        position: glam::Vec2::new(x, 0.0),
        radius: 0.3,
        faction: if id == "a" { 0 } else { 1 },
        health: 10.0,
        max_health: 10.0,
        invulnerable: false,
    };
    let a = r.state.ids[0].generation;
    axiom_plugin_combat::snapshot(
        &mut r.state,
        vec![body("a", a, 0.0), body("t", t.generation, 1.0)],
    );
    let hit = axiom_plugin_combat::combat(&r.state)
        .unwrap()
        .scene
        .attempt("a", "t", 5.0, 2.0, None)
        .unwrap();
    axiom_plugin_combat::submit(&mut r.state, vec![hit]);
    // Another system despawns `t` and reuses the ID before the resolve.
    r.state.despawn(t).unwrap();
    r.state
        .spawn(&template, "t".into(), [1.0, 0.0, 0.0])
        .unwrap();
    axiom_plugin_combat::resolve(&mut r.state);
    let combat = axiom_plugin_combat::combat(&r.state).unwrap();
    assert!(
        !combat.receipts.is_empty()
            && combat
                .receipts
                .iter()
                .all(|r| r.outcome == Outcome::Rejected),
        "{:?}",
        combat.receipts
    );
}

/// Codex review round 8: a callback that rolls the state back to a snapshot taken before
/// `with_extension` (whose loan count is zero) neither panics nor leaves spawning refused.
#[test]
fn restoring_a_snapshot_inside_with_extension_keeps_structure_usable() {
    let mut r = runtime();
    let template = minion(&r);
    let snapshot = r.state.clone();
    r.state
        .with_extension(health::KEY, |_: &mut HealthColumn, state| {
            *state = snapshot.clone();
        })
        .unwrap();
    r.state
        .spawn(&template, "m/after".into(), [0.0; 3])
        .unwrap();
}

/// Codex review round 8: a reference that comes from the schema default resolves to an
/// entity spawned later in the same batch, and a spawn hook already sees it.
#[test]
fn a_default_reference_to_a_later_spawn_in_the_batch_resolves() {
    let mut w = world();
    w.component_schemas.insert(
        "game.follow".into(),
        serde_json::from_value(json!({"fields":{"target":{"ty":"entity","default":"later"}}}))
            .unwrap(),
    );
    let mut r = WorldRuntime::new(w, 1, installed_registry()).unwrap();
    let base = minion(&r);
    let mut holder = base.clone();
    holder.components.insert("game.follow".into(), json!({}));
    let target = base.clone();
    let placed = r
        .state
        .apply_structure(&[
            StructuralOp::Spawn {
                template: &holder,
                id: "holder".into(),
                position: [0.0; 3],
            },
            StructuralOp::Spawn {
                template: &target,
                id: "later".into(),
                position: [1.0, 0.0, 0.0],
            },
        ])
        .unwrap();
    let (holder, later) = (placed[0].unwrap(), placed[1].unwrap());
    let table = &r.state.columns["game.follow"];
    let row = table
        .entities
        .iter()
        .position(|&e| e == holder.slot as usize)
        .unwrap();
    let axiom_core::ir::Column::Entity(targets) = &table.fields["target"] else {
        panic!("target is an entity column");
    };
    assert_eq!(targets[row], Some(later.slot as usize));
    // Both got their health from the spawn hook (it ran after the whole batch was placed).
    assert_eq!(hp(&r, holder.slot as usize), Some(30.0));
    assert_eq!(hp(&r, later.slot as usize), Some(30.0));
}

/// Codex review round 9: a callback that rolls back to a snapshot and then spawns keeps the
/// spawned entity's health (the rolled-back state's own column is kept, not the loaned one).
#[test]
fn a_spawn_after_a_rollback_inside_with_extension_keeps_its_health() {
    let mut r = runtime();
    let template = minion(&r);
    let snapshot = r.state.clone();
    let spawned = r
        .state
        .with_extension(health::KEY, |_: &mut HealthColumn, state| {
            *state = snapshot.clone();
            state.spawn(&template, "m/rolled".into(), [0.0; 3])
        })
        .unwrap()
        .unwrap();
    assert_eq!(hp(&r, spawned.slot as usize), Some(30.0));
}

/// Records, for every spawn hook call, whether the batch's `later` entity was in place.
fn probe_hook(state: &mut axiom_runtime::world::RuntimeState, _slot: usize) {
    let placed = state.compiled.indices.get("later").is_some_and(|&s| {
        state
            .compiled
            .entities
            .get(s)
            .is_some_and(|e| e.id == "later")
    });
    if let Some(seen) = state.extension_mut::<Vec<bool>>("probe") {
        seen.push(placed);
    }
}
/// Spawns a child next to `a` from a spawn hook (a nested structural change).
fn spawner_hook(state: &mut axiom_runtime::world::RuntimeState, slot: usize) {
    if state.compiled.entities[slot].id == "a" {
        let template = state.compiled.entities[slot].clone();
        state.spawn(&template, "a/child".into(), [0.0; 3]).unwrap();
    }
}
fn hooked_runtime() -> WorldRuntime {
    use axiom_runtime::extension::{ExtensionCheckpoint, ExtensionSpec};
    let mut registry = installed_registry();
    let mut probe = ExtensionSpec::new(
        |_| Ok(Some(Box::new(Vec::<bool>::new()))),
        ExtensionCheckpoint::Transient,
    );
    probe.spawned = Some(probe_hook);
    registry.extension("probe", probe);
    // After `health` (hooks run in key order).
    let mut spawner = ExtensionSpec::new(|_| Ok(None), ExtensionCheckpoint::Transient);
    spawner.spawned = Some(spawner_hook);
    registry.extension("zz.spawner", spawner);
    WorldRuntime::new(world(), 1, registry).unwrap()
}
/// Codex review round 9: spawn hooks run once the whole batch is placed (a hook for the first
/// spawn already sees the second), and a nested spawn from a hook gets its health.
#[test]
fn spawn_hooks_see_the_whole_batch_and_may_spawn() {
    let mut r = hooked_runtime();
    let template = minion(&r);
    let placed = r
        .state
        .apply_structure(&[
            StructuralOp::Spawn {
                template: &template,
                id: "a".into(),
                position: [0.0; 3],
            },
            StructuralOp::Spawn {
                template: &template,
                id: "later".into(),
                position: [1.0, 0.0, 0.0],
            },
        ])
        .unwrap();
    let seen = r.state.extension::<Vec<bool>>("probe").unwrap();
    assert!(
        seen.len() >= 2 && seen.iter().all(|&placed| placed),
        "{seen:?}"
    );
    let child = r.state.compiled.indices["a/child"];
    assert_eq!(hp(&r, child), Some(30.0));
    for handle in placed.into_iter().flatten() {
        assert_eq!(hp(&r, handle.slot as usize), Some(30.0));
    }
    r.assert_valid().unwrap();
}

/// From `a`'s spawn hook: despawns `later`, spawns a replacement into its slot, damages it.
fn replacing_hook(state: &mut axiom_runtime::world::RuntimeState, slot: usize) {
    if state.compiled.entities[slot].id != "a" {
        return;
    }
    let Some(&later) = state.compiled.indices.get("later") else {
        return;
    };
    let template = state.compiled.entities[later].clone();
    state.despawn(state.ids[later]).unwrap();
    let replacement = state
        .spawn(&template, "replacement".into(), [2.0, 0.0, 0.0])
        .unwrap();
    state
        .extension_mut::<HealthColumn>(health::KEY)
        .unwrap()
        .set(replacement.slot as usize, 10.0);
}
/// Codex review round 10: a deferred spawn hook does not run for an entity an earlier hook
/// despawned; it would reset the replacement that took its slot.
#[test]
fn deferred_spawn_hooks_skip_entities_an_earlier_hook_replaced() {
    use axiom_runtime::extension::{ExtensionCheckpoint, ExtensionSpec};
    let mut registry = installed_registry();
    let mut replacer = ExtensionSpec::new(|_| Ok(None), ExtensionCheckpoint::Transient);
    replacer.spawned = Some(replacing_hook);
    registry.extension("zz.replacer", replacer);
    let mut r = WorldRuntime::new(world(), 1, registry).unwrap();
    let template = minion(&r);
    r.state
        .apply_structure(&[
            StructuralOp::Spawn {
                template: &template,
                id: "a".into(),
                position: [0.0; 3],
            },
            StructuralOp::Spawn {
                template: &template,
                id: "later".into(),
                position: [1.0, 0.0, 0.0],
            },
        ])
        .unwrap();
    assert!(!r.state.compiled.indices.contains_key("later"));
    let replacement = r.state.compiled.indices["replacement"];
    assert_eq!(hp(&r, replacement), Some(10.0));
    r.assert_valid().unwrap();
}

/// Codex review round 10: rolling back to a state that does not have the loaned extension
/// does not bring the extension back.
#[test]
fn a_rollback_to_a_state_without_the_extension_does_not_resurrect_it() {
    use axiom_runtime::extension::{ExtensionCheckpoint, ExtensionSpec};
    let without = runtime();
    let mut registry = installed_registry();
    registry.extension(
        "test.extra",
        ExtensionSpec::new(|_| Ok(Some(Box::new(0u32))), ExtensionCheckpoint::Transient),
    );
    let mut r = WorldRuntime::new(world(), 1, registry).unwrap();
    assert!(r.state.has_extension("test.extra"));
    r.state
        .with_extension("test.extra", |_: &mut u32, state| {
            *state = without.state.clone();
        })
        .unwrap();
    assert!(!r.state.has_extension("test.extra"));
    // Loans still work afterwards.
    let template = minion(&r);
    r.state
        .with_extension(health::KEY, |_: &mut HealthColumn, _| ())
        .unwrap();
    r.state
        .spawn(&template, "m/after".into(), [0.0; 3])
        .unwrap();
}

/// Codex review rounds 11 and 12: a snapshot taken during one loan, restored during a later
/// loan, never gets the later loan's value (it belongs to another world: here the slot was
/// reused by another entity with other health). The state stays explicitly incomplete:
/// structure, checkpoints and steps are refused.
#[test]
fn a_snapshot_from_an_earlier_loan_never_takes_a_later_loans_value() {
    let mut r = runtime();
    let template = minion(&r);
    let old = r.state.spawn(&template, "old".into(), [0.0; 3]).unwrap();
    let during = r
        .state
        .with_extension(health::KEY, |_: &mut HealthColumn, state| state.clone())
        .unwrap();
    r.state.despawn(old).unwrap();
    let replacement = r
        .state
        .spawn(&template, "replacement".into(), [0.0; 3])
        .unwrap();
    assert_eq!(replacement.slot, old.slot);
    r.state
        .extension_mut::<HealthColumn>(health::KEY)
        .unwrap()
        .set(replacement.slot as usize, 10.0);
    r.state
        .with_extension(health::KEY, |_: &mut HealthColumn, state| {
            *state = during.clone();
        })
        .unwrap();
    assert!(!r.state.has_extension(health::KEY));
    assert_eq!(hp(&r, old.slot as usize), None);
    let error = format!(
        "{:#}",
        r.state
            .spawn(&template, "m/x".into(), [0.0; 3])
            .unwrap_err()
    );
    assert!(error.contains("lent out"), "{error}");
    assert!(format!("{:#}", r.checkpoint().unwrap_err()).contains("lent out"));
    // Codex review round 13: a reload would carry health over by its owner's rule only
    // when the extension is present; refused instead of resetting it.
    let error = format!("{:#}", r.reconcile(world(), 2).unwrap_err());
    assert!(error.contains("lent out"), "{error}");
    let tick = r.state.tick;
    step(&mut r);
    assert_eq!(r.state.tick, tick);
    let fault = r.state.events.fault.clone().expect("a fault");
    assert!(fault.to_string().contains("extension_lent"), "{fault}");
}

/// Codex review round 12: a loan whose callback restores a snapshot taken earlier in the
/// same loan gets its value back (same world: structure cannot change during a loan).
#[test]
fn a_snapshot_from_the_same_loan_gets_the_value_back() {
    let mut r = runtime();
    let template = minion(&r);
    r.state
        .with_extension(health::KEY, |_: &mut HealthColumn, state| {
            let snapshot = state.clone();
            *state = snapshot;
        })
        .unwrap();
    assert!(r.state.has_extension(health::KEY));
    r.state
        .spawn(&template, "m/after".into(), [0.0; 3])
        .unwrap();
}

/// Codex review round 11: a snapshot taken during a loan and restored outside of one has
/// the extension lent out: spawning and checkpoints are refused explicitly, not done without
/// the extension.
#[test]
fn a_state_with_a_lent_extension_refuses_structure_and_checkpoints() {
    let mut r = runtime();
    let template = minion(&r);
    let during = r
        .state
        .with_extension(health::KEY, |_: &mut HealthColumn, state| state.clone())
        .unwrap();
    r.state = during;
    let error = format!(
        "{:#}",
        r.state
            .spawn(&template, "m/x".into(), [0.0; 3])
            .unwrap_err()
    );
    assert!(error.contains("lent out"), "{error}");
    let error = format!("{:#}", r.checkpoint().unwrap_err());
    assert!(error.contains("lent out"), "{error}");
}

thread_local! {
    static BEFORE_BATCH: std::cell::RefCell<Option<axiom_runtime::world::RuntimeState>> =
        const { std::cell::RefCell::new(None) };
}
/// From `a`'s spawn hook: rolls back to the state before the batch, spawns two replacements
/// (the second takes `later`'s slot and, the generation counter rewound too, its handle)
/// and damages the second.
fn rollback_hook(state: &mut axiom_runtime::world::RuntimeState, slot: usize) {
    if state.compiled.entities.get(slot).map(|e| e.id.as_str()) != Some("a") {
        return;
    }
    let Some(before) = BEFORE_BATCH.with(|b| b.borrow_mut().take()) else {
        return;
    };
    let template = state.compiled.entities[slot].clone();
    *state = before;
    state.spawn(&template, "first".into(), [0.0; 3]).unwrap();
    let second = state
        .spawn(&template, "second".into(), [1.0, 0.0, 0.0])
        .unwrap();
    state
        .extension_mut::<HealthColumn>(health::KEY)
        .unwrap()
        .set(second.slot as usize, 10.0);
}
/// Codex review round 11: after a hook rolls the state back, the batch's remaining hooks do
/// not run (they would reset an entity that took a batch handle).
#[test]
fn a_rollback_in_a_spawn_hook_stops_the_rest_of_the_batch() {
    use axiom_runtime::extension::{ExtensionCheckpoint, ExtensionSpec};
    let mut registry = installed_registry();
    let mut roller = ExtensionSpec::new(|_| Ok(None), ExtensionCheckpoint::Transient);
    roller.spawned = Some(rollback_hook);
    registry.extension("zz.rollback", roller);
    let mut r = WorldRuntime::new(world(), 1, registry).unwrap();
    let template = minion(&r);
    BEFORE_BATCH.with(|b| *b.borrow_mut() = Some(r.state.clone()));
    // Codex review round 12: the batch's handles would name the replacements (the generation
    // counter was rewound), so none is returned.
    let error = r
        .state
        .apply_structure(&[
            StructuralOp::Spawn {
                template: &template,
                id: "a".into(),
                position: [0.0; 3],
            },
            StructuralOp::Spawn {
                template: &template,
                id: "later".into(),
                position: [1.0, 0.0, 0.0],
            },
        ])
        .unwrap_err();
    assert!(
        format!("{error:#}").contains("handles are void"),
        "{error:#}"
    );
    let second = r.state.compiled.indices["second"];
    assert_eq!(hp(&r, second), Some(10.0));
    assert!(!r.state.compiled.indices.contains_key("a"));
}

thread_local! {
    static BEFORE_DESPAWN: std::cell::RefCell<Option<axiom_runtime::world::RuntimeState>> =
        const { std::cell::RefCell::new(None) };
}
/// From a despawn hook: rolls back to the snapshot (taken before `a` and `b` were spawned).
fn despawn_rollback_hook(state: &mut axiom_runtime::world::RuntimeState, _slot: usize) {
    if let Some(before) = BEFORE_DESPAWN.with(|b| b.borrow_mut().take()) {
        *state = before;
    }
}
/// Codex review round 12: a despawn hook that rolls the state back ends the batch with an
/// error instead of retiring the next slot in a state that does not have it (a panic).
#[test]
fn a_rollback_in_a_despawn_hook_ends_the_batch_without_a_panic() {
    use axiom_runtime::extension::{ExtensionCheckpoint, ExtensionSpec};
    let mut registry = installed_registry();
    let mut roller = ExtensionSpec::new(|_| Ok(None), ExtensionCheckpoint::Transient);
    roller.despawned = Some(despawn_rollback_hook);
    registry.extension("zz.rollback", roller);
    // Codex review round 13: in either order (the first hook's slot is not freed in the
    // restored state).
    for reversed in [false, true] {
        let mut r = WorldRuntime::new(world(), 1, registry.clone()).unwrap();
        let template = minion(&r);
        let before = r.state.clone();
        let a = r.state.spawn(&template, "a".into(), [0.0; 3]).unwrap();
        let b = r
            .state
            .spawn(&template, "b".into(), [1.0, 0.0, 0.0])
            .unwrap();
        BEFORE_DESPAWN.with(|s| *s.borrow_mut() = Some(before));
        let ops = if reversed {
            [StructuralOp::Despawn(b), StructuralOp::Despawn(a)]
        } else {
            [StructuralOp::Despawn(a), StructuralOp::Despawn(b)]
        };
        let error = r.state.apply_structure(&ops).unwrap_err();
        assert!(
            format!("{error:#}").contains("handles are void"),
            "{error:#}"
        );
        assert!(!r.state.compiled.indices.contains_key("a"));
        assert!(!r.state.compiled.indices.contains_key("b"));
        // The restored state is usable: no slot past its end is on its free list.
        for id in ["c", "d", "e"] {
            r.state.spawn(&template, id.into(), [0.0; 3]).unwrap();
        }
        r.assert_valid().unwrap();
    }
}

thread_local! {
    static BATCH_SNAPSHOT: std::cell::RefCell<Option<axiom_runtime::world::RuntimeState>> =
        const { std::cell::RefCell::new(None) };
}
/// Runs before the health hook (key order): snapshots the state at `a`'s hook and restores
/// it at `b`'s, where `a`'s health is not yet initialized in the snapshot.
fn same_batch_snapshot_hook(state: &mut axiom_runtime::world::RuntimeState, slot: usize) {
    match state.compiled.entities[slot].id.as_str() {
        "a" => BATCH_SNAPSHOT.with(|s| *s.borrow_mut() = Some(state.clone())),
        "b" => {
            if let Some(snapshot) = BATCH_SNAPSHOT.with(|s| s.borrow_mut().take()) {
                *state = snapshot;
            }
        }
        _ => {}
    }
}
/// Codex review round 13: restoring a snapshot taken earlier in the same batch is noticed
/// (every clone has a new identity), so the batch reports it instead of succeeding with an
/// entity whose health was never initialized.
#[test]
fn a_snapshot_from_the_same_batch_is_noticed() {
    use axiom_runtime::extension::{ExtensionCheckpoint, ExtensionSpec};
    let mut registry = installed_registry();
    let mut snap = ExtensionSpec::new(|_| Ok(None), ExtensionCheckpoint::Transient);
    snap.spawned = Some(same_batch_snapshot_hook);
    registry.extension("aa.snapshot", snap);
    let mut r = WorldRuntime::new(world(), 1, registry).unwrap();
    let template = minion(&r);
    let error = r
        .state
        .apply_structure(&[
            StructuralOp::Spawn {
                template: &template,
                id: "a".into(),
                position: [0.0; 3],
            },
            StructuralOp::Spawn {
                template: &template,
                id: "b".into(),
                position: [1.0, 0.0, 0.0],
            },
        ])
        .unwrap_err();
    assert!(
        format!("{error:#}").contains("handles are void"),
        "{error:#}"
    );
}

thread_local! {
    static NESTED: std::cell::RefCell<Option<(usize, RuntimeEntityId, CompiledEntity, String)>> =
        const { std::cell::RefCell::new(None) };
}
/// From `a`'s despawn hook: despawns `b` and spawns `c` (which would take `b`'s slot).
fn reentrant_despawn_hook(state: &mut axiom_runtime::world::RuntimeState, slot: usize) {
    // The entity ID is already cleared when despawn hooks run: `a` is known by its slot.
    let Some((a, b, template, _)) = NESTED.with(|n| n.borrow().clone()) else {
        return;
    };
    if slot != a {
        return;
    }
    let error = match state.despawn(b) {
        Ok(()) => match state.spawn(&template, "c".into(), [0.0; 3]) {
            Ok(_) => String::new(),
            Err(e) => format!("{e:#}"),
        },
        Err(e) => format!("{e:#}"),
    };
    NESTED.with(|n| n.borrow_mut().as_mut().unwrap().3 = error);
}
/// Codex review round 13: a despawn hook cannot change the structure the running batch
/// validated (it would delete a replacement that took a slot of the batch).
#[test]
fn a_despawn_hook_cannot_restructure_the_running_batch() {
    use axiom_runtime::extension::{ExtensionCheckpoint, ExtensionSpec};
    let mut registry = installed_registry();
    let mut hook = ExtensionSpec::new(|_| Ok(None), ExtensionCheckpoint::Transient);
    hook.despawned = Some(reentrant_despawn_hook);
    registry.extension("zz.reenter", hook);
    let mut r = WorldRuntime::new(world(), 1, registry).unwrap();
    let template = minion(&r);
    let a = r.state.spawn(&template, "a".into(), [0.0; 3]).unwrap();
    let b = r
        .state
        .spawn(&template, "b".into(), [1.0, 0.0, 0.0])
        .unwrap();
    NESTED.with(|n| *n.borrow_mut() = Some((a.slot as usize, b, template.clone(), String::new())));
    r.state
        .apply_structure(&[StructuralOp::Despawn(a), StructuralOp::Despawn(b)])
        .unwrap();
    let error = NESTED.with(|n| n.borrow().as_ref().unwrap().3.clone());
    assert!(error.contains("inside a despawn hook"), "{error}");
    for id in ["a", "b", "c"] {
        assert!(!r.state.compiled.indices.contains_key(id), "{id}");
    }
    r.assert_valid().unwrap();
    // Outside the batch, structural changes work again.
    r.state.spawn(&template, "c".into(), [0.0; 3]).unwrap();
}

static NEEDS_RAN: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
static REPLACE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// At `begin_tick`: restores, during a second health loan, a snapshot taken in a first one.
struct Replacer;
impl axiom_runtime::world::RuntimeSystem for Replacer {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
    fn step(&mut self, _: &mut axiom_runtime::world::RuntimeState, _: &ActionMap) {}
    fn begin_tick(&mut self, state: &mut axiom_runtime::world::RuntimeState) {
        if !REPLACE.load(std::sync::atomic::Ordering::SeqCst) {
            return;
        }
        let during = state
            .with_extension(health::KEY, |_: &mut HealthColumn, s| s.clone())
            .unwrap();
        state.with_extension(health::KEY, |_: &mut HealthColumn, s| *s = during.clone());
    }
}
/// Requires health (as a system that checked it at `world_ready` may).
struct Needs;
impl axiom_runtime::world::RuntimeSystem for Needs {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
    fn step(&mut self, state: &mut axiom_runtime::world::RuntimeState, _: &ActionMap) {
        state.extension::<HealthColumn>(health::KEY).unwrap();
        NEEDS_RAN.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }
}
/// Codex review round 13: a state made incomplete during a tick runs no further system
/// callback in that tick (a later system would run without the extension).
#[test]
fn a_loan_mismatch_during_a_tick_stops_the_tick() {
    let mut registry = installed_registry();
    for (id, phase) in [("test.replace", 0), ("test.needs", 1)] {
        registry.authoring.systems.insert(
            id.into(),
            axiom_core::SystemDescriptor {
                id: id.into(),
                capability: "core".into(),
                phase,
                reads: vec![],
                writes: vec![],
                after: vec![],
            },
        );
    }
    registry.factories.insert("test.replace".into(), |_| {
        Ok(Box::new(Replacer) as Box<dyn axiom_runtime::world::RuntimeSystem>)
    });
    registry.factories.insert("test.needs".into(), |_| {
        Ok(Box::new(Needs) as Box<dyn axiom_runtime::world::RuntimeSystem>)
    });
    let mut w = world();
    w.systems.insert(0, "test.needs".into());
    w.systems.insert(0, "test.replace".into());
    let mut r = WorldRuntime::new(w, 1, registry).unwrap();
    // Control: without the replacement the system runs.
    step(&mut r);
    assert_eq!(NEEDS_RAN.load(std::sync::atomic::Ordering::SeqCst), 1);
    REPLACE.store(true, std::sync::atomic::Ordering::SeqCst);
    step(&mut r);
    assert_eq!(NEEDS_RAN.load(std::sync::atomic::Ordering::SeqCst), 1);
    let fault = r.state.events.fault.clone().expect("a fault");
    assert!(fault.to_string().contains("extension_lent"), "{fault}");
}
