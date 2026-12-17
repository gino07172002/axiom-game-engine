//! Checkpoint contract (engine separation M4, SAVE-01..04): versioned plugin state envelopes,
//! explicit refusals that leave the running runtime untouched, restoring over runtime-spawned
//! entities, and same-build replay of checkpoint → restore → N ticks.
use axiom_core::{ContentPackage, World};
use axiom_official::installed_registry;
use axiom_runtime::{
    checkpoint::{Checkpoint, ExtensionEnvelope},
    scenario::state_hash,
    world::{ActionMap, WorldRuntime},
};
use serde_json::{json, Value};

/// behavior-lab (FSM enemies with health) with a seeded random transition and saves on.
fn lab() -> World {
    let mut w = ContentPackage::load(
        concat!(env!("CARGO_MANIFEST_DIR"), "/../../content/behavior-lab"),
        &installed_registry().authoring,
    )
    .unwrap()
    .world;
    w.capabilities.insert("save".into(), 1);
    w.resources.insert("core.rng".into(), json!({"seed": 11}));
    let machine = &mut w.resources.get_mut("fsm.machines").unwrap()["machines"]["enemy.basic"];
    machine["transitions"].as_array_mut().unwrap().insert(
        1,
        json!({"from":"idle","to":"chase","when":{"kind":"chance","per_tick":0.01}}),
    );
    w
}
fn runtime(w: World) -> WorldRuntime {
    WorldRuntime::new(w, 1, installed_registry()).unwrap()
}
fn steps(r: &mut WorldRuntime, n: u32) {
    for _ in 0..n {
        r.step(&ActionMap::default());
    }
}
/// What must not change when a restore is refused.
fn fingerprint(r: &WorldRuntime) -> (String, u64, usize, Value) {
    (
        state_hash(r).unwrap(),
        r.state.tick,
        r.state.compiled.len(),
        r.observation().metrics["fsm"].clone(),
    )
}

#[test]
fn plugin_state_is_saved_in_versioned_envelopes() {
    let mut r = runtime(lab());
    steps(&mut r, 20);
    let saved = r.checkpoint().unwrap();
    let health = &saved.extensions["health"];
    assert_eq!(health.owner, "axiom.stats");
    assert_eq!(health.version, 1);
    assert!(health.state.is_array(), "{:?}", health.state);
    assert!(!saved.systems.is_empty());
    assert_eq!(
        saved.system_versions.keys().collect::<Vec<_>>(),
        saved.systems.keys().collect::<Vec<_>>(),
        "every saved system state carries its version"
    );
    // The serialized form round-trips, and a save without versions (an older writer) reads
    // as version 1.
    let json = serde_json::to_value(&saved).unwrap();
    assert_eq!(json["extensions"]["health"]["owner"], "axiom.stats");
    let mut older = json.clone();
    older.as_object_mut().unwrap().remove("system_versions");
    let older: Checkpoint = serde_json::from_value(older).unwrap();
    let mut other = runtime(lab());
    other.restore_checkpoint(&older).unwrap();
    assert_eq!(state_hash(&other).unwrap(), state_hash(&r).unwrap());
}

#[test]
fn broken_saves_are_refused_and_leave_the_runtime_unchanged() {
    let mut source = runtime(lab());
    steps(&mut source, 30);
    let good = source.checkpoint().unwrap();
    let mut r = runtime(lab());
    steps(&mut r, 7);
    let before = fingerprint(&r);
    type Break = fn(&mut Checkpoint);
    let cases: [(&str, Break, &str); 12] = [
        ("save version", |c| c.save_version = 2, "version"),
        (
            "engine version",
            |c| c.engine_version = "9.9.9".into(),
            "engine version",
        ),
        (
            "newer extension state",
            |c| c.extensions.get_mut("health").unwrap().version = 2,
            "not readable",
        ),
        (
            "extension of another plugin",
            |c| c.extensions.get_mut("health").unwrap().owner = "someone.else".into(),
            "belongs to",
        ),
        (
            "extension of a missing plugin",
            |c| {
                c.extensions.insert(
                    "ghost".into(),
                    ExtensionEnvelope {
                        owner: "ghost.plugin".into(),
                        version: 1,
                        state: json!({}),
                    },
                );
            },
            "not installed",
        ),
        (
            "bad extension data",
            |c| c.extensions.get_mut("health").unwrap().state = json!("garbage"),
            "health",
        ),
        (
            "newer system state",
            |c| {
                let id = c.systems.keys().next().unwrap().clone();
                c.system_versions.insert(id, 9);
            },
            "not readable",
        ),
        (
            "state of a system the world does not run",
            |c| {
                c.systems.insert("ghost.system".into(), json!({}));
            },
            "does not run",
        ),
        (
            "invalid entity reference",
            |c| c.disabled_entities.push("nobody".into()),
            "nobody",
        ),
        (
            "invalid control reference",
            |c| {
                c.control_suppressed.insert("nobody".into(), 1);
            },
            "nobody",
        ),
        (
            "content mismatch",
            |c| c.content.title = "edited".into(),
            "content mismatch",
        ),
        (
            // Without the health entry the save reads as the pre-plugin form, whose
            // per-entity health is missing: refused, not restarted from the content.
            "missing health state",
            |c| {
                c.extensions.remove("health");
            },
            "layout mismatch",
        ),
    ];
    for (name, break_it, expect) in cases {
        let mut bad = good.clone();
        break_it(&mut bad);
        let error = format!("{:#}", r.restore_checkpoint(&bad).unwrap_err());
        assert!(error.contains(expect), "{name}: {error}");
        assert_eq!(fingerprint(&r), before, "{name} changed the runtime");
    }
    // Unreadable JSON never reaches the runtime: unknown envelope fields are refused.
    let mut json = serde_json::to_value(&good).unwrap();
    json["extensions"]["health"]["extra"] = json!(1);
    assert!(serde_json::from_value::<Checkpoint>(json).is_err());
    // The good save still restores afterwards.
    r.restore_checkpoint(&good).unwrap();
    assert_eq!(state_hash(&r).unwrap(), state_hash(&source).unwrap());
}

#[test]
fn saves_move_between_the_official_and_the_neutral_host_only_when_nothing_is_lost() {
    // Content without health. The official host saves a provably empty health envelope (one
    // null per authored entity); the neutral host has no health owner and saves none.
    let mut w = World::empty("plain");
    w.capabilities.insert("save".into(), 1);
    let mut crate_ = axiom_core::Entity::new("crate");
    crate_
        .set("core.transform", json!({"position":[0.0, 0.0, 0.0]}))
        .unwrap();
    w.entities.push(crate_);
    let mut stock = WorldRuntime::new(w.clone(), 1, installed_registry()).unwrap();
    let mut bare = WorldRuntime::new(w, 1, axiom_runtime::standard_registry()).unwrap();
    let from_stock = stock.checkpoint().unwrap();
    assert_eq!(from_stock.extensions["health"].state, json!([null]));
    bare.restore_checkpoint(&from_stock).unwrap();
    let from_bare = bare.checkpoint().unwrap();
    assert!(from_bare.extensions.is_empty());
    // The official host reads it at version 0: no entity has health, nothing to restore.
    stock.restore_checkpoint(&from_bare).unwrap();
    // Anything but that exact empty form is refused where the owner is missing (a refused
    // restore leaves the runtime as it was).
    for (envelope, expect) in [
        (
            json!({"owner":"other.plugin","version":1,"state":[null]}),
            "other.plugin",
        ),
        (
            json!({"owner":"axiom.stats","version":999,"state":[null]}),
            "not installed",
        ),
        (
            json!({"owner":"axiom.stats","version":1,"state":[]}),
            "not installed",
        ),
        (
            json!({"owner":"axiom.stats","version":1,"state":[{"value":5.0,"max":10.0}]}),
            "not installed",
        ),
    ] {
        let mut c = from_stock.clone();
        c.extensions.insert(
            "health".into(),
            serde_json::from_value(envelope.clone()).unwrap(),
        );
        let error = format!("{:#}", bare.restore_checkpoint(&c).unwrap_err());
        assert!(
            error.contains("health") && error.contains(expect),
            "{envelope}: {error}"
        );
    }
}

#[test]
fn restoring_drops_runtime_spawned_entities() {
    let mut r = runtime(lab());
    steps(&mut r, 5);
    let saved = r.checkpoint().unwrap();
    let hash = state_hash(&r).unwrap();
    let template = r.state.compiled.entities[0].clone();
    let spawned = r.state.spawn(&template, "extra".into(), [0.0; 3]).unwrap();
    steps(&mut r, 3);
    // Saving refuses runtime-spawned entities (they are not persisted), explicitly.
    let error = format!("{:#}", r.checkpoint().unwrap_err());
    assert!(error.contains("runtime-spawned"), "{error}");
    r.restore_checkpoint(&saved).unwrap();
    assert_eq!(r.state.resolve(spawned), None);
    assert!(!r.state.compiled.indices.contains_key("extra"));
    assert_eq!(state_hash(&r).unwrap(), hash);
    // Handles issued later never collide with the dropped one.
    let again = r.state.spawn(&template, "extra".into(), [0.0; 3]).unwrap();
    assert!(again.generation > spawned.generation);
}

#[test]
fn checkpoint_restore_and_replay_match_the_uninterrupted_run() {
    let mut r = runtime(lab());
    steps(&mut r, 40);
    let saved = r.checkpoint().unwrap();
    let trace = |r: &mut WorldRuntime| {
        (0..12)
            .map(|_| {
                steps(r, 10);
                (
                    state_hash(r).unwrap(),
                    r.observation().metrics["fsm"].clone(),
                )
            })
            .collect::<Vec<_>>()
    };
    let uninterrupted = trace(&mut r);
    // Into the same runtime, and into a fresh one built from the same content.
    r.restore_checkpoint(&saved).unwrap();
    assert_eq!(trace(&mut r), uninterrupted);
    let mut fresh = runtime(lab());
    fresh.restore_checkpoint(&saved).unwrap();
    assert_eq!(trace(&mut fresh), uninterrupted);
    // Through the serialized form too.
    let bytes = serde_json::to_vec(&saved).unwrap();
    let mut loaded = runtime(lab());
    loaded
        .restore_checkpoint(&serde_json::from_slice(&bytes).unwrap())
        .unwrap();
    assert_eq!(trace(&mut loaded), uninterrupted);
    // The random enemy transition actually ran (the trace is not trivially constant).
    assert_ne!(uninterrupted.first(), uninterrupted.last());
}
