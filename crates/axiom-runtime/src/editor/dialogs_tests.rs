//! The palette, Save Layout As, the list of shortcuts, the merge window and the options of the
//! create commands driven by real input.
use super::bars::drive::Driver;
use super::panel_tests::{picture, Harness};
use super::Action;
use axiom_core::{Request, Store, World};
use egui::{Event, Key, Modifiers, PointerButton, Pos2};

const NONE: Modifiers = Modifiers::NONE;

fn lab() -> World {
    let lab = include_str!("../../../../content/editor-lab/world.json");
    serde_json::from_str(lab).unwrap()
}

fn click(h: &mut Harness, at: Pos2) -> Vec<Action> {
    let mut actions = h.run(vec![Event::PointerMoved(at)]);
    for pressed in [true, false] {
        actions.extend(h.run(vec![Event::PointerButton {
            pos: at,
            button: PointerButton::Primary,
            pressed,
            modifiers: NONE,
        }]));
    }
    actions.extend(h.run(vec![]));
    actions
}

fn settle(h: &mut Harness) {
    for _ in 0..4 {
        h.frame();
    }
}

fn palette() -> Harness {
    let mut h = Harness::new();
    h.editor.palette = Some(Default::default());
    settle(&mut h);
    h
}

fn type_in(h: &mut Harness, text: &str) {
    h.run(vec![Event::Text(text.into())]);
    h.frame();
}

fn found(h: &Harness) -> Vec<&'static str> {
    let palette = h.editor.palette.as_ref().unwrap();
    let found = palette.found.as_ref().unwrap();
    found.iter().map(|c| c.id).collect()
}

#[test]
fn the_palette_finds_a_command_and_runs_it_with_the_keyboard() {
    let mut h = palette();
    assert_eq!(found(&h).len(), super::commands::COMMANDS.len());
    type_in(&mut h, "snap");
    assert_eq!(h.editor.palette.as_ref().unwrap().query, "snap");
    let at = found(&h).iter().position(|id| *id == "view.snap").unwrap();
    let down = Event::Key {
        key: Key::ArrowDown,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: NONE,
    };
    // All in one frame.
    h.run(vec![down; at]);
    let before = h.editor.prefs.snap;
    h.key(Key::Enter, NONE);
    assert_ne!(h.editor.prefs.snap, before);
    assert!(h.editor.palette.is_none());
    // Opened again it is empty, and Escape closes it.
    h.frame();
    h.editor.palette = Some(Default::default());
    settle(&mut h);
    let now = h.editor.palette.as_ref().unwrap();
    assert_eq!((&*now.query, now.index), ("", 0));
    assert_eq!(found(&h).len(), super::commands::COMMANDS.len());
    type_in(&mut h, "zz9");
    assert!(found(&h).is_empty());
    assert!(h.editor.panels.says("palette", "No matching command"));
    h.key(Key::Enter, NONE);
    assert!(h.editor.palette.is_some());
    h.key(Key::Escape, NONE);
    assert!(h.editor.palette.is_none());
}

#[test]
fn the_arrows_scroll_the_palette_and_a_click_runs_a_command() {
    let mut h = palette();
    let last = super::commands::COMMANDS.last().unwrap().id;
    assert!(!h.editor.rects.contains_key(&format!("palette:{last}")));
    for _ in super::commands::COMMANDS {
        h.key(Key::ArrowDown, NONE);
    }
    h.frame();
    assert!(h.editor.rects.contains_key(&format!("palette:{last}")));
    let mut h = palette();
    type_in(&mut h, "view.grid");
    let before = h.editor.prefs.grid;
    let at = h.at("palette:view.grid");
    click(&mut h, at);
    assert_ne!(h.editor.prefs.grid, before);
    assert!(h.editor.palette.is_none());
    // Nothing is selected: the command cannot be used, and the palette stays.
    let mut h = palette();
    type_in(&mut h, "edit.duplicate");
    assert!(h.editor.command_blocked("edit.duplicate").is_some());
    let at = h.at("palette:edit.duplicate");
    assert!(click(&mut h, at).is_empty());
    // What is typed then is still for it.
    let tool = h.editor.tool;
    type_in(&mut h, "q");
    assert_eq!(h.editor.palette.as_ref().unwrap().query, "edit.duplicateq");
    assert!(h.editor.tool == tool);
}

#[test]
fn delete_right_after_the_palette_opened_is_not_the_editors() {
    let mut h = Harness::new();
    h.editor.selected = Some("stage/crate".into());
    h.editor.run_command("view.palette").unwrap();
    h.frame();
    let delete = Event::Key {
        key: Key::Delete,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: NONE,
    };
    assert!(h.run(vec![delete]).is_empty());
    h.key(Key::Escape, NONE);
    h.frame();
    assert!(h.editor.palette.is_none());
    assert_eq!(h.editor.selected.as_deref(), Some("stage/crate"));
}

#[test]
fn a_layout_is_saved_under_the_name_that_was_typed() {
    let mut h = Harness::new();
    let saved = |h: &Harness, name: &str| h.editor.prefs.layouts.contains_key(name);
    for enter in [true, false] {
        h.editor.run_command("layout.save_as").unwrap();
        settle(&mut h);
        // Without a name there is nothing to save.
        h.key(Key::Enter, NONE);
        assert!(h.editor.layout.save_as.is_some());
        let name = if enter { "one 中" } else { "two" };
        type_in(&mut h, name);
        if enter {
            h.key(Key::Enter, NONE);
        } else {
            let at = h.at("save_layout:save");
            click(&mut h, at);
        }
        assert!(saved(&h, name), "{name}");
        assert!(h.editor.layout.save_as.is_none());
        h.frame();
    }
    h.editor.run_command("layout.save_as").unwrap();
    settle(&mut h);
    type_in(&mut h, "two");
    let taken = "Replaces the saved layout with this name";
    assert!(h.editor.panels.says("save_layout", taken));
    h.key(Key::Escape, NONE);
    assert!(h.editor.layout.save_as.is_none());
}

fn merging() -> (Store, Harness) {
    let registry = || crate::installed_registry().authoring;
    let mut store = Store::memory_with(registry(), lab()).unwrap();
    let mut write = |text: &str, propose| {
        let request = Request::Acl {
            text: text.into(),
            preview: false,
            expected_rev: None,
            propose,
        };
        store.execute(request).unwrap();
    };
    write(
        "set stage/crate core.transform/position [3,0.63,0.82]; rename stage/crate Proposed; \
         rename stage/beacon Light",
        true,
    );
    write(
        "set stage/crate core.transform/position [0,0.63,0.82]; rename stage/beacon Lamp",
        false,
    );
    let (rev, world) = store.current().unwrap();
    let mut h = Harness::new();
    h.editor.update(rev, world, true);
    list(&store, &mut h);
    (store, h)
}

fn list(store: &Store, h: &mut Harness) {
    super::merge::prepare_proposal(&mut h.editor, store, 1).unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while h.editor.merge.prepared.is_none() {
        assert!(std::time::Instant::now() < deadline);
        std::thread::sleep(std::time::Duration::from_millis(2));
        h.editor.poll_jobs();
    }
    settle(h);
}

#[test]
fn each_field_of_a_merge_is_picked_by_its_own_value() {
    let (_, mut h) = merging();
    let picks = |h: &Harness| -> Vec<bool> {
        let merge = &h.editor.merge;
        let conflicts = &merge.prepared.as_ref().unwrap().view.conflicts;
        let theirs = conflicts.iter().map(|c| merge.theirs.contains(&c.path));
        theirs.collect()
    };
    assert_eq!(picks(&h), [false, false]);
    for (key, want) in [
        ("merge:theirs:1", [false, true]),
        ("merge:theirs:0", [true, true]),
        ("merge:mine:1", [true, false]),
        ("merge:all_theirs", [true, true]),
        ("merge:all_mine", [false, false]),
    ] {
        let at = h.at(key);
        click(&mut h, at);
        assert_eq!(picks(&h), want, "{key}");
    }
    // Down on one value and up on the other: neither.
    let [mine, theirs] = ["merge:mine:0", "merge:theirs:0"].map(|key| h.at(key));
    h.press(mine, true);
    h.press(theirs, false);
    h.frame();
    assert_eq!(picks(&h), [false, false]);
    let at = h.at("merge:commit");
    let actions = click(&mut h, at);
    assert!(matches!(
        actions.as_slice(),
        [Action::ResolveProposal { id: 1, .. }]
    ));
}

#[test]
fn a_merge_listed_anew_is_not_committed_by_a_press_on_the_list_before() {
    let (closed, h) = listed_anew_under("merge:commit");
    assert!(!closed && h.editor.merge.prepared.is_some());
    // Cancel is for any list.
    assert!(listed_anew_under("merge:cancel").0);
    // Nor after it was cancelled and opened again meanwhile.
    let (store, mut h) = merging();
    let commit = h.at("merge:commit");
    h.press(commit, true);
    h.editor.run_command("merge.cancel").unwrap();
    super::merge::prepare_proposal(&mut h.editor, &store, 1).unwrap();
    while h.editor.merge.prepared.is_none() {
        std::thread::sleep(std::time::Duration::from_millis(2));
        h.editor.poll_jobs();
    }
    h.press(commit, false);
    h.frame();
    assert!(h.editor.merge.prepared.is_some());
    // The next click is for the list there is.
    settle(&mut h);
    let at = h.at("merge:commit");
    assert_eq!(click(&mut h, at).len(), 1);
}

/// The button `key` pressed on one list and let go on the next: whether that closed the merge.
fn listed_anew_under(key: &str) -> (bool, Harness) {
    let (store, mut h) = merging();
    let commit = h.at(key);
    // The same is listed again: what was picked is not picked any more.
    let list = h.editor.merge.prepared.as_ref().unwrap();
    let paths: Vec<_> = list.view.conflicts.iter().map(|c| c.path.clone()).collect();
    let pick = format!("{}=theirs", paths[0]);
    (h.editor.run_command_with("merge.pick", Some(&pick))).unwrap();
    h.frame();
    h.press(commit, true);
    h.editor.merge.prepared = None;
    super::merge::prepare_proposal(&mut h.editor, &store, 1).unwrap();
    while h.editor.merge.prepared.is_none() {
        std::thread::sleep(std::time::Duration::from_millis(2));
        h.editor.poll_jobs();
    }
    let up = Event::PointerButton {
        pos: commit,
        button: PointerButton::Primary,
        pressed: false,
        modifiers: NONE,
    };
    let mut actions = h.run(vec![up]);
    actions.extend(h.run(vec![]));
    assert!(actions.is_empty(), "{} actions", actions.len());
    (h.editor.merge.source.is_none(), h)
}

/// Writes `palette.png` and the others to `AXIOM_PANEL_PNG`.
#[test]
fn the_dialogs_are_drawn_and_an_idle_one_is_not_drawn_again() {
    let idle = |h: &mut Harness, name: &str| {
        h.run(vec![Event::PointerMoved(egui::pos2(5.0, 5.0))]);
        settle(h);
        h.editor.panels.mark_drawn();
        for _ in 0..10 {
            h.frame();
        }
        assert!(!h.editor.panels.stale(name), "{name}");
    };
    let mut h = palette();
    type_in(&mut h, "obj");
    picture(&mut h, "palette");
    idle(&mut h, "palette");
    let mut h = Harness::new();
    h.editor.show_shortcuts = true;
    settle(&mut h);
    picture(&mut h, "shortcuts");
    idle(&mut h, "shortcuts");
    let mut h = Harness::new();
    h.editor.run_command("layout.save_as").unwrap();
    settle(&mut h);
    type_in(&mut h, "mine");
    picture(&mut h, "save-layout");
    idle(&mut h, "save_layout");
    let (_, mut h) = merging();
    let at = h.at("merge:theirs:0");
    click(&mut h, at);
    picture(&mut h, "merge");
    idle(&mut h, "merge");
}

#[test]
fn a_pick_pressed_before_the_merge_window_changed_its_width_is_none() {
    let (_, mut h) = merging();
    let theirs = |h: &Harness| h.editor.merge.theirs.len();
    let at = h.at("merge:theirs:0");
    click(&mut h, at);
    assert_eq!(theirs(&h), 1);
    h.screen.x = 500.0;
    settle(&mut h);
    // As far from the left as the other value is in the wide window.
    let at = h.rects("merge:theirs:0").right_center() - egui::vec2(6.0, 0.0);
    h.press(at, true);
    h.screen.x = 1280.0;
    settle(&mut h);
    let at = h.at("merge:mine:0");
    h.press(at, false);
    h.frame();
    assert_eq!(theirs(&h), 1);
    click(&mut h, at);
    assert_eq!(theirs(&h), 0);
}

#[test]
fn a_command_that_could_not_be_used_when_pressed_is_not_run() {
    let mut h = palette();
    type_in(&mut h, "edit.delete");
    h.editor.selected = None;
    h.frame();
    let at = h.at("palette:edit.delete");
    h.press(at, true);
    h.editor.selected = Some("stage/crate".into());
    h.frame();
    let up = Event::PointerButton {
        pos: at,
        button: PointerButton::Primary,
        pressed: false,
        modifiers: NONE,
    };
    let mut actions = h.run(vec![up.clone()]);
    actions.extend(h.run(vec![]));
    assert!(actions.is_empty());
    assert!(h.editor.palette.is_some());
    // Also when no frame came between the selection and the release.
    h.editor.selected = None;
    h.frame();
    h.press(at, true);
    h.editor.selected = Some("stage/crate".into());
    let mut actions = h.run(vec![up]);
    actions.extend(h.run(vec![]));
    assert!(actions.is_empty());
    assert!(h.editor.palette.is_some());
    assert_eq!(click(&mut h, at).len(), 1);
    // One that could be used all the time is run, whatever became of another one.
    let mut h = palette();
    type_in(&mut h, "file");
    assert!(["file.verify", "file.copy_context"]
        .iter()
        .all(|id| found(&h).contains(id)));
    h.editor.selected = None;
    h.frame();
    assert!(h.editor.command_blocked("file.copy_context").is_some());
    let at = h.at("palette:file.verify");
    h.press(at, true);
    h.editor.selected = Some("stage/crate".into());
    h.frame();
    assert!(h.editor.command_blocked("file.copy_context").is_none());
    h.press(at, false);
    h.frame();
    assert!(h.editor.palette.is_none(), "it was run");
}

#[test]
fn what_is_pasted_right_after_a_click_in_the_palette_is_for_its_query() {
    let mut h = palette();
    h.editor.selected = None;
    type_in(&mut h, "edit.duplicate");
    let at = h.at("palette:edit.duplicate");
    let button = |pressed| Event::PointerButton {
        pos: at,
        button: PointerButton::Primary,
        pressed,
        modifiers: NONE,
    };
    let paste = Event::Paste("-x".into());
    let events = vec![Event::PointerMoved(at), button(true), button(false), paste];
    assert!(h.run(events).is_empty());
    h.frame();
    h.frame();
    let query = &h.editor.palette.as_ref().unwrap().query;
    assert_eq!(query, "edit.duplicate-x");
}

fn options(h: &mut Harness, command: &'static str) {
    h.editor.selected = Some("stage/crate".into());
    let mut actions = vec![];
    h.editor.invoke(command, &mut actions);
    assert!(
        actions.is_empty() && h.editor.options.is_some(),
        "{command}"
    );
    settle(h);
}

fn line(h: &Harness) -> String {
    h.editor.options.as_ref().unwrap().acl(&h.editor)
}

#[test]
fn the_options_of_a_command_are_typed_picked_and_checked() {
    let mut h = Harness::new();
    let program = serde_json::json!({"events":{"rang":{}}});
    let world = std::sync::Arc::make_mut(&mut h.editor.world);
    world.resources.insert("behavior.program".into(), program);
    options(&mut h, "object.tween_clip");
    let mut d = Driver::new(&h.editor);
    // Its first field has the keyboard.
    h.key(Key::A, Modifiers::COMMAND);
    type_in(&mut h, "slide");
    assert!(line(&h).starts_with("tween stage/crate clip slide"));
    let at = h.at("options:Mode");
    click(&mut h, at);
    assert!(d.open_panel_menu(&mut h.editor));
    assert_eq!(d.checked(), ["once"]);
    d.pick_open(&mut h.editor, "ping_pong");
    h.frame();
    assert!(line(&h).ends_with("mode=ping_pong"), "{}", line(&h));
    let at = h.at("options:Autoplay");
    click(&mut h, at);
    assert!(line(&h).ends_with("autoplay=on"), "{}", line(&h));
    click(&mut h, at);
    assert!(!line(&h).contains("autoplay"));
    // The events the world has.
    let at = h.at("options:Play on event:more");
    click(&mut h, at);
    assert!(d.open_panel_menu(&mut h.editor));
    d.pick_open(&mut h.editor, "rang");
    h.frame();
    assert!(line(&h).ends_with("play_on=rang"), "{}", line(&h));
    // Not a number: said, and the dialog stays.
    let at = h.at("options:Speed");
    click(&mut h, at);
    type_in(&mut h, "x");
    let create = h.at("options:create");
    assert!(click(&mut h, create).is_empty());
    assert!(h.editor.options.is_some());
    assert!(h.editor.status.contains("Speed must be a number"));
    let at = h.at("options:Speed");
    click(&mut h, at);
    h.key(Key::A, Modifiers::COMMAND);
    type_in(&mut h, "2");
    let enter = Event::Key {
        key: Key::Enter,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: NONE,
    };
    assert_eq!(h.run(vec![enter]).len(), 1);
    assert!(h.editor.options.is_none());
}

#[test]
fn a_dialog_has_nothing_of_the_one_before_it() {
    let mut h = Harness::new();
    options(&mut h, "object.tween_clip");
    let mut d = Driver::new(&h.editor);
    let first = line(&h);
    h.key(Key::A, Modifiers::COMMAND);
    type_in(&mut h, "slide");
    let at = h.at("options:Target (child ID)");
    click(&mut h, at);
    type_in(&mut h, "door");
    // A menu it opened is gone with it.
    let at = h.at("options:Property");
    click(&mut h, at);
    assert!(d.open_panel_menu(&mut h.editor));
    let mut actions = vec![];
    h.editor.invoke("object.camera_follow", &mut actions);
    settle(&mut h);
    d.frame(&h.editor);
    let ctx = h.ctx.clone();
    assert!(!d.check_panel_menu(&h.editor, &ctx));
    let camera = line(&h);
    assert!(!camera.contains('='), "{camera}");
    // All ten are there.
    for label in ["Distance (m)", "Stop at walls", "Look at bone"] {
        assert!(h.editor.rects.contains_key(&format!("options:{label}")));
    }
    // Undo has nothing of the dialog before to bring back.
    h.key(Key::Z, Modifiers::COMMAND);
    h.frame();
    assert_eq!(line(&h), camera);
    let at = h.at("options:Max distance (m)");
    click(&mut h, at);
    h.key(Key::Z, Modifiers::COMMAND);
    h.frame();
    assert_eq!(line(&h), camera);
    h.key(Key::Escape, NONE);
    assert!(h.editor.options.is_none());
    options(&mut h, "object.tween_clip");
    assert_eq!(line(&h), first);
    // The same one opened again: what was picked for the one before is not for it.
    let at = h.at("options:Property");
    click(&mut h, at);
    assert!(d.open_panel_menu(&mut h.editor));
    let ctx = h.ctx.clone();
    assert!(d.check_panel_menu(&h.editor, &ctx));
    options(&mut h, "object.tween_clip");
    d.frame(&h.editor);
    assert!(!d.check_panel_menu(&h.editor, &ctx));
    // Nor is a press on the button of the one before.
    let create = h.at("options:create");
    h.press(create, true);
    options(&mut h, "object.tween_clip");
    h.press(create, false);
    h.frame();
    assert!(h.editor.options.is_some());
    assert_eq!(click(&mut h, create).len(), 1);
}

#[test]
fn enter_on_a_control_or_in_a_menu_creates_nothing() {
    let mut h = Harness::new();
    let field = h.at("console:text");
    h.click(field);
    assert!(h.keyboard);
    options(&mut h, "object.rigid_body");
    // No text field comes first: nothing else has the keyboard either.
    assert_eq!(h.ctx.memory(|m| m.focused()), None);
    let tab = h.at("options:Mass (kg)");
    click(&mut h, tab);
    h.key(Key::Tab, NONE);
    h.key(Key::Enter, NONE);
    assert!(h.editor.options.is_some());
    assert!(
        h.editor.panel_menu.take().is_some(),
        "Enter opened its menu"
    );
    click(&mut h, tab);
    let mut d = Driver::new(&h.editor);
    let kind = h.at("options:Kind");
    click(&mut h, kind);
    assert!(d.open_panel_menu(&mut h.editor) && d.menu_open(&mut h.editor));
    h.key(Key::Enter, NONE);
    assert!(h.editor.options.is_some());
    d.pick_open(&mut h.editor, "kinematic");
    assert!(!d.menu_open(&mut h.editor));
    h.frame();
    assert!(line(&h).ends_with("kind=kinematic"));
    // Closed by a press elsewhere.
    click(&mut h, kind);
    assert!(d.open_panel_menu(&mut h.editor) && d.menu_open(&mut h.editor));
    d.click_at(&h.editor, [5.0, 700.0]);
    assert!(!d.menu_open(&mut h.editor));
    // Enter came before that press.
    h.key(Key::Enter, NONE);
    assert!(h.editor.options.is_some());
    d.menu_open(&mut h.editor);
    // A menu egui still has.
    h.ctx.memory_mut(|m| m.open_popup("snap".into()));
    h.key(Key::Enter, NONE);
    assert!(h.editor.options.is_some());
    h.ctx.memory_mut(|m| m.close_popup());
    h.key(Key::Enter, NONE);
    assert!(h.editor.options.is_none());
    // One without a field.
    h.frame();
    options(&mut h, "asset.new_input_map");
    h.key(Key::Enter, NONE);
    assert!(h.editor.options.is_none());
}

/// Writes `options-*.png` to `AXIOM_PANEL_PNG`.
#[test]
fn the_options_are_drawn_and_idle_ones_are_not_drawn_again() {
    for (command, name) in [
        ("object.tween_clip", "options-tween"),
        ("object.camera_follow", "options-camera"),
        ("audio.new_clip", "options-audio"),
        ("asset.new_input_map", "options-none"),
    ] {
        let mut h = Harness::new();
        options(&mut h, command);
        picture(&mut h, name);
        h.run(vec![Event::PointerMoved(egui::pos2(5.0, 5.0))]);
        settle(&mut h);
        h.editor.panels.mark_drawn();
        for _ in 0..10 {
            h.frame();
        }
        assert!(!h.editor.panels.stale("options"), "{command}");
    }
}

#[test]
fn what_was_just_picked_is_created_and_what_is_gone_is_not_offered() {
    use super::bars::BarRun;
    let mut h = Harness::new();
    let clips = |h: &mut Harness, names: &[&str]| {
        let of = |n: &&str| ((*n).to_owned(), serde_json::json!({"preset":"tone"}));
        let clips: serde_json::Map<_, _> = names.iter().map(of).collect();
        let library = serde_json::json!({ "clips": clips });
        let world = std::sync::Arc::make_mut(&mut h.editor.world);
        world.resources.insert("audio.library".into(), library);
    };
    clips(&mut h, &["bell", "horn"]);
    options(&mut h, "object.audio_source");
    let mut d = Driver::new(&h.editor);
    let at = h.at("options:Clip");
    click(&mut h, at);
    assert!(d.open_panel_menu(&mut h.editor));
    assert!(d.entry("horn").is_some());
    clips(&mut h, &["bell"]);
    d.frame(&h.editor);
    assert!(d.entry("horn").is_none() && d.entry("bell").is_some());
    // Picked before it was gone, and brought after.
    h.editor
        .queue_runs(vec![BarRun::Pick("options_0", "horn".into())]);
    h.frame();
    h.frame();
    assert!(!line(&h).contains("horn"));
    // Picked and created without a frame between.
    let mut h = Harness::new();
    options(&mut h, "object.rigid_body");
    let at = h.at("options:Kind");
    click(&mut h, at);
    let mut d = Driver::new(&h.editor);
    assert!(d.open_panel_menu(&mut h.editor));
    assert!(d.menu_open(&mut h.editor));
    d.pick_early(&mut h.editor, "dynamic");
    assert!(!d.menu_open(&mut h.editor));
    // Enter can have come before the pick.
    let enter = Event::Key {
        key: Key::Enter,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: NONE,
    };
    assert!(h.run(vec![enter]).is_empty() && h.editor.options.is_some());
    click(&mut h, at);
    assert!(d.open_panel_menu(&mut h.editor));
    d.pick_early(&mut h.editor, "kinematic");
    let create = h.at("options:create");
    let button = |pressed| Event::PointerButton {
        pos: create,
        button: PointerButton::Primary,
        pressed,
        modifiers: NONE,
    };
    let actions = h.run(vec![
        Event::PointerMoved(create),
        button(true),
        button(false),
    ]);
    let [Action::Write { request, .. }] = &*actions else {
        panic!("{} actions: {}", actions.len(), h.editor.status);
    };
    assert!(serde_json::to_string(request)
        .unwrap()
        .contains("kinematic"));
}

#[test]
fn a_menu_whose_entries_moved_under_a_held_button_gives_none() {
    let mut h = Harness::new();
    let clips = |h: &mut Harness, names: &[&str]| {
        let of = |n: &&str| ((*n).to_owned(), serde_json::json!({"preset":"tone"}));
        let clips: serde_json::Map<_, _> = names.iter().map(of).collect();
        let world = std::sync::Arc::make_mut(&mut h.editor.world);
        let library = serde_json::json!({ "clips": clips });
        world.resources.insert("audio.library".into(), library);
    };
    clips(&mut h, &["bell", "horn", "whistle"]);
    options(&mut h, "object.audio_source");
    let mut d = Driver::new(&h.editor);
    let at = h.at("options:Clip");
    click(&mut h, at);
    assert!(d.open_panel_menu(&mut h.editor));
    let horn = d.entry("horn").unwrap();
    let left = axiom_ui::PointerButton::Left;
    let mut runs = vec![];
    // Gone before the press, or while it is held.
    clips(&mut h, &["bell", "whistle"]);
    d.bars.moved(horn[0], horn[1]).unwrap();
    for down in [true, false, true, false] {
        (d.bars.button(left, down, horn, &h.editor, &mut runs)).unwrap();
    }
    assert_eq!(runs, []);
    clips(&mut h, &["bell", "horn", "whistle"]);
    d.frame(&h.editor);
    assert_eq!(d.entry("horn"), Some(horn));
    for gone in [true, false] {
        d.bars.moved(horn[0], horn[1]).unwrap();
        (d.bars.button(left, true, horn, &h.editor, &mut runs)).unwrap();
        if gone {
            clips(&mut h, &["bell", "whistle"]);
        }
        d.frame(&h.editor);
        (d.bars.button(left, false, horn, &h.editor, &mut runs)).unwrap();
        d.frame(&h.editor);
        assert_eq!(runs.len(), usize::from(!gone));
    }
    assert_eq!(
        runs,
        [super::bars::BarRun::Pick("options_0", "whistle".into())]
    );
    // Nor one that could not be used when it was pressed.
    h.editor.selected = None;
    let menu = || super::panel::PanelMenu {
        panel: "options",
        id: "test",
        at: Pos2::new(400.0, 300.0),
        items: Box::new(|editor| {
            let run = super::bars::BarRun::Pick("test", "it".into());
            vec![super::panel::PanelItem {
                disabled: editor.selected.is_none(),
                ..super::panel::PanelItem::new("Only entry", run)
            }]
        }),
    };
    h.editor.panel_menu = Some(menu());
    assert!(d.open_panel_menu(&mut h.editor));
    let at = d.entry("Only entry").unwrap();
    runs.clear();
    // A button of the bars is used all the same.
    let build = d.place("preferences");
    h.editor.selected = Some("stage/crate".into());
    for down in [true, false] {
        (d.bars.button(left, down, build, &h.editor, &mut runs)).unwrap();
    }
    assert_eq!((runs.len(), d.bars.has_panel_menu()), (1, false));
    runs.clear();
    // The menu of a panel goes when the menu row or a drop-down is opened, changed or not.
    let file = d.text("File").unwrap();
    let scene = d.place("scene");
    for (changed, at) in [(false, file), (false, scene), (true, file), (true, scene)] {
        h.editor.selected = None;
        h.editor.panel_menu = Some(menu());
        assert!(d.open_panel_menu(&mut h.editor));
        assert!(d.entry("Only entry").is_some());
        h.editor.selected = changed.then(|| "stage/crate".into());
        for down in [true, false] {
            (d.bars.button(left, down, at, &h.editor, &mut runs)).unwrap();
        }
        d.frame(&h.editor);
        assert!(d.entry("Only entry").is_none(), "{changed} {at:?}");
        assert!(!d.bars.has_panel_menu());
        assert_eq!(runs, []);
        d.bars.close();
        d.frame(&h.editor);
    }
    h.editor.selected = None;
    h.editor.panel_menu = Some(menu());
    assert!(d.open_panel_menu(&mut h.editor));
    for given in [0, 1] {
        d.bars.moved(at[0], at[1]).unwrap();
        (d.bars.button(left, true, at, &h.editor, &mut runs)).unwrap();
        h.editor.selected = Some("stage/crate".into());
        d.frame(&h.editor);
        (d.bars.button(left, false, at, &h.editor, &mut runs)).unwrap();
        d.frame(&h.editor);
        assert_eq!(runs.len(), given);
    }
}

#[test]
fn a_pick_pressed_on_a_merge_listed_anew_before_it_was_drawn_is_none() {
    let (store, mut h) = merging();
    let at = h.at("merge:theirs:0");
    h.press(at, true);
    h.editor.run_command("merge.cancel").unwrap();
    super::merge::prepare_proposal(&mut h.editor, &store, 1).unwrap();
    while h.editor.merge.prepared.is_none() {
        std::thread::sleep(std::time::Duration::from_millis(2));
        h.editor.poll_jobs();
    }
    h.press(at, false);
    h.frame();
    assert!(h.editor.merge.theirs.is_empty());
}

#[test]
fn a_window_is_dragged_by_its_title_and_closed_with_its_button() {
    let mut h = Harness::new();
    h.editor.show_prefs = true;
    settle(&mut h);
    let name = "preferences.window";
    let frame = |h: &Harness| h.editor.panels.rect(name, "frame").unwrap();
    let first = frame(&h);
    assert_eq!(first.center().x, h.screen.x * 0.5);
    let title = first.min + egui::vec2(60.0, 16.0);
    let drag = |h: &mut Harness, from: Pos2, to: Pos2| {
        h.run(vec![Event::PointerMoved(from)]);
        h.press(from, true);
        h.run(vec![Event::PointerMoved(from.lerp(to, 0.5))]);
        h.run(vec![Event::PointerMoved(to)]);
        h.press(to, false);
        settle(h);
    };
    drag(&mut h, title, title + egui::vec2(-150.0, 40.0));
    let moved = frame(&h);
    assert_eq!(moved, first.translate(egui::vec2(-150.0, 40.0)));
    // What is in it came along, and works there.
    assert!(moved.contains(h.at("prefs:grid")));
    let grid = h.editor.prefs.grid;
    let at = h.at("prefs:grid");
    click(&mut h, at);
    assert_ne!(h.editor.prefs.grid, grid);
    // Not by what is in it, and not out of the window.
    let inside = moved.max - egui::vec2(20.0, 6.0);
    drag(&mut h, inside, inside + egui::vec2(50.0, 50.0));
    assert_eq!(frame(&h), moved);
    let title = moved.min + egui::vec2(60.0, 16.0);
    drag(&mut h, title, Pos2::new(1270.0, 760.0));
    assert_eq!(frame(&h).max, h.screen.to_pos2());
    // Its button is marked under the pointer, and only a whole click closes it.
    let close = h.editor.window_button(name, true).unwrap().center();
    settle(&mut h);
    h.editor.panels.mark_drawn();
    h.frame();
    assert!(!h.editor.panels.stale(name));
    h.run(vec![Event::PointerMoved(close)]);
    h.frame();
    assert!(h.editor.panels.stale(name));
    drag(&mut h, close, close - egui::vec2(100.0, 0.0));
    assert!(h.editor.show_prefs);
    drag(&mut h, close - egui::vec2(100.0, 0.0), close);
    assert!(h.editor.show_prefs);
    let close = h.editor.window_button(name, true).unwrap().center();
    click(&mut h, close);
    assert!(!h.editor.show_prefs);
    // One with a place of its own stays there.
    h.editor.layout.save_as = Some("a".into());
    settle(&mut h);
    let name = "save_layout.window";
    let before = h.editor.panels.rect(name, "frame").unwrap();
    let title = before.min + egui::vec2(60.0, 16.0);
    drag(&mut h, title, title + egui::vec2(50.0, 50.0));
    assert_eq!(h.editor.panels.rect(name, "frame").unwrap(), before);
    let close = h.editor.window_button(name, true).unwrap().center();
    click(&mut h, close);
    assert!(h.editor.layout.save_as.is_none());
}
