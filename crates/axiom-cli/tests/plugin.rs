#[path = "../examples/custom_plugin/plugin.rs"]
mod plugin;

use axiom_core::{gameplay::RuntimeCommand, ContentPackage, World};
use axiom_runtime::world::{ActionMap, Plugin, RuntimeRegistry, WorldRuntime};
use serde_json::json;

fn spin_world() -> World {
    ContentPackage::load(
        concat!(env!("CARGO_MANIFEST_DIR"), "/../../examples/spin-pack"),
        &axiom_runtime::standard_registry()
            .with(plugin::SpinPlugin)
            .authoring,
    )
    .unwrap()
    .world
}

#[test]
fn external_plugin_adds_a_system_without_touching_engine_crates() {
    let registry = axiom_runtime::standard_registry().with(plugin::SpinPlugin);
    let mut r = WorldRuntime::new(spin_world(), 1, registry).unwrap();
    assert!(r.observation().systems.contains(&"spin.step".to_string()));
    for _ in 0..60 {
        r.step(&ActionMap::default());
    }
    // 90 deg/s for 0.5 s = 45 degrees about Y.
    let slot = r.state().compiled.indices["cube"];
    let q = glam::Quat::from_array(r.state().transforms[slot].as_ref().unwrap().rotation);
    let (axis, angle) = q.to_axis_angle();
    assert!(
        (angle.to_degrees() - 45.0).abs() < 0.01,
        "{}",
        angle.to_degrees()
    );
    assert!(axis.y > 0.999);
}

#[test]
fn the_external_plugin_announces_a_tagged_world_on_its_first_step() {
    let registry = axiom_runtime::standard_registry().with(plugin::SpinPlugin);
    let mut r = WorldRuntime::new(spin_world(), 1, registry).unwrap();
    assert_eq!(r.observation().metrics["audio"]["emitted"], 0);
    r.step(&ActionMap::default());
    assert_eq!(r.observation().metrics["queued_calls"]["run"], 1);
    r.step(&ActionMap::default());
    let metrics = r.observation().metrics;
    assert_eq!(metrics["audio"]["emitted"], 1);
    assert_eq!(metrics["audio"]["recent"][0]["cue"], "spin-start");
    assert_eq!(metrics["audio"]["recent"][0]["tick"], 1);
}

#[test]
fn the_external_plugin_switches_scenes_visibility_and_rotation() {
    let mut w = spin_world();
    w.scenes.push(
        serde_json::from_value(json!({"id":"showcase","entities":["cube"],"active":false}))
            .unwrap(),
    );
    let registry = axiom_runtime::standard_registry().with(plugin::SpinPlugin);
    let mut r = WorldRuntime::new(w, 1, registry).unwrap();
    let slot = r.state().compiled.indices["cube"];
    let display = |r: &mut WorldRuntime, args| {
        r.command(&RuntimeCommand::Call {
            capability: "spin".into(),
            action: "display".into(),
            args,
        })
        .unwrap();
    };
    assert!(!r.state().compiled.enabled[slot]);
    display(&mut r, json!({"kind":"scenes","ids":["showcase"]}));
    assert!(r.state().compiled.enabled[slot]);
    display(&mut r, json!({"kind":"entity","id":"cube","enabled":false}));
    assert!(!r.state().compiled.enabled[slot]);
    display(&mut r, json!({"kind":"entity","id":"cube","enabled":true}));
    assert!(r.state().compiled.enabled[slot]);
    let before = r.state().transforms[slot].clone();
    display(&mut r, json!({"kind":"rotation","id":"cube","paused":true}));
    r.step(&ActionMap::default());
    assert_eq!(r.state().transforms[slot], before);
    display(
        &mut r,
        json!({"kind":"rotation","id":"cube","paused":false}),
    );
    r.step(&ActionMap::default());
    assert_ne!(r.state().transforms[slot], before);
}

#[test]
fn worlds_using_the_plugin_are_rejected_by_a_registry_without_it() {
    let error = ContentPackage::load(
        concat!(env!("CARGO_MANIFEST_DIR"), "/../../examples/spin-pack"),
        &axiom_runtime::standard_registry().authoring,
    )
    .err()
    .unwrap();
    assert!(format!("{error:#}").contains("spin"), "{error:#}");
}

#[test]
fn plugin_schema_validation_applies_to_edits() {
    let registry = axiom_runtime::standard_registry().with(plugin::SpinPlugin);
    let mut store = axiom_core::Store::memory_with(registry.authoring, spin_world()).unwrap();
    let error = store
        .execute(axiom_core::Request::Acl {
            text: "set cube spin.rate/degrees_per_second 99999".into(),
            preview: false,
            expected_rev: None,
            propose: false,
        })
        .unwrap_err();
    assert!(format!("{error:#}").contains("-3600..3600"), "{error:#}");
}

struct Shadowing;
impl Plugin for Shadowing {
    fn id(&self) -> &str {
        "bad.shadow"
    }
    fn register(&self, r: &mut RuntimeRegistry) {
        r.factories
            .insert("fsm.step".into(), |_| anyhow::bail!("never built"));
        r.authoring.actions.get_mut("fsm.inspect").unwrap().schema = json!({"hijacked":true});
    }
}

#[test]
fn plugins_cannot_silently_replace_installed_systems_or_actions() {
    let error = axiom_runtime::standard_registry()
        .try_with(Shadowing)
        .err()
        .unwrap();
    assert!(
        format!("{error:#}").contains("replaces installed"),
        "{error:#}"
    );
}

struct Named(&'static str);
impl Plugin for Named {
    fn id(&self) -> &str {
        self.0
    }
    fn register(&self, _: &mut RuntimeRegistry) {}
}

#[test]
fn the_registry_records_plugin_ids_and_refuses_duplicates_and_bad_ids() {
    let registry = axiom_runtime::standard_registry().with(plugin::SpinPlugin);
    assert_eq!(registry.plugins, ["example.spin"]);
    assert!(axiom_runtime::standard_registry().plugins.is_empty());
    let error = registry.clone().try_with(plugin::SpinPlugin).err().unwrap();
    assert!(
        format!("{error:#}").contains("already installed"),
        "{error:#}"
    );
    for bad in ["", "has space", "slash/id", &"x".repeat(65)] {
        let bad: &'static str = Box::leak(bad.to_string().into_boxed_str());
        let error = registry.clone().try_with(Named(bad)).err().unwrap();
        assert!(format!("{error:#}").contains("plugin id"), "{error:#}");
    }
    let two = registry.with(Named("game.extra"));
    assert_eq!(two.plugins, ["example.spin", "game.extra"]);
}
