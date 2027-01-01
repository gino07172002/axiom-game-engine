//! The Console as an Axiom UI panel (plan M4b): input through the shell, menus over the window, the
//! virtual rows, and the picture of it.
use super::bars::drive::Driver;
use super::debug::{Level, Source};
use super::panel::testing::{draw_shell, read, write_png};
use super::{Action, Dock, Editor};
use crate::ui_shell;
use crate::ui_shell::{pos2, vec2, Event, Key, Modifiers, PointerButton, Pos2, Rect};
use crate::world::{ActionMap, WorldRuntime};
use axiom_core::World;

pub(super) struct Harness {
    pub(super) ctx: ui_shell::Context,
    pub(super) editor: Editor,
    pub(super) runtime: WorldRuntime,
    /// A window over this place.
    pub(super) window: Option<Rect>,
    /// Pixels per point, and whether the shell keeps the keyboard after the last frame.
    pub(super) scale: f32,
    pub(super) keyboard: bool,
    pub(super) screen: ui_shell::Vec2,
}

impl Harness {
    pub(super) fn new() -> Self {
        let lab = include_str!("../../../../content/editor-lab/world.json");
        Self::with(serde_json::from_str(lab).unwrap(), "window.console")
    }
    /// Play of the town, a walk to Lumi: it gives events, narrative steps and state changes.
    pub(super) fn played(window: &str) -> Self {
        let town = concat!(env!("CARGO_MANIFEST_DIR"), "/../../content/axiom-town");
        let registry = crate::installed_registry();
        let package = axiom_core::ContentPackage::load(town, &registry.authoring).unwrap();
        let mut h = Self::with(package.world, window);
        h.editor.previewing = true;
        let walk = [("move_z".to_owned(), 1.0), ("move_x".to_owned(), 0.45)];
        let walk = ActionMap(walk.into_iter().collect());
        for tick in 0..330 {
            let still = ActionMap::default();
            h.runtime.step(if tick < 250 { &walk } else { &still });
            h.editor.debug.collect(&h.runtime, true);
        }
        h.frame();
        h.frame();
        h
    }
    pub(super) fn with(world: World, window: &str) -> Self {
        let runtime = WorldRuntime::new(world.clone(), 1, crate::installed_registry()).unwrap();
        let mut editor = Editor::new(world, 1, None);
        editor.run_command(window).unwrap();
        let mut h = Self {
            ctx: ui_shell::Context::default(),
            editor,
            runtime,
            window: None,
            scale: 1.0,
            keyboard: false,
            screen: vec2(1280.0, 768.0),
        };
        h.frame();
        h.frame();
        assert!(!h.editor.error, "{window}: {}", h.editor.status);
        h
    }
    /// The tab in the whole window.
    pub(super) fn alone(&mut self, tab: &str) {
        let spec = serde_json::json!({"v":1,"main":{"tabs":[tab],"active":0},"windows":[]});
        self.editor.layout.dock = super::layout::from_spec(&spec).unwrap().0;
        self.frame();
        self.frame();
    }
    pub(super) fn output(&mut self, events: Vec<Event>) -> (Vec<Action>, ui_shell::Output) {
        let mut actions = vec![];
        let screen = self.screen;
        let (editor, runtime, window) = (&mut self.editor, &self.runtime, self.window);
        let out = self.ctx.run(
            ui_shell::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, screen)),
                pixels_per_point: self.scale,
                events,
                ..Default::default()
            },
            |ctx| {
                actions = editor.draw(ctx, runtime);
                if let Some(rect) = window {
                    let over = ui_shell::Id::new("over");
                    let layer = ui_shell::LayerId::new(ui_shell::Order::Middle, over);
                    ctx.area(layer, rect, true, |_| {});
                }
            },
        );
        self.keyboard = self.ctx.wants_keyboard_input();
        (actions, out)
    }
    pub(super) fn run(&mut self, events: Vec<Event>) -> Vec<Action> {
        self.output(events).0
    }
    pub(super) fn frame(&mut self) {
        self.run(vec![]);
    }
    pub(super) fn at(&self, key: &str) -> Pos2 {
        self.rects(key).center()
    }
    pub(super) fn rects(&self, key: &str) -> Rect {
        let rect = self.editor.rects.get(key);
        *rect.unwrap_or_else(|| panic!("{key} not drawn"))
    }
    pub(super) fn press(&mut self, at: Pos2, pressed: bool) {
        self.run(vec![
            Event::PointerMoved(at),
            Event::PointerButton {
                pos: at,
                button: PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            },
        ]);
    }
    pub(super) fn click(&mut self, at: Pos2) {
        self.run(vec![Event::PointerMoved(at)]);
        self.press(at, true);
        self.press(at, false);
        self.frame();
    }
    /// A click on what is drawn as `key`, and all that came of it.
    pub(super) fn click_all(&mut self, key: &str) -> Vec<Action> {
        let at = self.at(key);
        let press = |pressed| Event::PointerButton {
            pos: at,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        let mut actions = self.run(vec![Event::PointerMoved(at)]);
        actions.extend(self.run(vec![press(true)]));
        actions.extend(self.run(vec![press(false)]));
        actions.extend(self.run(vec![]));
        actions
    }
    /// Delete in the text field `field`, with the object `selected`, edits the text only.
    /// Outside the field the same key is the editor's.
    pub(super) fn delete_in_a_field_is_no_shortcut(&mut self, field: &str, selected: &str) {
        self.editor.selected = Some(selected.into());
        self.frame();
        self.click(self.at(field));
        self.key(Key::A, Modifiers::COMMAND);
        self.run(vec![Event::Text("ab".into())]);
        self.key(Key::Home, Modifiers::NONE);
        let actions = self.run(vec![key(Key::Delete, true)]);
        assert!(actions.is_empty(), "{field}: {} actions", actions.len());
        self.run(vec![Event::Text("x".into())]);
        self.frame();
        assert_eq!(self.editor.selected.as_deref(), Some(selected), "{field}");
        self.key(Key::Escape, Modifiers::NONE);
        self.frame();
        self.frame();
        self.editor.selected = Some(selected.into());
        self.frame();
        assert!(!self.run(vec![key(Key::Delete, true)]).is_empty());
    }
    pub(super) fn key(&mut self, key: Key, modifiers: Modifiers) {
        self.run(vec![Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        }]);
    }
    pub(super) fn wheel(&mut self, at: Pos2, lines: f32) {
        self.run(vec![Event::PointerMoved(at)]);
        self.run(vec![Event::MouseWheel {
            unit: ui_shell::MouseWheelUnit::Line,
            delta: vec2(0.0, lines),
            modifiers: Modifiers::NONE,
        }]);
    }
    pub(super) fn shows(&self, seq: usize) -> bool {
        let key = format!("console:row:{seq}");
        self.editor.rects.contains_key(&key)
    }
    pub(super) fn log(&mut self, count: usize) {
        for i in 1..=count {
            self.editor.notice(format!("message {i}"));
        }
    }
    pub(super) fn text(&self) -> &str {
        &self.editor.debug.console.text
    }
}

#[test]
fn typing_in_the_filter_filters_and_keeps_the_keyboard() {
    let mut h = Harness::new();
    h.log(3);
    h.frame();
    assert!(!h.keyboard, "the shortcuts have the keys");
    h.click(h.at("console:text"));
    assert!(h.keyboard, "the field has the keys");
    h.run(vec![Event::Text("AGE ".into()), Event::Text("2".into())]);
    assert_eq!(h.text(), "AGE 2");
    h.frame();
    assert!(h.shows(2) && !h.shows(1) && !h.shows(3));
    // Editing keys, the clipboard both ways, and an input method.
    h.key(Key::Backspace, Modifiers::NONE);
    assert_eq!(h.text(), "AGE ");
    h.key(Key::A, Modifiers::COMMAND);
    let (_, out) = h.output(vec![Event::Copy]);
    assert_eq!(out.copied.as_deref(), Some("AGE "));
    assert!(out.ime.is_some());
    h.run(vec![Event::Paste("message 3".into())]);
    assert_eq!(h.text(), "message 3");
    h.key(Key::A, Modifiers::COMMAND);
    h.run(vec![
        Event::Ime(ui_shell::ImeEvent::Preedit("ㄉ".into())),
        Event::Text("d".into()),
    ]);
    assert_eq!(h.text(), "message 3", "nothing while it is composed");
    h.frame();
    assert!(h.editor.panels.says("console", "message 3ㄉ"), "but seen");
    h.run(vec![Event::Ime(ui_shell::ImeEvent::Commit("燈".into()))]);
    assert_eq!(h.text(), "燈");
    // The input method's window is at the caret, not at the field.
    let caret = |h: &mut Harness, key| {
        h.key(key, Modifiers::NONE);
        h.output(vec![]).1.ime.unwrap()
    };
    let (end, home) = (caret(&mut h, Key::End), caret(&mut h, Key::Home));
    assert!(end.rect.contains_rect(end.cursor_rect), "{end:?}");
    assert!(home.cursor_rect.left() + 8.0 < end.cursor_rect.left());
    assert!(end.cursor_rect.width() < 8.0);
    // Composing ends with the keyboard: the next field does not show it.
    h.run(vec![Event::Ime(ui_shell::ImeEvent::Preedit("ㄉ".into()))]);
    h.key(Key::Escape, Modifiers::NONE);
    h.frame();
    h.click(h.at("console:text"));
    h.frame();
    assert!(h.editor.panels.says("console", "燈"));
    // A filter set by a command shows in the field: what is typed next goes on from it.
    let set = |h: &mut Harness, arg| h.editor.run_command_with("console.filter", Some(arg));
    set(&mut h, "text=mess").unwrap();
    h.frame();
    h.key(Key::End, Modifiers::NONE);
    h.run(vec![Event::Text("age".into())]);
    assert_eq!(h.text(), "message");
    // Escape and a press elsewhere give the keyboard back.
    h.key(Key::Escape, Modifiers::NONE);
    h.frame();
    assert!(!h.keyboard);
    h.run(vec![Event::Text("x".into())]);
    assert_eq!(h.text(), "message");
    h.click(h.at("console:text"));
    assert!(h.keyboard);
    h.click(pos2(5.0, 5.0));
    assert!(!h.keyboard);
}

#[test]
fn the_source_menu_opens_over_the_window_and_closes_from_its_button() {
    let mut h = Harness::new();
    let mut d = Driver::new(&h.editor);
    let button = h.at("console:source");
    h.click(button);
    assert!(d.open_panel_menu(&mut h.editor), "a menu was asked for");
    d.pick_open(&mut h.editor, "game");
    assert_eq!(h.editor.debug.console.source, Some(Source::Game));
    h.frame();
    // The press on the button closes the open menu; its click does not open it again.
    h.click(button);
    assert!(d.open_panel_menu(&mut h.editor));
    d.click_at(&h.editor, button.into());
    h.click(button);
    assert!(!d.open_panel_menu(&mut h.editor));
    // The next one does.
    d.click_at(&h.editor, button.into());
    h.click(button);
    assert!(d.open_panel_menu(&mut h.editor));
}

#[test]
fn the_rows_follow_the_end_until_scrolled_and_only_those_on_screen_are_written() {
    let mut h = Harness::new();
    h.log(300);
    h.frame();
    assert!(h.shows(300) && !h.shows(1));
    let shown = (1..=300).filter(|seq| h.shows(*seq)).count();
    assert!((3..60).contains(&shown), "{shown}");
    let at = h.at("console:row:299");
    h.wheel(at, 3.0);
    h.frame();
    assert!(!h.shows(300), "scrolled up");
    let first = |h: &Harness| (1..=400).find(|seq| h.shows(*seq)).unwrap();
    let before = first(&h);
    h.log(20);
    h.frame();
    assert_eq!(first(&h), before, "new rows do not move what is read");
    h.wheel(at, -1000.0);
    h.log(1);
    h.frame();
    assert!(h.shows(321), "at the end it follows again");
    // The scroll bar: a press at its top goes to the first row, dragging down to the last.
    let rows = h.editor.panels.rect("console", "rows").unwrap();
    let bar = |y: f32| pos2(rows.right() - 4.0, y);
    h.run(vec![Event::PointerMoved(bar(rows.top() + 1.0))]);
    h.press(bar(rows.top() + 1.0), true);
    h.frame();
    assert!(h.shows(1));
    h.run(vec![Event::PointerMoved(bar(rows.bottom() + 90.0))]);
    h.press(bar(rows.bottom() + 90.0), false);
    h.frame();
    assert!(h.shows(321));
    h.run(vec![Event::PointerMoved(bar(rows.top()))]);
    h.frame();
    assert!(h.shows(321), "released");
}

#[test]
fn an_idle_panel_is_neither_written_nor_drawn_again() {
    let mut h = Harness::new();
    h.log(300);
    h.run(vec![Event::PointerMoved(pos2(5.0, 5.0))]);
    h.frame();
    h.editor.panels.mark_drawn();
    let fills = h.editor.panels.fills("console");
    for _ in 0..30 {
        h.frame();
    }
    assert!(!h.editor.panels.stale("console"));
    assert_eq!(h.editor.panels.fills("console"), fills);
    // The repeat of the newest message changes it in place.
    h.editor.notice("message 300");
    h.frame();
    assert!(h.editor.panels.stale("console"));
    assert_eq!(h.editor.panels.fills("console"), fills + 1);
}

#[test]
fn a_row_with_an_object_says_what_a_click_does() {
    let mut h = Harness::new();
    h.editor.notice("plain");
    let crate_path = "/entities/@stage~1crate";
    let problem = axiom_core::Diagnostic::error("test", crate_path, "broken");
    h.editor.problem(&problem);
    h.frame();
    let mut tip = |key: &str| {
        h.run(vec![Event::PointerMoved(h.at(key))]);
        for _ in 0..60 {
            h.frame();
        }
        h.editor.panels.tooltip("console")
    };
    assert_eq!(tip("console:row:1"), None);
    let shown = tip("console:row:2");
    assert_eq!(shown.as_deref(), Some("Click to select this object"));
    assert_eq!(tip("console:row:1"), None);
}

#[test]
fn the_tooltip_of_a_panel_is_for_the_whole_window() {
    let mut h = Harness::new();
    let problem = axiom_core::Diagnostic::error("test", "/entities/@stage~1crate", "broken");
    h.editor.problem(&problem);
    h.frame();
    let wait = |h: &mut Harness, at: Pos2| {
        h.run(vec![Event::PointerMoved(at)]);
        assert_eq!(h.editor.panels.tip(&h.ctx), None, "not at once");
        for _ in 0..60 {
            h.frame();
        }
        h.editor.panels.tip(&h.ctx)
    };
    let at = h.at("console:row:1");
    let tip = wait(&mut h, at).expect("a tooltip");
    assert_eq!(tip.text, "Click to select this object");
    let there = Pos2::from(tip.pointer_pos);
    assert!((there - at).length() < 0.01, "{there:?} {at:?}");
    // The panel draws none itself.
    let inside = h.editor.panels.says("console", &tip.text);
    assert!(!inside);
    // No room is left for the panel.
    let screen = std::mem::replace(&mut h.screen, vec2(1280.0, 4.0));
    h.frame();
    assert!(!h.editor.panels.seen("console"));
    assert_eq!(h.editor.panels.tip(&h.ctx), None);
    h.screen = screen;
    // Another tab in its place.
    h.alone("problems");
    assert_eq!(h.editor.panels.tip(&h.ctx), None);
    h.alone("console");
    let at = h.at("console:row:1");
    assert!(wait(&mut h, at).is_some());
    assert_eq!(wait(&mut h, pos2(1279.0, 1.0)), None);
}

#[test]
fn a_window_over_the_panel_gets_the_pointer() {
    let mut h = Harness::new();
    let button = h.at("console:level:warn");
    h.window = Some(Rect::from_center_size(button, vec2(200.0, 120.0)));
    h.frame();
    h.frame();
    h.click(button);
    assert_eq!(h.editor.debug.console.levels, [true; 3]);
    h.window = None;
    h.frame();
    h.click(button);
    assert_eq!(h.editor.debug.console.levels, [true, false, true]);
    // Nor does one that is released on another row, or that began on one.
    h.editor.problem(&axiom_core::Diagnostic::error(
        "a",
        "/entities/@stage~1crate",
        "one",
    ));
    h.editor.problem(&axiom_core::Diagnostic::error(
        "a",
        "/entities/@stage~1crate",
        "two",
    ));
    h.frame();
    let (one, two) = (h.at("console:row:1"), h.at("console:row:2"));
    for (from, to) in [(one, two), (button, one), (one, button)] {
        h.press(from, true);
        h.press(to, false);
        h.frame();
        assert_eq!(h.editor.selected, None);
    }
    h.click(two);
    assert_eq!(h.editor.selected.as_deref(), Some("stage/crate"));
    // A press that leaves the button before its release does nothing.
    h.press(button, true);
    h.press(button + vec2(0.0, -200.0), false);
    assert_eq!(h.editor.debug.console.levels, [true, false, true]);
}

/// Draws the editor as the window does, and writes the picture to `AXIOM_PANEL_PNG` + `name`.
/// `None`: no GPU. Returns the pixels (BGRA) and the draw calls of the panels in each frame.
pub(super) fn picture(h: &mut Harness, name: &str) -> Option<(Vec<u8>, Vec<u32>)> {
    let size = [1280.0 * h.scale, 768.0 * h.scale].map(|v| v as u32);
    let (device, queue, target) = crate::content_hud::test_target(size)?;
    let mut quads = ui_shell::Quads::new(&device, &queue, target.format());
    h.editor.panels.forget_gpu();
    let mut draws = vec![];
    for _ in 0..4 {
        let (_, out) = h.output(vec![]);
        draws.push(h.editor.panels.render(&device, &queue, &mut quads));
        assert!(h.editor.panels.take_failure().is_none());
        draw_shell((&device, &queue), &mut quads, &out, &target);
    }
    let pixels = read(&device, &queue, &target);
    if let Ok(path) = std::env::var("AXIOM_PANEL_PNG") {
        write_png(&format!("{path}{name}.png"), size, &pixels);
    }
    Some((pixels, draws))
}

/// The pixels in `rect` that are `color`.
pub(super) fn colored(h: &Harness, pixels: &[u8], rect: Rect, color: ui_shell::Color32) -> usize {
    let scaled = |p: Pos2| (p.to_vec2() * h.scale).to_pos2();
    let r = Rect::from_min_max(scaled(rect.min), scaled(rect.max));
    let width = (1280.0 * h.scale) as usize;
    let near = |p: &&[u8; 4]| {
        let d = [p[2].abs_diff(color.r()), p[1].abs_diff(color.g())];
        d.iter().all(|d| *d < 12)
    };
    (r.top() as usize..r.bottom() as usize)
        .flat_map(|y| {
            let at = |x: f32| (y * width + x as usize) * 4;
            pixels[at(r.left())..at(r.right())].as_chunks::<4>().0
        })
        .filter(near)
        .count()
}

fn button(pos: Pos2, button: PointerButton, pressed: bool) -> Event {
    Event::PointerButton {
        pos,
        button,
        pressed,
        modifiers: Modifiers::NONE,
    }
}

pub(super) fn key(key: Key, pressed: bool) -> Event {
    Event::Key {
        key,
        physical_key: None,
        pressed,
        repeat: false,
        modifiers: Modifiers::NONE,
    }
}

#[test]
fn keys_for_the_filter_are_no_shortcuts() {
    let mut h = Harness::new();
    h.editor.selected = Some("stage/crate".into());
    h.frame();
    h.click(h.at("console:text"));
    h.run(vec![Event::Text("ab".into())]);
    h.key(Key::Home, Modifiers::NONE);
    let actions = h.run(vec![key(Key::Delete, true)]);
    assert!(actions.is_empty(), "{} actions", actions.len());
    assert_eq!(h.text(), "b");
    let actions = h.run(vec![Event::Paste("x".into())]);
    assert!(actions.is_empty(), "{} actions", actions.len());
    assert_eq!(h.text(), "xb");
    assert_eq!(h.editor.selected.as_deref(), Some("stage/crate"));
    // Without the field the same key is the editor's.
    h.key(Key::Escape, Modifiers::NONE);
    h.frame();
    h.frame();
    assert!(!h.run(vec![key(Key::Delete, true)]).is_empty());
}

#[test]
fn what_is_typed_right_after_the_click_arrives() {
    let mut h = Harness::new();
    let at = h.at("console:text");
    h.run(vec![Event::PointerMoved(at)]);
    let left = PointerButton::Primary;
    h.run(vec![
        Event::Text("before".into()),
        button(at, left, true),
        button(at, left, false),
        Event::Text("a".into()),
        Event::Paste("b".into()),
    ]);
    assert_eq!(h.text(), "ab");
}

#[test]
fn a_release_under_a_window_that_opened_meanwhile_is_no_click() {
    let mut h = Harness::new();
    let warn = h.at("console:level:warn");
    h.run(vec![Event::PointerMoved(warn)]);
    h.press(warn, true);
    h.window = Some(Rect::from_center_size(warn, vec2(200.0, 120.0)));
    h.frame();
    h.frame();
    h.press(warn, false);
    h.window = None;
    h.frame();
    assert_eq!(h.editor.debug.console.levels, [true; 3]);
    h.click(warn);
    assert_eq!(h.editor.debug.console.levels, [true, false, true]);
}

#[test]
fn a_drag_and_the_keyboard_end_when_the_panel_is_hidden_or_the_window_loses_focus() {
    let first = |h: &Harness| (1..=300).find(|seq| h.shows(*seq)).unwrap();
    for hide in [true, false] {
        let mut h = Harness::new();
        h.log(300);
        h.frame();
        h.click(h.at("console:text"));
        assert!(h.keyboard);
        let rows = h.editor.panels.rect("console", "rows").unwrap();
        let bar = |y: f32| pos2(rows.right() - 4.0, y);
        h.run(vec![Event::PointerMoved(bar(rows.bottom() - 3.0))]);
        h.press(bar(rows.bottom() - 3.0), true);
        h.run(vec![Event::PointerMoved(bar(rows.center().y))]);
        h.frame();
        let at = first(&h);
        assert!(at > 1 && !h.shows(300), "dragged to {at}");
        if hide {
            h.editor.run_command("window.history").unwrap();
            h.frame();
            h.press(pos2(5.0, 5.0), false);
            h.editor.run_command("window.console").unwrap();
            h.frame();
            assert!(!h.keyboard);
        } else {
            // Outside the list: the widget itself hears nothing of it.
            h.run(vec![Event::PointerMoved(bar(rows.top() - 60.0))]);
            h.run(vec![Event::PointerMoved(bar(rows.center().y))]);
            h.run(vec![Event::PointerMoved(bar(rows.top() - 60.0))]);
            h.run(vec![Event::WindowFocused(false)]);
            h.run(vec![Event::WindowFocused(true)]);
        }
        h.frame();
        let at = first(&h);
        h.run(vec![Event::PointerMoved(bar(rows.bottom() - 9.0))]);
        h.frame();
        assert_eq!(first(&h), at, "hide {hide}: nothing is held");
    }
}

#[test]
fn a_click_is_for_the_row_that_was_shown_under_it() {
    let object = |h: &mut Harness, message: &str| {
        let path = "/entities/@stage~1crate";
        let problem = axiom_core::Diagnostic::error("a", path, message);
        h.editor.problem(&problem);
    };
    let (left, right) = (PointerButton::Primary, PointerButton::Secondary);
    // The ring is full: the next message moves every row up by one.
    let mut h = Harness::new();
    h.log(super::debug::CONSOLE_CAPACITY - 2);
    object(&mut h, "one");
    object(&mut h, "two");
    h.frame();
    let last = super::debug::CONSOLE_CAPACITY;
    let one = h.at(&format!("console:row:{}", last - 1));
    h.run(vec![Event::PointerMoved(one)]);
    h.press(one, true);
    h.log(1);
    h.frame();
    h.press(one, false);
    h.frame();
    assert_eq!(h.editor.selected, None, "another row came under the press");
    // Each button has its own press.
    let mut h = Harness::new();
    object(&mut h, "one");
    object(&mut h, "two");
    h.frame();
    let (one, two) = (h.at("console:row:1"), h.at("console:row:2"));
    h.run(vec![Event::PointerMoved(one)]);
    h.run(vec![button(one, left, true)]);
    h.run(vec![Event::PointerMoved(two), button(two, right, true)]);
    h.run(vec![button(two, left, false)]);
    h.run(vec![button(two, right, false)]);
    h.frame();
    assert_eq!(h.editor.selected, None, "pressed on one, released on two");
    // A click in the same frame as the wheel is for what was on screen.
    let mut h = Harness::new();
    h.log(100);
    object(&mut h, "one");
    h.log(2);
    h.frame();
    let at = h.at("console:row:101");
    h.run(vec![Event::PointerMoved(at)]);
    h.run(vec![
        Event::MouseWheel {
            unit: ui_shell::MouseWheelUnit::Line,
            delta: vec2(0.0, 3.0),
            modifiers: Modifiers::NONE,
        },
        button(at, left, true),
        button(at, left, false),
    ]);
    h.frame();
    assert_eq!(h.editor.selected.as_deref(), Some("stage/crate"));
}

#[test]
fn a_caret_moved_by_a_short_key_press_is_drawn() {
    let mut h = Harness::new();
    h.click(h.at("console:text"));
    h.run(vec![Event::Text("abc".into())]);
    h.frame();
    h.editor.panels.mark_drawn();
    h.run(vec![key(Key::ArrowLeft, true), key(Key::ArrowLeft, false)]);
    assert!(h.editor.panels.stale("console"));
    h.editor.panels.mark_drawn();
    h.run(vec![
        key(Key::ArrowLeft, true),
        key(Key::ArrowLeft, false),
        // Does nothing itself.
        key(Key::F5, true),
    ]);
    assert!(h.editor.panels.stale("console"));
    h.run(vec![Event::Text("x".into())]);
    assert_eq!(h.text(), "axbc");
}

#[test]
fn an_open_panel_menu_follows_the_editor_and_its_panel() {
    let mut h = Harness::new();
    let mut d = Driver::new(&h.editor);
    h.click(h.at("console:source"));
    assert!(d.open_panel_menu(&mut h.editor));
    assert_eq!(d.checked(), ["all"]);
    let set = h
        .editor
        .run_command_with("console.filter", Some("source=game"));
    set.unwrap();
    d.frame(&h.editor);
    assert_eq!(d.checked(), ["game"]);
    h.frame();
    assert!(d.check_panel_menu(&h.editor, &h.ctx), "still shown");
    h.editor.run_command("window.history").unwrap();
    h.frame();
    h.frame();
    assert!(!d.check_panel_menu(&h.editor, &h.ctx), "its panel is gone");
}

/// What is shown of the panel is the panel, on whole pixels, at 100% and 150%. Writes the
/// pictures to `AXIOM_PANEL_PNG`.
#[test]
fn the_panel_is_drawn_and_shown() {
    for scale in [1.0, 1.5] {
        let size = [1280.0 * scale, 768.0 * scale].map(|v| v as u32);
        let Some((device, queue, target)) = crate::content_hud::test_target(size) else {
            return;
        };
        let mut quads = ui_shell::Quads::new(&device, &queue, target.format());
        let mut h = Harness::new();
        h.scale = scale;
        h.editor.notice("Saved the world 存檔完成");
        h.editor.console_warn("careful");
        h.editor.set_error("broken");
        let mut draws = vec![];
        for _ in 0..4 {
            let (_, out) = h.output(vec![]);
            draws.push(h.editor.panels.render(&device, &queue, &mut quads));
            assert!(h.editor.panels.take_failure().is_none());
            draw_shell((&device, &queue), &mut quads, &out, &target);
        }
        assert!(draws[0] > 0);
        assert_eq!(draws[3], 0, "nothing new: {draws:?}");
        let pixels = read(&device, &queue, &target);
        if let Ok(path) = std::env::var("AXIOM_PANEL_PNG") {
            write_png(&format!("{path}{scale}.png"), size, &pixels);
        }
        // The level's colour is in each row, and in its button.
        for (level, row) in [(Level::Warn, 2), (Level::Error, 3)] {
            let color = level.color();
            for key in [
                format!("console:row:{row}"),
                format!("console:level:{}", level.name()),
            ] {
                let count = colored(&h, &pixels, h.editor.rects[&key], color);
                assert!(count > 8, "{key} at {scale}: {count}");
            }
        }
        // Hidden: its texture is let go; shown again: drawn anew.
        h.editor.run_command("window.history").unwrap();
        h.frame();
        h.editor.panels.render(&device, &queue, &mut quads);
        assert!(!h.editor.panels.has_texture("console"));
        h.editor.run_command("window.console").unwrap();
        h.frame();
        assert!(h.editor.panels.render(&device, &queue, &mut quads) > 0);
    }
}

#[test]
fn the_console_is_open_after_its_command() {
    assert!(Harness::new().editor.dock_shows(Dock::Console));
}

#[test]
fn a_dropped_picture_is_released_and_one_not_uploaded_is_forgotten() {
    let images = super::panel::Images::default();
    let pixels = || vec![0; 4];
    let first = images.add([1, 1], pixels());
    let second = images.add([1, 1], pixels());
    assert_ne!(first.handle(), second.handle());
    assert_eq!(images.waiting(), (2, 0));
    drop(first);
    assert_eq!(
        images.waiting(),
        (1, 0),
        "never uploaded: nothing to release"
    );
    let mut h = Harness::new();
    let Some((device, queue, target)) = crate::content_hud::test_target([64, 64]) else {
        return;
    };
    let mut quads = ui_shell::Quads::new(&device, &queue, target.format());
    let ours = h.editor.panels.images().clone();
    let kept = ours.add([1, 1], pixels());
    assert!(ours.has(&kept) && !ours.has(&second));
    h.frame();
    h.editor.panels.render(&device, &queue, &mut quads);
    assert_eq!(ours.waiting(), (0, 0));
    drop(kept);
    assert_eq!(ours.waiting(), (0, 1));
    h.frame();
    h.editor.panels.render(&device, &queue, &mut quads);
    assert_eq!(ours.waiting(), (0, 0));
}

#[test]
fn a_shortcut_typed_right_after_the_click_is_the_fields() {
    let mut h = Harness::new();
    h.editor.selected = Some("stage/crate".into());
    h.frame();
    let at = h.at("console:text");
    let left = PointerButton::Primary;
    let click = |then: Event| {
        vec![
            Event::PointerMoved(at),
            button(at, left, true),
            button(at, left, false),
            then,
        ]
    };
    let actions = h.run(click(key(Key::Delete, true)));
    assert!(actions.is_empty(), "{} actions", actions.len());
    let mut h = Harness::new();
    h.editor.clipboard = vec!["stage/crate".into()];
    let actions = h.run(click(Event::Paste("x".into())));
    assert!(actions.is_empty(), "{} actions", actions.len());
    assert_eq!(h.text(), "x");
    // Typed before the click, or with a click elsewhere, it is the editor's.
    for elsewhere in [false, true] {
        let mut h = Harness::new();
        h.editor.selected = Some("stage/crate".into());
        h.frame();
        let events = if elsewhere {
            let at = h.at("console:level:warn");
            vec![button(at, left, true), key(Key::Delete, true)]
        } else {
            vec![key(Key::Delete, true), button(at, left, true)]
        };
        assert!(!h.run(events).is_empty(), "{elsewhere}");
    }
}

#[test]
fn a_release_under_a_window_is_no_click_when_the_pointer_left_it_in_the_same_frame() {
    let mut h = Harness::new();
    let warn = h.at("console:level:warn");
    h.run(vec![Event::PointerMoved(warn)]);
    h.press(warn, true);
    h.window = Some(Rect::from_center_size(warn, vec2(200.0, 60.0)));
    h.frame();
    h.frame();
    let free = h.at("console:text");
    let left = PointerButton::Primary;
    h.run(vec![
        Event::PointerMoved(warn),
        button(warn, left, false),
        Event::PointerMoved(free),
    ]);
    h.window = None;
    h.frame();
    assert_eq!(h.editor.debug.console.levels, [true; 3]);
}

#[test]
fn a_shortcut_before_the_click_into_a_field_is_still_one() {
    let mut h = Harness::new();
    h.editor.selected = Some("stage/crate".into());
    h.frame();
    let at = h.at("console:text");
    let left = PointerButton::Primary;
    let actions = h.run(vec![
        key(Key::Delete, true),
        key(Key::Delete, false),
        Event::PointerMoved(at),
        button(at, left, true),
        button(at, left, false),
        Event::Text("x".into()),
        key(Key::Home, true),
    ]);
    assert_eq!(actions.len(), 1);
    assert_eq!(h.text(), "x");
}

/// What scrolls or clips in a panel can end up without any height or width.
#[test]
fn a_panel_with_no_room_for_a_part_comes_back() {
    let tabs = [
        "hierarchy",
        "assets",
        "console",
        "problems",
        "history",
        "proposals",
        "scenarios",
        "changes",
        "agent",
        "profiler",
        "trace",
        "localization",
        "graphs",
        "animation",
        "vfx",
    ];
    for tab in tabs {
        let command = format!("window.{tab}");
        if super::commands::command(&command).is_none() {
            panic!("no {command}");
        }
        let world = match tab {
            // The one with emitters.
            "vfx" => super::canvas_tests::package("effects-tour"),
            _ => super::canvas_tests::package("editor-lab"),
        };
        let mut h = Harness::with(world, &command);
        h.alone(tab);
        for size in (50..260).step_by(3) {
            for (x, y) in [(1280.0, size as f32), (size as f32, 768.0), (1280.0, 768.0)] {
                h.screen = vec2(x, y);
                h.frame();
                assert!(!h.editor.error, "{tab} {x}x{y}: {}", h.editor.status);
            }
        }
    }
}

/// As much of a panel as fits is drawn, and works.
#[test]
fn a_panel_with_room_for_its_toolbar_only_can_be_used() {
    let lab = include_str!("../../../../content/editor-lab/world.json");
    let mut h = Harness::with(serde_json::from_str(lab).unwrap(), "window.assets");
    h.alone("assets");
    let (filter, search) = (h.at("assets:filter"), h.at("assets:search"));
    h.screen.y = 74.0;
    h.frame();
    assert!(h.editor.panels.drawn("assets") && filter.y < 74.0);
    h.click(search);
    h.run(vec![Event::Text("x".into())]);
    assert!(h.keyboard);
    assert_eq!(h.editor.assets.query, "x");
    h.click(filter);
    assert!(h.editor.panel_menu.is_some());
}

#[test]
fn a_panel_that_is_not_drawn_takes_no_click_and_no_keys() {
    let lab = include_str!("../../../../content/editor-lab/world.json");
    let mut h = Harness::with(serde_json::from_str(lab).unwrap(), "window.assets");
    h.alone("assets");
    // The dock bar takes all of it.
    let none = 54.0;
    let filter = h.at("assets:filter");
    let search = h.at("assets:search");
    h.click(search);
    assert!(h.keyboard);
    h.screen.y = none;
    h.frame();
    h.run(vec![Event::Text("x".into())]);
    assert!(!h.keyboard);
    h.screen.y = 768.0;
    h.frame();
    assert_eq!(h.editor.assets.query, "");
    // Held as it goes: that is no click either.
    h.press(filter, true);
    h.screen.y = none;
    h.frame();
    assert!(!h.editor.panels.drawn("assets"));
    h.press(filter, false);
    h.frame();
    assert!(!h.keyboard && h.editor.panel_menu.is_none());
    // Nor when it is let go in the first frame that has no room.
    h.screen.y = 768.0;
    h.frame();
    h.press(filter, true);
    h.screen.y = none;
    h.press(filter, false);
    h.frame();
    assert!(h.editor.panel_menu.is_none());
    // Nor is it one when it was let go after the panel came back.
    h.screen.y = 768.0;
    h.frame();
    h.press(filter, true);
    h.screen.y = none;
    h.frame();
    h.screen.y = 768.0;
    h.frame();
    h.press(filter, false);
    h.frame();
    assert!(h.editor.panel_menu.is_none());
    h.screen.y = none;
    h.frame();
    for _ in 0..3 {
        assert!(!h.editor.panels.drawn("assets"));
        h.click(filter);
        assert!(h.editor.panel_menu.is_none());
        h.click(search);
        assert!(!h.keyboard);
    }
    h.screen.y = 768.0;
    h.frame();
    assert!(h.editor.panels.drawn("assets"));
    h.click(filter);
    assert!(h.editor.panel_menu.is_some());
}
