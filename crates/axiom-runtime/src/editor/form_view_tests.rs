//! The form in a panel, through the Prefab panel: every kind of field by hand.
use super::panel_tests::{key, Harness};
use super::{Action, Editor};
use crate::ui_shell;
use crate::ui_shell::{vec2, Event, Key, Modifiers, PointerButton, Pos2};
use axiom_core::{Request, Store, World};
use axiom_ui::TypedValue;
use serde_json::{json, Value};

const TEST: &str = "test.all";

fn lab() -> World {
    let lab = include_str!("../../../../content/behavior-lab/world.json");
    serde_json::from_str(lab).unwrap()
}

/// The prefab `enemy.basic` with a component that has every kind of field.
fn schema() -> Value {
    json!({"type": "object", "properties": {
        "on": {"type": "boolean", "description": "Whether it works"},
        "count": {"type": "integer", "minimum": 0, "maximum": 40},
        "speed": {"type": "number", "x-unit": "m/s"},
        "name": {"type": "string"},
        "mode": {"type": "string", "enum": ["walk", "run", "fly"]},
        "at": {"x-widget": "vec3"},
        "turn": {"x-widget": "euler"},
        "ink": {"x-widget": "color"},
        "target": {"type": "string", "x-ref": "entity", "x-has": "core.health"},
        "machine": {"type": "string", "x-ref": "key:fsm.machines/machines"},
        "event": {"type": "string", "x-ref": "event"},
        "any": {},
        "more": {"type": "object", "properties": {"deep": {"type": "number"}}},
        "z_list": {"type": "array", "items": {"type": "number"}}
    }})
}

fn value() -> Value {
    json!({
        "on": false, "count": 7, "speed": 1.5, "name": "wolf", "mode": "walk", "at": [1.0, 2.0, 3.0],
        "turn": [0.0, 0.0, 0.0, 1.0], "ink": [0.123456, 0.5, 1.0, 0.75], "target": "enemy/0",
        "machine": "enemy.basic", "event": "", "any": null, "more": {"deep": 2.0},
        "z_list": (0..60).map(f64::from).collect::<Vec<_>>(),
    })
}

fn opened() -> Harness {
    let mut h = Harness::with(lab(), "window.inspector");
    h.screen = vec2(1280.0, 1100.0);
    h.editor
        .set_component_hints(&crate::installed_registry().authoring);
    h.editor.specs.put(TEST, &schema());
    h.editor.open_prefab("enemy.basic");
    let draft = h.editor.prefab.as_mut().unwrap();
    draft.component = TEST.into();
    draft.base = value();
    draft.value = Some(value());
    h.alone("inspector");
    h
}

fn now(h: &Harness) -> &Value {
    h.editor.prefab.as_ref().unwrap().value.as_ref().unwrap()
}

/// What the form was given in place of [`value`].
fn differs(h: &Harness) -> Vec<(String, Value)> {
    let mut out = vec![];
    super::form::changes(&value(), now(h), "", &mut out);
    out
}

fn only(at: &str, to: Value) -> Vec<(String, Value)> {
    vec![(at.to_owned(), to)]
}

fn field(h: &mut Harness, at: &str) {
    h.click(h.at(&format!("form:{at}")));
}

/// Opens the field `at`, writes `text` over what is in it.
fn write(h: &mut Harness, at: &str, text: &str) {
    field(h, at);
    h.run(vec![Event::Text(text.into())]);
}

fn typed(h: &mut Harness, at: &str, text: &str) {
    write(h, at, text);
    h.key(Key::Enter, Modifiers::NONE);
    h.frame();
}

fn button(h: &mut Harness, id: &str) -> Vec<Action> {
    // A component's button has no name but its label.
    let mut panels = h.editor.panels.places("prefab", id);
    let named = h.editor.panels.rect("prefab", id);
    let at = named.unwrap_or_else(|| panels.remove(0)).center();
    h.run(vec![Event::PointerMoved(at)]);
    let press = |pressed| Event::PointerButton {
        pos: at,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    };
    let mut actions = h.run(vec![press(true)]);
    actions.extend(h.run(vec![press(false)]));
    actions.extend(h.run(vec![]));
    actions
}

fn move_to(h: &mut Harness, at: Pos2) {
    h.run(vec![Event::PointerMoved(at)]);
}

fn pick(h: &mut Harness, label: &str) {
    let mut bars = super::bars::drive::Driver::sized(&h.editor, [1280, 1100], 1.0);
    assert!(bars.open_panel_menu(&mut h.editor), "no menu");
    bars.pick_open(&mut h.editor, label);
    h.frame();
    h.frame();
}

#[test]
fn what_is_typed_is_written_once_it_is_left() {
    let mut h = opened();
    assert_eq!(differs(&h), []);
    write(&mut h, "/speed", "2.25");
    assert_eq!(differs(&h), [], "still being typed");
    h.key(Key::Enter, Modifiers::NONE);
    assert_eq!(differs(&h), only("/speed", json!(2.25)));
    // Its unit can be typed too; a click elsewhere writes.
    write(&mut h, "/speed", "3 m/s");
    field(&mut h, "/name");
    assert_eq!(differs(&h), only("/speed", json!(3.0)));
    // Escape leaves it as it was, and what is no number too.
    write(&mut h, "/speed", "9");
    h.key(Key::Escape, Modifiers::NONE);
    h.frame();
    typed(&mut h, "/speed", "fast");
    typed(&mut h, "/speed", "NaN");
    typed(&mut h, "/speed", "1.5");
    assert_eq!(differs(&h), []);
    // Whole and within its range.
    typed(&mut h, "/count", "12.6");
    assert_eq!(differs(&h), only("/count", json!(13)));
    typed(&mut h, "/count", "99");
    assert_eq!(differs(&h), only("/count", json!(40)));
    typed(&mut h, "/count", "7");
    typed(&mut h, "/name", "狼");
    assert_eq!(differs(&h), only("/name", json!("狼")));
    typed(&mut h, "/name", "wolf");
    // JSON, once it is some.
    typed(&mut h, "/any", "{\"a\":");
    assert_eq!(differs(&h), []);
    typed(&mut h, "/any", "{\"a\":[1]}");
    assert_eq!(now(&h)["any"], json!({"a": [1]}));
}

#[test]
fn the_keyboard_is_the_editors_again_after_enter_and_escape() {
    let mut h = opened();
    for (at, end) in [
        ("/speed", Key::Enter),
        ("/speed", Key::Escape),
        ("/target", Key::Enter),
    ] {
        field(&mut h, at);
        assert!(super::panel::typing(&h.ctx), "{at}");
        h.key(end, Modifiers::NONE);
        for _ in 0..3 {
            h.frame();
        }
        assert!(!super::panel::typing(&h.ctx) && !h.keyboard, "{at} {end:?}");
    }
}

#[test]
fn a_field_opened_and_left_keeps_every_digit() {
    let mut h = opened();
    for at in ["/ink/0", "/turn/1", "/at/2", "/speed", "/any"] {
        field(&mut h, at);
        h.key(Key::Enter, Modifiers::NONE);
        h.frame();
        assert_eq!(differs(&h), [], "{at}");
    }
    // The field shows an angle shorter than it is.
    typed(&mut h, "/turn/0", "33.333333");
    let turned = now(&h).clone();
    field(&mut h, "/turn/0");
    h.key(Key::Enter, Modifiers::NONE);
    h.frame();
    assert_eq!(*now(&h), turned);
}

#[test]
fn tab_goes_through_the_fields() {
    let mut h = opened();
    write(&mut h, "/at/0", "5");
    h.key(Key::Tab, Modifiers::NONE);
    h.frame();
    h.run(vec![Event::Text("6".into())]);
    h.key(Key::Tab, Modifiers::NONE);
    h.frame();
    h.run(vec![Event::Text("7".into())]);
    h.key(Key::Tab, Modifiers::SHIFT);
    h.frame();
    h.run(vec![Event::Text("8".into())]);
    h.key(Key::Enter, Modifiers::NONE);
    assert_eq!(now(&h)["at"], json!([5.0, 8.0, 7.0]));
}

#[test]
fn a_number_is_dragged_and_escape_takes_it_back() {
    let mut h = opened();
    let from = h.at("form:/count");
    h.run(vec![Event::PointerMoved(from)]);
    h.press(from, true);
    // 0..40 goes a tenth with each point.
    move_to(&mut h, from + vec2(30.0, 0.0));
    assert_eq!(differs(&h), only("/count", json!(10)));
    // Over another line, further than it goes, and back.
    move_to(&mut h, from + vec2(900.0, 80.0));
    assert_eq!(differs(&h), only("/count", json!(40)));
    move_to(&mut h, from + vec2(50.0, 0.0));
    assert_eq!(differs(&h), only("/count", json!(12)));
    h.press(from + vec2(50.0, 0.0), false);
    h.frame();
    assert_eq!(differs(&h), only("/count", json!(12)), "and stays");
    assert!(!h.editor.rects.is_empty());
    // Escape while it is held.
    let to = from + vec2(-40.0, 0.0);
    h.press(from, true);
    h.run(vec![Event::PointerMoved(to)]);
    assert_eq!(differs(&h), only("/count", json!(8)));
    h.key(Key::Escape, Modifiers::NONE);
    assert_eq!(differs(&h), only("/count", json!(12)));
    h.run(vec![Event::PointerMoved(to + vec2(9.0, 0.0))]);
    h.press(to, false);
    h.frame();
    assert_eq!(differs(&h), only("/count", json!(12)));
}

#[test]
fn a_dragged_angle_leaves_the_others_alone() {
    let mut h = opened();
    typed(&mut h, "/turn/0", "20");
    typed(&mut h, "/turn/1", "80");
    let from = h.at("form:/turn/1");
    h.run(vec![Event::PointerMoved(from)]);
    h.press(from, true);
    // Past a quarter turn, where the angles of a rotation are others, and back.
    let mut turned = vec![];
    for by in [10.0, 200.0, 0.0] {
        h.run(vec![Event::PointerMoved(from + vec2(by, 0.0))]);
        turned.push(now(&h)["turn"].clone());
    }
    h.press(from, false);
    h.frame();
    let expected = |y: f32| json!(super::viewport::rotation([20.0, y, 0.0]));
    assert_eq!(turned[2], expected(80.0), "back where it was");
    assert_eq!(now(&h)["turn"], expected(80.0));
    assert_ne!(turned[0], turned[1]);
    typed(&mut h, "/turn/2", "5");
    let all = json!(super::viewport::rotation([20.0, 80.0, 5.0]));
    assert_eq!(now(&h)["turn"], all);
}

#[test]
fn a_click_turns_a_switch_and_menus_pick() {
    let mut h = opened();
    field(&mut h, "/on");
    assert_eq!(differs(&h), only("/on", json!(true)));
    field(&mut h, "/on");
    assert_eq!(differs(&h), []);
    field(&mut h, "/mode");
    pick(&mut h, "fly");
    assert_eq!(differs(&h), only("/mode", json!("fly")));
    field(&mut h, "/mode");
    pick(&mut h, "walk");
    field(&mut h, "/machine");
    pick(&mut h, "enemy.basic");
    assert_eq!(differs(&h), []);
    // An event nothing has yet.
    field(&mut h, "/event");
    pick(&mut h, "New event…");
    h.run(vec![Event::Text("door.open".into())]);
    h.key(Key::Enter, Modifiers::NONE);
    assert_eq!(differs(&h), only("/event", json!("door.open")));
    field(&mut h, "/event");
    pick(&mut h, "(none)");
    assert_eq!(differs(&h), []);
}

#[test]
fn an_object_is_found_and_picked() {
    let mut h = opened();
    let shown = |h: &Harness, id: &str| h.editor.rects.contains_key(&format!("form:pick:{id}"));
    field(&mut h, "/target");
    assert!(shown(&h, "") && shown(&h, "enemy/1"));
    assert!(!shown(&h, "floor"), "it has no health");
    h.run(vec![Event::Text("enemy/3".into())]);
    h.frame();
    assert!(shown(&h, "enemy/3") && !shown(&h, "enemy/1"));
    h.key(Key::Enter, Modifiers::NONE);
    h.frame();
    assert_eq!(differs(&h), only("/target", json!("enemy/3")));
    assert!(!shown(&h, "enemy/3"), "it closed");
    // By a click; what was searched is over.
    field(&mut h, "/target");
    h.click(h.at("form:pick:enemy/0"));
    assert_eq!(differs(&h), []);
    field(&mut h, "/target");
    h.click(h.at("form:pick:"));
    assert_eq!(differs(&h), only("/target", json!("")));
    // A click on its name, or Escape, closes it.
    field(&mut h, "/target");
    assert!(shown(&h, "enemy/1"));
    let name = h.rects("form:/target").left_center() - vec2(60.0, 0.0);
    h.click(name);
    assert!(!shown(&h, "enemy/1"));
    field(&mut h, "/target");
    h.key(Key::Escape, Modifiers::NONE);
    h.frame();
    assert!(!shown(&h, "enemy/1"));
    assert_eq!(differs(&h), only("/target", json!("")));
}

#[test]
fn a_hierarchy_row_and_an_asset_are_dropped_on_what_takes_them() {
    use super::asset_browser::AssetDrag;
    use axiom_core::assets::AssetKind;
    let drop = |h: &mut Harness, at: &str| {
        let to = h.at(&format!("form:{at}"));
        h.run(vec![Event::PointerMoved(to)]);
        h.press(to, false);
        h.frame();
    };
    let mut h = opened();
    let row = |h: &Harness, id: &str| ui_shell::DragAndDrop::set_payload(&h.ctx, id.to_owned());
    row(&h, "enemy/2");
    drop(&mut h, "/target");
    assert_eq!(differs(&h), only("/target", json!("enemy/2")));
    row(&h, "enemy/2");
    drop(&mut h, "/machine");
    row(&h, "nobody");
    drop(&mut h, "/target");
    assert_eq!(differs(&h), only("/target", json!("enemy/2")));
    let asset = |h: &Harness, kind, id: &str| {
        let id = id.to_owned();
        ui_shell::DragAndDrop::set_payload(&h.ctx, AssetDrag { kind, id });
    };
    asset(&h, AssetKind::Model, "other");
    drop(&mut h, "/machine");
    assert_eq!(now(&h)["machine"], json!("enemy.basic"));
    asset(&h, AssetKind::Machine, "other");
    drop(&mut h, "/machine");
    assert_eq!(now(&h)["machine"], json!("other"));
}

#[test]
fn a_colour_is_picked_by_eye_and_keeps_its_digits_until_then() {
    let mut h = opened();
    h.click(h.at("form:swatch:/ink"));
    h.frame();
    assert_eq!(differs(&h), [], "only looked at");
    // Less of it is the same colour.
    let less = h.at("form:swatch:/ink") + vec2(40.0, 188.0);
    h.click(less);
    let ink = now(&h)["ink"].as_array().unwrap().clone();
    assert_eq!(ink[..3], value()["ink"].as_array().unwrap()[..3]);
    let alpha = ink[3].as_f64().unwrap();
    // It is not counted like a colour.
    assert!((0.1..0.4).contains(&alpha), "{alpha}");
    // The square of the picker is under the swatch: its middle is a half grey of the hue.
    let at = h.at("form:swatch:/ink") + vec2(60.0, 60.0);
    h.click(at);
    let ink = now(&h)["ink"].as_array().unwrap().clone();
    assert_ne!(ink[..3], value()["ink"].as_array().unwrap()[..3]);
    assert_eq!(ink.len(), 4);
    assert_eq!(ink[3], json!(alpha), "only the colour");
    // Closed, a click there is one on the form again.
    h.key(Key::Escape, Modifiers::NONE);
    h.frame();
    let before = now(&h).clone();
    typed(&mut h, "/ink/0", "0.3333");
    assert_eq!(now(&h)["ink"][0], json!(0.3333));
    assert_eq!(now(&h)["ink"][1], before["ink"][1]);
}

#[test]
fn a_colour_of_three_numbers_stays_one() {
    let mut h = opened();
    let draft = h.editor.prefab.as_mut().unwrap();
    let was = json!([0.1234, 0.002, 1.0]);
    draft.value.as_mut().unwrap()["ink"] = was.clone();
    h.frame();
    let swatch = h.at("form:swatch:/ink");
    h.click(swatch);
    h.frame();
    // There is no alpha to pick.
    let Some(TypedValue::List(shown)) = h.editor.panels.state("prefab", "colour") else {
        panic!("nothing is picked");
    };
    assert_eq!(shown.len(), 3);
    h.click(swatch + vec2(40.0, 188.0));
    assert_eq!(now(&h)["ink"], was);
    // The middle of the square: half as bright as can be, half as far from grey.
    h.click(swatch + vec2(95.0, 83.0));
    let ink: Vec<f64> = serde_json::from_value(now(&h)["ink"].clone()).unwrap();
    assert_eq!(ink.len(), 3);
    // As it is shown about a third, a quarter and a half, and those are linear.
    assert!((0.085..0.11).contains(&ink[0]), "{ink:?}");
    assert!((0.04..0.07).contains(&ink[1]), "{ink:?}");
    assert!((0.19..0.24).contains(&ink[2]), "{ink:?}");
    // What it was has no part in another one that is picked later.
    h.key(Key::Escape, Modifiers::NONE);
    h.frame();
    let was = now(&h).clone();
    h.click(h.at("form:swatch:/ink"));
    h.frame();
    assert_eq!(*now(&h), was);
}

#[test]
fn groups_open_and_an_array_has_pages() {
    let mut h = opened();
    let shown = |h: &Harness, at: &str| h.editor.rects.contains_key(&format!("form:{at}"));
    assert!(shown(&h, "/more/deep"));
    field(&mut h, "/more");
    assert!(!shown(&h, "/more/deep"));
    // A shorter form: the list is what is left.
    let count = 60 / super::form::PAGE + 1;
    assert!(count > 1);
    h.screen.y = 2200.0;
    h.frame();
    h.frame();
    assert!(shown(&h, "/z_list/0") && !shown(&h, &format!("/z_list/{}", super::form::PAGE)));
    let bar = h.rects("form:page:/z_list");
    h.click(ui_shell::pos2(
        bar.left() + 6.0 + 24.0 + 8.0 + 8.0,
        bar.center().y,
    ));
    assert!(!shown(&h, "/z_list/0") && shown(&h, &format!("/z_list/{}", super::form::PAGE)));
    let bar = h.rects("form:page:/z_list");
    h.click(ui_shell::pos2(bar.left() + 14.0, bar.center().y));
    assert!(shown(&h, "/z_list/0"));
    assert_eq!(differs(&h), []);
}

#[test]
fn a_field_scrolled_out_of_sight_is_written() {
    let mut h = opened();
    h.screen.y = 540.0;
    h.frame();
    h.frame();
    write(&mut h, "/any", "[1]");
    let over = h.editor.panels.rect_of("prefab", "rows").center();
    for _ in 0..4 {
        h.wheel(over, -30.0);
    }
    h.frame();
    h.frame();
    assert_eq!(now(&h)["any"], json!([1]));
    // What is searched for a reference is not its name.
    for _ in 0..4 {
        h.wheel(over, 30.0);
    }
    h.frame();
    write(&mut h, "/target", "enemy");
    for _ in 0..40 {
        h.wheel(over, -30.0);
    }
    h.frame();
    h.frame();
    assert!(!h.editor.rects.contains_key("form:/target"));
    assert_eq!(now(&h)["target"], json!("enemy/0"));
}

#[test]
fn a_click_on_an_object_that_is_gone_picks_nothing() {
    let mut h = opened();
    // A draft that was changed stays when the world goes on.
    typed(&mut h, "/count", "8");
    field(&mut h, "/target");
    let at = h.at("form:pick:enemy/5");
    let mut world = lab();
    world.entities.truncate(2);
    h.run(vec![Event::PointerMoved(at)]);
    h.press(at, true);
    h.editor.update(2, world, false);
    h.press(at, false);
    h.frame();
    assert_eq!(differs(&h), only("/count", json!(8)));
}

#[test]
fn apply_writes_what_was_changed_like_the_command_line() {
    let mut h = Harness::with(lab(), "window.inspector");
    h.editor
        .set_component_hints(&crate::installed_registry().authoring);
    h.editor.open_prefab("enemy.basic");
    h.alone("inspector");
    assert!(button(&mut h, "apply").is_empty(), "no component yet");
    button(&mut h, "core.health");
    assert_eq!(h.editor.prefab.as_ref().unwrap().component, "core.health");
    assert!(button(&mut h, "apply").is_empty(), "nothing was changed");
    // The press on Apply ends the typing: it is there from the first key on.
    let off = |h: &mut Harness| h.editor.panels.flag("prefab", "apply_off");
    assert_eq!(off(&mut h), Some(true));
    write(&mut h, "/max", "150");
    assert_eq!(off(&mut h), Some(false));
    let actions = button(&mut h, "apply");
    let edits = match actions.as_slice() {
        [Action::Write {
            request:
                Request::Apply {
                    edits,
                    expected_rev,
                },
            ..
        }] if *expected_rev == Some(1) => edits.clone(),
        other => panic!("{} actions", other.len()),
    };
    // Another component waits until this one is written or dropped.
    button(&mut h, "render.mesh");
    assert_eq!(h.editor.prefab.as_ref().unwrap().component, "core.health");
    let world = |request| {
        let registry = crate::installed_registry().authoring;
        let mut store = Store::memory_with(registry, lab()).unwrap();
        store.execute(request).unwrap();
        store.current().unwrap()
    };
    let by_hand = world(Request::Apply {
        expected_rev: Some(1),
        edits,
    });
    let mut expected = lab().prefabs["enemy.basic"].clone();
    expected.components.get_mut("core.health").unwrap()["max"] = json!(150);
    assert_eq!(
        by_hand.1.prefabs["enemy.basic"].components,
        expected.components
    );
    // The world went on: a stale draft takes nothing.
    let stale = |editor: &Editor| editor.prefab.as_ref().unwrap().value.clone();
    h.editor.update(by_hand.0, by_hand.1, true);
    h.frame();
    if h.editor
        .prefab
        .as_ref()
        .is_some_and(|d| d.rev != h.editor.rev)
    {
        let before = stale(&h.editor);
        h.click(h.at("form:/max"));
        h.run(vec![Event::Text("9".into())]);
        h.run(vec![key(Key::Enter, true)]);
        assert_eq!(stale(&h.editor), before);
        assert!(button(&mut h, "apply").is_empty());
    }
    button(&mut h, "reload");
    let draft = h.editor.prefab.as_ref().unwrap();
    assert_eq!((draft.rev, &*draft.component), (h.editor.rev, ""));
}

/// Writes `form*.png` to `AXIOM_PANEL_PNG`.
#[test]
fn the_form_is_drawn() {
    for name in ["form", "form_pick", "form_colour"] {
        let mut h = opened();
        if name == "form" {
            let draft = h.editor.prefab.as_mut().unwrap();
            let value = draft.value.as_mut().unwrap();
            value["target"] = json!("nobody");
            value["machine"] = json!("lost");
        }
        h.alone("inspector");
        match name {
            "form_pick" => field(&mut h, "/target"),
            "form_colour" => h.click(h.at("form:swatch:/ink")),
            _ => {}
        }
        let picture = super::panel::testing::picture(&mut h.editor, &h.runtime, name, [448, 1100]);
        assert!(!h.editor.error, "{name}: {}", h.editor.status);
        let Some(pixels) = picture else { return };
        assert!(pixels.chunks(4).any(|p| p[..3] != pixels[..3]), "{name}");
    }
}
