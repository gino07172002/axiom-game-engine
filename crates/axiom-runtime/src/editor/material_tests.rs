//! The Material panel by hand: the form of its values and the code of its shader.
use super::panel_tests::Harness;
use super::{Action, Dock};
use crate::ui_shell::{vec2, Event, Key, Modifiers};
use axiom_core::{Request, World};
use serde_json::{json, Value};

fn lab() -> World {
    let registry = crate::installed_registry().authoring;
    let lab = concat!(env!("CARGO_MANIFEST_DIR"), "/../../content/shader-lab");
    axiom_core::ContentPackage::load(lab, &registry)
        .unwrap()
        .world
}

fn opened(id: &str) -> Harness {
    let mut h = Harness::with(lab(), "window.inspector");
    h.screen = vec2(640.0, 900.0);
    h.editor.open_material(id);
    h.alone("inspector");
    h.frame();
    assert!(!h.editor.error, "{}", h.editor.status);
    h
}

fn typed(h: &mut Harness, at: &str, text: &str) {
    h.click(h.at(&format!("form:{at}")));
    h.run(vec![Event::Text(text.into())]);
    h.key(Key::Enter, Modifiers::NONE);
    h.frame();
}

/// What Apply would write: the field and its value.
fn edits(h: &Harness) -> Vec<(String, Value)> {
    let edits = h.editor.material.as_ref().unwrap().edits();
    let edits = edits.iter().map(|edit| {
        let edit = json!(edit);
        let field = edit["field"].as_str().unwrap();
        let field = field.strip_prefix("/materials/").unwrap();
        (field.to_owned(), edit["value"].clone())
    });
    edits.collect()
}

fn press(h: &mut Harness, id: &str) -> Vec<Action> {
    let place = h.editor.panels.rect_of("material", id);
    h.editor.rects.insert("test:button".into(), place);
    h.click_all("test:button")
}

fn requests(actions: &[Action]) -> Vec<Value> {
    let requests = actions.iter().filter_map(|a| match a {
        Action::Write { request, .. } => Some(json!(request)),
        _ => None,
    });
    requests.collect()
}

#[test]
fn only_what_differs_is_written() {
    let mut h = opened("library-toon");
    let base = h.editor.material.as_ref().unwrap().base.clone();
    assert_eq!(edits(&h), []);
    // What the material leaves as its shader has it is shown and can be edited.
    typed(&mut h, "/parameters/softness", "0.25");
    let softness = ("library-toon/parameters/softness".to_owned(), json!(0.25));
    assert_eq!(edits(&h), std::slice::from_ref(&softness));
    typed(&mut h, "/tint/1", "0.5");
    let tint = ("library-toon/tint".to_owned(), json!([1.0, 0.5, 1.0, 1.0]));
    assert_eq!(edits(&h), [tint, softness]);
    // Back as they were, nothing is left of them.
    typed(&mut h, "/tint/1", "1");
    typed(&mut h, "/parameters/softness", "0.08");
    assert_eq!(edits(&h), []);
    assert_eq!(h.editor.material.as_ref().unwrap().value, base);
    // Each number keeps to its own range: a colour of a shader goes up to 16.
    typed(&mut h, "/parameters/lit_color/0", "20");
    typed(&mut h, "/parameters/bands", "99");
    typed(&mut h, "/tint/0", "3");
    let lit = json!([16.0, 0.3, 0.12, 1]);
    let bands = ("library-toon/parameters/bands".to_owned(), json!(8));
    let lit = ("library-toon/parameters/lit_color".to_owned(), lit);
    assert_eq!(edits(&h), [bands, lit]);
}

#[test]
fn a_material_without_parameters_gets_none_by_being_edited_and_back() {
    let mut h = opened("scanner");
    let mut world = lab();
    let library = world.resources.get_mut("render.shaders").unwrap();
    let scanner = library["materials"]["scanner"].as_object_mut().unwrap();
    scanner.remove("parameters");
    h.editor.update(2, world, false);
    h.frame();
    h.frame();
    typed(&mut h, "/parameters/speed", "2");
    assert_eq!(edits(&h).len(), 1);
    typed(&mut h, "/parameters/speed", "1");
    let draft = h.editor.material.as_ref().unwrap();
    assert!(draft.value.get("parameters").is_none(), "{}", draft.value);
    assert!(!h.editor.dirty());
    // One whose shader declares none says so, and its cutoff is a field.
    let mut h = opened("lattice");
    assert_eq!(h.editor.panels.flag("material", "plain"), Some(true));
    typed(&mut h, "/alpha_cutoff", "7");
    assert_eq!(edits(&h), [("lattice/alpha_cutoff".to_owned(), json!(1.0))]);
}

#[test]
fn apply_writes_also_what_is_still_typed() {
    let mut h = opened("library-toon");
    assert_eq!(h.editor.panels.flag("material", "apply_off"), Some(true));
    assert!(requests(&press(&mut h, "apply")).is_empty());
    h.click(h.at("form:/parameters/softness"));
    h.run(vec![Event::Text("0.25".into())]);
    h.frame();
    assert_eq!(h.editor.panels.flag("material", "apply_off"), Some(false));
    let written = requests(&press(&mut h, "apply"));
    assert_eq!(written.len(), 1);
    let want = Request::Apply {
        expected_rev: Some(1),
        edits: h.editor.material.as_ref().unwrap().edits(),
    };
    assert_eq!(written[0], json!(want));
    assert_eq!(edits(&h).len(), 1);
    press(&mut h, "reload");
    assert_eq!(edits(&h), []);
}

#[test]
fn a_newer_world_stops_edits_until_it_is_loaded() {
    let mut h = opened("library-toon");
    h.click(h.at("form:/parameters"));
    h.frame();
    assert!(!h.editor.rects.contains_key("form:/parameters/bands"));
    // A clean one follows the world, and stays folded.
    let mut world = lab();
    let materials = world.resources.get_mut("render.shaders").unwrap();
    materials["materials"]["library-toon"]["tint"] = json!([0.5, 0.5, 0.5, 1.0]);
    h.editor.update(2, world.clone(), false);
    h.frame();
    h.frame();
    assert!(h.editor.panels.says("material", "0.5"));
    assert!(!h.editor.rects.contains_key("form:/parameters/bands"));
    // One with edits is kept, and takes no more of them.
    typed(&mut h, "/tint/0", "0.25");
    h.editor.update(3, world, false);
    h.frame();
    let before = edits(&h);
    assert_eq!(before.len(), 1);
    typed(&mut h, "/tint/0", "0.75");
    assert_eq!(edits(&h), before);
    assert!(requests(&press(&mut h, "apply")).is_empty());
    press(&mut h, "reload");
    assert_eq!(edits(&h), []);
    typed(&mut h, "/tint/0", "0.75");
    assert_eq!(edits(&h).len(), 1);
    // Nor while playing.
    h.editor.previewing = true;
    h.frame();
    typed(&mut h, "/tint/0", "0.1");
    assert_eq!(edits(&h)[0].1[0], json!(0.75));
}

#[test]
fn the_code_is_typed_and_belongs_to_its_shader() {
    let mut h = opened("scanner");
    let source = |h: &Harness| h.editor.tuning.shader.draft.clone();
    let before = source(&h);
    // At the end of the first line: right of it.
    let code = h.rects("shader:source");
    let first = code.min + vec2(code.width() - 30.0, 16.0);
    h.click(first);
    h.run(vec![Event::Text(" // new".into())]);
    h.key(Key::Enter, Modifiers::NONE);
    h.key(Key::Tab, Modifiers::NONE);
    h.frame();
    let line = before.lines().next().unwrap();
    let want = before.replacen(line, &format!("{line} // new\n  "), 1);
    assert_eq!(source(&h), want);
    assert_eq!(h.editor.panels.flag("material", "is_edited"), Some(true));
    assert!(!h.editor.dirty(), "the material is as it was");
    // The keyboard is the code's, not the shortcuts': Delete takes a character.
    let actions = h.run(vec![super::panel_tests::key(Key::Delete, true)]);
    assert!(actions.is_empty());
    assert_eq!(source(&h).len(), want.len() - 1);
    for _ in 0..4 {
        h.key(Key::Z, Modifiers::COMMAND);
    }
    h.frame();
    assert_eq!(source(&h), before);
    // Of another shader, nothing of the one before can be brought back.
    h.run(vec![Event::Text("x".into())]);
    h.frame();
    assert_ne!(source(&h), before);
    h.editor.open_material("lattice");
    h.frame();
    h.frame();
    let other = source(&h);
    assert_ne!(other, before);
    let code = h.rects("shader:source");
    h.click(code.min + vec2(80.0, 16.0));
    h.key(Key::Z, Modifiers::COMMAND);
    h.frame();
    assert_eq!(source(&h), other);
    // The one with no code of its own has none to edit.
    h.editor.open_material("violet");
    h.frame();
    h.frame();
    assert!(!h.editor.rects.contains_key("shader:source"));
    assert_eq!(h.editor.panels.flag("material", "no_source"), Some(true));
}

#[test]
fn nothing_typed_in_one_shader_can_be_brought_back_in_another_with_the_same_code() {
    let mut world = lab();
    let library = world.resources.get_mut("render.shaders").unwrap();
    let of = |id: &str| {
        library["materials"][id]["shader"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let (one, other) = (of("scanner"), of("lattice"));
    let code = library["shaders"][&one]["wgsl"].clone();
    library["shaders"][&other]["wgsl"] = code.clone();
    let source = |h: &Harness| json!(h.editor.tuning.shader.draft);
    let mut h = opened("scanner");
    h.editor.update(2, world, true);
    h.editor.open_material("scanner");
    h.frame();
    let at = h.rects("shader:source").min + vec2(80.0, 16.0);
    h.click(at);
    h.run(vec![Event::Text("x".into())]);
    h.frame();
    assert_ne!(source(&h), code);
    h.key(Key::Z, Modifiers::COMMAND);
    h.frame();
    assert_eq!(source(&h), code);
    h.editor.open_material("lattice");
    h.frame();
    h.frame();
    h.click(at);
    h.key(Key::Y, Modifiers::COMMAND);
    h.frame();
    assert_eq!(source(&h), code);
    assert_eq!(h.editor.tuning.shader.shader, Some(other));
}

#[test]
fn the_values_and_the_code_share_the_room() {
    for height in [900.0, 520.0, 440.0] {
        let mut h = opened("library-toon");
        h.screen.y = height;
        for _ in 0..3 {
            h.frame();
        }
        let list = h.editor.panels.rect_of("material", "rows");
        let code = h.rects("shader:source");
        if height > 800.0 {
            let all = h.rects("form:/tint/0").bottom();
            // All the lines, and no more: the rest is the code's.
            assert!((list.bottom() - all).abs() < 2.0, "{list:?} {all}");
        } else {
            assert!(list.height() >= 74.0, "{list:?}");
        }
        assert!(code.top() > list.bottom(), "{list:?} {code:?}");
        assert!(code.height() >= 145.0, "{height}: {code:?}");
        assert!(code.bottom() <= height, "{height}: {code:?}");
        // It comes to rest: nothing is drawn again for nothing.
        h.editor.panels.mark_drawn();
        h.frame();
        assert!(!h.editor.panels.stale("material"), "{height}");
        h.editor.show_dock(Dock::Inspector);
    }
}

#[test]
fn a_narrow_panel_holds_a_colour_and_it_is_typed_in_a_wider_field() {
    let mut h = opened("library-toon");
    h.screen.x = 250.0;
    h.frame();
    h.frame();
    let edge = h.editor.panels.rect_of("material", "rows").right();
    let last = h.rects("form:/parameters/lit_color/3");
    assert!(last.right() <= edge, "{last:?} {edge}");
    // The names make room for the numbers.
    assert!(last.width() >= 21.0, "{last:?}");
    h.run(vec![Event::PointerMoved(last.center())]);
    h.click(last.center());
    h.frame();
    let field = h.editor.panels.rect_of("material", "cell");
    assert!(field.width() >= 63.0 && field.right() <= edge, "{field:?}");
    h.run(vec![Event::Text("0.5".into())]);
    h.key(Key::Enter, Modifiers::NONE);
    h.frame();
    assert_eq!(edits(&h)[0].1[3], json!(0.5));
}

/// Writes `material*.png` to `AXIOM_PANEL_PNG`.
#[test]
fn the_material_panel_is_drawn() {
    for (id, width) in [("library-toon", 448), ("violet", 448), ("scanner", 256)] {
        let mut h = opened(id);
        if id == "library-toon" {
            let s = &mut h.editor.tuning.shader;
            s.draft = s.draft.replacen("round(", "rounded(", 1);
            let issues = super::shader_editor::check(id, &s.draft);
            assert_eq!(issues.len(), 1);
            s.checked = Some(super::shader_editor::Checked {
                source: s.draft.clone(),
                issues,
                elapsed_ms: 0.7,
                state: "finished",
            });
        }
        let (name, size) = (format!("material_{id}"), [width, 768]);
        let picture = super::panel::testing::picture(&mut h.editor, &h.runtime, &name, size);
        assert!(!h.editor.error, "{name}: {}", h.editor.status);
        let Some(pixels) = picture else { return };
        assert!(pixels.chunks(4).any(|p| p[..3] != pixels[..3]), "{name}");
    }
}
