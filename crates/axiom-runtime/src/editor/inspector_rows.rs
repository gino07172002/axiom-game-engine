//! The rows of the Inspector's list that are not the fields of a form: the headers of its cards
//! with their tools, and what else there is to say and to click about an object.
use super::form_view::{cut, more, names_width, text, Around, Piece, HEIGHT};
use super::icons::Icon;
use super::inspector::View;
use super::prefab_overrides::OverrideSet;
use super::rows::{Cell, Click, Row, GAP, TOOL};
use super::theme::{ACCENT, CARD, CONTROL, MUTED, PREFAB, TEXT, WARNING};
use super::{Draft, Editor};
use crate::ui_shell;
use axiom_core::path::PathSpline;
use axiom_core::{Entity, Prefab, World};
use serde_json::Value;

/// Edge of a [`Cell::Icon`] that turns a card, and of a [`Cell::Check`].
const TURN: f32 = 12.0;
const CHECK: f32 = 14.0;
/// How wide the buttons of [`keys`] are.
const KEY: f32 = 112.0;

/// What is where in the header of a card.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Part {
    Fold,
    Check,
    Title,
    /// Counted from the right end.
    Tool(usize),
}

/// The part `x` from the left and `right` from the right end of a header.
pub(super) fn part(check: bool, tools: usize) -> impl Fn(f32, f32) -> Part {
    move |x, right| {
        let fold = 6.0 + TURN + GAP * 0.5;
        let tool = ((right - 6.0 + GAP * 0.5) / (TOOL + GAP)).floor();
        if x < fold {
            Part::Fold
        } else if check && x < fold + CHECK + GAP {
            Part::Check
        } else if (0.0..tools as f32).contains(&tool) {
            Part::Tool(tool as usize)
        } else {
            Part::Title
        }
    }
}

/// Which of the buttons of [`keys`] was clicked.
pub(super) fn key(click: &Click) -> Option<usize> {
    click.part(|x, _| ((x - 6.0) / (KEY + GAP)).max(0.0) as usize)
}

fn keys(row: &mut Row, all: &[(&str, bool)]) {
    for (says, on) in all {
        row.add(Cell::Field {
            text: (*says).to_owned(),
            ink: if *on { TEXT } else { MUTED },
            back: CONTROL,
            width: KEY,
        });
    }
}

/// The places of the parts of a header in its row, by their names.
#[cfg(test)]
fn places(
    row: ui_shell::Rect,
    tools: usize,
) -> (ui_shell::Rect, ui_shell::Rect, Vec<ui_shell::Rect>) {
    let place = |x: f32, w: f32| {
        ui_shell::Rect::from_min_size(
            row.min + ui_shell::vec2(x, 0.0),
            ui_shell::vec2(w, row.height()),
        )
    };
    (
        place(6.0, TURN),
        place(6.0 + TURN + GAP, CHECK),
        places_of_tools(row, tools),
    )
}

#[cfg(test)]
fn places_of_tools(row: ui_shell::Rect, tools: usize) -> Vec<ui_shell::Rect> {
    let tool = |at: usize| {
        let right = 6.0 + at as f32 * (TOOL + GAP) + TOOL;
        let min = ui_shell::pos2(row.max.x - right, row.min.y);
        ui_shell::Rect::from_min_size(min, ui_shell::vec2(TOOL, row.height()))
    };
    (0..tools).map(tool).collect()
}

/// Icon of a component card (by the component's family).
fn component_icon(key: &str) -> Icon {
    let family = key.split('.').next().unwrap_or(key);
    match key {
        "render.camera" => Icon::Camera,
        "render.light" => Icon::LightPoint,
        "render.material" => Icon::Material,
        "render.mesh" | "render.geometry" => Icon::Mesh,
        "audio.listener" => Icon::AudioListener,
        "camera.follow" => Icon::CameraFollow,
        "fsm.agent" => Icon::Fsm,
        _ => match family {
            "animation" => Icon::Animation,
            "audio" => Icon::Audio,
            "trigger" => Icon::Trigger,
            "path" => Icon::Path,
            "nav" => Icon::Nav,
            "interact" => Icon::Interact,
            "tween" => Icon::Tween,
            "physics" | "combat" => Icon::Collider,
            "vfx" | "postfx" => Icon::Vfx,
            "ui" => Icon::UiDocument,
            "input" => Icon::Input,
            "behavior" | "fsm" => Icon::Behavior,
            "render" => Icon::Mesh,
            _ => Icon::Entity,
        },
    }
}

/// The tools of the header of a component, from the right end.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Tool {
    More,
    Reset,
    Graph,
    Play,
}

/// The field of a component that names what its "Edit Graph" opens.
pub(super) fn graph_field(component: &str) -> Option<&'static str> {
    match component {
        "fsm.agent" => Some("machine"),
        "animation.controller" => Some("controller"),
        _ => None,
    }
}

pub(super) fn playable(component: &str) -> bool {
    matches!(component, "tween.clips" | "audio.source")
}

/// `there`: the object has the component, or its prefab does.
pub(super) fn tools(component: &str, there: bool, open: bool) -> &'static [Tool] {
    match component {
        _ if !there => &[],
        "core.transform" => &[Tool::More, Tool::Reset],
        _ if open && playable(component) => &[Tool::More, Tool::Reset, Tool::Play],
        _ if open && graph_field(component).is_some() => &[Tool::More, Tool::Reset, Tool::Graph],
        _ => &[Tool::More, Tool::Reset],
    }
}

/// What the rows are about.
pub(super) struct List<'a> {
    pub editor: &'a Editor,
    pub view: &'a View,
    pub draft: &'a Draft,
    pub entity: &'a Entity,
    pub inherited: Option<&'a Prefab>,
    /// The flag of the open component, if its form has one; `Some(None)`: mixed.
    pub flag: Option<Option<bool>>,
    /// The open component names a graph.
    pub graph: bool,
    pub live: Vec<String>,
    /// It has a clip, and what there is to say about the file of that.
    pub audio: Option<Option<String>>,
    pub path: Option<PathSpline>,
    /// It is a camera, and whether the Inspector floats: there it cannot be looked through.
    pub camera: Option<bool>,
    /// Rows of room for the picture of the camera ([`Self::fit`]); why there is none.
    pub preview: Option<Result<usize, &'static str>>,
    /// Rows of room for the timeline.
    pub tween: Option<usize>,
    /// Nothing is edited that is not written.
    pub clean: bool,
    pub editable: bool,
    /// How wide the names of the fields are.
    pub names: f32,
    /// What the list is made of, and that with the width it is made for.
    pub of: u64,
    pub key: u64,
}

impl List<'_> {
    /// Makes it for rows as wide as `width`.
    pub(super) fn fit(&mut self, width: f32) {
        let width = width.max(1.0);
        self.names = names_width(width);
        self.preview = self.camera.map(|floating| match floating {
            _ if !self.editor.prefs.camera_preview => Ok(0),
            true => Err("Dock the Inspector to see the preview."),
            false => Ok(rows_for((width * 9.0 / 16.0).clamp(60.0, 200.0))),
        });
        let mut key = super::canvas::Key::default();
        self.key = key.add((self.of, self.preview)).nums([width]).finish();
    }

    /// The places of what is in the rows on screen.
    #[cfg(test)]
    pub(super) fn mark(
        &self,
        panel: &super::panel::Panel,
        form: &super::form_view::FormView,
        rects: &mut std::collections::HashMap<String, ui_shell::Rect>,
    ) {
        let kinds = [
            "component:",
            "tag:",
            "inspector:",
            "override:",
            "transform:",
        ];
        rects.retain(|key, _| !kinds.iter().any(|kind| key.starts_with(kind)));
        // The fields of the component by their own pointers, and what of them is marked.
        let mut more = vec![];
        for (key, rect) in rects.iter().filter(|(key, _)| key.starts_with("form:")) {
            if let Some((what, field)) = key.split_once("/component/") {
                more.push((format!("{what}/{field}"), *rect));
            }
            let marked = |at: &str| {
                let (set, at) = self.editor.marks(self.draft, self.entity, at)?;
                set.marked(at).map(|_| format!("override:{at}"))
            };
            let line = key.strip_prefix("form:line:").and_then(marked);
            let line = line.or_else(|| Some(key.strip_prefix("form:own:")?.to_owned()));
            more.extend(line.map(|line| (line, *rect)));
        }
        let kept = |(key, _): &(String, _)| key.starts_with("form:") || key.contains(':');
        rects.extend(more.into_iter().filter(kept));
        let place = |name: &str| panel.row_rect("rows", form.own(name)?);
        let components = self
            .components()
            .into_iter()
            .map(|c| (format!("card:{c}"), &**c));
        for (name, component) in components.chain([("pose".to_owned(), "core.transform")]) {
            let Some(row) = place(&name) else {
                continue;
            };
            let tools = self.tools(component);
            let (fold, check, places) = places(row, tools.len());
            rects.insert(format!("component:{component}"), row);
            rects.insert(format!("component:fold:{component}"), fold);
            if self.enabled(component).is_some() {
                rects.insert(format!("component:enabled:{component}"), check);
            }
            for (tool, place) in tools.iter().zip(places) {
                let tool = match tool {
                    Tool::More => "menu",
                    Tool::Reset => "reset",
                    Tool::Graph => "edit_graph",
                    Tool::Play => "play",
                };
                rects.insert(format!("component:{tool}@{component}"), place);
                if self.draft.component == component {
                    rects.insert(format!("component:{tool}"), place);
                }
            }
        }
        let list = panel.rect("rows").unwrap_or(ui_shell::Rect::NOTHING);
        if let (Some(at), Some(row)) = (form.own("components"), place("components")) {
            let all = axiom_ui::Rect::new(list.min.x, list.min.y, list.width(), list.height());
            if let Some(button) = panel.rows().button(all, at) {
                let (from, to) = (list.min.x + button.x, list.min.x + button.right());
                let place = ui_shell::Rect::from_x_y_ranges(from..=to, row.top()..=row.bottom());
                rects.insert("component:add".into(), place);
            }
        }
        let keyed = [
            ("path_keys", ["path_add", "path_remove"]),
            ("object_keys", ["duplicate", "delete"]),
            ("stage", ["stage", "unstage"]),
        ];
        for (name, both) in keyed {
            for (at, key) in both.into_iter().enumerate() {
                if let Some(row) = place(name) {
                    let min = row.min + ui_shell::vec2(6.0 + at as f32 * (KEY + GAP), 0.0);
                    let key = format!("inspector:{key}");
                    rects.insert(
                        key,
                        ui_shell::Rect::from_min_size(min, ui_shell::vec2(KEY, row.height())),
                    );
                }
            }
        }
        for (tag, ..) in self.editor.tag_ui.shown().0 {
            if let Some(row) = place(&format!("tag:{tag}")) {
                let remove = places_of_tools(row, 1);
                rects.insert(format!("tag:remove:{tag}"), remove[0]);
            }
        }
        for name in [
            "merge", "live", "apply", "preview", "reload", "copy", "filter", "json",
        ] {
            if let Some(place) = panel.rect(name) {
                rects.insert(format!("inspector:{name}"), place);
            }
        }
    }

    pub(super) fn own(&self, component: &str) -> bool {
        self.entity.components.contains_key(component)
    }

    pub(super) fn inherits(&self, component: &str) -> bool {
        self.inherited
            .is_some_and(|prefab| prefab.components.contains_key(component))
    }

    /// The lines of the JSON of `component` that override the prefab, and what each is. None while
    /// something is edited: they are of what is written.
    pub(super) fn json_marks<'b>(
        &'b self,
        component: &str,
    ) -> impl Iterator<Item = (&'b OverrideSet, usize, &'b str)> {
        let marks = self.own(component) && self.inherits(component) && self.clean && self.editable;
        let set = self.editor.overrides.get(component).filter(|_| marks);
        set.into_iter().flat_map(|set| {
            let lines = set.json_lines.iter();
            lines.map(move |(line, at)| (set, *line, at.as_str()))
        })
    }

    fn open(&self, section: &str) -> bool {
        !self.view.closed.contains(section)
    }

    /// The object's components in order; also one that is only being staged.
    pub(super) fn components(&self) -> Vec<&String> {
        let inherited = self.inherited.into_iter().flat_map(|p| p.components.keys());
        let all = self.entity.components.keys().chain(inherited);
        let mut all: Vec<&String> = all.filter(|key| *key != "core.transform").collect();
        all.sort();
        all.dedup();
        let open = &self.draft.component;
        let staged = !open.is_empty() && open != "core.transform" && !all.contains(&open);
        all.extend(staged.then_some(open));
        all
    }

    /// The flag in the header of a component, if it has one; `Some(None)`: mixed.
    pub(super) fn enabled(&self, component: &str) -> Option<Option<bool>> {
        if self.draft.component == component && self.flag.is_some() {
            return self.flag;
        }
        let flag = |value: &Value| value.get("enabled").and_then(Value::as_bool);
        let own = self.entity.components.get(component).and_then(flag);
        let inherited = || self.inherited?.components.get(component).and_then(flag);
        let default = || super::inspector::flag_default(self.editor, component);
        own.or_else(inherited).or_else(default).map(Some)
    }

    pub(super) fn tools(&self, component: &str) -> &'static [Tool] {
        let there = self.own(component) || self.inherits(component);
        let open = self.draft.component == component;
        tools(component, there || component == "core.transform", open)
    }

    /// Whether a tool can be used now.
    pub(super) fn can(&self, component: &str, tool: Tool) -> bool {
        let ready = self.clean && self.editable;
        ready
            && match tool {
                Tool::More | Tool::Play => true,
                Tool::Reset => (self.editor).resettable(self.view, self.entity, component),
                Tool::Graph => self.graph,
            }
    }

    fn section(&self, row: &mut Row, name: &str, icon: Icon, title: &str) {
        turn(row, self.open(name));
        row.add(icon_of(icon, ACCENT)).add(text(title, TEXT, 0.0));
        row.back(CARD);
    }

    fn header(&self, row: &mut Row, component: &str) {
        let pose = component == "core.transform";
        let open = if pose {
            self.open("pose")
        } else {
            self.draft.component == component
        };
        turn(row, open);
        if let Some(on) = self.enabled(component).filter(|_| !pose) {
            row.add(Cell::Check(on));
        }
        let ink = if open || pose { ACCENT } else { MUTED };
        if pose {
            row.add(icon_of(Icon::Move, ink));
            row.add(text("Transform", TEXT, 0.0));
        } else {
            row.add(icon_of(component_icon(component), ink));
            row.add(Cell::Text(super::rows::Text {
                text: component.to_owned(),
                color: TEXT,
                size: 12.0,
                mono: false,
                width: 0.0,
                cut: true,
            }));
        }
        row.add(Cell::Space).back(CARD);
        for tool in self.tools(component).iter().rev() {
            let icon = match tool {
                Tool::More => {
                    row.add(more(self.can(component, *tool)));
                    continue;
                }
                Tool::Reset => Icon::Reset,
                Tool::Graph => Icon::Graphs,
                Tool::Play => Icon::Play,
            };
            let ink = if self.can(component, *tool) {
                MUTED
            } else {
                MUTED.gamma_multiply(0.4)
            };
            row.add(Cell::Tool(icon, Some(ink)));
        }
        for tool in self.tools(component).iter().rev() {
            row.tip(match tool {
                Tool::Play => "Play: starts Play and plays this clip / source\n",
                Tool::Graph => "Edit Graph: opens what it runs in the Graphs tab\n",
                Tool::Reset if self.inherits(component) => {
                    "Reset: drops the override, back to the prefab's values (ACL: reset SEL COMPONENT)\n"
                }
                Tool::Reset => "Reset to the default values (ACL: reset SEL COMPONENT)\n",
                Tool::More => "…: copy, paste, remove",
            });
        }
    }
}

fn turn(row: &mut Row, open: bool) {
    row.add(Cell::Icon {
        icon: if open {
            Icon::ChevronDown
        } else {
            Icon::ChevronRight
        },
        size: TURN,
        tint: MUTED,
    });
}

fn icon_of(icon: Icon, tint: ui_shell::Color32) -> Cell {
    Cell::Icon {
        icon,
        size: 15.0,
        tint,
    }
}

/// A line that says something, all of it in its tooltip.
fn says(row: &mut Row, what: &str) {
    row.add(cut(what, MUTED)).tip(what);
}

/// Names of rows that are more than one of a kind.
fn rooms(of: &str, count: usize) -> impl Iterator<Item = Piece> + '_ {
    (0..count).map(move |at| Piece::Own(format!("{of}:{at}")))
}

/// How many rows are as high as `height`.
pub(super) fn rows_for(height: f32) -> usize {
    (height / HEIGHT).ceil().max(1.0) as usize
}

impl Around for List<'_> {
    fn key(&self) -> u64 {
        self.key
    }

    fn pieces(&self) -> Vec<Piece> {
        let mut out = vec![];
        let own = |name: &str| Piece::Own(name.to_owned());
        if let Some(preview) = &self.preview {
            out.push(own("preview"));
            match preview {
                Ok(rows) => out.extend(rooms("room:preview", *rows)),
                Err(_) => out.push(own("preview_says")),
            }
        }
        if !self.live.is_empty() {
            out.push(own("live"));
            if self.open("live") {
                out.extend(rooms("live", self.live.len()));
            }
        }
        out.push(own("object"));
        if self.open("object") {
            out.push(Piece::Form("/object", false));
            out.push(own("id"));
            if self.entity.prefab.is_some() {
                out.push(own("prefab"));
            }
            out.push(own("tags"));
            if self.editor.tag_ui.expanded {
                let (chips, known) = self.editor.tag_ui.shown();
                out.extend(chips.map(|(tag, ..)| Piece::Own(format!("tag:{tag}"))));
                out.push(Piece::Form("/tags", false));
                if !self.editor.tag_ui.input.trim().is_empty() {
                    out.push(own("tag_add"));
                }
                out.extend(
                    known
                        .into_iter()
                        .map(|t| Piece::Own(format!("suggest:{t}"))),
                );
            }
        }
        if let Some(rows) = self.tween {
            // First for animated objects: the Inspector is short on laptop screens, and the
            // timeline is what one edits on them.
            out.push(own("tween"));
            if self.open("tween") {
                out.extend(rooms("room:tween", rows));
            }
        }
        out.push(own("components"));
        out.push(own("pose"));
        if self.open("pose") {
            out.push(match self.draft.transform {
                Some(_) => Piece::Form("/transform", false),
                None => own("add_pose"),
            });
        }
        for component in self.components() {
            out.push(Piece::Own(format!("card:{component}")));
            if self.draft.component != *component {
                continue;
            }
            let (mine, inherits) = (self.own(component), self.inherits(component));
            if !mine && !inherits && !self.editor.knows_component(component) {
                out.push(own("unknown"));
            }
            if component == "render.mesh" {
                out.push(own("blocker"));
            }
            if self.draft.json_mode {
                out.push(own("json"));
                let marks = self.json_marks(component);
                out.extend(marks.map(|(.., at)| Piece::Own(format!("override:{at}"))));
                out.push(own("stage"));
            } else {
                out.push(Piece::Form("/component", true));
                if !mine && inherits {
                    out.push(own("inherited"));
                }
            }
        }
        out.push(own("relations"));
        if self.open("relations") {
            out.push(Piece::Form("/parent", false));
            out.push(Piece::Form("/scenes", false));
            if self.view.loose {
                out.push(own("loose"));
            }
        }
        if let Some(file) = &self.audio {
            out.push(own("audio"));
            if self.open("audio") {
                out.push(Piece::Form("/audio", false));
                out.extend(file.is_some().then(|| own("audio_file")));
                out.push(own("new_clip"));
            }
        }
        if let Some(path) = &self.path {
            out.push(own("path"));
            if self.open("path") {
                out.push(own("path_says"));
                out.extend(rooms("point", path.points.len()));
                out.push(own("path_keys"));
            }
        }
        out.push(own("object_keys"));
        out.push(own("load"));
        if !self.open("load") {
            // Closed until it is asked for.
            out.push(Piece::Form("/load", false));
            out.push(own("load_key"));
        }
        out
    }

    fn row(&self, name: &str, row: &mut Row) {
        let ready = self.clean && self.editable;
        let (kind, of) = name.split_once(':').unwrap_or((name, ""));
        let number = || of.parse::<usize>().unwrap_or(usize::MAX);
        match kind {
            "room" => {
                row.still();
            }
            "preview" => {
                row.add(Cell::Check(Some(self.editor.prefs.camera_preview)));
                row.add(text("Camera preview", MUTED, 0.0));
                row.tip("view.camera_preview: one extra view, only while visible");
            }
            "preview_says" => says(row, self.preview.and_then(Result::err).unwrap_or("")),
            "live" if of.is_empty() => {
                self.section(row, "live", Icon::Play, "Live (read-only)");
                row.tip("Authored values below are read-only while playing; stop Play to edit.");
            }
            "live" => {
                if let Some(line) = self.live.get(number()) {
                    row.add(Cell::Text(super::rows::Text {
                        text: line.clone(),
                        color: MUTED,
                        size: 11.0,
                        mono: true,
                        width: 0.0,
                        cut: true,
                    }));
                    row.tip(line);
                }
            }
            "object" => self.section(row, "object", Icon::Entity, "Entity"),
            "id" => {
                row.add(text("ID", MUTED, self.names));
                row.add(cut(&self.draft.id, TEXT)).add(Cell::Space);
                row.add(Cell::Tool(Icon::Copy, Some(MUTED)));
                row.tip(&self.draft.id).tip("\nClick copies it");
            }
            "prefab" => {
                row.add(text("Prefab", MUTED, self.names));
                let prefab = self.entity.prefab.as_deref().unwrap_or_default();
                row.add(cut(prefab, PREFAB));
            }
            "tags" => {
                let (count, summary, none) = self.editor.tag_ui.summary();
                turn(row, self.editor.tag_ui.expanded);
                row.add(text(count, MUTED, 0.0));
                row.add(cut(summary, if none { MUTED } else { TEXT }));
                row.tip("Edit tags (add, remove, suggestions)");
            }
            "tag" => {
                let (mut chips, _) = self.editor.tag_ui.shown();
                if let Some((_, says, on_all)) = chips.find(|(tag, ..)| tag == of) {
                    let ink = if *on_all { ACCENT } else { MUTED };
                    row.add(text("", MUTED, 4.0));
                    row.add(Cell::Chip(says.clone(), ink)).add(Cell::Space);
                    row.add(Cell::Tool(Icon::Close, Some(MUTED)));
                    row.tip(if *on_all {
                        "x removes this tag from every selected object"
                    } else {
                        "On some of the selected objects; x removes it from all"
                    });
                }
            }
            "tag_add" => {
                let says = format!("+ Add \"{}\"", self.editor.tag_ui.input.trim());
                row.add(text(&says, if ready { TEXT } else { MUTED }, 0.0));
            }
            "suggest" => {
                row.add(text("+", MUTED, 6.0));
                row.add(Cell::Chip(of.to_owned(), MUTED));
                row.tip("Add this tag (used elsewhere in the world)");
            }
            "tween" => self.section(row, "tween", Icon::Tween, "Tween timeline"),
            "components" => {
                row.add(icon_of(Icon::Layers, ACCENT));
                row.add(text("Components", TEXT, 0.0)).add(Cell::Space);
                let ink = if ready { TEXT } else { MUTED };
                row.add(Cell::Button("+ Add Component…".into(), ink));
                row.tip("Add a component or a behavior template (ACL: add SEL COMPONENT)");
            }
            "pose" => self.header(row, "core.transform"),
            "add_pose" => {
                keys(row, &[("Add transform", self.editable)]);
            }
            "card" => self.header(row, of),
            "unknown" => {
                let says = format!("Unknown component '{}'. Check the ID.", self.draft.component);
                row.add(cut(&says, WARNING));
                row.tip("`schema components` lists them");
            }
            "blocker" => {
                row.add(Cell::Check(Some(blocks(&self.editor.world, self.entity))));
                row.add(text("Blocks follow cameras", TEXT, 0.0));
                row.tip("camera.blocker: every mesh part stops follow cameras (ACL: camera SEL blocker on|off)");
            }
            "json" => {
                let component = &self.draft.component;
                let what = match (self.own(component), self.inherits(component)) {
                    (true, true) => "Prefab override JSON, below",
                    (false, true) => "Inherited · enter an override below",
                    (true, false) => "Authored JSON, below",
                    (false, false) => "New component JSON, below",
                };
                row.add(cut(what, MUTED));
                if let Some(schema) = &self.view.schema {
                    row.tip("schema ").tip(schema);
                }
            }
            "override" => {
                row.add(text("", MUTED, 4.0)).add(cut(of, TEXT));
                self.line(&format!("/component{of}"), row);
            }
            "stage" => {
                let mine = self.own(&self.draft.component);
                let staged = !mine && self.editable && !self.draft.component_dirty;
                keys(
                    row,
                    &[
                        ("Stage component", staged),
                        ("Remove component", mine && ready),
                    ],
                );
            }
            "inherited" => says(
                row,
                "Inherited from the prefab: add / remove items on the prefab (Assets) or override the component first",
            ),
            "relations" => self.section(row, "relations", Icon::Hierarchy, "Parent and scenes"),
            "loose" => says(
                row,
                if self.editor.world.scenes.is_empty() {
                    "Create a scene to assign membership."
                } else {
                    "Global object · no scene membership"
                },
            ),
            "audio" => {
                self.section(row, "audio", Icon::Audio, "Audio source");
                row.tip("Edit volume, loop, distances and rolloff under Components › audio.source; play with call audio.play in Play");
            }
            "audio_file" => {
                says(row, self.audio.as_ref().and_then(|file| file.as_deref()).unwrap_or(""));
            }
            "new_clip" => {
                keys(row, &[("New clip…", ready)]);
                row.tip("A procedural preset, or a .wav / .ogg file of the pack; pick it and the clip ID");
            }
            "path" => self.section(row, "path", Icon::Path, "Path points"),
            "path_says" => {
                if let Some(path) = &self.path {
                    let closed = if path.closed { "closed" } else { "open" };
                    says(
                        row,
                        &format!(
                            "{} points · {closed} · local · drag the handles in the scene view",
                            path.points.len()
                        ),
                    );
                }
            }
            "point" => {
                let at = number();
                if let Some([x, y, z]) = self.path.as_ref().and_then(|p| p.points.get(at)) {
                    row.add(Cell::Text(super::rows::Text {
                        text: format!("{at}: {x:.2}, {y:.2}, {z:.2}"),
                        color: TEXT,
                        size: 12.0,
                        mono: true,
                        width: 0.0,
                        cut: true,
                    }));
                    row.select(self.editor.scene_input.path_point == Some(at));
                }
            }
            "path_keys" => keys(row, &[("Add point", ready), ("Remove point", ready)]),
            "object_keys" => {
                keys(row, &[("Duplicate", ready), ("Delete…", ready)]);
                row.back(CARD);
            }
            "load" => {
                turn(row, !self.open("load"));
                row.add(text("Load component by ID", MUTED, 0.0));
                row.tip("Open any component by ID (one the object lacks can be staged as JSON)");
            }
            "load_key" => keys(row, &[("Load", ready)]),
            _ => {}
        }
    }

    fn line(&self, pointer: &str, row: &mut Row) {
        let Some((set, at)) = self.editor.marks(self.draft, self.entity, pointer) else {
            return;
        };
        let Some(mark) = set.marked(at) else {
            return;
        };
        row.edge(super::prefab_overrides::OverrideSet::ink(mark));
        row.tip("\n").tip(&set.says(at, mark));
    }
}

/// The object stops follow cameras.
pub(super) fn blocks(world: &World, entity: &Entity) -> bool {
    use axiom_core::camera::{BLOCKER_COMPONENT, BLOCKER_TAG};
    super::ui::component_value(world, entity, BLOCKER_COMPONENT).is_some()
        || entity.tags.iter().any(|tag| tag == BLOCKER_TAG)
}
