//! The controls above the Scene view and above the Game view, drawn by Axiom UI. The increments
//! of the snapping are in `steps.rs`.
use super::bars::{hex, BarRun, Values};
use super::game::Aspect;
use super::icons::Icon;
use super::look::DisplayMode;
use super::panel::{icon, Panel, PanelItem, PanelMenu, Spec};
use super::parts::{control, opens, Control};
use super::steps::SNAP_WIDTH;
use super::viewport::ViewMode;
use super::window::{At, Window};
use super::{theme, Action, Editor, Tool};
use crate::ui_shell;
use crate::ui_shell::Ui;
use crate::world::WorldRuntime;

/// A square button with an icon that is on or off, for a registry command.
struct Switch {
    of: Control,
    /// The value its tooltip is in.
    tip: &'static str,
    icon: Icon,
    command: &'static str,
}

macro_rules! switch {
    ($id:literal, $icon:ident, $command:literal) => {
        Switch {
            of: control!($id),
            tip: concat!($id, "_tip"),
            icon: Icon::$icon,
            command: $command,
        }
    };
}

const TOOLS: [(Tool, Switch); 4] = [
    (Tool::Select, switch!("select", Select, "tool.select")),
    (Tool::Move, switch!("move", Move, "tool.move")),
    (Tool::Rotate, switch!("rotate", Rotate, "tool.rotate")),
    (Tool::Scale, switch!("scale", Scale, "tool.scale")),
];
const SNAP: Switch = switch!("snap", Snap, "view.snap");
const GRID: Switch = switch!("grid", Grid, "view.grid");
const GIZMOS: Switch = switch!("gizmos", Layers, "view.gizmos");
const STEPS: Control = control!("steps");
const GLOBAL: Control = control!("global");
const LOCAL: Control = control!("local");
const SCREENSHOT: Control = control!("screenshot");
const FRAME: Control = control!("frame");
const FULLSCREEN: Control = control!("fullscreen");
const DISPLAY: Control = control!("display");
const VIEW: Control = control!("view");

const ASPECT: Control = control!("aspect");
const CAMERA: Control = control!("camera");
const MAIN: Control = control!("main");

fn document(lines: impl IntoIterator<Item = String>) -> Spec {
    let mut document = String::from(
        "use Studio\n\nWindow #root \"\":\n  Column #bar:\n    WrapRow gap=6 align=center:\n",
    );
    for line in lines {
        document += "      ";
        document += &line;
    }
    Spec {
        document,
        widgets: vec![],
    }
}

fn scene_spec(scale: f32) -> Spec {
    let line = || format!("Column w=1 h=24 bg={}\n", hex(theme::BORDER));
    let switch = |s: &Switch| {
        let (id, tip) = (s.of.id, s.tip);
        let picture = icon(s.icon, 18.0, scale);
        let more = format!("w=28 {picture} icon_tint=@{id}_ink tooltip=@{tip}");
        s.of.toggle("\"\"", &more)
    };
    let chevron = opens(scale);
    let mut lines: Vec<String> = TOOLS.iter().map(|(_, s)| switch(s)).collect();
    lines.extend([line(), switch(&SNAP)]);
    lines.push(STEPS.button("@steps", &format!("{chevron} tooltip=@steps_tip")));
    lines.push(line());
    for (space, shape, shown, title) in [
        (&GLOBAL, Icon::Global, "is_global", "\"Global\""),
        (&LOCAL, Icon::Local, "is_local", "\"Local\""),
    ] {
        let picture = icon(shape, 16.0, scale);
        lines.push(space.button(
            title,
            &format!("{picture} visible=@{shown} tooltip=@space_tip"),
        ));
    }
    lines.extend([line(), switch(&GRID), switch(&GIZMOS), line()]);
    let picture = icon(Icon::Screenshot, 18.0, scale);
    let tip = "tooltip=\"Screenshot of the Scene view → artifacts/captures/scene-….png (view.screenshot)\"";
    lines.push(SCREENSHOT.button("\"\"", &format!("w=28 {picture} {tip}")));
    for (of, shape, tip) in [
        (&FRAME, Icon::Frame, "frame_tip"),
        (&FULLSCREEN, Icon::Fullscreen, "fullscreen_tip"),
    ] {
        let picture = icon(shape, 18.0, scale);
        lines.push(of.button("\"\"", &format!("w=28 {picture} tooltip=@{tip}")));
    }
    lines.push(DISPLAY.button("@display", &format!("{chevron} tooltip=@display_tip")));
    let tip = "tooltip=\"Perspective / orthographic axis views and camera bookmarks\"";
    lines.push(VIEW.button("@view", &format!("{chevron} {tip}")));
    document(lines)
}

fn game_spec(scale: f32) -> Spec {
    let chevron = opens(scale);
    let [text, muted, accent] = [theme::TEXT, theme::MUTED, theme::ACCENT].map(hex);
    let line = |more: &str| format!("Column w=1 h=24 bg={} {more}\n", hex(theme::BORDER));
    let label = |id: &str, more: &str| format!("Text #{id} h=24 font=11 {more}\n");
    let camera =
        "tooltip=\"View only: what this tab shows. Set as Main Camera writes the choice.\"";
    document([
        ASPECT.button("@aspect", &chevron),
        CAMERA.button("@camera", &format!("{chevron} {camera}")),
        MAIN.button(
            "\"Set as Main Camera\"",
            "tooltip=\"camera main ID (one revision)\"",
        ),
        line("visible=@playing"),
        format!(
            "Checkbox #overlay \"Behavior overlay\" h=24 font=12.5 color={text} visible=@playing \
             checked=@overlay -> overlay\n"
        ),
        line("visible=@playing"),
        label(
            "to_game",
            &format!("\"input: game · Esc releases\" color={accent} visible=@to_game"),
        ),
        label(
            "to_editor",
            &format!("\"click game for input\" color={muted} visible=@to_editor"),
        ),
        line(""),
        label("active", &format!("@active color={muted}")),
    ])
}

impl Editor {
    pub(super) fn scene_bar(&mut self, ui: &mut Ui, actions: &mut Vec<Action>) {
        self.show_bar(ui, "scene_bar", scene_spec, |e, ui, panel| {
            e.scene_bar_frame(ui, panel, actions)
        });
    }

    fn scene_bar_frame(
        &mut self,
        ui: &mut Ui,
        panel: &mut Panel,
        actions: &mut Vec<Action>,
    ) -> anyhow::Result<()> {
        panel.begin(ui)?;
        for action in panel.take() {
            let tools = TOOLS.iter().map(|(_, s)| s);
            let mut switches = tools.chain([&SNAP, &GRID, &GIZMOS]);
            let command = match action.name.as_str() {
                "steps" => {
                    self.snap_open = !self.snap_open;
                    ui.ctx().request_repaint();
                    continue;
                }
                "display" => {
                    self.view_menu(ui, panel, "display", display_items);
                    continue;
                }
                "view" => {
                    self.view_menu(ui, panel, "view", view_items);
                    continue;
                }
                "global" | "local" => "view.space",
                "screenshot" => "view.screenshot",
                "frame" => "edit.frame",
                "fullscreen" => "view.fullscreen",
                name => match switches.find(|s| s.of.id == name) {
                    Some(switch) => switch.command,
                    None => continue,
                },
            };
            if self.command_blocked(command).is_none() {
                self.run_into(command, actions);
            }
        }
        self.snap_window(ui.ctx(), panel);
        panel.end(ui, None, |panel| self.scene_bar_values(&mut panel.values()))?;
        #[cfg(test)]
        {
            let tools = TOOLS.iter().map(|(_, s)| s);
            for s in tools.chain([&SNAP, &GRID, &GIZMOS]) {
                let rect = panel.rect(s.of.id);
                self.rects
                    .extend(rect.map(|r| (format!("scene:{}", s.command), r)));
            }
            for (id, name) in [
                ("steps", "scene:snap_steps"),
                ("global", "scene:view.space"),
                ("local", "scene:view.space"),
                ("screenshot", "scene:view.screenshot"),
                ("frame", "scene:edit.frame"),
                ("fullscreen", "scene:view.fullscreen"),
                ("display", "scene:view.display_mode"),
                ("view", "scene:view_mode"),
            ] {
                let rect = panel.rect(id).filter(|r| r.is_positive());
                self.rects.extend(rect.map(|r| (name.to_owned(), r)));
            }
        }
        Ok(())
    }

    fn scene_bar_values(&self, v: &mut Values) {
        for (tool, s) in &TOOLS {
            s.of.on(v, self.tool == *tool);
            let keys = self.shortcut(s.command);
            v.text(s.tip, format_args!("{} tool  {keys}", tool.name()));
        }
        let prefs = &self.prefs;
        for (s, on, tip) in [
            (&SNAP, prefs.snap, "Snap while dragging gizmos (hold Ctrl to invert)"),
            (&GRID, prefs.grid, "Always draw the ground grid"),
            (&GIZMOS, prefs.gizmos, "Component gizmos: camera frusta, nav.blocker, colliders and FSM agents (editor view only)"),
        ] {
            s.of.on(v, on);
            v.text(s.tip, tip);
        }
        let [by, turn, scale] = [prefs.snap_move, prefs.snap_rotate_degrees, prefs.snap_scale];
        v.text("steps", format_args!("Snap {by} m"));
        let tip = format_args!("Snap increments: {by} m · {turn}° · {scale} scale");
        v.text("steps_tip", tip);
        v.flag("is_local", prefs.local_space);
        v.flag("is_global", !prefs.local_space);
        let keys = self.shortcut("view.space");
        v.text("space_tip", format_args!("Move/Rotate gizmo axes: world (Global) or the object's own (Local). Scale is always local.  {keys}"));
        v.text("display", self.look.display.title());
        v.text(
            "display_tip",
            format_args!("Display mode: {}", self.look.display.tip()),
        );
        v.text("view", self.orbit.mode.name());
        for ready in [&STEPS, &GLOBAL, &LOCAL, &DISPLAY, &VIEW] {
            ready.blocked(v, None);
        }
        SCREENSHOT.blocked(v, self.command_blocked("view.screenshot"));
        for (of, tip, command) in [
            (&FRAME, "frame_tip", "edit.frame"),
            (&FULLSCREEN, "fullscreen_tip", "view.fullscreen"),
        ] {
            of.blocked(v, self.command_blocked(command));
            let title = super::commands::command(command).map_or(command, |c| c.title);
            v.text(tip, format_args!("{title}  {}", self.shortcut(command)));
        }
    }

    /// The window under the snap button.
    fn snap_window(&mut self, ctx: &ui_shell::Context, panel: &Panel) {
        let button = panel.rect(STEPS.id).filter(|_| self.snap_open);
        let Some(button) = button else {
            self.snap_open = false;
            return;
        };
        let window = Window {
            name: "snap.window",
            size: ui_shell::vec2(SNAP_WIDTH, self.panels.bar_height("snap_steps")),
            at: At::Place(button.left_bottom() + ui_shell::vec2(0.0, 2.0)),
            order: ui_shell::Order::Foreground,
            ..Default::default()
        };
        let place = super::window::place(ctx, window.name);
        self.show_window(ctx, window, |e, ui| e.snap_fields(ui));
        // A press elsewhere closes it; one on the button is the button's.
        let beside =
            |at: ui_shell::Pos2| !button.contains(at) && !place.is_some_and(|p| p.contains(at));
        self.snap_open = !ctx.input(|i| {
            let pressed = i.pointer.any_pressed() && i.pointer.interact_pos().is_some_and(beside);
            pressed || i.key_pressed(ui_shell::Key::Escape)
        });
    }

    fn view_menu(
        &mut self,
        ui: &Ui,
        panel: &Panel,
        id: &'static str,
        items: fn(&Editor) -> Vec<PanelItem>,
    ) {
        self.panel_menu = panel.rect(id).map(|place| PanelMenu {
            panel: "scene_bar",
            id,
            at: place.left_bottom() + ui_shell::vec2(0.0, 2.0),
            items: Box::new(items),
        });
        ui.ctx().request_repaint();
    }

    pub(super) fn game_bar(
        &mut self,
        ui: &mut Ui,
        runtime: &WorldRuntime,
        actions: &mut Vec<Action>,
    ) {
        self.show_bar(ui, "game_bar", game_spec, |e, ui, panel| {
            e.game_bar_frame(ui, panel, runtime, actions)
        });
    }

    fn game_bar_frame(
        &mut self,
        ui: &mut Ui,
        panel: &mut Panel,
        runtime: &WorldRuntime,
        actions: &mut Vec<Action>,
    ) -> anyhow::Result<()> {
        panel.begin(ui)?;
        let compiled = &runtime.state.compiled;
        let mut run = vec![];
        // A pick came before any press after it: the buttons are about what it chose.
        for (menu, command) in [
            ("game_aspect", "game.aspect"),
            ("game_camera", "game.camera"),
        ] {
            if let Some(value) = self.take_pick(menu) {
                self.run_arg(command, &value, actions);
            }
        }
        for action in panel.take() {
            match action.name.as_str() {
                "aspect" => {
                    let choice = |a: Aspect| (a.label().to_owned(), a.name().to_owned());
                    let choices = Aspect::ALL.map(choice).to_vec();
                    let now = |e: &Editor, name: &str| e.aspect().name() == name;
                    self.drop_down(
                        ui,
                        panel,
                        ["game_bar", "aspect", "game_aspect"],
                        choices,
                        now,
                    );
                }
                "camera" => {
                    let mut choices = vec![("Active camera".to_owned(), "active".to_owned())];
                    let cameras = compiled.entities.iter();
                    choices.extend(cameras.filter_map(|e| {
                        let main = if e.camera.as_ref()?.active {
                            " · main"
                        } else {
                            ""
                        };
                        Some((format!("{}{main}", e.id), e.id.clone()))
                    }));
                    let now =
                        |e: &Editor, id: &str| e.game.camera.as_deref().unwrap_or("active") == id;
                    self.drop_down(
                        ui,
                        panel,
                        ["game_bar", "camera", "game_camera"],
                        choices,
                        now,
                    );
                    // The cameras of another world: the menu closes.
                    if let Some(menu) = &mut self.panel_menu {
                        let world = self.world_version;
                        let items = std::mem::replace(&mut menu.items, Box::new(|_| vec![]));
                        menu.items = Box::new(move |e| match e.world_version == world {
                            true => items(e),
                            false => vec![],
                        });
                    }
                }
                "main" if self.camera_to_set(runtime).is_ok() => {
                    run.push("game.main_camera");
                }
                "overlay" => self.overlay = !self.overlay,
                _ => {}
            }
        }
        for command in run {
            self.run_into(command, actions);
        }
        panel.end(ui, None, |panel| {
            let v = &mut panel.values();
            v.text("aspect", self.aspect().label());
            let shown = self.game.camera.as_deref().unwrap_or("Active camera");
            let mut cut = shown.char_indices().map(|(at, _)| at).skip(21);
            match (cut.next(), cut.next()) {
                (Some(end), Some(_)) => v.text("camera", format_args!("{}…", &shown[..end])),
                _ => v.text("camera", shown),
            }
            ASPECT.blocked(v, None);
            CAMERA.blocked(v, None);
            MAIN.blocked(v, self.camera_to_set(runtime).err());
            v.flag("playing", self.previewing);
            v.flag("overlay", self.overlay);
            v.flag("to_game", self.previewing && self.game.input);
            v.flag("to_editor", self.previewing && !self.game.input);
            let on = |at: usize| compiled.enabled.get(at).copied().unwrap_or(false);
            let entities = compiled.entities.iter().enumerate();
            let mut active = entities
                .filter(|(at, e)| on(*at) && e.camera.as_ref().is_some_and(|c| c.active))
                .map(|(_, e)| e.id.as_str());
            match (active.next(), active.count()) {
                (None, _) => v.text("active", "no active camera"),
                (Some(id), 0) => v.text("active", format_args!("main: {id}")),
                (Some(id), more) => v.text("active", format_args!("main: {id} +{more}")),
            }
        })?;
        #[cfg(test)]
        for id in ["aspect", "camera", "main", "overlay", "active"] {
            let rect = panel.rect(id);
            self.rects.extend(rect.map(|r| (format!("game:{id}"), r)));
        }
        Ok(())
    }

    /// Whether the camera shown can be made the main one; if not, why.
    fn camera_to_set(&self, runtime: &WorldRuntime) -> Result<(), &'static str> {
        if let Some(why) = self.command_blocked("game.main_camera") {
            return Err(why);
        }
        let compiled = &runtime.state.compiled;
        let shown = self.game.camera.as_deref();
        let camera = shown.and_then(|id| {
            compiled
                .entities
                .get(*compiled.indices.get(id)?)?
                .camera
                .as_ref()
        });
        match camera {
            _ if shown.is_none() => Err("pick a camera that is not the main one"),
            Some(camera) if camera.active => Err("pick a camera that is not the main one"),
            _ => Ok(()),
        }
    }
}

fn display_items(editor: &Editor) -> Vec<PanelItem> {
    let item = |mode: DisplayMode| {
        let run = BarRun::Command("view.display_mode", Some(mode.name().into()));
        PanelItem {
            checked: mode == editor.look.display,
            ..PanelItem::new(mode.title(), run)
        }
    };
    DisplayMode::ALL.into_iter().map(item).collect()
}

fn view_items(editor: &Editor) -> Vec<PanelItem> {
    let view = |mode: ViewMode| {
        let flat = if mode == ViewMode::Perspective {
            ""
        } else {
            " (ortho)"
        };
        PanelItem {
            checked: mode == editor.orbit.mode,
            ..PanelItem::command(editor, mode.command(), &format!("{}{flat}", mode.name()))
        }
    };
    let mut items: Vec<_> = ViewMode::ALL.into_iter().map(view).collect();
    for (what, group) in [("save", "Save view"), ("recall", "Recall view")] {
        for n in 1..=4 {
            let id = format!("view.bookmark.{what}.{n}");
            // In the registry's words, which live as long as the program.
            let Some(command) = super::commands::command(&id) else {
                continue;
            };
            items.push(PanelItem {
                group: Some(group),
                ..PanelItem::command(editor, command.id, &format!("Bookmark {n}"))
            });
        }
    }
    items
}
