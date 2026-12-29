use axiom_core::*;
use axiom_runtime::{
    scenario,
    world::{ActionMap, RuntimeRegistry, WorldRuntime},
};
use serde_json::json;
use std::collections::BTreeMap;

#[test]
fn fps_and_motion_are_scheduled_through_the_same_registry() {
    let mut w = axiom_fps::demo_world().unwrap();
    w.capabilities.insert("motion".into(), 1);
    w.systems.push("motion.integrate".into());
    let mut marker = Entity::new("moving-marker");
    marker.set("core.transform", Transform::default()).unwrap();
    marker
        .set(
            "core.motion",
            Motion {
                velocity: [1.0, 0.0, 0.0],
                ..Default::default()
            },
        )
        .unwrap();
    w.entities.push(marker);
    let mut r = WorldRuntime::new(w, 1, axiom_official::installed_registry()).unwrap();
    for _ in 0..120 {
        r.step(&ActionMap::default());
    }
    let slot = r.state().compiled.indices["moving-marker"];
    assert!((r.state().transforms[slot].as_ref().unwrap().position[0] - 1.0).abs() < 0.001);
    assert_eq!(r.observation().metrics["enemies_total"], 8);
    assert_eq!(
        r.observation().systems,
        vec!["motion.integrate", "fps.simulate"]
    );
}

#[test]
fn custom_columns_survive_reload_and_entity_refs_are_relinked() {
    let mut w = World::empty("flags");
    w.component_schemas.insert(
        "game.flags".into(),
        serde_json::from_value(
            json!({"fields":{"enabled":{"ty":"bool"},"target":{"ty":"entity"}}}),
        )
        .unwrap(),
    );
    let mut a = Entity::new("a");
    a.set("game.flags", json!({"enabled":false,"target":"b"}))
        .unwrap();
    w.entities = vec![a, Entity::new("b")];
    let mut r = WorldRuntime::new(w.clone(), 1, RuntimeRegistry::core()).unwrap();
    r.edit_state((), |s, ()| {
        if let Column::Bool(v) = s
            .columns
            .get_mut("game.flags")
            .unwrap()
            .fields
            .get_mut("enabled")
            .unwrap()
        {
            v[0] = Some(true);
        }
    });
    w.entities.swap(0, 1);
    r.reconcile(w, 2).unwrap();
    assert!(
        matches!(&r.state().columns["game.flags"].fields["enabled"],Column::Bool(v) if v[0]==Some(true))
    );
    assert!(
        matches!(&r.state().columns["game.flags"].fields["target"],Column::Entity(v) if v[0]==Some(0))
    );
}

#[test]
fn fps_hud_and_presets_use_the_applied_revision() {
    let w = axiom_fps::demo_world().unwrap();
    let mut r = WorldRuntime::new(w.clone(), 7, axiom_official::installed_registry()).unwrap();
    assert_eq!(r.observation().metrics["fps_revision"], 7);
    r.reconcile(w, 8).unwrap();
    assert_eq!(r.observation().metrics["fps_revision"], 8);
    assert_eq!(r.state().revision, r.rev);
}
fn motion_world() -> World {
    let mut w = World::empty("motion");
    w.capabilities.insert("motion".into(), 1);
    w.systems.push("motion.integrate".into());
    let mut e = Entity::new("box");
    e.set("core.transform", Transform::default()).unwrap();
    e.set(
        "core.motion",
        Motion {
            velocity: [1.0, 0.0, 0.0],
            ..Default::default()
        },
    )
    .unwrap();
    w.entities.push(e);
    w
}
#[test]
fn empty_runtime_runs_without_fps_system_or_physics() {
    let mut r = WorldRuntime::new(World::empty("empty"), 1, RuntimeRegistry::core()).unwrap();
    for _ in 0..120 {
        r.step(&ActionMap::default());
    }
    assert_eq!(r.observation().tick, 120);
    assert_eq!(r.observation().entities, 0);
    assert_eq!(
        r.observation().metrics,
        BTreeMap::from([(
            "queued_calls".into(),
            json!({"run":0,"failed":0,"dropped":0,"fault":null}),
        )])
    );
    assert!(r.render_frame().instances.is_empty());
    assert!(r.render_frame().views.is_empty());
}
#[test]
fn typed_motion_and_hot_reload_preserve_runtime_state() {
    let mut w = motion_world();
    let mut r = WorldRuntime::new(w.clone(), 1, RuntimeRegistry::core()).unwrap();
    for _ in 0..120 {
        r.step(&ActionMap::default());
    }
    assert!((r.state().transforms[0].as_ref().unwrap().position[0] - 1.0).abs() < 0.001);
    let id = r.state().ids[0];
    w.title = "Renamed".into();
    r.reconcile(w.clone(), 2).unwrap();
    assert_eq!(r.state().ids[0], id);
    assert!((r.state().transforms[0].as_ref().unwrap().position[0] - 1.0).abs() < 0.001);
    w.entities.clear();
    r.reconcile(w.clone(), 3).unwrap();
    assert!(r.state().resolve(id).is_none());
    w = motion_world();
    r.reconcile(w, 4).unwrap();
    assert_ne!(r.state().ids[0], id);
    assert!(r.state().resolve(id).is_none());
}
#[test]
fn failed_activation_preserves_last_good_world_and_reports_requested_revision() {
    let mut r = WorldRuntime::new(motion_world(), 1, RuntimeRegistry::core()).unwrap();
    let mut invalid = motion_world();
    invalid.capabilities.insert("missing".into(), 1);
    assert!(r.reconcile(invalid, 2).is_err());
    let obs = r.observation();
    assert_eq!(obs.rev, 1);
    assert_eq!(obs.requested_rev, 2);
    assert_eq!(obs.activation, "activation_failed");
    assert!(obs.activation_error.is_some());
    r.step(&ActionMap::default());
    r.assert_valid().unwrap();
}
#[test]
fn renderer_extracts_two_views_and_non_fps_meshes() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../content/two-cameras");
    let package = ContentPackage::load(root, &Registry::core()).unwrap();
    let mut r = WorldRuntime::new(package.world, 1, RuntimeRegistry::core()).unwrap();
    r.step(&ActionMap::default());
    let frame = r.render_frame();
    assert_eq!(frame.views.len(), 2);
    assert_eq!(frame.instances.len(), 3);
    assert_eq!(frame.views[0].camera.viewport, [0.0, 0.0, 0.5, 1.0]);
    assert_eq!(
        r.observation().metrics,
        BTreeMap::from([(
            "queued_calls".into(),
            json!({"run":0,"failed":0,"dropped":0,"fault":null}),
        )])
    );
}
#[test]
fn parent_transform_and_disabled_scenes_affect_extraction() {
    let mut w = motion_world();
    w.capabilities.insert("render".into(), 1);
    let mut child = Entity::new("child");
    child
        .set(
            "core.transform",
            Transform {
                position: [0.0, 2.0, 0.0],
                ..Default::default()
            },
        )
        .unwrap();
    child
        .set(
            "render.mesh",
            RenderMesh {
                parts: vec![MeshPart {
                    transform: Transform::default(),
                    color: [1.0; 3],
                    emission: 0.0,
                    grid: false,
                    tags: vec![],
                }],
            },
        )
        .unwrap();
    w.entities.push(child);
    w.relations.push(Relation {
        source: "child".into(),
        target: "box".into(),
        kind: "parent".into(),
    });
    let mut r = WorldRuntime::new(w.clone(), 1, RuntimeRegistry::core()).unwrap();
    for _ in 0..120 {
        r.step(&ActionMap::default());
    }
    let frame = r.render_frame();
    assert!((frame.instances[0].model[3][0] - 1.0).abs() < 0.001);
    assert_eq!(frame.instances[0].model[3][1], 2.0);
    w.scenes.push(Scene {
        id: "hidden".into(),
        entities: vec!["child".into()],
        active: false,
        environment: None,
        shadow_extent: None,
        shadow_distance: None,
        exclusive_group: None,
    });
    r.reconcile(w, 2).unwrap();
    assert!(r.render_frame().instances.is_empty());
}
#[test]
fn fps_content_runs_through_generic_actions_and_scenario() {
    let w = axiom_fps::demo_world().unwrap();
    let scenario: scenario::Scenario = serde_json::from_str(include_str!(
        "../../../examples/fps-regression.scenario.json"
    ))
    .unwrap();
    let report = scenario::run(w, 1, axiom_official::installed_registry(), scenario).unwrap();
    assert_eq!(report["ok"], true);
    assert_eq!(report["observation"]["tick"], 240);
    assert!(report["observation"]["shots"].as_u64().unwrap() >= 5);
}
#[test]
fn scenario_rejects_unknown_actions_and_failed_assertions() {
    let scenario: scenario::Scenario = serde_json::from_value(
        json!({"ticks":1,"inputs":[{"tick":0,"actions":{"typo":1}}],"assertions":[]}),
    )
    .unwrap();
    assert!(scenario::run(World::empty("empty"), 1, RuntimeRegistry::core(), scenario).is_err());
    let scenario:scenario::Scenario=serde_json::from_value(json!({"ticks":1,"assertions":[{"kind":"position","entity":"box","axis":0,"min":9,"max":10}]})).unwrap();
    assert!(scenario::run(motion_world(), 1, RuntimeRegistry::core(), scenario).is_err());
}
#[test]
fn replacing_the_world_with_another_world_id_starts_fresh_simulation_state() {
    let mut a = motion_world();
    a.id = "world-a".into();
    let mut b = motion_world();
    b.id = "world-b".into();
    let mut r = WorldRuntime::new(a, 1, RuntimeRegistry::core()).unwrap();
    for _ in 0..120 {
        r.step(&ActionMap::default());
    }
    let old = r.state().ids[0];
    let epoch = r.runtime_epoch;
    let session = r.runtime_session.clone();
    assert!(r.state().transforms[0].as_ref().unwrap().position[0] > 0.5);
    // Same entity ID and authored transform in another world: nothing carries over.
    r.reconcile(b, 2).unwrap();
    assert_eq!(r.state().tick, 0);
    assert_eq!(
        r.state().transforms[0].as_ref().unwrap().position,
        [0.0, 0.0, 0.0]
    );
    assert!(
        r.state().resolve(old).is_none(),
        "an old handle never resolves"
    );
    assert_eq!(r.runtime_epoch, epoch + 1);
    assert_eq!(r.runtime_session, session, "same host session");
    // The same world (by ID) still carries its state across a revision.
    for _ in 0..120 {
        r.step(&ActionMap::default());
    }
    let mut renamed = motion_world();
    renamed.id = "world-b".into();
    renamed.title = "Renamed".into();
    let id = r.state().ids[0];
    r.reconcile(renamed, 3).unwrap();
    assert_eq!(r.state().tick, 120);
    assert_eq!(r.state().ids[0], id);
    assert!(r.state().transforms[0].as_ref().unwrap().position[0] > 0.5);
}
#[test]
fn switching_to_another_fps_world_starts_a_fresh_round() {
    let w = axiom_fps::demo_world().unwrap();
    let mut r = WorldRuntime::new(w.clone(), 1, axiom_official::installed_registry()).unwrap();
    let mut fire = ActionMap::default();
    fire.0.insert("fire".into(), 1.0);
    for _ in 0..4 {
        r.step(&fire);
    }
    let shots = r.observation().metrics["shots"].clone();
    assert!(shots.as_u64().unwrap() > 0, "{shots}");
    // Same world, new revision: the round continues.
    r.reconcile(w.clone(), 2).unwrap();
    assert_eq!(r.observation().metrics["shots"], shots);
    // Another world that reuses the sentinel IDs: a new round.
    let mut other = w;
    other.id = "other-arena".into();
    r.reconcile(other, 3).unwrap();
    assert_eq!(r.observation().metrics["shots"], 0);
}

/// A system that keeps the handle of the first entity it was built with (as a public
/// `SystemFactory` may) and reports whether it still resolves.
struct Holder {
    handle: axiom_runtime::world::RuntimeEntityId,
}
impl axiom_runtime::world::RuntimeSystem for Holder {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
    fn step(&mut self, _state: &mut axiom_runtime::world::RuntimeState, _input: &ActionMap) {}
}
struct HolderPlugin;
impl axiom_runtime::world::Plugin for HolderPlugin {
    fn id(&self) -> &str {
        "test.holder"
    }
    fn register(&self, r: &mut RuntimeRegistry) {
        r.authoring.capabilities.insert("holder".into(), 1);
        r.authoring.systems.insert(
            "holder.keep".into(),
            SystemDescriptor {
                id: "holder.keep".into(),
                capability: "holder".into(),
                phase: 9,
                reads: vec![],
                writes: vec![],
                after: vec![],
            },
        );
        r.factories.insert("holder.keep".into(), |state| {
            Ok(Box::new(Holder {
                handle: state.ids[0],
            })
                as Box<dyn axiom_runtime::world::RuntimeSystem>)
        });
    }
}

#[test]
fn a_handle_a_system_factory_keeps_resolves_after_switching_to_another_world() {
    let registry = RuntimeRegistry::core().with(HolderPlugin);
    let holder_world = |id: &str| {
        let mut w = motion_world();
        w.id = id.into();
        w.capabilities.insert("holder".into(), 1);
        w.systems.push("holder.keep".into());
        w
    };
    let mut r = WorldRuntime::new(holder_world("world-a"), 1, registry).unwrap();
    let kept = |r: &WorldRuntime| r.system::<Holder>().unwrap().handle;
    assert!(r.state().resolve(kept(&r)).is_some());
    let old = r.state().ids[0];
    r.reconcile(holder_world("world-b"), 2).unwrap();
    // The new world's system kept a handle that is valid in the new world...
    assert_eq!(
        r.state().resolve(kept(&r)),
        Some(0),
        "factory handle resolves"
    );
    // ...and the old world's handle still never resolves there.
    assert!(r.state().resolve(old).is_none());
    assert_ne!(kept(&r), old);
}
