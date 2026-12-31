//! Beside the canvas of a state machine: the selected state or transition as a form, or what is
//! wrong with the machine. And the rules of `behavior.program`: their list, and the selected one
//! as a form. What is the animator's own is in `anim_graph.rs`.
use super::super::bars::{hex, Values};
use super::super::canvas::Key;
use super::super::form_view::{self, About, FormView, Menu, Names, FORM};
use super::super::icons::Icon;
use super::super::panel::{Panel, Spec};
use super::super::parts::{self, control, Control, FIELD};
use super::super::rows::{Cell, Row, Text, GAP, TOOL};
use super::super::{commands::PLAY_BLOCKED, form, theme, Action, Editor};
use super::{anim, settled, Draft, RuleDraft, Sel};
use anyhow::Result;
use axiom_core::ops::{self, ArrayEdit, FsmEdit, GraphDoc};
use axiom_core::World;
use axiom_ui::PointerButton;
use egui::{Color32, Ui};
use serde_json::{json, Value};

const RENAME: Control = control!("rename");
const INITIAL: Control = control!("initial");
const UP: Control = control!("up");
const DOWN: Control = control!("down");
const DELETE: Control = control!("delete");
const ADD: Control = control!("add");

const ROW: f32 = 24.0;
const HINT: &str =
    "Click a state or transition to edit it. Drag a state to move it, drag from its \
    port (right edge) to another state to add a transition, double-click empty space to add a \
    state, right-click for more.";
const NO_PROGRAM: &str =
    "No behavior.program. Declare an event (World › Declare Event…) to create one.";

/// A part of a graph as its form shows it: also the fields it leaves out.
struct Sheet {
    /// The world it was made in.
    of: u64,
    /// The value was edited since: it can have other fields.
    stale: bool,
    spec: form::Spec,
    base: Value,
    value: Value,
}

/// The form of a draft.
#[derive(Default)]
pub(super) struct Shown {
    sheet: Option<Sheet>,
    view: FormView,
}

/// Where a form is shown.
pub(super) struct Place<'a> {
    pub world: &'a World,
    pub version: u64,
    pub editable: bool,
    pub lists: &'a [Names],
}

/// The state of a state machine.
fn state_schema() -> Value {
    json!({"type": "object",
    "x-order": ["action", "emit", "clip", "clip_loop"],
    // Without an action it stops; that is written only once it is edited.
    "x-absent": {"action": {"kind": "stop"}, "emit": "", "clip": "", "clip_loop": true},
    "x-keep": ["action"],
    "x-needs": {"clip_loop": "clip"},
    "properties": {
        "action": {"x-kinds": "fsm.action", "description": "What is done in this state"},
        "emit": {"type": "string", "x-ref": "event",
            "description": "The event that entering it emits"},
        "clip": {"type": "string", "description": "The animation clip played in it"},
        "clip_loop": {"type": "boolean", "description": "Whether the clip starts over"},
    }})
}

/// The ends of a transition between `states`.
pub(super) fn ends(states: &[&str]) -> [Value; 2] {
    let any: Vec<_> = ["*"].iter().chain(states).collect();
    [
        json!({"type": "string", "enum": any, "x-titles": {"*": "Any state"}}),
        json!({"type": "string", "enum": states}),
    ]
}

fn transition_schema(states: &[&str]) -> Value {
    let [from, to] = ends(states);
    json!({"type": "object", "x-order": ["from", "to", "when"],
        "properties": {"from": from, "to": to, "when": {"x-kinds": "fsm.condition"}}})
}

fn rule_schema(_: &Value) -> Value {
    json!({"type": "object",
    "x-order": ["event", "when", "actions"],
    "x-hidden": ["id"],
    // Without a condition it always runs; that is written only once it is edited.
    "x-absent": {"event": "", "when": {"kind": "always"}, "actions": []},
    "x-keep": ["event", "when", "actions"],
    "properties": {
        "event": {"type": "string", "x-ref": "key:behavior.program/events",
            "description": "The event the rule is run for"},
        "when": {"x-kinds": "rule.condition"},
        "actions": {"type": "array", "maxItems": 64, "items": {"x-kinds": "rule.action"}},
    }})
}

impl Shown {
    pub(super) fn typing(&self) -> bool {
        self.view.typing()
    }

    /// The form of a draft that is loaded anew: what is open and typed stays.
    pub(super) fn again(self) -> Self {
        Self {
            sheet: None,
            ..self
        }
    }

    /// Makes the sheet if there is none of this world, with the schema `value` has.
    pub(super) fn sheet(
        &mut self,
        of: u64,
        schema: impl FnOnce(&Value) -> Value,
        base: &Value,
        value: &Value,
    ) {
        let made = self.sheet.as_ref();
        if made.is_none_or(|sheet| sheet.of != of || sheet.stale) {
            let spec = form::Spec::compile(&schema(value));
            self.sheet = Some(Sheet {
                of,
                stale: false,
                base: spec.filled(base),
                value: spec.filled(value),
                spec,
            });
            self.view.renew();
        }
    }

    /// It shows `value` now, which nobody edited.
    pub(super) fn follow(&mut self, value: &Value) {
        if let Some(sheet) = self.sheet.as_mut().filter(|sheet| sheet.value != *value) {
            sheet.base.clone_from(value);
            sheet.value.clone_from(value);
            self.view.renew();
        }
    }

    /// The value was changed by something else than the form.
    pub(super) fn renew(&mut self) {
        if let Some(sheet) = &mut self.sheet {
            sheet.stale = true;
        }
    }

    /// Nothing is typed, dragged or picked from any more.
    pub(super) fn close(&mut self) {
        self.view.close();
    }

    /// How high the lines are.
    pub(super) fn height(&self) -> f32 {
        self.view.height()
    }

    /// What was edited goes into `value`. `true`: that changed.
    pub(super) fn take(&mut self, base: &Value, value: &mut Value) -> bool {
        let Some(sheet) = &mut self.sheet else {
            return false;
        };
        let next = sheet.spec.sparse(&sheet.value, &sheet.base, base);
        let changed = next != *value;
        *value = next;
        sheet.value = sheet.spec.filled(value);
        sheet.stale = true;
        self.view.renew();
        changed
    }

    /// Writes what is still typed into `value`, outside the panel. `true`: that changed.
    pub(super) fn finish(&mut self, world: &World, base: &Value, value: &mut Value) -> bool {
        let Some(sheet) = &mut self.sheet else {
            return false;
        };
        let about = form_view::plain(world, 0, &sheet.spec, &sheet.base, true);
        self.view.finish(&about, &mut sheet.value) && self.take(base, value)
    }

    /// Runs the input of the frame on `value`; after `Panel::begin`.
    pub(super) fn input(
        &mut self,
        ui: &Ui,
        panel: &mut Panel,
        place: &Place,
        picked: Option<String>,
        base: &Value,
        value: &mut Value,
    ) -> Option<Menu> {
        let sheet = self.sheet.as_mut()?;
        let about = about(place, &sheet.spec, &sheet.base);
        let mut heard = (self.view).input(ui, panel, &about, &mut sheet.value, picked);
        if let Some((at, edit)) = heard.array.take() {
            let items = sheet.value.pointer_mut(&at).and_then(Value::as_array_mut);
            heard.changed |= items.is_some_and(|items| edit.apply(items));
        }
        if heard.changed {
            self.take(base, value);
        }
        heard.menu
    }

    /// Lays the panel out, with `head` for what is not the form. `true`: what was typed is to be
    /// taken, because its field went out of sight.
    pub(super) fn end(
        &mut self,
        ui: &mut Ui,
        panel: &mut Panel,
        place: &Place,
        mut head: impl FnMut(&mut Values),
    ) -> (Result<()>, bool) {
        let Some(sheet) = &mut self.sheet else {
            return (
                panel.end(ui, None, |panel| head(&mut panel.values())),
                false,
            );
        };
        let about = about(place, &sheet.spec, &sheet.base);
        let view = &mut self.view;
        let value = &sheet.value;
        let result = panel.end(ui, Some("rows"), |panel| {
            head(&mut panel.values());
            view.write(panel, &about, value);
        });
        let left = view.after(ui, panel, &about, &mut sheet.value);
        if left {
            ui.ctx().request_repaint();
        }
        (result, left)
    }

    #[cfg(test)]
    pub(super) fn mark(
        &self,
        panel: &Panel,
        place: &Place,
        rects: &mut std::collections::HashMap<String, egui::Rect>,
    ) {
        if let Some(sheet) = &self.sheet {
            let about = about(place, &sheet.spec, &sheet.base);
            self.view.mark(panel, Some(&sheet.value), &about, rects);
        }
    }
}

fn about<'a>(place: &Place<'a>, spec: &'a form::Spec, base: &'a Value) -> About<'a> {
    let Place {
        world,
        version,
        editable,
        lists,
    } = *place;
    About {
        arrays: Some(editable),
        lists,
        ..form_view::plain(world, version, spec, base, editable)
    }
}

pub(super) fn title(id: &str) -> String {
    format!(
        "Text @{id} pad=0 h=20 font=12.5 weight=600 font_family=monospace color={}",
        hex(theme::ACCENT)
    )
}

fn element_spec(_: f32) -> Spec {
    let document = format!(
        r#"use Studio

Window #root "":
  Column fill gap=6:
    {title}
    Row gap=6 align=center visible=@is_state:
      Input #name fill {FIELD} disabled=@locked <-> name -> rename
      {rename}    Row gap=6 align=center:
      Text pad=0 font=11.5 visible=@is_initial color={live} "Initial state"
      {initial}      {up}      {down}      {delete}{FORM}"#,
        title = title("title"),
        live = hex(theme::SUCCESS),
        rename = RENAME.button("\"Rename\"", ""),
        initial = INITIAL.button("\"Make initial\"", "visible=@not_initial"),
        up = UP.button(
            "\"Up\"",
            "visible=@is_transition tooltip=\"Checked earlier: the first passing transition wins\"",
        ),
        down = DOWN.button("\"Down\"", "visible=@is_transition"),
        delete = DELETE.button("\"Delete\"", ""),
    );
    Spec {
        document,
        widgets: vec![],
    }
}

/// A line of text and a list.
fn list_spec(head: String) -> Spec {
    let document = format!(
        "use Studio\n\nWindow #root \"\" tooltip_max_width=560:\n  Column fill gap=6:\n{head}    \
         Text #says @says pad=0 wrap=true visible=@has_says font=11 color={}\n    Rows #rows fill\n",
        hex(theme::MUTED)
    );
    Spec {
        document,
        widgets: vec![],
    }
}

fn rule_spec(_: f32) -> Spec {
    let title = title("title");
    Spec {
        document: format!(
            "use Studio\n\nWindow #root \"\":\n  Column fill gap=6:\n    {title}\n{FORM}"
        ),
        widgets: vec![],
    }
}

fn cell(text: impl Into<String>, color: Color32, width: f32) -> Cell {
    Cell::Text(Text {
        text: text.into(),
        color,
        size: 11.5,
        mono: false,
        width,
        cut: width == 0.0,
    })
}

/// The tools at the end of a rule, from the right.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Tool {
    Remove,
    Down,
    Up,
}

const TOOLS: [(Tool, Icon); 3] = [
    (Tool::Remove, Icon::Delete),
    (Tool::Down, Icon::ChevronDown),
    (Tool::Up, Icon::ChevronUp),
];

/// The tool that is `from_right` of the end of its row.
fn tool(from_right: f32) -> Option<Tool> {
    let at = (from_right - 6.0 + GAP * 0.5) / (TOOL + GAP);
    TOOLS.get(at.max(0.0) as usize).map(|(tool, _)| *tool)
}

/// `on`: whether it can be moved up, down and removed.
fn write_rule(row: &mut Row, at: usize, rule: &Value, selected: bool, on: [bool; 3]) {
    let name = |field: &str| rule[field].as_str().unwrap_or("?").to_owned();
    let when = rule["when"]["kind"].as_str().unwrap_or("always");
    let actions = rule["actions"].as_array().map_or(0, Vec::len);
    row.select(selected)
        .add(cell(at.to_string(), theme::MUTED, 26.0))
        .add(cell(name("id"), theme::TEXT, 150.0))
        .add(cell(format!("on {}", name("event")), theme::TEXT, 150.0))
        .add(cell(format!("when {when}"), theme::MUTED, 90.0))
        .add(cell(format!("{actions} action(s)"), theme::MUTED, 0.0))
        .add(Cell::Space);
    let faint = theme::MUTED.gamma_multiply(0.4);
    for ((_, icon), on) in TOOLS.into_iter().rev().zip(on) {
        row.add(Cell::Tool(
            icon,
            Some(if on { theme::MUTED } else { faint }),
        ));
    }
}

impl Editor {
    /// The world and the graph writes queued on it, as one number.
    pub(super) fn graph_version(&self) -> u64 {
        Key::default()
            .add((self.world_version, self.graph.edits))
            .finish()
    }

    /// The column beside the canvas: what is selected in it.
    pub(super) fn element_view(&mut self, ui: &mut Ui, actions: &mut Vec<Action>) {
        let selected = self.graph.selected.clone();
        let committed = selected.and_then(|sel| Some((self.graph_element(&sel)?, sel)));
        let Some((committed, sel)) = committed else {
            return self.checks_view(ui);
        };
        // A clean draft that differs from the world is loaded anew (new revision, a refused
        // write, another selection).
        let kept = self.graph.element.take();
        let kept = kept.filter(|draft| draft.sel == sel);
        self.graph.element = Some(match kept {
            Some(draft) if draft.dirty || draft.value == committed => draft,
            kept => Draft {
                sel: sel.clone(),
                base: committed.clone(),
                value: committed,
                dirty: false,
                form: kept.map_or_else(Shown::default, |draft| draft.form.again()),
            },
        });
        let mut asked = vec![];
        self.show_panel(ui, "element", element_spec, |e, ui, panel| {
            let Some(mut draft) = e.graph.element.take() else {
                return Ok(());
            };
            let result = e.element_frame(ui, panel, &mut draft, &mut asked);
            e.graph.element = Some(draft);
            result
        });
        self.element_asked(ui, &sel, &asked, actions);
    }

    fn element_frame(
        &mut self,
        ui: &mut Ui,
        panel: &mut Panel,
        draft: &mut Draft,
        asked: &mut Vec<String>,
    ) -> Result<()> {
        let subject = Key::default()
            .add((&self.graph.machine, &draft.sel))
            .finish();
        panel.about(subject);
        panel.begin(ui)?;
        let world = self.graph_world_arc();
        let animator = self.graph.doc == GraphDoc::Animator;
        let names = self.anim_names();
        let place = Place {
            world: &world,
            version: self.graph_version(),
            editable: !self.previewing,
            lists: &names,
        };
        let picked = self.take_pick("element");
        let focus = std::mem::take(&mut self.graph.rename);
        let model = self.graph.model.as_ref();
        let machine = self.graph.machine.as_deref().unwrap_or_default();
        let controller = self.graph.doc.graph(&world, machine).filter(|_| animator);
        let sel = &draft.sel;
        let schema = |value: &Value| match sel {
            Sel::State(_) if animator => anim::state_schema(),
            Sel::State(_) => state_schema(),
            Sel::Transition(_) => {
                let states = model.into_iter().flat_map(|m| &m.nodes);
                let states: Vec<_> = states.map(|node| &*node.name).collect();
                match controller {
                    Some(controller) => anim::transition_schema(&states, controller, value),
                    None => transition_schema(&states),
                }
            }
        };
        (draft.form).sheet(place.version, schema, &draft.base, &draft.value);
        if let Some(typed) = parts::typed(panel, ["name", "name_shown"]) {
            typed.clone_into(&mut self.graph.name);
        }
        asked.extend(panel.take().into_iter().map(|action| action.name));
        let menu = (draft.form).input(ui, panel, &place, picked, &draft.base, &mut draft.value);
        let of = controller.filter(|_| matches!(sel, Sel::Transition(_)));
        let fit = |form: &mut Shown, value: &mut Value| {
            if of.is_some_and(|of| anim::fit_conditions(of, value)) {
                form.renew();
            }
        };
        fit(&mut draft.form, &mut draft.value);
        (draft.form).sheet(place.version, schema, &draft.base, &draft.value);
        let (initial, transitions) = model.map_or(("", 0), |m| (&*m.initial, m.transitions));
        let (name, playing) = (&self.graph.name, self.previewing.then_some(PLAY_BLOCKED));
        let head = |v: &mut Values| {
            let state = match sel {
                Sel::State(state) => Some(state),
                Sel::Transition(_) => None,
            };
            v.flag("is_state", state.is_some());
            v.flag("is_transition", state.is_none());
            v.flag("is_initial", state.is_some_and(|s| s == initial));
            v.flag("not_initial", state.is_some_and(|s| s != initial));
            v.flag("locked", playing.is_some());
            INITIAL.blocked(v, playing);
            match (playing, theme::WARNING) {
                (None, ink) => DELETE.ready(v, ink),
                _ => DELETE.blocked(v, playing),
            }
            match sel {
                Sel::State(state) => {
                    v.text("title", format_args!("STATE  {state}"));
                    let same = (name.trim() == state).then_some("It has this name");
                    RENAME.blocked(v, playing.or(same));
                    for field in ["name", "name_shown"] {
                        v.text(field, name);
                    }
                }
                Sel::Transition(i) => {
                    let title = format_args!("TRANSITION  #{i}  (priority {})", i + 1);
                    v.text("title", title);
                    UP.blocked(v, playing.or((*i == 0).then_some("It is the first")));
                    let last = (i + 1 >= transitions).then_some("It is the last");
                    DOWN.blocked(v, playing.or(last));
                }
            }
        };
        let (result, left) = draft.form.end(ui, panel, &place, head);
        if left {
            draft.form.take(&draft.base, &mut draft.value);
            fit(&mut draft.form, &mut draft.value);
        }
        draft.dirty = draft.value != draft.base;
        if focus && !self.previewing {
            panel.focus(ui.ctx(), "name");
            panel.select_all("name");
        }
        #[cfg(test)]
        {
            draft.form.mark(panel, &place, &mut self.rects);
            for id in ["name", "rename", "initial", "up", "down", "delete"] {
                let rect = panel.rect(id);
                self.rects.remove(&format!("element:{id}"));
                (self.rects).extend(rect.map(|r| (format!("element:{id}"), r)));
            }
        }
        if let Some(menu) = menu {
            self.open_form_menu(ui, "element", menu);
        }
        panel.drew(subject);
        result
    }

    /// The write of an edit that is over, then what a button asks for on top of it.
    fn element_asked(&mut self, ui: &Ui, sel: &Sel, asked: &[String], actions: &mut Vec<Action>) {
        if let Some(mut draft) = self.graph.element.take_if(|d| d.dirty) {
            if settled(ui, self.saving) {
                let edit = self.element_edit(&draft);
                actions.extend(edit.and_then(|edit| self.graph_edit(edit)));
                draft.base = draft.value.clone();
                draft.dirty = false;
            } else {
                wait(ui);
            }
            self.graph.element = Some(draft);
        }
        for name in asked {
            let action = match (name.as_str(), sel) {
                ("rename", Sel::State(from)) if self.graph.name.trim() != from => {
                    let to = self.graph.name.clone();
                    self.graph_rename(from, &to)
                }
                ("initial", Sel::State(state)) => {
                    self.graph_edit(FsmEdit::SetInitial(state.clone()))
                }
                ("up" | "down", Sel::Transition(i)) => {
                    let to = if name == "up" {
                        i.checked_sub(1)
                    } else {
                        Some(i + 1)
                    };
                    let action = to.and_then(|to| self.graph_edit(FsmEdit::MoveTransition(*i, to)));
                    if action.is_some() {
                        self.graph_select(to.map(Sel::Transition));
                    }
                    action
                }
                ("delete", _) => self.graph_delete(sel.clone()),
                _ => None,
            };
            actions.extend(action);
        }
    }

    /// Nothing is selected: what can be done, and the problems of the machine.
    fn checks_view(&mut self, ui: &mut Ui) {
        let mut select = None;
        let spec = |_| list_spec(String::new());
        self.show_panel(ui, "graph_checks", spec, |e, ui, panel| {
            panel.begin(ui)?;
            let machine = e.graph.machine.as_deref().unwrap_or_default();
            let problems = e.graph.problems.iter().flat_map(|(_, all)| all);
            let problems: Vec<_> = problems.filter(|p| p.machine == machine).collect();
            for click in panel.rows().clicks() {
                let problem = problems.get(click.id as usize);
                select = problem.and_then(|p| {
                    let state = p.state.clone().map(Sel::State);
                    state.or(p.transition.map(Sel::Transition))
                });
            }
            let key = Key::default().add((e.graph_version(), machine)).finish();
            panel.end(ui, Some("rows"), |panel| {
                let v = &mut panel.values();
                v.flag("has_says", true);
                v.text("says", HINT);
                let height = panel.height("rows");
                let mut rows = panel.rows();
                rows.height = ROW;
                let changed = rows.fill(height, problems.len(), key, |at, row| {
                    let says = &problems[at].message;
                    row.add(cell(says, theme::WARNING, 0.0)).tip(says);
                });
                drop(rows);
                if changed {
                    panel.redraw();
                }
            })
        });
        if select.is_some() {
            self.graph_select(select);
        }
    }

    /// The rules of `behavior.program`: added, removed and moved in the list, the selected one
    /// edited below it.
    pub(super) fn rules_view(&mut self, ui: &mut Ui, actions: &mut Vec<Action>) {
        // An Arc of the world: rows are read in place, not copied each frame.
        let world = self.graph_world_arc();
        let rules = (world.resources.get("behavior.program"))
            .map(|program| program["rules"].as_array().map_or(&[][..], Vec::as_slice));
        let len = rules.map_or(0, <[Value]>::len);
        let index = self.graph.rule_index.filter(|&i| i < len);
        let room = ui.available_rect_before_wrap();
        let mut list = room;
        if index.is_some() {
            list.set_height((room.height() * 0.4).max(100.0).min(room.height()));
        }
        let mut asked = None;
        let mut inside = ui.new_child(egui::UiBuilder::new().max_rect(list));
        let spec = |_| {
            let add = ADD.button(
                "\"+ Rule\"",
                "tooltip=\"ACL: append resources[id=behavior.program] rules {..}\"",
            );
            let count = hex(theme::MUTED);
            list_spec(format!(
                "    Row gap=8 align=center:\n      {add}      Text @count pad=0 font=11 color={count}\n"
            ))
        };
        self.show_panel(&mut inside, "rules", spec, |e, ui, panel| {
            e.rules_frame(ui, panel, rules, index, &mut asked)
        });
        if let Some(Asked::Select(i)) = asked {
            // What is not written of the rule before is, before another opens.
            self.graph_flush();
            self.graph.rule_index = Some(i);
        }
        let index = self.graph.rule_index.filter(|&i| i < len);
        if let (Some(i), Some(rules)) = (index, rules) {
            let below = egui::Rect::from_min_max(list.left_bottom(), room.max);
            let below = below.with_min_y(below.min.y + 6.0);
            let mut inside = ui.new_child(egui::UiBuilder::new().max_rect(below));
            // The first frame of a selection still has the list over the whole room.
            if below.height() > 0.0 {
                self.rule_view(&mut inside, i, &rules[i], actions);
            } else {
                ui.ctx().request_repaint();
            }
        }
        ui.allocate_rect(room, egui::Sense::hover());
        match asked {
            Some(Asked::Add) => self.rule_add(len, actions),
            Some(Asked::Edit(edit)) => self.rule_array(&edit, actions),
            _ => {}
        }
    }

    fn rules_frame(
        &mut self,
        ui: &mut Ui,
        panel: &mut Panel,
        rules: Option<&[Value]>,
        index: Option<usize>,
        asked: &mut Option<Asked>,
    ) -> Result<()> {
        panel.begin(ui)?;
        let len = rules.map_or(0, <[Value]>::len);
        let events = self.graph_world().resources.get("behavior.program");
        let events = events.and_then(|p| p["events"].as_object());
        let why = if self.previewing {
            Some(PLAY_BLOCKED)
        } else if self.saving > 0 {
            Some("Saving")
        } else {
            None
        };
        let none = events.is_none_or(|events| events.is_empty());
        let why_not_add = why.or(none.then_some("Declare an event first"));
        if panel.take().iter().any(|a| a.name == "add") && why_not_add.is_none() {
            *asked = Some(Asked::Add);
        }
        for click in panel.rows().clicks() {
            let i = click.id as usize;
            if click.button != PointerButton::Left || i >= len {
                continue;
            }
            let free = why.is_none();
            let edit = match click.part(|_, right| tool(right)) {
                Some(Some(Tool::Remove)) if free => ArrayEdit::Remove(i),
                Some(Some(Tool::Up)) if free && i > 0 => ArrayEdit::Move(i, i - 1),
                Some(Some(Tool::Down)) if free && i + 1 < len => ArrayEdit::Move(i, i + 1),
                Some(None) if index != Some(i) => {
                    *asked = Some(Asked::Select(i));
                    continue;
                }
                _ => continue,
            };
            *asked = Some(Asked::Edit(edit));
        }
        let key = Key::default()
            .add((self.graph_version(), index, why))
            .finish();
        let result = panel.end(ui, Some("rows"), |panel| {
            let v = &mut panel.values();
            ADD.blocked(v, why_not_add);
            v.text(
                "count",
                format_args!("{len} rule(s) · evaluated in order per event"),
            );
            v.flag("has_says", rules.is_none());
            v.text("says", NO_PROGRAM);
            let height = panel.height("rows");
            let mut rows = panel.rows();
            rows.height = ROW;
            let changed = rows.fill(height, len, key, |at, row| {
                let free = why.is_none();
                let on = [free && at > 0, free && at + 1 < len, free];
                write_rule(
                    row,
                    at,
                    &rules.unwrap_or_default()[at],
                    index == Some(at),
                    on,
                );
            });
            drop(rows);
            if changed {
                panel.redraw();
            }
        });
        #[cfg(test)]
        {
            self.rects.retain(|key, _| !key.starts_with("graph:rule:"));
            let add = panel.rect("add");
            self.rects.extend(add.map(|r| ("graph:rule:add".into(), r)));
            for i in 0..len {
                let Some(row) = panel.row_rect("rows", i) else {
                    continue;
                };
                self.rects.insert(format!("graph:rule:{i}"), row);
                for (at, name) in ["remove", "down", "up"].into_iter().enumerate() {
                    let right = row.right() - 6.0 - at as f32 * (TOOL + GAP);
                    let tool = row.with_min_x(right - TOOL).with_max_x(right);
                    self.rects.insert(format!("graph:rule:{name}:{i}"), tool);
                }
            }
        }
        result
    }

    fn rule_add(&mut self, len: usize, actions: &mut Vec<Action>) {
        let edit = match ops::new_rule(self.graph_world(), None) {
            Ok(rule) => ArrayEdit::Append(rule),
            Err(error) => return self.problem(&error),
        };
        self.graph_flush();
        if let Some(action) = self.rules_edit(&edit) {
            actions.push(action);
            self.graph.rule_index = Some(len);
        }
    }

    fn rule_array(&mut self, edit: &ArrayEdit, actions: &mut Vec<Action>) {
        self.graph_flush();
        if let Some(action) = self.rules_edit(edit) {
            actions.push(action);
            self.graph.rule_index = match edit {
                ArrayEdit::Move(_, to) => Some(*to),
                _ => None,
            };
        }
    }

    fn rules_edit(&mut self, edit: &ArrayEdit) -> Option<Action> {
        let select = ops::program_selection();
        let world = self.graph_world();
        let result = ops::edit_array(world, &self.registry, &select, "/rules", edit);
        self.graph_write(result)
    }

    fn rule_view(
        &mut self,
        ui: &mut Ui,
        index: usize,
        committed: &Value,
        actions: &mut Vec<Action>,
    ) {
        let kept = self.graph.rule.take();
        let kept = kept.filter(|draft| draft.index == index);
        self.graph.rule = Some(match kept {
            Some(draft) if draft.dirty || draft.value == *committed => draft,
            kept => RuleDraft {
                index,
                id: committed["id"].as_str().unwrap_or("").to_owned(),
                base: committed.clone(),
                value: committed.clone(),
                dirty: false,
                form: kept.map_or_else(Shown::default, |draft| draft.form.again()),
            },
        });
        self.show_panel(ui, "rule", rule_spec, |e, ui, panel| {
            let Some(mut draft) = e.graph.rule.take() else {
                return Ok(());
            };
            let result = e.rule_frame(ui, panel, &mut draft);
            e.graph.rule = Some(draft);
            result
        });
        let Some(mut draft) = self.graph.rule.take_if(|d| d.dirty) else {
            return;
        };
        if settled(ui, self.saving) {
            actions.extend(self.rule_write(&draft));
            draft.base = draft.value.clone();
            draft.dirty = false;
        } else {
            wait(ui);
        }
        self.graph.rule = Some(draft);
    }

    fn rule_frame(&mut self, ui: &mut Ui, panel: &mut Panel, draft: &mut RuleDraft) -> Result<()> {
        let subject = Key::default().add((draft.index, &draft.id)).finish();
        panel.about(subject);
        panel.begin(ui)?;
        let world = self.graph_world_arc();
        let place = Place {
            world: &world,
            version: self.graph_version(),
            editable: !self.previewing,
            lists: &[],
        };
        let form = &mut draft.form;
        form.sheet(place.version, rule_schema, &draft.base, &draft.value);
        let picked = self.take_pick("rule");
        panel.take();
        let menu = form.input(ui, panel, &place, picked, &draft.base, &mut draft.value);
        let id = &draft.id;
        let head = |v: &mut Values| v.text("title", format_args!("RULE  {id}"));
        let (result, left) = form.end(ui, panel, &place, head);
        if left {
            form.take(&draft.base, &mut draft.value);
        }
        draft.dirty = draft.value != draft.base;
        #[cfg(test)]
        draft.form.mark(panel, &place, &mut self.rects);
        if let Some(menu) = menu {
            self.open_form_menu(ui, "rule", menu);
        }
        panel.drew(subject);
        result
    }
}

/// What a click in the list of the rules asks for.
enum Asked {
    Select(usize),
    Add,
    Edit(ArrayEdit),
}

/// An edit that is not over: the field that was typed in still has the keyboard for a frame.
pub(super) fn wait(ui: &Ui) {
    let soon = std::time::Duration::from_millis(50);
    ui.ctx().request_repaint_after(soon);
}
