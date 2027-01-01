//! Graphs ▸ Animator: the `animation.controllers` graph on the shared Graphs canvas, the form
//! of its parameters and layers and what those of its states and transitions are made of
//! (`graph_form.rs`), plus the live view of a controlled entity during Play.
//!
//! Content changes are `axiom_core::ops` calls shared with ACL `animctl ...`
//! (`graph_edit` / `graph_set_node` / `anim_param` / `anim_layer` / `anim_create` /
//! `anim_attach`), one revision per interaction, as in the forms of a state machine. Live
//! parameters set in Play are runtime commands (`animation.param`), never revisions.
use super::side::ends;
use crate::editor::bars::{hex, Values};
use crate::editor::canvas::Key;
use crate::editor::form_sheet::{settled, title, wait, Place, Shown};
use crate::editor::form_view::{Names, FORM};
use crate::editor::panel::{Panel, Spec};
use crate::editor::{theme, Action, Editor};
use crate::ui_shell;
use crate::ui_shell::{vec2, Ui};
use crate::world::WorldRuntime;
use anyhow::Result;
use axiom_animation::controller::MAX_CONDITIONS;
use axiom_core::ops::{self, GraphDoc, MAX_ANIM_LAYERS};
use axiom_core::Edit;
use serde_json::{json, Map, Value};

const KINDS: [&str; 3] = ["float", "bool", "trigger"];
const OPS: [(&str, &str); 7] = [
    ("gt", ">"),
    ("lt", "<"),
    ("eq", "="),
    ("ne", "≠"),
    ("true", "is true"),
    ("false", "is false"),
    ("trigger", "triggered"),
];

/// The first controlled entity of the open controller during Play (buffers reused).
#[derive(Default)]
pub(crate) struct Live {
    pub entity: String,
    pub entities: usize,
    pub state: String,
    pub previous: Option<String>,
    pub names: Vec<String>,
    pub values: Vec<f32>,
    pub floats: Vec<bool>,
    /// (node of the current state, its blend-in weight) while a cross-fade runs.
    pub fade: Option<(usize, f32)>,
}

impl Live {
    pub(crate) fn observe(&self) -> Value {
        let params: Map<String, Value> = self
            .names
            .iter()
            .zip(self.values.iter().zip(&self.floats))
            .map(|(n, (v, float))| (n.clone(), if *float { json!(v) } else { json!(*v != 0.0) }))
            .collect();
        json!({"entity":self.entity,"entities":self.entities,"state":self.state,"previous":self.previous,"params":params})
    }

    /// The parameters: numbers, and what is on or off.
    fn values(&self) -> Value {
        self.observe()["params"].take()
    }

    fn schema(&self) -> Value {
        let field = |(name, float): (&String, &bool)| {
            let kind = if *float { "number" } else { "boolean" };
            let about = "The value it has now; set in the game that runs, not in the world";
            (name.clone(), json!({"type": kind, "description": about}))
        };
        let fields: Map<String, Value> = self.names.iter().zip(&self.floats).map(field).collect();
        json!({"type": "object", "properties": fields})
    }
}

/// The parameters and layers of a controller being edited.
pub(crate) struct Controller {
    pub(super) id: String,
    pub(super) base: Value,
    pub(super) value: Value,
    pub(super) dirty: bool,
    pub(super) form: Shown,
    /// In Play: the parameters of the entity that is shown, instead.
    live: Option<Shown>,
}

fn number(v: &Value) -> String {
    match v.as_f64() {
        Some(n) => format!("{}", (n * 100.0).round() / 100.0),
        None => v.to_string(),
    }
}

/// Node subtitle of an animation state.
pub(crate) fn state_label(state: &Value) -> String {
    let m = &state["motion"];
    match m["kind"].as_str() {
        Some("clip") => {
            let mut s = format!("clip {}", m["clip"].as_str().unwrap_or("?"));
            if m["looping"] == false {
                s.push_str(" (once)");
            }
            s
        }
        Some("blend1d") => {
            let clips: Vec<&str> = m["points"]
                .as_array()
                .map(|p| p.iter().filter_map(|x| x["clip"].as_str()).collect())
                .unwrap_or_default();
            format!(
                "blend {}: {}",
                m["parameter"].as_str().unwrap_or("?"),
                clips.join("·")
            )
        }
        Some("blend2d") => {
            let clips: Vec<&str> = m["points"]
                .as_array()
                .map(|p| p.iter().filter_map(|x| x["clip"].as_str()).collect())
                .unwrap_or_default();
            let param = |i: usize| m["parameters"][i].as_str().unwrap_or("?");
            format!("blend2d {}×{}: {}", param(0), param(1), clips.join("·"))
        }
        Some(other) => other.to_owned(),
        None => "rest pose".into(),
    }
}

/// Edge label of an animation transition: conditions, exit time and fade.
pub(super) fn transition_label(t: &Value) -> String {
    let mut parts: Vec<String> = t["conditions"]
        .as_array()
        .map(|cs| {
            cs.iter()
                .map(|c| {
                    let p = c["param"].as_str().unwrap_or("?");
                    match c["op"].as_str().unwrap_or("?") {
                        "true" | "trigger" => p.to_owned(),
                        "false" => format!("!{p}"),
                        op => {
                            let sym = OPS.iter().find(|(o, _)| *o == op).map_or(op, |o| o.1);
                            format!("{p} {sym} {}", number(&c["value"]))
                        }
                    }
                })
                .collect()
        })
        .unwrap_or_default();
    if let Some(e) = t.get("exit_time").filter(|e| !e.is_null()) {
        parts.push(format!("exit {}", number(e)));
    }
    let mut s = parts.join(" & ");
    if let Some(d) = t["duration"].as_f64().filter(|d| *d > 0.0) {
        s.push_str(&format!("  ·{}s", (d * 100.0).round() / 100.0));
    }
    s
}

/// The ops the condition on a parameter of `kind` can have.
fn ops_of(kind: &str) -> &'static [&'static str] {
    match kind {
        "bool" => &["true", "false"],
        "trigger" => &["trigger"],
        _ => &["gt", "lt", "eq", "ne"],
    }
}

/// The kind of the parameter `name` of a controller.
fn kind_of<'a>(controller: &'a Value, name: &str) -> Option<&'a str> {
    controller["parameters"].get(name)?["kind"].as_str()
}

pub(super) fn state_schema() -> Value {
    json!({"type": "object",
    "x-order": ["motion", "speed_parameter"],
    "x-absent": {"motion": {"kind": "rest"}, "speed_parameter": ""},
    "properties": {
        "motion": {"x-kinds": "anim.motion", "description": "What is played in this state"},
        "speed_parameter": {"type": "string", "x-ref": "list:rate",
            "description": "A float parameter that multiplies how fast it is played \
                (0 pauses it where it is)"},
    }})
}

/// The conditions of `value` are each about a parameter, whose kind says what is asked of it.
pub(super) fn transition_schema(states: &[&str], controller: &Value, value: &Value) -> Value {
    let condition = |kind: &str| {
        let ops = ops_of(kind);
        let titles: Map<String, Value> = (OPS.iter())
            .map(|(op, title)| ((*op).to_owned(), json!(title)))
            .collect();
        let mut schema = json!({"type": "object", "x-order": ["param", "op", "value"],
            "properties": {
                "param": {"type": "string", "x-ref": "list:params"},
                "op": {"type": "string", "enum": ops, "x-titles": titles},
                "value": {"type": "number", "minimum": -1000.0, "maximum": 1000.0}}});
        if kind == "float" {
            schema["x-absent"] = json!({"value": 0.0});
        } else {
            schema["x-hidden"] = json!(["value"]);
        }
        schema
    };
    let first = controller["parameters"].as_object();
    let first = first.and_then(|all| all.iter().next());
    let items = first.map(|(name, def)| {
        let kind = def["kind"].as_str().unwrap_or("float");
        let mut item = condition(kind);
        item["default"] = json!({"param": name, "op": ops_of(kind)[0]});
        item
    });
    let each: Map<String, Value> = (value["conditions"].as_array().into_iter().flatten())
        .enumerate()
        .map(|(at, c)| {
            let kind = kind_of(controller, c["param"].as_str().unwrap_or_default());
            (at.to_string(), condition(kind.unwrap_or("float")))
        })
        .collect();
    let about = if first.is_some() {
        "All must hold"
    } else {
        "All must hold. Add a parameter first: a condition is about one"
    };
    let [from, to] = ends(states);
    json!({"type": "object",
    "x-order": ["from", "to", "duration", "exit_time", "conditions"],
    "x-absent": {"duration": 0.0, "exit_time": null, "conditions": []},
    "properties": {
        "from": from,
        "to": to,
        "duration": {"type": "number", "minimum": 0.0, "maximum": 10.0, "x-unit": "s",
            "description": "How long the two states blend into one another (0: a cut)"},
        "exit_time": {"type": "number", "minimum": 0.0, "maximum": 1000.0,
            "x-optional": true,
            "description": "Also wait until the state it goes from was played this often \
                (1: one full cycle). Empty: it does not wait"},
        "conditions": {"type": "array", "description": about, "x-open": true,
            "maxItems": if first.is_some() { MAX_CONDITIONS } else { 0 },
            "items": items, "properties": each},
    }})
}

/// Gives the conditions whose parameter is now of another kind something to ask of it.
/// `true`: there was one.
pub(super) fn fit_conditions(controller: &Value, transition: &mut Value) -> bool {
    let mut any = false;
    let conditions = transition.get_mut("conditions");
    let conditions = conditions.and_then(Value::as_array_mut);
    for condition in conditions.into_iter().flatten() {
        let kind = kind_of(controller, condition["param"].as_str().unwrap_or_default());
        let Some(ops) = kind.map(ops_of) else {
            continue;
        };
        if ops.iter().any(|op| condition["op"] == *op) {
            continue;
        }
        if let Some(condition) = condition.as_object_mut() {
            condition.insert("op".into(), json!(ops[0]));
            condition.remove("value");
            any = true;
        }
    }
    any
}

fn controller_schema(_: &Value) -> Value {
    let names = |description: &str| {
        json!({"type": "array", "x-keyed": true, "items": {"type": "string"},
            "description": description})
    };
    let layer = json!({"type": "object",
    "x-order": ["name", "clip", "mode", "weight", "weight_parameter", "speed", "looping"],
    "x-absent": {"mode": "override", "weight": 1.0, "weight_parameter": "", "speed": 1.0,
        "looping": true, "mask": {}},
    "default": {"name": "layer", "clip": ""},
    "properties": {
        "name": {"type": "string"},
        "clip": {"type": "string", "x-ref": "list:clips"},
        "mode": {"type": "string", "enum": ["override", "additive"],
            "description": "override: blends toward the clip; additive: adds how the clip \
                moves from its first frame"},
        "weight": {"type": "number", "minimum": 0.0, "maximum": 1.0},
        "weight_parameter": {"type": "string", "x-ref": "list:rate",
            "description": "A float parameter (0 to 1) that multiplies the weight"},
        "speed": {"type": "number", "minimum": 0.0, "maximum": 8.0},
        "looping": {"type": "boolean"},
        "mask": {"type": "object", "x-absent": {"bones": [], "subtrees": []},
            "description": "The bones it is applied to; none: all of them",
            "properties": {
                "bones": names("Bones, one by one"),
                "subtrees": names("Bones with all that hangs on them")}},
    }});
    json!({"type": "object",
    "x-order": ["parameters", "layers"],
    "x-absent": {"parameters": {}, "layers": []},
    "properties": {
        "parameters": {"type": "object", "x-keyed": true,
            "additionalProperties": {"x-kinds": "anim.parameter"},
            "description": "What conditions, blend trees and speeds go by (ACL: animctl C \
                param set NAME JSON)"},
        "layers": {"type": "array", "maxItems": MAX_ANIM_LAYERS, "x-next": "name",
            "items": layer,
            "description": "Applied in order over the states (ACL: animctl C layer set NAME \
                JSON)"},
    }})
}

fn controller_spec(_: f32) -> Spec {
    let (title, live, muted) = (title("title"), hex(super::LIVE), hex(theme::MUTED));
    let document = format!(
        r#"use Studio

Window #root "" tooltip_max_width=360:
  Column fill gap=4:
    Row gap=8 align=center:
      {title}
      Text @live pad=0 font=11 visible=@playing color={live}
      Text @idle pad=0 font=11 visible=@edited color={muted}
{FORM}"#
    );
    Spec {
        document,
        widgets: vec![],
    }
}
/// What is above the lines of the form of a controller, and around them.
const HEAD: f32 = 38.0;

/// The parameters and layers of a controller, as far as it has any.
fn parts_of(controller: &Value) -> Value {
    let parts = ["parameters", "layers"].into_iter();
    let parts = parts.filter_map(|part| Some((part.to_owned(), controller.get(part)?.clone())));
    Value::Object(parts.collect())
}

fn layer_names<'a>(layers: &'a [Value]) -> Vec<&'a str> {
    let name = |layer: &'a Value| layer["name"].as_str().unwrap_or_default();
    layers.iter().map(name).collect()
}

impl Editor {
    /// Live state of the open controller (Play): node counts and the first entity's
    /// parameters, current / previous state and fade.
    pub(super) fn anim_graph_live(&mut self, runtime: &WorldRuntime) {
        let (Some(system), Some(model)) = (
            runtime.system::<crate::animation::AnimationSystem>(),
            self.graph.model.as_ref(),
        ) else {
            self.graph.anim_live = None;
            return;
        };
        let mut live = self.graph.anim_live.take().unwrap_or_default();
        live.entities = 0;
        live.fade = None;
        for (entity, a) in system.animators() {
            if *a.id != *model.machine {
                continue;
            }
            let c = &a.compiled;
            let current = &c.states[a.state.current.state as usize];
            let node = model.node(current);
            if let Some(i) = node {
                self.graph.live[i] = self.graph.live[i].saturating_add(1);
            }
            if live.entities == 0 {
                live.entity.clear();
                live.entity.push_str(entity);
                live.state.clone_from(current);
                live.previous = a.state.previous.map(|p| c.states[p.state as usize].clone());
                live.names.clone_from(&c.params);
                live.values.clear();
                live.values
                    .extend_from_slice(&a.state.params[..c.params.len()]);
                live.floats.clear();
                live.floats.extend(
                    (0..c.params.len())
                        .map(|i| c.param_kind(i) == axiom_animation::controller::ParamKind::Float),
                );
                if a.state.previous.is_some() && a.state.fade_duration > 0.0 {
                    let w = (a.state.fade / a.state.fade_duration).clamp(0.0, 1.0);
                    live.fade = node.map(|i| (i, w));
                }
            }
            live.entities += 1;
        }
        self.graph.anim_live = (live.entities > 0).then_some(live);
    }

    /// Clip IDs offered by the forms: those of the players that run the open controller
    /// (every player's when none does yet). Cached per world version and controller.
    pub(super) fn anim_refresh_clips(&mut self, runtime: &WorldRuntime) {
        let controller = self.graph.machine.as_deref().unwrap_or_default();
        if self
            .graph
            .anim_clips
            .as_ref()
            .is_some_and(|(v, c, _)| *v == self.world_version && c == controller)
        {
            return;
        }
        let controller = controller.to_owned();
        let catalog = &runtime.state.animation_cues.catalog;
        let users: Vec<&str> = self
            .world
            .entities
            .iter()
            .filter(|e| {
                e.components
                    .get("animation.controller")
                    .is_some_and(|c| c["controller"] == controller.as_str())
            })
            .map(|e| e.id.as_str())
            .collect();
        let mut clips = std::collections::BTreeSet::new();
        for (entity, list) in catalog {
            if users.is_empty() || users.contains(&entity.as_str()) {
                clips.extend(list.keys().cloned());
            }
        }
        self.graph.anim_clips = Some((self.world_version, controller, clips.into_iter().collect()));
    }

    /// Graphs ▸ Animator ▸ New controller / `graph.new_controller ID` (ACL `animctl ID create`).
    pub(super) fn anim_new_controller(&mut self, id: &str) -> Option<Action> {
        let result = ops::anim_create(self.graph_world(), &self.registry, id, None);
        let action = self.graph_write(result)?;
        self.graph_set_doc(GraphDoc::Animator);
        self.graph.machine = Some(id.to_owned());
        self.graph.view = super::View::Animator;
        self.graph_select(None);
        Some(action)
    }

    /// `graph.attach_controller ID` (ACL `animctl SEL attach ID`): runs controller `ID` on
    /// the selected objects.
    pub(super) fn anim_attach(&mut self, id: &str) -> Option<Action> {
        let ids = self.selection();
        let result = ops::anim_attach(self.graph_world(), &self.registry, &ids, id);
        let action = self.graph_write(result);
        if action.is_some() {
            self.open_component_after = Some("animation.controller".into());
        }
        action
    }

    /// `graph.param "NAME float|bool|trigger|JSON|remove"` on the open controller (ACL
    /// `animctl C param set NAME JSON` / `animctl C param remove NAME`).
    pub(super) fn anim_param_command(&mut self, spec: &str) -> anyhow::Result<Option<Action>> {
        let (name, rest) = spec.trim().split_once(char::is_whitespace).ok_or_else(|| {
            anyhow::anyhow!("graph.param takes NAME float|bool|trigger|JSON|remove")
        })?;
        let rest = rest.trim();
        let def = match rest {
            "remove" => None,
            kind if KINDS.contains(&kind) => Some(json!({ "kind": kind })),
            json => Some(serde_json::from_str::<Value>(json)?),
        };
        let controller = self
            .graph
            .machine
            .clone()
            .ok_or_else(|| anyhow::anyhow!("open an animation controller first"))?;
        let result = ops::anim_param(self.graph_world(), &controller, name, def.as_ref());
        Ok(self.graph_write(result))
    }

    /// `graph.layer "NAME JSON|remove"` on the open controller (ACL
    /// `animctl C layer set NAME JSON` / `animctl C layer remove NAME`).
    pub(super) fn anim_layer_command(&mut self, spec: &str) -> anyhow::Result<Option<Action>> {
        let (name, rest) = spec
            .trim()
            .split_once(char::is_whitespace)
            .ok_or_else(|| anyhow::anyhow!("graph.layer takes NAME JSON|remove"))?;
        let def = match rest.trim() {
            "remove" => None,
            json => Some(serde_json::from_str::<Value>(json)?),
        };
        let controller = self
            .graph
            .machine
            .clone()
            .ok_or_else(|| anyhow::anyhow!("open an animation controller first"))?;
        let result = ops::anim_layer(self.graph_world(), &controller, name, def.as_ref());
        Ok(self.graph_write(result))
    }

    /// What the forms of the animator offer to pick.
    pub(super) fn anim_names(&mut self) -> std::sync::Arc<[Names]> {
        if self.graph.doc != GraphDoc::Animator {
            return std::sync::Arc::new([]);
        }
        let of = (Key::default())
            .add((self.graph_version(), &self.graph.machine))
            .finish();
        if let Some((_, names)) = self.graph.anim_names.as_ref().filter(|(at, _)| *at == of) {
            return names.clone();
        }
        let all = self.graph_element_root().map(|c| &c["parameters"]);
        let all = all.and_then(Value::as_object);
        let names = |float: bool| -> Vec<String> {
            let all = all.into_iter().flatten();
            let of = all.filter(|(_, def)| !float || def["kind"] == "float");
            of.map(|(name, _)| name.clone()).collect()
        };
        let floats = names(true);
        let rate = [String::new()].into_iter().chain(floats.clone());
        let clips = self.graph.anim_clips.as_ref();
        let list = |id, all, more| Names { id, all, more };
        let names: std::sync::Arc<[Names]> = std::sync::Arc::new([
            // Those of a model that is not loaded are not known.
            list(
                "clips",
                clips.map(|c| c.2.clone()).unwrap_or_default(),
                true,
            ),
            list("rate", rate.collect(), false),
            list("floats", floats, false),
            list("params", names(false), false),
        ]);
        self.graph.anim_names = Some((of, names.clone()));
        names
    }

    /// The parameters and layers of the open controller, over what is selected in it: as high
    /// as they are, up to half of the column.
    pub(super) fn controller_view(&mut self, ui: &mut Ui, actions: &mut Vec<Action>) {
        let Some(id) = self.graph.machine.clone() else {
            return;
        };
        let Some(committed) = self.graph_element_root().map(parts_of) else {
            return;
        };
        let kept = self.graph.controller.take();
        let kept = kept.filter(|draft| draft.id == id);
        self.graph.controller = Some(match kept {
            Some(draft) if draft.dirty || draft.value == committed => draft,
            kept => Controller {
                id,
                base: committed.clone(),
                value: committed,
                dirty: false,
                form: kept.map_or_else(Shown::default, |draft| draft.form.again()),
                live: None,
            },
        });
        let height = |e: &Self| {
            let draft = e.graph.controller.as_ref();
            let form = draft.map(|draft| draft.live.as_ref().unwrap_or(&draft.form));
            HEAD + form.map_or(0.0, Shown::height)
        };
        let (want, room) = (height(self), ui.available_size());
        let size = vec2(room.x, want.max(90.0).min(room.y * 0.5));
        let (place, _) = ui.allocate_exact_size(size, ui_shell::Sense::hover());
        let mut inside = ui.new_child(place);
        let mut pokes = vec![];
        self.show_panel(
            &mut inside,
            "controller",
            controller_spec,
            |e, ui, panel| {
                let Some(mut draft) = e.graph.controller.take() else {
                    return Ok(());
                };
                let result = e.controller_frame(ui, panel, &mut draft, &mut pokes);
                e.graph.controller = Some(draft);
                result
            },
        );
        if height(self) != want {
            ui.ctx().request_repaint();
        }
        if let Some(live) = &self.graph.anim_live {
            let poke = |(name, value): (String, Value)| Action::PlayClip {
                capability: "animation".into(),
                action: "param".into(),
                args: json!({"entity": live.entity, "name": name, "value": value}),
            };
            actions.extend(pokes.into_iter().map(poke));
        }
        if let Some(mut draft) = self.graph.controller.take_if(|draft| draft.dirty) {
            if settled(ui, self.saving) {
                actions.extend(self.controller_write(&draft));
                draft.base = draft.value.clone();
                draft.dirty = false;
            } else {
                wait(ui);
            }
            self.graph.controller = Some(draft);
        }
    }

    fn controller_frame(
        &mut self,
        ui: &mut Ui,
        panel: &mut Panel,
        draft: &mut Controller,
        pokes: &mut Vec<(String, Value)>,
    ) -> Result<()> {
        let live = self.graph.anim_live.as_ref().filter(|_| self.previewing);
        let subject = Key::default().add((&draft.id, live.is_some())).finish();
        panel.about(subject);
        panel.begin(ui)?;
        panel.take();
        let world = self.graph_world_arc();
        let names = self.anim_names();
        let picked = self.take_pick("controller");
        let live = self.graph.anim_live.as_ref().filter(|_| self.previewing);
        let place = Place {
            world: &world,
            version: self.graph_version(),
            editable: !self.previewing || live.is_some(),
            lists: &names,
        };
        let id = &draft.id;
        let head = |v: &mut Values| {
            v.text("title", format_args!("CONTROLLER  {id}"));
            v.flag("playing", live.is_some());
            v.flag("edited", live.is_none());
            if let Some(live) = live {
                v.text(
                    "live",
                    format_args!("live: {} (of {})", live.entity, live.entities),
                );
            }
            v.text("idle", "live values in Play");
        };
        let menu;
        let result;
        if let Some(live) = live {
            if draft.live.is_none() {
                draft.form.close();
            }
            let form = draft.live.get_or_insert_with(Shown::default);
            let now = live.values();
            // It is another value each step: the schema stays.
            let of = Key::default().add((&live.names, &live.floats)).finish();
            form.sheet(of, |_| live.schema(), &now, &now);
            form.follow(&now);
            let mut next = now.clone();
            menu = form.input(ui, panel, &place, picked, &now, &mut next);
            let left;
            (result, left) = form.end(ui, panel, &place, head);
            if left {
                form.take(&now, &mut next);
            }
            for (name, value) in next.as_object().into_iter().flatten() {
                if now[name] != *value {
                    pokes.push((name.clone(), value.clone()));
                }
            }
        } else {
            if draft.live.take().is_some() {
                draft.form.close();
            }
            let form = &mut draft.form;
            form.sheet(place.version, controller_schema, &draft.base, &draft.value);
            menu = form.input(ui, panel, &place, picked, &draft.base, &mut draft.value);
            let left;
            (result, left) = form.end(ui, panel, &place, head);
            if left {
                form.take(&draft.base, &mut draft.value);
            }
            draft.dirty = draft.value != draft.base;
        }
        #[cfg(test)]
        {
            let mut rects = Default::default();
            let form = draft.live.as_ref().unwrap_or(&draft.form);
            form.mark(panel, &place, &mut rects);
            self.rects.retain(|key, _| !key.starts_with("controller:"));
            let named = |(key, rect): (String, ui_shell::Rect)| {
                (key.replacen("form", "controller", 1), rect)
            };
            self.rects.extend(rects.into_iter().map(named));
        }
        if let Some(menu) = menu {
            self.open_form_menu(ui, "controller", menu);
        }
        panel.drew(subject);
        result
    }

    /// The writes an edit of the parameters and layers stands for, if they are still those it
    /// was made on.
    pub(super) fn controller_write(&mut self, draft: &Controller) -> Vec<Action> {
        let id = &draft.id;
        let now = GraphDoc::Animator
            .graph(self.graph_world(), id)
            .map(parts_of);
        if now.as_ref() != Some(&draft.base) {
            self.set_error(
                "The controller changed in another revision; your unsaved edit was dropped",
            );
            return vec![];
        }
        let mut actions = vec![];
        let none = Map::new();
        let [was, now] =
            [&draft.base, &draft.value].map(|all| all["parameters"].as_object().unwrap_or(&none));
        let gone = was.keys().filter(|name| !now.contains_key(*name));
        let new = now.iter().filter(|(name, def)| was.get(*name) != Some(def));
        let all = gone.map(|name| (name, None));
        for (name, def) in all.chain(new.map(|(name, def)| (name, Some(def)))) {
            let result = ops::anim_param(self.graph_world(), id, name, def);
            actions.extend(self.graph_write(result));
        }
        let none = vec![];
        let [was, now] =
            [&draft.base, &draft.value].map(|all| all["layers"].as_array().unwrap_or(&none));
        let [had, has] = [layer_names(was), layer_names(now)];
        let mut kept = had.clone();
        kept.retain(|name| has.contains(name));
        if !has.starts_with(&kept) {
            // Moved, or another name in the same place.
            let path = format!(
                "/resources/animation.controllers/controllers/{}/layers",
                crate::editor::form::escape(id)
            );
            let edit = Edit::set(path, json!(now));
            actions.extend(self.graph_write(Ok(vec![edit])));
            return actions;
        }
        let gone = had.iter().filter(|name| !has.contains(name));
        let new = has
            .iter()
            .zip(now)
            .filter(|(_, layer)| !was.contains(layer));
        let all = gone.map(|name| (name, None));
        for (name, layer) in all.chain(new.map(|(name, layer)| (name, Some(layer)))) {
            let result = ops::anim_layer(self.graph_world(), id, name, layer);
            actions.extend(self.graph_write(result));
        }
        actions
    }

    /// The open controller's committed value (with queued graph writes).
    fn graph_element_root(&self) -> Option<&Value> {
        self.graph
            .doc
            .graph(self.graph_world(), self.graph.machine.as_deref()?)
    }
}
