//! Health owned by an optional plugin (engine separation ADR-SEP-04): who owns `core.health`,
//! what happens without the owner, checkpoints in the new and the legacy form, hot reload and
//! the scenario hash.
use axiom_core::{
    health::{self, HealthColumn},
    Entity, World,
};
use axiom_runtime::{
    checkpoint::Checkpoint,
    scenario::state_hash,
    world::{ActionMap, RuntimeRegistry, WorldRuntime},
};
use serde_json::{json, Value};

fn with_stats() -> RuntimeRegistry {
    let mut r = axiom_runtime::standard_registry();
    r.try_add(axiom_plugin_stats::StatsPlugin).unwrap();
    r
}
fn entity(id: &str, hp: Option<f32>) -> Entity {
    let mut e = Entity::new(id);
    e.tags = vec![id.into()];
    e.set("core.transform", json!({"position":[0.0, 0.0, 0.0]}))
        .unwrap();
    if let Some(hp) = hp {
        e.set("core.health", json!({"value":hp,"max":100.0}))
            .unwrap();
    }
    e
}
/// `hero` has health; `crate` does not.
fn arena(hp: f32) -> World {
    let mut w = World::empty("arena");
    w.capabilities.insert("save".into(), 1);
    w.entities = vec![entity("hero", Some(hp)), entity("crate", None)];
    w
}
fn hp(r: &WorldRuntime, id: &str) -> Option<f32> {
    health::value(
        r.state.extension::<HealthColumn>(health::KEY),
        r.state.compiled.indices[id],
    )
}
fn set_hp(r: &mut WorldRuntime, id: &str, value: f32) {
    let slot = r.state.compiled.indices[id];
    r.state
        .extension_mut::<HealthColumn>(health::KEY)
        .unwrap()
        .set(slot, value);
}

#[test]
fn only_the_stats_plugin_owns_core_health() {
    for registry in [
        axiom_runtime::base_registry(),
        axiom_runtime::standard_registry(),
    ] {
        assert!(!registry.authoring.components.contains_key("core.health"));
        assert!(!registry.extensions.contains_key(health::KEY));
    }
    let official = axiom_official::official_registry();
    assert!(official.authoring.components.contains_key("core.health"));
    assert!(official.extensions.contains_key(health::KEY));
    assert_eq!(official.plugins[0], "axiom.stats");
    // Without the owner, content that uses the component does not load.
    let error = WorldRuntime::new(arena(80.0), 1, axiom_runtime::standard_registry())
        .err()
        .map(|e| format!("{e:#}"))
        .unwrap();
    assert!(error.contains("core.health"), "{error}");
    // With it, every slot is covered and entities without the component have none.
    let r = WorldRuntime::new(arena(80.0), 1, with_stats()).unwrap();
    assert_eq!(hp(&r, "hero"), Some(80.0));
    assert_eq!(hp(&r, "crate"), None);
}

#[test]
fn fsm_health_features_are_refused_without_the_owner() {
    let mut w = World::empty("fsm");
    w.capabilities.insert("fsm".into(), 1);
    w.systems.push("fsm.step".into());
    w.resources.insert(
        "fsm.machines".into(),
        json!({"machines":{"brute":{"initial":"hit","states":{
            "hit":{"action":{"kind":"attack","tag":"crate","range":2.0,"damage":5.0,"interval_ticks":10}}}}}}),
    );
    let mut brute = entity("brute", None);
    brute
        .components
        .insert("fsm.agent".into(), json!({"machine":"brute"}));
    w.entities = vec![brute, entity("crate", None)];
    let error = WorldRuntime::new(w.clone(), 1, axiom_runtime::standard_registry())
        .err()
        .map(|e| format!("{e:#}"))
        .unwrap();
    assert!(
        error.contains("install the plugin that owns core.health"),
        "{error}"
    );
    // A game of it lists the owner, although no entity has health (Codex review round 3).
    let official = axiom_official::official_registry();
    let ids: Vec<_> =
        axiom_runtime::packaging::required_plugins(&official.authoring, &official.plugins, &w)
            .unwrap()
            .into_iter()
            .map(|(id, _)| id)
            .collect();
    assert!(ids.iter().any(|id| id == health::OWNER), "{ids:?}");
    // Codex review rounds 4 and 5: a machine is counted as compiled (a wildcard transition
    // into the only state is no edge), every defined machine counts (a native system may
    // create its agent), and an invalid definition is an error, never a panic.
    let required = |machines: Value| {
        let mut world = w.clone();
        world.resources.insert("fsm.machines".into(), machines);
        axiom_runtime::packaging::required_plugins(&official.authoring, &official.plugins, &world)
            .map(|ids| ids.into_iter().any(|(id, _)| id == health::OWNER))
    };
    let idle = json!({"initial":"idle","states":{"idle":{"action":{"kind":"stop"}}},
        "transitions":[{"from":"*","to":"idle","when":{"kind":"health_below","value":10.0}}]});
    let attack = json!({"initial":"hit","states":{"hit":{"action":{"kind":"attack","tag":"crate","range":2.0,"damage":5.0,"interval_ticks":10}}}});
    assert!(!required(json!({"machines":{"brute":idle}})).unwrap());
    assert!(required(json!({"machines":{"brute":idle,"spare":attack}})).unwrap());
    let mut broken = attack;
    broken["initial"] = json!("missing");
    assert!(required(json!({"machines":{"brute":idle,"spare":broken}})).is_err());
    // With the owner the same world loads; a target without health takes no damage.
    let mut r = WorldRuntime::new(w, 1, with_stats()).unwrap();
    for _ in 0..30 {
        r.step(&ActionMap::default());
    }
    assert_eq!(hp(&r, "crate"), None);
}

#[test]
fn checkpoints_save_health_in_the_extension_and_read_the_legacy_form() {
    let mut r = WorldRuntime::new(arena(80.0), 1, with_stats()).unwrap();
    set_hp(&mut r, "hero", 30.0);
    let saved = r.checkpoint().unwrap();
    let raw = serde_json::to_value(&saved).unwrap();
    assert_eq!(
        raw["extensions"]["health"],
        json!({"owner":"axiom.stats","version":1,"state":[{"value":30.0,"max":100.0}, null]})
    );
    assert!(raw["entities"]["hero"].get("health").is_none(), "{raw}");
    assert_eq!(raw["save_version"], 1);

    let mut fresh = WorldRuntime::new(arena(80.0), 1, with_stats()).unwrap();
    fresh.restore_checkpoint(&saved).unwrap();
    assert_eq!(hp(&fresh, "hero"), Some(30.0));
    assert_eq!(hp(&fresh, "crate"), None);

    // A save written before health moved into the plugin: per-entity `health`, no
    // `extensions`.
    let mut legacy = raw.clone();
    legacy.as_object_mut().unwrap().remove("extensions");
    legacy["entities"]["hero"]["health"] = json!({"value":42.0,"max":100.0});
    legacy["entities"]["crate"]["health"] = Value::Null;
    let legacy: Checkpoint = serde_json::from_value(legacy).unwrap();
    let mut fresh = WorldRuntime::new(arena(80.0), 1, with_stats()).unwrap();
    fresh.restore_checkpoint(&legacy).unwrap();
    assert_eq!(hp(&fresh, "hero"), Some(42.0));
    assert_eq!(hp(&fresh, "crate"), None);

    // The legacy reader keeps the layout check: health on an entity without the component.
    let mut wrong = raw.clone();
    wrong.as_object_mut().unwrap().remove("extensions");
    wrong["entities"]["hero"]["health"] = json!({"value":42.0,"max":100.0});
    wrong["entities"]["crate"]["health"] = json!({"value":1.0,"max":100.0});
    let wrong: Checkpoint = serde_json::from_value(wrong).unwrap();
    let error = format!("{:#}", fresh.restore_checkpoint(&wrong).unwrap_err());
    assert!(error.contains("layout mismatch"), "{error}");
    // A failed restore leaves the runtime as it was.
    assert_eq!(hp(&fresh, "hero"), Some(42.0));

    // A save holding health cannot be restored where nothing owns it.
    let mut other = raw;
    other["extensions"]["unknown.thing"] = json!({"owner":"","version":1,"state":1});
    let other: Checkpoint = serde_json::from_value(other).unwrap();
    let error = format!("{:#}", fresh.restore_checkpoint(&other).unwrap_err());
    assert!(error.contains("unknown.thing"), "{error}");
}

#[test]
fn hot_reload_keeps_damage_and_applies_the_authored_change() {
    let mut r = WorldRuntime::new(arena(80.0), 1, with_stats()).unwrap();
    set_hp(&mut r, "hero", 50.0);
    // Authored 80 -> 90 while the hero has taken 30 damage: 50 + 90 - 80.
    r.reconcile(arena(90.0), 2).unwrap();
    assert_eq!(hp(&r, "hero"), Some(60.0));
    // Clamped to the new maximum and to zero.
    set_hp(&mut r, "hero", 95.0);
    r.reconcile(arena(100.0), 3).unwrap();
    assert_eq!(hp(&r, "hero"), Some(100.0));
}

#[test]
fn the_scenario_hash_does_not_depend_on_who_owns_health() {
    // A world without health: the column (all empty) hashes like no column at all, so
    // recordings made before the move keep their hash.
    let mut w = World::empty("plain");
    w.entities = vec![entity("crate", None), entity("box", None)];
    let mut hashes = vec![];
    for registry in [axiom_runtime::standard_registry(), with_stats()] {
        let mut r = WorldRuntime::new(w.clone(), 1, registry).unwrap();
        for _ in 0..3 {
            r.step(&ActionMap::default());
        }
        hashes.push(state_hash(&r).unwrap());
    }
    assert_eq!(hashes[0], hashes[1]);
}

#[test]
fn health_stays_in_range_and_an_invalid_value_is_never_saved() {
    let mut r = WorldRuntime::new(arena(100.0), 1, with_stats()).unwrap();
    let slot = r.state.compiled.indices["hero"];
    let column = r.state.extension_mut::<HealthColumn>(health::KEY).unwrap();
    // A negative amount heals, but never past max; a NaN amount does not poison the value.
    column.damage(slot, -1.0);
    assert_eq!(column.value(slot), Some(100.0));
    column.damage(slot, f32::NAN);
    assert_eq!(column.value(slot), Some(0.0));
    // A value written past the API is caught by the save, before anything is written.
    column.get_mut(slot).unwrap().value = 101.0;
    let error = format!("{:#}", r.checkpoint().unwrap_err());
    assert!(error.contains("health"), "{error}");
}

#[test]
fn content_without_health_saves_a_provably_empty_envelope() {
    let mut w = World::empty("plain");
    w.capabilities.insert("save".into(), 1);
    w.entities = vec![entity("crate", None)];
    let r = WorldRuntime::new(w, 1, with_stats()).unwrap();
    // The column exists (a spawn may bring health), one empty slot per authored entity.
    assert!(r.state.has_extension(health::KEY));
    let saved = r.checkpoint().unwrap();
    let envelope = &saved.extensions["health"];
    assert_eq!(
        (envelope.owner.as_str(), envelope.version),
        (health::OWNER, 1)
    );
    assert_eq!(envelope.state, json!([null]));
}

#[test]
fn a_spawned_entity_gets_health_even_when_no_authored_entity_has_any() {
    let mut w = World::empty("plain");
    w.entities = vec![entity("crate", None)];
    let mut r = WorldRuntime::new(w, 1, with_stats()).unwrap();
    let mut template = r.state.compiled.entities[0].clone();
    template
        .components
        .insert("core.health".into(), json!({"value": 30.0, "max": 30.0}));
    let spawned = r.state.spawn(&template, "unit".into(), [0.0; 3]).unwrap();
    assert_eq!(hp(&r, "unit"), Some(30.0));
    assert_eq!(
        r.state.resolve(spawned),
        Some(r.state.compiled.indices["unit"])
    );
}

#[test]
fn a_health_layout_the_loader_would_refuse_is_never_saved() {
    let mut r = WorldRuntime::new(arena(100.0), 1, with_stats()).unwrap();
    let slot = r.state.compiled.indices["hero"];
    r.state
        .extension_mut::<HealthColumn>(health::KEY)
        .unwrap()
        .put(slot, None);
    let error = format!("{:#}", r.checkpoint().unwrap_err());
    assert!(
        error.contains("hero") && error.contains("health"),
        "{error}"
    );
}

#[test]
fn saves_with_the_first_bare_health_form_still_load() {
    let mut r = WorldRuntime::new(arena(100.0), 1, with_stats()).unwrap();
    set_hp(&mut r, "hero", 61.0);
    let saved = r.checkpoint().unwrap();
    // The first health-plugin builds wrote the slot array without an envelope.
    let mut json = serde_json::to_value(&saved).unwrap();
    let slots = json["extensions"]["health"]["state"].clone();
    assert!(slots.is_array());
    json["extensions"]["health"] = slots;
    let bare: Checkpoint = serde_json::from_value(json.clone()).unwrap();
    assert_eq!(bare.extensions["health"], saved.extensions["health"]);
    set_hp(&mut r, "hero", 5.0);
    r.restore_checkpoint(&bare).unwrap();
    assert_eq!(hp(&r, "hero"), Some(61.0));
    // Only health had that form: another bare entry is refused.
    json["extensions"]["other"] = json!([1, 2]);
    assert!(serde_json::from_value::<Checkpoint>(json).is_err());
}

/// Codex review round 3: a column with a row no entity has is refused on save (the loader
/// would refuse it, and the save would replace a readable one).
#[test]
fn a_health_row_without_an_entity_is_never_saved() {
    let mut r = WorldRuntime::new(arena(80.0), 1, with_stats()).unwrap();
    r.state
        .extension_mut::<HealthColumn>(health::KEY)
        .unwrap()
        .push(None);
    let error = format!("{:#}", r.checkpoint().unwrap_err());
    assert!(error.contains("rows for 2 entities"), "{error}");
}

/// Codex review round 3: a host that registers health directly (not through `try_add`)
/// saves under the same owner as the stock hosts, so saves move between them.
#[test]
fn a_host_registering_health_directly_saves_under_the_stats_owner() {
    let mut registry = axiom_runtime::standard_registry();
    axiom_plugin_stats::register(&mut registry);
    let mut r = WorldRuntime::new(arena(80.0), 1, registry).unwrap();
    let saved = r.checkpoint().unwrap();
    assert_eq!(saved.extensions[health::KEY].owner, health::OWNER);
    r.restore_checkpoint(&saved).unwrap();
    let mut stock = WorldRuntime::new(arena(80.0), 1, with_stats()).unwrap();
    stock.restore_checkpoint(&saved).unwrap();
    assert_eq!(hp(&stock, "hero"), Some(80.0));
}

/// Codex review round 4: saves of a host that registered health directly before `register`
/// named the owner carry an empty owner; they still load, on that host and on the stock ones.
#[test]
fn health_saves_with_an_empty_owner_still_load() {
    let mut registry = axiom_runtime::standard_registry();
    axiom_plugin_stats::register(&mut registry);
    let mut direct = WorldRuntime::new(arena(80.0), 1, registry).unwrap();
    set_hp(&mut direct, "hero", 55.0);
    let mut saved = serde_json::to_value(direct.checkpoint().unwrap()).unwrap();
    saved["extensions"]["health"]["owner"] = json!("");
    let saved: Checkpoint = serde_json::from_value(saved).unwrap();
    set_hp(&mut direct, "hero", 10.0);
    direct.restore_checkpoint(&saved).unwrap();
    assert_eq!(hp(&direct, "hero"), Some(55.0));
    let mut stock = WorldRuntime::new(arena(80.0), 1, with_stats()).unwrap();
    stock.restore_checkpoint(&saved).unwrap();
    assert_eq!(hp(&stock, "hero"), Some(55.0));
}

/// Codex review round 7: the component schema alone (without the plugin that owns the
/// state) does not satisfy an FSM that reads health.
#[test]
fn an_authoring_schema_does_not_stand_in_for_the_health_owner() {
    let mut w = World::empty("fsm");
    w.capabilities.insert("fsm".into(), 1);
    w.systems.push("fsm.step".into());
    w.resources.insert(
        "fsm.machines".into(),
        json!({"machines":{"brute":{"initial":"hit","states":{
            "hit":{"action":{"kind":"attack","tag":"crate","range":2.0,"damage":5.0,"interval_ticks":10}}}}}}),
    );
    let mut brute = entity("brute", None);
    brute
        .components
        .insert("fsm.agent".into(), json!({"machine":"brute"}));
    w.entities = vec![brute, entity("crate", None)];
    let mut registry = axiom_runtime::standard_registry();
    health::register(&mut registry.authoring);
    let error = WorldRuntime::new(w, 1, registry)
        .err()
        .map(|e| format!("{e:#}"))
        .unwrap();
    assert!(
        error.contains("install the plugin that owns core.health"),
        "{error}"
    );
}

/// Codex review round 8: an extension that happens to use the key `health` without being
/// the health column does not stand in for the owner either.
#[test]
fn an_unrelated_health_extension_does_not_stand_in_for_the_owner() {
    let mut w = World::empty("fsm");
    w.capabilities.insert("fsm".into(), 1);
    w.systems.push("fsm.step".into());
    w.resources.insert(
        "fsm.machines".into(),
        json!({"machines":{"brute":{"initial":"hit","states":{
            "hit":{"action":{"kind":"attack","tag":"crate","range":2.0,"damage":5.0,"interval_ticks":10}}}}}}),
    );
    let mut brute = entity("brute", None);
    brute
        .components
        .insert("fsm.agent".into(), json!({"machine":"brute"}));
    w.entities = vec![brute, entity("crate", None)];
    let mut registry = axiom_runtime::standard_registry();
    registry.extension(
        health::KEY,
        axiom_runtime::extension::ExtensionSpec::new(
            |_| Ok(Some(Box::new(()))),
            axiom_runtime::extension::ExtensionCheckpoint::Transient,
        ),
    );
    let error = WorldRuntime::new(w, 1, registry)
        .err()
        .map(|e| format!("{e:#}"))
        .unwrap();
    assert!(
        error.contains("install the plugin that owns core.health"),
        "{error}"
    );
}
