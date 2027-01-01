//! The editor's bars, drawn by Axiom UI (plan M4): the menu row and the toolbar above the
//! panels, the status bar below them. The panels have the space between
//! the bars as its screen, so none of its windows or pop-ups can reach under them, while the
//! bars' own menus open over the panels.
//!
//! A control gives a [`BarRun`]; the editor runs it at the end of its next frame
//! (`Editor::draw`), after a field the click took the focus from has committed its edit.
use super::commands::{command, COMMANDS, MENUS};
use super::game::{Aspect, TIME_SCALES};
use super::icons::{self, Icon};
use super::layout;
use super::theme::{
    ACCENT, ACCENT_EDGE, BACKDROP, BORDER, CONTROL, ERROR, HEADER, MUTED, TEXT, WARNING,
};
use super::Editor;
use crate::ui_host::check_target;
use crate::ui_shell;
use crate::ui_shell::Color32;
use anyhow::{Context, Result};
use axiom_ui::{wgpu, App, Color, FontSystem, PointerButton, TextureFilter, TypedValue, UiSession};
use std::{cell::RefCell, fmt::Write, rc::Rc, sync::Arc, time::Instant};

/// How often numbers that change all the time (frame rate, tick, draw calls) are shown anew:
/// every change lays the bars out again.
const LIVE_PERIOD_S: f32 = 0.1;

/// What a control of the bars does.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum BarRun {
    /// A registry command from a menu: one that takes an argument opens its dialog.
    Invoke(&'static str),
    /// A registry command from a button, or with the argument picked in a menu.
    Command(&'static str, Option<String>),
    /// Shows one scene in the Hierarchy, or all of them.
    Scene(Option<String>),
    BuildDialog,
    OpenBuilt,
    /// What an entry stands for of the menu a panel opened under this name: the panel takes it
    /// in its next frame ([`Editor::take_pick`]).
    Pick(&'static str, String),
}

impl BarRun {
    /// It acts on the objects that are selected.
    pub(super) fn about_selection(&self) -> bool {
        let (Self::Invoke(id) | Self::Command(id, _)) = self else {
            return false;
        };
        super::commands::SELECTION_COMMANDS.contains(id)
    }
}

/// Who gets a pointer event.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Route {
    /// Not on the bars.
    Pass,
    /// On a bar. The shell may see it too: it has nothing there, and a press outside its widgets
    /// ends an edit or closes a pop-up as it always did.
    Share,
    /// On an open menu over the panels: nothing under it may see it.
    Take,
}

/// Drop-downs of the toolbar: each opens under the button of its name.
const POPUPS: [&str; 5] = ["world", "scene", "target", "scale", PANEL];
/// The drop-down a panel opens ([`Bars::open_panel_menu`]).
const PANEL: &str = "panel";

pub(crate) struct Bars {
    session: UiSession,
    fonts: Arc<FontSystem>,
    /// Commands the session gave during the event being handled.
    given: Rc<RefCell<Vec<String>>>,
    scale: f32,
    /// Between the bars, in logical pixels.
    middle: [f32; 4],
    hidden: bool,
    drawn: bool,
    /// What the entries of the menu row and of the open drop-down do, by their number.
    menu: Entries,
    popup: Entries,
    /// What `popup` had before.
    before: Entries,
    /// The menu of a panel has other entries than the picture shows.
    undrawn: bool,
    open: Option<&'static str>,
    /// The drop-down the press under way closed: its own button does not open it again.
    closing: Option<&'static str>,
    /// The open menu of a panel, and the one the last press closed.
    panel_menu: Option<super::panel::PanelMenu>,
    /// What was given last was picked in it.
    from_panel: bool,
    panel_closed: Option<&'static str>,
    /// A menu may be open: its entries follow the editor.
    live: bool,
    /// A button has the keyboard.
    keys: bool,
    /// Whose the held buttons are (left, right, middle).
    held: [Option<Route>; 3],
    hovered: bool,
    last_live: Option<Instant>,
    scratch: String,
    icons: Option<wgpu::Device>,
    failure: Option<anyhow::Error>,
}

#[derive(Default, PartialEq)]
struct Entries {
    items: Vec<TypedValue>,
    runs: Vec<BarRun>,
}

impl Entries {
    fn clear(&mut self) {
        self.items.clear();
        self.runs.clear();
    }
    /// An entry that does `run`; `prefix` names the table it is looked up in.
    fn entry(&mut self, prefix: &str, label: &str, run: BarRun) -> Entry {
        self.runs.push(run);
        Entry {
            label: label.to_owned(),
            action: format!("{prefix}.{}", self.runs.len() - 1),
            ..Default::default()
        }
    }
}

impl Entries {
    fn panel_entry(&mut self, item: super::panel::PanelItem) -> TypedValue {
        let mut entry = self.entry("popup", &item.label, item.run);
        (entry.checked, entry.disabled) = (item.checked, item.disabled);
        entry.why = item.why;
        entry.shortcut = item.shortcut;
        entry.value()
    }
}

#[derive(Default)]
struct Entry {
    label: String,
    action: String,
    shortcut: String,
    checked: bool,
    disabled: bool,
    /// Why it is disabled.
    why: &'static str,
}

impl Entry {
    fn block(&mut self, reason: Option<&'static str>) {
        self.disabled = reason.is_some();
        self.why = reason.unwrap_or_default();
    }
    fn value(self) -> TypedValue {
        let mut fields = vec![
            ("label", TypedValue::String(self.label)),
            ("action", TypedValue::String(self.action)),
            ("disabled", TypedValue::Bool(self.disabled)),
        ];
        if self.checked {
            fields.push(("checked", TypedValue::Bool(true)));
        }
        if self.disabled && !self.why.is_empty() {
            fields.push(("disabled_tooltip", TypedValue::String(self.why.into())));
        }
        if !self.shortcut.is_empty() {
            fields.push(("shortcut", TypedValue::String(self.shortcut)));
        }
        record(fields)
    }
}

fn record(fields: Vec<(&'static str, TypedValue)>) -> TypedValue {
    let fields = fields.into_iter().map(|(k, v)| (k.to_owned(), v));
    TypedValue::Record(fields.collect())
}

/// Commands that a separator comes before.
fn begins_group(id: &str) -> bool {
    matches!(
        id,
        "edit.preferences" | "file.exit" | "help.copy_discovery" | "object.tag" | "window.close"
    )
}

/// The submenu a command is in, if not in its menu itself: a menu that fits in a small window
/// is read without scrolling.
fn submenu_of(id: &str) -> Option<&'static str> {
    let (family, name) = id.split_once('.').unwrap_or((id, ""));
    Some(match (family, name) {
        ("view", "perspective" | "top" | "front" | "right" | "bottom" | "back" | "left") => {
            "Direction"
        }
        ("view", name) if name.starts_with("bookmark.") => "Camera Bookmarks",
        ("object", "empty" | "cube" | "camera" | "path" | "obstacle") => "Create",
        ("object", name)
            if ["light_", "trigger_", "child_"]
                .iter()
                .any(|p| name.starts_with(p)) =>
        {
            "Create"
        }
        ("nav" | "path" | "rig", _) | ("object", "follow_path" | "nav_agent") => {
            "Physics and Navigation"
        }
        ("object", "rigid_body" | "joint" | "drop_to_ground") => "Physics and Navigation",
        ("tween", _) | ("object", "tween_clip") => "Tween",
        ("behavior", _) => "Behavior and Graphs",
        ("graph", name) if !matches!(name, "frame" | "zoom") => "Behavior and Graphs",
        ("world", "sky" | "setting_default" | "post" | "migrate_camera_blockers") => return None,
        ("world", _) => "World Structure",
        (
            "ui",
            "place" | "button" | "slider" | "panel" | "page" | "template" | "use" | "screen",
        ) => "UI Widgets",
        ("ui", "effect_add" | "effect_set" | "effect_remove" | "flash" | "fade") => "UI Effects",
        ("ui", "select" | "locale" | "resolution" | "preview_effects")
        | ("window", "ui_editor") => "UI Editor",
        ("ui", "zoom") => return None,
        ("ui", _) => "UI Look",
        ("console" | "trace" | "profiler", _) => "Console, Trace and Profiler",
        ("layout", _) => "Layouts",
        ("window", "input_map" | "localization" | "animation" | "vfx") => "Authoring Panels",
        ("input", "capture") | ("loc", "filter") | ("vfx", "select") => "Authoring Panels",
        ("anim", "target" | "scrub" | "marker") => "Authoring Panels",
        _ => return None,
    })
}

fn separator() -> TypedValue {
    record(vec![("separator", TypedValue::Bool(true))])
}

fn submenu(label: &str, children: Vec<TypedValue>) -> TypedValue {
    record(vec![
        ("label", TypedValue::String(label.to_owned())),
        ("children", TypedValue::List(children)),
    ])
}

pub(super) fn hex(c: Color32) -> String {
    format!("#{:02x}{:02x}{:02x}", c.r(), c.g(), c.b())
}

fn color(c: Color32) -> Color {
    Color::rgba(c.r(), c.g(), c.b(), 255)
}

/// The document. Only what does not change is written into it.
fn document(scale: f32) -> String {
    let icon = |icon: Icon, size: f32| {
        let [x, y, w, h] = icons::texels(icon, size * scale);
        format!("icon_texture=@icons icon_uv=\"{x},{y},{w},{h}\" icon_size={size}")
    };
    let (backdrop, header, control) = (hex(BACKDROP), hex(HEADER), hex(CONTROL));
    let (border, text, muted) = (hex(BORDER), hex(TEXT), hex(MUTED));
    // Behind the text of a button that opens a menu.
    let opens = icon(Icon::ChevronDown, 14.0).replace("icon_", "right_icon_")
        + &format!(" right_icon_tint={muted}");
    let pill =
        format!("h=32 radius=8 weight=400 font=13.5 bg={control} border={border} color={text}");
    let tool = |id: &str, what: Icon, run: &str| {
        format!(
            "      Button #{id} \"\" w=30 h=28 radius=5 bg={control} border={control} {} \
             icon_tint=@{id}_tint disabled=@{id}_off tooltip=@{id}_tip \
             disabled_tooltip=@{id}_tip -> {run}\n",
            icon(what, 18.0)
        )
    };
    let mut out = format!(
        r##"use Studio

Window #root "" pointer_events=none:
  Column fill gap=0:
    Row #menu_row h=30 pad=3 gap=0 align=center bg={backdrop} pointer_events=auto:
      Text "Axiom" font=16 weight=700 color={text}
      Text "Editor" font=12 color={muted}
      MenuBar #menu menu_items=@menu h=24 fill bg={backdrop}
    Row #tools h=44 pad=6 gap=8 align=center bg={header} pointer_events=auto:
      Button #world @world {pill} {folder} icon_tint={muted} {opens} tooltip=@world_tip -> open.world
      Button #scene @scene {pill} {scene} icon_tint={muted} {opens} tooltip="Scene shown in the Hierarchy (view only; scenes are managed under its … menu)" -> open.scene
      Text #rev @rev hit font=13.5 color={text} tooltip=@rev_tip
"##,
        folder = icon(Icon::Folder, 16.0),
        scene = icon(Icon::Scene, 16.0),
    );
    out += &tool("undo", Icon::Undo, "edit.undo");
    out += &tool("redo", Icon::Redo, "edit.redo");
    let _ = writeln!(
        out,
        "      Button #play @play_title w=104 h=32 radius=8 weight=700 font=15 bg=@play_bg \
         border={} color=@play_ink {} icon_tint=@play_ink disabled=@play_off tooltip=@play_tip \
         disabled_tooltip=@play_tip -> play.start",
        hex(ACCENT_EDGE),
        icon(Icon::Play, 18.0)
    );
    out += &tool("target", Icon::ChevronDown, "open.target");
    out += &tool("resume", Icon::Play, "play.pause").replacen("w=30", "visible=@held w=30", 1);
    out += &tool("pause", Icon::Pause, "play.pause").replacen("w=30", "visible=@running w=30", 1);
    out += &tool("step", Icon::Step, "play.step");
    out += &tool("stop", Icon::Stop, "play.stop");
    out += &tool("record", Icon::Record, "play.record");
    let _ = write!(
        out,
        r##"      Button #scale @scale h=28 radius=5 weight=400 {opens} visible=@previewing tooltip="Time scale: steps per real second (each step stays 1/120 s)" -> open.scale
      Text #recording @recording hit visible=@is_recording font=12 color={error} tooltip=@recording_tip
      Text #chip @chip hit visible=@has_chip font=12 color=@chip_ink tooltip=@chip_tip
      Box fill h=1
      Button #agent @agent {pill} icon="●" icon_size=10 icon_tint=@agent_dot tooltip=@agent_tip -> window.agent
      Button #preferences "" w=32 {pill} {gear} icon_tint={text} tooltip="Preferences…  Ctrl+," -> edit.preferences
    Box #middle fill pointer_events=none
    Row #status h=24 pad=2 gap=0 align=center bg={header} pointer_events=auto:
      Text "●" font=11 color=@status_dot
      Text #message @message hit fill truncate=true font=11.5 color=@status_ink tooltip=@message
"##,
        error = hex(ERROR),
        gear = icon(Icon::Settings, 18.0),
    );
    for (id, tip, ink) in FACTS {
        let tip = if tip.is_empty() {
            String::new()
        } else {
            format!(" hit tooltip={tip}")
        };
        let _ = writeln!(
            out,
            "      Text #{id} @{id} visible=@has_{id} font=11.5 color={}{tip}",
            hex(ink)
        );
        if id == "problems" {
            for (id, run) in [("building", "bar.build"), ("built", "bar.built")] {
                let _ = writeln!(
                    out,
                    "      Button #{id} @{id} visible=@has_{id} h=20 font=11.5 weight=400 \
                     bg={header} border={header} color={} tooltip=@{id}_tip -> {run}",
                    hex(if id == "built" { ACCENT } else { WARNING })
                );
            }
        }
        if id == "vram" {
            for (id, title, run) in [
                ("edit_mode", "Edit Mode", "play.stop"),
                ("play_mode", "Play Mode", "play.start"),
            ] {
                let _ = writeln!(
                    out,
                    "      Button #{id} \"{title}\" w=76 h=20 font=11.5 weight=400 bg=@{id}_bg \
                     border={border} color=@{id}_ink disabled=@{id}_off tooltip=@{id}_tip -> {run}"
                );
            }
        }
    }
    let _ = writeln!(
        out,
        "      Text \"v{} ({})\" font=11 color={muted}",
        env!("CARGO_PKG_VERSION"),
        if cfg!(debug_assertions) {
            "debug"
        } else {
            "release"
        }
    );
    for id in POPUPS {
        let _ = writeln!(
            out,
            "  ContextMenu #{id}_menu menu_items=@{id}_items open=false pointer_events=auto"
        );
    }
    out
}

/// The facts of the status bar from left to right: the text's ID, its tooltip (a literal, a
/// path, or none) and its colour. One without a text is not shown.
const FACTS: [(&str, &str, Color32); 17] = [
    (
        "scene_name",
        "\"Hierarchy scene filter, else the active scene(s)\"",
        MUTED,
    ),
    ("entities", "", MUTED),
    ("selected", "", MUTED),
    ("proposals", "", ACCENT),
    ("problems", "", WARNING),
    (
        "writing",
        "\"Edits are committed in order on the background writer; the scene shows them already\"",
        WARNING,
    ),
    ("scenario", "", WARNING),
    ("post", POST_TIP, WARNING),
    ("post_failed", POST_TIP, ERROR),
    (
        "screenshot",
        "\"Writing the Scene view screenshot in the background\"",
        WARNING,
    ),
    ("thumbnails", "", WARNING),
    (
        "lights",
        "\"Visible local lights exceeded the 32 GPU slot budget after frustum culling and distance sorting\"",
        ERROR,
    ),
    (
        "draws",
        "\"Draw calls recorded last frame: world passes + interface meshes (CPU count, not GPU time)\"",
        MUTED,
    ),
    (
        "triangles",
        "\"Triangles submitted by the world passes last frame (primitives × instances)\"",
        MUTED,
    ),
    ("vram", "@vram_tip", MUTED),
    ("bridge", "", MUTED),
    ("fps", "", TEXT),
];
const POST_TIP: &str = "\"Background GPU pipeline builds (render.environment.post / IBL reflection probes) run on a worker thread so the viewport stays responsive\"";

/// Writes the values the document binds, those that changed.
pub(super) struct Values<'a> {
    pub(super) session: &'a mut UiSession,
    scratch: &'a mut String,
}

impl<'a> Values<'a> {
    pub(super) fn new(session: &'a mut UiSession, scratch: &'a mut String) -> Self {
        Self { session, scratch }
    }
    pub(super) fn text(&mut self, name: &str, value: impl std::fmt::Display) {
        self.scratch.clear();
        // Writing to a String cannot fail.
        let _ = write!(self.scratch, "{value}");
        if self.session.state_str(name) != Some(self.scratch) {
            self.session.set_state(name, self.scratch.as_str());
        }
    }
    pub(super) fn flag(&mut self, name: &str, value: bool) {
        if self.session.state_bool(name) != Some(value) {
            self.session.set_state(name, value);
        }
    }
    /// A width or a height: a plain number is not one.
    pub(super) fn number(&mut self, name: &str, value: f64) {
        if self.session.state(name) != Some(&TypedValue::Float(value)) {
            self.session.set_state(name, TypedValue::Float(value));
        }
    }

    pub(super) fn length(&mut self, name: &str, value: f32) {
        let value = TypedValue::Length(axiom_ui::Length::Px(value));
        if self.session.state(name) != Some(&value) {
            self.session.set_state(name, value);
        }
    }
    pub(super) fn ink(&mut self, name: &str, value: Color32) {
        let value = TypedValue::Color(color(value));
        if self.session.state(name) != Some(&value) {
            self.session.set_state(name, value);
        }
    }
    /// A fact of the status bar, shown while there is one.
    pub(super) fn fact(&mut self, (has, name): (&str, &str), value: Option<std::fmt::Arguments>) {
        self.flag(has, value.is_some());
        if let Some(value) = value {
            self.text(name, value);
        }
    }
    /// A button of the toolbar.
    pub(super) fn tool(
        &mut self,
        names: [&str; 3],
        tip: std::fmt::Arguments,
        off: bool,
        ink: Color32,
    ) {
        let [tip_name, off_name, tint] = names;
        self.text(tip_name, tip);
        self.flag(off_name, off);
        self.ink(tint, if off { ink.gamma_multiply(0.35) } else { ink });
    }
}

/// The menu row, as the editor is now.
fn menu_entries(editor: &Editor, out: &mut Entries) {
    out.clear();
    for menu in MENUS {
        let mut children = vec![];
        let mut submenus: Vec<(&str, Vec<TypedValue>)> = vec![];
        for cmd in COMMANDS.iter().filter(|c| c.menu == menu) {
            let list = match submenu_of(cmd.id) {
                Some(name) => {
                    let at = submenus.iter().position(|(n, _)| *n == name);
                    let at = at.unwrap_or_else(|| {
                        submenus.push((name, vec![]));
                        submenus.len() - 1
                    });
                    &mut submenus[at].1
                }
                None => &mut children,
            };
            if begins_group(cmd.id) {
                list.push(separator());
            }
            let mut entry = out.entry("menu", cmd.title, BarRun::Invoke(cmd.id));
            entry.shortcut = editor.shortcut_text(cmd.id);
            entry.checked = editor.command_checked(cmd.id) == Some(true);
            entry.block(editor.command_blocked(cmd.id));
            list.push(entry.value());
        }
        let pick = |id: &'static str, arg: &str| BarRun::Command(id, Some(arg.to_owned()));
        if menu == "Play" {
            let scales = TIME_SCALES.map(|s| {
                let run = pick("play.time_scale", &s.to_string());
                let mut entry = out.entry("menu", &format!("{s}×"), run);
                entry.checked = s == editor.play.time_scale;
                entry.value()
            });
            submenus.push(("Time Scale", scales.into()));
            let now = editor.aspect();
            let aspects = Aspect::ALL.into_iter().map(|a| {
                let mut entry = out.entry("menu", a.name(), pick("game.aspect", a.name()));
                entry.checked = a == now;
                entry.value()
            });
            let aspects = aspects.collect();
            submenus.push(("Game View Aspect", aspects));
        }
        if menu == "Window" {
            let saved = editor.prefs.layouts.keys().map(String::as_str);
            let names = layout::BUILTIN.into_iter().chain(saved.clone());
            let mut layouts: Vec<_> = names
                .map(|n| out.entry("menu", n, pick("layout.load", n)).value())
                .collect();
            let delete: Vec<_> = saved
                .map(|n| out.entry("menu", n, pick("layout.delete", n)).value())
                .collect();
            if !delete.is_empty() {
                layouts.extend([separator(), submenu("Delete", delete)]);
            }
            if let Some((_, list)) = submenus.iter_mut().find(|(n, _)| *n == "Layouts") {
                list.push(separator());
                list.append(&mut layouts);
            }
        }
        // Creating is what the menu is opened for most.
        if let Some(at) = submenus.iter().position(|(name, _)| *name == "Create") {
            let (name, list) = submenus.remove(at);
            children.insert(0, submenu(name, list));
        }
        if !submenus.is_empty() {
            children.push(separator());
        }
        children.extend(submenus.into_iter().map(|(name, list)| submenu(name, list)));
        out.items.push(submenu(menu, children));
    }
}

/// A drop-down of the toolbar.
fn popup_entries(editor: &Editor, name: &str, out: &mut Entries) {
    out.clear();
    let mut items = vec![];
    match name {
        "world" => {
            for id in ["window.world", "file.verify", "file.copy_context"] {
                let title = command(id).map_or(id, |c| c.title);
                let mut entry = out.entry("popup", title, BarRun::Command(id, None));
                entry.block(editor.command_blocked(id));
                items.push(entry.value());
            }
        }
        "scene" => {
            let mut all = out.entry("popup", "All scenes", BarRun::Scene(None));
            all.checked = editor.scene.is_none();
            items.push(all.value());
            for s in &editor.world.scenes {
                let mut entry = out.entry("popup", &s.id, BarRun::Scene(Some(s.id.clone())));
                entry.checked = editor.scene.as_deref() == Some(s.id.as_str());
                if !s.active {
                    entry.label += " · inactive";
                }
                items.push(entry.value());
            }
        }
        "target" => {
            for (maximized, title) in [
                (false, "Play in Game tab"),
                (true, "Play Maximized (whole window)"),
            ] {
                let mut entry = out.entry("popup", title, BarRun::Command("play.maximize", None));
                entry.checked = editor.prefs.play_maximized == maximized;
                // The one in use is no switch.
                if entry.checked {
                    entry.action = "none".into();
                }
                items.push(entry.value());
            }
        }
        _ => {
            for s in TIME_SCALES {
                let run = BarRun::Command("play.time_scale", Some(s.to_string()));
                let mut entry = out.entry("popup", &format!("{s}×"), run);
                entry.checked = s == editor.play.time_scale;
                items.push(entry.value());
            }
        }
    }
    out.items = items;
}

impl Bars {
    pub(crate) fn new(fonts: Arc<FontSystem>, scale: f32) -> Result<Self> {
        let given = Rc::new(RefCell::new(Vec::new()));
        let commands = given.clone();
        let session = App::new()
            .fonts(fonts.clone())
            .load_aul(document(scale))
            .state("icons", 0)
            .command("*", move |c| {
                commands.borrow_mut().push(c.action.name.clone());
            })
            .into_session()
            .context("the editor's bars")?;
        Ok(Self {
            session,
            fonts,
            given,
            scale,
            middle: [0.0; 4],
            hidden: true,
            drawn: false,
            menu: Entries::default(),
            popup: Entries::default(),
            before: Entries::default(),
            undrawn: false,
            open: None,
            closing: None,
            panel_menu: None,
            from_panel: false,
            panel_closed: None,
            live: false,
            keys: false,
            held: [None; 3],
            hovered: false,
            last_live: None,
            scratch: String::new(),
            icons: None,
            failure: None,
        })
    }

    pub(crate) fn fonts(&self) -> Arc<FontSystem> {
        self.fonts.clone()
    }

    pub(crate) fn scale(&self) -> f32 {
        self.scale
    }

    /// Brings the bars up to date with the editor for a window of `size` physical pixels.
    pub(crate) fn prepare(&mut self, editor: &Editor, size: [u32; 2]) -> Result<()> {
        if size.contains(&0) {
            return Ok(());
        }
        self.hidden = false;
        if self.menu.items.is_empty() || self.live {
            self.refresh_menus(editor);
        }
        let now = Instant::now();
        let live = self
            .last_live
            .is_none_or(|at| now.duration_since(at).as_secs_f32() >= LIVE_PERIOD_S);
        if live {
            self.last_live = Some(now);
        }
        let mut values = Values {
            session: &mut self.session,
            scratch: &mut self.scratch,
        };
        editor.write_bars(&mut values, live);
        let [w, h] = size.map(|v| v as f32 / self.scale);
        self.session.resolve_display_list_ref(w, h, 0.0)?;
        if let Some(r) = self.session.layout_rect("middle") {
            self.middle = [r.x, r.y, r.w, r.h];
        }
        Ok(())
    }

    fn refresh_menus(&mut self, editor: &Editor) {
        let mut set = |name: String, entries: &Entries| {
            let items = TypedValue::List(entries.items.clone());
            if self.session.state(&name) != Some(&items) {
                self.session.set_state(name, items);
            }
        };
        menu_entries(editor, &mut self.menu);
        set("menu".into(), &self.menu);
        let mut moved = false;
        if let Some(name) = self.open {
            if let (PANEL, Some(menu)) = (name, &self.panel_menu) {
                std::mem::swap(&mut self.popup, &mut self.before);
                self.popup.clear();
                let mut items = (menu.items)(editor).into_iter().peekable();
                while let Some(item) = items.next() {
                    if item.line {
                        self.popup.items.push(separator());
                    }
                    let group = item.group;
                    let mut entries = vec![self.popup.panel_entry(item)];
                    let Some(name) = group else {
                        self.popup.items.append(&mut entries);
                        continue;
                    };
                    while let Some(item) = items.next_if(|item| item.group == group) {
                        entries.push(self.popup.panel_entry(item));
                    }
                    self.popup.items.push(submenu(name, entries));
                }
                moved = self.before != self.popup;
            } else {
                popup_entries(editor, name, &mut self.popup);
            }
            set(format!("{name}_items"), &self.popup);
        }
        // Another entry can be under the pointer now than the one that was pressed.
        if moved && self.held[0].is_some() {
            self.session.cancel_pointer_on_surface(1);
        }
        self.undrawn |= moved;
    }

    /// The space between the bars (logical pixels: x, y, width, height).
    pub(crate) fn middle(&self) -> [f32; 4] {
        self.middle
    }

    /// The editor is not drawn (Play Maximized): the bars take no input and draw nothing.
    pub(crate) fn hide(&mut self) {
        if !self.hidden {
            self.cancel();
            self.hidden = true;
            self.drawn = false;
        }
    }

    fn route(&self, x: f32, y: f32) -> Route {
        if self.hidden || !self.drawn {
            return Route::Pass;
        }
        let (x, y) = (x / self.scale, y / self.scale);
        if !(self.session.hit_test(1, x, y)).is_some_and(|hit| hit.blocks_pointer) {
            return Route::Pass;
        }
        let [mx, my, mw, mh] = self.middle;
        let over = x >= mx && y >= my && x < mx + mw && y < my + mh;
        if over {
            Route::Take
        } else {
            Route::Share
        }
    }

    /// The pointer moved to a point (window pixels).
    pub(crate) fn moved(&mut self, x: f32, y: f32) -> Result<Route> {
        let route = self.held[0].unwrap_or_else(|| self.route(x, y));
        // Hover ends with one move outside.
        if route != Route::Pass || self.hovered || self.live {
            self.send("pointermove", x, y)?;
        }
        self.hovered = route != Route::Pass;
        Ok(route)
    }

    /// A button went down or up at a point (window pixels). What a click runs goes to `runs`.
    pub(crate) fn button(
        &mut self,
        button: PointerButton,
        down: bool,
        [x, y]: [f32; 2],
        editor: &Editor,
        runs: &mut Vec<BarRun>,
    ) -> Result<Route> {
        let slot = match button {
            PointerButton::Left => 0,
            PointerButton::Right => 1,
            _ => 2,
        };
        let left = slot == 0;
        if !down {
            let Some(route) = self.held[slot].take() else {
                return Ok(Route::Pass);
            };
            if left {
                self.send("pointerup", x, y)?;
                self.run_given(editor, runs);
                // Only the menu row and the drop-downs have entries to keep up to date.
                self.live &= self.open.is_some() || self.on_menu(x, y);
            }
            return Ok(route);
        }
        let route = self.route(x, y);
        self.panel_closed = None;
        if self.open_menu().is_some() {
            // Without the focus it would close before the press reaches its entry.
            self.keys = false;
        } else {
            self.leave_keys();
        }
        if route == Route::Pass {
            self.held[slot] = None;
            let panel = self.panel_menu.as_ref().map(|menu| menu.id);
            if self.close() {
                self.panel_closed = panel;
            }
            return Ok(route);
        }
        self.held[slot] = Some(route);
        if left {
            self.live = true;
            self.refresh_menus(editor);
            if self.undrawn && self.on(x, y, |id| id.strip_suffix("_menu") == Some(PANEL)) {
                // It was aimed at an entry that can be somewhere else now.
                return Ok(route);
            }
            self.send("pointerdown", x, y)?;
            // The session closed a drop-down that the press is not on.
            if route == Route::Share {
                self.closing = self.open.take();
            }
        }
        Ok(route)
    }

    /// A point (window pixels) is on the menu row or on one of its drop-downs.
    fn on_menu(&self, x: f32, y: f32) -> bool {
        self.on(x, y, |id| id == "menu")
    }

    fn on(&self, x: f32, y: f32, what: impl FnOnce(&str) -> bool) -> bool {
        let hit = (self.session).hit_test(1, x / self.scale, y / self.scale);
        hit.is_some_and(|hit| what(&hit.author_id))
    }

    fn leave_keys(&mut self) {
        if std::mem::take(&mut self.keys) {
            self.session.set_focus(1, None, false);
        }
    }

    /// The menu that is open, by its ID in the document.
    fn open_menu(&self) -> Option<String> {
        // The drop-downs of the toolbar come after the menu row.
        self.session.open_overlays(1).pop()
    }

    /// A key went down while nothing else wants the keyboard. Tab goes through the menu row and the
    /// buttons of the bars and then on to the panels; Enter and Space use the focused one. The
    /// arrows, Home and End move in the menu row and in an open menu, whatever opened it. `true`:
    /// nothing else may see the key.
    pub(crate) fn key(
        &mut self,
        key: &str,
        shift: bool,
        editor: &Editor,
        runs: &mut Vec<BarRun>,
    ) -> Result<bool> {
        if self.hidden || !self.drawn {
            return Ok(false);
        }
        let picks = matches!(key, "Enter" | "Space");
        if let Some(menu) = self.open_menu() {
            if key != "Tab" && key != "Escape" {
                self.refresh_menus(editor);
                // Its entries can be others than those that were seen.
                if !(picks && self.undrawn) {
                    if self.session.focused_id(1) != Some(menu.as_str()) {
                        self.session.set_focus(1, Some(&menu), false);
                    }
                    self.press_key(key, false)?;
                    self.run_given(editor, runs);
                    if self.open_menu().is_none() {
                        (self.open, self.live) = (None, false);
                    }
                }
                return Ok(true);
            }
            self.live = true;
            self.close();
            if key == "Escape" {
                return Ok(true);
            }
        }
        if !(key == "Tab" || self.keys) {
            return Ok(false);
        }
        match key {
            // The user gave it to a command.
            "Tab" if editor.bound(ui_shell::Key::Tab, shift) => {
                self.leave_keys();
                Ok(false)
            }
            "Tab" => {
                let at = self.session.focused_id(1).map(str::to_owned);
                self.session.set_focus(1, None, false);
                // Where a round begins is where it ends.
                let first = self.next_button(shift)?;
                let mut next = first.clone();
                if let Some(at) = at.filter(|_| self.keys) {
                    self.session.set_focus(1, Some(&at), true);
                    next = self
                        .next_button(shift)?
                        .filter(|next| Some(next) != first.as_ref());
                }
                self.keys = true;
                if next.is_none() {
                    self.leave_keys();
                }
                Ok(next.is_some())
            }
            "Enter" | "Space" | "ArrowDown" | "ArrowLeft" | "ArrowRight"
                if self.session.focused_id(1) == Some("menu") =>
            {
                self.refresh_menus(editor);
                self.press_key(key, false)?;
                self.live = self.open_menu().is_some();
                Ok(true)
            }
            "Enter" | "Space" => {
                self.press_key(key, false)?;
                self.run_given(editor, runs);
                Ok(true)
            }
            "Escape" => {
                self.leave_keys();
                Ok(true)
            }
            _ => Ok(false),
        }
    }

    /// Focuses the next button, past the closed drop-downs, which can be focused too.
    fn next_button(&mut self, back: bool) -> Result<Option<String>> {
        for _ in 0..=POPUPS.len() {
            self.press_key("Tab", back)?;
            let id = self.session.focused_id(1);
            if let Some(id) = id.filter(|id| !id.ends_with("_menu")) {
                return Ok(Some(id.to_owned()));
            }
        }
        Ok(None)
    }

    fn press_key(&mut self, key: &str, shift: bool) -> Result<()> {
        let mut event = axiom_ui::UiKeyEvent::press(key);
        event.modifiers.shift = shift;
        self.session.key_event_on_surface(1, &event)?;
        Ok(())
    }

    /// The wheel (logical pixels) over the bars or a menu of theirs scrolls nothing under it.
    pub(crate) fn wheel(&mut self, x: f32, y: f32, [dx, dy]: [f32; 2]) -> Result<Route> {
        if self.route(x, y) == Route::Pass {
            return Ok(Route::Pass);
        }
        let (x, y) = (x / self.scale, y / self.scale);
        self.session.wheel_event(1, x, y, dx, dy)?;
        Ok(Route::Take)
    }

    /// Closes open menus. `true`: there was one.
    pub(crate) fn close(&mut self) -> bool {
        self.open = None;
        self.panel_menu = None;
        std::mem::take(&mut self.live) && self.session.close_overlays(1)
    }

    /// Focus loss: the press under way runs nothing, and menus close.
    pub(crate) fn cancel(&mut self) {
        if self.held[0].is_some() {
            self.session.cancel_pointer_on_surface(1);
        }
        self.close();
        self.leave_keys();
        self.hovered = false;
    }

    /// The cursor left the window.
    pub(crate) fn leave(&mut self) -> Result<()> {
        if std::mem::take(&mut self.hovered) {
            self.send("pointermove", -1.0, -1.0)?;
        }
        Ok(())
    }

    fn send(&mut self, kind: &str, x: f32, y: f32) -> Result<()> {
        let (x, y) = (x / self.scale, y / self.scale);
        self.session
            .pointer_event(1, kind, PointerButton::Left, x, y)?;
        Ok(())
    }

    fn run_given(&mut self, editor: &Editor, runs: &mut Vec<BarRun>) {
        let given = std::mem::take(&mut *self.given.borrow_mut());
        self.from_panel = false;
        for name in given {
            let (kind, rest) = name.split_once('.').unwrap_or((&name, ""));
            let table = match kind {
                "menu" => &self.menu,
                "popup" => &self.popup,
                "open" => {
                    self.open_popup(rest, editor);
                    continue;
                }
                "bar" if rest == "build" => {
                    runs.push(BarRun::BuildDialog);
                    continue;
                }
                "bar" => {
                    runs.push(BarRun::OpenBuilt);
                    continue;
                }
                _ => {
                    runs.extend(command(&name).map(|c| BarRun::Command(c.id, None)));
                    continue;
                }
            };
            runs.extend(
                rest.parse()
                    .ok()
                    .and_then(|i: usize| table.runs.get(i).cloned()),
            );
            self.from_panel = kind == "popup" && self.open == Some(PANEL);
            self.open = None;
            self.live = false;
        }
        self.closing = None;
    }

    fn open_popup(&mut self, name: &str, editor: &Editor) {
        let Some(name) = POPUPS.into_iter().find(|p| *p == name) else {
            return;
        };
        // The press on its button closed it.
        if self.closing == Some(name) {
            return;
        }
        let Some(r) = self.session.layout_rect(name) else {
            return;
        };
        self.open = Some(name);
        self.live = true;
        self.refresh_menus(editor);
        let id = format!("{name}_menu");
        (self.session).open_context_menu(1, &id, r.x, r.y + r.h + 2.0);
    }

    /// Opens a panel's menu, over the whole window. Not one that the press on its own button just
    /// closed.
    pub(crate) fn open_panel_menu(&mut self, menu: super::panel::PanelMenu, editor: &Editor) {
        if self.panel_closed.take() == Some(menu.id) {
            return;
        }
        let at = menu.at;
        self.open = Some(PANEL);
        self.panel_menu = Some(menu);
        self.live = true;
        self.refresh_menus(editor);
        let id = format!("{PANEL}_menu");
        (self.session).open_context_menu(1, &id, at.x, at.y);
    }

    /// Shows the tooltip of a panel, in window points, unless a menu of the bars is open or they
    /// have one of their own to show.
    pub(crate) fn show_tip(&mut self, tip: Option<axiom_ui::TooltipOverlay>) {
        let free = self.open.is_none() && self.session.active_tooltip(1).is_none();
        self.session.set_external_tooltip(1, tip.filter(|_| free));
    }

    /// What [`Self::button`] gave was picked in the menu of a panel.
    pub(crate) fn gave_from_panel(&self) -> bool {
        self.from_panel
    }

    /// The menu of a panel is open: not one an entry of which was just picked.
    pub(crate) fn has_panel_menu(&self) -> bool {
        self.open == Some(PANEL)
    }

    /// Closes the menu of a panel that `shown` says is gone, or that has nothing to offer.
    pub(crate) fn check_panel_menu(&mut self, shown: impl FnOnce(&str) -> bool) {
        let Some(menu) = &self.panel_menu else {
            return;
        };
        if !shown(menu.panel) || self.popup.items.is_empty() {
            self.close();
        }
    }

    pub(crate) fn take_failure(&mut self) -> Option<anyhow::Error> {
        self.failure.take()
    }

    /// Draws the bars over `target` (a finished frame). A failure is kept for the host instead
    /// of ending the editor. Returns the draw calls.
    pub(crate) fn render_or_fail(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        target: &wgpu::Texture,
        dt_ms: f64,
    ) -> u32 {
        self.render(device, queue, target, dt_ms)
            .unwrap_or_else(|error| {
                self.failure = Some(error);
                0
            })
    }

    fn render(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        target: &wgpu::Texture,
        dt_ms: f64,
    ) -> Result<u32> {
        if self.hidden {
            return Ok(0);
        }
        check_target(target)?;
        if self.icons.as_ref() != Some(device) {
            let (rgba, w, h) = icons::atlas()?;
            let handle = self.session.upload_texture_rgba(
                device,
                queue,
                target.format(),
                w,
                h,
                &rgba,
                false,
                TextureFilter::Linear,
            );
            self.session.set_state("icons", handle.id as usize);
            self.icons = Some(device.clone());
        }
        let viewport =
            crate::ui_host::viewport([target.width(), target.height()], None, self.scale);
        let view = target.create_view(&Default::default());
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("editor bars"),
        });
        let stats = self.session.encode_to_view(
            device,
            queue,
            &mut encoder,
            &view,
            None,
            target.format(),
            viewport,
            dt_ms,
            None,
            None,
        )?;
        queue.submit([encoder.finish()]);
        self.drawn = true;
        self.undrawn = false;
        Ok(stats.draw_calls)
    }
}

/// Drives the bars as the window does, without a GPU.
#[cfg(test)]
pub(super) mod drive {
    use super::*;
    use crate::editor::Action;
    use axiom_ui::DisplayCmd;

    pub(in crate::editor) struct Driver {
        pub(in crate::editor) bars: Bars,
        size: [u32; 2],
    }

    fn find(list: &[DisplayCmd], label: &str, at: &mut Vec<[f32; 2]>) {
        for command in list {
            match command {
                DisplayCmd::Group { children, .. }
                | DisplayCmd::Clip { children, .. }
                | DisplayCmd::Layer { children, .. } => find(children, label, at),
                DisplayCmd::DrawGlyphRun { text, x, y, .. } if text == label => at.push([*x, *y]),
                _ => {}
            }
        }
    }

    impl Driver {
        pub(in crate::editor) fn new(editor: &Editor) -> Self {
            Self::sized(editor, [1366, 768], 1.0)
        }
        pub(in crate::editor) fn sized(editor: &Editor, size: [u32; 2], scale: f32) -> Self {
            let fonts = Arc::new(FontSystem::with_system_defaults());
            let bars = Bars::new(fonts, scale).unwrap();
            let mut driver = Self { bars, size };
            driver.frame(editor);
            driver
        }
        /// One frame: the values of the moment, drawn.
        pub(in crate::editor) fn frame(&mut self, editor: &Editor) {
            self.bars.last_live = None;
            self.bars.prepare(editor, self.size).unwrap();
            self.bars.drawn = true;
            self.bars.undrawn = false;
        }
        /// The window points of a text drawn now.
        fn texts(&mut self, label: &str) -> Vec<[f32; 2]> {
            let scale = self.bars.scale;
            let [w, h] = self.size.map(|v| v as f32 / scale);
            let list = self.bars.session.resolve_display_list(w, h, 0.0).unwrap();
            let mut at = vec![];
            find(&list.commands, label, &mut at);
            at.into_iter().map(|at| at.map(|v| v * scale)).collect()
        }
        pub(in crate::editor) fn text(&mut self, label: &str) -> Option<[f32; 2]> {
            self.texts(label).first().copied()
        }
        /// The window point of an entry of the menu that is open.
        pub(in crate::editor) fn entry(&mut self, label: &str) -> Option<[f32; 2]> {
            let texts = self.texts(label).into_iter();
            let mut texts = texts.map(|[x, y]| [x + 2.0, y]);
            // Below the menu row: the first rows of its drop-downs are over the toolbar.
            let row = 30.0 * self.bars.scale;
            // The menu is drawn last: the same text can be on a bar too.
            texts.rfind(|[x, y]| *y > row && self.bars.route(*x, *y) != Route::Pass)
        }
        /// The window point of a control's centre.
        pub(in crate::editor) fn place(&self, id: &str) -> [f32; 2] {
            let r = (self.bars.session.layout_rect(id)).unwrap_or_else(|| panic!("no {id}"));
            assert!(r.w > 1.0 && r.h > 1.0, "{id} is not shown: {r:?}");
            [r.x + r.w * 0.5, r.y + r.h * 0.5].map(|v| v * self.bars.scale)
        }
        pub(in crate::editor) fn shown(&self, id: &str) -> bool {
            (self.bars.session.layout_rect(id)).is_some_and(|r| r.w > 1.0 && r.h > 1.0)
        }
        /// A click at a window point: where the press went, and what the click gave.
        pub(in crate::editor) fn click_at(
            &mut self,
            editor: &Editor,
            at: [f32; 2],
        ) -> (Route, Vec<BarRun>) {
            let mut runs = vec![];
            self.bars.moved(at[0], at[1]).unwrap();
            let left = PointerButton::Left;
            let route = self.bars.button(left, true, at, editor, &mut runs).unwrap();
            assert_eq!(runs, [], "a press runs nothing");
            self.frame(editor);
            let up = self
                .bars
                .button(left, false, at, editor, &mut runs)
                .unwrap();
            assert_eq!(up, route, "a release goes where its press went");
            self.frame(editor);
            (route, runs)
        }
        /// Clicks a control and runs what it gives, as the editor does.
        pub(in crate::editor) fn click(&mut self, editor: &mut Editor, id: &str) -> Vec<Action> {
            self.frame(editor);
            let runs = self.click_at(editor, self.place(id)).1;
            self.run(editor, runs)
        }
        /// Clicks a control or menu title, then an entry of what opened.
        pub(in crate::editor) fn pick(
            &mut self,
            editor: &mut Editor,
            from: [f32; 2],
            label: &str,
        ) -> Vec<Action> {
            let (route, runs) = self.click_at(editor, from);
            assert_eq!((route, runs), (Route::Share, vec![]));
            let at = (self.entry(label)).unwrap_or_else(|| panic!("no entry {label}"));
            let (route, runs) = self.click_at(editor, at);
            assert_ne!(route, Route::Pass, "{label}");
            self.run(editor, runs)
        }
        /// Opens the menu a panel asked for, as the window does. `false`: none opened.
        pub(in crate::editor) fn open_panel_menu(&mut self, editor: &mut Editor) -> bool {
            self.frame(editor);
            if let Some(menu) = editor.panel_menu.take() {
                self.bars.open_panel_menu(menu, editor);
            }
            self.frame(editor);
            self.bars.open == Some(PANEL)
        }
        /// As the window tells the editor before each frame.
        pub(in crate::editor) fn menu_open(&mut self, editor: &mut Editor) -> bool {
            self.frame(editor);
            editor.set_menu_open(self.bars.has_panel_menu());
            self.bars.has_panel_menu()
        }
        /// The checked entries of the menu a panel opened.
        pub(in crate::editor) fn checked(&self) -> Vec<String> {
            let entries = self
                .bars
                .popup
                .items
                .iter()
                .filter_map(|entry| match entry {
                    TypedValue::Record(entry) => Some(entry),
                    _ => None,
                });
            let on = entries.filter(|e| e.get("checked") == Some(&TypedValue::Bool(true)));
            on.filter_map(|e| match &e["label"] {
                TypedValue::String(label) => Some(label.to_string()),
                _ => None,
            })
            .collect()
        }
        /// Closes the menu of a panel that is gone, as the window does. `true`: one is open.
        pub(in crate::editor) fn check_panel_menu(
            &mut self,
            editor: &Editor,
            ctx: &ui_shell::Context,
        ) -> bool {
            self.bars
                .check_panel_menu(|panel| editor.panels.shows(panel, ctx));
            self.bars.open == Some(PANEL)
        }
        /// Clicks an entry of the menu that is open.
        pub(in crate::editor) fn pick_open(
            &mut self,
            editor: &mut Editor,
            label: &str,
        ) -> Vec<Action> {
            // A high menu reaches over the toolbar and the menu row; it is drawn last.
            let texts = self.texts(label).into_iter();
            let mut texts = texts.map(|[x, y]| [x + 2.0, y]);
            let at = texts.rfind(|[x, y]| self.bars.route(*x, *y) != Route::Pass);
            let at = at.unwrap_or_else(|| panic!("no entry {label}"));
            let (route, runs) = self.click_at(editor, at);
            assert_ne!(route, Route::Pass, "{label}");
            self.run(editor, runs)
        }
        /// Clicks an entry of the menu that is open, as the window does between two frames of the
        /// editor: it is run in the next one.
        pub(in crate::editor) fn pick_early(&mut self, editor: &mut Editor, label: &str) {
            let at = (self.entry(label)).unwrap_or_else(|| panic!("no entry {label}"));
            let runs = self.click_at(editor, at).1;
            assert_eq!(runs.len(), 1, "{label}");
            editor.queue_runs_of(runs, self.bars.gave_from_panel());
        }
        fn run(&mut self, editor: &mut Editor, runs: Vec<BarRun>) -> Vec<Action> {
            let mut actions = vec![];
            for run in runs {
                editor.run_bar(run, &mut actions);
            }
            self.frame(editor);
            actions
        }
    }
}

#[cfg(test)]
mod tests {
    use super::drive::Driver;
    use super::*;
    use crate::editor::panel::testing::{read, write_png};
    use crate::editor::Action;

    fn editor() -> Editor {
        let world = include_str!("../../../../content/editor-lab/world.json");
        Editor::new(
            serde_json::from_str::<axiom_core::World>(world).unwrap(),
            1,
            None,
        )
    }

    #[test]
    fn the_bars_leave_the_middle_to_the_panels_at_any_scale() {
        let editor = editor();
        for (size, scale) in [([1366, 768], 1.0), ([2048, 1152], 1.5), ([640, 300], 1.0)] {
            let bars = Driver::sized(&editor, size, scale).bars;
            let [w, h] = size.map(|v| v as f32 / scale);
            assert_eq!(
                bars.middle(),
                [0.0, 74.0, w, h - 98.0],
                "{size:?} at {scale}"
            );
            for (y, route) in [
                (10.0, Route::Share),
                (50.0, Route::Share),
                (76.0, Route::Pass),
                (h - 26.0, Route::Pass),
                (h - 10.0, Route::Share),
            ] {
                assert_eq!(
                    bars.route(300.0 * scale, y * scale),
                    route,
                    "y {y} at {scale}"
                );
            }
        }
    }

    #[test]
    fn an_open_menu_takes_the_pointer_over_the_panels_and_closes_in_every_way() {
        let mut editor = editor();
        let mut d = Driver::new(&editor);
        let file = d.text("File").unwrap();
        // Two rows into the drop-down: over the panels.
        let inside = [file[0] + 20.0, 120.0];
        let opened = |d: &Driver| d.bars.route(inside[0], inside[1]) == Route::Take;
        assert!(!opened(&d));
        type Close = fn(&mut Driver, &Editor);
        let ways: [(&str, Close); 4] = [
            ("Esc", |d, _| assert!(d.bars.close())),
            ("focus loss", |d, _| d.bars.cancel()),
            ("Play Maximized", |d, _| d.bars.hide()),
            ("a press on a panel", |d, e| {
                assert_eq!(d.click_at(e, [900.0, 500.0]).0, Route::Pass);
            }),
        ];
        for (way, close) in ways {
            assert_eq!(d.click_at(&editor, file), (Route::Share, vec![]));
            assert!(opened(&d), "{way}: open");
            assert_eq!(d.bars.moved(inside[0], inside[1]).unwrap(), Route::Take);
            let route = d.bars.wheel(inside[0], inside[1], [0.0, -20.0]).unwrap();
            assert_eq!(route, Route::Take);
            close(&mut d, &editor);
            d.frame(&editor);
            assert!(!opened(&d), "{way}: closed");
            assert!(!d.bars.close(), "{way}: nothing left to close");
        }
        // The button of a drop-down opens it and closes it again.
        let world = d.place("world");
        let under = [world[0], world[1] + 40.0];
        for open in [true, false, true] {
            assert_eq!(d.click_at(&editor, world).1, []);
            assert_eq!(d.bars.route(under[0], under[1]) == Route::Take, open);
        }
        // Another one takes its place.
        d.click_at(&editor, d.place("scene"));
        assert_eq!(d.bars.open, Some("scene"));
        assert!(d.text("Verify World").is_none());
        // Drop-downs run what they say.
        d.bars.close();
        let one = editor.world.scenes[0].id.clone();
        d.pick(&mut editor, d.place("scene"), &one);
        assert_eq!(editor.scene.as_deref(), Some(one.as_str()));
    }

    #[test]
    fn the_keyboard_goes_through_the_buttons_and_on() {
        let editor = editor();
        let mut d = Driver::new(&editor);
        let mut runs = vec![];
        let mut key = |d: &mut Driver, key: &str, shift| {
            let took = d.bars.key(key, shift, &editor, &mut runs).unwrap();
            d.frame(&editor);
            (took, std::mem::take(&mut runs))
        };
        for other in ["Enter", "Space", "Escape"] {
            assert_eq!(key(&mut d, other, false), (false, vec![]), "{other}");
        }
        let mut round = |back: bool| {
            let mut ids = vec![];
            while key(&mut d, "Tab", back).0 {
                ids.push(d.bars.session.focused_id(1).unwrap().to_owned());
                assert!(ids.len() < 60, "{ids:?}");
            }
            assert!(d.bars.session.focused_id(1).is_none() && !d.bars.keys);
            ids
        };
        let forth = round(false);
        let mut back = round(true);
        back.reverse();
        assert_eq!(forth, back);
        for id in ["world", "play", "preferences"] {
            assert!(forth.iter().any(|f| f == id), "{id} in {forth:?}");
        }
        assert!(!forth.iter().any(|f| f == "stop"), "disabled");
        // Enter and Space use the focused button; a press anywhere takes the keyboard back.
        let play = BarRun::Command("play.start", None);
        for (press, runs) in [("Enter", vec![play.clone()]), ("Space", vec![play])] {
            while d.bars.session.focused_id(1) != Some("play") {
                assert!(key(&mut d, "Tab", false).0);
            }
            assert_eq!(key(&mut d, press, false), (true, runs), "{press}");
            assert!(key(&mut d, "Escape", false).0);
            assert!(!key(&mut d, "Enter", false).0);
        }
        assert!(key(&mut d, "Tab", false).0);
        d.click_at(&editor, [900.0, 500.0]);
        assert!(!key(&mut d, "Enter", false).0);
        // A command that has Tab keeps it.
        let mut bound = self::editor();
        let keys = ("view.grid".to_owned(), "Tab".to_owned());
        bound.prefs.shortcuts.extend([keys]);
        assert!(!d.bars.key("Tab", false, &bound, &mut vec![]).unwrap());
        assert!(d.bars.key("Tab", true, &bound, &mut vec![]).unwrap());
        d.bars.hide();
        assert!(!d.bars.key("Tab", false, &editor, &mut vec![]).unwrap());
    }

    #[test]
    fn menus_can_be_used_with_the_keyboard() {
        let editor = editor();
        let mut d = Driver::new(&editor);
        let key = |d: &mut Driver, key: &str| {
            let mut runs = vec![];
            let took = d.bars.key(key, false, &editor, &mut runs).unwrap();
            d.frame(&editor);
            (took, runs)
        };
        let reach = |d: &mut Driver, id: &str| {
            while !d.bars.keys || d.bars.session.focused_id(1) != Some(id) {
                assert!(key(d, "Tab").0, "{id}");
            }
        };
        assert!(!key(&mut d, "ArrowDown").0, "nobody gave it the keyboard");
        // From File to Edit, and up from its first entry to its last.
        reach(&mut d, "menu");
        assert_eq!(key(&mut d, "ArrowRight"), (true, vec![]));
        assert!(!d.bars.live, "a closed menu is not kept up to date");
        assert_eq!(key(&mut d, "Enter"), (true, vec![]));
        assert_eq!(d.bars.open_menu().as_deref(), Some("menu"));
        assert!(d.entry("Preferences…").is_some());
        assert_eq!(key(&mut d, "End"), (true, vec![]));
        let (took, runs) = key(&mut d, "Enter");
        assert!(took && d.bars.open_menu().is_none() && !d.bars.live);
        let of_edit = |id: &str| command(id).is_some_and(|c| c.menu == "Edit");
        assert!(
            matches!(runs[..], [BarRun::Invoke(id)] if of_edit(id)),
            "{runs:?}"
        );
        // A drop-down of the toolbar: Escape closes it, and the button still has the keyboard.
        reach(&mut d, "target");
        assert_eq!(key(&mut d, "Space"), (true, vec![]));
        assert_eq!(d.bars.open, Some("target"));
        assert_eq!(key(&mut d, "Escape"), (true, vec![]));
        assert!(d.bars.open_menu().is_none());
        assert_eq!(key(&mut d, "Space"), (true, vec![]));
        assert_eq!(key(&mut d, "End"), (true, vec![]));
        let maximize = BarRun::Command("play.maximize", None);
        assert_eq!(key(&mut d, "Enter"), (true, vec![maximize.clone()]));
        // The one in use closes the menu, and then the arrows are the editor's again.
        assert_eq!(key(&mut d, "Space"), (true, vec![]));
        assert_eq!(key(&mut d, "Home"), (true, vec![]));
        assert_eq!(key(&mut d, "Enter"), (true, vec![]));
        assert!(d.bars.open.is_none() && !d.bars.live);
        assert!(!key(&mut d, "ArrowDown").0);
        d.click_at(&editor, d.place("target"));
        let at = d.entry("Play in Game tab").unwrap();
        assert_eq!(d.click_at(&editor, at).1, vec![]);
        assert!(!key(&mut d, "ArrowDown").0);
        reach(&mut d, "target");
        // One opened with the keyboard can be picked from with the mouse, and the other way round.
        assert_eq!(key(&mut d, "Space"), (true, vec![]));
        let at = d.entry("Play Maximized (whole window)").unwrap();
        assert_eq!(d.click_at(&editor, at).1, vec![maximize.clone()]);
        assert!(!key(&mut d, "End").0);
        d.click_at(&editor, d.place("target"));
        assert_eq!(key(&mut d, "End"), (true, vec![]));
        assert_eq!(key(&mut d, "Enter"), (true, vec![maximize]));
        assert!(!key(&mut d, "End").0, "the keys are the editor's again");
        let edit = d.text("Edit").unwrap();
        d.click_at(&editor, edit);
        assert_eq!(key(&mut d, "ArrowDown"), (true, vec![]));
        // Tab closes a menu and goes on.
        assert!(key(&mut d, "Tab").0);
        assert!(d.bars.open_menu().is_none());
    }

    #[test]
    fn a_menu_higher_than_the_window_scrolls() {
        let editor = editor();
        let mut d = Driver::sized(&editor, [1366, 260], 1.0);
        let file = d.text("Edit").unwrap();
        d.click_at(&editor, file);
        let last = "Preferences…";
        let before = d.entry(last).map(|at| at[1]);
        let route = d.bars.wheel(file[0], 120.0, [0.0, -400.0]).unwrap();
        assert_eq!(route, Route::Take);
        d.frame(&editor);
        let after = d.entry(last).unwrap()[1];
        assert!(
            after < 260.0 && before.is_none_or(|y| after < y),
            "{before:?} {after}"
        );
    }

    #[test]
    fn a_menu_says_why_an_entry_cannot_be_used() {
        let editor = editor();
        let blocked = |c: &&super::super::commands::Command| {
            c.menu == "Edit" && submenu_of(c.id).is_none() && editor.command_blocked(c.id).is_some()
        };
        let command = COMMANDS.iter().find(blocked).unwrap();
        let mut d = Driver::new(&editor);
        let menu = d.text("Edit").unwrap();
        d.click_at(&editor, menu);
        let [x, y] = d.entry(command.title).unwrap();
        d.bars.session.tick_time(1, 1_000);
        d.bars.moved(x, y).unwrap();
        d.bars.session.tick_time(1, 3_000);
        let says = d.bars.session.active_tooltip(1);
        assert_eq!(says.as_deref(), editor.command_blocked(command.id));
    }

    #[test]
    fn the_bars_show_the_tooltip_of_a_panel() {
        let editor = editor();
        let mut d = Driver::new(&editor);
        let tip = |x, y| {
            let text = "says what it is".to_owned();
            Some(axiom_ui::TooltipOverlay {
                text,
                pointer_pos: [x, y],
                max_width: None,
            })
        };
        // At the lower right corner it is moved into the window.
        for ([x, y], [left, top]) in [
            ([300.0, 400.0], [300.0, 400.0]),
            ([1360.0, 760.0], [0.0, 0.0]),
        ] {
            d.bars.show_tip(tip(x, y));
            let at = d.text("says what it is").expect("shown");
            assert!(
                at[0] > left && at[1] > top && at[0] < 1330.0 && at[1] < 768.0,
                "{at:?}"
            );
        }
        d.bars.show_tip(None);
        assert_eq!(d.text("says what it is"), None);
        // Not over a menu, nor beside one of the bars' own.
        d.bars.show_tip(tip(300.0, 400.0));
        d.click_at(&editor, d.place("world"));
        d.bars.show_tip(tip(300.0, 400.0));
        assert_eq!(d.text("says what it is"), None);
        d.bars.close();
        d.bars.show_tip(tip(300.0, 400.0));
        assert!(d.text("says what it is").is_some());
        let [x, y] = d.place("preferences");
        d.bars.session.tick_time(1, 1_000);
        d.bars.moved(x, y).unwrap();
        d.bars.session.tick_time(1, 3_000);
        d.bars.show_tip(tip(300.0, 400.0));
        assert_eq!(d.text("says what it is"), None);
        assert!(d.bars.session.active_tooltip(1).is_some());
    }

    #[test]
    fn a_toolbar_click_leaves_no_menu_to_keep_up_to_date() {
        let editor = editor();
        let mut d = Driver::new(&editor);
        d.click_at(&editor, d.place("preferences"));
        assert!(!d.bars.live);
        d.click_at(&editor, d.place("world"));
        assert!(d.bars.live);
        d.bars.close();
        let file = d.text("File").unwrap();
        d.click_at(&editor, file);
        assert!(d.bars.live);
    }

    #[test]
    fn a_press_belongs_to_where_it_began() {
        let editor = editor();
        let mut d = Driver::new(&editor);
        let (play, panel) = (d.place("play"), [900.0, 500.0]);
        let (left, mut runs) = (PointerButton::Left, vec![]);
        let mut press =
            |d: &mut Driver, down, at| d.bars.button(left, down, at, &editor, &mut runs).unwrap();
        // Pressed on a bar, released on a panel: the bars see it through, and nothing runs.
        assert_eq!(press(&mut d, true, play), Route::Share);
        assert_eq!(d.bars.moved(panel[0], panel[1]).unwrap(), Route::Share);
        assert_eq!(press(&mut d, false, panel), Route::Share);
        // Pressed on a panel, released on a bar: never the bars'.
        assert_eq!(press(&mut d, true, panel), Route::Pass);
        assert_eq!(press(&mut d, false, play), Route::Pass);
        // Focus lost during the press.
        assert_eq!(press(&mut d, true, play), Route::Share);
        d.bars.cancel();
        press(&mut d, false, play);
        assert_eq!(runs, []);
    }

    #[test]
    fn menus_show_and_run_the_registry() {
        let mut editor = editor();
        let mut d = Driver::new(&editor);
        // Every command is in a menu once, and no list is higher than a small window.
        for c in COMMANDS {
            let run = BarRun::Invoke(c.id);
            let times = d.bars.menu.runs.iter().filter(|r| **r == run).count();
            assert_eq!(times, 1, "{}", c.id);
        }
        fn check(name: &str, list: &TypedValue) {
            let TypedValue::List(list) = list else {
                panic!("{name}: no list")
            };
            let mut height = 8.0;
            for entry in list {
                let TypedValue::Record(entry) = entry else {
                    panic!("{name}: no entry")
                };
                let line = entry.contains_key("separator");
                height += if line { 9.0 } else { 26.0 };
                if let Some(children) = entry.get("children") {
                    check(&format!("{name} > {:?}", entry["label"]), children);
                }
            }
            assert!(height <= 600.0, "{name} is {height} high");
        }
        for (menu, entry) in MENUS.iter().zip(&d.bars.menu.items) {
            let TypedValue::Record(entry) = entry else {
                panic!("{menu}")
            };
            check(menu, &entry["children"]);
        }
        // A submenu opens beside its entry.
        let play = d.text("Play").unwrap();
        d.click_at(&editor, play);
        let [x, y] = d.entry("Time Scale").unwrap();
        d.bars.moved(x, y).unwrap();
        d.frame(&editor);
        let half = d.entry("0.5×").unwrap();
        let runs = d.click_at(&editor, half).1;
        let scale = BarRun::Command("play.time_scale", Some("0.5".into()));
        assert_eq!(runs, [scale]);
        d.frame(&editor);
        // A command that is refused now does nothing.
        assert!(editor.command_blocked("play.stop").is_some());
        let title = command("play.stop").unwrap().title;
        d.click_at(&editor, play);
        let at = d.entry(title).unwrap();
        assert_eq!(d.click_at(&editor, at).1, []);
        d.bars.close();
        d.frame(&editor);
        let title = command("play.start").unwrap().title;
        assert!(matches!(
            d.pick(&mut editor, play, title).as_slice(),
            [Action::Play]
        ));
        // One with an argument opens its dialog; a toggle shows its state.
        let find = |id: &str| COMMANDS.iter().find(|c| c.id == id).unwrap();
        let snap = editor.prefs.snap;
        let view = d.text(find("view.snap").menu).unwrap();
        d.pick(&mut editor, view, find("view.snap").title);
        assert_eq!(editor.prefs.snap, !snap);
        assert_eq!(editor.command_checked("view.snap"), Some(!snap));
    }

    #[test]
    fn a_frame_without_news_lays_nothing_out() {
        let editor = editor();
        let mut d = Driver::new(&editor);
        d.frame(&editor);
        assert!(!d.bars.session.needs_redraw());
        editor.write_bars(
            &mut Values {
                session: &mut d.bars.session,
                scratch: &mut d.bars.scratch,
            },
            true,
        );
        assert!(!d.bars.session.needs_redraw());
    }

    /// Every icon button of the toolbar shows its icon, from the first drawn frame on.
    #[test]
    fn the_icons_are_drawn() {
        let size = [2048, 1152];
        let Some((device, queue, target)) = crate::content_hud::test_target(size) else {
            return;
        };
        let editor = editor();
        let mut d = Driver::sized(&editor, size, 1.5);
        let open = d.text("Object").unwrap();
        d.click_at(&editor, open);
        let calls = d.bars.render_or_fail(&device, &queue, &target, 0.0);
        assert!(d.bars.take_failure().is_none() && calls > 0);
        let pixels = read(&device, &queue, &target);
        if let Ok(path) = std::env::var("AXIOM_BARS_PNG") {
            write_png(&path, size, &pixels);
        }
        d.bars.close();
        d.frame(&editor);
        d.bars.render_or_fail(&device, &queue, &target, 0.0);
        let pixels = read(&device, &queue, &target);
        for id in [
            "undo",
            "target",
            "pause",
            "step",
            "stop",
            "record",
            "preferences",
        ] {
            let [x, y] = d.place(id).map(|v| v as usize);
            // The colours of a square inside the button.
            let row = |y: usize| {
                let at = (y * size[0] as usize + x - 12) * 4;
                pixels[at..at + 24 * 4].as_chunks::<4>().0
            };
            let square = (y - 12..y + 12).flat_map(row);
            let greens = square.map(|p| p[1]);
            let (low, high) = (greens.clone().min().unwrap(), greens.max().unwrap());
            assert!(high - low > 20, "{id}: {low} to {high}");
        }
    }

    /// `cargo test -p axiom-runtime --lib measure_bars -- --ignored --nocapture`
    #[test]
    #[ignore = "prints timings"]
    fn measure_bars_frame_cost() {
        let size = [1920, 1080];
        let mut editor = editor();
        editor.set_playing(true);
        let mut d = Driver::sized(&editor, size, 1.0);
        let gpu = crate::content_hud::test_target(size);
        let mut time = |name: &str, live: bool, draw: bool| {
            let mut times: Vec<f64> = (0..200)
                .map(|tick| {
                    editor.play.tick = tick;
                    d.bars.last_live = (!live).then(Instant::now);
                    let start = Instant::now();
                    d.bars.prepare(&editor, size).unwrap();
                    if let (true, Some((device, queue, target))) = (draw, &gpu) {
                        d.bars.render(device, queue, target, 16.0).unwrap();
                    }
                    start.elapsed().as_secs_f64() * 1000.0
                })
                .collect();
            times.sort_by(f64::total_cmp);
            eprintln!(
                "{name}: median {:.3} ms, p95 {:.3} ms",
                times[100], times[190]
            );
        };
        time("prepare, nothing new", false, false);
        time("prepare, live numbers", true, false);
        time("prepare and record, nothing new", false, true);
        time("prepare and record, live numbers", true, true);
    }
}
