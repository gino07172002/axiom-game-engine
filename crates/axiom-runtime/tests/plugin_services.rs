//! Runtime services that native systems outside `axiom-runtime` use (plugin SDK):
//! real content plus an external command handler that queues more work.
use anyhow::Result;
use axiom_core::{gameplay::RuntimeCommand, ContentPackage, SystemDescriptor, World};
use axiom_runtime::animation::PlayOptions;
use axiom_runtime::world::{
    ActionMap, ControlFlags, Plugin, PointerKind, RuntimeRegistry, RuntimeState, RuntimeSystem,
    WorldRuntime,
};
use serde_json::{json, Value};
use std::{any::Any, path::Path};

fn package(name: &str) -> World {
    ContentPackage::load(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../content")
            .join(name),
        &axiom_official::installed_registry().authoring,
    )
    .unwrap()
    .world
}

fn world() -> World {
    package("character-lab")
}

fn lab() -> WorldRuntime {
    WorldRuntime::new(world(), 1, axiom_official::installed_registry()).unwrap()
}

fn queue(r: &mut WorldRuntime, entity: &str, clip: &str) {
    let ids = (entity.to_owned(), clip.to_owned());
    r.edit_state(ids, |s, (entity, clip)| {
        s.play_animation(&entity, &clip, PlayOptions::default())
    })
    .unwrap();
}

fn clip(r: &WorldRuntime, id: &str) -> String {
    r.observation().metrics["animation"]["players"][id]["clip"]
        .as_str()
        .unwrap_or_default()
        .to_owned()
}

#[test]
fn play_animation_starts_the_clip_within_the_step() {
    let mut r = lab();
    assert_eq!(clip(&r, "face"), "pulse");
    assert!(r.state().animation_clips("face").unwrap()["pulse_cubic"] > 0.0);
    r.edit_state((), |s, ()| {
        s.play_animation("face", "pulse_cubic", PlayOptions::default())
    })
    .unwrap();
    r.step(&ActionMap::default());
    assert_eq!(clip(&r, "face"), "pulse_cubic");
}

#[test]
fn a_later_request_for_the_same_entity_replaces_the_pending_one() {
    let mut r = lab();
    r.edit_state((), |s, ()| {
        s.play_animation("face", "pulse_cubic", PlayOptions::default())
    })
    .unwrap();
    r.edit_state((), |s, ()| {
        s.play_animation("face", "pulse", PlayOptions::default())
    })
    .unwrap();
    r.edit_state((), |s, ()| {
        s.play_animation("face2", "pulse_cubic", PlayOptions::default())
    })
    .unwrap();
    r.step(&ActionMap::default());
    assert_eq!(clip(&r, "face"), "pulse");
    assert_eq!(clip(&r, "face2"), "pulse_cubic");
}

#[test]
fn cancel_animation_play_leaves_other_requests_and_active_playback_intact() {
    let mut r = lab();
    let first = PlayOptions {
        looping: false,
        ..PlayOptions::default()
    };
    let second = PlayOptions {
        speed: 0.5,
        fade_seconds: 0.25,
        ..PlayOptions::default()
    };
    r.edit_state((first,), |s, (first,)| {
        s.play_animation("face", "pulse_cubic", first)
    })
    .unwrap();
    r.edit_state((second,), |s, (second,)| {
        s.play_animation("face2", "pulse_cubic", second)
    })
    .unwrap();
    assert_eq!(
        r.state().pending_animation_plays().collect::<Vec<_>>(),
        [
            ("face", "pulse_cubic", first),
            ("face2", "pulse_cubic", second)
        ]
    );
    assert!(r.edit_state((), |s, ()| s.cancel_animation_play("face")));
    assert!(!r.edit_state((), |s, ()| s.cancel_animation_play("face")));
    assert_eq!(
        r.state().pending_animation_plays().collect::<Vec<_>>(),
        [("face2", "pulse_cubic", second)]
    );
    r.step(&ActionMap::default());
    assert_eq!(clip(&r, "face"), "pulse");
    assert_eq!(clip(&r, "face2"), "pulse_cubic");
}

#[test]
fn play_animation_rejects_unknown_targets_and_invalid_options() {
    let mut r = lab();
    let error = |r: &mut WorldRuntime, entity: &str, clip: &str, o: PlayOptions| {
        format!(
            "{:#}",
            r.edit_state(
                (entity.to_owned(), clip.to_owned(), o),
                |s, (entity, clip, o)| s.play_animation(&entity, &clip, o)
            )
            .unwrap_err()
        )
    };
    let ok = PlayOptions::default();
    assert!(error(&mut r, "camera/main", "pulse", ok).contains("not an active animation.player"));
    assert!(error(&mut r, "nobody", "pulse", ok).contains("not an active animation.player"));
    assert!(error(&mut r, "face", "missing", ok).contains("has no clip missing"));
    for bad in [
        PlayOptions { speed: 9.0, ..ok },
        PlayOptions {
            speed: f32::NAN,
            ..ok
        },
        PlayOptions {
            fade_seconds: -0.1,
            ..ok
        },
        PlayOptions {
            fade_seconds: 11.0,
            ..ok
        },
    ] {
        assert!(error(&mut r, "face", "pulse", bad).contains("invalid playback parameters"));
    }
    // Nothing was queued by the failed requests.
    r.step(&ActionMap::default());
    assert_eq!(clip(&r, "face"), "pulse");
    assert!(r.state().animation_clips("nobody").is_none());
    assert!(!r.state().animation_finished("face"));
}

#[test]
fn a_checkpoint_keeps_plays_that_were_queued_but_not_applied() {
    let mut w = world();
    w.capabilities.insert("save".into(), 1);
    let savable = || WorldRuntime::new(w.clone(), 1, axiom_official::installed_registry()).unwrap();
    let mut r = savable();
    queue(&mut r, "face", "pulse_cubic");
    let saved = r.checkpoint().unwrap();
    let text = serde_json::to_string(&saved).unwrap();
    let mut restored = savable();
    restored
        .restore_checkpoint(&serde_json::from_str(&text).unwrap())
        .unwrap();
    restored.step(&ActionMap::default());
    assert_eq!(clip(&restored, "face"), "pulse_cubic");
}

#[test]
fn a_hot_reload_keeps_queued_plays_whose_target_and_clip_survive() {
    let mut r = lab();
    queue(&mut r, "face", "pulse_cubic");
    let mut edited = world();
    edited.title = format!("{} (edited)", edited.title);
    r.reconcile(edited, 2).unwrap();
    r.step(&ActionMap::default());
    assert_eq!(clip(&r, "face"), "pulse_cubic");
}

#[test]
fn an_animation_play_command_supersedes_an_older_queued_play() {
    let mut r = lab();
    queue(&mut r, "face", "pulse_cubic");
    r.command(&RuntimeCommand::Call {
        capability: "animation".into(),
        action: "play".into(),
        args: json!({"entity":"face","clip":"pulse"}),
    })
    .unwrap();
    r.step(&ActionMap::default());
    assert_eq!(clip(&r, "face"), "pulse");
}

#[test]
fn audio_cues_list_and_emit_prepared_sounds_at_the_current_tick() {
    let mut r = WorldRuntime::new(
        package("axiom-town"),
        1,
        axiom_official::installed_registry(),
    )
    .unwrap();
    assert_eq!(r.state().audio_cues().collect::<Vec<_>>(), ["chime", "pop"]);
    r.step(&ActionMap::default());
    let before = r.observation().metrics["audio"]["emitted"]
        .as_u64()
        .unwrap();
    assert!(r
        .edit_state((), |s, ()| s.emit_audio("typo"))
        .unwrap_err()
        .to_string()
        .contains("typo"));
    r.edit_state((), |s, ()| s.emit_audio("chime")).unwrap();
    let observation = r.observation();
    assert_eq!(observation.metrics["audio"]["emitted"], before + 1);
    assert_eq!(
        observation.metrics["audio"]["recent"][0],
        json!({"cue":"chime","seq":before + 1,"tick":observation.tick})
    );
}

#[test]
fn audio_cues_can_keep_the_producers_event_tick() {
    let mut r = WorldRuntime::new(
        package("axiom-town"),
        1,
        axiom_official::installed_registry(),
    )
    .unwrap();
    r.step(&ActionMap::default());
    assert!(r
        .edit_state((), |s, ()| s.emit_audio_at("chime", s.tick + 1))
        .is_err());
    r.edit_state((), |s, ()| s.emit_audio_at("chime", 0))
        .unwrap();
    let audio = &r.observation().metrics["audio"];
    assert_eq!(audio["recent"][0]["cue"], "chime");
    assert_eq!(audio["recent"][0]["tick"], 0);
}

fn call(capability: &str, action: &str, args: Value) -> RuntimeCommand {
    RuntimeCommand::Call {
        capability: capability.into(),
        action: action.into(),
        args,
    }
}

fn queue_play(r: &mut WorldRuntime, args: Value) -> Result<()> {
    r.edit_state((args,), |s, (args,)| {
        s.queue_call("animation", "play", args)
    })
}

#[test]
fn a_queued_animation_action_dispatches_at_the_end_of_the_step() {
    let empty = WorldRuntime::new(World::empty("empty"), 1, RuntimeRegistry::core()).unwrap();
    assert!(empty.state().gameplay.is_none());
    assert_eq!(
        empty.observation().metrics["queued_calls"],
        json!({"run":0,"failed":0,"dropped":0,"fault":null})
    );
    let mut r = lab();
    queue_play(&mut r, json!({"entity":"face","clip":"pulse_cubic"})).unwrap();
    r.screen_pointer(PointerKind::Move, [0.5, 0.5], 1.6, false)
        .unwrap();
    assert_eq!(r.observation().metrics["queued_calls"]["run"], 0);
    r.step(&ActionMap::default());
    assert_eq!(r.observation().metrics["queued_calls"]["run"], 1);
    r.step(&ActionMap::default());
    assert_eq!(clip(&r, "face"), "pulse_cubic");
    assert_eq!(r.observation().metrics["queued_calls"]["run"], 1);
}

#[test]
fn a_call_queued_before_a_reload_runs_in_the_reloaded_world() {
    let mut r = lab();
    queue_play(&mut r, json!({"entity":"face","clip":"pulse_cubic"})).unwrap();
    let mut w = world();
    w.title = "Reloaded lab".into();
    r.reconcile(w, 2).unwrap();
    r.step(&ActionMap::default());
    assert_eq!(r.observation().metrics["queued_calls"]["run"], 1);
    r.step(&ActionMap::default());
    assert_eq!(clip(&r, "face"), "pulse_cubic");
}

#[test]
fn queue_call_rejects_unknown_or_disabled_capabilities_and_unknown_actions() {
    let mut r = lab();
    for capability in ["missing", "camera"] {
        assert!(r
            .edit_state((capability,), |s, (capability,)| s.queue_call(
                capability,
                "override",
                json!({})
            ))
            .unwrap_err()
            .to_string()
            .contains("not enabled"));
    }
    let error = r
        .edit_state((), |s, ()| s.queue_call("animation", "missing", json!({})))
        .unwrap_err();
    assert!(format!("{error:#}").contains("animation.missing"));
    r.step(&ActionMap::default());
    assert_eq!(r.observation().metrics["queued_calls"]["run"], 0);
}

/// A plugin changes the player's settings, checked as the `setting` command does, and nothing of
/// the simulation.
#[test]
fn queue_setting_changes_the_players_settings_at_the_end_of_the_step() {
    let set = |r: &mut WorldRuntime, key: &'static str, value: Value| {
        r.edit_state((key, value), |s, (key, value)| s.queue_setting(key, value))
    };
    let (mut r, mut other) = (lab(), lab());
    for (key, value) in [
        ("quality.missing", json!(1)),
        ("quality.ssao", json!("ultra")),
        ("display.render_scale", json!(0.1)),
        ("display.vsync", Value::Null),
    ] {
        assert!(set(&mut r, key, value).is_err(), "{key}");
    }
    let (before, rev) = (*r.player_settings().0, r.player_settings().1);
    set(&mut r, "quality.ssao", json!("medium")).unwrap();
    set(&mut r, "quality.ssao", json!("low")).unwrap();
    set(&mut r, "display.render_scale", json!(0.75)).unwrap();
    assert_eq!(*r.player_settings().0, before);
    r.step(&ActionMap::default());
    other.step(&ActionMap::default());
    let (settings, changed) = r.player_settings();
    assert_eq!(settings.get("quality.ssao").unwrap(), "low");
    assert_eq!(settings.render_scale, 0.75);
    assert_eq!(changed, rev + 1);
    let hash = axiom_runtime::scenario::state_hash;
    assert_eq!(hash(&r).unwrap(), hash(&other).unwrap());
    // A later command wins over what waits, and answers with it.
    set(&mut r, "audio.music", json!(0.5)).unwrap();
    set(&mut r, "audio.sfx", json!(0.5)).unwrap();
    let sfx = RuntimeCommand::Setting {
        key: "audio.sfx".into(),
        value: json!(0.6),
    };
    let reply = r.command(&sfx).unwrap();
    assert_eq!(reply["settings"]["audio.music"], 0.5);
    assert_eq!(r.player_settings().0.sfx, 0.6);
    // One that waits outlives a reload and is no reason to refuse a save.
    let mut world = World::empty("settings");
    world.capabilities.insert("save".into(), 1);
    let start = || WorldRuntime::new(world.clone(), 1, axiom_official::installed_registry());
    let mut r = start().unwrap();
    set(&mut r, "audio.music", json!(0.2)).unwrap();
    let saved = r.checkpoint().unwrap();
    r.reconcile(world.clone(), 2).unwrap();
    assert_eq!(r.player_settings().0.music, 0.2);
    set(&mut r, "audio.music", json!(0.4)).unwrap();
    let mut other = start().unwrap();
    other.restore_checkpoint(&saved).unwrap();
    assert_eq!(other.player_settings().0.music, 1.0);
    r.restore_checkpoint(&saved).unwrap();
    assert_eq!(r.player_settings().0.music, 0.4);
    r.reconcile(World::empty("elsewhere"), 3).unwrap();
    assert_eq!(r.player_settings().0.music, 1.0, "of another world");
}

#[test]
fn queue_call_rejects_the_sixty_fifth_request_and_recovers_after_the_step() {
    let mut r = lab();
    let play = json!({"entity":"face","clip":"pulse"});
    for _ in 0..64 {
        queue_play(&mut r, play.clone()).unwrap();
    }
    assert_eq!(
        queue_play(&mut r, play.clone()).unwrap_err().to_string(),
        "call queue full"
    );
    r.step(&ActionMap::default());
    assert_eq!(r.observation().metrics["queued_calls"]["run"], 64);
    queue_play(&mut r, play).unwrap();
    r.step(&ActionMap::default());
    assert_eq!(r.observation().metrics["queued_calls"]["run"], 65);
}

#[test]
fn a_queued_call_with_invalid_args_is_counted_and_the_batch_and_queue_continue() {
    let mut r = lab();
    let invalid = json!({"entity":"face","clip":"pulse","speed":"fast"});
    let schema_error = r
        .command(&call("animation", "play", invalid.clone()))
        .unwrap_err();
    queue_play(&mut r, invalid).unwrap();
    queue_play(&mut r, json!({"entity":"face","clip":"pulse_cubic"})).unwrap();
    r.command(&RuntimeCommand::Batch {
        commands: vec![
            call("animation", "play", json!({"entity":"face","clip":"pulse"})),
            call(
                "animation",
                "play",
                json!({"entity":"face2","clip":"pulse_cubic"}),
            ),
        ],
    })
    .unwrap();
    assert_eq!(
        r.observation().metrics["queued_calls"],
        json!({"run":1,"failed":1,"dropped":0,"fault":format!("animation.play: {schema_error:#}")})
    );
    r.step(&ActionMap::default());
    assert_eq!(clip(&r, "face"), "pulse_cubic");
    assert_eq!(clip(&r, "face2"), "pulse_cubic");
}

#[derive(Default)]
struct Recorder(Vec<String>);

#[derive(serde::Deserialize)]
struct Record {
    label: String,
    hops: u32,
}

impl RuntimeSystem for Recorder {
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn step(&mut self, _: &mut RuntimeState, _: &ActionMap) {}
    fn command(
        &mut self,
        state: &mut RuntimeState,
        capability: &str,
        action: &str,
        args: &Value,
    ) -> Option<Result<Value>> {
        if (capability, action) != ("recorder", "record") {
            return None;
        }
        let mut record = || -> Result<Value> {
            let Record { label, hops } = serde_json::from_value(args.clone())?;
            if hops > 0 {
                state.queue_call(
                    "recorder",
                    "record",
                    json!({"label":format!("{label}."),"hops":hops - 1}),
                )?;
            }
            self.0.push(label);
            Ok(Value::Null)
        };
        Some(record())
    }
}

struct RecorderPlugin;

impl Plugin for RecorderPlugin {
    fn id(&self) -> &str {
        "test.recorder"
    }
    fn register(&self, registry: &mut RuntimeRegistry) {
        registry.authoring.capabilities.insert("recorder".into(), 1);
        registry
            .authoring
            .action("recorder.record", "recorder", json!({}), |v| {
                serde_json::from_value::<Record>(v.clone())?;
                Ok(())
            });
        registry.authoring.systems.insert(
            "recorder.step".into(),
            SystemDescriptor {
                id: "recorder.step".into(),
                capability: "recorder".into(),
                phase: 10,
                after: vec![],
                reads: vec![],
                writes: vec![],
            },
        );
        registry.factories.insert("recorder.step".into(), |_| {
            Ok(Box::new(Recorder::default()))
        });
    }
}

#[test]
fn binding_and_rule_calls_share_the_outer_batches_four_rounds_with_plugin_calls() {
    let mut w = World::empty("recorder");
    w.capabilities
        .extend([("recorder".into(), 1), ("behavior".into(), 1)]);
    w.systems = vec!["behavior.execute".into(), "recorder.step".into()];
    w.resources.insert("behavior.program".into(), json!({
        "events":{"start":{"fields":{}}},
        "rules":[{"id":"record","event":"start","actions":[
            {"kind":"call","capability":"recorder","action":"record","args":{"label":"rule","hops":1}}
        ]}]
    }));
    w.resources.insert("runtime.bindings".into(), json!({"events":[{"event":"start","calls":[
        {"kind":"call","capability":"recorder","action":"record","args":{"label":"bound","hops":5}}
    ]}]}));
    let mut r = WorldRuntime::new(w, 1, RuntimeRegistry::core().with(RecorderPlugin)).unwrap();
    r.command(&RuntimeCommand::Batch {
        commands: vec![
            RuntimeCommand::Emit {
                event: "start".into(),
                fields: Default::default(),
            },
            call("recorder", "record", json!({"label":"marker","hops":0})),
        ],
    })
    .unwrap();
    let recorded = |r: &WorldRuntime| r.system::<Recorder>().unwrap().0.clone();
    let expected = [
        "bound",
        "marker",
        "bound.",
        "rule",
        "bound..",
        "rule.",
        "bound...",
        "bound....",
    ];
    assert_eq!(recorded(&r), expected);
    let metrics = r.observation().metrics;
    assert_eq!(metrics["calls"]["run"], 1);
    let stats = &metrics["queued_calls"];
    assert_eq!(stats["run"], 5);
    assert_eq!(stats["failed"], 0);
    assert_eq!(stats["dropped"], 1);
    assert!(stats["fault"].as_str().unwrap().contains("4 rounds"));
    r.step(&ActionMap::default());
    assert_eq!(recorded(&r), expected, "the excess work was discarded");
}

#[test]
fn checkpoint_rejects_pending_calls_and_succeeds_after_the_step() {
    let mut w = world();
    w.capabilities.insert("save".into(), 1);
    let mut r = WorldRuntime::new(w, 1, axiom_official::installed_registry()).unwrap();
    queue_play(&mut r, json!({"entity":"face","clip":"pulse_cubic"})).unwrap();
    assert!(r
        .checkpoint()
        .unwrap_err()
        .to_string()
        .contains("pending plugin calls"));
    r.step(&ActionMap::default());
    let checkpoint = r.checkpoint().unwrap();
    r.restore_checkpoint(&checkpoint).unwrap();
    r.step(&ActionMap::default());
    assert_eq!(clip(&r, "face"), "pulse_cubic");
}

#[test]
fn entities_tagged_yields_the_matching_entity_ids_from_a_package() {
    let r = WorldRuntime::new(package("adv"), 1, axiom_official::installed_registry()).unwrap();
    assert_eq!(
        r.state().entities_tagged("character").collect::<Vec<_>>(),
        ["character/cen", "character/luo"]
    );
    assert_eq!(
        r.state().entities_tagged("investigate").collect::<Vec<_>>(),
        ["workbench"]
    );
    assert_eq!(r.state().entities_tagged("missing").next(), None);
}

#[test]
fn scene_service_rejects_an_unknown_id_without_changing_state() {
    let mut r = lab();
    let visible = r.state().compiled.enabled.clone();
    let scenes = r.state().active_scene_flags();
    assert!(r
        .edit_state((), |s, ()| s
            .set_active_scenes(Some(&["missing-scene".into()])))
        .unwrap_err()
        .to_string()
        .contains("missing-scene"));
    assert!(r.state().scene_active_override.is_none());
    assert_eq!(r.state().active_scene_flags(), scenes);
    assert_eq!(r.state().compiled.enabled, visible);
}

#[test]
fn entity_services_reject_an_unknown_id_without_changing_state() {
    let mut r = lab();
    let visible = r.state().compiled.enabled.clone();
    assert!(r
        .edit_state((), |s, ()| s.set_entity_enabled("missing-entity", false))
        .unwrap_err()
        .to_string()
        .contains("missing-entity"));
    assert!(r
        .edit_state((), |s, ()| s.set_control_suppressed(
            "missing-entity",
            ControlFlags::MOVE,
            true
        ))
        .unwrap_err()
        .to_string()
        .contains("missing-entity"));
    assert!(!r.set_entity_hidden("missing-entity", true));
    assert_eq!(
        r.state().control_suppressed("missing-entity"),
        ControlFlags::empty()
    );
    assert_eq!(r.state().compiled.enabled, visible);
}

#[test]
fn set_entity_enabled_hides_and_restores_a_rendered_entity() {
    let mut r = lab();
    let visible = r.render_frame().meshes.len();
    r.edit_state((), |s, ()| s.set_entity_enabled("face", false))
        .unwrap();
    assert!(!r.state().compiled.enabled[r.state().compiled.indices["face"]]);
    assert!(r.render_frame().meshes.len() < visible);
    r.edit_state((), |s, ()| s.set_entity_enabled("face", true))
        .unwrap();
    assert!(r.state().compiled.enabled[r.state().compiled.indices["face"]]);
    assert_eq!(r.render_frame().meshes.len(), visible);
}

#[test]
fn control_suppression_hot_reload_follows_ids_and_observation_lists_nonzero_bits() {
    let mut r = lab();
    let before = r.state().compiled.indices["face"];
    r.edit_state((), |s, ()| {
        s.set_control_suppressed("face", ControlFlags::MOVE | ControlFlags::LOOK_AT, true)
    })
    .unwrap();
    r.edit_state((), |s, ()| {
        s.set_control_suppressed("face", ControlFlags::MOVE, false)
    })
    .unwrap();
    r.edit_state((), |s, ()| {
        s.set_control_suppressed("face2", ControlFlags::TARGETABLE, true)
    })
    .unwrap();
    let mut edited = world();
    edited.entities.reverse();
    r.reconcile(edited, 2).unwrap();
    let after = r.state().compiled.indices["face"];
    assert_ne!(before, after);
    assert_eq!(r.state().control_suppressed("face"), ControlFlags::LOOK_AT);
    assert_eq!(
        r.state().control_suppressed("face2"),
        ControlFlags::TARGETABLE
    );
    assert_eq!(
        r.observation().metrics["control_suppressed"],
        json!({"face": 4, "face2": 2})
    );
}

/// Panics from a spawn hook (the batch unwinds part way).
fn panicking_spawn_hook(_: &mut axiom_runtime::world::RuntimeState, _: usize) {
    panic!("hook");
}
/// Codex review round 17: a savable world whose structural batch unwound part way refuses
/// to checkpoint (instead of saving a half-applied batch).
#[test]
fn a_poisoned_state_refuses_to_checkpoint() {
    use axiom_runtime::extension::{ExtensionCheckpoint, ExtensionSpec};
    let mut w = world();
    w.capabilities.insert("save".into(), 1);
    let mut registry = axiom_official::installed_registry();
    let mut hook = ExtensionSpec::new(|_| Ok(None), ExtensionCheckpoint::Transient);
    hook.spawned = Some(panicking_spawn_hook);
    registry.extension("zz.panic", hook);
    let mut r = WorldRuntime::new(w, 1, registry).unwrap();
    r.checkpoint().unwrap();
    let template = r.state().compiled.entities[r.state().compiled.indices["face"]].clone();
    let caught = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        r.spawn(&template, "copy".into(), [0.0; 3])
    }));
    assert!(caught.is_err());
    let error = format!("{:#}", r.checkpoint().unwrap_err());
    assert!(error.contains("unwound part way"), "{error}");
}

#[test]
fn control_suppression_round_trips_through_checkpoint_json() {
    let mut w = world();
    w.capabilities.insert("save".into(), 1);
    let savable = || WorldRuntime::new(w.clone(), 1, axiom_official::installed_registry()).unwrap();
    let mut r = savable();
    let flags = ControlFlags::MOVE | ControlFlags::GROUND_IK;
    r.edit_state((flags,), |s, (flags,)| {
        s.set_control_suppressed("face", flags, true)
    })
    .unwrap();
    let saved = serde_json::to_value(r.checkpoint().unwrap()).unwrap();
    let mut restored = savable();
    restored
        .restore_checkpoint(&serde_json::from_value(saved).unwrap())
        .unwrap();
    assert_eq!(restored.state().control_suppressed("face"), flags);
}

#[test]
fn a_legacy_checkpoint_without_control_suppression_clears_it() {
    let mut w = world();
    w.capabilities.insert("save".into(), 1);
    let mut r = WorldRuntime::new(w, 1, axiom_official::installed_registry()).unwrap();
    r.edit_state((), |s, ()| {
        s.set_control_suppressed("face", ControlFlags::MOVE, true)
    })
    .unwrap();
    let mut saved = serde_json::to_value(r.checkpoint().unwrap()).unwrap();
    saved
        .as_object_mut()
        .unwrap()
        .remove("control_suppressed")
        .unwrap();
    r.restore_checkpoint(&serde_json::from_value(saved).unwrap())
        .unwrap();
    assert_eq!(r.state().control_suppressed("face"), ControlFlags::empty());
    assert!(!r.observation().metrics.contains_key("control_suppressed"));
}

#[test]
fn discover_lists_the_plugin_services() {
    let registry = axiom_official::installed_registry().authoring;
    let help = registry.schema(Some("plugin_services")).unwrap();
    let services = help["services"].as_object().unwrap();
    for name in [
        "play_animation",
        "cancel_animation_play",
        "pending_animation_plays",
        "animation_clips",
        "animation_finished",
        "emit_audio",
        "emit_audio_at",
        "audio_cues",
        "queue_call",
        "queue_setting",
        "set_active_scenes",
        "set_entity_enabled",
        "set_control_suppressed",
        "control_suppressed",
        "entities_tagged",
        "tagged_parts",
        "random_u64",
        "random_f32",
    ] {
        assert!(services.contains_key(name), "missing service {name}");
    }
}

/// Counts its steps and what the frames between them saw.
#[derive(Default)]
struct PerFrame {
    steps: u32,
    frames: Vec<(u64, f32)>,
}

impl RuntimeSystem for PerFrame {
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn checkpoint_supported(&self) -> bool {
        true
    }
    fn step(&mut self, _: &mut RuntimeState, _: &ActionMap) {
        self.steps += 1;
    }
    fn before_frame(&mut self, state: &RuntimeState, seconds: f32) {
        self.frames.push((state.tick, seconds));
    }
}

struct PerFramePlugin;

impl Plugin for PerFramePlugin {
    fn id(&self) -> &str {
        "test.per_frame"
    }
    fn register(&self, registry: &mut RuntimeRegistry) {
        let id = "per_frame.step";
        registry
            .authoring
            .capabilities
            .insert("per_frame".into(), 1);
        registry.authoring.systems.insert(
            id.into(),
            SystemDescriptor {
                id: id.into(),
                capability: "per_frame".into(),
                phase: 10,
                after: vec![],
                reads: vec![],
                writes: vec![],
            },
        );
        registry
            .factories
            .insert(id.into(), |_| Ok(Box::new(PerFrame::default())));
    }
}

#[test]
fn a_system_prepares_each_drawn_frame_once_whatever_the_steps() {
    let mut world = World::empty("per_frame");
    world.capabilities.insert("per_frame".into(), 1);
    world.systems = vec!["per_frame.step".into()];
    let runtime = || {
        let registry = RuntimeRegistry::core().with(PerFramePlugin);
        WorldRuntime::new(world.clone(), 1, registry).unwrap()
    };
    let (mut slow, mut undrawn) = (runtime(), runtime());
    // A picture at 10 a second, then one while the game waits.
    for _ in 0..12 {
        slow.step(&ActionMap::default());
        undrawn.step(&ActionMap::default());
    }
    slow.before_frame(0.1);
    slow.before_frame(0.02);
    let system = slow.system::<PerFrame>().unwrap();
    assert_eq!(system.steps, 12);
    assert_eq!(system.frames, [(12, 0.1), (12, 0.02)]);
    let hash = axiom_runtime::scenario::state_hash;
    assert_eq!(hash(&slow).unwrap(), hash(&undrawn).unwrap());
}
