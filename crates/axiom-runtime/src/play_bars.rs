//! The host's own interface over a running game, drawn by Axiom UI: the developer bar or the
//! compact buttons, the note that the game is paused, the input contexts, what is said of an
//! empty world or of stopped events, and the editor's controls in Play Maximized.
//!
//! It is one more HUD on [`PluginHuds`], which lays it out, routes the mouse and draws; only
//! what it shows and what its commands do is here. It is drawn over egui and under the HUDs of
//! the game, so a modal page covers its buttons; the editor's controls stay usable.

use crate::{
    app::BehaviorOverlay,
    marks::{Painter, TextStyle},
    plugin_hud::{Hud, HudCommand, HudValues, HudView, PluginHuds},
    ui::{Action, UiState},
    ui_host::Pointer,
    world::{RuntimeState, WorldRuntime},
};
use anyhow::Result;
use axiom_core::gameplay::{Chrome, RuntimeCommand};
use axiom_ui::FontSystem;
use std::{borrow::Cow, cell::Cell, fmt::Write, sync::Arc};

const HOST: &str = "host";
/// Ticks between two texts of a running game's tick: each new text lays the bar out again.
const TICK_STEP: u64 = 30;

/// What a click on the bars asks of the host.
pub(crate) enum BarCommand {
    Act(Action),
    /// Opens or closes the console.
    Console,
    /// The editor's controls: end Play, pause or go on, one tick, the behavior overlay.
    Stop,
    Toggle,
    Step,
    Overlay,
}

/// What the bars show besides the game's own state.
#[derive(Default)]
pub(crate) struct Facts<'a> {
    pub ui: Option<&'a UiState>,
    /// A HUD of the game has a menu of its own: no bar.
    pub menu: bool,
    /// A modal page covers the bars.
    pub covered: bool,
    /// The frame-rate readout is in the top left corner.
    pub readout: bool,
    /// The editor's controls are shown; whether its behavior overlay is on.
    pub editor: Option<bool>,
    /// The key that goes to the next input context.
    pub next_key: Option<&'a str>,
    /// What the behavior overlay shows, in logical pixels from the corner of the game.
    pub overlay: BehaviorOverlay,
}

#[derive(Default)]
struct Bars {
    document: String,
    /// The input contexts the document has buttons for.
    contexts: Vec<String>,
    dev: bool,
    compact: bool,
    paused: bool,
    covered: bool,
    readout: bool,
    editor: Option<bool>,
    next_key: String,
    overlay: BehaviorOverlay,
    /// The tick the bar says.
    tick: Cell<u64>,
    /// The input context shown as the active one.
    active: Cell<usize>,
}

fn document(contexts: usize) -> String {
    let mut out = String::from(
        r##"use Studio

Window #root "" pointer_events=none:
  Stack fill:
    Column fill gap=0:
      Column #bars gap=0 visible=@bars:
        Row #dev h=34 pad=5 gap=12 align=center bg=#0c161b pointer_events=auto visible=@dev:
          Box w=172 h=1 visible=@readout
          Text "AXIOM / WORLD IR v2" font=13 color=#66f5cd
          Text #title @title font=13 color=#e7f1f0
          Text #facts @facts font=13 color=#b4c8cb
          Button #run @run h=24 disabled=@covered -> run
          Button #restart "RESTART" h=24 disabled=@covered -> restart
          Button #console "CONSOLE [TAB]" h=24 disabled=@covered -> console
          Button #exit "EXIT" h=24 disabled=@covered -> exit
        Row #contexts h=34 pad=5 gap=12 align=center bg=#0c161b pointer_events=auto visible=@contexts:
          Box w=172 h=1 visible=@lead
          Text "CONTROL" font=13 color=#e7f1f0
"##,
    );
    for i in 0..contexts {
        // Writing to a String does not fail.
        let _ = writeln!(
            out,
            "          Button #context{i} @label{i} h=24 bg=@back{i} disabled=@covered -> context{i}"
        );
    }
    out += r##"          Text #next @next font=13 color=#e7f1f0 visible=@has_next
      Row pad=10 gap=0:
        Box fill h=1
        Column gap=8 align=end:
          Row #compact pad=6 gap=6 radius=8 align=center bg=#0a0e14d7 pointer_events=auto visible=@compact:
            Text "PAUSED" font=13 color=#66f5cd visible=@stopped
            Button #small_run @run h=24 font=13 disabled=@covered -> run
            Button #small_restart "RESTART" h=24 font=13 disabled=@covered -> restart
            Button #small_console "CONSOLE" h=24 font=13 disabled=@covered -> console
            Button #small_exit "EXIT" h=24 font=13 disabled=@covered -> exit
          Column #editor gap=6 pad=6 radius=8 align=end bg=#0a0e14d7 pointer_events=auto visible=@editor:
            Row gap=6 align=center:
              Button #stop "Stop Preview  F8" h=26 -> stop
              Button #toggle @toggle h=26 tooltip="Esc" -> toggle
              Button #step "Step" h=26 disabled=@playing tooltip="Advance one fixed tick while paused" -> step
            Checkbox #overlay "Behavior overlay" h=24 font=12.5 color=#e7f1f0 checked=@overlay -> overlay
    Column #paused anchor=top offset=0,12 pad=6 radius=8 bg=#0a0e14d7 pointer_events=auto visible=@paused:
      Button #resume "PAUSED  ·  ESC" h=26 font=14 disabled=@covered -> run
    Column #empty anchor=center gap=8 visible=@empty:
      Text "EMPTY WORLD" font=38 color=#66f5cd
      Text "No player, weapon, health or physics required." font=13 color=#e7f1f0
      Text "Use the console to add typed entities and components." font=13 color=#e7f1f0
    Column #fault anchor=center w=520 pad=14 gap=10 radius=8 bg=#0c161bf8 pointer_events=auto visible=@faulted:
      Text "Event delivery stopped" font=15 weight=700 color=#e7f1f0
      Text "Simulation is stopped. Repair the event rules in the editor or console." w=492 wrap=true font=13 color=#e7f1f0
      Text #why @fault w=492 wrap=true font=12 font_family=Consolas color=#ffb25b
"##;
    out
}

impl Hud for Bars {
    fn document(&self) -> Cow<'_, str> {
        Cow::Borrowed(&self.document)
    }

    /// The behavior overlay, under the bars.
    fn paint(&self, _: &RuntimeState, _: &HudView, painter: &mut Painter) {
        let BehaviorOverlay {
            zones,
            routes,
            focus,
            labels,
        } = &self.overlay;
        for (from, to, occupied) in zones {
            let (width, color) = match occupied {
                true => (2.0, [255, 92, 140, 255]),
                false => (1.0, [120, 230, 210, 255]),
            };
            painter.line(*from, *to, width, color);
        }
        for (from, to) in routes {
            painter.line(*from, *to, 2.0, [170, 240, 120, 255]);
        }
        for (from, to) in focus {
            painter.line(*from, *to, 2.0, [255, 205, 90, 255]);
        }
        let style = TextStyle {
            size: 12.0,
            ..Default::default()
        };
        for ([x, y], text) in labels {
            let [w, h] = painter.text_size(text, &style);
            let ground = [x - w * 0.5 - 4.0, y - h * 0.5 - 2.0, w + 8.0, h + 4.0];
            painter.rect(ground, 3.0, [0, 0, 0, 170]);
            painter.text([*x, *y], [0.5, 0.5], text, &style);
        }
    }

    fn update(&self, state: &RuntimeState, view: &HudView, values: &mut HudValues) -> bool {
        let contexts = !self.contexts.is_empty();
        values.flag("dev", self.dev);
        values.flag("contexts", contexts);
        values.flag("bars", self.dev || contexts);
        values.flag("compact", self.compact);
        values.flag("paused", self.paused);
        values.flag("editor", self.editor.is_some());
        values.flag("covered", self.covered);
        values.flag("playing", view.playing);
        values.flag("stopped", !view.playing);
        values.flag("readout", self.readout);
        values.flag("lead", self.readout && !self.dev);
        values.text("run", if view.playing { "PAUSE" } else { "RUN" });
        values.text("toggle", if view.playing { "Pause" } else { "Resume" });
        values.flag("overlay", self.editor.unwrap_or(false));
        let late = !(self.tick.get()..self.tick.get() + TICK_STEP).contains(&state.tick);
        let stopped = !view.playing && self.tick.get() != state.tick;
        if self.dev && (late || stopped || values.revised()) {
            self.tick.set(state.tick);
            values.text("title", &state.compiled.source.title);
            let active = |e: &&axiom_core::CompiledEntity| {
                e.camera.as_ref().is_some_and(|camera| camera.active)
            };
            values.text(
                "facts",
                format_args!(
                    "{} entities | {} cameras | tick {}",
                    state.compiled.len(),
                    state.compiled.entities.iter().filter(active).count(),
                    state.tick
                ),
            );
        }
        let on = |c: &crate::input::Contexts| c.choices().position(|(.., active)| active);
        let on = state.contexts.as_ref().and_then(on).unwrap_or(0);
        let other = self.active.replace(on) != on;
        if let Some(all) = (state.contexts.as_ref()).filter(|_| other || values.revised()) {
            for (i, (_, label, active)) in all.choices().enumerate() {
                values.text(&format!("label{i}"), label);
                let back = if active { "#205f52" } else { "#1b2d30" };
                values.text(&format!("back{i}"), back);
            }
        }
        values.flag("has_next", !self.next_key.is_empty());
        values.text("next", format_args!("{} · switch control", self.next_key));
        values.flag("empty", state.compiled.is_empty());
        let fault = state.events.fault.as_ref();
        values.flag("faulted", fault.is_some());
        if let Some(fault) = fault {
            values.text("fault", fault);
        }
        true
    }
}

pub(crate) struct PlayBars {
    /// The one HUD here; the app gives it the pointer.
    pub huds: PluginHuds,
    bars: Bars,
}

impl PlayBars {
    pub(crate) fn new(fonts: Arc<FontSystem>) -> Self {
        Self {
            huds: PluginHuds::with_fonts(fonts),
            bars: Bars::default(),
        }
    }

    /// Lays the bars out over the game. Returns the window pixels they take at the top of it.
    pub(crate) fn prepare(
        &mut self,
        runtime: &WorldRuntime,
        facts: Facts,
        size: [u32; 2],
        scale: f32,
    ) -> Result<f32> {
        let state = runtime.state();
        let gameplay = state.gameplay.as_ref();
        let compact = gameplay
            .and_then(|g| g.compiled.ui.as_ref())
            .is_some_and(|d| d.chrome == Chrome::Compact);
        let none = UiState::default();
        let ui = facts.ui.unwrap_or(&none);
        let chrome = !facts.menu && !ui.no_chrome;
        let bars = &mut self.bars;
        bars.dev = chrome && !ui.player && !compact;
        bars.compact = chrome && !ui.player && compact;
        bars.paused = chrome && ui.player && !ui.playing;
        (bars.covered, bars.readout) = (facts.covered, facts.readout);
        bars.editor = facts.editor;
        bars.overlay = facts.overlay;
        let key = facts.next_key.unwrap_or("");
        let key = key.strip_prefix("Key").unwrap_or(key);
        if bars.next_key != key {
            key.clone_into(&mut bars.next_key);
        }
        let ids = || state.contexts.iter().flat_map(|c| c.choices());
        if bars.document.is_empty() || !ids().map(|(id, ..)| id).eq(&bars.contexts) {
            bars.contexts = ids().map(|(id, ..)| id.to_owned()).collect();
            bars.document = document(bars.contexts.len());
        }
        let view = HudView {
            playing: ui.playing,
            player: ui.player,
            console: ui.console,
        };
        self.huds
            .prepare_one(runtime, (HOST, bars), view, size, scale)?;
        let bars = self.huds.rect(HOST, "bars");
        Ok(bars.map_or(0.0, |[_, y, _, h]| y + h))
    }

    /// Whether the bars take the pointer at a point (pixels from the corner of the game).
    pub(crate) fn claims(&self, x: f32, y: f32) -> bool {
        self.huds.claims(x, y) && (!self.bars.covered || self.on_editor(x, y))
    }

    fn on_editor(&self, x: f32, y: f32) -> bool {
        let place = self.huds.rect(HOST, "editor");
        place.is_some_and(|[l, t, w, h]| x >= l && x < l + w && y >= t && y < t + h)
    }

    /// Routes one event of the left button, as [`PluginHuds::pointer`].
    pub(crate) fn pointer(
        &mut self,
        kind: Pointer,
        x: f32,
        y: f32,
        playing: bool,
    ) -> Result<(bool, Option<BarCommand>)> {
        // Nowhere on them: a page is over that point.
        let on = self.claims(x, y);
        let [x, y] = if on { [x, y] } else { [-1.0; 2] };
        let (taken, command) = self.huds.pointer(kind, x, y)?;
        Ok((taken, command.and_then(|(_, c)| self.command(&c, playing))))
    }

    fn command(&self, command: &HudCommand, playing: bool) -> Option<BarCommand> {
        Some(match command.name.as_str() {
            "run" if playing => BarCommand::Act(Action::Pause),
            "run" => BarCommand::Act(Action::Start),
            "restart" => BarCommand::Act(Action::Restart),
            "exit" => BarCommand::Act(Action::Quit),
            "console" => BarCommand::Console,
            "stop" => BarCommand::Stop,
            "toggle" => BarCommand::Toggle,
            "step" => BarCommand::Step,
            "overlay" => BarCommand::Overlay,
            name => {
                let at: usize = name.strip_prefix("context")?.parse().ok()?;
                BarCommand::Act(Action::Gameplay(RuntimeCommand::Call {
                    capability: "input".into(),
                    action: "activate".into(),
                    args: serde_json::json!({ "context": self.bars.contexts.get(at)? }),
                }))
            }
        })
    }

    /// Where a part of the bars is, in pixels from the corner of the game.
    #[cfg(test)]
    pub(crate) fn rect(&self, id: &str) -> Option<[f32; 4]> {
        self.huds.rect(HOST, id)
    }

    /// The text at a path of the bars.
    #[cfg(test)]
    pub(crate) fn text(&self, path: &str) -> String {
        self.huds.text(HOST, path).unwrap_or_default()
    }
}
