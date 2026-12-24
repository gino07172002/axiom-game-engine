//! The palette, Save Layout As, the list of shortcuts and the merge window driven by real input.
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
