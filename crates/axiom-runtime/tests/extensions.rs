//! Runtime extension slots and generic tick hooks (engine separation ADR-SEP-03), exercised by
//! a plugin that has nothing to do with combat.
use anyhow::{ensure, Result};
use axiom_core::{SystemDescriptor, World};
use axiom_runtime::{
    extension::{ExtensionCheckpoint, ExtensionSpec, ExtensionState},
    world::{ActionMap, Plugin, RuntimeRegistry, RuntimeState, RuntimeSystem, WorldRuntime},
};
use serde_json::{json, Value};
use std::any::Any;

const KEY: &str = "test.tally";

/// Shared by every system of the world; owned by the plugin.
#[derive(Clone, Default)]
struct Tally {
    log: Vec<String>,
    contributed: u64,
    resolved: u64,
    reloads: u64,
}
fn tally(state: &RuntimeState) -> &Tally {
    state.extension::<Tally>(KEY).expect("tally present")
}
fn log(state: &mut RuntimeState, entry: String) {
    if let Some(t) = state.extension_mut::<Tally>(KEY) {
        t.log.push(entry);
    }
}

fn create(state: &RuntimeState) -> Result<Option<Box<dyn ExtensionState>>> {
    Ok(state
        .compiled
        .source
        .capabilities
        .contains_key("tally")
        .then(|| Box::new(Tally::default()) as Box<dyn ExtensionState>))
}
fn begin(state: &mut RuntimeState) {
    log(state, "tally.begin".into());
}
fn ready(state: &mut RuntimeState) -> Result<()> {
    log(state, "tally.ready".into());
    ensure!(tally(state).contributed < 1000, "tally overflow");
    Ok(())
}
fn transfer(old: &RuntimeState, next: &mut RuntimeState) -> Result<()> {
    // The owner refuses a reload it cannot migrate (here: a world that dropped tally.a).
    ensure!(
        next.compiled.source.systems.iter().any(|s| s == "tally.a"),
        "tally cannot migrate without tally.a"
    );
    let previous = tally(old).clone();
    if let Some(t) = next.extension_mut::<Tally>(KEY) {
        t.resolved = previous.resolved;
        t.reloads = previous.reloads + 1;
    }
    Ok(())
}
fn observe(state: &RuntimeState) -> Option<Value> {
    state.extension::<Tally>(KEY).map(
        |t| json!({"contributed": t.contributed, "resolved": t.resolved, "reloads": t.reloads}),
    )
}

struct Worker {
    name: &'static str,
    committed: u64,
}
impl RuntimeSystem for Worker {
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn checkpoint_supported(&self) -> bool {
        true
    }
    fn world_ready(&mut self, state: &mut RuntimeState) -> Result<()> {
        log(state, format!("{}.world_ready", self.name));
        Ok(())
    }
    fn begin_tick(&mut self, state: &mut RuntimeState) {
        log(state, format!("{}.begin", self.name));
        if let Some(t) = state.extension_mut::<Tally>(KEY) {
            t.contributed += 1;
        }
    }
    fn step(&mut self, state: &mut RuntimeState, _input: &ActionMap) {
        log(state, format!("{}.step", self.name));
    }
    fn resolve_tick(&mut self, state: &mut RuntimeState) {
        log(state, format!("{}.resolve", self.name));
        // The slot is empty inside `with_extension`; the rest of the state is reachable.
        state.with_extension(KEY, |t: &mut Tally, rest: &mut RuntimeState| {
            assert!(!rest.has_extension(KEY));
            t.resolved += t.contributed;
            t.contributed = 0;
        });
    }
    fn commit_tick(&mut self, state: &mut RuntimeState) {
        self.committed = tally(state).resolved;
        log(state, format!("{}.commit", self.name));
    }
    fn metrics(&self) -> std::collections::BTreeMap<String, Value> {
        [(format!("{}.committed", self.name), json!(self.committed))].into()
    }
}

struct TallyPlugin;
impl Plugin for TallyPlugin {
    fn id(&self) -> &str {
        "test.tally"
    }
    fn version(&self) -> &str {
        "1.0.0"
    }
    fn register(&self, r: &mut RuntimeRegistry) {
        r.authoring.capabilities.insert("tally".into(), 1);
        for (id, phase) in [("tally.a", 10), ("tally.b", 20)] {
            r.authoring.systems.insert(
                id.into(),
                SystemDescriptor {
                    id: id.into(),
                    capability: "tally".into(),
                    phase,
                    reads: vec![],
                    writes: vec![],
                    after: vec![],
                },
            );
        }
        r.factories.insert("tally.a".into(), |_| {
            Ok(Box::new(Worker {
                name: "a",
                committed: 0,
            }))
        });
        r.factories.insert("tally.b".into(), |_| {
            Ok(Box::new(Worker {
                name: "b",
                committed: 0,
            }))
        });
        r.extension(
            KEY,
            ExtensionSpec::new(create, ExtensionCheckpoint::Refused)
                .begin_tick(begin)
                .ready(ready)
                .transfer(transfer)
                .observe(observe),
        );
    }
}

fn registry() -> RuntimeRegistry {
    let mut r = axiom_runtime::standard_registry();
    r.try_add(TallyPlugin).unwrap();
    r
}
fn world(capability: bool) -> World {
    let mut w = World::empty("tally");
    if capability {
        w.capabilities.insert("tally".into(), 1);
    }
    w.capabilities.insert("save".into(), 1);
    w.systems = vec!["tally.b".into(), "tally.a".into()];
    w
}

#[test]
fn hooks_run_in_the_documented_order() {
    let mut r = WorldRuntime::new(world(true), 1, registry()).unwrap();
    assert_eq!(
        tally(r.state()).log,
        [
            "a.world_ready",
            "b.world_ready",
            "tally.begin",
            "a.begin",
            "b.begin",
            "tally.ready"
        ]
    );
    let built = tally(r.state()).log.len();
    r.step(&ActionMap::default());
    assert_eq!(
        tally(r.state()).log[built..],
        [
            "tally.begin",
            "a.begin",
            "b.begin",
            "a.step",
            "b.step",
            "a.resolve",
            "b.resolve",
            "a.commit",
            "b.commit"
        ]
    );
    // Build contributed 2 (begin at build) + 2 this tick; system a resolved all four.
    let obs = r.observation();
    assert_eq!(obs.metrics["test.tally"]["resolved"], 4);
    assert_eq!(obs.metrics["a.committed"], 4);
    assert_eq!(obs.metrics["b.committed"], 4);
}

#[test]
fn a_world_without_the_capability_has_no_slot_and_the_hooks_see_nothing() {
    let mut w = world(false);
    w.systems.clear();
    let mut r = WorldRuntime::new(w, 1, registry()).unwrap();
    r.step(&ActionMap::default());
    assert!(!r.state().has_extension(KEY));
    assert!(!r.observation().metrics.contains_key("test.tally"));
}

#[test]
fn checkpoints_refuse_an_extension_whose_policy_is_refused() {
    let r = WorldRuntime::new(world(true), 1, registry()).unwrap();
    let error = r.checkpoint().unwrap_err().to_string();
    assert!(
        error.contains("runtime extension test.tally does not implement checkpoints"),
        "{error}"
    );
}

#[test]
fn hot_reload_moves_the_state_by_the_owner_transfer_hook() {
    let mut r = WorldRuntime::new(world(true), 1, registry()).unwrap();
    for _ in 0..3 {
        r.step(&ActionMap::default());
    }
    let before = tally(r.state()).resolved;
    r.reconcile(world(true), 2).unwrap();
    let after = tally(r.state());
    assert_eq!(after.reloads, 1);
    // Carried over by the owner. The replacement's systems contributed at its build and
    // again when it was adopted (begin hooks re-run after the transfer); nothing resolved yet.
    assert_eq!(after.resolved, before);
    assert_eq!(after.contributed, 4);
}

#[test]
fn a_refused_extension_transfer_keeps_the_old_world_with_an_explicit_error() {
    let mut r = WorldRuntime::new(world(true), 1, registry()).unwrap();
    for _ in 0..3 {
        r.step(&ActionMap::default());
    }
    let (tick, resolved) = (r.state().tick, tally(r.state()).resolved);
    let mut edited = world(true);
    edited.systems.retain(|s| s != "tally.a");
    let error = r.reconcile(edited, 2).unwrap_err();
    assert!(format!("{error:#}").contains("cannot migrate"), "{error:#}");
    assert_eq!((r.rev, r.state().tick), (1, tick));
    assert_eq!(tally(r.state()).resolved, resolved);
    assert_eq!(tally(r.state()).reloads, 0);
    let reported = r
        .observation()
        .activation_error
        .expect("reported in observe");
    assert!(
        reported.to_string().contains("cannot migrate"),
        "{reported}"
    );
    r.step(&ActionMap::default());
    assert_eq!(r.state().tick, tick + 1);
}

#[test]
fn a_plugin_may_not_replace_an_installed_extension() {
    struct Impostor;
    impl Plugin for Impostor {
        fn id(&self) -> &str {
            "test.impostor"
        }
        fn register(&self, r: &mut RuntimeRegistry) {
            r.extension(
                KEY,
                ExtensionSpec::new(|_| Ok(None), ExtensionCheckpoint::Refused),
            );
        }
    }
    let mut r = registry();
    let error = r.try_add(Impostor).unwrap_err().to_string();
    assert!(
        error.contains("replaces installed extension test.tally"),
        "{error}"
    );
    assert!(!r.plugins.iter().any(|p| p == "test.impostor"));
    let provides = &r.authoring.topics["plugins"]["installed"]["test.tally"]["provides"];
    assert_eq!(provides["extensions"], json!(["test.tally"]));
}

/// A plugin whose extension is saved: a checkpoint without its entry is refused, not loaded
/// with the state restarted from the content.
#[derive(Clone, Default)]
struct Count(u64);
struct CountPlugin;
impl Plugin for CountPlugin {
    fn id(&self) -> &str {
        "test.count"
    }
    fn register(&self, r: &mut RuntimeRegistry) {
        r.authoring.capabilities.insert("count".into(), 1);
        r.extension(
            "test.count",
            ExtensionSpec::new(
                |state| {
                    Ok(state
                        .compiled
                        .source
                        .capabilities
                        .contains_key("count")
                        .then(|| Box::new(Count(7)) as Box<dyn ExtensionState>))
                },
                ExtensionCheckpoint::Saved {
                    version: 1,
                    save: |state| Ok(json!(state.extension::<Count>("test.count").unwrap().0)),
                    load: |state, version, value| {
                        // The runtime never passes a version this build cannot read.
                        assert!(version == 1, "unexpected version {version}");
                        state.extension_mut::<Count>("test.count").unwrap().0 =
                            value.as_u64().unwrap_or_default();
                        Ok(())
                    },
                },
            ),
        );
    }
}

#[test]
fn a_checkpoint_without_a_saved_extension_entry_is_refused() {
    let mut registry = axiom_runtime::standard_registry();
    registry.try_add(CountPlugin).unwrap();
    let mut w = World::empty("count");
    w.capabilities.insert("count".into(), 1);
    w.capabilities.insert("save".into(), 1);
    let mut r = WorldRuntime::new(w, 1, registry).unwrap();
    r.extension_mut::<Count>("test.count").unwrap().0 = 42;
    let saved = r.checkpoint().unwrap();
    assert_eq!(saved.extensions["test.count"].state, json!(42));
    let mut broken = saved.clone();
    broken.extensions.remove("test.count");
    let error = format!("{:#}", r.restore_checkpoint(&broken).unwrap_err());
    assert!(
        error.contains("no state of runtime extension test.count")
            && error.contains("does not accept a save without it"),
        "{error}"
    );
    assert_eq!(r.state().extension::<Count>("test.count").unwrap().0, 42);
    r.restore_checkpoint(&saved).unwrap();
    assert_eq!(r.state().extension::<Count>("test.count").unwrap().0, 42);
}

/// An extension whose constructor keeps an entity handle (Codex review round 2): restore and
/// hot reload build the replacement with its final handles before any constructor runs.
#[derive(Clone)]
struct Kept(axiom_runtime::world::RuntimeEntityId);
struct KeepPlugin;
impl Plugin for KeepPlugin {
    fn id(&self) -> &str {
        "test.keep"
    }
    fn register(&self, r: &mut RuntimeRegistry) {
        r.authoring.capabilities.insert("keep".into(), 1);
        r.extension(
            "test.keep",
            ExtensionSpec::new(
                |state| {
                    Ok(state
                        .ids
                        .first()
                        .map(|&id| Box::new(Kept(id)) as Box<dyn ExtensionState>))
                },
                ExtensionCheckpoint::Transient,
            ),
        );
    }
}

#[test]
fn handles_kept_by_extension_constructors_resolve_after_reload_and_restore() {
    let mut registry = axiom_runtime::standard_registry();
    registry.try_add(KeepPlugin).unwrap();
    let mut w = World::empty("keep");
    w.capabilities.insert("keep".into(), 1);
    w.capabilities.insert("save".into(), 1);
    let mut e = axiom_core::Entity::new("first");
    e.set("core.transform", json!({"position":[0.0, 0.0, 0.0]}))
        .unwrap();
    w.entities.push(e);
    let mut r = WorldRuntime::new(w.clone(), 1, registry).unwrap();
    let kept = |r: &WorldRuntime| r.state().extension::<Kept>("test.keep").unwrap().0;
    assert_eq!(r.state().resolve(kept(&r)), Some(0));
    let saved = r.checkpoint().unwrap();
    r.restore_checkpoint(&saved).unwrap();
    assert_eq!(r.state().resolve(kept(&r)), Some(0), "after restore");
    w.title = "edited".into();
    r.reconcile(w, 2).unwrap();
    assert_eq!(r.state().resolve(kept(&r)), Some(0), "after reload");
    let saved = r.checkpoint().unwrap();
    r.restore_checkpoint(&saved).unwrap();
    assert_eq!(
        r.state().resolve(kept(&r)),
        Some(0),
        "after reload and restore"
    );
}

/// A plugin that asks for its options whenever something of it starts.
struct Options;
fn ask(state: &mut RuntimeState) -> Result<()> {
    state.queue_setting("audio.music", json!(0.8))
}
impl RuntimeSystem for Options {
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn checkpoint_supported(&self) -> bool {
        true
    }
    fn world_ready(&mut self, state: &mut RuntimeState) -> Result<()> {
        ask(state)
    }
    fn step(&mut self, _state: &mut RuntimeState, _input: &ActionMap) {}
    fn save_state(&self, _state: &RuntimeState) -> Option<Result<Value>> {
        Some(Ok(json!({})))
    }
    fn load_state(&mut self, state: &mut RuntimeState, _saved: &Value) -> Result<()> {
        ask(state)
    }
}
struct OptionsPlugin;
impl Plugin for OptionsPlugin {
    fn id(&self) -> &str {
        "test.options"
    }
    fn register(&self, r: &mut RuntimeRegistry) {
        r.authoring.capabilities.insert("options".into(), 1);
        r.authoring.systems.insert(
            "options".into(),
            SystemDescriptor {
                id: "options".into(),
                capability: "options".into(),
                phase: 10,
                reads: vec![],
                writes: vec![],
                after: vec![],
            },
        );
        r.factories
            .insert("options".into(), |_| Ok(Box::new(Options)));
        r.extension(
            "test.options",
            ExtensionSpec::new(
                |_| Ok(Some(Box::new(0u8) as Box<dyn ExtensionState>)),
                ExtensionCheckpoint::Transient,
            )
            .ready(ask),
        );
    }
}

#[test]
fn a_load_or_reload_keeps_the_settings_that_the_player_chose() {
    let mut registry = axiom_runtime::standard_registry();
    registry.try_add(OptionsPlugin).unwrap();
    let mut w = World::empty("options");
    w.capabilities.insert("options".into(), 1);
    w.capabilities.insert("save".into(), 1);
    w.systems.push("options".into());
    let mut r = WorldRuntime::new(w.clone(), 1, registry).unwrap();
    let music = |r: &mut WorldRuntime| {
        r.step(&ActionMap::default());
        r.player_settings().0.music
    };
    assert_eq!(music(&mut r), 0.8, "a new world applies the preset");
    let mut chosen = *r.player_settings().0;
    chosen.music = 0.2;
    r.restore_player_settings(chosen);
    let saved = r.checkpoint().unwrap();
    r.restore_checkpoint(&saved).unwrap();
    assert_eq!(music(&mut r), 0.2, "after a load");
    w.title = "edited".into();
    r.reconcile(w, 2).unwrap();
    assert_eq!(music(&mut r), 0.2, "after a reload");
}
