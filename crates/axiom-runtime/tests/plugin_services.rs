//! Runtime services that native systems outside `axiom-runtime` use (plugin SDK):
//! animation playback through `RuntimeState`, on `content/character-lab`.
use axiom_core::{gameplay::RuntimeCommand, ContentPackage, World};
use axiom_runtime::animation::PlayOptions;
use axiom_runtime::world::{ActionMap, WorldRuntime};
use serde_json::json;

fn world() -> World {
    ContentPackage::load(
        concat!(env!("CARGO_MANIFEST_DIR"), "/../../content/character-lab"),
        &axiom_runtime::installed_registry().authoring,
    )
    .unwrap()
    .world
}

fn lab() -> WorldRuntime {
    WorldRuntime::new(world(), 1, axiom_runtime::installed_registry()).unwrap()
}

fn queue(r: &mut WorldRuntime, entity: &str, clip: &str) {
    r.state
        .play_animation(entity, clip, PlayOptions::default())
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
    assert!(r.state.animation_clips("face").unwrap()["pulse_cubic"] > 0.0);
    r.state
        .play_animation("face", "pulse_cubic", PlayOptions::default())
        .unwrap();
    r.step(&ActionMap::default());
    assert_eq!(clip(&r, "face"), "pulse_cubic");
}

#[test]
fn a_later_request_for_the_same_entity_replaces_the_pending_one() {
    let mut r = lab();
    r.state
        .play_animation("face", "pulse_cubic", PlayOptions::default())
        .unwrap();
    r.state
        .play_animation("face", "pulse", PlayOptions::default())
        .unwrap();
    r.state
        .play_animation("face2", "pulse_cubic", PlayOptions::default())
        .unwrap();
    r.step(&ActionMap::default());
    assert_eq!(clip(&r, "face"), "pulse");
    assert_eq!(clip(&r, "face2"), "pulse_cubic");
}

#[test]
fn play_animation_rejects_unknown_targets_and_invalid_options() {
    let mut r = lab();
    let error = |r: &mut WorldRuntime, entity: &str, clip: &str, o: PlayOptions| {
        format!("{:#}", r.state.play_animation(entity, clip, o).unwrap_err())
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
    assert!(r.state.animation_clips("nobody").is_none());
    assert!(!r.state.animation_finished("face"));
}

#[test]
fn a_checkpoint_keeps_plays_that_were_queued_but_not_applied() {
    let mut w = world();
    w.capabilities.insert("save".into(), 1);
    let savable = || WorldRuntime::new(w.clone(), 1, axiom_runtime::installed_registry()).unwrap();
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
