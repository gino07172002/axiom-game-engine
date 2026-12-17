//! Entity handles across hot reload and checkpoint restore (Codex review of engine separation
//! M4): a kept handle still resolves after its entity moved to another slot, and a restore
//! into a reloaded runtime leaves per-slot trackers in step with the handles, so the next
//! ordinary spawn is not mistaken for a respawn of an authored entity.
use axiom_core::World;
use axiom_official::installed_registry;
use axiom_runtime::world::{ActionMap, WorldRuntime};
use serde_json::json;

/// A player and a `minion` prefab; `npc` (an authored interaction target) only when asked.
fn world(npc: bool, zone: bool) -> World {
    let mut entities = Vec::new();
    if zone {
        entities.push(
            json!({"id":"marker","components":{"core.transform":{"position":[5.0,0.0,0.0]}}}),
        );
    }
    entities.push(json!({"id":"hero","tags":["player"],"components":{"core.transform":{"position":[0.0,0.0,1.0]}}}));
    entities.push(json!({"id":"minion","tags":["minion"],"components":{"core.transform":{"position":[40.0,0.0,0.0]}}}));
    if npc {
        entities.push(
            json!({"id":"npc","components":{"core.transform":{"position":[0.0,0.0,0.0]},
            "interact.target":{"range":3.0,"event":"talk","interactor":{"tags":["player"]}}}}),
        );
    }
    serde_json::from_value(json!({
        "schema_version":2,"id":"handles","title":"Handles",
        "capabilities":{"core":1,"interact":1,"behavior":1,"save":1},
        "systems":["interact.focus","behavior.execute"],
        "entities": entities,
        "resources":{"input.bindings":{"buttons":{"interact":"KeyE"}},"behavior.program":{
            "variables":{"talks":0},
            "events":{"talk":{"fields":{"interactor":"text","target":"text"}}},
            "rules":[{"id":"talk","event":"talk","actions":[{"kind":"add","variable":"talks","value":{"kind":"literal","value":1}}]}]}}
    }))
    .unwrap()
}

fn step(r: &mut WorldRuntime, n: usize) {
    for _ in 0..n {
        r.step(&ActionMap::default());
    }
}

fn talk(r: &mut WorldRuntime) -> anyhow::Result<serde_json::Value> {
    r.command(&axiom_core::gameplay::RuntimeCommand::Call {
        capability: "interact".into(),
        action: "use".into(),
        args: json!({"interactor":"hero","target":"npc"}),
    })
}

#[test]
fn restore_after_a_reload_keeps_interaction_running_through_the_next_spawn() {
    let mut r = WorldRuntime::new(world(false, false), 1, installed_registry()).unwrap();
    step(&mut r, 2);
    // The reload adds an authored target: it gets a fresh handle generation.
    r.reconcile(world(true, false), 2).unwrap();
    step(&mut r, 2);
    let saved = r.checkpoint().unwrap();
    r.restore_checkpoint(&saved).unwrap();
    // An ordinary spawn changes the structure; trackers rescan.
    let template = r.state.compiled.entities[r.state.compiled.indices["minion"]].clone();
    r.state
        .spawn(&template, "m/1".into(), [30.0, 0.0, 0.0])
        .unwrap();
    step(&mut r, 2);
    let reply = talk(&mut r);
    let error = reply.as_ref().err().map(|e| format!("{e:#}"));
    assert!(
        !error.as_deref().unwrap_or("").contains("halted"),
        "interaction halted after restore: {error:?}"
    );
    assert!(reply.is_ok(), "{error:?}");
}

#[test]
fn a_kept_handle_resolves_after_a_reload_moves_its_entity() {
    let mut r = WorldRuntime::new(world(false, true), 1, installed_registry()).unwrap();
    let slot = r.state.compiled.indices["hero"];
    let kept = r.state.ids[slot];
    assert_eq!(r.state.resolve(kept), Some(slot));
    // Removing the entity above it renumbers the hero's slot.
    r.reconcile(world(false, false), 2).unwrap();
    let moved = r.state.compiled.indices["hero"];
    assert_ne!(moved, slot);
    assert_eq!(r.state.resolve(kept), Some(moved));
}
