//! The developer console over a running game: a window of the panels, with an editor around it
//! or without one.
use super::bars::hex;
use super::canvas::Key;
use super::panel::{show_panel, Host, Panel, Panels, Spec};
use super::parts::{control, list, record, text, Control};
use super::theme;
use super::window::{show_window, At, Window, Windows};
use crate::ui::{Action, UiState};
use crate::ui_shell;
use crate::ui_shell::vec2;
use anyhow::Result;
use axiom_ui::FontSystem;
use std::sync::Arc;

const SIZE: ui_shell::Vec2 = vec2(500.0, 400.0);
const EXECUTE: Control = control!("execute");

/// The console of a Play window without an editor.
pub(crate) struct Console {
    pub panels: Panels,
    windows: Windows,
    failure: Option<anyhow::Error>,
}

impl Console {
    pub(crate) fn new(fonts: Arc<FontSystem>) -> Self {
        Self {
            panels: Panels::with_fonts(fonts),
            windows: Windows::default(),
            failure: None,
        }
    }

    pub(crate) fn take_failure(&mut self) -> Option<anyhow::Error> {
        let drawn = self.panels.take_failure();
        self.failure.take().or(drawn)
    }
}

impl Host for Console {
    fn panels(&mut self) -> &mut Panels {
        &mut self.panels
    }

    fn windows(&mut self) -> &mut Windows {
        &mut self.windows
    }

    fn failed(&mut self, error: anyhow::Error) {
        self.failure = Some(error);
    }
}

fn spec(_scale: f32) -> Spec {
    let muted = hex(theme::MUTED);
    let execute = EXECUTE.button("\"EXECUTE\"", "");
    Spec {
        document: format!(
            r#"use Studio

Window #root "":
  Column fill gap=6 pad=0:
    Text "schema / query / preview / apply / verify / observe / undo" h=18 pad=0 font=12.5 color={muted}
    TextArea #command h=170 font=12.5 font_family=monospace <-> command
    Row h=26 gap=6 align=center:
      {execute}    ScrollView #output fill pad=0:
      Column w=100% gap=4 pad=0:
        for line in @lines key=line.at:
          Text @line.says w=100% pad=0 wrap=true font=12 font_family=mono
"#
        ),
        widgets: vec![],
    }
}

/// Shows the console, `top` points below the upper edge of the window.
pub(crate) fn show<H: Host>(
    host: &mut H,
    ctx: &ui_shell::Context,
    state: &mut UiState,
    top: f32,
    actions: &mut Vec<Action>,
) {
    if state.player {
        state.console = false;
    }
    if !state.console {
        return;
    }
    let window = Window {
        name: "play_console.window",
        title: "World console",
        size: SIZE,
        at: At::Free,
        close: true,
        top,
        ..Default::default()
    };
    let open = show_window(host, ctx, window, |host, ui| {
        show_panel(host, ui, "play_console", spec, |_, ui, panel| {
            frame(ui, panel, state, actions)
        });
    });
    state.console = open;
}

fn frame(
    ui: &mut ui_shell::Ui,
    panel: &mut Panel,
    state: &mut UiState,
    actions: &mut Vec<Action>,
) -> Result<()> {
    // On the ground of the window.
    panel.clear = true;
    panel.begin(ui)?;
    // Without a value the panel is new.
    let typed = panel.session().state_str("command");
    if let Some(typed) = typed.filter(|typed| *typed != state.command) {
        typed.clone_into(&mut state.command);
    }
    for action in panel.take() {
        if action.name == EXECUTE.id {
            actions.push(Action::Apply(state.command.clone()));
        }
    }
    panel.end(ui, None, |panel| {
        let v = &mut panel.values();
        v.text("command", &state.command);
        EXECUTE.blocked(v, None);
        let mut key = Key::default();
        for line in &state.output {
            key.add(line);
        }
        list(v, ["lines", "lines_key"], key, || {
            // The newest first: it is the answer to what was run.
            let lines = state.output.iter().rev().enumerate();
            let line = |(at, says)| record([("at", text(at)), ("says", text(says))]);
            lines.map(line).collect()
        });
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui_shell::{pos2, Event, ImeEvent, Pos2, Rect};

    struct Harness {
        ctx: ui_shell::Context,
        console: Console,
        state: UiState,
        top: f32,
        time: f64,
    }

    impl Harness {
        fn new() -> Self {
            let mut h = Self {
                ctx: ui_shell::Context::default(),
                console: Console::new(Panels::default().fonts()),
                state: UiState::default(),
                top: 34.0,
                time: 0.0,
            };
            h.state.console = true;
            for _ in 0..3 {
                h.frame(vec![]);
            }
            h
        }

        fn frame(&mut self, events: Vec<Event>) -> Vec<Action> {
            let mut actions = vec![];
            self.time += 0.02;
            let input = ui_shell::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1280.0, 720.0))),
                time: Some(self.time),
                events,
                ..Default::default()
            };
            let _ = self.ctx.run(input, |ctx| {
                let state = &mut self.state;
                show(&mut self.console, ctx, state, self.top, &mut actions);
            });
            assert!(self.console.take_failure().is_none());
            actions
        }

        fn click(&mut self, at: Pos2) -> Vec<Action> {
            let button = |pressed| Event::PointerButton {
                pos: at,
                button: ui_shell::PointerButton::Primary,
                pressed,
                modifiers: ui_shell::Modifiers::NONE,
            };
            let mut actions = self.frame(vec![Event::PointerMoved(at)]);
            actions.extend(self.frame(vec![button(true)]));
            actions.extend(self.frame(vec![button(false)]));
            actions
        }

        fn on(&self, id: &str) -> Pos2 {
            self.console.panels.rect_of("play_console", id).center()
        }

        fn window(&self) -> Rect {
            super::super::window::place(&self.ctx, "play_console.window").unwrap()
        }
    }

    #[test]
    fn a_command_is_typed_and_run() {
        let mut h = Harness::new();
        h.state.command.clear();
        assert!(h.click(h.on("command")).is_empty());
        h.frame(vec![Event::Text("verify".into())]);
        // What an input method composes counts once it is there.
        h.frame(vec![Event::Ime(ImeEvent::Preedit("ㄓ".into()))]);
        h.frame(vec![]);
        assert_eq!(h.state.command, "verify");
        h.frame(vec![Event::Ime(ImeEvent::Commit("中".into()))]);
        h.frame(vec![]);
        assert_eq!(h.state.command, "verify中");
        let ran = h.click(h.on("execute"));
        let [Action::Apply(command)] = ran.as_slice() else {
            panic!("{} actions", ran.len());
        };
        assert_eq!(command, "verify中");
        // It is still there when the console comes back.
        h.state.console = false;
        for _ in 0..3 {
            h.frame(vec![]);
        }
        h.state.console = true;
        h.frame(vec![]);
        h.frame(vec![]);
        assert_eq!(h.state.command, "verify中");
    }

    #[test]
    fn the_newest_answer_is_on_top() {
        let mut h = Harness::new();
        h.state.output = vec!["first".into(), "second".into()];
        h.frame(vec![]);
        h.frame(vec![]);
        let panels = &mut h.console.panels;
        let mut place = |says| panels.text_place("play_console", says).center().y;
        assert!(place("second") < place("first"));
    }

    #[test]
    fn it_stays_below_the_bars_and_closes() {
        let mut h = Harness::new();
        let grab = h.window().min + vec2(120.0, 12.0);
        assert!(h.window().top() >= 34.0);
        let button = |pos, pressed| Event::PointerButton {
            pos,
            button: ui_shell::PointerButton::Primary,
            pressed,
            modifiers: ui_shell::Modifiers::NONE,
        };
        let up = pos2(grab.x, 2.0);
        h.frame(vec![Event::PointerMoved(grab)]);
        h.frame(vec![button(grab, true)]);
        h.frame(vec![Event::PointerMoved(up)]);
        h.frame(vec![button(up, false)]);
        h.frame(vec![]);
        assert_eq!(h.window().top(), 34.0);
        let close = h.window().right_top() + vec2(-17.0, 17.0);
        h.click(close);
        assert!(!h.state.console);
        // A shipped game has none.
        h.state.console = true;
        h.state.player = true;
        h.frame(vec![]);
        assert!(!h.state.console);
    }

    /// Writes `play_console.png` to `AXIOM_PANEL_PNG`.
    #[test]
    fn the_console_is_drawn() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../content/two-cameras");
        let registry = crate::installed_registry().authoring;
        let world = axiom_core::ContentPackage::load(path, &registry).unwrap();
        let mut editor = crate::editor::Editor::new(world.world, 1, None);
        let mut state = UiState {
            console: true,
            command: "{\"op\":\"query\",\"prefix\":\"/entities\"}".into(),
            output: vec!["ERROR an older line".into(), "{\"rev\":3} ".repeat(24)],
            ..Default::default()
        };
        let size = [1280, 720];
        let at = Some(pos2(200.0, 300.0));
        let pixels = super::super::panel::testing::picture_of(
            &mut editor,
            "play_console",
            size,
            at,
            |editor, ctx| {
                show(editor, ctx, &mut state, 34.0, &mut vec![]);
                editor.drag_ghost(ctx, "Bench");
            },
        );
        if let Some(pixels) = pixels {
            assert!(pixels.chunks(4).any(|p| p[..3] != pixels[..3]));
            // One ground: between the frame and the content, and below the last answer.
            let at = |x: usize, y: usize| &pixels[(y * 1280 + x) * 4..][..3];
            assert_eq!(at(384, 540), at(640, 540));
        }
    }
}
