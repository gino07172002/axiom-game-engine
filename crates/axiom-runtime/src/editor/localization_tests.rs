//! The Localization tab driven by real input.
use super::panel_tests::{picture, Harness};
use super::Action;
use axiom_core::ops::LocIssue;
use axiom_core::World;
use egui::{Event, Key, Modifiers, PointerButton, Pos2};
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
