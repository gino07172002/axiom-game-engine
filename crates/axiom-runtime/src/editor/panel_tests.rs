//! The Console as an Axiom UI panel (plan M4b): input through egui, menus over the window, the
//! virtual rows, and the picture egui shows.
use super::bars::drive::Driver;
use super::debug::{Level, Source};
use super::panel::testing::{draw_egui, read, write_png};
use super::{Action, Dock, Editor};
use crate::world::{ActionMap, WorldRuntime};
use axiom_core::World;
use egui::{pos2, vec2, Event, Key, Modifiers, PointerButton, Pos2, Rect};

pub(super) struct Harness {
    pub(super) ctx: egui::Context,
    pub(super) editor: Editor,
    pub(super) runtime: WorldRuntime,
    /// An egui window over this place.
    pub(super) window: Option<Rect>,
    /// Pixels per point, and whether egui keeps the keyboard after the last frame.
    pub(super) scale: f32,
    pub(super) keyboard: bool,
    /// What egui made or changed of its textures since they were last taken.
    pub(super) textures: egui::TexturesDelta,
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
            ctx: egui::Context::default(),
            editor,
            runtime,
            window: None,
            scale: 1.0,
            keyboard: false,
            textures: Default::default(),
        };
        h.frame();
        h.frame();
        assert!(!h.editor.error, "{window}: {}", h.editor.status);
        h
    }
    /// The tab in the whole window.
    pub(super) fn alone(&mut self, tab: &str) {
        let spec = serde_json::json!({"v":1,"main":{"tabs":[tab],"active":0},"windows":[]});
        self.editor.layout.dock = Some(super::layout::from_spec(&spec).unwrap().0);
        self.frame();
        self.frame();
    }
    pub(super) fn output(&mut self, events: Vec<Event>) -> (Vec<Action>, egui::FullOutput) {
        let mut actions = vec![];
        let (editor, runtime, window) = (&mut self.editor, &self.runtime, self.window);
        self.ctx.set_pixels_per_point(self.scale);
        let out = self.ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1280.0, 768.0))),
                events,
                ..Default::default()
            },
            |ctx| {
                actions = editor.draw(ctx, runtime);
                if let Some(rect) = window {
                    egui::Window::new("over").fixed_rect(rect).show(ctx, |ui| {
                        ui.allocate_space(ui.available_size());
                    });
                }
            },
        );
        self.keyboard = self.ctx.wants_keyboard_input();
        self.textures.append(out.textures_delta.clone());
        (actions, out)
    }
    pub(super) fn run(&mut self, events: Vec<Event>) -> Vec<Action> {
        self.output(events).0
    }
    pub(super) fn frame(&mut self) {
        self.run(vec![]);
    }
    pub(super) fn at(&self, key: &str) -> Pos2 {
        let rect = self.editor.rects.get(key);
        rect.unwrap_or_else(|| panic!("{key} not drawn")).center()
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
            unit: egui::MouseWheelUnit::Line,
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
    let copied = |c: &egui::OutputCommand| *c == egui::OutputCommand::CopyText("AGE ".into());
    assert!(out.platform_output.commands.iter().any(copied));
    assert!(out.platform_output.ime.is_some());
    h.run(vec![Event::Paste("message 3".into())]);
    assert_eq!(h.text(), "message 3");
    h.key(Key::A, Modifiers::COMMAND);
    h.run(vec![
        Event::Ime(egui::ImeEvent::Preedit("ㄉ".into())),
        Event::Text("d".into()),
    ]);
    assert_eq!(h.text(), "message 3", "nothing while it is composed");
    h.run(vec![Event::Ime(egui::ImeEvent::Commit("燈".into()))]);
    assert_eq!(h.text(), "燈");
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
    let mut egui = egui_wgpu::Renderer::new(&device, target.format(), None, 1, false);
    let mut draws = vec![];
    for _ in 0..4 {
        let (_, mut out) = h.output(vec![]);
        out.textures_delta = std::mem::take(&mut h.textures);
        draws.push(h.editor.panels.render(&device, &queue, &mut egui));
        assert!(h.editor.panels.take_failure().is_none());
        draw_egui((&device, &queue), &mut egui, &h.ctx, out, &target);
    }
    let pixels = read(&device, &queue, &target);
    if let Ok(path) = std::env::var("AXIOM_PANEL_PNG") {
        write_png(&format!("{path}{name}.png"), size, &pixels);
    }
    Some((pixels, draws))
}

/// The pixels in `rect` that are `color`.
pub(super) fn colored(h: &Harness, pixels: &[u8], rect: Rect, color: egui::Color32) -> usize {
    let (r, width) = (rect * h.scale, (1280.0 * h.scale) as usize);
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

/// What egui shows of the panel is the panel, on whole pixels, at 100% and 150%. Writes the
/// pictures to `AXIOM_PANEL_PNG`.
#[test]
fn the_panel_is_drawn_and_shown() {
    for scale in [1.0, 1.5] {
        let size = [1280.0 * scale, 768.0 * scale].map(|v| v as u32);
        let Some((device, queue, target)) = crate::content_hud::test_target(size) else {
            return;
        };
        let mut egui = egui_wgpu::Renderer::new(&device, target.format(), None, 1, false);
        let mut h = Harness::new();
        h.scale = scale;
        h.editor.notice("Saved the world 存檔完成");
        h.editor.console_warn("careful");
        h.editor.set_error("broken");
        let mut draws = vec![];
        for _ in 0..4 {
            let (_, mut out) = h.output(vec![]);
            out.textures_delta = std::mem::take(&mut h.textures);
            draws.push(h.editor.panels.render(&device, &queue, &mut egui));
            assert!(h.editor.panels.take_failure().is_none());
            draw_egui((&device, &queue), &mut egui, &h.ctx, out, &target);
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
        assert_eq!(h.editor.panels.render(&device, &queue, &mut egui), 0);
        h.editor.run_command("window.console").unwrap();
        h.frame();
        assert!(h.editor.panels.render(&device, &queue, &mut egui) > 0);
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
    let mut egui = egui_wgpu::Renderer::new(&device, target.format(), None, 1, false);
    let ours = h.editor.panels.images().clone();
    let kept = ours.add([1, 1], pixels());
    assert!(ours.has(&kept) && !ours.has(&second));
    h.frame();
    h.editor.panels.render(&device, &queue, &mut egui);
    assert_eq!(ours.waiting(), (0, 0));
    drop(kept);
    assert_eq!(ours.waiting(), (0, 1));
    h.frame();
    h.editor.panels.render(&device, &queue, &mut egui);
    assert_eq!(ours.waiting(), (0, 0));
}
