//! UI Editor driven by real egui input on Axiom Town: canvas drag between regions, the
//! element panel's dropdowns and effects, locale preview and effect preview. Every write is
//! compared with the ACL `ui ...` line an agent would send.
use super::bars::drive::Driver;
use super::{Action, Editor};
use crate::world::WorldRuntime;
use axiom_core::{Edit, Request, Store, World};
use egui::{epaint::Shape, vec2, Event, Modifiers, PointerButton, Pos2, Rect};

fn town() -> World {
    with_regions(authored(raw_town()))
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

/// The town package as shipped (templates not expanded).
fn raw_town() -> World {
    axiom_core::ContentPackage::load(
        concat!(env!("CARGO_MANIFEST_DIR"), "/../../content/axiom-town"),
        &crate::installed_registry().authoring,
    )
    .unwrap()
    .world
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

fn acl(world: &World, script: &str) -> World {
    let mut store =
        Store::memory_with(crate::installed_registry().authoring, world.clone()).unwrap();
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

fn press(at: Pos2, pressed: bool) -> Event {
    Event::PointerButton {
        pos: at,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    }
}

/// Every text painted in a frame (to check what the canvas shows).
fn texts(shapes: &[egui::epaint::ClippedShape]) -> Vec<String> {
    fn walk(shape: &Shape, out: &mut Vec<String>) {
        match shape {
            Shape::Text(t) => out.push(t.galley.text().to_owned()),
            Shape::Vec(v) => v.iter().for_each(|s| walk(s, out)),
            _ => {}
        }
    }
    let mut out = vec![];
    for s in shapes {
        walk(&s.shape, &mut out);
    }
    out
}

struct Harness {
    ctx: egui::Context,
    editor: Editor,
    runtime: WorldRuntime,
    store: Store,
    time: f64,
    shown: Vec<String>,
}

impl Harness {
    fn new(world: World) -> Self {
        let registry = crate::installed_registry();
        let runtime = WorldRuntime::new(world.clone(), 1, crate::installed_registry()).unwrap();
        let mut editor = Editor::new(world.clone(), 1, None);
        editor.set_component_hints(&registry.authoring);
        editor.run_command("window.ui_editor").unwrap();
        let mut h = Self {
            ctx: egui::Context::default(),
            editor,
            runtime,
            store: Store::memory_with(registry.authoring, world).unwrap(),
            time: 0.0,
            shown: vec![],
        };
        // Areas lay out invisibly on their first frame.
        h.frame(vec![]);
        h.frame(vec![]);
        h
    }
    fn frame(&mut self, events: Vec<Event>) -> Vec<Action> {
        let mut actions = vec![];
        let (editor, runtime) = (&mut self.editor, &self.runtime);
        let out = self.ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1700.0, 1100.0))),
                time: Some(self.time),
                events,
                ..Default::default()
            },
            |ctx| actions = editor.draw(ctx, runtime),
        );
        self.shown = texts(&out.shapes);
        if let Some(hud) = &self.editor.ui_editor.hud {
            for part in [&hud.document, &hud.over, &hud.row] {
                self.shown.extend(part.texts());
            }
        }
        self.time += 1.0 / 60.0;
        actions
    }
    fn rect(&self, key: &str) -> Rect {
        *self.editor.rects.get(key).unwrap_or_else(|| {
            let mut keys: Vec<_> = self
                .editor
                .rects
                .keys()
                .filter(|k| k.starts_with("ui_"))
                .collect();
            keys.sort();
            panic!("{key} not drawn; have {keys:?}")
        })
    }
    fn click(&mut self, key: &str) -> Vec<Action> {
        let at = self.rect(key).center();
        let mut actions = self.frame(vec![Event::PointerMoved(at), press(at, true)]);
        actions.extend(self.frame(vec![press(at, false)]));
        actions
    }
    /// Picks `label` in the menu the control or field `at` opens, and lets the edit settle.
    fn pick(&mut self, at: &str, label: &str) -> Vec<Action> {
        assert!(self.click(at).is_empty(), "{at}");
        self.frame(vec![]);
        // As large as the window: a menu near its lower end is moved up.
        let mut bars = Driver::sized(&self.editor, [1700, 1100], 1.0);
        assert!(bars.open_panel_menu(&mut self.editor), "{at}: no menu");
        let mut actions = bars.pick_open(&mut self.editor, label);
        actions.extend(self.rest());
        actions
    }
    fn rest(&mut self) -> Vec<Action> {
        (0..4).flat_map(|_| self.frame(vec![])).collect()
    }
    /// Types `text` over the value of the field `at`.
    fn type_into(&mut self, at: &str, text: &str) -> Vec<Action> {
        let mut actions = self.click(at);
        actions.extend(self.frame(vec![]));
        actions.extend(self.frame(vec![Event::Text(text.into())]));
        actions
    }
    fn enter(&mut self) -> Vec<Action> {
        let mut actions = self.frame(vec![Event::Key {
            key: egui::Key::Enter,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        }]);
        actions.extend(self.rest());
        actions
    }
    fn select(&mut self, widget: &str) {
        let known = self.editor.run_command_with("ui.select", Some(widget));
        assert!(known.unwrap().is_empty() && !self.editor.error);
        self.rest();
    }
    /// The menu the field `at` opens: what it offers.
    fn offers(&mut self, at: &str) -> Vec<String> {
        assert!(self.click(at).is_empty(), "{at}");
        self.frame(vec![]);
        let menu = self.editor.panel_menu.take().expect("a menu");
        let items = (menu.items)(&self.editor);
        items
            .into_iter()
            .map(|item| item.label.to_string())
            .collect()
    }
    fn widget(&self, id: &str) -> serde_json::Value {
        let doc = &self.world().resources["ui.document"];
        let all = doc["widgets"].as_array().unwrap();
        all.iter().find(|w| w["id"] == id).unwrap().clone()
    }
    fn commit(&mut self, actions: Vec<Action>) -> Vec<Edit> {
        let [Action::Write {
            request: Request::Apply { edits, .. },
            ..
        }] = actions.as_slice()
        else {
            panic!("expected exactly one write, got {}", actions.len());
        };
        let edits = edits.clone();
        let previous = self.editor.rev;
        self.store
            .execute(Request::Apply {
                expected_rev: None,
                edits: edits.clone(),
            })
            .unwrap();
        let (rev, world) = self.store.current().unwrap();
        self.editor.update(rev, world, true);
        self.editor.record_apply(previous);
        self.frame(vec![]);
        self.frame(vec![]);
        edits
    }
    fn world(&self) -> World {
        self.store.current().unwrap().1
    }
    fn shows(&self, text: &str) -> bool {
        self.shown.iter().any(|t| t.contains(text))
    }
}

/// Demo step 6: drag 好感度 (the `affection` progress) from top-left to top-right, switch it to
/// the `value` style, add enter fade-in + number roll, preview zh-TW / en.
#[test]
fn demo_step_six_drag_style_effects_and_locales_match_acl() {
    let start = town();
    let mut h = Harness::new(start.clone());
    // The canvas draws the document with the game's code: zh-TW by default.
    assert!(h.shows("中央廣場"), "{:?}", h.shown);
    let from = h.rect("ui_canvas:affection").center();
    let to = h.rect("ui_cell:top_right").center();
    assert!(h.rect("ui_cell:top_left").contains(from));
    // Drag: nothing is written while the button is held; one write on release.
    assert!(h
        .frame(vec![Event::PointerMoved(from), press(from, true)])
        .is_empty());
    for step in 1..=10 {
        let at = from + (to - from) * (step as f32 / 10.0);
        assert!(
            h.frame(vec![Event::PointerMoved(at)]).is_empty(),
            "step {step}"
        );
    }
    let release = h.frame(vec![press(to, false)]);
    h.commit(release);
    let moved = acl(&start, "ui place affection top_right");
    assert_eq!(h.world(), moved);
    // The canvas follows: the bar is now in the top-right cell.
    assert!(h
        .rect("ui_cell:top_right")
        .contains(h.rect("ui_canvas:affection").center()));
    // Select it, then the Style dropdown.
    assert!(h.click("ui_canvas:affection").is_empty());
    let styled = h.pick("ui_editor:style", "value");
    h.commit(styled);
    let valued = acl(&moved, "ui style affection value");
    assert_eq!(h.world(), valued);
    // The value style shows the number next to the bar.
    assert!(h.shows("0 / 100"), "{:?}", h.shown);
    // Add effect: fade_in (the default kind), then number_roll.
    let added = h.click("ui_editor:add_effect");
    h.commit(added);
    let faded = acl(&valued, "ui effect add affection.fade_in affection fade_in");
    assert_eq!(h.world(), faded);
    assert!(faded.systems.iter().any(|s| s == "ui.effects"));
    assert!(h.pick("ui_editor:new_kind", "number_roll").is_empty());
    let added = h.click("ui_editor:add_effect");
    h.commit(added);
    let rolled = acl(
        &faded,
        "ui effect add affection.number_roll affection number_roll",
    );
    assert_eq!(h.world(), rolled);
    // Preview plays both: half way through the 60-step roll (ease_out) it shows 75 / 100
    // (the authored value is 0, so the preview rolls to the bar's end).
    h.click("ui_editor:preview");
    let started = h.time;
    while h.time < started + 0.25 {
        h.frame(vec![]);
    }
    assert!(
        h.shown
            .iter()
            .any(|t| t.ends_with(" / 100") && t != "0 / 100"),
        "{:?}",
        h.shown
    );
    while h.time < started + 1.0 {
        h.frame(vec![]);
    }
    assert!(h.shows("0 / 100"));
    // Locale switch is a view change only (no write); the canvas shows English.
    assert!(h.click("ui_locale:en").is_empty());
    h.frame(vec![]);
    assert!(
        h.shows("Central Plaza") && !h.shows("中央廣場"),
        "{:?}",
        h.shown
    );
    assert!(h.click("ui_locale:zh-TW").is_empty());
    h.frame(vec![]);
    assert!(h.shows("中央廣場"));
    // Nameplate preview.
    assert!(h.shows("露米 ♥"), "{:?}", h.shown);
    // The preview was built once per revision, not per frame.
    let builds = h.editor.ui_editor.builds;
    for _ in 0..20 {
        h.frame(vec![]);
    }
    assert_eq!(h.editor.ui_editor.builds, builds);
}

#[test]
fn effect_form_button_command_and_removal_match_acl() {
    let start = acl(
        &town(),
        "ui effect add coins.pulse coins pulse\nui place affection top_right",
    );
    let mut h = Harness::new(start.clone());
    assert!(h.click("ui_canvas:coins").is_empty());
    assert!(h.click("ui_effect:coins.pulse").is_empty());
    h.rest();
    // Trigger dropdown: on event (the first declared event is chosen).
    let on = h.pick("effect:/on", "event");
    h.commit(on);
    let first = start.resources["behavior.program"]["events"]
        .as_object()
        .unwrap()
        .keys()
        .next()
        .unwrap()
        .clone();
    let expected = acl(
        &start,
        &format!("ui effect set coins.pulse on=event event={first}"),
    );
    assert_eq!(h.world(), expected);
    // Remove it with the row's x.
    let removed = h.click("ui_effect_remove:coins.pulse");
    h.commit(removed);
    assert_eq!(h.world(), acl(&expected, "ui effect remove coins.pulse"));
    // Button command picker on an emote button.
    assert!(h.click("ui_canvas:emote_wave").is_empty());
    let picked = h.pick("form:/command/event", "emote_bow");
    let edits = h.commit(picked);
    assert_eq!(edits.len(), 1);
    assert_eq!(
        h.world(),
        acl(
            &acl(&expected, "ui effect remove coins.pulse"),
            "ui button emote_wave emit emote_bow"
        )
    );
}

/// Canvas zoom: the wheel zooms around the pointer, middle-drag pans, `ui.zoom` and the
/// readout button; none of it writes. Drags at 200 % and 50 % move the document point by the
/// screen delta / scale and commit exactly one `ui place` each.
#[test]
fn zoomed_canvas_drags_in_document_pixels_and_zoom_is_view_only() {
    let start = town();
    let mut h = Harness::new(start.clone());
    let view = h.rect("ui_editor:view");
    assert_eq!(h.rect("ui_editor:canvas"), view, "100 % = fit to the tab");
    let fit = view.width() / 1280.0;
    let wheel = |dy: f32| Event::MouseWheel {
        unit: egui::MouseWheelUnit::Point,
        delta: vec2(0.0, dy),
        modifiers: Modifiers::NONE,
    };
    let to_screen = |canvas: Rect, scale: f32, x: f32, y: f32| canvas.min + vec2(x, y) * scale;
    // Wheel 2x over the affection bar: it stays under the pointer.
    let at = h.rect("ui_canvas:affection").center();
    assert!(h.frame(vec![Event::PointerMoved(at)]).is_empty());
    assert!(h.frame(vec![wheel(2.0f32.ln() / 0.003)]).is_empty());
    h.frame(vec![]);
    assert!((h.editor.ui_editor.zoom() - 2.0).abs() < 1e-3);
    let canvas = h.rect("ui_editor:canvas");
    assert!((canvas.width() - 2.0 * view.width()).abs() < 0.5);
    assert_eq!(h.rect("ui_editor:view"), view, "the view does not move");
    assert!(h.rect("ui_canvas:affection").center().distance(at) < 2.0);
    // Drag at 200 % into the top cell: document delta = screen delta / (fit * 2).
    let scale = fit * 2.0;
    let target = to_screen(canvas, scale, 470.0, 100.0);
    assert!(view.contains(target), "{target:?} outside {view:?}");
    assert!(h
        .frame(vec![Event::PointerMoved(at), press(at, true)])
        .is_empty());
    for step in 1..=10 {
        let p = at + (target - at) * (step as f32 / 10.0);
        assert!(h.frame(vec![Event::PointerMoved(p)]).is_empty());
        let delta = h.editor.ui_editor.drag_doc_delta().unwrap();
        let expected = (p - at) / scale;
        assert!(
            (delta - expected).length() < 1e-3,
            "{delta:?} != {expected:?}"
        );
    }
    let released = h.frame(vec![press(target, false)]);
    assert!(h.editor.ui_editor.drag_doc_delta().is_none());
    h.commit(released);
    let top = acl(&start, "ui place affection top");
    assert_eq!(h.world(), top);
    // Middle-drag pans the canvas (the view stays), without a write.
    let canvas = h.rect("ui_editor:canvas");
    let grab = view.center();
    let middle = |pos: Pos2, pressed: bool| Event::PointerButton {
        pos,
        button: PointerButton::Middle,
        pressed,
        modifiers: Modifiers::NONE,
    };
    let mut actions = h.frame(vec![Event::PointerMoved(grab), middle(grab, true)]);
    for step in 1..=4 {
        actions.extend(h.frame(vec![Event::PointerMoved(
            grab + vec2(-10.0, 8.0) * step as f32,
        )]));
    }
    actions.extend(h.frame(vec![middle(grab + vec2(-40.0, 32.0), false)]));
    actions.extend(h.frame(vec![]));
    assert!(actions.is_empty());
    let panned = h.rect("ui_editor:canvas");
    assert!((panned.min - canvas.min - vec2(-40.0, 32.0)).length() < 0.5);
    assert_eq!(h.rect("ui_editor:view"), view);
    // 50 % (command, around the view's center): drag the bar to the top-right cell.
    assert!(h
        .editor
        .run_command_with("ui.zoom", Some("50%"))
        .unwrap()
        .is_empty());
    h.frame(vec![]);
    assert_eq!(h.editor.ui_editor.zoom(), 0.5);
    let canvas = h.rect("ui_editor:canvas");
    let scale = fit * 0.5;
    assert!((canvas.width() - 0.5 * view.width()).abs() < 0.5);
    let from = h.rect("ui_canvas:affection").center();
    let target = to_screen(canvas, scale, 1100.0, 100.0);
    assert!(view.contains(target) && canvas.contains(target));
    assert!(h
        .frame(vec![Event::PointerMoved(from), press(from, true)])
        .is_empty());
    for step in 1..=10 {
        let p = from + (target - from) * (step as f32 / 10.0);
        assert!(h.frame(vec![Event::PointerMoved(p)]).is_empty());
        let delta = h.editor.ui_editor.drag_doc_delta().unwrap();
        let expected = (p - from) / scale;
        assert!(
            (delta - expected).length() < 1e-3,
            "{delta:?} != {expected:?}"
        );
    }
    let released = h.frame(vec![press(target, false)]);
    let edits = h.commit(released);
    assert_eq!(edits.len(), 1);
    assert_eq!(h.world(), acl(&top, "ui place affection top_right"));
    // Limits, arguments and the readout (= fit); none of it writes.
    let center = view.center();
    let mut actions = h.frame(vec![Event::PointerMoved(center)]);
    for _ in 0..12 {
        actions.extend(h.frame(vec![wheel(-400.0)]));
    }
    assert!(actions.is_empty());
    assert_eq!(h.editor.ui_editor.zoom(), super::ui_editor::ZOOM_MIN);
    for _ in 0..10 {
        h.editor.run_command_with("ui.zoom", Some("in")).unwrap();
    }
    assert_eq!(h.editor.ui_editor.zoom(), super::ui_editor::ZOOM_MAX);
    for bad in ["3", "10%", "big", "nan"] {
        assert!(
            h.editor.run_command_with("ui.zoom", Some(bad)).is_err(),
            "{bad}"
        );
    }
    assert!(h.click("ui_editor:zoom").is_empty());
    assert_eq!(h.editor.ui_editor.zoom(), 1.0, "the readout fits");
    h.frame(vec![]);
    assert_eq!(h.rect("ui_editor:canvas"), view);
    h.editor.run_command_with("ui.zoom", Some("1.5")).unwrap();
    h.editor.run_command_with("ui.zoom", Some("fit")).unwrap();
    h.frame(vec![]);
    assert_eq!(h.rect("ui_editor:canvas"), view);
    assert_eq!(h.world(), acl(&top, "ui place affection top_right"));
    // Registered like graph.zoom; without an argument it only shows the tab.
    assert!(super::commands::command("ui.zoom").is_some());
    assert!(h
        .editor
        .run_command_with("ui.zoom", None)
        .unwrap()
        .is_empty());
}

#[test]
fn missing_strings_are_counted_per_locale() {
    let mut world = town();
    let doc = world.resources.get_mut("ui.document").unwrap();
    doc["catalogs"]["en"]["title"] = serde_json::json!("");
    doc["catalogs"]["en"]["town"] = serde_json::json!("town");
    let mut h = Harness::new(world);
    assert!(h.editor.panels.says("ui_editor", "no missing strings"));
    h.click("ui_locale:en");
    h.frame(vec![]);
    assert!(h.editor.panels.says("ui_editor", "2 missing string(s)"));
    // Which ones, under the pointer.
    let at = h.rect("ui_editor:missing").center();
    h.frame(vec![Event::PointerMoved(at)]);
    for _ in 0..60 {
        h.frame(vec![]);
    }
    let tip = h.editor.panels.tooltip("ui_editor");
    assert_eq!(tip.as_deref(), Some("title\ntown"));
}

#[test]
fn the_toolbar_changes_the_view_and_writes_nothing() {
    let mut h = Harness::new(town());
    let wide = h.rect("ui_editor:canvas");
    assert!(h.click("ui_editor:resolution").is_empty());
    let mut bars = super::bars::drive::Driver::sized(&h.editor, [1700, 1100], 1.0);
    assert!(bars.open_panel_menu(&mut h.editor));
    assert_eq!(bars.checked(), ["1280x720 (16:9)"]);
    assert!(bars.pick_open(&mut h.editor, "1024x768 (4:3)").is_empty());
    h.frame(vec![]);
    h.frame(vec![]);
    assert_eq!(h.editor.ui_editor.resolution, 2);
    let ratio = |r: Rect| r.width() / r.height();
    assert!(ratio(h.rect("ui_editor:canvas")) < ratio(wide) - 0.2);
    for hidden in [true, false] {
        assert!(h.click("ui_editor:nameplates").is_empty());
        assert_eq!(h.editor.ui_editor.hide_nameplates, hidden);
        h.frame(vec![]);
    }
    h.editor.run_command_with("ui.zoom", Some("150%")).unwrap();
    h.frame(vec![]);
    h.frame(vec![]);
    let bar = h.rect("ui_editor:resolution");
    assert!(h.editor.panels.says("ui_editor", "150%"));
    assert!(h.click("ui_editor:zoom").is_empty());
    h.frame(vec![]);
    assert!(h.editor.panels.says("ui_editor", "100%"));
    assert_eq!(h.rect("ui_editor:resolution"), bar, "the bar stays");
    // Nothing happens: nothing is drawn.
    h.frame(vec![Event::PointerMoved(Pos2::new(5.0, 5.0))]);
    h.frame(vec![]);
    h.editor.panels.mark_drawn();
    for _ in 0..30 {
        assert!(h.frame(vec![]).is_empty());
    }
    assert!(!h.editor.panels.stale("ui_editor"));
}

#[test]
fn grouped_gauges_hit_the_original_widget_indices() {
    let mut world = town();
    let doc = world.resources.get_mut("ui.document").unwrap();
    let widgets = doc["widgets"].as_array_mut().unwrap();
    let first = widgets.len();
    for (id, when) in [
        ("meter_first", serde_json::json!({"kind":"always"})),
        (
            "meter_hidden",
            serde_json::json!({"kind":"not","condition":{"kind":"always"}}),
        ),
        ("meter_last", serde_json::json!({"kind":"always"})),
    ] {
        widgets.push(
            serde_json::json!({"kind":"progress","id":id,"variable":"coins","max":10,
            "vertical":true,"marks":[0.5],"when":when}),
        );
    }
    assert!(first > 0);
    for id in ["meter_first", "meter_hidden", "meter_last"] {
        doc["regions"][id] = serde_json::json!("left");
    }
    let mut h = Harness::new(world);
    let a = h.rect("ui_canvas:meter_first");
    let b = h.rect("ui_canvas:meter_last");
    assert!(a.right() <= b.left());
    assert_eq!(a.top(), b.top());
    assert!(!h.editor.rects.contains_key("ui_canvas:meter_hidden"));
    assert!(h.click("ui_canvas:meter_last").is_empty());
    assert_eq!(h.editor.ui_editor.selected.as_deref(), Some("meter_last"));
    assert!(h.click("ui_canvas:meter_first").is_empty());
    assert_eq!(h.editor.ui_editor.selected.as_deref(), Some("meter_first"));
}

/// R8 F4: a revision from elsewhere (an agent's unrelated edit) keeps the form value being
/// edited; a revision that changed the same effect drops it with an error naming it.
#[test]
fn a_revision_from_elsewhere_keeps_an_unrelated_ui_editor_draft() {
    let start = acl(&town(), "ui effect add coins.pulse coins pulse");
    let mut h = Harness::new(start.clone());
    assert!(h.click("ui_canvas:coins").is_empty());
    assert!(h.click("ui_effect:coins.pulse").is_empty());
    h.rest();
    let agent = |h: &mut Harness, edit: &str| {
        h.store
            .execute(Request::Acl {
                text: edit.into(),
                preview: false,
                expected_rev: None,
                propose: false,
            })
            .unwrap();
        let (rev, world) = h.store.current().unwrap();
        h.editor.update(rev, world, false);
    };
    // Typed, not committed yet (the form commits when nothing is held or focused).
    assert!(h.type_into("effect:/ticks", "90").is_empty());
    let unsaved = h.editor.ui_unsaved();
    assert_eq!(unsaved.as_deref(), Some("UI Editor effect coins.pulse"));
    h.store
        .apply(
            None,
            vec![Edit::set("title", serde_json::json!("AI title"))],
        )
        .unwrap();
    let (rev, world) = h.store.current().unwrap();
    h.editor.update(rev, world, false);
    assert!(h.frame(vec![]).is_empty());
    let kept = h.enter();
    h.commit(kept);
    assert_eq!(
        h.world().resources["ui.document"]["effects"]
            .as_array()
            .unwrap()
            .iter()
            .find(|e| e["id"] == "coins.pulse")
            .unwrap()["ticks"],
        90
    );
    assert_eq!(h.world().title, "AI title");
    // The same effect changed elsewhere: the draft is not written over it.
    h.rest();
    h.editor.saving = 1;
    assert!(h.type_into("effect:/ticks", "240").is_empty());
    assert!(h.enter().is_empty(), "a write is on its way");
    h.editor.saving = 0;
    agent(&mut h, "ui effect set coins.pulse ticks=60");
    assert!(h.rest().is_empty());
    assert!(
        h.editor.error && h.editor.status.contains("coins.pulse"),
        "{}",
        h.editor.status
    );
}

/// Plan M3: the canvas draws panels with the document's reference scale, so a panel widget
/// sits at the same fraction of the canvas at 1280x720 and 1920x1080 (16:9 both), and the
/// canvas rects it reports are where it is drawn.
#[test]
fn canvas_panels_scale_with_the_reference_screen() {
    let mut h = Harness::new(town());
    // A grid settles its column widths over a frame and an anchored area is placed from its
    // previous size: let both settle before measuring.
    h.frame(vec![]);
    h.frame(vec![]);
    let fraction = |h: &Harness, key: &str| {
        let canvas = h.rect("ui_editor:canvas");
        let r = h.rect(key);
        [
            (r.min.x - canvas.min.x) / canvas.width(),
            (r.min.y - canvas.min.y) / canvas.height(),
            r.width() / canvas.width(),
            r.height() / canvas.height(),
        ]
    };
    let small = fraction(&h, "ui_canvas:emote_wave");
    let line_small = fraction(&h, "ui_canvas:line");
    h.editor
        .run_command_with("ui.resolution", Some("1920x1080"))
        .unwrap();
    h.frame(vec![]);
    h.frame(vec![]);
    let large = fraction(&h, "ui_canvas:emote_wave");
    let line_large = fraction(&h, "ui_canvas:line");
    for (a, b) in [(small, large), (line_small, line_large)] {
        for k in 0..4 {
            assert!((a[k] - b[k]).abs() < 0.002, "{a:?} vs {b:?}");
        }
    }
    // The emote grid is on the right half, the dialog line in the lower part.
    assert!(
        small[0] > 0.5 && line_small[1] > 0.6,
        "{small:?} {line_small:?}"
    );
}

/// Plan M5: template instances (the shipped town's emote buttons) draw on the canvas by the
/// game's code but are edited through their template / use, so they cannot be picked or
/// dragged; authored widgets still can.
#[test]
fn template_instances_draw_but_are_not_selectable_on_the_canvas() {
    let mut h = Harness::new(raw_town());
    h.frame(vec![]);
    assert!(
        h.shows("揮手"),
        "the emote buttons are drawn: {:?}",
        h.shown
    );
    assert!(
        !h.editor.rects.contains_key("ui_canvas:emote_wave"),
        "an instance is not a canvas target"
    );
    assert!(h.editor.rects.contains_key("ui_canvas:affection"));
}

/// Plan M7 (demo step 7): drag the dialog panel and resize it from its edge handle on the
/// canvas; each release writes one revision equal to the ACL `ui panel` line, positions snap
/// to 8 reference pixels, and nothing is written while the pointer is held.
#[test]
fn dragging_and_resizing_a_panel_on_the_canvas_matches_acl() {
    let start = town();
    let mut h = Harness::new(start.clone());
    h.frame(vec![]);
    h.frame(vec![]);
    let view = h.rect("ui_editor:view");
    let fit = view.width() / 1280.0; // the town reference is 1280x720 = the default canvas
    let drag = |h: &mut Harness, from: Pos2, by: egui::Vec2| -> Vec<Action> {
        assert!(h
            .frame(vec![Event::PointerMoved(from), press(from, true)])
            .is_empty());
        for step in 1..=8 {
            let p = from + by * (step as f32 / 8.0);
            assert!(
                h.frame(vec![Event::PointerMoved(p)]).is_empty(),
                "no write while held"
            );
        }
        h.frame(vec![press(from + by, false)])
    };
    // Move: (+40, -40) document pixels from the dialog's centre; at=0,-14 -> 40,-54 -> snapped.
    let dialog = h.rect("ui_panel:dialog");
    let moved = drag(&mut h, dialog.center(), vec2(40.0, -40.0) * fit);
    h.commit(moved);
    assert_eq!(h.editor.ui_editor.selected_panel.as_deref(), Some("dialog"));
    let step1 = acl(
        &start,
        "ui panel dialog bottom at=40,-56 width=900 style=dialog widgets=speaker,line,choices",
    );
    assert_eq!(h.world(), step1);
    // Resize from the right handle (+30 px): a centred panel grows on both sides, 900 -> 960.
    h.frame(vec![]);
    let handle = h.rect("ui_panel_handle:dialog");
    let resized = drag(&mut h, handle.center(), vec2(30.0, 0.0) * fit);
    h.commit(resized);
    assert_eq!(
        h.world(),
        acl(
            &step1,
            "ui panel dialog bottom at=40,-56 width=960 style=dialog widgets=speaker,line,choices",
        )
    );
}

/// Plan M7: the selected panel's style (padding / corner steps) and its frame's nine-slice
/// margins (guides dragged on the frame image) edit through the same ops as ACL, one
/// revision per click / release.
#[test]
fn panel_style_steps_and_nine_slice_guides_match_acl() {
    let start = town();
    let mut h = Harness::new(start.clone());
    h.frame(vec![]);
    h.frame(vec![]);
    // A click (no movement) selects the panel and writes nothing.
    let at = h.rect("ui_panel:dialog").center();
    assert!(h
        .frame(vec![Event::PointerMoved(at), press(at, true)])
        .is_empty());
    assert!(h.frame(vec![press(at, false)]).is_empty());
    h.frame(vec![]);
    assert_eq!(h.editor.ui_editor.selected_panel.as_deref(), Some("dialog"));
    // With a widget selected too its form has the room, until the frame is asked for.
    assert!(h.editor.rects.contains_key("ui_slice:box"));
    h.select("line");
    assert!(h.editor.rects.contains_key("form:/binding"));
    assert!(!h.editor.rects.contains_key("ui_slice:box"));
    assert!(h.click("ui_slice:shown").is_empty());
    h.rest();
    // Left guide 32 -> 40 source pixels (the guides are only grabbed where the panel shows
    // them: a press outside the visible part of the scrolling panel is ignored).
    h.frame(vec![]);
    let zoom = h.rect("ui_slice:box").width() / 96.0;
    let from = h.rect("ui_slice:left").center();
    let to = from + vec2(8.0 * zoom, 0.0);
    assert!(h
        .frame(vec![Event::PointerMoved(from), press(from, true)])
        .is_empty());
    for step in 1..=6 {
        let p = from + (to - from) * (step as f32 / 6.0);
        assert!(
            h.frame(vec![Event::PointerMoved(p)]).is_empty(),
            "no write while held"
        );
    }
    h.frame(vec![]);
    assert!(
        h.editor.panels.says("ui_panel", "slice 40 32 32 32 px"),
        "the guide follows the pointer"
    );
    let released = h.frame(vec![press(to, false)]);
    h.commit(released);
    let step1 = acl(&start, "ui frame dialog dialog 40 32 32 32");
    assert_eq!(h.world(), step1);
    // Padding + (26 -> 28).
    let padded = h.click("ui_style:padding:+");
    h.commit(padded);
    assert_eq!(
        h.world(),
        acl(&step1, "ui panelstyle dialog padding=28 frame=dialog")
    );
}

/// What a button does is picked by kind; one that is not filled in yet is kept, not written.
#[test]
fn a_command_is_filled_in_field_by_field() {
    let start = town();
    let mut h = Harness::new(start.clone());
    h.select("emote_wave");
    let opened = h.pick("form:/command", "open");
    h.commit(opened);
    // The first page there is.
    let page = acl(&start, "ui button emote_wave open pause");
    assert_eq!(h.world(), page);
    let closed = h.pick("form:/command", "close");
    h.commit(closed);
    let close = acl(&page, "ui button emote_wave close");
    assert_eq!(h.world(), close);
    assert_eq!(
        h.offers("form:/command/page"),
        ["(the top one)", "pause", "settings"]
    );
    let settings = h.pick("form:/command/page", "settings");
    h.commit(settings);
    let close = acl(&close, "ui button emote_wave close settings");
    assert_eq!(h.world(), close);
    // Nothing can be chosen before it says what.
    assert!(h.pick("form:/command", "choose").is_empty());
    assert!(h.editor.rects.contains_key("ui_editor:refused"));
    assert!(h.editor.ui_unsaved().is_some() && !h.editor.error);
    assert!(h.rest().is_empty(), "asked once");
    assert_eq!(h.world(), close);
    // Another edit is tried again.
    let setting = h.pick("form:/command", "setting");
    h.commit(setting);
    assert!(!h.editor.rects.contains_key("ui_editor:refused"));
    assert_eq!(h.widget("emote_wave")["command"]["value"], 1.0);
    let vsync = h.pick("form:/command/key", "display.vsync");
    h.commit(vsync);
    let want = serde_json::json!({"kind":"setting","key":"display.vsync","value":true});
    assert_eq!(h.widget("emote_wave")["command"], want);
    // Left unfinished, it is said to be lost.
    assert!(h.pick("form:/command", "choose").is_empty());
    assert!(h.click("ui_editor:deselect").is_empty());
    assert!(h.editor.error && h.editor.status.contains("emote_wave"));
    assert!(h.editor.ui_unsaved().is_none());
}

/// Fields a widget leaves out are shown, and leave again: the widget is as it was.
#[test]
fn a_widget_shows_what_it_leaves_out() {
    let start = town();
    let mut h = Harness::new(start.clone());
    h.select("affection");
    let was = h.widget("affection");
    assert!(was.get("label").is_none() && was.get("vertical").is_none());
    let labelled = h.pick("form:/label", "affection_label");
    h.commit(labelled);
    let labels = acl(
        &start,
        r#"set widgets[id=affection] /label "affection_label""#,
    );
    assert_eq!(h.world(), labels);
    let bare = h.pick("form:/label", "(none)");
    h.commit(bare);
    let whole = format!("ui widget affection {was}");
    assert_eq!(h.world(), acl(&labels, &whole));
    assert_eq!(h.widget("affection"), was);
    // The lines across it increase.
    for want in [serde_json::json!([0.5]), serde_json::json!([0.5, 0.75])] {
        let mut added = h.click("form:add:/marks");
        added.extend(h.rest());
        h.commit(added);
        assert_eq!(h.widget("affection")["marks"], want);
    }
    // Its id is not a field.
    assert!(!h.editor.rects.contains_key("form:/id"));
}

/// Another kind of effect starts with its own amounts; what is typed is not lost when
/// something else is opened.
#[test]
fn an_effect_has_the_fields_of_its_kind() {
    let start = acl(
        &town(),
        "ui effect add coins.slide coins slide_in ticks=9 amount=20\nui effect add coins.pulse coins pulse",
    );
    let mut h = Harness::new(start.clone());
    h.select("coins");
    assert!(h.click("ui_effect:coins.slide").is_empty());
    h.rest();
    assert!(h.editor.rects.contains_key("effect:/direction"));
    assert!(
        !h.offers("effect:/on").contains(&"when".into()),
        "it has no condition"
    );
    let kind = h.pick("effect:/kind", "scale_in");
    h.commit(kind);
    let mut want = acl(
        &start,
        "ui effect remove coins.slide\nui effect remove coins.pulse",
    );
    want = acl(
        &want,
        "ui effect add coins.slide coins scale_in\nui effect add coins.pulse coins pulse",
    );
    assert_eq!(h.world().resources, want.resources);
    assert!(!h.editor.rects.contains_key("effect:/direction"));
    // Typed, then another effect is opened: written first.
    let mut actions = h.type_into("effect:/amount", "2");
    actions.extend(h.click("ui_effect:coins.pulse"));
    actions.extend(h.rest());
    h.commit(actions);
    let want = acl(&want, "ui effect set coins.slide amount=2");
    assert_eq!(h.world(), want);
    assert_eq!(h.editor.ui_editor.effect.as_deref(), Some("coins.pulse"));
    // The same while a write is on its way.
    h.editor.saving = 1;
    let mut actions = h.type_into("effect:/amount", "0.5");
    actions.extend(h.click("ui_effect:coins.slide"));
    h.editor.saving = 0;
    actions.extend(h.rest());
    h.commit(actions);
    let want = acl(&want, "ui effect set coins.pulse amount=0.5");
    assert_eq!(h.world(), want);
    assert!(h.click("ui_effect:coins.pulse").is_empty() && h.rest().is_empty());
    // The other way round: a command, not a click.
    let mut actions = h.type_into("effect:/ticks", "48");
    actions.extend(h.click("ui_canvas:quest"));
    actions.extend(h.rest());
    h.commit(actions);
    assert_eq!(h.world(), acl(&want, "ui effect set coins.pulse ticks=48"));
}

/// Both are edited while a write is on its way, then something else is selected: neither edit
/// is written over the other.
#[test]
fn two_edits_that_wait_are_both_written() {
    let start = acl(
        &town(),
        "ui effect add emote_wave.fade_in emote_wave fade_in",
    );
    let mut h = Harness::new(start.clone());
    h.select("emote_wave");
    assert!(h.click("ui_effect:emote_wave.fade_in").is_empty());
    h.rest();
    h.editor.saving = 1;
    assert!(h.pick("form:/command/event", "emote_bow").is_empty());
    assert!(h.type_into("effect:/ticks", "48").is_empty());
    assert!(h.enter().is_empty());
    let actions = h.click("ui_editor:deselect");
    h.editor.saving = 0;
    h.commit(super::coalesce(actions));
    let want = acl(
        &start,
        "ui button emote_wave emit emote_bow\nui effect set emote_wave.fade_in ticks=48",
    );
    assert_eq!(h.world(), want);
}

/// The list without a selection, the region, and Play, where nothing is edited.
#[test]
fn the_widgets_are_listed_and_only_shown_in_play() {
    let start = town();
    let mut h = Harness::new(start.clone());
    assert!(h.click("ui_widget:title").is_empty());
    h.rest();
    assert_eq!(h.editor.ui_editor.selected.as_deref(), Some("title"));
    let placed = h.pick("ui_editor:region", "(bottom panel)");
    h.commit(placed);
    let none = acl(&start, "ui place title none");
    assert_eq!(h.world(), none);
    let placed = h.pick("ui_editor:region", "top_right");
    h.commit(placed);
    assert_eq!(h.world(), acl(&none, "ui place title top_right"));
    assert!(
        h.pick("ui_editor:region", "top_right").is_empty(),
        "it is there"
    );
    h.editor.previewing = true;
    h.rest();
    for at in [
        "ui_editor:region",
        "ui_editor:style",
        "form:/binding",
        "ui_editor:add_effect",
    ] {
        assert!(h.click(at).is_empty(), "{at}");
        assert!(h.editor.panel_menu.is_none(), "{at}");
    }
    assert!(h.click("ui_editor:deselect").is_empty());
    assert!(h.editor.ui_editor.selected.is_none());
    h.editor.ui_editor.selected_panel = Some("dialog".into());
    h.rest();
    assert!(h.click("ui_style:padding:+").is_empty() && h.rest().is_empty());
    let from = h.rect("ui_slice:left").center();
    let to = from + vec2(30.0, 0.0);
    h.frame(vec![Event::PointerMoved(from), press(from, true)]);
    h.frame(vec![Event::PointerMoved(to)]);
    assert!(h.frame(vec![press(to, false)]).is_empty() && h.rest().is_empty());
}

/// The canvas has the pictures the document draws, as the runtime has them now, and is drawn
/// anew only when the document looks different.
#[test]
fn the_canvas_follows_the_pictures_and_is_drawn_only_when_it_changes() {
    let mut h = Harness::new(raw_town());
    let scene = |h: &Harness| h.editor.ui_editor.hud.as_ref().unwrap().scene.clone();
    let kept = |h: &Harness| h.editor.ui_editor.hud.as_ref().unwrap().kept();
    let waiting = |h: &Harness| h.editor.panels.images().waiting().0;
    h.rest();
    let all = h.editor.ui_editor.images.len();
    let count = kept(&h);
    // The frames of a button under the pointer or held are not drawn here.
    assert!(count > 0 && count < all, "{count} of {all}");
    let others = waiting(&h) - count;
    let before = scene(&h);
    h.rest();
    assert!(scene(&h) == before && kept(&h) == count);
    // Another picture under the same name.
    let g = h.runtime.state.gameplay.as_mut().unwrap();
    for image in g.images.values_mut() {
        let mut other = (**image).clone();
        other.key.push_str("#2");
        *image = std::sync::Arc::new(other);
    }
    h.rest();
    assert!(scene(&h) != before);
    assert_eq!((kept(&h), waiting(&h)), (count, others + count));
    // The pointer over a widget changes only the marks over the document.
    h.editor.panels.mark_drawn();
    let at = h.rect("ui_canvas:affection").center();
    h.frame(vec![Event::PointerMoved(at)]);
    assert!(h.editor.panels.stale("ui_canvas_marks"));
    assert!(!h.editor.panels.stale("ui_canvas") && !h.editor.panels.stale("ui_nameplates"));
}

/// What is drawn on top is what a press takes, whatever the order in the document.
#[test]
fn a_press_on_the_canvas_takes_what_is_drawn_on_top() {
    for (over, under) in [("coins", "affection"), ("affection", "coins")] {
        let mut world = town();
        let doc = world.resources.get_mut("ui.document").unwrap();
        doc["regions"].as_object_mut().unwrap().remove("affection");
        doc["regions"].as_object_mut().unwrap().remove("coins");
        for (z, id) in [(9, over), (8, under)] {
            doc["panels"]
                .as_array_mut()
                .unwrap()
                .push(serde_json::json!({
                    "id": format!("box_{id}"), "anchor": "center", "z": z, "children": [id],
                }));
        }
        let mut h = Harness::new(world);
        let (a, b) = (h.rect("ui_canvas:coins"), h.rect("ui_canvas:affection"));
        let both = a.intersect(b);
        assert!(both.width() > 4.0 && both.height() > 4.0, "{a:?} {b:?}");
        let at = both.center();
        h.frame(vec![Event::PointerMoved(at), press(at, true)]);
        h.frame(vec![press(at, false)]);
        assert_eq!(h.editor.ui_editor.selected.as_deref(), Some(over));
        assert_eq!(
            h.editor.ui_editor.selected_panel,
            Some(format!("box_{over}"))
        );
    }
}

/// A document the game's HUD refuses says why, is not tried every frame, and can be mended.
#[test]
fn the_canvas_says_why_a_document_cannot_be_drawn() {
    let good = town();
    let mut h = Harness::new(good.clone());
    h.rect("ui_canvas:coins");
    let mut bad = good.clone();
    let all = &mut bad.resources.get_mut("ui.document").unwrap()["widgets"];
    let mut text = all[0].clone();
    text["id"] = "axiom.session.save".into();
    all.as_array_mut().unwrap().push(text);
    let rev = h.editor.rev;
    h.editor.update(rev + 1, bad, true);
    h.rest();
    let tries = |h: &Harness| h.editor.ui_editor.hud.as_ref().unwrap().tries;
    let before = tries(&h);
    h.rest();
    assert_eq!(tries(&h), before);
    assert!(h.shows("cannot draw this document") && !h.shows("中央廣場"));
    assert!(!h.editor.rects.contains_key("ui_canvas:coins"));
    h.editor.update(rev + 2, good, true);
    h.rest();
    h.rect("ui_canvas:coins");
    assert!(h.shows("中央廣場") && !h.shows("cannot draw this document"));
}

/// A panel in a panel is placed by the one around it: only that one can be moved.
#[test]
fn a_panel_in_a_panel_is_no_target_on_the_canvas() {
    let mut world = town();
    let doc = world.resources.get_mut("ui.document").unwrap();
    doc["regions"].as_object_mut().unwrap().remove("coins");
    for (id, child) in [("outer_box", "inner_box"), ("inner_box", "coins")] {
        let panel = serde_json::json!({"id": id, "anchor": "center", "children": [child]});
        doc["panels"].as_array_mut().unwrap().push(panel);
    }
    let h = Harness::new(world);
    let outer = h.rect("ui_panel:outer_box");
    assert!(outer.contains_rect(h.rect("ui_canvas:coins")));
    assert!(!h.editor.rects.contains_key("ui_panel:inner_box"));
}

/// Only what pulses keeps the editor drawing.
#[test]
fn a_flashing_bar_flashes_on_the_canvas() {
    let mut world = town();
    let widgets = &mut world.resources.get_mut("ui.document").unwrap()["widgets"];
    let all = widgets.as_array_mut().unwrap();
    let bar = all.iter_mut().find(|w| w["id"] == "affection").unwrap();
    bar["flash"] = serde_json::json!({"at": 0.0, "hz": 1.0});
    let mut scenes = vec![];
    for world in [town(), world] {
        let mut h = Harness::new(world);
        h.rest();
        let before = h.editor.ui_editor.hud.as_ref().unwrap().scene.clone();
        for _ in 0..15 {
            h.frame(vec![]);
        }
        let hud = h.editor.ui_editor.hud.as_ref().unwrap();
        scenes.push((hud.pulses(), hud.scene != before));
        let causes = h.ctx.repaint_causes();
        let here = causes.iter().any(|c| c.file.ends_with("ui_editor.rs"));
        assert_eq!(here, hud.pulses(), "{causes:?}");
    }
    assert_eq!(scenes, [(false, false), (true, true)]);
}

/// Writes `ui_canvas_*.png` to `AXIOM_PANEL_PNG`.
#[test]
fn the_canvas_is_drawn() {
    use super::panel::testing::picture;
    let mut h = Harness::new(raw_town());
    h.rest();
    h.select("affection");
    let shoot = |h: &mut Harness, name: &str| {
        let pixels = picture(&mut h.editor, &h.runtime, name, [1920, 960]);
        assert!(!h.editor.error, "{name}: {}", h.editor.status);
        if let Some(pixels) = pixels {
            assert!(pixels.chunks(4).any(|p| p[..3] != pixels[..3]), "{name}");
        }
        h.rest();
    };
    shoot(&mut h, "ui_canvas_fit");
    h.editor.ui_editor.selected_panel = Some("dialog".into());
    (h.editor.run_command_with("ui.zoom", Some("200%"))).unwrap();
    h.rest();
    shoot(&mut h, "ui_canvas_zoomed");
}

/// Writes `ui_side_*.png` to `AXIOM_PANEL_PNG`.
#[test]
fn the_column_of_the_ui_editor_is_drawn() {
    use super::panel::testing::picture;
    let start = acl(&town(), "ui effect add coins.pulse coins pulse");
    let mut h = Harness::new(start);
    let shoot = |h: &mut Harness, name: &str| {
        let pixels = picture(&mut h.editor, &h.runtime, name, [1920, 960]);
        assert!(!h.editor.error, "{name}: {}", h.editor.status);
        if let Some(pixels) = pixels {
            assert!(pixels.chunks(4).any(|p| p[..3] != pixels[..3]), "{name}");
        }
        h.rest();
    };
    shoot(&mut h, "ui_side_list");
    h.select("coins");
    h.click("ui_effect:coins.pulse");
    shoot(&mut h, "ui_side_effect");
    h.select("emote_wave");
    shoot(&mut h, "ui_side_button");
    h.pick("form:/command", "choose");
    shoot(&mut h, "ui_side_refused");
    h.editor.ui_editor.selected_panel = Some("dialog".into());
    h.rest();
    shoot(&mut h, "ui_side_panel");
}
