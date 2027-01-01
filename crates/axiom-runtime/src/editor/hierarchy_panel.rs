//! The Hierarchy tab: an Axiom UI panel with the objects of the world as a tree, or as a flat
//! list while a search or a scene filters it. The tree is made anew only when something it shows
//! changed, and only the rows on screen are written.
use super::bars::{hex, BarRun};
use super::canvas::Key;
use super::icons::Icon;
use super::panel::{self, Panel, PanelItem, PanelMenu, Spec};
use super::parts::{self, BUTTON, FIELD};
use super::rows::{Cell, Drop, Row, Text, TOOL};
use super::theme::{self, MUTED, WARNING};
use super::ui::{badge_meaning, badges, entity_icon, search_matches, truncate};
use super::{Action, Editor};
use crate::ui_shell;
use crate::ui_shell::{vec2, Ui};
use axiom_core::{scene_edit::Hierarchy, World};
use axiom_ui::PointerButton;
use std::collections::HashMap;

const ROW: f32 = 26.0;
/// A level of the tree, as far as they are shown.
const LEVEL: f32 = 12.0;
const LEVELS: u16 = 7;
/// The list's edge, and the gap after a cell of a row.
const EDGE: f32 = 6.0;
const GAP: f32 = 8.0;
const ARROW: f32 = 14.0;
const ICON: f32 = 16.0;

/// The menus of the panel.
const ADD_MENU: &str = "hierarchy_add";
const MORE_MENU: &str = "hierarchy_more";
const FILTER_MENU: &str = "hierarchy_filter";
const ROW_MENU: &str = "hierarchy_row";

/// The selection commands of the toolbar; those without room move into "…".
struct Tool {
    id: &'static str,
    icon: Icon,
    command: &'static str,
    /// The values its button reads: whether it is there, whether it is off, what it says.
    values: [&'static str; 4],
}

macro_rules! tool {
    ($id:literal, $icon:ident, $command:literal) => {
        Tool {
            id: $id,
            icon: Icon::$icon,
            command: $command,
            values: [
                concat!($id, "_on"),
                concat!($id, "_off"),
                concat!($id, "_tip"),
                concat!($id, "_ink"),
            ],
        }
    };
}

const TOOLS: [Tool; 5] = [
    tool!("duplicate", Duplicate, "edit.duplicate"),
    tool!("delete", Delete, "edit.delete"),
    tool!("rename_it", Rename, "edit.rename"),
    tool!("group", Group, "object.group"),
    tool!("frame", Frame, "edit.frame"),
];

/// The controls that are not about the selection.
const LISTS: [&str; 7] = [
    "add",
    "more",
    "filter",
    "renamed",
    "create_scene",
    "delete_scene",
    "cancel",
];

/// The Object menu's create commands.
const CREATE: [(&str, &str); 11] = [
    ("object.empty", "Empty object"),
    ("object.cube", "Cube"),
    ("object.camera", "Camera"),
    ("object.light_directional", "Directional light"),
    ("object.light_point", "Point light"),
    ("object.light_spot", "Spot light"),
    ("object.light_area", "Area light (approximate)"),
    ("object.trigger_box", "Box trigger"),
    ("object.trigger_sphere", "Sphere trigger"),
    ("object.path", "Path"),
    ("object.obstacle", "Obstacle (nav.blocker)"),
];

/// What the line under the search asks for.
#[derive(Clone, Debug, PartialEq)]
enum Ask {
    NewScene,
    /// Deletes this scene after another click.
    DeleteScene(String),
}

/// What a click on a row is on.
#[derive(PartialEq)]
enum Part {
    Fold,
    Name,
    Eye,
    Lock,
}

struct Line {
    /// Index of the entity in the world.
    entity: u32,
    depth: u16,
    branch: bool,
    active: bool,
    /// Hidden and locked in the editor view, itself or through an ancestor.
    flags: [bool; 2],
}

/// What the panel keeps between frames.
#[derive(Default)]
pub(super) struct View {
    key: u64,
    lines: Vec<Line>,
    /// The parent of each entity of the world.
    parents: Vec<Option<u32>>,
    ask: Option<Ask>,
    /// Times the lines were made (tests: not per frame).
    #[cfg(test)]
    pub builds: usize,
}

/// The ID of the row of an object.
fn id_of(id: &str) -> u64 {
    Key::default().add(id).finish()
}

/// Where the fold arrow of a row begins.
fn arrow(depth: u16) -> f32 {
    EDGE + f32::from(depth.min(LEVELS)) * LEVEL
}

/// Where its text begins.
fn label(depth: u16) -> f32 {
    arrow(depth) + ARROW + GAP + ICON + GAP
}

fn spec(scale: f32) -> Spec {
    let (surface, text) = (hex(theme::SURFACE), hex(theme::TEXT));
    let flat = |id: &str, icon: Icon, more: &str| {
        format!(
            "Button #{id} \"\" w=22 h=24 radius=5 bg={surface} border={surface} {} {more} -> {id}",
            panel::icon(icon, 16.0, scale)
        )
    };
    let tools: String = TOOLS
        .iter()
        .map(|tool| {
            let [on, off, tip, ink] = tool.values;
            let more = format!(
                "visible=@{on} disabled=@{off} tooltip=@{tip} disabled_tooltip=@{tip} icon_tint=@{ink}"
            );
            format!("        {}\n", flat(tool.id, tool.icon, &more))
        })
        .collect();
    let button = format!(
        "{BUTTON} bg={} border={} color={text}",
        hex(theme::CONTROL),
        hex(theme::BORDER)
    );
    let document = format!(
        r#"use Studio

Window #root "":
  Column fill gap=4:
    Row #bar gap=4 align=center justify=space-between:
      Row gap=3 align=center:
        Button #add @add_text {BUTTON} bg={soft} border={soft} color={text} {plus} icon_tint={text} disabled=@busy tooltip="Create an object" -> add
{tools}
      {more}
    Row gap=4 align=center:
      Input #search placeholder="Search…  tag: has: prefab:" fill {FIELD} tooltip="Space-separated filters that must all match: tag:NAME, has:COMPONENT (includes prefab-inherited), prefab:ID, or text in the ID/label" <-> query
      Button #filter "" w=24 h=24 radius=5 bg=@filter_back border=@filter_back {filter} icon_tint=@filter_ink tooltip=@filter_tip -> filter
    Row gap=4 align=center visible=@new_scene:
      Input #scene_text placeholder="New scene ID" fill {FIELD} <-> scene -> create_scene
      Button #scene_create "Create" {button} disabled=@scene_off disabled_tooltip=@scene_why -> create_scene
      Button #scene_cancel "Cancel" {button} -> cancel
    Column gap=4 visible=@delete_scene:
      Text #delete_text @delete_text wrap=true font=11.5 color={warning}
      Row gap=4 align=center:
        Button #scene_delete "Delete scene" {BUTTON} bg={control} border={border} color={warning} disabled=@busy -> delete_scene
        Button #scene_keep "Cancel" {button} -> cancel
    Text #count @count hit h=18 truncate=true font=11 color=@count_ink tooltip="Drag a row: onto a row = child · onto its top/bottom edge = reorder · here = root"
    Overlay #list fill clip=true:
      Rows #rows fill
      Input #rename x=@rename_x y=@rename_y w=@rename_w {FIELD} visible=@renaming <-> name -> renamed
"#,
        soft = hex(theme::ACCENT_SOFT),
        control = hex(theme::CONTROL),
        border = hex(theme::BORDER),
        warning = hex(WARNING),
        plus = panel::icon(Icon::Add, 16.0, scale),
        filter = panel::icon(Icon::Filter, 16.0, scale),
        more = flat(
            "more",
            Icon::More,
            &format!("icon_tint={text} tooltip=\"Scenes and more\"")
        ),
    );
    Spec {
        document,
        widgets: vec![],
    }
}

/// The eye or the padlock of a row. One that is not set shows on selected rows, and under the
/// pointer.
fn flag(row: &mut Row, icons: [Icon; 2], own: bool, on: bool, selected: bool) {
    let tint = if own {
        Some(WARNING)
    } else if on {
        Some(WARNING.gamma_multiply(0.5))
    } else {
        selected.then_some(MUTED)
    };
    row.add(Cell::Tool(icons[usize::from(on)], tint));
}

impl Editor {
    pub(super) fn hierarchy(&mut self, ui: &mut Ui, actions: &mut Vec<Action>) {
        self.show_panel(ui, "hierarchy", spec, |editor, ui, panel| {
            editor.hierarchy_frame(ui, panel, actions)
        });
    }

    fn hierarchy_frame(
        &mut self,
        ui: &mut Ui,
        panel: &mut Panel,
        actions: &mut Vec<Action>,
    ) -> anyhow::Result<()> {
        let room = ui.available_width();
        // The commands of the toolbar are about the selection.
        let subject = |e: &Editor| Key::default().add((&e.selected, &e.extra)).finish();
        panel.about(subject(self));
        panel.begin(ui)?;
        self.hierarchy_rename(ui, panel, actions);
        self.hierarchy_input(ui, panel, actions);
        let taken = self.hierarchy_clicks(ui, panel);
        let mark = self.hierarchy_drop(ui, panel, taken, actions);

        self.hierarchy_lines();
        // The first layout has not said how high the list is yet.
        let reveal = self.scroll_selection && panel.height("rows") >= ROW;
        let chosen = (reveal).then(|| self.hierarchy_line_of(self.selected.as_deref()));
        if self.renaming.as_ref().is_some_and(|r| {
            // The filter leaves it out: there is no row to type in.
            self.hierarchy_line_of(Some(&r.id)).is_none()
        }) {
            self.renaming = None;
        }
        let mut shown = true;
        panel.end(ui, Some("rows"), |panel| {
            self.write_hierarchy(panel, room);
            shown = self.write_objects(panel, chosen.flatten(), mark);
        })?;
        panel.drew(subject(self));
        if reveal {
            self.scroll_selection = false;
        } else if self.scroll_selection {
            ui.ctx().request_repaint();
        }
        if let Some(renaming) = &mut self.renaming {
            if !renaming.focused && shown {
                panel.focus(ui.ctx(), "rename");
                renaming.focused = true;
                ui.ctx().request_repaint();
            } else if renaming.focused && !shown {
                // Scrolled away: as clicking elsewhere.
                let done = self.renaming.take().expect("it is there");
                actions.extend(self.rename_entity(&done.id, &done.text));
            }
        }
        if let Some(id) = ui_shell::DragAndDrop::payload::<String>(ui.ctx()) {
            let label = self.world.entity(&id).and_then(|e| e.label.as_deref());
            let name = truncate(label.unwrap_or(&id), 24);
            self.drag_ghost(ui.ctx(), &name);
        }
        #[cfg(test)]
        self.mark_hierarchy(panel);
        Ok(())
    }

    /// The rename under way: Enter, Tab and a click elsewhere commit it, Escape does not.
    fn hierarchy_rename(&mut self, ui: &Ui, panel: &mut Panel, actions: &mut Vec<Action>) {
        let Some(renaming) = self.renaming.as_mut().filter(|r| r.focused) else {
            return;
        };
        if let Some(typed) = panel.session().state_str("name") {
            if typed != renaming.text {
                typed.clone_into(&mut renaming.text);
            }
        }
        if ui.input(|i| i.key_pressed(ui_shell::Key::Escape)) {
            self.renaming = None;
        } else if !panel.has_focus("rename") {
            let done = self.renaming.take().expect("it is there");
            actions.extend(self.rename_entity(&done.id, &done.text));
        }
    }

    /// The buttons and the fields.
    fn hierarchy_input(&mut self, ui: &Ui, panel: &mut Panel, actions: &mut Vec<Action>) {
        if let Some(typed) = parts::typed(panel, ["query", "query_shown"]) {
            typed.clone_into(&mut self.search);
        }
        if let Some(typed) = parts::typed(panel, ["scene", "scene_shown"]) {
            typed.clone_into(&mut self.new_scene);
        }
        // What is not about the selection goes on when that changed.
        let mut given = panel.take_late(&LISTS);
        given.extend(panel.take());
        for action in given {
            match action.name.as_str() {
                "add" => self.hierarchy_menu(ui, panel, ADD_MENU),
                "more" => self.hierarchy_menu(ui, panel, MORE_MENU),
                "filter" => self.hierarchy_menu(ui, panel, FILTER_MENU),
                "renamed" => {
                    if let Some(done) = self.renaming.take() {
                        actions.extend(self.rename_entity(&done.id, &done.text));
                    }
                }
                "create_scene" if self.scene_blocked().is_none() => {
                    let id = self.new_scene.trim().to_owned();
                    actions.extend(self.scene_create(&id));
                    self.new_scene.clear();
                    self.hierarchy.ask = None;
                }
                "delete_scene" if !self.dirty() => {
                    if let Some(Ask::DeleteScene(scene)) = self.hierarchy.ask.take() {
                        actions.extend(self.scene_delete(&scene));
                    }
                }
                "cancel" => self.hierarchy.ask = None,
                name => {
                    if let Some(tool) = TOOLS.iter().find(|tool| tool.id == name) {
                        self.run_into(tool.command, actions);
                    }
                }
            }
        }
        if let Some(pick) = self.take_pick(MORE_MENU) {
            // The scene the entry named, unless the list shows another one since.
            let (what, of) = pick.split_once(' ').unwrap_or((&pick, ""));
            let scene = self.filtered_scene().filter(|(id, _)| id == of);
            match (what, scene) {
                ("new", _) => self.hierarchy.ask = Some(Ask::NewScene),
                ("activate" | "deactivate", Some((scene, _))) if !self.dirty() => {
                    actions.extend(self.scene_set_active(&scene, what == "activate"));
                }
                ("delete", Some((scene, _))) => {
                    self.hierarchy.ask = Some(Ask::DeleteScene(scene));
                }
                _ => {}
            }
        }
        // Another scene, or none, is looked at since.
        if let Some(Ask::DeleteScene(asked)) = &self.hierarchy.ask {
            if self.scene.as_ref() != Some(asked) {
                self.hierarchy.ask = None;
            }
        }
    }

    /// The scene the list is filtered to, and whether it is active.
    fn filtered_scene(&self) -> Option<(String, bool)> {
        let scene = self.scene.as_ref()?;
        let scene = self.world.scenes.iter().find(|s| s.id == *scene)?;
        Some((scene.id.clone(), scene.active))
    }

    /// Why the new scene cannot be created.
    fn scene_blocked(&self) -> Option<&'static str> {
        let id = self.new_scene.trim();
        if id.is_empty() {
            Some("Type an ID for the scene")
        } else if self.world.scenes.iter().any(|s| s.id == id) {
            Some("Scene ID already exists")
        } else if self.dirty() {
            Some("Apply or discard the edit in the Inspector first")
        } else {
            None
        }
    }

    /// The object of a row, by the row's ID.
    fn hierarchy_object(&self, row: u64) -> Option<(String, &Line)> {
        let mut lines = self.hierarchy.lines.iter();
        // The lines can still be of the revision before.
        let id = |line: &Line| Some(&self.world.entities.get(line.entity as usize)?.id);
        let line = lines.find(|line| id(line).is_some_and(|id| id_of(id) == row))?;
        Some((id(line)?.clone(), line))
    }

    /// The clicks on the rows. `Some`: an object was taken along since the last frame, and where
    /// it was let go if it was.
    fn hierarchy_clicks(&mut self, ui: &Ui, panel: &mut Panel) -> Option<Option<ui_shell::Pos2>> {
        let mut rows = panel.rows();
        if !panel.holds() {
            // Also when the panel was hidden with a button down.
            rows.release();
        }
        let clicks: Vec<_> = rows.clicks().collect();
        let dragged = rows.drags().next_back();
        std::mem::drop(rows);
        if clicks.is_empty() && dragged.is_none() {
            return None;
        }
        // The world can be another one than the rows were drawn of.
        self.hierarchy_lines();
        let dragged = dragged.and_then(|drag| {
            let (id, _) = self.hierarchy_object(drag.id)?;
            ui_shell::DragAndDrop::set_payload(ui.ctx(), id);
            Some(drag.to.map(|to| panel.global(to)))
        });
        for click in clicks {
            let Some((id, line)) = self.hierarchy_object(click.id) else {
                continue;
            };
            let from = arrow(line.depth);
            let lock = EDGE + TOOL + GAP * 0.5;
            let part = click.part(|x, right| {
                if right < lock {
                    Part::Lock
                } else if right < lock + TOOL + GAP {
                    Part::Eye
                } else if line.branch && (from - 3.0..from + ARROW + 4.0).contains(&x) {
                    Part::Fold
                } else {
                    Part::Name
                }
            });
            match (click.button, part) {
                (PointerButton::Right, _) => {
                    let selected = self.selected.as_deref() == Some(&*id);
                    if !selected && !self.extra.contains(&id) {
                        self.click_select(Some(id), ui_shell::Modifiers::NONE);
                    }
                    self.hierarchy_menu(ui, panel, ROW_MENU);
                }
                (PointerButton::Left, Some(Part::Lock)) => self.set_view_flag(&[id], true),
                (PointerButton::Left, Some(Part::Eye)) => self.set_view_flag(&[id], false),
                (PointerButton::Left, Some(Part::Fold)) => {
                    if !self.collapsed.remove(&id) {
                        self.collapsed.insert(id);
                    }
                }
                (PointerButton::Left, Some(Part::Name)) => {
                    self.click_select(Some(id), ui.input(|i| i.modifiers));
                }
                _ => {}
            }
        }
        dragged
    }

    /// An object dragged over the panel: where it would land, or, let go, its new place.
    /// `taken`: what [`Self::hierarchy_clicks`] gave.
    fn hierarchy_drop(
        &mut self,
        ui: &Ui,
        panel: &Panel,
        taken: Option<Option<ui_shell::Pos2>>,
        actions: &mut Vec<Action>,
    ) -> Option<(Option<u64>, Drop)> {
        let ctx = ui.ctx();
        let dragged = ui_shell::DragAndDrop::payload::<String>(ctx)?;
        // The left button's release drops it, where that was. In the frame it was taken along in,
        // others can have come before.
        let first = || {
            ctx.input(|i| {
                i.events.iter().find_map(|event| match event {
                    ui_shell::Event::PointerButton {
                        pos,
                        button: ui_shell::PointerButton::Primary,
                        pressed: false,
                        ..
                    } => Some(*pos),
                    _ => None,
                })
            })
        };
        let up = taken.unwrap_or_else(first);
        let at = up.or_else(|| ctx.pointer_latest_pos());
        let at = at.filter(|at| panel.owns(ctx, *at))?;
        let (target, drop) = if panel.rect("count").is_some_and(|r| r.contains(at)) {
            (None, Drop::Into)
        } else {
            let list = panel.rect("rows").filter(|r| r.contains(at))?;
            let (row, down) = panel.rows().under(at.y - list.top())?;
            let drop = match down {
                _ if self.hierarchy_filtered() => Drop::Into,
                down if down < 0.28 => Drop::Before,
                down if down > 0.72 => Drop::After,
                _ => Drop::Into,
            };
            (Some(row), drop)
        };
        if up.is_none() {
            let own = target == Some(id_of(&dragged));
            return (!own).then_some((target, drop));
        }
        ui_shell::DragAndDrop::clear_payload(ctx);
        if self.dirty() {
            return None;
        }
        let Some(row) = target else {
            actions.extend(self.reparent_drop(&dragged, None));
            return None;
        };
        self.hierarchy_lines();
        let (target, _) = self.hierarchy_object(row)?;
        if target != *dragged {
            actions.extend(match drop {
                Drop::Into => self.reparent_drop(&dragged, Some(&target)),
                Drop::Before => self.reorder_drop(&dragged, &target, false),
                Drop::After => self.reorder_drop(&dragged, &target, true),
            });
        }
        None
    }

    fn hierarchy_filtered(&self) -> bool {
        self.scene.is_some() || !self.search.is_empty()
    }

    /// The line of the object `id`, if the list has it.
    fn hierarchy_line_of(&self, id: Option<&str>) -> Option<usize> {
        let id = id?;
        let entity = self.world.entities.iter().position(|e| e.id == id)? as u32;
        let mut lines = self.hierarchy.lines.iter();
        lines.position(|line| line.entity == entity)
    }

    /// Makes the lines anew if something they are made of changed, and opens the tree down to a
    /// selection that is to be scrolled to.
    fn hierarchy_lines(&mut self) {
        self.hierarchy_make();
        if !self.scroll_selection || self.hierarchy_filtered() {
            return;
        }
        let entities = &self.world.entities;
        let chosen = self.selected.as_ref();
        let mut at = chosen.and_then(|id| entities.iter().position(|e| e.id == *id));
        let mut opened = false;
        // A world is checked for circles, but one that is broken must not hang the editor.
        for _ in 0..entities.len() {
            at = at
                .and_then(|at| self.hierarchy.parents[at])
                .map(|p| p as usize);
            let Some(parent) = at else { break };
            opened |= self.collapsed.remove(&entities[parent].id);
        }
        if opened {
            self.hierarchy_make();
        }
    }

    fn hierarchy_make(&mut self) {
        let own = [self.view_flags(false), self.view_flags(true)];
        let key = Key::default()
            .add((
                self.world_version,
                &self.world.id,
                &self.search,
                &self.scene,
            ))
            .add((&self.collapsed, own))
            .finish();
        if self.hierarchy.key == key {
            return;
        }
        let flagged = [self.view_flagged(false), self.view_flagged(true)];
        let graph = Hierarchy::new(&self.world);
        let entities = self.world.entities.iter().enumerate();
        let index: HashMap<&str, u32> = entities.map(|(at, e)| (&*e.id, at as u32)).collect();
        let parent = |e: &axiom_core::Entity| {
            let parent = graph.parents.get(&*e.id)?;
            index.get(parent).copied()
        };
        let parents = self.world.entities.iter().map(parent).collect();
        let line = |id: &str, depth: u16, branch: bool| Line {
            entity: index[id],
            depth,
            branch,
            active: graph.active(id),
            flags: [flagged[0].contains(id), flagged[1].contains(id)],
        };
        let mut lines = std::mem::take(&mut self.hierarchy.lines);
        lines.clear();
        if self.hierarchy_filtered() {
            let term = self.search.to_lowercase();
            let wanted = |id: &str| {
                self.scene.as_deref().is_none_or(|scene| {
                    let scenes = graph.memberships.get(id);
                    scenes.is_some_and(|scenes| scenes.contains(&scene))
                })
            };
            let objects = graph.objects.iter();
            let matching =
                objects.filter(|(id, e)| wanted(id) && search_matches(&self.world, e, &term));
            lines.extend(matching.map(|(id, _)| line(id, 0, false)));
        } else {
            let mut stack: Vec<(&str, u16)> = vec![];
            let roots = graph.children.get(&None).into_iter().flatten();
            stack.extend(roots.rev().map(|id| (*id, 0)));
            while let Some((id, depth)) = stack.pop() {
                let below = graph.children.get(&Some(id));
                lines.push(line(id, depth, below.is_some()));
                if let Some(below) = below.filter(|_| !self.collapsed.contains(id)) {
                    let deeper = depth.saturating_add(1);
                    stack.extend(below.iter().rev().map(|id| (*id, deeper)));
                }
            }
        }
        let view = &mut self.hierarchy;
        (view.key, view.lines, view.parents) = (key, lines, parents);
        #[cfg(test)]
        {
            view.builds += 1;
        }
    }

    /// Everything but the list. `room`: the width of the panel.
    fn write_hierarchy(&self, panel: &mut Panel, room: f32) {
        // In a narrow panel Add shows only its icon, and what does not fit is in "…".
        let (add, fit) = tools_that_fit(room);
        let mut v = panel.values();
        v.text("add_text", add);
        v.flag("busy", self.dirty());
        for (at, tool) in TOOLS.iter().enumerate() {
            let [on, off, tip, ink] = tool.values;
            v.flag(on, at < fit);
            if at >= fit {
                continue;
            }
            let title = super::commands::command(tool.command).map_or(tool.command, |c| c.title);
            let blocked = self.command_blocked(tool.command);
            let says = match &blocked {
                Some(reason) => format!("{title} · {reason}"),
                None => format!("{title}  {}", self.shortcut_text(tool.command)),
            };
            let color = if blocked.is_some() {
                theme::TEXT.gamma_multiply(0.35)
            } else {
                theme::TEXT
            };
            v.tool(
                [tip, off, ink],
                format_args!("{says}"),
                blocked.is_some(),
                color,
            );
        }
        v.text("query", &self.search);
        v.text("query_shown", &self.search);
        let on = self.scene.is_some();
        let [ink, back] = if on {
            [theme::ACCENT, theme::ACCENT_SOFT]
        } else {
            [theme::TEXT, theme::SURFACE]
        };
        v.ink("filter_ink", ink);
        v.ink("filter_back", back);
        match &self.scene {
            Some(scene) => v.text("filter_tip", format_args!("Scene filter: {scene}")),
            None => v.text("filter_tip", "Scene filter: all scenes"),
        }
        let ask = self.hierarchy.ask.as_ref();
        v.flag("new_scene", ask == Some(&Ask::NewScene));
        v.text("scene", &self.new_scene);
        v.text("scene_shown", &self.new_scene);
        let why = self.scene_blocked();
        v.flag("scene_off", why.is_some());
        v.text("scene_why", why.unwrap_or_default());
        if let Some(Ask::DeleteScene(scene)) = ask {
            let text = format_args!(
                "Delete the scene {scene}? It removes the membership; objects are kept."
            );
            v.text("delete_text", text);
        }
        v.flag("delete_scene", matches!(ask, Some(Ask::DeleteScene(_))));
        let objects = self.hierarchy.lines.len();
        let selected = self.extra.len() + usize::from(self.selected.is_some());
        if selected > 1 {
            let text = format_args!("{objects} objects · {selected} selected · drop here = root");
            v.text("count", text);
        } else {
            v.text(
                "count",
                format_args!("{objects} objects · drop here = root"),
            );
        }
    }

    /// The rows on screen, with the field of a rename over its row. `to`: scrolls there.
    /// `false`: the row of the rename is not on screen.
    fn write_objects(
        &self,
        panel: &mut Panel,
        to: Option<usize>,
        mark: Option<(Option<u64>, Drop)>,
    ) -> bool {
        let root = matches!(mark, Some((None, _)));
        let ink = if root { theme::ACCENT } else { MUTED };
        panel.values().ink("count_ink", ink);
        let renaming = self.renaming.as_ref();
        let key = Key::default()
            .add((self.hierarchy.key, &self.selected, &self.extra))
            .add(renaming.map(|r| &r.id))
            .finish();
        let size = panel.size("rows");
        let own = [self.view_flags(false), self.view_flags(true)];
        let write = |at: usize, row: &mut Row| self.write_object(row, at, own);
        let count = self.hierarchy.lines.len();
        let mut rows = panel.rows();
        rows.height = ROW;
        rows.draggable = true;
        let mut changed = rows.fill(size.y, count, key, write);
        if let Some(to) = to {
            rows.reveal(to);
            changed |= rows.fill(size.y, count, key, write);
        }
        changed |= rows.mark(mark.and_then(|(row, drop)| Some((row?, drop))));
        let line = renaming.and_then(|r| self.hierarchy_line_of(Some(&r.id)));
        let all = axiom_ui::Rect::new(0.0, 0.0, size.x, size.y);
        let place = line.and_then(|line| Some((line, rows.place(all, line)?)));
        std::mem::drop(rows);
        if changed {
            panel.redraw();
        }
        let mut v = panel.values();
        v.flag("renaming", place.is_some());
        if let (Some((line, place)), Some(renaming)) = (place, renaming) {
            let x = label(self.hierarchy.lines[line].depth) - 4.0;
            v.length("rename_x", x);
            v.length("rename_y", place.y + 1.0);
            v.length("rename_w", (place.w - x - 4.0).max(60.0));
            v.text("name", &renaming.text);
        }
        place.is_some()
    }

    fn write_object(
        &self,
        row: &mut Row,
        at: usize,
        own: [Option<&std::collections::BTreeSet<String>>; 2],
    ) {
        let line = &self.hierarchy.lines[at];
        let entity = &self.world.entities[line.entity as usize];
        let id = &entity.id;
        let filtered = self.hierarchy_filtered();
        let current = self.selected.as_ref() == Some(id);
        let selected = current || self.extra.contains(id);
        row.id(id_of(id)).select(selected).current(current);
        let space = |width: f32| {
            Cell::Text(Text {
                text: String::new(),
                color: MUTED,
                size: 11.0,
                mono: false,
                width,
                cut: false,
            })
        };
        if line.depth > 0 {
            row.add(space(arrow(line.depth) - EDGE - GAP));
        }
        let collapsed = self.collapsed.contains(id);
        if line.branch {
            let icon = if collapsed {
                Icon::ChevronRight
            } else {
                Icon::ChevronDown
            };
            row.add(Cell::Icon {
                icon,
                size: ARROW,
                tint: MUTED,
            });
        } else {
            row.add(space(ARROW));
        }
        let (mut icon, kind) = entity_icon(&self.world, entity, line.branch);
        if icon == Icon::Folder && !collapsed && !filtered {
            icon = Icon::FolderOpen;
        }
        row.add(Cell::Icon {
            icon,
            size: ICON,
            tint: if selected { theme::TEXT } else { MUTED },
        });
        if self.renaming.as_ref().is_some_and(|r| r.id == *id) {
            return;
        }
        let color = if line.flags[0] {
            MUTED.gamma_multiply(0.6)
        } else if line.active && entity.prefab.is_some() {
            theme::PREFAB
        } else {
            MUTED
        };
        let mut text = String::new();
        if filtered {
            // The rows are flat: the ancestors say where it is.
            self.path_of(&self.world, line.entity, &mut text);
        }
        text += entity.label.as_deref().unwrap_or(id);
        row.add(Cell::Text(Text {
            text,
            color,
            size: 12.5,
            mono: false,
            width: 0.0,
            cut: true,
        }));
        row.add(Cell::Space);
        for (n, icons) in [[Icon::Eye, Icon::EyeOff], [Icon::Unlock, Icon::Lock]]
            .into_iter()
            .enumerate()
        {
            let own = own[n].is_some_and(|set| set.contains(id));
            flag(row, icons, own, line.flags[n], selected);
        }
        row.tip(id).tip("\n").tip(kind);
        for (badge, _) in badges(&self.world, entity) {
            row.tip("\n").tip(badge_meaning(badge));
        }
        row.tip("\nEye (H) / padlock (L): hidden / not pickable in the editor view only");
    }

    /// The labels of the next two ancestors of an entity, the nearer one last.
    fn path_of(&self, world: &World, entity: u32, out: &mut String) {
        let parent = |at: u32| self.hierarchy.parents[at as usize];
        let near = parent(entity);
        for at in [near.and_then(parent), near].into_iter().flatten() {
            let e = &world.entities[at as usize];
            *out += &truncate(e.label.as_deref().unwrap_or(&e.id), 10);
            *out += " › ";
        }
    }

    fn hierarchy_menu(&mut self, ui: &Ui, panel: &Panel, menu: &'static str) {
        let below = |id: &str| panel.rect(id).map(|r| r.left_bottom() + vec2(0.0, 2.0));
        let at = match menu {
            ADD_MENU => below("add"),
            MORE_MENU => below("more"),
            FILTER_MENU => below("filter"),
            _ => ui.ctx().pointer_latest_pos(),
        };
        // What does not fit the toolbar when it opens is in the menu.
        let (_, fit) = tools_that_fit(panel.size("bar").x);
        // The entries of a row are about the selection it was opened on: another one closes it.
        let of = (menu == ROW_MENU).then(|| self.selection());
        let items = move |editor: &Editor| match &of {
            Some(of) if editor.selection() != *of => vec![],
            _ => editor.hierarchy_items(menu, fit),
        };
        self.panel_menu = at.map(|at| PanelMenu {
            panel: "hierarchy",
            id: menu,
            at,
            items: Box::new(items),
        });
        ui.ctx().request_repaint();
    }

    fn hierarchy_items(&self, menu: &'static str, fit: usize) -> Vec<PanelItem> {
        let command = |(id, label): (&'static str, &str)| PanelItem::command(self, id, label);
        let titled = |id: &'static str| {
            let title = super::commands::command(id).map_or(id, |c| c.title);
            command((id, title))
        };
        let line = |item: PanelItem| PanelItem { line: true, ..item };
        match menu {
            ADD_MENU => CREATE.into_iter().map(command).collect(),
            FILTER_MENU => {
                let all = PanelItem {
                    checked: self.scene.is_none(),
                    ..PanelItem::new("All scenes", BarRun::Scene(None))
                };
                let scene = |s: &axiom_core::Scene| {
                    let end = if s.active { "" } else { " · inactive" };
                    PanelItem {
                        checked: self.scene.as_ref() == Some(&s.id),
                        ..PanelItem::new(
                            format!("{}{end}", s.id),
                            BarRun::Scene(Some(s.id.clone())),
                        )
                    }
                };
                let scenes = self.world.scenes.iter().map(scene);
                std::iter::once(all).chain(scenes).collect()
            }
            MORE_MENU => {
                let busy = self.dirty();
                let edit = "Apply or discard the edit in the Inspector first";
                let why = if busy { edit } else { "" };
                let scene = self.filtered_scene();
                let of_scene = |what: &str| {
                    let label = match &scene {
                        Some((id, _)) => format!("{what} scene {id}"),
                        None => format!("{what} scene (filter to one first)"),
                    };
                    let id = scene.as_ref().map_or("", |(id, _)| id);
                    let pick = format!("{} {id}", what.to_lowercase());
                    PanelItem {
                        disabled: busy || scene.is_none(),
                        why,
                        ..PanelItem::new(label, BarRun::Pick(MORE_MENU, pick))
                    }
                };
                let active = scene.as_ref().is_none_or(|(_, active)| *active);
                let new = PanelItem {
                    disabled: busy,
                    why,
                    ..PanelItem::new("New scene…", BarRun::Pick(MORE_MENU, "new".into()))
                };
                let mut items = vec![
                    new,
                    of_scene(if active { "Deactivate" } else { "Activate" }),
                    of_scene("Delete"),
                ];
                let first = items.len();
                items.extend(TOOLS.iter().skip(fit).map(|tool| titled(tool.command)));
                items.extend(
                    [
                        "edit.select_children",
                        "object.create_prefab",
                        "edit.copy",
                        "edit.toggle_hidden",
                        "edit.toggle_locked",
                    ]
                    .map(titled),
                );
                items[first].line = true;
                items
            }
            _ => {
                let child = |(id, label)| PanelItem {
                    group: Some("Create Child"),
                    ..command((id, label))
                };
                vec![
                    child(("object.child_empty", "Empty")),
                    child(("object.child_cube", "Cube")),
                    child(("object.child_camera", "Camera")),
                    command(("edit.rename", "Rename")),
                    command(("edit.duplicate", "Duplicate")),
                    command(("edit.delete", "Delete")),
                    command(("object.group", "Create Group")),
                    line(command(("edit.copy", "Copy ID"))),
                    command(("file.copy_context", "Copy Context for AI")),
                    command(("edit.select_children", "Select Children")),
                    command(("object.create_prefab", "Create Prefab From Selection")),
                    command(("edit.frame", "Focus")),
                    line(command(("edit.toggle_hidden", "Hide / Show (Editor View)"))),
                    command(("edit.toggle_locked", "Lock / Unlock (Editor View)")),
                ]
            }
        }
    }

    #[cfg(test)]
    fn mark_hierarchy(&mut self, panel: &Panel) {
        use crate::ui_shell::{pos2, Rect};
        const ROWS: [&str; 5] = ["row:", "label:", "fold:", "eye:", "lock:"];
        self.rects.retain(|key, _| {
            let ours = |start: &&str| key.starts_with(*start);
            !ROWS.iter().any(ours) && !ours(&"hierarchy:") && key != "rename"
        });
        let mut mark = |key: String, rect: Option<Rect>| {
            self.rects.extend(rect.map(|r| (key, r)));
        };
        for id in ["add", "more", "filter", "search", "count", "rows"] {
            mark(format!("hierarchy:{id}"), panel.rect(id));
        }
        for id in ["scene_text", "scene_create", "scene_delete"] {
            mark(format!("hierarchy:{id}"), panel.rect(id));
        }
        for tool in &TOOLS {
            mark(format!("hierarchy:{}", tool.command), panel.rect(tool.id));
        }
        mark("rename".into(), panel.rect("rename"));
        for (at, line) in self.hierarchy.lines.iter().enumerate() {
            let Some(row) = panel.row_rect("rows", at).filter(|r| r.is_positive()) else {
                continue;
            };
            let id = &self.world.entities[line.entity as usize].id;
            let part = |from: f32, to: f32| {
                Some(Rect::from_min_max(
                    pos2(from, row.top()),
                    pos2(to, row.bottom()),
                ))
            };
            let (left, right) = (row.left(), row.right() - EDGE);
            mark(format!("row:{id}"), Some(row));
            if line.branch {
                let from = left + arrow(line.depth);
                mark(format!("fold:{id}"), part(from, from + ARROW));
            }
            let from = left + label(line.depth);
            mark(format!("label:{id}"), part(from, from + 40.0));
            mark(format!("lock:{id}"), part(right - TOOL, right));
            let eye = right - TOOL - GAP;
            mark(format!("eye:{id}"), part(eye - TOOL, eye));
        }
    }
}

/// What the Add button says and how many of [`TOOLS`] have room in a panel `room` wide.
fn tools_that_fit(room: f32) -> (&'static str, usize) {
    const STEP: f32 = 25.0;
    let left = |add: f32| ((room - add - 8.0) / STEP).max(0.0) as usize;
    // One place is for "…".
    if left(74.0) > TOOLS.len() {
        ("Add", TOOLS.len())
    } else {
        ("", left(34.0).saturating_sub(1).min(TOOLS.len()))
    }
}
