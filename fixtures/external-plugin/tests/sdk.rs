//! SDK-01/02/03/04 and AI-01 against a plugin outside the engine workspace.
use axiom_core::{Entity, Transform, World};
use axiom_external_fixture::{BeaconExtrasPlugin, BeaconPlugin, COMPONENT, RESOURCE, SYSTEM};
use axiom_runtime::world::{ActionMap, Plugin, PluginRequirement, RuntimeRegistry, WorldRuntime};
use serde_json::{json, Value};

fn registry() -> RuntimeRegistry {
    let mut r = axiom_runtime::standard_registry();
    r.try_add(BeaconPlugin).unwrap();
    r
}

fn world(light: Value) -> World {
    let mut w = World::empty("beacons");
    w.capabilities.insert("beacon".into(), 1);
    w.systems.push(SYSTEM.into());
    w.resources
        .insert(RESOURCE.into(), json!({"hide_when_dark": true}));
    for id in ["b1", "b2"] {
        let mut e = Entity::new(id);
        e.set("core.transform", Transform::default()).unwrap();
        e.components.insert(COMPONENT.into(), light.clone());
        w.entities.push(e);
    }
    w
}

fn metric(r: &WorldRuntime) -> Value {
    r.observation().metrics["beacon"].clone()
}

#[test]
fn an_external_plugin_registers_schema_system_action_and_runs() {
    let mut r = WorldRuntime::new(world(json!({"period": 2})), 1, registry()).unwrap();
    assert_eq!(r.system_ids().collect::<Vec<_>>(), vec![SYSTEM]);
    for _ in 0..4 {
        r.step(&ActionMap::default());
    }
    // Ticks 2 and 4 toggle: on, then off again.
    assert_eq!(metric(&r)["flashes"], 2);
    assert_eq!(metric(&r)["lit"], json!([]));
    // The engine's own action ran through the call queue: dark beacons are hidden.
    let slot = r.state.compiled.indices["b1"];
    assert!(!r.state.compiled.enabled[slot]);
    // Typed command through the generic runtime command path.
    let reply = r
        .command(&axiom_core::gameplay::RuntimeCommand::Call {
            capability: "beacon".into(),
            action: "toggle".into(),
            args: json!({"id": "b1"}),
        })
        .unwrap();
    assert_eq!(reply["result"]["lit"], true);
    assert!(r.state.compiled.enabled[slot]);
    // Argument schema is the registered validator: a bad call is refused before the system.
    assert!(r
        .command(&axiom_core::gameplay::RuntimeCommand::Call {
            capability: "beacon".into(),
            action: "toggle".into(),
            args: json!({"id": "b1", "extra": 1}),
        })
        .is_err());
}

#[test]
fn the_plugin_migration_reads_its_legacy_form_and_validators_reject_bad_values() {
    let registry = registry();
    let mut legacy = world(json!([3, true]));
    registry.authoring.normalize(&mut legacy);
    assert_eq!(
        legacy.entity("b1").unwrap().components[COMPONENT],
        json!({"period": 3, "lit": true})
    );
    legacy.compile(&registry.authoring).unwrap();
    let bad = world(json!({"period": 0}));
    assert!(bad.compile(&registry.authoring).is_err());
}

#[test]
fn same_seed_same_run() {
    let run = || {
        let mut r = WorldRuntime::new(world(json!({"period": 1})), 1, registry()).unwrap();
        for _ in 0..50 {
            r.step(&ActionMap::default());
        }
        metric(&r)
    };
    assert_eq!(run(), run());
}

#[test]
fn discover_lists_the_plugin_with_owner_version_and_what_it_provides() {
    let mut r = registry();
    r.try_add(BeaconExtrasPlugin).unwrap();
    let topic = &r.authoring.topics["plugins"];
    let beacon = &topic["installed"]["fixture.beacon"];
    assert_eq!(beacon["version"], "1.2.0");
    assert_eq!(beacon["provides"]["components"], json!([COMPONENT]));
    assert_eq!(beacon["provides"]["systems"], json!([SYSTEM]));
    assert_eq!(beacon["provides"]["actions"], json!(["beacon.toggle"]));
    assert_eq!(beacon["provides"]["capabilities"], json!(["beacon"]));
    let extras = &topic["installed"]["fixture.beacon-extras"];
    assert_eq!(
        extras["requires"],
        json!([{"plugin":"fixture.beacon","min_version":"1.1.0"}])
    );
    assert_eq!(r.plugins, vec!["fixture.beacon", "fixture.beacon-extras"]);
}

#[test]
fn a_world_that_needs_an_uninstalled_capability_is_refused() {
    let neutral = axiom_runtime::standard_registry();
    let error = WorldRuntime::new(world(json!({"period": 2})), 1, neutral)
        .err()
        .expect("beacon is not installed");
    assert!(format!("{error:#}").contains("beacon"), "{error:#}");
    let diagnostic = error.downcast_ref::<axiom_core::Diagnostic>().unwrap();
    assert_eq!(diagnostic.code, "missing_capability");
}

/// Registration is atomic: a rejected plugin leaves the registry exactly as it was.
fn assert_rejected(plugin: impl Plugin, needle: &str) {
    let mut r = registry();
    let before = (
        r.plugins.clone(),
        r.authoring.components.keys().cloned().collect::<Vec<_>>(),
        r.authoring.topics.clone(),
        r.factories.keys().cloned().collect::<Vec<_>>(),
    );
    let error = r.try_add(plugin).unwrap_err();
    assert!(format!("{error:#}").contains(needle), "{error:#}");
    let after = (
        r.plugins.clone(),
        r.authoring.components.keys().cloned().collect::<Vec<_>>(),
        r.authoring.topics.clone(),
        r.factories.keys().cloned().collect::<Vec<_>>(),
    );
    assert_eq!(before, after);
}

struct Shadow(&'static str, fn(&mut RuntimeRegistry));
impl Plugin for Shadow {
    fn id(&self) -> &str {
        self.0
    }
    fn register(&self, r: &mut RuntimeRegistry) {
        (self.1)(r)
    }
}
struct Needs(&'static str, &'static str);
impl Plugin for Needs {
    fn id(&self) -> &str {
        "fixture.needs"
    }
    fn requires(&self) -> Vec<PluginRequirement> {
        vec![PluginRequirement::new(self.0, self.1)]
    }
    fn register(&self, _: &mut RuntimeRegistry) {}
}

#[test]
fn duplicate_ids_overrides_and_missing_requirements_are_rejected_atomically() {
    assert_rejected(BeaconPlugin, "already installed");
    assert_rejected(
        Shadow("fixture.shadow-component", |r| {
            r.authoring
                .component(COMPONENT, "beacon", json!({}), |_| Ok(()));
        }),
        COMPONENT,
    );
    assert_rejected(
        Shadow("fixture.shadow-resource", |r| {
            r.authoring
                .resource(RESOURCE, "beacon", json!({}), |_| Ok(()));
        }),
        RESOURCE,
    );
    assert_rejected(
        Shadow("fixture.shadow-topic", |r| {
            r.authoring.topics.insert("beacon".into(), json!({}));
        }),
        "topic beacon",
    );
    assert_rejected(
        Shadow("fixture.shadow-capability", |r| {
            r.authoring.capabilities.insert("beacon".into(), 2);
        }),
        "capability beacon",
    );
    assert_rejected(
        Shadow("fixture.shadow-system", |r| {
            r.authoring.systems.get_mut(SYSTEM).unwrap().phase = 1;
        }),
        SYSTEM,
    );
    assert_rejected(
        Shadow("fixture.shadow-core", |r| {
            r.authoring
                .component("core.transform", "core", json!({}), |_| Ok(()));
        }),
        "core.transform",
    );
    assert_rejected(
        Shadow("fixture.removes", |r| {
            r.authoring.world_validators.clear();
        }),
        "validator",
    );
    assert_rejected(Needs("fixture.missing", "1.0.0"), "fixture.missing");
    assert_rejected(Needs("fixture.beacon", "2.0.0"), "fixture.beacon");
    assert_rejected(Needs("fixture.beacon", "1.3.0"), "fixture.beacon");
}

#[test]
fn schedule_order_is_deterministic_and_cycles_are_diagnosed() {
    let mut r = registry();
    r.try_add(Shadow("fixture.loop", |r| {
        for (id, after) in [("loop.a", "loop.b"), ("loop.b", "loop.a")] {
            r.authoring.systems.insert(
                id.into(),
                axiom_core::SystemDescriptor {
                    id: id.into(),
                    capability: "beacon".into(),
                    phase: 1,
                    reads: vec![],
                    writes: vec![],
                    after: vec![after.into()],
                },
            );
            r.factories.insert(id.into(), |_| {
                anyhow::bail!("never built: the schedule is rejected first")
            });
        }
    }))
    .unwrap();
    let mut w = world(json!({"period": 2}));
    w.systems.extend(["loop.a".into(), "loop.b".into()]);
    let error = w.compile(&r.authoring).unwrap_err();
    assert!(format!("{error:#}").contains("cycle"), "{error:#}");
    let mut w = world(json!({"period": 2}));
    w.systems.push("loop.a".into());
    let error = w.compile(&r.authoring).unwrap_err();
    assert!(format!("{error:#}").contains("loop.b"), "{error:#}");
}
