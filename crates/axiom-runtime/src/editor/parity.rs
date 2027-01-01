//! Editor ↔ headless parity: every content-changing editor feature, driven through the
//! editor (command registry or the method its widget calls), must leave the same world as
//! the equivalent ACL script run against a store with no editor at all.
use super::{Action, Editor};
use crate::ui_shell;
use axiom_core::assets::AssetKind;
use axiom_core::{Request, Store, World};

fn lab() -> World {
    serde_json::from_str(include_str!("../../../../content/editor-lab/world.json")).unwrap()
}

fn store(world: &World) -> Store {
    Store::memory_with(crate::installed_registry().authoring, world.clone()).unwrap()
}

/// Commits every editor write in order, syncing the editor after each like the host does.
fn commit(editor: &mut Editor, store: &mut Store, actions: Vec<Action>) {
    assert!(!actions.is_empty(), "the editor produced no write");
    for action in actions {
        let Action::Write { request, .. } = action else {
            panic!("expected a write");
        };
        assert!(matches!(request, Request::Apply { .. }));
        store.execute(request).unwrap();
        let (rev, world) = store.current().unwrap();
        editor.update(rev, world, true);
    }
}

fn headless(start: &World, script: &str) -> World {
    let mut store = store(start);
    store
        .execute(Request::Acl {
            text: script.into(),
            preview: false,
            expected_rev: None,
            propose: false,
        })
        .unwrap_or_else(|e| panic!("acl {script:?}: {e:#}"));
    store.current().unwrap().1
}

/// Runs `drive` against an editor on `start`, then checks the ACL script leaves an equal world.
fn assert_parity(start: World, drive: impl FnOnce(&mut Editor) -> Vec<Vec<Action>>, script: &str) {
    let mut editor = Editor::new(start.clone(), 1, None);
    // The host installs the same registry as the store's (world ops read its types).
    editor.set_component_hints(&crate::installed_registry().authoring);
    let mut store = store(&start);
    for batch in drive(&mut editor) {
        commit(&mut editor, &mut store, batch);
    }
    let via_editor = store.current().unwrap().1;
    assert_ne!(via_editor, start, "the editor path changed nothing");
    assert_eq!(
        via_editor,
        headless(&start, script),
        "editor and `{script}` diverge"
    );
}

#[test]
fn create_presets_match_acl() {
    for preset in ["empty", "cube", "camera"] {
        assert_parity(
            lab(),
            |e| vec![e.run_command(&format!("object.{preset}")).unwrap()],
            &format!("create {preset}"),
        );
    }
    // Empty world: cube/camera add the render capability; the first camera becomes active.
    for preset in ["cube", "camera"] {
        assert_parity(
            World::empty("blank"),
            |e| vec![e.run_command(&format!("object.{preset}")).unwrap()],
            &format!("create {preset}"),
        );
    }
}

#[test]
fn light_presets_match_acl() {
    for kind in ["directional", "point", "spot", "area"] {
        // Object menu / palette command.
        assert_parity(
            lab(),
            |e| vec![e.run_command(&format!("object.light_{kind}")).unwrap()],
            &format!("create light {kind}"),
        );
        // Hierarchy "+ Object" menu (calls create_object with the preset name).
        assert_parity(
            lab(),
            |e| {
                vec![e
                    .create_object(&format!("light.{kind}"))
                    .into_iter()
                    .collect()]
            },
            &format!("create light.{kind}"),
        );
    }
    // Empty world: the render capability is added; the scene filter places the light.
    assert_parity(
        World::empty("blank"),
        |e| vec![e.run_command("object.light_spot").unwrap()],
        "create light spot",
    );
    assert_parity(
        lab(),
        |e| {
            e.scene = Some("staging".into());
            vec![e.run_command("object.light_point").unwrap()]
        },
        "create light point scene=staging",
    );
}

#[test]
fn trigger_presets_and_field_edits_match_acl() {
    for shape in ["box", "sphere"] {
        // Object menu / palette command.
        assert_parity(
            lab(),
            |e| vec![e.run_command(&format!("object.trigger_{shape}")).unwrap()],
            &format!("create trigger {shape}"),
        );
        // Hierarchy "+ Object" menu.
        assert_parity(
            lab(),
            |e| {
                vec![e
                    .create_object(&format!("trigger.{shape}"))
                    .into_iter()
                    .collect()]
            },
            &format!("create trigger.{shape}"),
        );
    }
    // Empty world: the trigger capability and the trigger.detect system are added.
    let blank = World::empty("blank");
    assert_parity(
        blank.clone(),
        |e| vec![e.run_command("object.trigger_sphere").unwrap()],
        "create trigger sphere",
    );
    let made = headless(&blank, "create trigger sphere");
    assert_eq!(made.capabilities.get("trigger"), Some(&1));
    assert!(!made.capabilities.contains_key("render"));
    assert!(made.systems.iter().any(|s| s == "trigger.detect"));
    // Inspector form edit of the created zone (only changed leaves, as set_field) equals
    // the ACL `set` of the same fields.
    let start = headless(&lab(), "create trigger box id=gate");
    assert_parity(
        start,
        |e| {
            e.select(Some("gate".into()));
            let entity = e.world.entity("gate").unwrap().clone();
            let world = e.world.clone();
            let draft = e.draft.as_mut().unwrap();
            draft.open_component(&world, &entity, "trigger.zone");
            let form = draft.form.as_mut().unwrap();
            form["half_extents"] = serde_json::json!([2.0, 1.0, 0.5]);
            form["once"] = serde_json::json!(true);
            draft.form_dirty = true;
            let edits = draft.edits().unwrap();
            // Only changed leaves: half_extents/0, half_extents/2 and once.
            assert_eq!(edits.len(), 3);
            vec![vec![e.write(edits, None)]]
        },
        "set gate trigger.zone/half_extents [2.0,1.0,0.5]\nset gate trigger.zone/once true",
    );
}

#[test]
fn path_presets_follow_and_point_edits_match_acl() {
    // Create path: Object menu / palette and the hierarchy "+ Object" menu.
    assert_parity(
        lab(),
        |e| vec![e.run_command("object.path").unwrap()],
        "create path",
    );
    assert_parity(
        lab(),
        |e| vec![e.create_object("path").into_iter().collect()],
        "create path",
    );
    // Empty world: the path capability and the path.move system are added (not render).
    let blank = World::empty("blank");
    assert_parity(
        blank.clone(),
        |e| vec![e.run_command("object.path").unwrap()],
        "create path",
    );
    let made = headless(&blank, "create path");
    assert_eq!(made.capabilities.get("path"), Some(&1));
    assert!(!made.capabilities.contains_key("render"));
    assert!(made.systems.iter().any(|s| s == "path.move"));
    // Follow Path: the selected objects follow the selected path; two start evenly spaced.
    let start = headless(
        &lab(),
        "create path id=road\ncreate cube id=car\ncreate cube id=bus",
    );
    assert_parity(
        start.clone(),
        |e| {
            e.select(Some("car".into()));
            e.extra.insert("bus".into());
            e.extra.insert("road".into());
            vec![e.run_command("object.follow_path").unwrap()]
        },
        "follow entities[id=car,id=bus] road",
    );
    let both = headless(&start, "follow entities[id=car,id=bus] road");
    let fraction =
        |id: &str| both.entity(id).unwrap().components["path.follow"]["start_fraction"].clone();
    assert_eq!((fraction("car"), fraction("bus")), (0.0.into(), 0.5.into()));
    // With no path selected, the world's only path is used.
    assert_parity(
        start.clone(),
        |e| {
            e.select(Some("car".into()));
            vec![e.run_command("object.follow_path").unwrap()]
        },
        "follow car road",
    );
    // Two paths and none selected: a problem, not a write.
    let two = headless(&start, "create path id=other");
    let mut e = Editor::new(two, 1, Some("car".into()));
    assert!(e.run_command("object.follow_path").unwrap().is_empty());
    // Point edits (Path ▸ Add / Remove Point, Inspector buttons, handle drag).
    let road = headless(&lab(), "create path id=road");
    // No point selected on a closed path: split the closing piece, appended at the end.
    assert_parity(
        road.clone(),
        |e| {
            e.select(Some("road".into()));
            vec![e.run_command("path.add_point").unwrap()]
        },
        "path road add",
    );
    // After the selected point 1: split the piece 1 -> 2.
    assert_parity(
        road.clone(),
        |e| {
            e.select(Some("road".into()));
            e.scene_input.path_point = Some(1);
            vec![e.run_command("path.add_point").unwrap()]
        },
        "path road insert 2",
    );
    assert_parity(
        road.clone(),
        |e| {
            e.select(Some("road".into()));
            e.scene_input.path_point = Some(0);
            vec![e.run_command("path.remove_point").unwrap()]
        },
        "path road remove 0",
    );
    // The handle drag commits through edit_path_point (driven in viewport tests).
    assert_parity(
        road.clone(),
        |e| {
            vec![e
                .edit_path_point("road", axiom_core::ops::PointEdit::Move(2, [5.0, 0.0, 4.5]))
                .into_iter()
                .collect()]
        },
        "path road move 2 5,0,4.5",
    );
    // Removing below the minimum (3 points on a closed path) is a problem, not a write.
    let small = headless(&road, "path road remove 0");
    let mut e = Editor::new(small, 1, Some("road".into()));
    assert!(e.run_command("path.remove_point").unwrap().is_empty());
    assert!(e.run_command("object.path_unknown").is_err());
}

#[test]
fn nav_agents_obstacles_and_targets_match_acl() {
    // Create obstacle: Object menu / palette and the hierarchy "+ Object" menu.
    assert_parity(
        lab(),
        |e| vec![e.run_command("object.obstacle").unwrap()],
        "create obstacle",
    );
    assert_parity(
        lab(),
        |e| vec![e.create_object("obstacle").into_iter().collect()],
        "create obstacle",
    );
    // Empty world: the render capability is added (nav.blocker is core).
    let blank = World::empty("blank");
    assert_parity(
        blank.clone(),
        |e| vec![e.run_command("object.obstacle").unwrap()],
        "create obstacle",
    );
    // Add Nav Agent on the selection (selection order); nav capability + nav.steer once.
    let start = headless(
        &lab(),
        "create cube id=bob\ncreate cube id=ann\ncreate empty id=home at=4,0,2",
    );
    assert_parity(
        start.clone(),
        |e| {
            e.select(Some("bob".into()));
            e.extra.insert("ann".into());
            vec![e.run_command("object.nav_agent").unwrap()]
        },
        "nav entities[id=bob,id=ann] agent",
    );
    let agents = headless(&start, "nav entities[id=bob,id=ann] agent");
    assert_eq!(agents.capabilities.get("nav"), Some(&1));
    assert!(agents.systems.iter().any(|s| s == "nav.steer"));
    // Nav Target: Selected Object — the selected agents walk to the one non-agent selected.
    assert_parity(
        agents.clone(),
        |e| {
            e.select(Some("bob".into()));
            e.extra.insert("ann".into());
            e.extra.insert("home".into());
            vec![e.run_command("nav.target_object").unwrap()]
        },
        "nav entities[id=bob,id=ann] target home",
    );
    // The scene-view ground pick lands in set_nav_target (driven in viewport tests).
    assert_parity(
        agents.clone(),
        |e| {
            e.select(Some("ann".into()));
            vec![e
                .set_nav_target(Some(axiom_core::navigation::NavTarget::Point([
                    1.5, 0.0, -2.25,
                ])))
                .into_iter()
                .collect()]
        },
        "nav ann target 1.5,0,-2.25",
    );
    // Nav Target: Clear.
    let targeted = headless(&agents, "nav bob target home");
    assert_parity(
        targeted.clone(),
        |e| {
            e.select(Some("bob".into()));
            vec![e.run_command("nav.clear_target").unwrap()]
        },
        "nav bob target none",
    );
    // Inspector form edit of the agent equals the ACL set of the same field.
    assert_parity(
        targeted.clone(),
        |e| {
            e.select(Some("bob".into()));
            let entity = e.world.entity("bob").unwrap().clone();
            let world = e.world.clone();
            let draft = e.draft.as_mut().unwrap();
            draft.open_component(&world, &entity, "nav.agent");
            let form = draft.form.as_mut().unwrap();
            form["speed"] = serde_json::json!(2.5);
            draft.form_dirty = true;
            let edits = draft.edits().unwrap();
            vec![vec![e.write(edits, None)]]
        },
        "set bob nav.agent/speed 2.5",
    );
    // No target object, or two: a problem, not a write. No agent selected: blocked.
    let mut e = Editor::new(agents.clone(), 1, Some("bob".into()));
    assert!(e.run_command("nav.target_object").unwrap().is_empty());
    e.extra.insert("home".into());
    e.extra.insert("stage/floor".into());
    assert!(e.run_command("nav.target_object").unwrap().is_empty());
    let mut e = Editor::new(agents, 1, Some("home".into()));
    assert!(e.run_command("nav.clear_target").is_err());
    assert!(e.run_command("nav.target_point").is_err());
}
#[test]
fn make_interactable_and_field_edits_match_acl() {
    // Object ▸ Make Interactable on the selection (selection order) = ACL interact SEL.
    let start = headless(&lab(), "create cube id=npc\ncreate cube id=door at=3,0,0");
    assert_parity(
        start.clone(),
        |e| {
            e.select(Some("door".into()));
            e.extra.insert("npc".into());
            vec![e.run_command("object.interactable").unwrap()]
        },
        "interact entities[id=door,id=npc]",
    );
    // Empty world: capability, systems, program with the event and the KeyE binding appear.
    let blank = headless(&World::empty("blank"), "create empty id=sign");
    assert_parity(
        blank.clone(),
        |e| {
            e.select(Some("sign".into()));
            vec![e.run_command("object.interactable").unwrap()]
        },
        "interact sign",
    );
    let made = headless(&blank, "interact sign");
    for system in ["interact.focus", "behavior.execute"] {
        assert!(made.systems.iter().any(|s| s == system), "{system}");
    }
    assert_eq!(
        made.resources["input.bindings"]["buttons"]["interact"],
        "KeyE"
    );
    // Inspector form edit of the created target (changed leaves only) = ACL set.
    let target = headless(&start, "interact npc");
    assert_parity(
        target,
        |e| {
            e.select(Some("npc".into()));
            let entity = e.world.entity("npc").unwrap().clone();
            let world = e.world.clone();
            let draft = e.draft.as_mut().unwrap();
            draft.open_component(&world, &entity, "interact.target");
            let form = draft.form.as_mut().unwrap();
            form["range"] = serde_json::json!(3.0);
            form["prompt"] = serde_json::json!("和露米聊聊");
            form["priority"] = serde_json::json!(2);
            draft.form_dirty = true;
            let edits = draft.edits().unwrap();
            assert_eq!(edits.len(), 3);
            vec![vec![e.write(edits, None)]]
        },
        "set npc interact.target/range 3.0\nset npc interact.target/prompt \"和露米聊聊\"\nset npc interact.target/priority 2",
    );
    // Nothing selected: the command is unavailable.
    let mut e = Editor::new(start, 1, None);
    assert!(e.run_command("object.interactable").is_err());
}
#[test]
fn audio_sources_listeners_and_clips_match_acl() {
    // Object ▸ Add Audio Source on the selection (selection order) = ACL audio SEL source; the
    // lab has no library, so clip `tone` is created in the same revision.
    let start = headless(
        &lab(),
        "create cube id=car\ncreate cube id=fountain at=3,0,0",
    );
    assert_parity(
        start.clone(),
        |e| {
            e.select(Some("fountain".into()));
            e.extra.insert("car".into());
            vec![e.run_command("object.audio_source").unwrap()]
        },
        "audio entities[id=fountain,id=car] source",
    );
    // Empty world: capability, system and library appear.
    let blank = headless(&World::empty("blank"), "create empty id=speaker");
    assert_parity(
        blank,
        |e| {
            e.select(Some("speaker".into()));
            vec![e.run_command("object.audio_source").unwrap()]
        },
        "audio speaker source",
    );
    // Object ▸ Make Audio Listener (primary selection) = ACL audio ID listener.
    assert_parity(
        start.clone(),
        |e| {
            e.select(Some("car".into()));
            vec![e.run_command("object.audio_listener").unwrap()]
        },
        "audio car listener",
    );
    // Inspector ▸ Audio source ▸ New clip (twice: engine, engine2), then the clip dropdown.
    let sourced = headless(&start, "audio car source");
    assert_parity(
        sourced.clone(),
        |e| {
            e.select(Some("car".into()));
            let mut dialog =
                super::options::OptionsDialog::for_command(e, "audio.new_clip").unwrap();
            dialog.set("Preset", "engine");
            let write = dialog.run(e).unwrap();
            assert_eq!(dialog.acl(e), "audio clip engine engine");
            vec![write.into_iter().collect()]
        },
        "audio clip engine engine",
    );
    // New clip… with a file = ACL audio clip ID file=PATH (the dialog shows that line).
    assert_parity(
        sourced.clone(),
        |e| {
            e.select(Some("car".into()));
            let mut dialog =
                super::options::OptionsDialog::for_command(e, "audio.new_clip").unwrap();
            dialog.set("Clip ID", "music");
            dialog.set(
                "File (.wav / .ogg, instead of the preset)",
                "sounds/theme song.ogg",
            );
            assert_eq!(
                dialog.acl(e),
                r#"audio clip music file="sounds/theme song.ogg""#
            );
            vec![dialog.run(e).unwrap().into_iter().collect()]
        },
        r#"audio clip music file="sounds/theme song.ogg""#,
    );
    assert_parity(
        sourced.clone(),
        |e| {
            e.select(Some("car".into()));
            let mut dialog =
                super::options::OptionsDialog::for_command(e, "audio.new_clip").unwrap();
            dialog.set("Clip ID", "music");
            dialog.set("File (.wav / .ogg, instead of the preset)", "bgm.ogg");
            dialog.set("File quality (stream = music)", "stream");
            assert_eq!(
                dialog.acl(e),
                "audio clip music file=bgm.ogg quality=stream"
            );
            vec![dialog.run(e).unwrap().into_iter().collect()]
        },
        "audio clip music file=bgm.ogg quality=stream",
    );
    let engined = headless(&sourced, "audio clip engine engine");
    assert_parity(
        engined.clone(),
        |e| {
            e.select(Some("car".into()));
            let mut dialog =
                super::options::OptionsDialog::for_command(e, "audio.new_clip").unwrap();
            dialog.set("Preset", "engine");
            vec![dialog.run(e).unwrap().into_iter().collect()]
        },
        "audio clip engine2 engine",
    );
    assert_parity(
        engined.clone(),
        |e| {
            e.select(Some("car".into()));
            let (clips, current) = e.audio_clips("car").unwrap();
            assert_eq!(
                (clips, current.as_str()),
                (vec!["engine".to_owned(), "tone".to_owned()], "tone")
            );
            vec![e.set_audio_clip("engine").into_iter().collect()]
        },
        "set car audio.source/clip \"engine\"",
    );
    // Inspector form edit of the source fields (changed leaves only) = ACL set.
    assert_parity(
        engined,
        |e| {
            e.select(Some("car".into()));
            let entity = e.world.entity("car").unwrap().clone();
            let world = e.world.clone();
            let draft = e.draft.as_mut().unwrap();
            draft.open_component(&world, &entity, "audio.source");
            let form = draft.form.as_mut().unwrap();
            form["loop"] = serde_json::json!(true);
            form["max_distance"] = serde_json::json!(45.0);
            form["rolloff"] = serde_json::json!("linear");
            draft.form_dirty = true;
            let edits = draft.edits().unwrap();
            assert_eq!(edits.len(), 3);
            vec![vec![e.write(edits, None)]]
        },
        "set car audio.source/loop true\nset car audio.source/max_distance 45.0\nset car audio.source/rolloff \"linear\"",
    );
    // A missing clip is a problem, not a write; nothing selected = unavailable.
    let mut e = Editor::new(sourced.clone(), 1, None);
    e.select(Some("car".into()));
    assert!(e.set_audio_clip("nope").is_none());
    let mut e = Editor::new(start, 1, None);
    assert!(e.run_command("object.audio_source").is_err());
    assert!(e.run_command("object.audio_listener").is_err());
}

#[test]
fn tween_clips_keys_and_options_match_acl() {
    // Object ▸ Add Tween Clip on the selection = ACL tween SEL clip NAME (default name clip).
    let start = headless(&lab(), "create cube id=door at=3,0,0\ncreate cube id=npc");
    assert_parity(
        start.clone(),
        |e| {
            e.select(Some("door".into()));
            e.extra.insert("npc".into());
            vec![e.run_command("object.tween_clip").unwrap()]
        },
        "tween entities[id=door,id=npc] clip clip",
    );
    // A second clip gets the next free name; the empty world gains capability and system.
    let one = headless(&start, "tween door clip clip");
    assert_parity(
        one.clone(),
        |e| {
            e.select(Some("door".into()));
            vec![e.run_command("object.tween_clip").unwrap()]
        },
        "tween door clip clip2",
    );
    let blank = headless(&World::empty("blank"), "create empty id=sign");
    assert_parity(
        blank,
        |e| {
            e.select(Some("sign".into()));
            vec![e.run_command("object.tween_clip").unwrap()]
        },
        "tween sign clip clip",
    );
    // Timeline ▸ Record key at the playhead (track 0) after moving the door = ACL key add T.
    let moved = headless(&one, "set door core.transform/position [4,1,0]");
    assert_parity(
        moved.clone(),
        |e| {
            e.select(Some("door".into()));
            e.tween_ui.time = 0.5;
            vec![e.run_command("tween.record_key").unwrap()]
        },
        "tween door key clip 0 add 0.5",
    );
    let recorded = headless(&moved, "tween door key clip 0 add 0.5");
    assert_eq!(
        recorded.entity("door").unwrap().components["tween.clips"]["clips"]["clip"]["tracks"][0]
            ["keys"][1]["v"],
        serde_json::json!([4.0, 1.0, 0.0])
    );
    // Key drag (the timeline calls move_tween_key on release) and Delete key.
    assert_parity(
        recorded.clone(),
        |e| {
            e.select(Some("door".into()));
            vec![e.move_tween_key("clip", 0, 1, 0.75).into_iter().collect()]
        },
        "tween door key clip 0 move 1 0.75",
    );
    assert_parity(
        recorded.clone(),
        |e| {
            e.select(Some("door".into()));
            e.tween_ui.key = Some(1);
            vec![e.run_command("tween.remove_key").unwrap()]
        },
        "tween door key clip 0 remove 1",
    );
    // Mode / autoplay controls, Add track, Remove clip.
    for (options, script) in [
        (
            axiom_core::ops::TweenClipOptions {
                mode: Some(axiom_core::tween::TweenMode::Loop),
                ..Default::default()
            },
            "tween door clip clip set mode=loop",
        ),
        (
            axiom_core::ops::TweenClipOptions {
                autoplay: Some(true),
                ..Default::default()
            },
            "tween door clip clip set autoplay=on",
        ),
    ] {
        assert_parity(
            recorded.clone(),
            |e| {
                e.select(Some("door".into()));
                vec![e.set_tween_options("clip", &options).into_iter().collect()]
            },
            script,
        );
    }
    assert_parity(
        recorded.clone(),
        |e| {
            e.select(Some("door".into()));
            vec![e
                .add_tween_track("clip", "core.transform/scale")
                .into_iter()
                .collect()]
        },
        "tween door track clip add core.transform/scale",
    );
    assert_parity(
        recorded.clone(),
        |e| {
            e.select(Some("door".into()));
            vec![e.remove_tween_clip("clip").into_iter().collect()]
        },
        "tween door clip clip remove",
    );
    // Unavailable: nothing selected, no clips, no key selected.
    let mut e = Editor::new(recorded.clone(), 1, None);
    assert!(e.run_command("object.tween_clip").is_err());
    assert!(e.run_command("tween.record_key").is_err());
    e.select(Some("npc".into()));
    assert!(e.run_command("tween.record_key").is_err());
    e.select(Some("door".into()));
    assert!(e.run_command("tween.remove_key").is_err());
    assert!(e.run_command("tween.record_key").is_ok());
}

#[test]
fn tween_scrub_previews_without_writing_or_moving_the_simulation() {
    let world = headless(
        &lab(),
        "create cube id=door at=3,0,0\ntween door clip open property=core.transform/yaw\ntween door key open 0 add 1 90",
    );
    let mut runtime =
        crate::world::WorldRuntime::new(world.clone(), 1, crate::installed_registry()).unwrap();
    let mut e = Editor::new(world, 1, Some("door".into()));
    let slot = runtime.state.compiled.indices["door"];
    let yaw_of = |frame: &crate::presentation::RenderFrame| {
        frame
            .instances
            .iter()
            .map(|i| glam::Mat4::from_cols_array_2d(&i.model))
            .find(|m| (m.w_axis.x - 3.0).abs() < 1e-4)
            .map(|m| {
                let (_, q, _) = m.to_scale_rotation_translation();
                axiom_core::tween::yaw_degrees(q)
            })
            .unwrap()
    };
    let screen =
        ui_shell::Rect::from_min_size(ui_shell::pos2(0.0, 0.0), ui_shell::vec2(1280.0, 760.0));
    assert!(yaw_of(&e.render_frame(&mut runtime, screen)).abs() < 1e-3);
    e.tween_ui.time = 0.5;
    e.tween_ui.preview = true;
    let frame = e.render_frame(&mut runtime, screen);
    assert!((yaw_of(&frame) - 45.0).abs() < 1e-2, "{}", yaw_of(&frame));
    // The simulation keeps the authored pose and nothing was written.
    let q = glam::Quat::from_array(runtime.state.transforms[slot].as_ref().unwrap().rotation);
    assert!(axiom_core::tween::yaw_degrees(q).abs() < 1e-3);
    assert_eq!(e.rev, 1);
}

#[test]
fn remove_component_matches_acl() {
    let start = headless(&lab(), "create trigger box id=gate");
    assert_parity(
        start.clone(),
        |e| {
            vec![e
                .remove_component("gate", "trigger.zone")
                .into_iter()
                .collect()]
        },
        "remove gate trigger.zone",
    );
    // A component the entity does not author is a problem, not a write.
    let mut e = Editor::new(start, 1, None);
    assert!(e.remove_component("gate", "render.mesh").is_none());
}

#[test]
fn repeated_creates_and_scene_filter_match_acl() {
    // Two commits in the editor vs. two statements in one ACL revision: same IDs.
    let mut editor = Editor::new(lab(), 1, None);
    let mut store = store(&lab());
    for _ in 0..2 {
        let actions = editor.run_command("object.cube").unwrap();
        commit(&mut editor, &mut store, actions);
    }
    let world = store.current().unwrap().1;
    assert!(world.entity("cube/2").is_some());
    assert_eq!(world, headless(&lab(), "create cube\ncreate cube"));
    // The hierarchy scene filter places new objects in that scene.
    assert_parity(
        lab(),
        |e| {
            e.scene = Some("staging".into());
            vec![e.run_command("object.camera").unwrap()]
        },
        "create camera scene=staging",
    );
}

#[test]
fn instantiate_prefab_matches_acl() {
    assert_parity(
        lab(),
        |e| {
            vec![e
                .place_asset(AssetKind::Prefab, "cargo-crate", None)
                .into_iter()
                .collect()]
        },
        "instantiate cargo-crate",
    );
    assert_parity(
        lab(),
        |e| {
            e.scene = Some("staging".into());
            vec![e
                .place_asset(AssetKind::Prefab, "cargo-crate", None)
                .into_iter()
                .collect()]
        },
        "instantiate cargo-crate scene=staging",
    );
}

#[test]
fn create_group_matches_acl() {
    assert_parity(
        lab(),
        |e| {
            e.select(Some("stage/crate".into()));
            e.extra.insert("stage/beacon".into());
            vec![e.run_command("object.group").unwrap()]
        },
        "group entities[id=stage/crate,id=stage/beacon]",
    );
    // The new group is selected; a listed child stays under its listed parent.
    let mut editor = Editor::new(lab(), 1, None);
    let mut store = store(&lab());
    editor.select(Some("stage/rack".into()));
    editor.extra.insert("stage/rack/cargo".into());
    let actions = editor.run_command("object.group").unwrap();
    assert!(matches!(
        actions.as_slice(),
        [Action::Write { select: Some(id), .. }] if id == "group"
    ));
    commit(&mut editor, &mut store, actions);
    assert_eq!(
        store.current().unwrap().1,
        headless(&lab(), "group entities[id=stage/rack,id=stage/rack/cargo]")
    );
    assert!(Editor::new(lab(), 1, None)
        .run_command("object.group")
        .is_err());
}

#[test]
fn duplicate_and_paste_match_acl() {
    let select = |e: &mut Editor| {
        e.select(Some("stage/crate".into()));
        e.extra.insert("stage/beacon".into());
    };
    assert_parity(
        lab(),
        |e| {
            select(e);
            vec![e.run_command("edit.duplicate").unwrap()]
        },
        "duplicate entities[id=stage/crate,id=stage/beacon]",
    );
    // Duplicating twice yields /copy then /copy/2 on both sides.
    let mut editor = Editor::new(lab(), 1, None);
    let mut store = store(&lab());
    for _ in 0..2 {
        select(&mut editor);
        let actions = editor.run_command("edit.duplicate").unwrap();
        commit(&mut editor, &mut store, actions);
    }
    let world = store.current().unwrap().1;
    assert!(world.entity("stage/crate/copy/2").is_some());
    // Each copy sits right after its source in the authored (sibling) order; a second
    // duplicate lands between the source and the first copy.
    let order: Vec<&str> = world.entities.iter().map(|e| e.id.as_str()).collect();
    let at = |id: &str| order.iter().position(|e| *e == id).unwrap();
    assert_eq!(at("stage/crate/copy/2"), at("stage/crate") + 1);
    assert_eq!(at("stage/crate/copy"), at("stage/crate") + 2);
    assert_eq!(at("stage/beacon/copy/2"), at("stage/beacon") + 1);
    assert_eq!(
        world,
        headless(
            &lab(),
            "duplicate entities[id=stage/crate,id=stage/beacon]\nduplicate entities[id=stage/crate,id=stage/beacon]"
        )
    );
    // Paste duplicates the clipboard IDs that still exist.
    assert_parity(
        lab(),
        |e| {
            e.clipboard = vec!["stage/rack".into(), "gone".into()];
            vec![e.run_command("edit.paste").unwrap()]
        },
        "duplicate stage/rack",
    );
    // A child keeps its parent: stage/rack/cargo/copy is parented to stage/rack.
    assert_parity(
        lab(),
        |e| {
            e.select(Some("stage/rack/cargo".into()));
            vec![e.run_command("edit.duplicate").unwrap()]
        },
        "duplicate stage/rack/cargo",
    );
}

#[test]
fn delete_matches_acl() {
    assert_parity(
        lab(),
        |e| {
            e.select(Some("stage/rack".into()));
            e.extra.insert("stage/camera".into());
            vec![e.run_command("edit.delete").unwrap()]
        },
        "delete entities[id=stage/rack,id=stage/camera]",
    );
}

#[test]
fn reparent_drag_matches_acl() {
    assert_parity(
        lab(),
        |e| {
            vec![e
                .reparent_drop("stage/crate", Some("stage/rack"))
                .into_iter()
                .collect()]
        },
        "reparent stage/crate stage/rack",
    );
    assert_parity(
        lab(),
        |e| {
            vec![e
                .reparent_drop("stage/rack/cargo", None)
                .into_iter()
                .collect()]
        },
        "reparent stage/rack/cargo root",
    );
}

#[test]
fn scene_operations_match_acl() {
    assert_parity(
        lab(),
        |e| vec![e.scene_create("arena").into_iter().collect()],
        "scene create arena",
    );
    assert_parity(
        lab(),
        |e| vec![e.scene_set_active("staging", true).into_iter().collect()],
        "scene activate staging on",
    );
    assert_parity(
        lab(),
        |e| {
            vec![e
                .scene_set_active("assembly-yard", false)
                .into_iter()
                .collect()]
        },
        "scene activate assembly-yard off",
    );
    assert_parity(
        lab(),
        |e| vec![e.scene_delete("assembly-yard").into_iter().collect()],
        "scene delete assembly-yard",
    );
}

#[test]
fn failed_ops_become_problems_not_writes() {
    let mut editor = Editor::new(lab(), 1, None);
    assert!(editor.scene_create("staging").is_none());
    assert_eq!(editor.problems[0]["code"], "id_taken");
    assert!(editor
        .place_asset(AssetKind::Prefab, "missing", None)
        .is_none());
    assert_eq!(editor.problems[0]["code"], "not_found");
}

#[test]
fn rename_matches_acl() {
    assert_parity(
        lab(),
        |e| {
            vec![e
                .rename_entity("stage/crate", "  信號 箱 ")
                .into_iter()
                .collect()]
        },
        "rename stage/crate \"信號 箱\"",
    );
    // An empty label clears it (the row then shows the ID).
    assert_parity(
        lab(),
        |e| vec![e.rename_entity("stage/crate", "").into_iter().collect()],
        "rename stage/crate \"\"",
    );
}

#[test]
fn create_child_matches_acl() {
    for preset in ["empty", "cube", "camera"] {
        assert_parity(
            lab(),
            |e| {
                e.select(Some("stage/rack".into()));
                vec![e.run_command(&format!("object.child_{preset}")).unwrap()]
            },
            &format!("create {preset} parent=stage/rack"),
        );
    }
}

#[test]
fn create_prefab_from_selection_matches_acl() {
    // A plain entity, and a prefab instance (its resolved components go into the new prefab).
    for id in ["stage/beacon", "stage/crate"] {
        assert_parity(
            lab(),
            |e| {
                e.select(Some(id.into()));
                vec![e.run_command("object.create_prefab").unwrap()]
            },
            &format!("prefab create from {id}"),
        );
    }
}

#[test]
fn hierarchy_reorder_drop_matches_acl() {
    assert_parity(
        lab(),
        |e| {
            vec![e
                .reorder_drop("stage/camera", "stage/floor", false)
                .into_iter()
                .collect()]
        },
        "move stage/camera before stage/floor",
    );
    assert_parity(
        lab(),
        |e| {
            vec![e
                .reorder_drop("stage/floor", "stage/beacon", true)
                .into_iter()
                .collect()]
        },
        "move stage/floor after stage/beacon",
    );
    // Dropping beside a row with another parent reparents (keeping the world pose) first.
    assert_parity(
        lab(),
        |e| {
            vec![e
                .reorder_drop("stage/crate", "stage/rack/cargo", false)
                .into_iter()
                .collect()]
        },
        "reparent stage/crate stage/rack\nmove stage/crate before stage/rack/cargo",
    );
}

#[test]
fn drop_to_ground_matches_acl() {
    assert_parity(
        lab(),
        |e| {
            e.select(Some("stage/crate".into()));
            e.extra.insert("stage/rack/cargo".into());
            vec![e.run_command("object.drop_to_ground").unwrap()]
        },
        "ground entities[id=stage/crate,id=stage/rack/cargo]",
    );
    // Once grounded, the command writes nothing on either side.
    let grounded = headless(&lab(), "ground stage/crate");
    let mut editor = Editor::new(grounded.clone(), 2, Some("stage/crate".into()));
    assert!(editor
        .run_command("object.drop_to_ground")
        .unwrap()
        .is_empty());
    assert!(editor.status.contains("Already on the ground"));
    let mut s = store(&grounded);
    let out = s
        .execute(Request::Acl {
            text: "ground stage/crate".into(),
            preview: false,
            expected_rev: None,
            propose: false,
        })
        .unwrap();
    assert!(out["text"].as_str().unwrap().starts_with("unchanged"));
    // The crate (authored at y=0.63, floating) moved down onto the floor.
    let crate_y = grounded.entity("stage/crate").unwrap().components["core.transform"]["position"]
        [1]
    .as_f64()
    .unwrap();
    assert!(crate_y < 0.63, "{crate_y}");
}

#[test]
fn view_commands_never_write() {
    let mut editor = Editor::new(lab(), 1, Some("stage/crate".into()));
    for cmd in [
        "view.top",
        "view.front",
        "view.right",
        "view.bottom",
        "view.back",
        "view.left",
        "view.perspective",
        "view.gizmos",
        "view.display_mode",
        "view.screenshot",
        "asset.folder",
        "asset.reload",
        "asset.watch",
        "view.bookmark.save.1",
        "view.bookmark.recall.1",
    ] {
        assert!(editor.run_command(cmd).unwrap().is_empty(), "{cmd}");
    }
    assert_eq!(*editor.world, lab());
}

#[test]
fn view_only_hierarchy_commands_never_write() {
    let mut editor = Editor::new(lab(), 1, Some("stage/rack".into()));
    for cmd in [
        "edit.toggle_hidden",
        "edit.toggle_locked",
        "edit.select_children",
        "edit.rename",
    ] {
        assert!(editor.run_command(cmd).unwrap().is_empty(), "{cmd}");
    }
    assert_eq!(*editor.world, lab());
    assert!(editor.extra.contains("stage/rack/cargo"), "select children");
    let hidden = editor.view_flagged(false);
    assert!(hidden.contains("stage/rack") && hidden.contains("stage/rack/cargo"));
    assert!(editor.prefs.locked["editor-lab"].contains("stage/rack"));
}

#[test]
fn camera_follow_and_main_camera_match_acl() {
    // Object ▸ Camera Follow Selected: the selected camera(s) follow the one selected
    // non-camera object (selection order of the cameras is kept).
    let start = headless(
        &lab(),
        "create camera id=rig\ncreate camera id=rig2\ncreate cube id=hero_box at=0,0.5,-2",
    );
    assert_parity(
        start.clone(),
        |e| {
            e.select(Some("rig".into()));
            e.extra.insert("hero_box".into());
            vec![e.run_command("object.camera_follow").unwrap()]
        },
        "camera rig follow hero_box",
    );
    assert_parity(
        start.clone(),
        |e| {
            e.select(Some("hero_box".into()));
            e.extra.insert("rig2".into());
            e.extra.insert("rig".into());
            vec![e.run_command("object.camera_follow").unwrap()]
        },
        "camera entities[id=rig,id=rig2] follow hero_box",
    );
    let following = headless(&start, "camera rig follow hero_box");
    assert_eq!(following.capabilities.get("camera"), Some(&1));
    assert!(following.systems.iter().any(|s| s == "camera.rig"));
    // Empty world: the camera capability and camera.rig are added once.
    let blank = headless(
        &World::empty("blank"),
        "create camera id=cam\ncreate cube id=box",
    );
    assert_parity(
        blank.clone(),
        |e| {
            e.select(Some("cam".into()));
            e.extra.insert("box".into());
            vec![e.run_command("object.camera_follow").unwrap()]
        },
        "camera cam follow box",
    );
    // Inspector form edit of the follow (nested collision radius too) = ACL set.
    assert_parity(
        following.clone(),
        |e| {
            e.select(Some("rig".into()));
            let entity = e.world.entity("rig").unwrap().clone();
            let world = e.world.clone();
            let draft = e.draft.as_mut().unwrap();
            draft.open_component(&world, &entity, "camera.follow");
            let form = draft.form.as_mut().unwrap();
            form["distance"] = serde_json::json!(7.5);
            form["collision"]["radius"] = serde_json::json!(0.4);
            draft.form_dirty = true;
            let edits = draft.edits().unwrap();
            assert_eq!(edits.len(), 2);
            vec![vec![e.write(edits, None)]]
        },
        "set rig camera.follow/distance 7.5\nset rig camera.follow/collision/radius 0.4",
    );
    // Set as Main Camera on the primary selection = camera main ID.
    assert_parity(
        following.clone(),
        |e| {
            e.select(Some("rig".into()));
            vec![e.run_command("object.main_camera").unwrap()]
        },
        "camera main rig",
    );
    // No target, two targets, or no camera: a problem, not a write.
    let mut e = Editor::new(start.clone(), 1, Some("rig".into()));
    assert!(e.run_command("object.camera_follow").unwrap().is_empty());
    e.extra.insert("hero_box".into());
    e.extra.insert("stage/floor".into());
    assert!(e.run_command("object.camera_follow").unwrap().is_empty());
    let mut e = Editor::new(start.clone(), 1, Some("hero_box".into()));
    e.extra.insert("stage/floor".into());
    assert!(e.run_command("object.camera_follow").unwrap().is_empty());
    let mut e = Editor::new(start, 1, Some("hero_box".into()));
    assert!(e.run_command("object.main_camera").unwrap().is_empty());
}

#[test]
fn game_view_main_camera_matches_acl_and_play_view_commands_never_write() {
    let start = headless(&lab(), "create camera id=cam2 at=3,2,6");
    // Game tab ▸ camera dropdown (view only) + Set as Main Camera = camera main ID.
    assert_parity(
        start.clone(),
        |e| {
            assert!(e
                .run_command_with("game.camera", Some("cam2"))
                .unwrap()
                .is_empty());
            vec![e.run_command("game.main_camera").unwrap()]
        },
        "camera main cam2",
    );
    // With the ID as argument (bridge), no dropdown choice needed.
    assert_parity(
        start.clone(),
        |e| {
            vec![e
                .run_command_with("game.main_camera", Some("cam2"))
                .unwrap()]
        },
        "camera main cam2",
    );
    // Not a camera: a problem, not a write.
    let mut e = Editor::new(start.clone(), 1, None);
    assert!(e
        .run_command_with("game.main_camera", Some("stage/crate"))
        .unwrap()
        .is_empty());
    assert_eq!(e.problem_codes()[0], "not_a_camera");
    // View state only: aspect, camera choice, time scale, maximized, camera preview.
    let mut e = Editor::new(start.clone(), 1, Some("cam2".into()));
    for (cmd, arg) in [
        ("game.aspect", Some("4:3")),
        ("game.camera", Some("cam2")),
        ("game.camera", Some("active")),
        ("play.time_scale", Some("0.5")),
        ("play.maximize", None),
        ("view.camera_preview", None),
        ("window.game", None),
    ] {
        assert!(e.run_command_with(cmd, arg).unwrap().is_empty(), "{cmd}");
    }
    assert_eq!(*e.world, start);
}

#[test]
fn tags_match_acl() {
    // Multi-selection: Object ▸ Edit Tags (editor_view {command, arg}) on both objects.
    assert_parity(
        lab(),
        |e| {
            e.select(Some("stage/crate".into()));
            e.extra.insert("stage/rack".into());
            vec![e
                .run_command_with("object.tag", Some("+player +npc"))
                .unwrap()]
        },
        "tag entities[id=stage/crate,id=stage/rack] +player +npc",
    );
    // Removing keeps the other tags and their order (Inspector chip x = edit_tags remove).
    let tagged = headless(&lab(), "tag stage/crate +a +b +c");
    assert_parity(
        tagged.clone(),
        |e| {
            e.select(Some("stage/crate".into()));
            vec![e.edit_tags(&[], &["b".into()]).into_iter().collect()]
        },
        "tag stage/crate -b",
    );
    assert_eq!(
        headless(&tagged, "tag stage/crate -b +player")
            .entity("stage/crate")
            .unwrap()
            .tags,
        ["a", "c", "player"]
    );
    // Nothing to change: no write in either path.
    let mut e = Editor::new(tagged, 1, Some("stage/crate".into()));
    assert!(e.edit_tags(&["a".into()], &[]).is_none());
}

#[test]
fn camera_blockers_and_their_migration_match_acl() {
    // Object ▸ Blocks Follow Cameras… on (= the Inspector render.mesh checkbox) on two meshes,
    // one with its mesh from the prefab; adds the camera capability once.
    assert_parity(
        lab(),
        |e| {
            e.select(Some("stage/rack".into()));
            e.extra.insert("stage/crate".into());
            vec![e
                .run_command_with("object.camera_blocker", Some("on"))
                .unwrap()]
        },
        "camera entities[id=stage/rack,id=stage/crate] blocker on",
    );
    let blocking = headless(&lab(), "camera stage/rack blocker on");
    assert!(blocking
        .entity("stage/rack")
        .unwrap()
        .components
        .contains_key("camera.blocker"));
    assert_eq!(blocking.capabilities.get("camera"), Some(&1));
    // The checkbox path (component request) and off.
    assert_parity(
        blocking.clone(),
        |e| {
            e.select(Some("stage/rack".into()));
            vec![e.camera_blocker_selection(false).into_iter().collect()]
        },
        "camera stage/rack blocker off",
    );
    // A door that has only a collider.
    assert_parity(
        headless(
            &World::empty("blank"),
            "create empty id=door\nadd door physics.collider",
        ),
        |e| {
            e.select(Some("door".into()));
            vec![e
                .run_command_with("object.camera_blocker", Some("on"))
                .unwrap()]
        },
        "camera door blocker on",
    );
    // Already on: no write in either path; without mesh and collider it is refused.
    let mut e = Editor::new(blocking.clone(), 1, Some("stage/rack".into()));
    assert!(e.camera_blocker_selection(true).is_none());
    let mut e = Editor::new(lab(), 1, Some("stage/camera".into()));
    assert!(e.camera_blocker_selection(true).is_none());
    assert_eq!(e.problem_codes(), ["invalid_value"]);
    // World ▸ Migrate Legacy Camera Blockers: the deprecated tag becomes the component.
    let legacy = headless(
        &lab(),
        "tag entities[id=stage/rack,id=stage/camera] +camera_blocker +keep",
    );
    assert_parity(
        legacy.clone(),
        |e| {
            vec![e
                .run_command_with("world.migrate_camera_blockers", None)
                .unwrap()]
        },
        "migrate camera_blocker",
    );
    let migrated = headless(&legacy, "migrate camera_blocker");
    let rack = migrated.entity("stage/rack").unwrap();
    assert_eq!(rack.tags, ["keep"]);
    assert!(rack.components.contains_key("camera.blocker"));
    // The camera had no mesh: the tag blocked nothing and is only dropped.
    let camera = migrated.entity("stage/camera").unwrap();
    assert_eq!(camera.tags, ["keep"]);
    assert!(!camera.components.contains_key("camera.blocker"));
    // A prefab that already blocks: `on` is a no-op for its instances, `off` must edit the
    // prefab (even when the instance also has its own marker).
    let mut prefab = lab();
    prefab.capabilities.insert("camera".into(), 1);
    prefab
        .prefabs
        .get_mut("cargo-crate")
        .unwrap()
        .components
        .insert("camera.blocker".into(), serde_json::json!({}));
    let crate_id = ["stage/crate".to_owned()];
    assert!(
        axiom_core::ops::set_camera_blocker(&prefab, &crate_id, true)
            .unwrap()
            .is_empty()
    );
    let mut overridden = prefab.clone();
    overridden
        .entity_mut("stage/crate")
        .unwrap()
        .components
        .insert("camera.blocker".into(), serde_json::json!({}));
    for w in [&prefab, &overridden] {
        let e = axiom_core::ops::set_camera_blocker(w, &crate_id, false).unwrap_err();
        assert!(format!("{e:#}").contains("edit the prefab"), "{e:#}");
    }
    // Migration only drops the tag of a mesh-less entity, keeping its other components.
    let mut bare = headless(&lab(), "tag stage/camera +camera_blocker");
    bare.capabilities.insert("camera".into(), 1);
    bare.entity_mut("stage/camera")
        .unwrap()
        .components
        .insert("camera.blocker".into(), serde_json::json!({}));
    let kept = headless(&bare, "migrate camera_blocker");
    let camera = kept.entity("stage/camera").unwrap();
    assert!(camera.tags.is_empty() && camera.components.contains_key("camera.blocker"));
    // Nothing left to migrate: the editor writes nothing.
    let mut e = Editor::new(migrated, 1, None);
    assert!(e
        .run_command_with("world.migrate_camera_blockers", None)
        .unwrap()
        .is_empty());
}

#[test]
fn world_panel_operations_match_acl() {
    let blank = World::empty("blank");
    // World ▸ ID / Title, capabilities, systems (with their capability and `after` systems),
    // resources (default or typed JSON) — the World window calls the same methods.
    for (command, arg, script) in [
        ("world.set_id", "street", "world id street"),
        ("world.set_title", "黃昏街口 / Street", "world title \"黃昏街口 / Street\""),
        ("world.capability_add", "physics", "capability add physics"),
        ("world.system_add", "trigger.detect", "system add trigger.detect"),
        ("world.resource_create", "nav.grid", "resource create nav.grid"),
        ("world.resource_create", "behavior.program", "resource create behavior.program"),
        (
            "world.resource_create",
            "render.environment {\"ambient\":{\"mode\":\"color\",\"color\":[0.2,0.2,0.2],\"intensity\":1}}",
            "resource create render.environment {\"ambient\":{\"mode\":\"color\",\"color\":[0.2,0.2,0.2],\"intensity\":1}}",
        ),
    ] {
        assert_parity(
            blank.clone(),
            |e| vec![e.run_command_with(command, Some(arg)).unwrap()],
            script,
        );
    }
    let program = headless(&blank, "resource create behavior.program");
    assert!(program.systems.iter().any(|s| s == "behavior.execute"));
    assert_eq!(program.capabilities.get("behavior"), Some(&1));

    // Removals.
    let full = headless(
        &blank,
        "capability add physics\nsystem add trigger.detect\nresource create nav.grid",
    );
    for (command, arg, script) in [
        (
            "world.capability_remove",
            "physics",
            "capability remove physics",
        ),
        (
            "world.system_remove",
            "trigger.detect",
            "system remove trigger.detect",
        ),
        (
            "world.resource_remove",
            "nav.grid",
            "resource remove nav.grid",
        ),
    ] {
        assert_parity(
            full.clone(),
            |e| vec![e.run_command_with(command, Some(arg)).unwrap()],
            script,
        );
    }
    // In use: a problem, not a write (and the same structured code headless).
    let mut e = Editor::new(full.clone(), 1, None);
    e.set_component_hints(&crate::installed_registry().authoring);
    assert!(e
        .run_command_with("world.capability_remove", Some("trigger"))
        .is_err());
    assert_eq!(e.problem_codes()[0], "capability_in_use");
    let mut s = store(&full);
    let error = s
        .execute(Request::Acl {
            text: "capability remove trigger".into(),
            preview: false,
            expected_rev: None,
            propose: false,
        })
        .unwrap_err();
    assert_eq!(
        axiom_core::error_response(&error)["diagnostics"][0]["code"],
        "capability_in_use"
    );
}

#[test]
fn add_component_brings_its_capability_and_systems_like_acl() {
    // Inspector ▸ Add component on a world without the trigger capability or system.
    let start = headless(
        &World::empty("blank"),
        "create empty id=gate\ncreate empty id=door",
    );
    assert_parity(
        start.clone(),
        |e| {
            e.select(Some("gate".into()));
            e.extra.insert("door".into());
            vec![e.add_component("trigger.zone").into_iter().collect()]
        },
        "add entities[id=gate,id=door] trigger.zone",
    );
    let made = headless(&start, "add gate trigger.zone");
    assert_eq!(made.capabilities.get("trigger"), Some(&1));
    assert!(made.systems.iter().any(|s| s == "trigger.detect"));
    // A walker, with the system that moves it.
    assert_parity(
        start.clone(),
        |e| {
            e.select(Some("gate".into()));
            vec![e
                .run_command_with("object.add_component", Some("character.controller"))
                .unwrap()]
        },
        "add gate character.controller",
    );
    let made = headless(&start, "add gate character.controller");
    assert_eq!(made.capabilities.get("character"), Some(&1));
    assert!(made.systems.iter().any(|s| s == "character.move"));
    // A way for agents, with the system that uses it.
    assert_parity(
        start.clone(),
        |e| {
            e.select(Some("gate".into()));
            vec![e
                .run_command_with("object.add_component", Some("nav.link"))
                .unwrap()]
        },
        "add gate nav.link",
    );
    let made = headless(&start, "add gate nav.link");
    assert_eq!(made.capabilities.get("nav"), Some(&1));
    assert!(made.systems.iter().any(|s| s == "nav.steer"));
    // A room as one hears it, with the system that plays sounds.
    assert_parity(
        start.clone(),
        |e| {
            e.select(Some("gate".into()));
            vec![e
                .run_command_with("object.add_component", Some("audio.zone"))
                .unwrap()]
        },
        "add gate audio.zone",
    );
    let made = headless(&start, "add gate audio.zone");
    assert_eq!(made.capabilities.get("audio"), Some(&1));
    assert!(made.systems.iter().any(|s| s == "audio.spatial"));
    // physics.collider: capability only; the component then opens in the Inspector form.
    assert_parity(
        start.clone(),
        |e| {
            e.select(Some("gate".into()));
            vec![e
                .run_command_with("object.add_component", Some("physics.collider"))
                .unwrap()]
        },
        "add gate physics.collider",
    );
    let mut e = Editor::new(start.clone(), 1, Some("gate".into()));
    e.set_component_hints(&crate::installed_registry().authoring);
    let mut s = store(&start);
    let added = e.add_component("physics.collider").into_iter().collect();
    commit(&mut e, &mut s, added);
    assert_eq!(e.draft.as_ref().unwrap().component, "physics.collider");
    // No default (camera.follow needs a target): the JSON draft opens; Stage component +
    // Apply writes it with the camera capability and camera.rig, like `add SEL COMP JSON`.
    let cameras = headless(&start, "create camera id=cam");
    assert!(!cameras.capabilities.contains_key("camera"));
    assert_parity(
        cameras,
        |e| {
            e.select(Some("cam".into()));
            assert!(e.add_component("camera.follow").is_none());
            let draft = e.draft.as_mut().unwrap();
            assert!(draft.json_mode && draft.component == "camera.follow");
            draft.json = r#"{"target":"door"}"#.into();
            draft.component_dirty = true;
            let edits = super::inspector_edits(&e.world, &e.registry, draft, &e.extra).unwrap();
            vec![vec![e.write(edits, None)]]
        },
        r#"add cam camera.follow {"target":"door"}"#,
    );
}

#[test]
fn declare_event_and_rotation_match_acl() {
    let start = headless(&lab(), "create trigger box id=gate");
    assert_parity(
        start.clone(),
        |e| {
            vec![e
                .run_command_with("event.declare", Some("door_bump"))
                .unwrap()]
        },
        "event declare door_bump",
    );
    // The commit error names the event; the Problems button declares exactly it.
    let mut s = store(&start);
    let error = s
        .execute(Request::Acl {
            text: "set gate trigger.zone/on_enter \"door_bump\"".into(),
            preview: false,
            expected_rev: None,
            propose: false,
        })
        .unwrap_err();
    let message = format!("{error:#}");
    assert!(message.contains("event declare door_bump"), "{message}");
    assert_eq!(
        axiom_core::ops::undeclared_event(&message),
        Some("door_bump")
    );
    // Inspector Rotation° (Euler degrees) = ACL rotate SEL x,y,z.
    assert_parity(
        lab(),
        |e| {
            e.select(Some("stage/crate".into()));
            let draft = e.draft.as_mut().unwrap();
            draft.angles = [0.0, 90.0, 0.0];
            draft.transform.as_mut().unwrap().rotation = super::viewport::rotation(draft.angles);
            draft.transform_dirty = true;
            let edits = draft.edits().unwrap();
            vec![vec![e.write(edits, None)]]
        },
        "rotate stage/crate 0,90,0",
    );
    // create … rot= = create, then Rotation° in the Inspector.
    let rotated = headless(&lab(), "create cube id=c rot=0,90,0");
    let turned = headless(&lab(), "create cube id=c\nrotate c 0,90,0");
    assert_eq!(rotated, turned);
}

#[test]
fn multi_object_inspector_edits_match_acl() {
    let start = headless(
        &lab(),
        "create cube id=a at=1,0,0\ncreate cube id=b at=5,2,3\ncreate trigger box id=t1\ncreate trigger box id=t2",
    );
    // Position X typed with two cubes selected: X set on both, Y/Z of each kept.
    assert_parity(
        start.clone(),
        |e| {
            e.select(Some("a".into()));
            e.extra.insert("b".into());
            let draft = e.draft.as_mut().unwrap();
            draft.transform.as_mut().unwrap().position[0] = 9.0;
            draft.transform_dirty = true;
            let edits = super::inspector_edits(&e.world, &e.registry, draft, &e.extra).unwrap();
            vec![vec![e.write(edits, None)]]
        },
        "set a core.transform/position [9.0,0.0,0.0]\nset b core.transform/position [9.0,2.0,3.0]",
    );
    // A component form field on two triggers = set entities[id=..] FIELD VALUE.
    assert_parity(
        start,
        |e| {
            e.select(Some("t1".into()));
            e.extra.insert("t2".into());
            let entity = e.world.entity("t1").unwrap().clone();
            let world = e.world.clone();
            let draft = e.draft.as_mut().unwrap();
            draft.open_component(&world, &entity, "trigger.zone");
            draft.form.as_mut().unwrap()["once"] = serde_json::json!(true);
            draft.form_dirty = true;
            let edits = super::inspector_edits(&e.world, &e.registry, draft, &e.extra).unwrap();
            assert_eq!(edits.len(), 2);
            vec![vec![e.write(edits, None)]]
        },
        "set entities[id=t1,id=t2] trigger.zone/once true",
    );
}

#[test]
fn resource_form_edits_match_acl() {
    let start = headless(&World::empty("blank"), "resource create nav.grid");
    assert_parity(
        start,
        |e| {
            e.open_resource("nav.grid");
            let draft = e.resource.as_mut().unwrap();
            assert!(draft.form_mode, "resources open as a schema-guided form");
            draft.form.as_mut().unwrap()["cell_size"] = serde_json::json!(0.5);
            draft.dirty = true;
            let request = draft.request(false).unwrap();
            vec![vec![Action::Write {
                request,
                select: None,
            }]]
        },
        "set resources[id=nav.grid] cell_size 0.5",
    );
}

#[test]
fn declare_event_applies_the_waiting_draft_and_multi_edits_skip_mismatched_fields() {
    // Inspector: on_enter typed as an undeclared event, Apply refused; Problems ▸ Declare
    // event writes the declaration and the draft in one revision (the draft is not lost).
    let start = headless(&lab(), "create trigger box id=gate");
    assert_parity(
        start.clone(),
        |e| {
            e.select(Some("gate".into()));
            let entity = e.world.entity("gate").unwrap().clone();
            let world = e.world.clone();
            let draft = e.draft.as_mut().unwrap();
            draft.open_component(&world, &entity, "trigger.zone");
            draft.form.as_mut().unwrap()["on_enter"] = serde_json::json!("door_bump");
            draft.form_dirty = true;
            vec![e.declare_event("door_bump").into_iter().collect()]
        },
        "event declare door_bump\nset gate trigger.zone/on_enter \"door_bump\"",
    );
    // Multi-object form edit: a box collider's half_extents is not written into a capsule.
    let colliders = headless(
        &lab(),
        "create cube id=a\ncreate cube id=b\nadd a physics.collider\nadd b physics.collider {\"shape\":{\"shape\":\"capsule\",\"half_height\":0.5,\"radius\":0.3}}",
    );
    assert_parity(
        colliders,
        |e| {
            e.select(Some("a".into()));
            e.extra.insert("b".into());
            let entity = e.world.entity("a").unwrap().clone();
            let world = e.world.clone();
            let draft = e.draft.as_mut().unwrap();
            draft.open_component(&world, &entity, "physics.collider");
            draft.form.as_mut().unwrap()["shape"]["half_extents"] =
                serde_json::json!([1.0, 0.5, 0.5]);
            draft.form_dirty = true;
            let edits = super::inspector_edits(&e.world, &e.registry, draft, &e.extra).unwrap();
            vec![vec![e.write(edits, None)]]
        },
        "set a physics.collider/shape/half_extents [1.0,0.5,0.5]",
    );
}

#[test]
fn inspector_arrays_reset_paste_and_play_on_match_acl() {
    use axiom_core::ops::ArrayEdit;
    // Form array buttons on a component = append / insert / reorder / remove.
    let parts = lab().entity("stage/rack").unwrap().components["render.mesh"]["parts"].clone();
    for (edit, script) in [
        (
            ArrayEdit::Append(parts[0].clone()),
            format!("append stage/rack render.mesh/parts {}", parts[0]),
        ),
        (
            ArrayEdit::Insert(0, parts[0].clone()),
            format!("insert stage/rack render.mesh/parts 0 {}", parts[0]),
        ),
        (
            ArrayEdit::Move(0, 1),
            "reorder stage/rack render.mesh/parts 0 1".to_owned(),
        ),
        (
            ArrayEdit::Remove(0),
            "remove stage/rack render.mesh/parts 0".to_owned(),
        ),
    ] {
        assert_parity(
            lab(),
            |e| {
                e.select(Some("stage/rack".into()));
                vec![e
                    .edit_component_array("render.mesh", "/parts", &edit)
                    .into_iter()
                    .collect()]
            },
            &script,
        );
    }
    // Component header: Reset and Copy / Paste values on the other selected light.
    let lights = headless(
        &lab(),
        "create light point id=lamp\ncreate light point id=lamp2\nset lamp render.light/intensity 7",
    );
    assert_parity(
        lights.clone(),
        |e| {
            e.select(Some("lamp".into()));
            vec![e.reset_component("render.light").into_iter().collect()]
        },
        "reset lamp render.light",
    );
    let copied = lights.entity("lamp").unwrap().components["render.light"].clone();
    assert_parity(
        lights,
        |e| {
            e.select(Some("lamp".into()));
            e.copy_component("render.light");
            e.select(Some("lamp2".into()));
            vec![e.paste_component("render.light").into_iter().collect()]
        },
        &format!("set lamp2 /components/render.light {copied}"),
    );
    // Timeline ▸ Play on: bind = `tween .. set play_on=E`; ✕ = remove the binding.
    let door = headless(&lab(), "create cube id=door\ntween door clip open");
    assert_parity(
        door.clone(),
        |e| {
            e.select(Some("door".into()));
            let options = axiom_core::ops::TweenClipOptions {
                play_on: Some("go".into()),
                ..Default::default()
            };
            vec![e.set_tween_options("open", &options).into_iter().collect()]
        },
        "tween door clip open set play_on=go",
    );
    let bound = headless(&door, "tween door clip open set play_on=go");
    assert_parity(
        bound,
        |e| {
            e.select(Some("door".into()));
            let plays = super::timeline::play_ons(&e.world, "door", "open");
            assert_eq!(plays.len(), 1);
            vec![e
                .edit_resource_array(
                    "runtime.bindings",
                    "/events",
                    &ArrayEdit::Remove(plays[0].binding),
                )
                .into_iter()
                .collect()]
        },
        "remove resources[id=runtime.bindings] events 0",
    );
}

/// UI Editor (`ui_editor.rs`): canvas drag / Region, Style, button Command, element fields and
/// effects, through the editor methods the widgets call and the `ui.*` registry commands.
#[test]
fn ui_editor_edits_match_acl() {
    use axiom_core::gameplay::{Region, RuntimeCommand, TextStyle, UiEffect, UiEffectKind};
    let town = || {
        with_regions(authored(
            axiom_core::ContentPackage::load(
                concat!(env!("CARGO_MANIFEST_DIR"), "/../../content/axiom-town"),
                &crate::installed_registry().authoring,
            )
            .unwrap()
            .world,
        ))
    };
    assert_parity(
        town(),
        |e| {
            vec![e
                .ui_place("affection", Some(Region::TopRight))
                .into_iter()
                .collect()]
        },
        "ui place affection top_right",
    );
    assert_parity(
        town(),
        |e| vec![e.ui_place("quest", None).into_iter().collect()],
        "ui place quest none",
    );
    assert_parity(
        town(),
        |e| {
            vec![e
                .ui_style("affection", Some(TextStyle::Value))
                .into_iter()
                .collect()]
        },
        "ui style affection value",
    );
    assert_parity(
        town(),
        |e| {
            let bow = RuntimeCommand::Emit {
                event: "emote_bow".into(),
                fields: Default::default(),
            };
            vec![e
                .ui_button_command("emote_wave", &bow)
                .into_iter()
                .collect()]
        },
        "ui button emote_wave emit emote_bow",
    );
    assert_parity(
        town(),
        |e| {
            let fields = [("/binding/id".to_owned(), serde_json::json!("town"))];
            vec![e.ui_widget_fields("title", &fields).into_iter().collect()]
        },
        r#"set widgets[id=title] /binding/id "town""#,
    );
    // Effects: add (+ the ui.effects system), edit, remove; widget method and command.
    assert_parity(
        town(),
        |e| {
            let effect = UiEffect::new("affection.fade_in", "affection", UiEffectKind::FadeIn);
            vec![e.ui_add_effect(&effect).into_iter().collect()]
        },
        "ui effect add affection.fade_in affection fade_in",
    );
    let faded = headless(&town(), "ui effect add affection.fade_in affection fade_in");
    assert!(faded.systems.iter().any(|s| s == "ui.effects"));
    assert_parity(
        faded.clone(),
        |e| {
            let mut effect = UiEffect::new("affection.fade_in", "affection", UiEffectKind::FadeIn);
            effect.ticks = Some(48);
            vec![e.ui_set_effect(&effect).into_iter().collect()]
        },
        "ui effect set affection.fade_in ticks=48",
    );
    assert_parity(
        faded.clone(),
        |e| {
            vec![e
                .ui_remove_effect("affection.fade_in")
                .into_iter()
                .collect()]
        },
        "ui effect remove affection.fade_in",
    );
    for (command, arg, script) in [
        (
            "ui.place",
            "affection top_right",
            "ui place affection top_right",
        ),
        ("ui.style", "coins value", "ui style coins value"),
        (
            "ui.button",
            "emote_bow locale en",
            "ui button emote_bow locale en",
        ),
        (
            "ui.effect_add",
            "roll affection number_roll ticks=90 ease=linear",
            "ui effect add roll affection number_roll ticks=90 ease=linear",
        ),
    ] {
        assert_parity(
            town(),
            |e| vec![e.run_command_with(command, Some(arg)).unwrap()],
            script,
        );
    }
    assert_parity(
        faded.clone(),
        |e| {
            vec![e
                .run_command_with(
                    "ui.effect_set",
                    Some("affection.fade_in on=event event=thanks"),
                )
                .unwrap()]
        },
        "ui effect set affection.fade_in on=event event=thanks",
    );
    assert_parity(
        faded,
        |e| {
            vec![e
                .run_command_with("ui.effect_remove", Some("affection.fade_in"))
                .unwrap()]
        },
        "ui effect remove affection.fade_in",
    );
    // A refused edit writes nothing and reports the same structured problem.
    let mut e = Editor::new(town(), 1, None);
    e.set_component_hints(&crate::installed_registry().authoring);
    assert!(e.ui_style("emote_wave", Some(TextStyle::Value)).is_none());
    assert!(e.problem_codes().contains(&"invalid_value".to_owned()));
    assert!(e.run_command_with("ui.place", Some("nope top")).is_err());
    assert!(e.problem_codes().contains(&"not_found".to_owned()));
}

#[test]
fn state_machine_commands_and_templates_match_acl() {
    // A world without the fsm capability: FSM Agent with a new machine adds the machine,
    // the capability and fsm.step, like `fsm SEL agent M`.
    let start = headless(&lab(), "create cube id=bot\ncreate cube id=pal");
    assert!(!start.capabilities.contains_key("fsm"));
    assert_parity(
        start.clone(),
        |e| {
            e.select(Some("bot".into()));
            e.extra.insert("pal".into());
            vec![e
                .run_command_with("behavior.fsm_agent", Some("sentry"))
                .unwrap()]
        },
        "fsm entities[id=bot,id=pal] agent sentry",
    );
    let made = headless(&start, "fsm bot agent sentry");
    assert!(made.systems.iter().any(|s| s == "fsm.step"));
    // Templates with their defaults (shortcut / bridge path), on one and on two objects.
    for template in ["patrol", "guard", "dialogue"] {
        assert_parity(
            start.clone(),
            |e| {
                e.select(Some("bot".into()));
                vec![e.run_command(&format!("behavior.{template}")).unwrap()]
            },
            &format!("behavior bot {template}"),
        );
    }
    // A second template of the same kind gets the next free machine ID.
    let patrolled = headless(&start, "behavior bot patrol");
    assert_parity(
        patrolled.clone(),
        |e| {
            e.select(Some("pal".into()));
            vec![e.run_command("behavior.patrol").unwrap()]
        },
        "behavior pal patrol machine=patrol_2",
    );
    // Graph toolbar commands on the open machine.
    assert_parity(
        patrolled.clone(),
        |e| {
            e.run_command_with("graph.open", Some("patrol")).unwrap();
            vec![e.run_command("graph.add_state").unwrap()]
        },
        "fsm patrol state add state",
    );
    assert_parity(
        patrolled.clone(),
        |e| {
            e.run_command_with("graph.open", Some("patrol")).unwrap();
            e.graph.selected = Some(super::graph::Sel::State("pause".into()));
            let initial = e.run_command("graph.set_initial").unwrap();
            vec![initial]
        },
        "fsm patrol initial pause",
    );
    assert_parity(
        patrolled,
        |e| {
            e.run_command_with("graph.open", Some("patrol")).unwrap();
            e.graph.selected = Some(super::graph::Sel::Transition(1));
            vec![e.run_command("graph.delete").unwrap()]
        },
        "fsm patrol transition remove 1",
    );
    // Without an open machine or selection the graph commands explain why.
    let mut e = Editor::new(lab(), 1, None);
    assert_eq!(
        e.command_blocked("graph.add_state"),
        Some("open a state machine in the Graphs tab")
    );
    assert!(e.run_command("behavior.patrol").is_err());
    assert!(e.run_command_with("graph.open", Some("nope")).is_err());
}

#[test]
fn graph_edits_made_in_one_frame_build_on_each_other() {
    // Two whole-resource graph writes before either is shown: the second includes the
    // first (one coalesced batch), like the two-line ACL script.
    let start = headless(&lab(), "create cube id=bot\nbehavior bot patrol");
    assert_parity(
        start,
        |e| {
            e.run_command_with("graph.open", Some("patrol")).unwrap();
            let mut frame = e.run_command("graph.add_state").unwrap();
            e.graph.selected = Some(super::graph::Sel::State("pause".into()));
            frame.extend(e.run_command("graph.set_initial").unwrap());
            assert_eq!(frame.len(), 2);
            vec![super::coalesce(frame)]
        },
        "fsm patrol state add state\nfsm patrol initial pause",
    );
}

fn town() -> World {
    authored(
        serde_json::from_str(include_str!("../../../../content/axiom-town/world.json")).unwrap(),
    )
}

/// Plan S1: the editor command for player setting defaults compiles to the same op as ACL.
#[test]
fn setting_default_command_matches_acl() {
    for (arg, script) in [
        ("audio.master 0.6", "settings default audio.master 0.6"),
        (
            "display.mode borderless",
            "settings default display.mode borderless",
        ),
    ] {
        assert_parity(
            town(),
            |e| {
                vec![e
                    .run_command_with("world.setting_default", Some(arg))
                    .unwrap()]
            },
            script,
        );
    }
    let start = headless(&town(), "settings default audio.sfx 0.5");
    assert_parity(
        start,
        |e| {
            vec![e
                .run_command_with("world.setting_default", Some("audio.sfx none"))
                .unwrap()]
        },
        "settings default audio.sfx none",
    );
}

/// Axiom Town with its status HUD in the legacy top-left / top regions (its layout before
/// plan M8 moved it into panels), for the tests of the region features.
fn with_regions(mut world: World) -> World {
    let doc = world.resources.get_mut("ui.document").unwrap();
    doc["panels"].as_array_mut().unwrap().retain(|p| {
        !matches!(
            p["id"].as_str(),
            Some("tracker" | "coins_row" | "prompt_bar")
        )
    });
    doc["regions"] = serde_json::json!({"title": "top_left", "quest": "top_left",
        "prompt": "top", "coins_label": "top_left", "coins": "top_left", "affection": "top_left"});
    world
}

/// Axiom Town as its UI compiles: the template uses (plan M5, the emote buttons) expanded into
/// authored widgets, so these tests can edit those buttons as ordinary widgets.
fn authored(mut world: World) -> World {
    let doc: axiom_core::gameplay::UiDocument =
        serde_json::from_value(world.resources["ui.document"].clone()).unwrap();
    let doc = axiom_core::ui_template::expand(&doc).unwrap();
    world
        .resources
        .insert("ui.document".into(), serde_json::to_value(doc).unwrap());
    world
}

#[test]
fn asset_place_matches_acl() {
    // Model: an object with core.transform + animation.player, at the drop point.
    assert_parity(
        town(),
        |e| {
            vec![e
                .place_asset(AssetKind::Model, "axiom-short", Some([1.25, 0.0, -3.5]))
                .into_iter()
                .collect()]
        },
        "asset place model:axiom-short at=1.25,0,-3.5",
    );
    // Bridge command form, default position, scene filter of the Hierarchy.
    assert_parity(
        lab(),
        |e| {
            e.scene = Some("staging".into());
            vec![e
                .run_command_with("asset.place", Some("prefab:cargo-crate 2,0,1"))
                .unwrap()]
        },
        "asset place prefab:cargo-crate at=2,0,1 scene=staging",
    );
    // Material: a cube with render.material (the world gets render + shader on creation).
    let glass = headless(&lab(), "asset create material glass shader=toon");
    assert_parity(
        glass,
        |e| {
            vec![e
                .place_asset(AssetKind::Material, "glass", Some([0.0, 0.0, 0.0]))
                .into_iter()
                .collect()]
        },
        "asset place material:glass at=0,0,0",
    );
}

#[test]
fn asset_create_commands_match_acl() {
    // Without the dialog (bridge / palette shortcut) the commands run with their defaults.
    for (command, script) in [
        ("asset.new_material", "asset create material material"),
        ("asset.new_prefab", "asset create prefab prefab"),
        ("asset.new_ui_document", "asset create ui"),
        ("asset.new_input_map", "asset create input"),
    ] {
        assert_parity(lab(), |e| vec![e.run_command(command).unwrap()], script);
    }
    assert_parity(
        town(),
        |e| vec![e.run_command("asset.new_machine").unwrap()],
        "asset create machine machine",
    );
    // Prefab from an object = `prefab create PID from ID`.
    assert_parity(
        lab(),
        |e| {
            vec![e
                .create_asset(&axiom_core::ops::NewAsset::Prefab {
                    id: "crate-kit".into(),
                    from: Some("stage/crate".into()),
                })
                .into_iter()
                .collect()]
        },
        "prefab create crate-kit from stage/crate",
    );
}

#[test]
fn asset_rename_matches_acl() {
    for (arg, script) in [
        (
            "model:axiom-short hero-model",
            "asset rename model:axiom-short hero-model",
        ),
        (
            "machine:stroller wanderer",
            "asset rename machine:stroller wanderer",
        ),
        (
            "prefab:bench park/bench",
            "asset rename prefab:bench park/bench",
        ),
    ] {
        assert_parity(
            town(),
            |e| vec![e.run_command_with("asset.rename", Some(arg)).unwrap()],
            script,
        );
    }
}

fn package(name: &str) -> World {
    axiom_core::ContentPackage::load(
        format!("{}/../../content/{name}", env!("CARGO_MANIFEST_DIR")),
        &crate::installed_registry().authoring,
    )
    .unwrap()
    .world
}

/// Tuning editors (Input Map, Localization, Animation, VFX tabs, material shader source):
/// the method each widget calls and the `*.edit` registry command, against the ACL verb.
#[test]
fn tuning_editor_edits_match_acl() {
    use axiom_core::ops::{AbilityEventEdit, InputEdit, LocEdit, VfxEdit};
    assert_parity(
        town(),
        |e| {
            let edit = InputEdit::Button {
                action: "attack".into(),
                key: "KeyF".into(),
            };
            vec![e.input_edit(&edit).into_iter().collect()]
        },
        "input button attack KeyF",
    );
    assert_parity(
        town(),
        |e| {
            vec![e
                .run_command_with("input.edit", Some("axis orbit KeyQ KeyE"))
                .unwrap()]
        },
        "input axis orbit KeyQ KeyE",
    );
    // Input Map ▸ pad cells and deadzone = ACL input pad / input deadzone.
    assert_parity(
        town(),
        |e| {
            vec![e
                .input_pad_pick(
                    "attack",
                    super::input_map::Slot::Button,
                    Some("PadX".into()),
                )
                .into_iter()
                .collect()]
        },
        "input pad attack PadX",
    );
    let axis = headless(&town(), "input axis orbit KeyQ KeyE");
    assert_parity(
        axis.clone(),
        |e| {
            vec![e
                .input_pad_pick(
                    "orbit",
                    super::input_map::Slot::Positive,
                    Some("PadRStickRight".into()),
                )
                .into_iter()
                .collect()]
        },
        "input pad orbit PadRStickRight PadRStickLeft",
    );
    let padded = headless(&axis, "input pad orbit PadRStickRight PadRStickLeft");
    assert_parity(
        padded.clone(),
        |e| {
            vec![e
                .input_pad_pick(
                    "orbit",
                    super::input_map::Slot::Negative,
                    Some("PadLT".into()),
                )
                .into_iter()
                .collect()]
        },
        "input pad orbit PadRStickRight PadLT",
    );
    assert_parity(
        padded.clone(),
        |e| {
            vec![e
                .input_pad_pick("orbit", super::input_map::Slot::Positive, None)
                .into_iter()
                .collect()]
        },
        "input pad orbit off",
    );
    assert_parity(
        padded,
        |e| vec![e.input_deadzone(0.3).into_iter().collect()],
        "input deadzone 0.3",
    );
    assert_parity(
        town(),
        |e| {
            let edit = LocEdit::Set {
                locale: "en".into(),
                key: "town".into(),
                text: "Plaza «center»".into(),
            };
            vec![e.loc_edit(&edit).into_iter().collect()]
        },
        r#"loc set en town "Plaza «center»""#,
    );
    assert_parity(
        town(),
        |e| {
            vec![e
                .run_command_with("loc.edit", Some(r#"key add greeting "你好""#))
                .unwrap()]
        },
        r#"loc key add greeting "你好""#,
    );
    assert_parity(
        town(),
        |e| {
            vec![e
                .run_command_with("loc.edit", Some("locale add ja from=en"))
                .unwrap()]
        },
        "loc locale add ja from=en",
    );
    assert_parity(
        town(),
        |e| {
            let edit = AbilityEventEdit::Add {
                tick: 40,
                sound: "pop".into(),
            };
            vec![e.ability_event_edit("wave", &edit).into_iter().collect()]
        },
        "ability wave event add 40 pop",
    );
    assert_parity(
        town(),
        |e| {
            vec![e
                .run_command_with("ability.edit", Some("hop event move 0 30"))
                .unwrap()]
        },
        "ability hop event move 0 30",
    );
    let fx = package("effects-tour");
    assert_parity(
        fx.clone(),
        |e| {
            let edit = VfxEdit::Size {
                start: 0.3,
                end: 0.01,
            };
            vec![e.vfx_edit("fx/01-cpu", &edit).into_iter().collect()]
        },
        "vfx fx/01-cpu size 0.3 0.01",
    );
    assert_parity(
        fx,
        |e| {
            vec![e
                .run_command_with("vfx.edit", Some("fx/01-cpu color 1,0.5,0,1 0.2,0,0.4,0"))
                .unwrap()]
        },
        "vfx fx/01-cpu color 1,0.5,0,1 0.2,0,0.4,0",
    );
    let lab = package("shader-lab");
    let source = lab.resources["render.shaders"]["shaders"]["scan"]["wgsl"]
        .as_str()
        .unwrap()
        .replace(
            "surface(s: SurfaceInput)",
            "surface(s: SurfaceInput) /* tuned */",
        );
    let script = format!(
        "shader scan source {}",
        serde_json::to_string(&source).unwrap()
    );
    assert_parity(
        lab.clone(),
        |e| vec![e.apply_shader_source("scan", &source).into_iter().collect()],
        &script,
    );
    assert_parity(
        lab,
        |e| {
            let arg = script.trim_start_matches("shader ");
            vec![e.run_command_with("shader.edit", Some(arg)).unwrap()]
        },
        &script,
    );
}

#[test]
fn prefab_revert_and_apply_match_acl() {
    let town = axiom_core::ContentPackage::load(
        concat!(env!("CARGO_MANIFEST_DIR"), "/../../content/axiom-town"),
        &crate::installed_registry().authoring,
    )
    .unwrap()
    .world;
    let start = headless(&town, "set plaza/lamp-2 nav.blocker/half [0.2,0.2]");
    // Revert on a multi-selection: every selected instance that overrides the field.
    assert_parity(
        start.clone(),
        |e| {
            e.select(Some("plaza/lamp-1".into()));
            e.extra.insert("plaza/lamp-3".into());
            vec![e
                .run_command_with("prefab.revert", Some("core.transform/position"))
                .unwrap()]
        },
        "prefab revert entities[id=plaza/lamp-1,id=plaza/lamp-3] core.transform/position",
    );
    // The whole override of a component (COMPONENT alone), as `reset` would.
    assert_parity(
        start.clone(),
        |e| {
            e.select(Some("plaza/lamp-2".into()));
            vec![e
                .run_command_with("prefab.revert", Some("nav.blocker"))
                .unwrap()]
        },
        "prefab revert plaza/lamp-2 nav.blocker",
    );
    // Apply: the prefab takes the instance's value; the Inspector menu calls the same op.
    assert_parity(
        start.clone(),
        |e| {
            e.select(Some("plaza/lamp-2".into()));
            vec![e
                .run_command_with("prefab.apply", Some("nav.blocker/half"))
                .unwrap()]
        },
        "prefab apply plaza/lamp-2 nav.blocker/half",
    );
    assert_parity(
        start,
        |e| {
            e.select(Some("plaza/lamp-2".into()));
            vec![e
                .prefab_field(
                    super::prefab_overrides::PrefabAction::Apply,
                    "core.transform",
                    "/position",
                )
                .into_iter()
                .collect()]
        },
        "prefab apply plaza/lamp-2 core.transform/position",
    );
    // One value inside an array the instance overrides as a whole (render.mesh parts).
    let parts = headless(
        &town,
        r#"set plaza/lamp-2 render.mesh/parts [{"transform":{"position":[0,1.4,0],"scale":[0.12,2.8,0.12]},"color":[0.16,0.17,0.2]},{"transform":{"position":[0,2.9,0],"scale":[0.42,0.32,0.42]},"color":[0.2,0.6,1],"emission":1.6}]"#,
    );
    for verb in ["revert", "apply"] {
        assert_parity(
            parts.clone(),
            |e| {
                e.select(Some("plaza/lamp-2".into()));
                vec![e
                    .run_command_with(&format!("prefab.{verb}"), Some("render.mesh/parts/1/color"))
                    .unwrap()]
            },
            &format!("prefab {verb} plaza/lamp-2 render.mesh/parts/1/color"),
        );
    }
}

#[test]
fn rigid_bodies_match_acl() {
    // Add Rigid Body on the selection: a box collider fitted to each mesh, a default dynamic
    // body, the physics capability and physics.step once.
    let start = headless(
        &lab(),
        "create cube id=crate at=0,3,0\ncreate cube id=ball at=2,3,0\nset ball core.transform/scale [0.5,0.5,0.5]",
    );
    assert_parity(
        start.clone(),
        |e| {
            e.select(Some("crate".into()));
            e.extra.insert("ball".into());
            vec![e.run_command("object.rigid_body").unwrap()]
        },
        "physics entities[id=crate,id=ball] body",
    );
    let bodies = headless(&start, "physics entities[id=crate,id=ball] body");
    assert_eq!(bodies.capabilities.get("physics"), Some(&1));
    assert_eq!(
        bodies
            .systems
            .iter()
            .filter(|s| *s == "physics.step")
            .count(),
        1
    );
    let crate_box = &bodies.entity("crate").unwrap().components;
    assert_eq!(
        crate_box["physics.collider"],
        serde_json::json!({"shape":{"shape":"box","half_extents":[0.5,0.5,0.5]}})
    );
    assert_eq!(crate_box["physics.body"]["kind"], "dynamic");
    // Options (the dialog's fields) on one object: kinematic, mass, a sphere re-fit.
    assert_parity(
        bodies.clone(),
        |e| {
            e.select(Some("ball".into()));
            vec![e
                .add_rigid_bodies(&axiom_core::ops::BodyOptions {
                    kind: Some(axiom_core::physics::BodyKind::Kinematic),
                    mass: Some(3.0),
                    shape: Some("sphere".into()),
                })
                .into_iter()
                .collect()]
        },
        "physics ball body kind=kinematic mass=3 shape=sphere",
    );
    // Inspector form edits: the body's mass and the collider's contact material.
    for (component, field, value, script) in [
        (
            "physics.body",
            "mass",
            serde_json::json!(4.0),
            "set crate physics.body/mass 4.0",
        ),
        (
            "physics.collider",
            "restitution",
            serde_json::json!(0.6),
            "set crate physics.collider/restitution 0.6",
        ),
    ] {
        assert_parity(
            bodies.clone(),
            |e| {
                e.select(Some("crate".into()));
                let entity = e.world.entity("crate").unwrap().clone();
                let world = e.world.clone();
                let draft = e.draft.as_mut().unwrap();
                draft.open_component(&world, &entity, component);
                draft.form.as_mut().unwrap()[field] = value;
                draft.form_dirty = true;
                let edits = super::inspector_edits(&e.world, &e.registry, draft, &e.extra).unwrap();
                vec![vec![e.write(edits, None)]]
            },
            script,
        );
    }
}

#[test]
fn joints_and_sensors_match_acl() {
    // Two rigid bodies: a door and a frame (kinematic, so the door is the dynamic side).
    let start = headless(
        &lab(),
        "create cube id=door at=0,1,0\ncreate cube id=frame at=-1,1,0\ncreate cube id=lamp at=3,1,0\nphysics entities[id=door,id=lamp] body\nphysics frame body kind=kinematic",
    );
    // Object ▸ Add Joint with the ACL's arguments, on the selection.
    let args = "revolute to=frame anchor=-0.5,0,0 axis=0,1,0 limits=-90,90 position=0 stiffness=4";
    assert_parity(
        start.clone(),
        |e| {
            e.select(Some("door".into()));
            vec![e.run_command_with("object.joint", Some(args)).unwrap()]
        },
        &format!("physics door joint {args}"),
    );
    let jointed = headless(&start, &format!("physics door joint {args}"));
    assert_eq!(
        jointed.entity("door").unwrap().components["physics.joint"],
        serde_json::json!({"kind":"revolute","to":"frame","anchor":[-0.5,0.0,0.0],"axis":[0.0,1.0,0.0],
            "limits":[-90.0,90.0],"motor":{"target_velocity":0.0,"target_position":0.0,"stiffness":4.0,"damping":1.0,"max_force":1.0e9}})
    );
    // to=world and a ball joint on two objects at once.
    assert_parity(
        start.clone(),
        |e| {
            e.select(Some("door".into()));
            e.extra.insert("lamp".into());
            vec![e
                .run_command_with("object.joint", Some("spherical to=world anchor=0,0.5,0"))
                .unwrap()]
        },
        "physics entities[id=door,id=lamp] joint spherical to=world anchor=0,0.5,0",
    );
    // Inspector ▸ Add component physics.joint (the default hinge to the world) = ACL `add`.
    assert_parity(
        start.clone(),
        |e| {
            e.select(Some("door".into()));
            vec![e
                .run_command_with("object.add_component", Some("physics.joint"))
                .unwrap()]
        },
        "add door physics.joint",
    );
    // Inspector form edits of the joint and of the collider's sensor flag = ACL `set`.
    for (component, field, value, script) in [
        (
            "physics.joint",
            "kind",
            serde_json::json!("prismatic"),
            r#"set door physics.joint/kind "prismatic""#,
        ),
        (
            "physics.collider",
            "sensor",
            serde_json::json!(true),
            "set frame physics.collider/sensor true",
        ),
    ] {
        let id = if component == "physics.joint" {
            "door"
        } else {
            "frame"
        };
        assert_parity(
            jointed.clone(),
            |e| {
                e.select(Some(id.into()));
                let entity = e.world.entity(id).unwrap().clone();
                let world = e.world.clone();
                let draft = e.draft.as_mut().unwrap();
                draft.open_component(&world, &entity, component);
                draft.form.as_mut().unwrap()[field] = value;
                draft.form_dirty = true;
                let edits = super::inspector_edits(&e.world, &e.registry, draft, &e.extra).unwrap();
                vec![vec![e.write(edits, None)]]
            },
            script,
        );
    }
    // A bad argument is refused on both paths with the same message, nothing written.
    let mut editor = Editor::new(start.clone(), 1, None);
    editor.select(Some("door".into()));
    assert!(editor
        .run_command_with("object.joint", Some("hinge"))
        .is_err());
    assert!(
        editor.status.contains("unknown joint kind"),
        "{}",
        editor.status
    );
    let error = acl_outcome(&start, "physics door joint hinge");
    assert!(error.contains("unknown joint kind"), "{error}");
}

#[test]
fn blend2d_states_match_animctl() {
    // Two float parameters, then a 2D blend state written by the Animator form's commit path.
    let start = headless(
        &animator_lab(),
        "animctl locomotion param set mx {\"kind\":\"float\"}\nanimctl locomotion param set my {\"kind\":\"float\"}",
    );
    // "+ Point" fills the compass directions in order, then the center.
    let mut points = vec![];
    for clip in ["walk", "run", "walk", "run", "idle"] {
        let at = super::form_kinds::next_direction(&points);
        points.push(serde_json::json!({"at": at, "clip": clip}));
    }
    assert_eq!(points[1]["at"], serde_json::json!([1.0, 0.0]));
    assert_eq!(
        points[4]["at"],
        serde_json::json!([
            std::f64::consts::FRAC_1_SQRT_2,
            std::f64::consts::FRAC_1_SQRT_2
        ])
    );
    points.remove(4);
    points.push(serde_json::json!({"at":[0.0,0.0],"clip":"idle"}));
    let state =
        serde_json::json!({"motion":{"kind":"blend2d","parameters":["mx","my"],"points":points}});
    assert_parity(
        start.clone(),
        |e| {
            e.run_command_with("graph.open_controller", Some("locomotion"))
                .unwrap();
            let edit = axiom_core::ops::FsmEdit::SetState {
                name: "move".into(),
                state: state.clone(),
            };
            vec![e.graph_edit_for_test(edit).into_iter().collect()]
        },
        &format!("animctl locomotion state set move {state}"),
    );
    // The node subtitle names the parameters and clips; a parameter the blend uses cannot go.
    assert_eq!(
        super::graph::anim_state_label(&state),
        "blend2d mx×my: walk·run·walk·run·idle"
    );
    let blended = headless(
        &start,
        &format!("animctl locomotion state set move {state}"),
    );
    let refused = acl_outcome(&blended, "animctl locomotion param remove my");
    assert!(refused.contains("state move"), "{refused}");
    // Two opposite directions only are refused with the reason (nothing written).
    let bad = serde_json::json!({"motion":{"kind":"blend2d","parameters":["mx","my"],
        "points":[{"at":[0.0,1.0],"clip":"walk"},{"at":[0.0,-1.0],"clip":"run"}]}});
    let refused = acl_outcome(&start, &format!("animctl locomotion state set move {bad}"));
    assert!(refused.contains("three and more"), "{refused}");
}

/// The response (or error) text of ACL `script` on `start`; asserts nothing was committed.
fn acl_outcome(start: &World, script: &str) -> String {
    let mut s = store(start);
    let out = s
        .execute(Request::Acl {
            text: script.into(),
            preview: false,
            expected_rev: None,
            propose: false,
        })
        .map_or_else(|e| format!("{e:#}"), |v| v.to_string());
    assert_eq!(&s.current().unwrap().1, start, "{script} committed: {out}");
    out
}

fn animator_lab() -> World {
    axiom_core::ContentPackage::load(
        concat!(env!("CARGO_MANIFEST_DIR"), "/../../content/animator-lab"),
        &crate::installed_registry().authoring,
    )
    .unwrap()
    .world
}

#[test]
fn animation_controller_edits_match_animctl() {
    let lab = animator_lab();
    // A new controller (rest-pose `idle`), opened in Graphs ▸ Animator.
    assert_parity(
        lab.clone(),
        |e| {
            let made = e
                .run_command_with("graph.new_controller", Some("crowd"))
                .unwrap();
            assert_eq!(e.graph.machine.as_deref(), Some("crowd"));
            vec![made]
        },
        "animctl crowd create",
    );
    // Toolbar commands on the open controller.
    assert_parity(
        lab.clone(),
        |e| {
            e.run_command_with("graph.open_controller", Some("locomotion"))
                .unwrap();
            vec![e.run_command("graph.add_state").unwrap()]
        },
        "animctl locomotion state add state",
    );
    assert_parity(
        lab.clone(),
        |e| {
            e.run_command_with("graph.open_controller", Some("locomotion"))
                .unwrap();
            e.graph.selected = Some(super::graph::Sel::State("move".into()));
            vec![e.run_command("graph.set_initial").unwrap()]
        },
        "animctl locomotion initial move",
    );
    assert_parity(
        lab.clone(),
        |e| {
            e.run_command_with("graph.open_controller", Some("locomotion"))
                .unwrap();
            e.graph.selected = Some(super::graph::Sel::Transition(2));
            vec![e.run_command("graph.delete").unwrap()]
        },
        "animctl locomotion transition remove 2",
    );
    // A state / transition form commit is one graph edit (the panel's write path).
    assert_parity(
        lab.clone(),
        |e| {
            e.run_command_with("graph.open_controller", Some("locomotion"))
                .unwrap();
            let edit = axiom_core::ops::FsmEdit::SetTransition(
                0,
                serde_json::json!({"from":"idle","to":"move","conditions":[{"param":"speed","op":"gt","value":0.5}],"duration":0.4}),
            );
            vec![e.graph_edit_for_test(edit).into_iter().collect()]
        },
        r#"animctl locomotion transition set 0 {"from":"idle","to":"move","conditions":[{"param":"speed","op":"gt","value":0.5}],"duration":0.4}"#,
    );
    // Parameters: add (kind shorthand), replace (JSON), remove.
    assert_parity(
        lab.clone(),
        |e| {
            e.run_command_with("graph.open_controller", Some("locomotion"))
                .unwrap();
            vec![e
                .run_command_with("graph.param", Some("crouch bool"))
                .unwrap()]
        },
        r#"animctl locomotion param set crouch {"kind":"bool"}"#,
    );
    assert_parity(
        lab.clone(),
        |e| {
            e.run_command_with("graph.open_controller", Some("locomotion"))
                .unwrap();
            vec![e
                .run_command_with(
                    "graph.param",
                    Some(r#"speed {"kind":"float","default":0.5}"#),
                )
                .unwrap()]
        },
        r#"animctl locomotion param set speed {"kind":"float","default":0.5}"#,
    );
    let crouching = headless(
        &lab,
        r#"animctl locomotion param set crouch {"kind":"bool"}"#,
    );
    assert_parity(
        crouching,
        |e| {
            e.run_command_with("graph.open_controller", Some("locomotion"))
                .unwrap();
            vec![e
                .run_command_with("graph.param", Some("crouch remove"))
                .unwrap()]
        },
        "animctl locomotion param remove crouch",
    );
    // Attach to the selection.
    let mut bare = lab.clone();
    bare.entities
        .iter_mut()
        .find(|x| x.id == "walker")
        .unwrap()
        .components
        .remove("animation.controller");
    assert_parity(
        bare,
        |e| {
            e.select(Some("walker".into()));
            vec![e
                .run_command_with("graph.attach_controller", Some("locomotion"))
                .unwrap()]
        },
        "animctl walker attach locomotion",
    );
    // Without an open controller the animator commands explain why.
    let mut e = Editor::new(lab, 1, None);
    e.run_command_with("graph.open_controller", None).unwrap();
    assert_eq!(
        e.command_blocked("graph.param"),
        Some("open an animation controller in the Graphs tab")
    );
    assert!(e
        .run_command_with("graph.open_controller", Some("nope"))
        .is_err());
}

fn character_lab() -> World {
    axiom_core::ContentPackage::load(
        concat!(env!("CARGO_MANIFEST_DIR"), "/../../content/character-lab"),
        &crate::installed_registry().authoring,
    )
    .unwrap()
    .world
}

#[test]
fn animation_layer_and_mesh_part_edits_match_acl() {
    let lab = character_lab();
    // Layers: add (appended), replace in place, remove.
    let add = r#"{"clip":"hop","mode":"additive","weight":0.5,"mask":{"bones":["head"]}}"#;
    assert_parity(
        lab.clone(),
        |e| {
            e.run_command_with("graph.open_controller", Some("lab"))
                .unwrap();
            vec![e
                .run_command_with("graph.layer", Some(&format!("bob {add}")))
                .unwrap()]
        },
        &format!("animctl lab layer set bob {add}"),
    );
    assert_parity(
        lab.clone(),
        |e| {
            e.run_command_with("graph.open_controller", Some("lab"))
                .unwrap();
            vec![e
                .run_command_with(
                    "graph.layer",
                    Some(r#"wave_arm {"clip":"wave","weight":0.3}"#),
                )
                .unwrap()]
        },
        r#"animctl lab layer set wave_arm {"clip":"wave","weight":0.3}"#,
    );
    assert_parity(
        lab.clone(),
        |e| {
            e.run_command_with("graph.open_controller", Some("lab"))
                .unwrap();
            vec![e
                .run_command_with("graph.layer", Some("wave_arm remove"))
                .unwrap()]
        },
        "animctl lab layer remove wave_arm",
    );
    // Parts: hide on the selection, show again.
    assert_parity(
        lab.clone(),
        |e| {
            e.select(Some("axi".into()));
            vec![e
                .run_command_with("object.mesh_part", Some("hide hair"))
                .unwrap()]
        },
        "meshpart axi hide hair",
    );
    assert_parity(
        lab.clone(),
        |e| {
            e.select(Some("face2".into()));
            vec![e
                .run_command_with("object.mesh_part", Some("show hat"))
                .unwrap()]
        },
        "meshpart face2 show hat",
    );
    // Without an open controller / a selection the commands explain why.
    let e = Editor::new(lab, 1, None);
    assert_eq!(
        e.command_blocked("graph.layer"),
        Some("open an animation controller in the Graphs tab")
    );
    assert_eq!(
        e.command_blocked("object.mesh_part"),
        Some("nothing selected")
    );
}

#[test]
fn material_slot_edits_match_materialslot() {
    let lab = package("shader-lab");
    for (arg, script) in [
        ("name skin core", "materialslot slots name skin core"),
        ("name hair native", "materialslot slots name hair native"),
        ("name white", "materialslot slots name white"),
        ("index 0 glass", "materialslot lit index 0 glass"),
    ] {
        let target = script.split_whitespace().nth(1).unwrap().to_owned();
        assert_parity(
            lab.clone(),
            |e| {
                e.select(Some(target));
                vec![e
                    .run_command_with("object.material_slot", Some(arg))
                    .unwrap()]
            },
            script,
        );
    }
    let e = Editor::new(lab, 1, None);
    assert_eq!(
        e.command_blocked("object.material_slot"),
        Some("nothing selected")
    );
}

#[test]
fn clip_marker_commands_match_the_marker_verb() {
    let lab = animator_lab();
    assert_parity(
        lab.clone(),
        |e| {
            e.run_command_with("anim.target", Some("walker walk"))
                .unwrap();
            e.tuning.anim.time = 0.25;
            vec![e
                .run_command_with("anim.marker", Some("add event=beat cue=chime"))
                .unwrap()]
        },
        "marker walk add 0.25 event=beat cue=chime",
    );
    let marked = headless(
        &lab,
        "marker walk add 0.25 event=beat\nmarker walk add 0.5 cue=chime",
    );
    assert_parity(
        marked.clone(),
        |e| {
            e.run_command_with("anim.target", Some("walker walk"))
                .unwrap();
            vec![e
                .run_command_with("anim.marker", Some("move 0 0.75"))
                .unwrap()]
        },
        "marker walk move 0 0.75",
    );
    assert_parity(
        marked,
        |e| {
            e.run_command_with("anim.target", Some("walker walk"))
                .unwrap();
            vec![e.run_command_with("anim.marker", Some("remove 1")).unwrap()]
        },
        "marker walk remove 1",
    );
    // Without a clip on the timeline the command explains why.
    let e = Editor::new(lab, 1, None);
    assert!(e.command_blocked("anim.marker").is_some());
}

#[test]
fn sky_presets_and_surface_match_acl() {
    let blank = World::empty("blank");
    // World ▸ Sky creates render.environment (+ the render capability) with the preset sky
    // and the sky light; switching mode or removing it edits the same resource.
    for mode in ["gradient", "procedural"] {
        assert_parity(
            blank.clone(),
            |e| vec![e.run_command_with("world.sky", Some(mode)).unwrap()],
            &format!("sky {mode}"),
        );
    }
    let lit = headless(&blank, "sky procedural");
    assert_eq!(lit.capabilities.get("render"), Some(&1));
    let env = &lit.resources["render.environment"];
    assert_eq!(env["sky"]["mode"], "procedural");
    assert_eq!(
        env["ambient"],
        serde_json::json!({"mode":"sky","intensity":1.0})
    );
    for (mode, script) in [("gradient", "sky gradient"), ("none", "sky none")] {
        assert_parity(
            lit.clone(),
            |e| vec![e.run_command_with("world.sky", Some(mode)).unwrap()],
            script,
        );
    }
    let cleared = headless(&lit, "sky none");
    assert_eq!(
        cleared.resources["render.environment"],
        serde_json::json!({})
    );
    // An authored ambient is kept; the same mode again writes nothing (tuned values stay).
    let tinted = headless(
        &blank,
        "resource create render.environment {\"ambient\":{\"mode\":\"color\",\"color\":[0.2,0.2,0.2],\"intensity\":1}}\nsky gradient",
    );
    assert_eq!(
        tinted.resources["render.environment"]["ambient"]["mode"],
        "color"
    );
    let mut e = Editor::new(lit.clone(), 1, None);
    e.set_component_hints(&crate::installed_registry().authoring);
    assert!(e
        .run_command_with("world.sky", Some("procedural"))
        .unwrap()
        .is_empty());
    assert!(e.run_command_with("world.sky", Some("hdri")).is_err());
    let mut s = store(&lit);
    let error = s
        .execute(Request::Acl {
            text: "sky hdri".into(),
            preview: false,
            expected_rev: None,
            propose: false,
        })
        .unwrap_err();
    assert!(format!("{error:#}").contains("gradient|procedural|none"));
    // render.surface: Inspector ▸ Add component == `add SEL render.surface`.
    let cube = headless(&blank, "create cube id=ball");
    assert_parity(
        cube.clone(),
        |e| {
            e.select(Some("ball".into()));
            vec![e
                .run_command_with("object.add_component", Some("render.surface"))
                .unwrap()]
        },
        "add ball render.surface",
    );
    let shiny = headless(&cube, "add ball render.surface");
    assert_eq!(
        shiny.entity("ball").unwrap().components["render.surface"],
        serde_json::json!({"metallic":0.0,"smoothness":0.5})
    );
}

#[test]
fn post_settings_match_acl() {
    let blank = World::empty("blank");
    // World ▸ POST / `world.post SETTING VALUE` == ACL `post SETTING VALUE`.
    for (arg, script) in [
        ("antialiasing fxaa", "post antialiasing fxaa"),
        ("hdr on", "post hdr on"),
        ("bloom on", "post bloom on"),
        ("ssao on", "post ssao on"),
    ] {
        assert_parity(
            blank.clone(),
            |e| vec![e.run_command_with("world.post", Some(arg)).unwrap()],
            script,
        );
    }
    let bloom = headless(
        &blank,
        "post antialiasing fxaa\npost bloom on\npost ssao on",
    );
    assert_eq!(bloom.capabilities.get("render"), Some(&1));
    for (arg, script) in [
        ("exposure 1.25", "post exposure 1.25"),
        ("threshold 0.8", "post threshold 0.8"),
        ("intensity 1.5", "post intensity 1.5"),
        ("radius 0.4", "post radius 0.4"),
        ("ssao_intensity 1.8", "post ssao_intensity 1.8"),
        ("ssao_radius 0.8", "post ssao_radius 0.8"),
        ("ssao_bias 0.03", "post ssao_bias 0.03"),
        ("ssao_power 2.0", "post ssao_power 2.0"),
        ("ssao off", "post ssao off"),
        ("bloom off", "post bloom off"),
        ("hdr off", "post hdr off"),
        ("none", "post none"),
    ] {
        assert_parity(
            bloom.clone(),
            |e| vec![e.run_command_with("world.post", Some(arg)).unwrap()],
            script,
        );
    }
    let cleared = headless(&bloom, "post none");
    assert_eq!(
        cleared.resources["render.environment"],
        serde_json::json!({})
    );
    // Unchanged = no write; bad values = a problem and no write on both sides.
    let mut e = Editor::new(bloom.clone(), 1, None);
    e.set_component_hints(&crate::installed_registry().authoring);
    assert!(e
        .run_command_with("world.post", Some("bloom on"))
        .unwrap()
        .is_empty());
    assert!(e
        .run_command_with("world.post", Some("antialiasing msaa"))
        .is_err());
    let mut s = store(&blank);
    let error = s
        .execute(Request::Acl {
            text: "post exposure 2".into(),
            preview: false,
            expected_rev: None,
            propose: false,
        })
        .unwrap_err();
    assert!(format!("{error:#}").contains("hdr is off"));
}

fn rig_lab() -> World {
    axiom_core::ContentPackage::load(
        concat!(env!("CARGO_MANIFEST_DIR"), "/../../content/rig-lab"),
        &crate::installed_registry().authoring,
    )
    .unwrap()
    .world
}

fn duet_lab() -> World {
    axiom_core::ContentPackage::load(
        concat!(env!("CARGO_MANIFEST_DIR"), "/../../content/duet-lab"),
        &crate::installed_registry().authoring,
    )
    .unwrap()
    .world
}

#[test]
fn rig_edits_match_the_rig_verb() {
    let lab = rig_lab();
    let on = |ids: &'static [&'static str], arg: &'static str| {
        move |e: &mut Editor| {
            e.select(Some(ids[0].into()));
            for id in &ids[1..] {
                e.extra.insert((*id).into());
            }
            vec![e.run_command_with("rig.edit", Some(arg)).unwrap()]
        }
    };
    // New spring chain + collider on both puppets (one revision), then edits and removals.
    assert_parity(
        lab.clone(),
        on(&["puppet/a", "puppet/b"], "spring arm root=upper.L stiffness=4 gravity=0,-2,0 colliders=head"),
        "rig entities[id=puppet/a,id=puppet/b] spring arm root=upper.L stiffness=4 gravity=0,-2,0 colliders=head",
    );
    assert_parity(
        lab.clone(),
        on(
            &["puppet/a"],
            "collider hip bone=body radius=0.1 tail=0,0.3,0",
        ),
        "rig puppet/a collider hip bone=body radius=0.1 tail=0,0.3,0",
    );
    assert_parity(
        lab.clone(),
        on(
            &["puppet/a"],
            "spring ponytail drag=0.6 tip=hair.3 enabled=off",
        ),
        "rig puppet/a spring ponytail drag=0.6 tip=hair.3 enabled=off",
    );
    assert_parity(
        lab.clone(),
        on(
            &["puppet/b"],
            "look gaze target=camera max_yaw=45 bones=head",
        ),
        "rig puppet/b look gaze target=camera max_yaw=45 bones=head",
    );
    assert_parity(
        lab.clone(),
        on(
            &["puppet/a"],
            "look eyes bones=head:0.5 target=puppet/b:head smoothing=0.3",
        ),
        "rig puppet/a look eyes bones=head:0.5 target=puppet/b:head smoothing=0.3",
    );
    assert_parity(
        lab.clone(),
        on(&["puppet/b"], "ik hand socket=puppet/a:head offset=0,0.2,0"),
        "rig puppet/b ik hand socket=puppet/a:head offset=0,0.2,0",
    );
    assert_parity(
        lab.clone(),
        on(&["puppet/b"], "ik hand socket=none"),
        "rig puppet/b ik hand socket=none",
    );
    assert_parity(
        lab.clone(),
        on(&["puppet/a"], "look gaze remove"),
        "rig puppet/a look gaze remove",
    );
    assert_parity(
        lab.clone(),
        on(&["puppet/a", "puppet/b"], "debug on"),
        "rig entities[id=puppet/a,id=puppet/b] debug on",
    );
    // Anything can hang on a bone.
    for arg in [
        "attach puppet/a:hand.L position=0,0.1,0 rotation=0,90,0",
        "attach puppet/a",
        "attach none",
    ] {
        let verb = format!("rig stage/backdrop {arg}");
        assert_parity(lab.clone(), on(&["stage/backdrop"], arg), &verb);
    }
    // Refusals become problems on both paths: a missing collider, a new chain without
    // root, an entity without animation.player, an unknown option.
    for (ids, arg) in [
        (&["puppet/a"][..], "collider nope remove"),
        (&["puppet/a"][..], "spring cape stiffness=2"),
        (&["stage/floor"][..], "spring cape root=body"),
        (&["stage/floor"][..], "attach nobody:hand"),
        (&["stage/floor"][..], "attach remove"),
        (&["stage/floor"][..], "attach stage/floor"),
    ] {
        let mut e = Editor::new(lab.clone(), 1, None);
        e.set_component_hints(&crate::installed_registry().authoring);
        e.select(Some(ids[0].into()));
        assert!(
            e.run_command_with("rig.edit", Some(arg))
                .unwrap()
                .is_empty(),
            "{arg}"
        );
        let mut store = store(&lab);
        let script = format!("rig {} {arg}", ids[0]);
        assert!(
            store
                .execute(Request::Acl {
                    text: script.clone(),
                    preview: false,
                    expected_rev: None,
                    propose: false,
                })
                .is_err(),
            "{script}"
        );
    }
    let mut e = Editor::new(lab.clone(), 1, None);
    e.select(Some("puppet/a".into()));
    assert!(e
        .run_command_with("rig.edit", Some("spring hair bogus=1"))
        .is_err());
    // Nothing selected: the command says why.
    let e = Editor::new(lab.clone(), 1, None);
    assert_eq!(
        e.command_blocked("rig.edit"),
        Some("select an animated character")
    );
    // Inspector form edit of the new component (same registry-derived form as every
    // component) equals `set`.
    assert_parity(
        lab,
        |e| {
            e.select(Some("puppet/a".into()));
            let entity = e.world.entity("puppet/a").unwrap().clone();
            let world = e.world.clone();
            let draft = e.draft.as_mut().unwrap();
            draft.open_component(&world, &entity, "animation.spring");
            draft.form.as_mut().unwrap()["reset_distance"] = serde_json::json!(2.5);
            draft.form_dirty = true;
            let edits = super::inspector_edits(&e.world, &e.registry, draft, &e.extra).unwrap();
            vec![vec![e.write(edits, None)]]
        },
        "set puppet/a animation.spring/reset_distance 2.5",
    );
}

#[test]
fn choreography_stage_commands_match_the_stage_verb() {
    let lab = duet_lab();
    let stage = r#"{"actors":[{"entity":"axi","clip":"hop"},{"entity":"lyn","clip":"hop","speed":1.5}],"after":{"entity":"lyn","cycles":2,"next":"rest"}}"#;
    assert_parity(
        lab.clone(),
        |e| {
            vec![e
                .run_command_with("anim.stage", Some(&format!("hop set {stage}")))
                .unwrap()]
        },
        &format!("stage hop set {stage}"),
    );
    assert_parity(
        lab.clone(),
        |e| {
            vec![e
                .run_command_with("anim.stage", Some("together remove"))
                .unwrap()]
        },
        "stage together remove",
    );
    // A stage another stage continues with is refused (in_use), and nothing is written.
    let mut e = Editor::new(lab.clone(), 1, None);
    assert!(e
        .run_command_with("anim.stage", Some("rest remove"))
        .unwrap()
        .is_empty());
    assert!(e.problem_codes().contains(&"in_use".to_owned()));
    // A world without the resource gets it created.
    let mut bare = lab;
    bare.resources.remove("animation.choreography");
    assert_parity(
        bare,
        |e| {
            vec![e
                .run_command_with(
                    "anim.stage",
                    Some(r#"duo set {"actors":[{"entity":"axi","clip":"wave"},{"entity":"lyn","clip":"wave"}]}"#),
                )
                .unwrap()]
        },
        r#"stage duo set {"actors":[{"entity":"axi","clip":"wave"},{"entity":"lyn","clip":"wave"}]}"#,
    );
}

#[test]
fn body_part_commands_match_the_parts_verb() {
    let mut lab = duet_lab();
    for e in &mut lab.entities {
        e.components.remove("animation.parts");
    }
    assert_parity(
        lab.clone(),
        |e| {
            e.select(Some("axi".into()));
            e.extra = std::collections::BTreeSet::from(["lyn".to_owned()]);
            vec![e
                .run_command_with("object.parts", Some("auto 0.06 event=part_clicked"))
                .unwrap()]
        },
        "parts entities[id=axi,id=lyn] auto 0.06 event=part_clicked",
    );
    let parted = headless(&lab, "parts axi auto 0.06");
    assert_parity(
        parted.clone(),
        |e| {
            e.select(Some("axi".into()));
            vec![e
                .run_command_with("object.parts", Some("add head head radius=0.12 length=0.2"))
                .unwrap()]
        },
        "parts axi add head head radius=0.12 length=0.2",
    );
    assert_parity(
        parted,
        |e| {
            e.select(Some("axi".into()));
            vec![e.run_command_with("object.parts", Some("clear")).unwrap()]
        },
        "parts axi clear",
    );
    // Not an animated character: refused with the reason.
    let mut e = Editor::new(lab, 1, None);
    e.set_component_hints(&crate::installed_registry().authoring);
    e.select(Some("stage/floor".into()));
    assert!(e
        .run_command_with("object.parts", Some("auto 0.05"))
        .is_err());
    assert!(e.problem_codes().contains(&"invalid_value".to_owned()));
}

#[test]
fn slider_batch_button_and_orbit_options_match_acl() {
    let lab = duet_lab();
    assert_parity(
        lab.clone(),
        |e| {
            vec![e
                .run_command_with(
                    "ui.slider",
                    Some("add lyn_speed speed 0 2 step=0.5 call=animation.speed args={\"entity\":\"lyn\"} arg=speed"),
                )
                .unwrap()]
        },
        "ui slider add lyn_speed speed 0 2 step=0.5 call=animation.speed args={\"entity\":\"lyn\"} arg=speed",
    );
    let batch = r#"[{"kind":"call","capability":"animation","action":"stage","args":{"stage":"rest"}},{"kind":"emit","event":"fill"}]"#;
    assert_parity(
        lab.clone(),
        |e| {
            vec![e
                .run_command_with("ui.button", Some(&format!("fill batch {batch}")))
                .unwrap()]
        },
        &format!("ui button fill batch {batch}"),
    );
    // A slider whose label key is missing is refused before anything is written.
    let mut e = Editor::new(lab.clone(), 1, None);
    assert!(e
        .run_command_with("ui.slider", Some("add s2 nokey 0 1 variable=rate"))
        .is_err());
    assert!(e.problem_codes().contains(&"invalid_value".to_owned()));
    // camera.follow drag / bone via Object ▸ Camera Follow Selected (dialog options).
    assert_parity(
        lab,
        |e| {
            e.select(Some("camera/orbit".into()));
            e.extra = std::collections::BTreeSet::from(["lyn".to_owned()]);
            let options = axiom_core::ops::CameraFollowOptions {
                drag: Some(true),
                bone: Some("head".into()),
                ..Default::default()
            };
            vec![e.camera_follow_selection(&options).into_iter().collect()]
        },
        "camera camera/orbit follow lyn drag=on bone=head",
    );
}

#[test]
fn stylized_mesh_components_match_acl() {
    // Inspector ▸ Add component == `add SEL render.toon|render.outline` (typed defaults).
    let ball = headless(&lab(), "create cube id=ball");
    for component in ["render.toon", "render.outline"] {
        assert_parity(
            ball.clone(),
            |e| {
                e.select(Some("ball".into()));
                vec![e
                    .run_command_with("object.add_component", Some(component))
                    .unwrap()]
            },
            &format!("add ball {component}"),
        );
    }
    let styled = headless(&ball, "add ball render.toon\nadd ball render.outline");
    let components = &styled.entity("ball").unwrap().components;
    assert_eq!(components["render.toon"]["bands"], 2);
    assert_eq!(components["render.outline"]["units"], "pixels");
    // Inspector form edit == `set SEL render.toon/FIELD`.
    assert_parity(
        styled.clone(),
        |e| {
            e.select(Some("ball".into()));
            let entity = e.world.entity("ball").unwrap().clone();
            let world = e.world.clone();
            let draft = e.draft.as_mut().unwrap();
            draft.open_component(&world, &entity, "render.toon");
            let form = draft.form.as_mut().unwrap();
            form["bands"] = serde_json::json!(4);
            draft.form_dirty = true;
            let edits = draft.edits().unwrap();
            vec![vec![e.write(edits, None)]]
        },
        "set ball render.toon/bands 4",
    );
    // A decal needs an image of ui.document; an unknown one is refused with its field path.
    let mut s = store(&styled);
    let error = s
        .execute(Request::Acl {
            text: "add ball render.decal {\"image\":\"missing\"}".into(),
            preview: false,
            expected_rev: None,
            propose: false,
        })
        .unwrap_err();
    assert!(
        format!("{error:#}").contains("render.decal/image"),
        "{error:#}"
    );
    // Out-of-range values are refused by the component validator.
    let error = s
        .execute(Request::Acl {
            text: "set ball render.toon/bands 12".into(),
            preview: false,
            expected_rev: None,
            propose: false,
        })
        .unwrap_err();
    assert!(format!("{error:#}").contains("bands"), "{error:#}");
}

#[test]
fn lightmap_component_and_field_edits_match_acl() {
    // Inspector ▸ Add component == `add SEL render.lightmap` (default: the first declared map).
    let mut start = headless(&lab(), "create empty id=ball\nadd ball render.geometry");
    // A 1x1 atlas recorded the way a content package load records it.
    let dir = std::env::temp_dir().join(format!("axiom_parity_lm_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let dir = dir.canonicalize().unwrap();
    let hdr = dir.join("room.hdr");
    std::fs::write(
        &hdr,
        b"#?RADIANCE\nFORMAT=32-bit_rle_rgbe\n\n-Y 1 +X 1\n\x80\x80\x80\x80",
    )
    .unwrap();
    let hdr = hdr.canonicalize().unwrap().to_string_lossy().into_owned();
    axiom_core::record_verified_env_path(hdr.clone(), dir.clone());
    start.resources.insert(
        axiom_core::lightmap::LIGHTMAPS.into(),
        serde_json::json!({"maps": {"room": {"path": hdr}}, "weights": {"lamp": {"value": 0}}}),
    );
    assert_parity(
        start.clone(),
        |e| {
            e.select(Some("ball".into()));
            vec![e
                .run_command_with("object.add_component", Some("render.lightmap"))
                .unwrap()]
        },
        "add ball render.lightmap",
    );
    let baked = headless(&start, "add ball render.lightmap");
    assert_eq!(
        baked.entity("ball").unwrap().components["render.lightmap"]["map"],
        "room"
    );
    // Inspector form edit == `set SEL render.lightmap/FIELD`.
    assert_parity(
        baked,
        |e| {
            e.select(Some("ball".into()));
            let entity = e.world.entity("ball").unwrap().clone();
            let world = e.world.clone();
            let draft = e.draft.as_mut().unwrap();
            draft.open_component(&world, &entity, "render.lightmap");
            let form = draft.form.as_mut().unwrap();
            form["intensity"] = serde_json::json!(0.5);
            form["scale_offset"] = serde_json::json!([0.5, 0.5, 0.5, 0.0]);
            form["ambient"] = serde_json::json!("lamp");
            form["layers"] = serde_json::json!([{"map": "room", "weight": "lamp"}]);
            draft.form_dirty = true;
            let edits = draft.edits().unwrap();
            vec![vec![e.write(edits, None)]]
        },
        "set ball render.lightmap/intensity 0.5\nset ball render.lightmap/scale_offset [0.5,0.5,0.5,0.0]\nset ball render.lightmap/ambient lamp\nset ball render.lightmap/layers [{\"map\":\"room\",\"weight\":\"lamp\"}]",
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// ui.document v2 (plan M1a): theme frames, panel styles and panels. The editor commands
/// compile through the ACL `ui frame|panelstyle|panel` verbs to the same ops.
#[test]
fn ui_theme_and_panel_commands_match_acl() {
    let mut start = with_regions(town());
    let doc = start.resources.get_mut("ui.document").unwrap();
    doc["images"]["parchment"] = serde_json::json!("ui/parchment.png");
    doc["regions"].as_object_mut().unwrap().remove("quest");
    let steps = [
        (
            "ui.frame",
            "scroll parchment 24 24 24 24",
            "ui frame scroll parchment 24 24 24 24",
        ),
        (
            "ui.panel_style",
            "quest_box fill=10141Ccc corner=6 padding=18 frame=scroll",
            "ui panelstyle quest_box fill=10141Ccc corner=6 padding=18 frame=scroll",
        ),
        (
            "ui.panel",
            "tracker top_left at=12,64 width=320 style=quest_box widgets=quest",
            "ui panel tracker top_left at=12,64 width=320 style=quest_box widgets=quest",
        ),
        (
            "ui.text_class",
            "title_gold size=22 color=E9C478 shadow=000000AA",
            "ui textclass title_gold size=22 color=E9C478 shadow=000000AA",
        ),
        (
            "ui.button_class",
            "chip size=14 padding=6 normal.frame=scroll hover.fill=202020FF",
            "ui buttonclass chip size=14 padding=6 normal.frame=scroll hover.fill=202020FF",
        ),
        ("ui.class", "title title_gold", "ui class title title_gold"),
        // Plan M4: a content font used by a text class.
        (
            "ui.font",
            "serif ui/serif.otf license=OFL-1.1",
            "ui font serif ui/serif.otf license=OFL-1.1",
        ),
        (
            "ui.text_class",
            "title_gold size=22 font=serif color=E9C478 shadow=000000AA",
            "ui textclass title_gold size=22 font=serif color=E9C478 shadow=000000AA",
        ),
        // Plan M5: a template with a panel, used twice into the tracker panel.
        (
            "ui.template",
            r#"card {"params":["k"],"widgets":[{"kind":"text","id":"card_{k}","binding":{"kind":"key","id":"{k}"}}],"panel":{"id":"card_{k}_box","anchor":"top"}}"#,
            r#"ui template card {"params":["k"],"widgets":[{"kind":"text","id":"card_{k}","binding":{"kind":"key","id":"{k}"}}],"panel":{"id":"card_{k}_box","anchor":"top"}}"#,
        ),
        (
            "ui.use",
            r#"cards card into=tracker [{"k":"lumi"},{"k":"rin"}]"#,
            r#"ui use cards card into=tracker [{"k":"lumi"},{"k":"rin"}]"#,
        ),
        // Plan M3: the reference screen, and a grid panel holding the tracker panel.
        ("ui.screen", "1920 1080 scale=fit", "ui screen 1920 1080 scale=fit"),
        // Plan N1: nameplate fade / hide distances.
        ("ui.nameplate", "fade=12 hide=30", "ui nameplate fade=12 hide=30"),
        // Plan U1: a progress class and the prompt look.
        (
            "ui.progress_class",
            "bar fill=66F5CD track=101820CC height=12 value=off",
            "ui progressclass bar fill=66F5CD track=101820CC height=12 value=off",
        ),
        (
            "ui.prompt",
            "class=title_gold style=quest_box",
            "ui prompt class=title_gold style=quest_box",
        ),
        (
            "ui.panel",
            "hud top_right width=40% height=300 layout=grid columns=2 gap=4 z=3 widgets=tracker",
            "ui panel hud top_right width=40% height=300 layout=grid columns=2 gap=4 z=3 widgets=tracker",
        ),
        // Plan M6: the hud panel becomes a page; a button opens it.
        (
            "ui.page",
            "stats panels=hud modal=off",
            "ui page stats panels=hud modal=off",
        ),
        ("ui.button", "emote_wave open stats", "ui button emote_wave open stats"),
    ];
    // One step at a time: each starts from the world the earlier ACL lines produced.
    let mut at = start.clone();
    for (command, arg, script) in steps {
        assert_parity(
            at.clone(),
            |e| vec![e.run_command_with(command, Some(arg)).unwrap()],
            script,
        );
        at = headless(&at, script);
    }
    let tracker = at.resources["ui.document"]["panels"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["id"] == "tracker")
        .expect("the tracker panel");
    assert_eq!(tracker["children"], serde_json::json!(["quest"]));
    let theme = &at.resources["ui.document"]["theme"];
    assert_eq!(theme["reference"], serde_json::json!([1920.0, 1080.0]));
    assert_eq!(theme["scale"], "fit");
    let hud = at.resources["ui.document"]["panels"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["id"] == "hud")
        .expect("the hud panel");
    assert_eq!(hud["width"], "40%");
    assert_eq!(hud["layout"], "grid");
    assert_eq!(hud["children"], serde_json::json!(["tracker"]));
    assert_eq!(
        at.resources["ui.document"]["pages"]["stats"],
        serde_json::json!({"panels": ["hud"], "modal": false})
    );
    assert_eq!(theme["fonts"]["serif"]["license"], "OFL-1.1");
    assert_eq!(at.resources["ui.document"]["uses"][0]["into"], "tracker");
    assert_eq!(
        at.resources["ui.document"]["uses"][0]["instances"][1]["k"],
        "rin"
    );
    assert_eq!(theme["text"]["title_gold"]["font"], "serif");
    // Repeating a step that changes nothing writes nothing (no empty batch for the store to
    // refuse) and is not an error.
    let mut same = Editor::new(at.clone(), 1, None);
    same.set_component_hints(&crate::installed_registry().authoring);
    let actions = same
        .run_command_with("ui.class", Some("title title_gold"))
        .unwrap();
    assert!(actions.is_empty(), "{} writes", actions.len());
    assert!(
        same.problem_codes().is_empty(),
        "{:?}",
        same.problem_codes()
    );
    // A refused edit writes nothing and reports the field.
    let mut e = Editor::new(start, 1, None);
    e.set_component_hints(&crate::installed_registry().authoring);
    assert!(e
        .run_command_with("ui.frame", Some("bad missing 1 1 1 1"))
        .is_err());
    assert!(e.problem_codes().contains(&"invalid_value".to_owned()));
}

#[test]
fn gauge_fields_and_screen_fade_match_headless_authoring() {
    use serde_json::json;
    let start = town();
    let condition = json!({"kind":"ge","left":{"kind":"variable","id":"coins"},
        "right":{"kind":"literal","value":0}});
    assert_parity(
        start.clone(),
        |e| {
            vec![e
                .ui_widget_fields(
                    "affection",
                    &[
                        ("/vertical".into(), json!(true)),
                        ("/marks".into(), json!([0.25, 0.75])),
                        ("/when".into(), condition.clone()),
                        ("/label".into(), json!("title")),
                    ],
                )
                .into_iter()
                .collect()]
        },
        &format!(
            "set widgets[id=affection] /vertical true\nset widgets[id=affection] /marks [0.25,0.75]\nset widgets[id=affection] /when {condition}\nset widgets[id=affection] /label \"title\""
        ),
    );
    let flash = r#"affection {"at":0.8,"hz":3}"#;
    assert_parity(
        start.clone(),
        |e| vec![e.run_command_with("ui.flash", Some(flash)).unwrap()],
        &format!("ui flash {flash}"),
    );
    assert_parity(
        headless(&start, &format!("ui flash {flash}")),
        |e| {
            vec![e
                .run_command_with("ui.flash", Some("affection none"))
                .unwrap()]
        },
        "ui flash affection none",
    );
    let fade = json!({"variable":"coins","color":[12,32,44,255],"ticks":25,
        "direction":"from_color","caption":"title"});
    assert_parity(
        start.clone(),
        |e| {
            vec![e
                .run_command_with("ui.fade", Some(&fade.to_string()))
                .unwrap()]
        },
        &format!("ui fade {fade}"),
    );
    assert_parity(
        headless(&start, &format!("ui fade {fade}")),
        |e| vec![e.run_command_with("ui.fade", Some("none")).unwrap()],
        "ui fade none",
    );
    assert_parity(
        start,
        |e| {
            vec![e
                .run_command_with("ui.progress_class", Some("gauge length=144 mark=EEEEFF80"))
                .unwrap()]
        },
        "ui progressclass gauge length=144 mark=EEEEFF80",
    );
}

#[test]
fn material_color_inspector_matches_acl_at_the_parameter_leaf() {
    let mut world = package("shader-lab");
    world.resources.get_mut("render.shaders").unwrap()["materials"]["library-toon"]
        .as_object_mut()
        .unwrap()
        .remove("parameters");
    assert_parity(
        world,
        |editor| {
            editor.open_material("library-toon");
            let draft = editor.material.as_mut().unwrap();
            draft.set_parameter("lit_color", serde_json::json!([0.25, 1, 4, 1]));
            vec![vec![Action::Write {
                request: Request::Apply { expected_rev: Some(draft.rev), edits: draft.edits() },
                select: None,
            }]]
        },
        "set resources[id=render.shaders] /materials/library-toon/parameters/lit_color [0.25,1,4,1]",
    );
}

/// Engine separation M5 (AI-02): a component owned by an optional plugin (`core.health`,
/// registered by `axiom.stats`, ADR-SEP-04) is edited the same way through the editor
/// (Add component + Inspector form), ACL and the JSON protocol, and the plugin owning it is
/// what makes it editable at all.
#[test]
fn plugin_owned_component_edits_match_acl_and_the_json_api() {
    let start = headless(&World::empty("blank"), "create empty id=hero");
    // Add component (the schema default) = ACL `add`.
    assert_parity(
        start.clone(),
        |e| {
            e.select(Some("hero".into()));
            vec![e.add_component("core.health").into_iter().collect()]
        },
        "add hero core.health",
    );
    let healthy = headless(&start, "add hero core.health");
    assert!(healthy.entity("hero").unwrap().components["core.health"].is_object());
    // Inspector form edit = ACL `set` of the same leaves.
    let script = "set hero core.health/value 40.0\nset hero core.health/max 80.0";
    assert_parity(
        healthy.clone(),
        |e| {
            e.select(Some("hero".into()));
            let entity = e.world.entity("hero").unwrap().clone();
            let world = e.world.clone();
            let draft = e.draft.as_mut().unwrap();
            draft.open_component(&world, &entity, "core.health");
            let form = draft.form.as_mut().unwrap();
            form["value"] = serde_json::json!(40.0);
            form["max"] = serde_json::json!(80.0);
            draft.form_dirty = true;
            let edits = draft.edits().unwrap();
            assert_eq!(edits.len(), 2);
            vec![vec![e.write(edits, None)]]
        },
        script,
    );
    // The JSON protocol (`apply` with typed `set_field` edits, as an agent sends it).
    let mut json = store(&healthy);
    json.execute(
        axiom_core::protocol::parse_request(
            r#"{"op":"apply","expected_rev":1,"edits":[
                {"kind":"set_field","target":{"kind":"entity","id":"hero"},"field":"/components/core.health/value","value":40.0},
                {"kind":"set_field","target":{"kind":"entity","id":"hero"},"field":"/components/core.health/max","value":80.0}]}"#,
        )
        .unwrap(),
    )
    .unwrap();
    assert_eq!(json.current().unwrap().1, headless(&healthy, script));
    // Without the owning plugin the component is unknown to every path alike.
    let bare = Store::memory_with(crate::standard_registry().authoring, start.clone()).unwrap();
    let mut bare = bare;
    let error = format!(
        "{:#}",
        bare.execute(Request::Acl {
            text: "add hero core.health".into(),
            preview: false,
            expected_rev: None,
            propose: false,
        })
        .unwrap_err()
    );
    assert!(error.contains("core.health"), "{error}");
    let mut e = Editor::new(start, 1, Some("hero".into()));
    e.set_component_hints(&crate::standard_registry().authoring);
    assert!(e.add_component("core.health").is_none());
}
