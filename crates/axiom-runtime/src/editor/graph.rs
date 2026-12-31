//! Graphs tab: the editable state machine graph (`fsm.machines`), the `behavior.program`
//! rule table and the read-only overview (narrative included).
//!
//! Every change is an `axiom_core::ops` call, the same code as ACL `fsm …`, `behavior …`,
//! `append|remove|reorder resources[id=behavior.program] rules …` and `set rules[id=…] …`,
//! committed as one revision per interaction (a node drag writes once, on release). The
//! canvas is self-made (rectangles, straight arrows with condition labels, drag to move or
//! to link): FSM transitions are ordered, may repeat between two states and may start from
//! any state (`*`), which a pin-to-pin wire set cannot represent (M6 ADR in
//! `docs/plan-editor-human-tuning.md`). The drawn model is rebuilt only when the world
//! version or the open machine changes; drawing is bounded by `MAX_DRAW_*`.
#[path = "anim_graph.rs"]
mod anim;
#[path = "graph_panel.rs"]
mod canvas_panel;
#[path = "graph_form.rs"]
mod side;
use super::canvas::{CanvasCell, View as Look};
use super::{Action, Dock, Editor};
use crate::world::WorldRuntime;
#[cfg(test)]
pub(crate) use anim::state_label as anim_state_label;
use axiom_core::ops::{self, FsmEdit, GraphDoc, GraphProblem};
use axiom_core::World;
use egui::{pos2, vec2, Color32, Pos2, Sense, Ui, Vec2};
use serde_json::{json, Map, Value};

/// Node size on the canvas (canvas units = points at the default zoom).
pub(super) const NODE: Vec2 = vec2(156.0, 46.0);
/// Drawing budgets per frame (the runtime validator allows 32 states / 64 transitions).
pub(super) const MAX_DRAW_NODES: usize = 64;
pub(super) const MAX_DRAW_EDGES: usize = 128;
/// Width of the element / rule inspector next to the canvas.
const SIDE: f32 = 300.0;
const PORT: f32 = 6.0;
/// Canvas zoom limits (`graph.zoom`, wheel); Frame never magnifies past 100 %.
pub(super) const ZOOM_MIN: f32 = 0.25;
pub(super) const ZOOM_MAX: f32 = 2.0;
/// Fit margin around the framed states (screen points).
const FIT_MARGIN: f32 = 16.0;
/// Where the "Any state" pseudo node (source of `*` transitions) sits.
const ANY_AT: Pos2 = pos2(24.0, 20.0);

const MUTED: Color32 = Color32::from_rgb(155, 174, 194);
const ACCENT: Color32 = Color32::from_rgb(105, 222, 195);
const WARNING: Color32 = Color32::from_rgb(255, 178, 111);
const LIVE: Color32 = Color32::from_rgb(120, 220, 140);
const CANVAS: Color32 = Color32::from_rgb(17, 21, 28);
const NODE_FILL: Color32 = Color32::from_rgb(38, 47, 61);
const EDGE: Color32 = Color32::from_rgb(130, 150, 172);

/// Which view the Graphs tab shows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum View {
    #[default]
    Machine,
    /// The `animation.controllers` graph (same canvas, animation state / transition forms).
    Animator,
    Rules,
    Overview,
}

/// The selected graph element.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Sel {
    State(String),
    /// Index into the machine's `transitions`.
    Transition(usize),
}

/// Graphs tab state (view only; content lives in the world).
#[derive(Default)]
pub(crate) struct GraphUi {
    pub machine: Option<String>,
    /// Which graph kind `machine` names (`Animator`: an `animation.controllers` ID).
    pub doc: GraphDoc,
    /// The other kind's open graph, restored when the view switches back.
    stash: Option<String>,
    /// Animator view: clip IDs the controller's entities have (per world version).
    anim_clips: Option<(u64, String, Vec<String>)>,
    /// Animator view in Play: the first controlled entity of the open controller, its
    /// parameter values (parallel to the declared parameters) and the blend-in weight of
    /// its current state while a cross-fade runs.
    anim_live: Option<anim::Live>,
    /// Animator view: the parameters and layers being edited.
    controller: Option<anim::Controller>,
    /// Animator view: what its forms offer to pick, and the world it is of.
    anim_names: Option<(u64, std::sync::Arc<[super::form_view::Names]>)>,
    pub view: View,
    model: Option<Model>,
    pub selected: Option<Sel>,
    drag: Option<NodeDrag>,
    /// A transition being dragged out of a node's port (`None` = the Any state).
    link: Option<Option<usize>>,
    panning: bool,
    look: Look,
    canvas: CanvasCell,
    /// The canvas of the graph over the game during Play.
    overlay: CanvasCell,
    /// Size of the canvas when last drawn (`graph.zoom` zooms around its center).
    canvas_size: Vec2,
    /// Graph ▸ Frame: zoom out (never past 100 %) and pan so every state is in view on the
    /// next drawn frame.
    fit: bool,
    /// State name being typed in the inspector (rename).
    name: String,
    /// The name of the selected state is to be typed.
    rename: bool,
    element: Option<Draft>,
    rule: Option<RuleDraft>,
    /// Selected rule (index into `rules`).
    pub rule_index: Option<usize>,
    /// Checks of one graph kind, keyed by (world version, queued writes, kind).
    problems: Option<((u64, u64, GraphDoc), Vec<GraphProblem>)>,
    /// The Problems tab's state machine checks (its own cache: the canvas may show the
    /// animator's), keyed by (world version, queued writes).
    pub(super) rows: Option<((u64, u64), Vec<GraphProblem>)>,
    /// Agents in each node's state this frame (Play), parallel to the model's nodes.
    live: Vec<u16>,
    /// What the entries of the open context menu do.
    menu: Vec<(&'static str, Menu)>,
    /// The ID of a new machine is being typed.
    naming: bool,
    /// The editor's world plus the graph writes queued since it last changed: several edits
    /// in one frame (or before the write is shown) build on each other instead of the
    /// later whole-resource write erasing the earlier one.
    scratch: Option<(u64, std::sync::Arc<World>)>,
    /// Graph writes queued so far (with the world version, the model / checks cache key).
    edits: u64,
    /// Writes made outside a tab pass (a draft committed because the selection changed).
    queued: Vec<Action>,
    /// Model rebuilds so far (tests: not per frame).
    pub builds: usize,
}

struct Model {
    version: u64,
    doc: GraphDoc,
    /// `GraphUi::edits` when built (queued writes show at once).
    edits: u64,
    machine: String,
    exists: bool,
    initial: String,
    nodes: Vec<Node>,
    edges: Vec<EdgeView>,
    /// The machine has `*` transitions (the Any state node is drawn).
    any: bool,
    transitions: usize,
    machines: Vec<String>,
}

struct Node {
    name: String,
    at: Pos2,
    detail: String,
    problem: Option<String>,
}

struct EdgeView {
    index: usize,
    /// `None` = from any state.
    from: Option<usize>,
    to: usize,
    label: String,
    /// Sideways offset so parallel / opposite transitions do not overlap.
    lane: f32,
}

struct NodeDrag {
    node: usize,
    grab: Vec2,
    at: Pos2,
}

/// The selected state's or transition's value being edited (committed when released).
struct Draft {
    sel: Sel,
    base: Value,
    value: Value,
    dirty: bool,
    form: side::Shown,
}

struct RuleDraft {
    index: usize,
    /// The rule's ID when loaded (an index alone may point at another rule later).
    id: String,
    base: Value,
    value: Value,
    dirty: bool,
    form: side::Shown,
}

#[derive(Clone, Debug, PartialEq)]
enum Hit {
    Node(usize),
    Any,
    Edge(usize),
    Empty(Pos2),
}

/// Short text of a transition condition (edge labels).
fn condition_label(when: &Value) -> String {
    let tag = when["tag"].as_str().unwrap_or("?");
    match when["kind"].as_str().unwrap_or("?") {
        "near" => format!("near {tag} <= {}", when["within"]),
        "far" => format!("far {tag} > {}", when["beyond"]),
        "health_below" => format!("health < {}", when["value"]),
        "in_state_ticks" => format!("after {} ticks", when["ticks"]),
        "chance" => format!("chance {}", when["per_tick"]),
        other => other.to_owned(),
    }
}

/// Short text of a state's action, entry event and clip (node subtitle).
fn state_label(state: &Value) -> String {
    let a = &state["action"];
    let tag = a["tag"].as_str().unwrap_or("?");
    let mut s = match a["kind"].as_str().unwrap_or("stop") {
        "wander" => format!("wander {} m", a["radius"]),
        "move_toward" => format!("move to {tag}"),
        "move_away" => format!("flee {tag}"),
        "attack" => format!("attack {tag}"),
        "face" => format!("face {tag}"),
        other => other.to_owned(),
    };
    if let Some(e) = state["emit"].as_str() {
        s.push_str(&format!(" | emit {e}"));
    }
    if let Some(c) = state["clip"].as_str() {
        s.push_str(&format!(" | clip {c}"));
    }
    s
}

impl Model {
    fn build(
        world: &World,
        version: u64,
        doc: GraphDoc,
        machine: &str,
        problems: &[GraphProblem],
    ) -> Self {
        let machines = doc.ids(world);
        let m = doc.graph(world, machine);
        let empty = Map::new();
        let states = m.and_then(|m| m["states"].as_object()).unwrap_or(&empty);
        let transitions: &[Value] = m
            .and_then(|m| m["transitions"].as_array())
            .map_or(&[], Vec::as_slice);
        let any = transitions.iter().any(|t| t["from"] == "*");
        let saved = ops::graph_node_positions(world, doc, machine);
        let top = if any { 110.0 } else { 30.0 };
        // Unsaved states are laid out in columns by their distance from the initial state
        // (states it cannot reach in the last column); odd columns sit half a row lower so
        // edges that skip a column pass between nodes. Bounded by the node budget.
        let mut depth: std::collections::BTreeMap<&str, usize> = Default::default();
        if let Some(initial) = m.and_then(|m| m["initial"].as_str()) {
            depth.insert(initial, 0);
            let mut frontier = vec![initial];
            for d in 1..=MAX_DRAW_NODES {
                let mut next = vec![];
                for t in transitions.iter().take(MAX_DRAW_EDGES) {
                    let (Some(from), Some(to)) = (t["from"].as_str(), t["to"].as_str()) else {
                        continue;
                    };
                    if (from == "*" || frontier.contains(&from))
                        && states.contains_key(to)
                        && !depth.contains_key(to)
                    {
                        depth.insert(to, d);
                        next.push(to);
                    }
                }
                if next.is_empty() {
                    break;
                }
                frontier = next;
            }
        }
        let last = depth.values().max().map_or(0, |d| d + 1);
        let mut rows = vec![0usize; last + 1];
        let nodes: Vec<Node> = states
            .iter()
            .take(MAX_DRAW_NODES)
            .map(|(name, def)| {
                let at = match saved.get(name) {
                    Some([x, y]) => pos2(*x, *y),
                    None => {
                        let col = depth.get(name.as_str()).copied().unwrap_or(last);
                        loop {
                            let row = rows[col];
                            rows[col] += 1;
                            let p = pos2(
                                30.0 + col as f32 * (NODE.x + 90.0),
                                top + row as f32 * (NODE.y + 56.0)
                                    + if col % 2 == 1 { 50.0 } else { 0.0 },
                            );
                            let free = saved.values().all(|[x, y]| {
                                (x - p.x).abs() >= NODE.x + 8.0 || (y - p.y).abs() >= NODE.y + 8.0
                            });
                            if free || row > MAX_DRAW_NODES {
                                break p;
                            }
                        }
                    }
                };
                let problem = problems
                    .iter()
                    .find(|p| p.machine == machine && p.state.as_deref() == Some(name))
                    .map(|p| p.message.clone());
                Node {
                    name: name.clone(),
                    at,
                    detail: match doc {
                        GraphDoc::Fsm => state_label(def),
                        GraphDoc::Animator => anim::state_label(def),
                    },
                    problem,
                }
            })
            .collect();
        let index = |name: &str| nodes.iter().position(|n| n.name == name);
        let mut edges: Vec<EdgeView> = transitions
            .iter()
            .enumerate()
            .take(MAX_DRAW_EDGES)
            .filter_map(|(i, t)| {
                let to = index(t["to"].as_str()?)?;
                let from = match t["from"].as_str()? {
                    "*" => None,
                    name => Some(index(name)?),
                };
                Some(EdgeView {
                    index: i,
                    from,
                    to,
                    label: match doc {
                        GraphDoc::Fsm => condition_label(&t["when"]),
                        GraphDoc::Animator => anim::transition_label(t),
                    },
                    lane: 0.0,
                })
            })
            .collect();
        // Parallel and opposite transitions between the same two nodes get lanes in the
        // frame of the lower end, so A->B and B->A land on different sides.
        let key = |e: &EdgeView| {
            let a = e.from.unwrap_or(usize::MAX);
            (a.min(e.to), a.max(e.to))
        };
        for i in 0..edges.len() {
            let k = key(&edges[i]);
            let group: Vec<usize> = (0..edges.len()).filter(|&j| key(&edges[j]) == k).collect();
            if group.len() < 2 {
                continue;
            }
            let rank = group.iter().position(|&j| j == i).unwrap() as f32;
            let lane = (rank - (group.len() - 1) as f32 / 2.0) * 26.0;
            let forward = edges[i].from.unwrap_or(usize::MAX) <= edges[i].to;
            edges[i].lane = if forward { lane } else { -lane };
        }
        Model {
            version,
            doc,
            edits: 0,
            machine: machine.to_owned(),
            exists: m.is_some(),
            initial: m
                .and_then(|m| m["initial"].as_str())
                .unwrap_or("")
                .to_owned(),
            nodes,
            edges,
            any,
            transitions: transitions.len(),
            machines,
        }
    }

    fn node(&self, name: &str) -> Option<usize> {
        self.nodes.iter().position(|n| n.name == name)
    }
}

enum Menu {
    Initial(String),
    Rename(String),
    Delete(Sel),
    Raise(usize),
    AddState(Pos2),
    /// Says something, and cannot be picked.
    Hint,
}

/// A zoom argument (`1.5` or `150%`) within `min..=max` (`graph.zoom`, `ui.zoom`).
pub(super) fn parse_zoom(number: &str, min: f32, max: f32) -> Option<f32> {
    let number = number.strip_suffix('%').map_or_else(
        || number.parse::<f32>(),
        |p| p.trim().parse::<f32>().map(|p| p / 100.0),
    );
    number
        .ok()
        .filter(|z| z.is_finite() && (min..=max).contains(z))
}

/// Size of the "Any state" pseudo node in canvas units.
const ANY_SIZE: Vec2 = vec2(110.0, 30.0);

/// Live commit point: nothing held, nothing being typed, no write in flight.
fn settled(ui: &Ui, saving: usize) -> bool {
    let held = ui.input(|i| i.pointer.any_down());
    let typing = super::panel::typing(ui.ctx());
    !held && !typing && saving == 0 && !ui.ctx().memory(|m| m.any_popup_open())
}

/// `state`, `state_2`, ... not used by the machine yet.
fn free_state(model: &Model) -> String {
    if model.node("state").is_none() {
        return "state".into();
    }
    (2..)
        .map(|n| format!("state_{n}"))
        .find(|n| model.node(n).is_none())
        .unwrap()
}

impl Editor {
    /// Refreshes the cached checks and model when the world or the open machine changed.
    fn graph_refresh(&mut self) {
        let version = self.world_version;
        let key = (version, self.graph.edits);
        let problem_key = (key.0, key.1, self.graph.doc);
        if self
            .graph
            .problems
            .as_ref()
            .is_none_or(|(k, _)| *k != problem_key)
        {
            let problems = match self.graph.doc {
                GraphDoc::Fsm => ops::fsm_problems(self.graph_world()),
                GraphDoc::Animator => ops::anim_problems(self.graph_world()),
            };
            self.graph.problems = Some((problem_key, problems));
        }
        if self.graph.machine.is_none() {
            self.graph.machine = self.graph.doc.ids(&self.world).into_iter().next();
        }
        let machine = self.graph.machine.clone().unwrap_or_default();
        let stale = self.graph.model.as_ref().is_none_or(|m| {
            (m.version, m.edits) != key || m.machine != machine || m.doc != self.graph.doc
        });
        if stale {
            // A drag / link in progress follows its node by name into the new model.
            let old = self
                .graph
                .model
                .as_ref()
                .filter(|m| m.machine == machine && m.doc == self.graph.doc);
            let name = |i: usize| old.and_then(|m| m.nodes.get(i)).map(|n| n.name.clone());
            let drag = self
                .graph
                .drag
                .take()
                .and_then(|d| Some((name(d.node)?, d)));
            // `Some(None)` = from the Any state.
            let link: Option<Option<String>> = match self.graph.link.take() {
                Some(Some(i)) => name(i).map(Some),
                Some(None) => Some(None),
                None => None,
            };
            let problems = &self.graph.problems.as_ref().expect("set above").1;
            let mut model = Model::build(
                self.graph_world(),
                version,
                self.graph.doc,
                &machine,
                problems,
            );
            if let Some((n, mut d)) = drag {
                if let Some(i) = model.node(&n) {
                    d.node = i;
                    self.graph.drag = Some(d);
                }
            }
            self.graph.link = match link {
                Some(Some(n)) => model.node(&n).map(Some),
                Some(None) if model.any => Some(None),
                _ => None,
            };
            model.edits = key.1;
            self.graph.model = Some(model);
            self.graph.builds += 1;
            // A selection the new revision no longer has is dropped.
            let model = self.graph.model.as_ref().unwrap();
            let keep = match &self.graph.selected {
                Some(Sel::State(s)) => model.node(s).is_some(),
                Some(Sel::Transition(i)) => *i < model.transitions,
                None => true,
            };
            if !keep {
                self.graph.selected = None;
            }
            // A context menu points at a node / edge of the old model.
            self.graph.menu.clear();
        }
    }

    /// The world graph edits build on (see `GraphUi::scratch`).
    fn graph_world_arc(&self) -> std::sync::Arc<World> {
        match &self.graph.scratch {
            Some((version, world)) if *version == self.world_version => world.clone(),
            _ => self.world.clone(),
        }
    }

    pub(super) fn graph_world(&self) -> &World {
        match &self.graph.scratch {
            Some((version, world)) if *version == self.world_version => world,
            _ => &self.world,
        }
    }

    /// Queues the edits of a graph / rule op and records them in the scratch world.
    fn graph_write(&mut self, result: anyhow::Result<Vec<axiom_core::Edit>>) -> Option<Action> {
        let edits = match result {
            Ok(edits) if edits.is_empty() => return None,
            Ok(edits) => edits,
            Err(error) => {
                self.problem(&error);
                return None;
            }
        };
        let mut next = self.graph_world().clone();
        for e in &edits {
            if let Err(error) = e.clone().apply(&mut next, &self.registry) {
                self.problem(&error);
                return None;
            }
        }
        self.graph.scratch = Some((self.world_version, std::sync::Arc::new(next)));
        self.graph.edits += 1;
        // Writes still queued (a draft flushed on a selection change) go first, in one
        // batch: these are whole-resource writes, so their order decides the result. All
        // writes of a pass share `expected_rev`, so `coalesce` leaves exactly one action.
        let write = self.write(edits, None);
        self.graph.queued.push(write);
        let mut merged = super::coalesce(std::mem::take(&mut self.graph.queued)).into_iter();
        let first = merged.next();
        self.graph.queued.extend(merged);
        first
    }

    /// The write a dirty element draft stands for, if the element is still the one it was
    /// loaded from (else the edit is dropped with a notice).
    fn element_edit(&mut self, draft: &Draft) -> Option<FsmEdit> {
        if self.graph_element(&draft.sel).as_ref() != Some(&draft.base) {
            self.set_error(
                "The graph element changed in another revision; your unsaved edit was dropped",
            );
            return None;
        }
        Some(match &draft.sel {
            Sel::State(s) => FsmEdit::SetState {
                name: s.clone(),
                state: draft.value.clone(),
            },
            Sel::Transition(i) => FsmEdit::SetTransition(*i, draft.value.clone()),
        })
    }

    /// The Graphs tab's unsaved element / rule draft, named (remote commands that would
    /// commit it are refused: it is the person's edit, not the agent's).
    pub(super) fn graph_unsaved(&self) -> Option<String> {
        let unsaved = |dirty: bool, form: &side::Shown| dirty || form.typing();
        let element = self.graph.element.as_ref();
        if let Some(d) = element.filter(|d| unsaved(d.dirty, &d.form)) {
            let machine = self.graph.machine.as_deref().unwrap_or("?");
            return Some(match &d.sel {
                Sel::State(s) => format!("Graphs state '{s}' of {machine}"),
                Sel::Transition(i) => format!("Graphs transition {i} of {machine}"),
            });
        }
        let controller = self.graph.controller.as_ref();
        if let Some(d) = controller.filter(|d| unsaved(d.dirty, &d.form)) {
            return Some(format!("Graphs parameters and layers of {}", d.id));
        }
        self.graph
            .rule
            .as_ref()
            .filter(|d| unsaved(d.dirty, &d.form))
            .map(|d| format!("Graphs rule '{}'", d.id))
    }

    /// Commits a dirty element / rule draft before the selection moves away from it, with what
    /// is still typed in its form.
    fn graph_flush(&mut self) {
        let world = self.graph_world_arc();
        if let Some(draft) = &mut self.graph.element {
            draft.dirty |= draft.form.finish(&world, &draft.base, &mut draft.value);
        }
        if let Some(draft) = &mut self.graph.rule {
            draft.dirty |= draft.form.finish(&world, &draft.base, &mut draft.value);
        }
        // It stays when something else is selected: with it, what is open in it.
        if let Some(mut draft) = self.graph.controller.take() {
            draft.dirty |= draft.form.finish(&world, &draft.base, &mut draft.value);
            if std::mem::take(&mut draft.dirty) {
                let written = self.controller_write(&draft);
                self.graph.queued.extend(written);
                draft.base = draft.value.clone();
            }
            self.graph.controller = Some(draft);
        }
        if let Some(draft) = self.graph.element.take().filter(|d| d.dirty) {
            if let Some(edit) = self.element_edit(&draft) {
                let action = self.graph_edit(edit);
                self.graph.queued.extend(action);
            }
        }
        if let Some(draft) = self.graph.rule.take().filter(|d| d.dirty) {
            let action = self.rule_write(&draft);
            self.graph.queued.extend(action);
        }
    }

    /// The selected element's committed value (with queued graph writes).
    fn graph_element(&self, sel: &Sel) -> Option<Value> {
        let m = self
            .graph
            .doc
            .graph(self.graph_world(), self.graph.machine.as_deref()?)?;
        match sel {
            Sel::State(s) => m["states"].get(s).cloned(),
            Sel::Transition(i) => m["transitions"].get(*i).cloned(),
        }
    }

    /// Opens the Graphs tab on `machine` (Inspector ▸ Edit Graph, `graph.open MACHINE`,
    /// `editor_view {open:"graph:MACHINE"}`).
    pub(super) fn graph_open(&mut self, machine: &str) -> anyhow::Result<()> {
        self.graph_open_doc(GraphDoc::Fsm, machine)
    }

    /// Switches the canvas to graph kind `doc` (its last open graph comes back); the other
    /// kind's open graph is kept for when the view switches back.
    pub(super) fn graph_set_doc(&mut self, doc: GraphDoc) {
        if self.graph.doc == doc {
            return;
        }
        self.graph_flush();
        std::mem::swap(&mut self.graph.machine, &mut self.graph.stash);
        self.graph.doc = doc;
        self.graph.selected = None;
        self.graph.element = None;
        self.graph.drag = None;
        self.graph.link = None;
        self.graph.look = Look::default();
        self.graph.anim_live = None;
        // Problems are per kind: rebuilt on the next refresh.
        self.graph.problems = None;
    }

    /// Opens graph `machine` of kind `doc` (`graph.open M`, `graph.open_controller C`,
    /// `editor_view {open:"graph:M"}`).
    pub(super) fn graph_open_doc(&mut self, doc: GraphDoc, machine: &str) -> anyhow::Result<()> {
        if doc.graph(self.graph_world(), machine).is_none() {
            return Err(axiom_core::Diagnostic::error(
                "not_found",
                format!("/resources/{}/{}/{machine}", doc.resource(), doc.root()),
                match doc {
                    GraphDoc::Fsm => format!("no state machine '{machine}'"),
                    GraphDoc::Animator => format!("no animation controller '{machine}'"),
                },
            ));
        }
        self.graph_set_doc(doc);
        if self.graph.machine.as_deref() != Some(machine) {
            self.graph_flush();
            self.graph.selected = None;
            self.graph.element = None;
            self.graph.look = Look::default();
        }
        self.graph.machine = Some(machine.to_owned());
        self.graph.view = match doc {
            GraphDoc::Fsm => View::Machine,
            GraphDoc::Animator => View::Animator,
        };
        self.show_dock(Dock::Graphs);
        Ok(())
    }

    /// Whether opening `kind:id` (`graph`, `animator` or `rules`) commits the open element /
    /// rule draft (`graph_flush`): another graph kind, another graph or another rule. Reopening
    /// what is open only focuses the Graphs tab (R8 F3).
    pub(super) fn graph_open_flushes(&self, kind: &str, id: &str) -> bool {
        let id = id.trim();
        let doc = match kind {
            "graph" => GraphDoc::Fsm,
            "animator" => GraphDoc::Animator,
            "rules" => {
                return !id.is_empty()
                    && self
                        .graph_world()
                        .resources
                        .get("behavior.program")
                        .and_then(|p| p["rules"].as_array())
                        .and_then(|r| r.iter().position(|x| x["id"] == id))
                        != self.graph.rule_index;
            }
            _ => return true,
        };
        self.graph.doc != doc || self.graph.machine.as_deref() != Some(id)
    }

    /// The rule table, with rule `id` selected unless empty (`editor_view {open:"rules:ID"}`).
    pub(super) fn graph_open_rules(&mut self, id: &str) -> anyhow::Result<()> {
        if !id.is_empty() {
            let index = self
                .graph_world()
                .resources
                .get("behavior.program")
                .and_then(|p| p["rules"].as_array())
                .and_then(|r| r.iter().position(|x| x["id"] == id))
                .ok_or_else(|| {
                    axiom_core::Diagnostic::error(
                        "not_found",
                        "/resources/behavior.program/rules",
                        format!("no rule '{id}'"),
                    )
                })?;
            if self.graph.rule_index != Some(index) {
                self.graph_flush();
                self.graph.rule_index = Some(index);
            }
        }
        self.graph.view = View::Rules;
        self.show_dock(Dock::Graphs);
        Ok(())
    }

    pub(super) fn graph_select(&mut self, sel: Option<Sel>) {
        if self.graph.selected != sel {
            // An unsaved edit of the previous element is written, not dropped.
            self.graph_flush();
            self.graph.element = None;
            if let Some(Sel::State(s)) = &sel {
                self.graph.name.clone_from(s);
            }
        }
        self.graph.selected = sel;
    }

    /// Runs one `ops::fsm_edit` on the open machine.
    fn graph_edit(&mut self, edit: FsmEdit) -> Option<Action> {
        let machine = self.graph.machine.clone()?;
        let result = ops::graph_edit(self.graph_world(), self.graph.doc, &machine, &edit);
        match result {
            Ok(edits) if edits.is_empty() => None,
            result => self.graph_write(result),
        }
    }

    /// `graph.add_state` / double-click on the canvas: a new `stop` state (at `at`: plus its
    /// position, like `fsm M state add S; fsm M node S x,y` in one script).
    fn graph_add_state(&mut self, at: Option<Pos2>) -> Option<Action> {
        let machine = self.graph.machine.clone()?;
        let name = free_state(self.graph.model.as_ref()?);
        let add = FsmEdit::AddState {
            name: name.clone(),
            state: None,
        };
        let world = self.graph_world();
        let doc = self.graph.doc;
        let result = ops::graph_edit(world, doc, &machine, &add).and_then(|mut edits| {
            if let Some(at) = at {
                let mut next = world.clone();
                for e in &edits {
                    e.clone().apply(&mut next, &self.registry)?;
                }
                edits.extend(ops::graph_set_node(
                    &next,
                    doc,
                    &machine,
                    &name,
                    [at.x, at.y],
                )?);
            }
            Ok(edits)
        });
        let action = self.graph_write(result);
        if action.is_some() {
            self.graph_select(Some(Sel::State(name)));
        }
        action
    }

    fn graph_delete(&mut self, sel: Sel) -> Option<Action> {
        let edit = match &sel {
            Sel::State(s) => FsmEdit::RemoveState(s.clone()),
            Sel::Transition(i) => FsmEdit::RemoveTransition(*i),
        };
        let action = self.graph_edit(edit);
        if action.is_some() {
            // The deleted element's draft goes with it.
            self.graph.element = None;
            self.graph_select(None);
        }
        action
    }

    fn graph_rename(&mut self, from: &str, to: &str) -> Option<Action> {
        // A pending edit of the state is written under its old name first.
        self.graph_flush();
        let action = self.graph_edit(FsmEdit::RenameState {
            from: from.to_owned(),
            to: to.trim().to_owned(),
        });
        if action.is_some() {
            self.graph.selected = Some(Sel::State(to.trim().to_owned()));
            self.graph.element = None;
        }
        action
    }

    /// Inspector ▸ Behavior ▸ FSM Agent (`ACL: fsm SEL agent MACHINE [radius=M]`).
    pub(super) fn add_fsm_agent(&mut self, machine: &str, radius: Option<f32>) -> Option<Action> {
        let ids = self.selection();
        let result = ops::fsm_add_agent(self.graph_world(), &self.registry, &ids, machine, radius);
        let action = self.graph_write(result);
        if action.is_some() {
            self.open_component_after = Some("fsm.agent".into());
            self.graph.machine = Some(machine.to_owned());
        }
        action
    }

    /// Inspector ▸ Behavior ▸ Patrol / Guard / NPC Dialogue (`ACL: behavior SEL TEMPLATE ..`).
    pub(super) fn add_behavior(
        &mut self,
        template: ops::BehaviorTemplate,
        options: &ops::BehaviorOptions,
    ) -> Option<Action> {
        let ids = self.selection();
        let machine = options
            .machine
            .clone()
            .unwrap_or_else(|| ops::free_machine_id(self.graph_world(), template.name()));
        let result = ops::add_behavior(self.graph_world(), &self.registry, &ids, template, options);
        let action = self.graph_write(result);
        if action.is_some() {
            self.open_component_after = Some("fsm.agent".into());
            self.graph.machine = Some(machine);
            self.graph.view = View::Machine;
        }
        action
    }

    /// Why a `graph.*` / `behavior.*` command cannot run (`None` = not one of them).
    pub(super) fn graph_blocked(&self, id: &str) -> Option<Option<&'static str>> {
        let busy = self.dirty() || self.drag.is_some();
        let open = self
            .graph
            .machine
            .as_deref()
            .is_some_and(|m| self.graph.doc.graph(&self.world, m).is_some());
        let closed = match self.graph.doc {
            GraphDoc::Fsm => "open a state machine in the Graphs tab",
            GraphDoc::Animator => "open an animation controller in the Graphs tab",
        };
        let animator = self.graph.doc == GraphDoc::Animator && open;
        Some(match id {
            "graph.open" | "graph.open_controller" => None,
            "graph.param" | "graph.layer" if !animator => {
                Some("open an animation controller in the Graphs tab")
            }
            "graph.attach_controller" if self.selected.is_none() => Some("nothing selected"),
            // View only: allowed while a draft is open.
            "graph.frame" | "graph.zoom" if !open => Some(closed),
            "graph.frame" | "graph.zoom" => None,
            "graph.add_state" | "graph.set_initial" | "graph.delete" if !open => Some(closed),
            "graph.set_initial" if !matches!(self.graph.selected, Some(Sel::State(_))) => {
                Some("select a state in the graph")
            }
            "graph.delete" if self.graph.selected.is_none() => {
                Some("select a state or transition in the graph")
            }
            "behavior.fsm_agent" | "behavior.patrol" | "behavior.guard" | "behavior.dialogue"
                if self.selected.is_none() =>
            {
                Some("nothing selected")
            }
            id if id.starts_with("graph.") || id.starts_with("behavior.") => {
                busy.then_some("apply or reload the inspector draft first")
            }
            _ => return None,
        })
    }

    /// Runs a `graph.*` / `behavior.*` command (blocked ones were refused by the caller).
    pub(super) fn graph_command(
        &mut self,
        id: &str,
        arg: Option<&str>,
    ) -> anyhow::Result<Vec<Action>> {
        let takes_arg = matches!(
            id,
            "graph.open"
                | "graph.zoom"
                | "behavior.fsm_agent"
                | "graph.open_controller"
                | "graph.new_controller"
                | "graph.attach_controller"
                | "graph.param"
                | "graph.layer"
        );
        anyhow::ensure!(takes_arg || arg.is_none(), "{id} takes no argument");
        let arg = arg.map(str::trim).filter(|a| !a.is_empty());
        let action = match (id, arg) {
            ("graph.open_controller", Some(c)) => {
                self.graph_open_doc(GraphDoc::Animator, c)?;
                None
            }
            ("graph.open_controller", None) => {
                self.show_dock(Dock::Graphs);
                self.graph_set_doc(GraphDoc::Animator);
                self.graph.view = View::Animator;
                self.notice("Pick an animation controller in the Graphs tab");
                None
            }
            ("graph.new_controller", Some(c)) => self.anim_new_controller(c),
            ("graph.attach_controller", Some(c)) => self.anim_attach(c),
            ("graph.param", Some(spec)) => self.anim_param_command(spec)?,
            ("graph.layer", Some(spec)) => self.anim_layer_command(spec)?,
            // Without an argument: show where a person picks it (like graph.open).
            (
                "graph.new_controller" | "graph.attach_controller" | "graph.param" | "graph.layer",
                None,
            ) => {
                self.show_dock(Dock::Graphs);
                self.graph_set_doc(GraphDoc::Animator);
                self.graph.view = View::Animator;
                self.notice(match id {
                    "graph.new_controller" => "Graphs › Animator › New controller…: type an ID",
                    "graph.attach_controller" => {
                        "Pass a controller ID (graph.attach_controller ID; ACL animctl SEL attach ID)"
                    }
                    "graph.layer" => "Add or edit layers in the Animator layer table",
                    _ => "Add or edit parameters in the Animator parameter table",
                });
                None
            }
            ("graph.open", Some(machine)) => {
                self.graph_open(machine)?;
                None
            }
            ("graph.open", None) => {
                self.show_dock(Dock::Graphs);
                self.notice("Pick a state machine in the Graphs tab");
                None
            }
            ("graph.frame", _) => {
                self.graph.fit = true;
                None
            }
            ("graph.zoom", None) => {
                self.show_dock(Dock::Graphs);
                self.notice(
                    "Wheel over the graph zooms around the pointer; Frame fits every state",
                );
                None
            }
            ("graph.zoom", Some(arg)) => {
                let current = self.graph.zoom();
                let zoom = match arg {
                    "in" => current * 1.25,
                    "out" => current / 1.25,
                    "reset" => 1.0,
                    number => match parse_zoom(number, ZOOM_MIN, ZOOM_MAX) {
                        Some(z) => z,
                        None => anyhow::bail!(
                            "graph.zoom takes in|out|reset or a zoom {ZOOM_MIN}..{ZOOM_MAX} (e.g. 1.5 or 150%)"
                        ),
                    },
                };
                // Around the canvas center (the last drawn size).
                let center = self.graph.canvas_size / 2.0;
                let limits = ZOOM_MIN..=ZOOM_MAX;
                self.graph.look.zoom_around(center.to_pos2(), zoom, limits);
                None
            }
            ("graph.add_state", _) => {
                self.graph_refresh();
                self.graph_add_state(None)
            }
            ("graph.set_initial", _) => match self.graph.selected.clone() {
                Some(Sel::State(s)) => self.graph_edit(FsmEdit::SetInitial(s)),
                _ => None,
            },
            ("graph.delete", _) => match self.graph.selected.clone() {
                Some(sel) => self.graph_delete(sel),
                None => None,
            },
            ("behavior.fsm_agent", Some(machine)) => self.add_fsm_agent(machine, None),
            ("behavior.fsm_agent", None) => {
                self.options =
                    super::options::OptionsDialog::for_command(self, "behavior.fsm_agent");
                None
            }
            (other, _) => {
                let template = other
                    .strip_prefix("behavior.")
                    .and_then(ops::BehaviorTemplate::parse)
                    .ok_or_else(|| anyhow::anyhow!("unknown editor command {other}"))?;
                self.add_behavior(template, &Default::default())
            }
        };
        let mut out = std::mem::take(&mut self.graph.queued);
        out.extend(action);
        Ok(out)
    }

    /// `observe` / `editor_view` view of the Graphs tab.
    pub(super) fn graph_observation(&self) -> Value {
        json!({
            "machine": self.graph.machine,
            "view": match self.graph.view { View::Machine => "machine", View::Animator => "animator", View::Rules => "rules", View::Overview => "overview" },
            "doc": match self.graph.doc { GraphDoc::Fsm => "fsm", GraphDoc::Animator => "animator" },
            "live": self.graph.anim_live.as_ref().map(anim::Live::observe),
            "zoom": (self.graph.zoom() * 1000.0).round() / 1000.0,
            "selected": match &self.graph.selected {
                Some(Sel::State(s)) => json!({"state": s}),
                Some(Sel::Transition(i)) => json!({"transition": i}),
                None => Value::Null,
            },
            // Fresh even when the Graphs / Problems tabs are not drawn (agents rely on it).
            "problems": match &self.graph.problems {
                Some((k, p)) if *k == (self.world_version, self.graph.edits, self.graph.doc) => p.len(),
                _ => match self.graph.doc {
                    GraphDoc::Fsm => ops::fsm_problems(self.graph_world()).len(),
                    GraphDoc::Animator => ops::anim_problems(self.graph_world()).len(),
                },
            },
        })
    }

    /// Graphs tab body.
    pub(super) fn graph_tab(
        &mut self,
        ui: &mut Ui,
        runtime: &WorldRuntime,
        actions: &mut Vec<Action>,
    ) {
        // Graph writes are sent after the frame that made them; with nothing saving, a
        // scratch world of the current version holds writes that were refused: drop it.
        if self.saving == 0
            && self
                .graph
                .scratch
                .as_ref()
                .is_some_and(|(v, _)| *v == self.world_version)
        {
            self.graph.scratch = None;
            self.graph.edits += 1;
        }
        self.graph_refresh();
        self.graph_bar(ui, actions);
        match self.graph.view {
            View::Overview => {
                egui::ScrollArea::vertical()
                    .id_salt("graph_overview")
                    .auto_shrink([false, false])
                    .show(ui, |ui| self.graphs(ui));
            }
            View::Rules => self.rules_view(ui, actions),
            View::Machine | View::Animator => self.machine_view(ui, runtime, actions),
        }
        actions.append(&mut self.graph.queued);
    }

    /// Agents per state of the open machine during Play (allocation-free once sized).
    fn graph_live(&mut self, runtime: &WorldRuntime) {
        let n = self.graph.model.as_ref().map_or(0, |m| m.nodes.len());
        self.graph.live.clear();
        self.graph.live.resize(n, 0);
        if !self.previewing {
            self.graph.anim_live = None;
            return;
        }
        if self.graph.doc == GraphDoc::Animator {
            self.anim_graph_live(runtime);
            return;
        }
        let (Some(fsm), Some(model)) = (
            runtime.system::<crate::fsm::FsmSystem>(),
            self.graph.model.as_ref(),
        ) else {
            return;
        };
        for (_, machine, state) in fsm.agent_states() {
            if machine == model.machine {
                if let Some(i) = model.node(state) {
                    self.graph.live[i] = self.graph.live[i].saturating_add(1);
                }
            }
        }
    }

    fn machine_view(&mut self, ui: &mut Ui, runtime: &WorldRuntime, actions: &mut Vec<Action>) {
        self.graph_live(runtime);
        if self.graph.doc == GraphDoc::Animator {
            self.anim_refresh_clips(runtime);
        }
        let available = ui.available_size();
        let side = available.x > 2.0 * SIDE;
        let canvas = if side {
            vec2(available.x - SIDE - 8.0, available.y.max(120.0))
        } else {
            vec2(available.x, (available.y * 0.6).max(120.0))
        };
        let layout = if side {
            egui::Layout::left_to_right(egui::Align::Min)
        } else {
            egui::Layout::top_down(egui::Align::Min)
        };
        let asked = ui.with_layout(layout, |ui| {
            let (place, _) = ui.allocate_exact_size(canvas, Sense::hover());
            let mut inside = ui.new_child(egui::UiBuilder::new().max_rect(place));
            let asked = self.graph_canvas(&mut inside);
            ui.vertical(|ui| {
                ui.set_width(if side { SIDE } else { available.x });
                if self.graph.doc == GraphDoc::Animator {
                    self.controller_view(ui, actions);
                }
                self.element_view(ui, actions);
            });
            asked
        });
        // After the panel, which may have selected something itself.
        self.graph_asked(ui, asked.inner, actions);
    }

    /// Brings `GraphUi::rows`, the static state machine checks, up to the world.
    pub(super) fn graph_checks(&mut self) {
        let key = (self.world_version, self.graph.edits);
        if self.graph.rows.as_ref().is_none_or(|(k, _)| *k != key) {
            let problems = ops::fsm_problems(self.graph_world());
            self.graph.rows = Some((key, problems));
        }
    }

    /// One `set rules[id=ID] FIELD VALUE` per field the draft changed, in one revision, if
    /// the rule at the draft's index is still the one it was loaded from.
    fn rule_write(&mut self, draft: &RuleDraft) -> Option<Action> {
        let current = self
            .graph_world()
            .resources
            .get("behavior.program")
            .and_then(|p| p["rules"].get(draft.index));
        if current != Some(&draft.base) {
            self.set_error(format!(
                "Rule {} changed in another revision; your unsaved edit was dropped",
                draft.id
            ));
            return None;
        }
        let mut edits = vec![];
        for field in ["event", "when", "actions"] {
            let Some(value) = draft
                .value
                .get(field)
                .filter(|v| draft.base.get(field) != Some(*v))
            else {
                continue;
            };
            match ops::set_rule(self.graph_world(), &draft.id, field, value.clone()) {
                Ok(more) => edits.extend(more),
                Err(e) => {
                    self.problem(&e);
                    return None;
                }
            }
        }
        self.graph_write(Ok(edits))
    }

    #[cfg(test)]
    pub(super) fn graph_edit_for_test(&mut self, edit: FsmEdit) -> Option<Action> {
        self.graph_edit(edit)
    }

    /// A typed, not yet committed edit of `state` in the open machine (its form draft).
    #[cfg(test)]
    pub(super) fn graph_type_into_state_for_test(&mut self, state: &str, value: Value) {
        let sel = Sel::State(state.to_owned());
        let base = self.graph_element(&sel).expect("state of the open machine");
        self.graph.selected = Some(sel.clone());
        self.graph.element = Some(Draft {
            sel,
            base,
            value,
            dirty: true,
            form: Default::default(),
        });
    }

    #[cfg(test)]
    pub(super) fn graph_problems_for_test(&self) -> &[GraphProblem] {
        self.graph
            .problems
            .as_ref()
            .map(|(_, p)| p)
            .or(self.graph.rows.as_ref().map(|(_, p)| p))
            .map_or(&[], |p| p.as_slice())
    }

    #[cfg(test)]
    pub(super) fn graph_live_for_test(&self) -> Vec<u16> {
        self.graph.live.clone()
    }

    #[cfg(test)]
    pub(super) fn graph_node_at_for_test(&self, state: &str) -> Pos2 {
        let model = self.graph.model.as_ref().unwrap();
        model.nodes[model.node(state).unwrap()].at
    }

    #[cfg(test)]
    pub(super) fn graph_node_index_for_test(&self, state: &str) -> Option<usize> {
        self.graph.model.as_ref()?.node(state)
    }

    /// Play preview (this build draws the game UI instead of the editor): the open machine,
    /// read-only, with each agent's current state highlighted. Drawn when the behavior
    /// overlay is on and the Graphs tab has a machine open.
    pub(crate) fn play_graph_overlay(&mut self, ctx: &egui::Context, runtime: &WorldRuntime) {
        if !self.overlay || self.graph.machine.is_none() {
            return;
        }
        self.graph_refresh();
        self.graph_live(runtime);
        let Some(model) = self.graph.model.take() else {
            return;
        };
        if model.exists {
            let kind = match model.doc {
                GraphDoc::Fsm => "FSM",
                GraphDoc::Animator => "Animator",
            };
            egui::Window::new(format!("{kind} · {} (live)", model.machine))
                .id(egui::Id::new("play_graph_overlay"))
                .anchor(egui::Align2::LEFT_BOTTOM, [12.0, -12.0])
                .resizable(false)
                .collapsible(true)
                .show(ctx, |ui| {
                    let extent = model.nodes.iter().fold(vec2(260.0, 120.0), |e, n| {
                        e.max(n.at.to_vec2() + NODE + vec2(16.0, 16.0))
                    });
                    let size = extent.min(vec2(720.0, 360.0));
                    let (place, _) = ui.allocate_exact_size(size, Sense::hover());
                    let mut inside = ui.new_child(egui::UiBuilder::new().max_rect(place));
                    self.graph_overlay_canvas(&mut inside, &model);
                });
        }
        self.graph.model = Some(model);
    }
}
