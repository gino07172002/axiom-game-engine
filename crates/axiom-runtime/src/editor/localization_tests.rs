//! The Localization tab driven by real input.
use super::panel_tests::{picture, Harness};
use super::Action;
use crate::ui_shell;
use crate::ui_shell::{Event, Key, Modifiers, PointerButton, Pos2};
use axiom_core::ops::LocIssue;
use axiom_core::World;
use serde_json::{json, Map, Value};

fn world(keys: usize, locales: &[&str]) -> World {
    let town = concat!(env!("CARGO_MANIFEST_DIR"), "/../../content/axiom-town");
    let registry = crate::installed_registry().authoring;
    let mut world = axiom_core::ContentPackage::load(town, &registry)
        .unwrap()
        .world;
    let table = |locale: &str| -> Map<String, Value> {
        let text = |n: usize| match (locale, n) {
            ("en", _) => format!("Line {n}"),
            // Nothing, and what the default says.
            (_, 1) => String::new(),
            (_, 2) => "Line 2".into(),
            _ => format!("{locale} 第{n}行"),
        };
        (0..keys)
            .map(|n| (format!("0key{n:03}"), json!(text(n))))
            .collect()
    };
    let catalogs: Map<_, _> = locales
        .iter()
        .map(|l| (l.to_string(), json!(table(l))))
        .collect();
    let document = world.resources.get_mut("ui.document").unwrap();
    document["locale"] = json!("en");
    // With the texts the rest of the package needs, after the ones here.
    let needed = document["catalogs"]["en"].as_object().unwrap().clone();
    let mut catalogs = catalogs;
    for table in catalogs.values_mut() {
        table.as_object_mut().unwrap().extend(needed.clone());
    }
    document["catalogs"] = json!(catalogs);
    world
}

fn open(keys: usize, locales: &[&str]) -> Harness {
    let mut h = Harness::with(world(keys, locales), "window.localization");
    h.alone("localization");
    h.frame();
    h
}

fn click_at(h: &mut Harness, at: Pos2) -> Vec<Action> {
    let mut actions = h.run(vec![Event::PointerMoved(at)]);
    for pressed in [true, false] {
        actions.extend(h.run(vec![Event::PointerButton {
            pos: at,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        }]));
    }
    actions.extend(h.run(vec![]));
    actions
}

fn click(h: &mut Harness, key: &str) -> Vec<Action> {
    let at = h.at(key);
    click_at(h, at)
}

fn key(key: Key) -> Event {
    Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::NONE,
    }
}

#[test]
fn the_grid_is_drawn_and_an_idle_frame_draws_nothing() {
    let mut h = open(200, &["en", "zh-TW"]);
    picture(&mut h, "localization");
    let m = h.editor.tuning.loc.model.as_ref().unwrap();
    assert_eq!(m.issues[1][1], Some(LocIssue::Missing));
    assert_eq!(m.issues[2][1], Some(LocIssue::Untranslated));
    for _ in 0..3 {
        h.frame();
    }
    h.editor.panels.mark_drawn();
    for _ in 0..20 {
        h.frame();
    }
    assert!(!h.editor.panels.stale("localization"));
}

#[test]
fn a_cell_is_written_once_and_a_click_on_another_one_opens_that() {
    let mut h = open(200, &["en", "zh-TW"]);
    assert!(click(&mut h, "loc:cell:zh-TW:0key001").is_empty());
    h.frame();
    assert!(h.run(vec![Event::Text("好".into())]).is_empty());
    let actions = click(&mut h, "loc:cell:en:0key003");
    assert_eq!(actions.len(), 1);
    let editing = h.editor.tuning.loc.editing.as_ref().unwrap();
    assert_eq!((editing.0.as_str(), editing.1.as_str()), ("0key003", "en"));
    // Nothing typed: nothing written.
    h.frame();
    assert!(h.run(vec![key(Key::Enter)]).is_empty());
    assert!(h.editor.tuning.loc.editing.is_none());
}

#[test]
fn a_cell_that_is_filtered_away_is_written_and_closed() {
    let mut h = open(200, &["en", "zh-TW"]);
    click(&mut h, "loc:cell:en:0key003");
    h.frame();
    h.run(vec![Event::Text("x".into())]);
    h.editor
        .run_command_with("loc.filter", Some("0key004"))
        .unwrap();
    let mut actions = h.run(vec![]);
    actions.extend(h.run(vec![]));
    assert_eq!(actions.len(), 1);
    assert!(h.editor.tuning.loc.editing.is_none());
}

#[test]
fn locales_that_do_not_fit_are_paged_through() {
    let names = [
        "en", "de", "es", "fr", "it", "ja", "ko", "nl", "pl", "pt", "ru", "sv", "tr", "uk",
        "zh-TW", "zz",
    ];
    let mut h = open(20, &names);
    let shown = |h: &Harness, l: &str| {
        h.editor
            .rects
            .contains_key(&format!("loc:cell:{l}:0key000"))
    };
    assert!(shown(&h, "en") && !shown(&h, "zz"));
    for _ in 0..names.len() + 3 {
        click(&mut h, "loc:after");
    }
    assert!(!shown(&h, "en") && shown(&h, "zz"));
    picture(&mut h, "localization-paged");
    // Room for all of them: none before is left out.
    h.screen.x = 4000.0;
    h.frame();
    h.frame();
    assert!(shown(&h, "en") && shown(&h, "zz"));
    h.screen.x = 1280.0;
    h.frame();
    h.frame();
    for _ in 0..names.len() {
        click(&mut h, "loc:after");
    }
    // The bin and the cross are of what is on screen.
    assert_eq!(click(&mut h, "loc:remove_locale:zz").len(), 1);
    assert_eq!(click(&mut h, "loc:remove_key:0key000").len(), 1);
    click(&mut h, "loc:before");
    assert!(!shown(&h, "zz"));
}

#[test]
fn play_and_a_world_without_a_document_write_nothing() {
    let mut h = open(20, &["en", "zh-TW"]);
    h.editor.tuning.loc.new_key = "more".into();
    h.editor.previewing = true;
    h.frame();
    h.frame();
    for key in [
        "loc:cell:en:0key000",
        "loc:remove_key:0key000",
        "loc:add_key",
    ] {
        assert!(click(&mut h, key).is_empty(), "{key}");
    }
    assert!(h.editor.tuning.loc.editing.is_none());
    let mut h = Harness::with(World::empty("none"), "window.localization");
    h.alone("localization");
    h.frame();
    assert_eq!(click(&mut h, "loc:create").len(), 1);
}

fn click_events(at: Pos2) -> Vec<Event> {
    let button = |pressed| Event::PointerButton {
        pos: at,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    };
    vec![Event::PointerMoved(at), button(true), button(false)]
}

/// The catalogs after the one write of `actions`.
fn written(h: &Harness, actions: &[Action]) -> Value {
    let [Action::Write {
        request: axiom_core::Request::Apply { edits, .. },
        ..
    }] = actions
    else {
        panic!("one write, not {}", actions.len());
    };
    let mut world = (*h.editor.world).clone();
    for edit in edits.clone() {
        edit.apply(&mut world, &h.editor.registry).unwrap();
    }
    world.resources["ui.document"]["catalogs"].clone()
}

#[test]
fn what_one_frame_does_to_the_catalog_is_all_kept() {
    let mut h = open(20, &["en", "de", "zh-TW"]);
    h.editor.tuning.loc.new_key = "more".into();
    h.frame();
    click(&mut h, "loc:cell:en:0key003");
    h.key(Key::End, Modifiers::NONE);
    h.run(vec![Event::Text("!".into())]);
    let mut events = click_events(h.at("loc:add_key"));
    events.extend(click_events(h.at("loc:remove_locale:de")));
    let actions = h.run(events);
    let catalogs = written(&h, &actions);
    assert_eq!(catalogs["en"]["0key003"], "Line 3!");
    assert!(catalogs["en"].get("more").is_some());
    assert!(catalogs.get("de").is_none());
    // One that is refused leaves the others.
    let mut h = open(20, &["en", "zh-TW"]);
    h.editor.tuning.loc.new_key = "0key001".into();
    h.frame();
    click(&mut h, "loc:cell:en:0key003");
    h.key(Key::End, Modifiers::NONE);
    h.run(vec![Event::Text("!".into())]);
    let actions = h.run(click_events(h.at("loc:add_key")));
    let catalogs = written(&h, &actions);
    assert_eq!(catalogs["en"]["0key003"], "Line 3!");
    assert_eq!(catalogs["en"]["0key001"], "Line 1");
}

#[test]
fn a_key_right_after_the_click_on_a_cell_is_not_the_editors() {
    let selected = || {
        let mut h = open(20, &["en", "zh-TW"]);
        let id = h.editor.world.entities[0].id.clone();
        h.editor.selected = Some(id);
        h.frame();
        h
    };
    let mut h = selected();
    // It does delete the object when no cell was clicked.
    assert!(!h.run(vec![key(Key::Delete)]).is_empty());
    for same_frame in [true, false] {
        let mut h = selected();
        let mut events = click_events(h.at("loc:cell:en:0key003"));
        if same_frame {
            events.push(key(Key::Delete));
        }
        assert!(h.run(events).is_empty());
        assert!(h.run(vec![key(Key::Delete)]).is_empty(), "{same_frame}");
        assert!(h.run(vec![]).is_empty());
        assert!(h.editor.tuning.loc.editing.is_some());
    }
}

#[test]
fn a_key_after_a_press_outside_the_field_is_a_shortcut_again() {
    let mut h = open(20, &["en", "zh-TW"]);
    click(&mut h, "loc:filter");
    h.editor.tool = super::Tool::Move;
    h.run(vec![key(Key::Q)]);
    assert!(h.editor.tool == super::Tool::Move, "typed");
    // The line above the rows.
    let rows = h.editor.panels.rect_of("localization", "rows");
    let mut events = click_events(rows.min + ui_shell::vec2(20.0, -10.0));
    events.push(key(Key::Q));
    h.run(events);
    h.frame();
    assert!(h.editor.tool == super::Tool::Select);
}

#[test]
fn a_cell_clicked_before_the_page_is_turned_is_the_one_that_was_there() {
    let names = [
        "en", "de", "es", "fr", "it", "ja", "ko", "nl", "pl", "pt", "zh-TW",
    ];
    let mut h = open(20, &names);
    let mut events = click_events(h.at("loc:cell:de:0key003"));
    events.extend(click_events(h.at("loc:after")));
    h.run(events);
    let editing = h.editor.tuning.loc.editing.as_ref();
    let editing = editing.map(|(key, locale, ..)| (key.as_str(), locale.as_str()));
    assert_eq!(editing, Some(("0key003", "de")));
    // Another locale got under the button that is held: none is opened.
    let mut h = open(20, &names);
    let at = h.at("loc:cell:de:0key003");
    h.press(at, true);
    h.editor.tuning.loc.first = 1;
    h.frame();
    h.press(at, false);
    h.frame();
    assert!(h.editor.tuning.loc.editing.is_none());
}

#[test]
fn undo_in_a_cell_does_not_bring_back_the_text_of_another() {
    let mut h = open(20, &["en", "zh-TW"]);
    click(&mut h, "loc:cell:en:0key003");
    h.key(Key::End, Modifiers::NONE);
    h.run(vec![Event::Text("!".into())]);
    h.key(Key::Z, Modifiers::COMMAND);
    h.frame();
    let text = |h: &Harness| h.editor.tuning.loc.editing.as_ref().unwrap().2.clone();
    assert_eq!(text(&h), "Line 3", "undo in the cell itself");
    h.run(vec![Event::Text("?".into())]);
    click(&mut h, "loc:cell:en:0key005");
    h.key(Key::Z, Modifiers::COMMAND);
    h.frame();
    assert_eq!(text(&h), "Line 5");
}

#[test]
fn the_wheel_over_the_open_cell_scrolls_the_rows() {
    let mut h = open(200, &["en", "zh-TW"]);
    let cell = "loc:cell:en:0key010";
    click(&mut h, cell);
    let [before, other] = [cell, "loc:cell:en:0key020"].map(|key| h.rects(key));
    h.wheel(before.center(), -1.0);
    h.frame();
    let open_moved = h.rects(cell).min.y - before.min.y;
    assert!(open_moved < 0.0, "{open_moved}");
    // As much as beside it.
    let mut h = open(200, &["en", "zh-TW"]);
    h.wheel(other.center(), -1.0);
    h.frame();
    assert_eq!(h.rects(cell).min.y - before.min.y, open_moved);
}

#[test]
fn a_narrow_tab_still_shows_a_locale() {
    let mut h = open(20, &["en", "de", "zh-TW"]);
    h.screen.x = 260.0;
    h.frame();
    h.frame();
    let cell = h.rects("loc:cell:en:0key003");
    assert!(cell.min.x > 60.0 && cell.max.x <= 260.0, "{cell:?}");
    assert!(cell.width() > 120.0, "{cell:?}");
    picture(&mut h, "localization-narrow");
    click(&mut h, "loc:cell:en:0key003");
    assert!(h.editor.tuning.loc.editing.is_some());
}

#[test]
fn a_key_pressed_before_the_tab_changed_its_width_is_not_deleted() {
    let mut h = open(20, &["en", "de", "zh-TW"]);
    let sized = |h: &mut Harness, width| {
        h.screen.x = width;
        h.frame();
        h.frame();
        h.at("loc:remove_key:0key003")
    };
    // The row is at one height in both: the bar over it has as many lines.
    let [wide, narrow] = [380.0, 340.0];
    let at = sized(&mut h, narrow);
    let bin = sized(&mut h, wide);
    assert!(bin.y == at.y && bin.x > at.x + 30.0, "{bin:?} {at:?}");
    // The key is there in a wide tab.
    assert!(click_at(&mut h, at).is_empty());
    h.press(at, true);
    h.screen.x = narrow;
    let mut actions = h.run(vec![Event::PointerButton {
        pos: at,
        button: PointerButton::Primary,
        pressed: false,
        modifiers: Modifiers::NONE,
    }]);
    actions.extend(h.run(vec![]));
    actions.extend(h.run(vec![]));
    assert!(actions.is_empty());
    assert_eq!(click_at(&mut h, at).len(), 1);
}

#[test]
fn what_is_pasted_right_after_the_click_on_a_cell_goes_into_it() {
    let mut h = open(20, &["en", "zh-TW"]);
    let mut events = click_events(h.at("loc:cell:en:0key003"));
    events.push(Event::Paste("好".into()));
    assert!(h.run(events).is_empty());
    h.frame();
    h.frame();
    let editing = h.editor.tuning.loc.editing.as_ref().unwrap();
    assert!(editing.2.contains('好'), "{}", editing.2);
    // Where no cell opens it goes nowhere, also not into the next one.
    let mut events = click_events(h.at("loc:remove_key:0key005"));
    events.push(Event::Paste("壞".into()));
    h.run(events);
    click(&mut h, "loc:cell:en:0key007");
    h.frame();
    let editing = h.editor.tuning.loc.editing.as_ref().unwrap();
    assert_eq!(editing.2, "Line 7");
}

#[test]
fn a_tab_with_no_room_for_the_rows_comes_back() {
    for open_cell in [false, true] {
        let mut h = open(200, &["en", "zh-TW"]);
        if open_cell {
            click(&mut h, "loc:cell:en:0key003");
        }
        for height in 60..180 {
            // From a tab with room, and with one frame there.
            for height in [height as f32, 768.0] {
                h.screen.y = height;
                h.frame();
            }
            h.frame();
            assert!(!h.editor.error, "{height}: {}", h.editor.status);
            if open_cell && h.editor.tuning.loc.editing.is_none() {
                click(&mut h, "loc:cell:en:0key003");
            }
        }
        let shown = h.editor.rects.contains_key("loc:cell:en:0key003");
        assert!(shown && !h.editor.error, "{}", h.editor.status);
    }
}

#[test]
fn what_is_pasted_after_the_click_on_a_cell_is_not_for_the_next_one() {
    let mut h = open(20, &["en", "zh-TW"]);
    let mut events = click_events(h.at("loc:cell:en:0key003"));
    events.push(Event::Paste("好".into()));
    events.extend(click_events(h.at("loc:cell:en:0key005")));
    h.run(events);
    h.frame();
    h.frame();
    let editing = h.editor.tuning.loc.editing.as_ref().unwrap();
    assert_eq!((&*editing.0, &*editing.2), ("0key005", "Line 5"));
    // Enter after it writes the cell.
    let mut events = click_events(h.at("loc:cell:en:0key007"));
    events.extend([Event::Paste("好".into()), key(Key::Enter)]);
    let mut actions = h.run(events);
    for _ in 0..3 {
        actions.extend(h.run(vec![]));
    }
    assert!(h.editor.tuning.loc.editing.is_none());
    assert_eq!(actions.len(), 1);
}
