//! Generic data-defined entity behavior: per-entity finite state machines.
//!
//! Content declares machines once in the `fsm.machines` resource and attaches them with an
//! `fsm.agent` component. The runtime compiles state/transition names to indices, keeps agent
//! state in dense arrays, and evaluates at most one transition per agent per fixed tick.
//! `fsm.inspect` reports the current state, the last transition and every outgoing condition
//! with its measured value, so "why is this enemy not chasing?" is one bounded query.
use crate::world::*;
use anyhow::{ensure, Context, Result};
use axiom_core::{
    health::{self, HealthColumn},
    *,
};
use glam::Vec3;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{any::Any, collections::BTreeMap};

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum ActionDef {
    #[default]
    Stop,
    MoveToward {
        tag: String,
        speed: f32,
        #[serde(default)]
        stop_within: f32,
    },
    MoveAway {
        tag: String,
        speed: f32,
    },
    /// Damage the nearest `tag` target within `range` meters every `interval_ticks`.
    Attack {
        tag: String,
        range: f32,
        damage: f32,
        interval_ticks: u32,
    },
    /// Stroll to seeded random points within `radius` meters of the spawn position.
    Wander {
        radius: f32,
        speed: f32,
    },
    /// Turn to face the nearest `tag` entity without moving.
    Face {
        tag: String,
    },
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Cond {
    /// Nearest enabled entity carrying `tag` is at most `within` meters away (XZ plane).
    Near {
        tag: String,
        within: f32,
    },
    /// No entity carrying `tag` is within `beyond` meters (or none exists).
    Far {
        tag: String,
        beyond: f32,
    },
    HealthBelow {
        value: f32,
    },
    /// The agent has stayed in its current state for at least `ticks` fixed steps.
    InStateTicks {
        ticks: u32,
    },
    /// Passes with probability `per_tick` each step, drawn from the seeded world stream.
    Chance {
        per_tick: f32,
    },
    Always,
    /// The agent's `animation.player` played its one-shot clip (or its controller's one-shot
    /// state) to the end.
    ClipFinished,
}
impl Cond {
    fn describe(&self) -> String {
        match self {
            Self::Near { tag, within } => format!("near({tag})<={within}"),
            Self::Far { tag, beyond } => format!("far({tag})>{beyond}"),
            Self::HealthBelow { value } => format!("health<{value}"),
            Self::InStateTicks { ticks } => format!("ticks_in_state>={ticks}"),
            Self::Chance { per_tick } => format!("chance({per_tick}/tick)"),
            Self::Always => "always".into(),
            Self::ClipFinished => "clip_finished".into(),
        }
    }
}
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct StateDef {
    #[serde(default)]
    pub action: ActionDef,
    /// `behavior.program` event emitted when an agent enters this state. If the event
    /// declares a text field `agent`, it receives the agent's entity ID.
    #[serde(default)]
    pub emit: Option<String>,
    /// Animation clip played on the agent's `animation.player` when entering.
    #[serde(default)]
    pub clip: Option<String>,
    /// Loop the entry clip (default true); false plays it once and holds the last frame.
    #[serde(default = "loop_clip")]
    pub clip_loop: bool,
}
fn loop_clip() -> bool {
    true
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct TransitionDef {
    /// Source state name, or `*` for any state.
    pub from: String,
    pub to: String,
    pub when: Cond,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Machine {
    pub initial: String,
    pub states: BTreeMap<String, StateDef>,
    #[serde(default)]
    pub transitions: Vec<TransitionDef>,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Machines {
    pub machines: BTreeMap<String, Machine>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Agent {
    pub machine: String,
    /// Body radius for separation and blocker collision (meters).
    #[serde(default = "agent_radius")]
    pub radius: f32,
}
fn agent_radius() -> f32 {
    0.3
}
fn finite(x: f32, lo: f32, hi: f32) -> bool {
    x.is_finite() && (lo..=hi).contains(&x)
}
impl Machines {
    pub fn validate(&self) -> Result<()> {
        ensure!(self.machines.len() <= 64, "fsm machine budget is 64");
        for (id, m) in &self.machines {
            valid_id(id)?;
            ensure!(
                (1..=32).contains(&m.states.len()) && m.transitions.len() <= 64,
                "machine {id}: 1..32 states and up to 64 transitions"
            );
            ensure!(
                m.states.contains_key(&m.initial),
                "machine {id}: unknown initial state {}",
                m.initial
            );
            for (name, s) in &m.states {
                valid_id(name)?;
                ensure!(name != "*", "machine {id}: '*' is reserved");
                match &s.action {
                    ActionDef::Stop => {}
                    ActionDef::MoveToward {
                        tag,
                        speed,
                        stop_within,
                    } => {
                        valid_id(tag)?;
                        ensure!(
                            finite(*speed, 0.0, 100.0) && finite(*stop_within, 0.0, 1000.0),
                            "machine {id}.{name}: speed 0..100, stop_within 0..1000"
                        );
                    }
                    ActionDef::MoveAway { tag, speed } => {
                        valid_id(tag)?;
                        ensure!(
                            finite(*speed, 0.0, 100.0),
                            "machine {id}.{name}: speed 0..100"
                        );
                    }
                    ActionDef::Attack {
                        tag,
                        range,
                        damage,
                        interval_ticks,
                    } => {
                        valid_id(tag)?;
                        ensure!(
                            finite(*range, 0.0, 1000.0)
                                && finite(*damage, 0.0, 100000.0)
                                && (1..=1_000_000).contains(interval_ticks),
                            "machine {id}.{name}: range 0..1000, damage 0..100000, interval_ticks 1..1000000"
                        );
                    }
                    // Validated below.
                    ActionDef::Wander { .. } | ActionDef::Face { .. } => {}
                }
                if let ActionDef::Wander { radius, speed } = &s.action {
                    ensure!(
                        finite(*radius, 0.1, 1000.0) && finite(*speed, 0.0, 100.0),
                        "machine {id}.{name}: wander radius 0.1..1000, speed 0..100"
                    );
                }
                if let ActionDef::Face { tag } = &s.action {
                    valid_id(tag)?;
                }
                if let Some(event) = &s.emit {
                    valid_id(event)?;
                }
                if let Some(clip) = &s.clip {
                    valid_id(clip)?;
                }
            }
            for t in &m.transitions {
                ensure!(
                    t.from == "*" || m.states.contains_key(&t.from),
                    "machine {id}: unknown state {}",
                    t.from
                );
                ensure!(
                    m.states.contains_key(&t.to),
                    "machine {id}: unknown state {}",
                    t.to
                );
                match &t.when {
                    Cond::Near { tag, within: d } | Cond::Far { tag, beyond: d } => {
                        valid_id(tag)?;
                        ensure!(finite(*d, 0.0, 10000.0), "machine {id}: distance 0..10000");
                    }
                    Cond::HealthBelow { value } => {
                        ensure!(value.is_finite(), "machine {id}: finite health")
                    }
                    Cond::InStateTicks { ticks } => {
                        ensure!(*ticks <= 1_000_000, "machine {id}: ticks <= 1000000")
                    }
                    Cond::Chance { per_tick } => ensure!(
                        finite(*per_tick, 0.0, 1.0),
                        "machine {id}: chance per_tick 0..1"
                    ),
                    Cond::Always | Cond::ClipFinished => {}
                }
            }
        }
        Ok(())
    }
}

/// Editor forms for a state's `action` and a transition's `when`: per `kind`, the value a
/// newly picked kind starts with and the typed schema of its other fields (ranges as in
/// [`Machines::validate`]; a test keeps every template valid).
pub fn editor_kinds(condition: bool) -> Vec<(&'static str, Value, Value)> {
    let tag = json!({"type":"string","description":"tag of the entities to look for (nearest enabled, living one)"});
    let meters = |max: f64, description: &str| json!({"type":"number","minimum":0.0,"maximum":max,"x-unit":"m","description":description});
    let speed = json!({"type":"number","minimum":0.0,"maximum":100.0,"x-unit":"m/s"});
    // Every field is required unless listed in `optional` (a `#[serde(default)]` field).
    let object_with = |properties: Value, optional: &[&str]| {
        let required: Vec<String> = properties
            .as_object()
            .map(|p| {
                p.keys()
                    .filter(|k| !optional.contains(&k.as_str()))
                    .cloned()
                    .collect()
            })
            .unwrap_or_default();
        json!({"type":"object","properties":properties,"required":required})
    };
    let object = |properties: Value| object_with(properties, &[]);
    if condition {
        vec![
            (
                "near",
                json!({"kind":"near","tag":"player","within":2.0}),
                object(
                    json!({"tag":tag,"within":meters(10000.0,"passes when the nearest one is at most this far (XZ)")}),
                ),
            ),
            (
                "far",
                json!({"kind":"far","tag":"player","beyond":3.0}),
                object(
                    json!({"tag":tag,"beyond":meters(10000.0,"passes when none is within this distance")}),
                ),
            ),
            (
                "health_below",
                json!({"kind":"health_below","value":50.0}),
                object(
                    json!({"value":{"type":"number","description":"own core.health value below this"}}),
                ),
            ),
            (
                "in_state_ticks",
                json!({"kind":"in_state_ticks","ticks":120}),
                object(
                    json!({"ticks":{"type":"integer","minimum":0,"maximum":1000000,"x-unit":"ticks","description":"fixed ticks in the current state (120 per second)"}}),
                ),
            ),
            (
                "chance",
                json!({"kind":"chance","per_tick":0.01}),
                object(
                    json!({"per_tick":{"type":"number","minimum":0.0,"maximum":1.0,"description":"probability per fixed tick (seeded)"}}),
                ),
            ),
            ("always", json!({"kind":"always"}), object(json!({}))),
            (
                "clip_finished",
                json!({"kind":"clip_finished"}),
                object(json!({})),
            ),
        ]
    } else {
        vec![
            ("stop", json!({"kind":"stop"}), object(json!({}))),
            (
                "move_toward",
                json!({"kind":"move_toward","tag":"player","speed":2.0,"stop_within":1.0}),
                object_with(
                    json!({"tag":tag,"speed":speed,"stop_within":meters(1000.0,"stop this far from the target")}),
                    &["stop_within"],
                ),
            ),
            (
                "move_away",
                json!({"kind":"move_away","tag":"player","speed":2.0}),
                object(json!({"tag":tag,"speed":speed})),
            ),
            (
                "attack",
                json!({"kind":"attack","tag":"player","range":1.5,"damage":10.0,"interval_ticks":60}),
                object(
                    json!({"tag":tag,"range":meters(1000.0,"reach"),"damage":{"type":"number","minimum":0.0,"maximum":100000.0},"interval_ticks":{"type":"integer","minimum":1,"maximum":1000000,"x-unit":"ticks"}}),
                ),
            ),
            (
                "wander",
                json!({"kind":"wander","radius":3.0,"speed":1.0}),
                object(
                    json!({"radius":{"type":"number","minimum":0.1,"maximum":1000.0,"x-unit":"m","description":"around the spawn position"},"speed":speed}),
                ),
            ),
            (
                "face",
                json!({"kind":"face","tag":"player"}),
                object(json!({"tag":tag})),
            ),
        ]
    }
}

/// Public schema text for the action (`condition == false`) or condition kinds, generated
/// from [`editor_kinds`] so the schema and the editor forms list the same kinds and fields.
pub fn schema_kinds(condition: bool) -> String {
    editor_kinds(condition)
        .iter()
        .map(|(kind, _, schema)| {
            let required = |field: &str| {
                schema["required"]
                    .as_array()
                    .is_some_and(|r| r.iter().any(|f| f == field))
            };
            // Optional fields carry `?`, like the rest of the schema text.
            let fields = schema["properties"]
                .as_object()
                .map(|p| {
                    p.keys()
                        .map(|k| {
                            if required(k) {
                                k.clone()
                            } else {
                                format!("{k}?")
                            }
                        })
                        .collect::<Vec<_>>()
                        .join(",")
                })
                .unwrap_or_default();
            if fields.is_empty() {
                (*kind).to_owned()
            } else {
                format!("{kind}{{{fields}}}")
            }
        })
        .collect::<Vec<_>>()
        .join("|")
}

struct Compiled {
    id: String,
    states: Vec<(String, ActionDef)>,
    /// Event emitted on entering each state (parallel to `states`).
    emits: Vec<Option<String>>,
    /// Looping clip played on entering each state (parallel to `states`).
    clips: Vec<Option<(String, bool)>>,
    initial: usize,
    /// Per source state: ordered (condition, target) list; `*` transitions are appended in order.
    outgoing: Vec<Vec<(Cond, usize)>>,
}
impl Compiled {
    /// Whether the machine reads or changes health (`health_below`, `attack`).
    fn uses_health(&self) -> bool {
        self.states
            .iter()
            .any(|(_, a)| matches!(a, ActionDef::Attack { .. }))
            || self
                .outgoing
                .iter()
                .flatten()
                .any(|(c, _)| matches!(c, Cond::HealthBelow { .. }))
    }
    fn new(id: &str, m: &Machine) -> Self {
        let states: Vec<(String, ActionDef)> = m
            .states
            .iter()
            .map(|(k, v)| (k.clone(), v.action.clone()))
            .collect();
        let index = |name: &str| states.iter().position(|(n, _)| n == name).unwrap();
        let mut outgoing = vec![vec![]; states.len()];
        for t in &m.transitions {
            let to = index(&t.to);
            if t.from == "*" {
                for (from, list) in outgoing.iter_mut().enumerate() {
                    if from != to {
                        list.push((t.when.clone(), to));
                    }
                }
            } else {
                outgoing[index(&t.from)].push((t.when.clone(), to));
            }
        }
        Self {
            id: id.into(),
            initial: index(&m.initial),
            emits: m.states.values().map(|s| s.emit.clone()).collect(),
            clips: m
                .states
                .values()
                .map(|s| s.clip.clone().map(|c| (c, s.clip_loop)))
                .collect(),
            states,
            outgoing,
        }
    }
}

#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Last {
    from: usize,
    to: usize,
    tick: u64,
}
/// Dense per-agent arrays.
#[derive(Default)]
struct Agents {
    ids: Vec<String>,
    slots: Vec<usize>,
    machine: Vec<usize>,
    state: Vec<usize>,
    ticks: Vec<u32>,
    last: Vec<Option<Last>>,
    cooldown: Vec<u32>,
    /// Spawn position (wander anchor) and current wander goal.
    home: Vec<Vec3>,
    goal: Vec<Option<Vec3>>,
    /// Whether the entry clip of the current state has been cued.
    clip_cued: Vec<bool>,
    radius: Vec<f32>,
    /// Consecutive ticks a wanderer barely progressed (repick goal when stuck).
    stuck: Vec<u16>,
}

pub struct FsmSystem {
    machines: Vec<Compiled>,
    agents: Agents,
    /// Static `nav.blocker` rectangles and every moving body (slot, radius) to keep apart from.
    blockers: Vec<axiom_core::blocker::Rect2>,
    bodies: Vec<(usize, f32)>,
    /// Emitted event -> whether its payload declares a text `agent` field.
    events: BTreeMap<String, bool>,
    hits: u64,
    emitted: u64,
    fault: Option<String>,
}

/// Nearest enabled, living entity carrying `tag`: (XZ distance, XZ direction, slot).
/// Entities whose health reached 0 are no longer targets; entities without health are.
fn nearest_slot(state: &RuntimeState, me: usize, tag: &str) -> Option<(f32, Vec3, usize)> {
    let hp = state.extension::<HealthColumn>(health::KEY);
    let here = Vec3::from_array(state.transforms[me].as_ref()?.position);
    // An uninterned tag is carried by no entity.
    let id = state.compiled.tag_index.id(tag)?;
    (0..state.compiled.len())
        .filter(|&i| {
            i != me
                && state.compiled.tag_index.has(i, id)
                && state.compiled.enabled[i]
                && !state
                    .control_suppressed_at(i)
                    .contains(ControlFlags::TARGETABLE)
                && health::alive(hp, i)
        })
        .filter_map(|i| {
            state.transforms[i]
                .as_ref()
                .map(|t| (Vec3::from_array(t.position), i))
        })
        .map(|(p, i)| {
            let d = Vec3::new(p.x - here.x, 0.0, p.z - here.z);
            (d.length(), d, i)
        })
        .min_by(|a, b| a.0.total_cmp(&b.0))
}

fn nearest(state: &RuntimeState, me: usize, tag: &str) -> Option<(f32, Vec3)> {
    nearest_slot(state, me, tag).map(|(d, dir, _)| (d, dir))
}

/// Every emitted event must exist in behavior.program and need at most a text `agent`
/// field. Returns event -> whether the payload declares `agent`. Shared by authoring
/// validation (preview/apply) and system construction, so both fail the same way.
fn emitted_events(w: &World, defs: &Machines) -> Result<BTreeMap<String, bool>> {
    let mut events = BTreeMap::new();
    let program = w.resources.get("behavior.program");
    for (id, m) in &defs.machines {
        for (name, event) in m
            .states
            .iter()
            .filter_map(|(n, s)| s.emit.as_ref().map(|e| (n, e)))
        {
            let pointer = || {
                format!(
                    "/resources/fsm.machines/machines/{}/states/{}/emit",
                    axiom_core::local::escape(id),
                    axiom_core::local::escape(name)
                )
            };
            let fields = program
                .and_then(|p| {
                    p.pointer(&format!(
                        "/events/{}/fields",
                        axiom_core::local::escape(event)
                    ))
                })
                .and_then(Value::as_object)
                .ok_or_else(|| {
                    Diagnostic::error(
                        "unknown_event",
                        pointer(),
                        format!("fsm emits {event}, which behavior.program does not declare"),
                    )
                })?;
            if !(fields.keys().all(|k| k == "agent")
                && fields.get("agent").is_none_or(|t| t == "text"))
            {
                return Err(Diagnostic::error(
                    "invalid_event",
                    pointer(),
                    format!("fsm event {event} may only declare a text `agent` field"),
                ));
            }
            if !w.systems.iter().any(|s| s == "behavior.execute") {
                return Err(Diagnostic::error(
                    "missing_system",
                    pointer(),
                    format!("fsm emits {event}; enable the behavior.execute system"),
                ));
            }
            events.insert(event.clone(), fields.contains_key("agent"));
        }
    }
    Ok(events)
}

/// `fsm.agent` radius range, a rule added after agents were already stored: strict on write
/// (see `validate_world`). Prefab values are checked too, so a prefab no entity
/// instantiates yet cannot store a radius its first instance would be refused for.
fn validate_radius(w: &World) -> Result<()> {
    let out_of_range = |r: f64| !(r.is_finite() && (0.05..=5.0).contains(&r));
    for (id, prefab) in &w.prefabs {
        // A prefab value may be partial (instances add the rest): only its radius counts.
        let radius = prefab
            .components
            .get("fsm.agent")
            .and_then(|a| a.get("radius"))
            .and_then(Value::as_f64);
        if radius.is_some_and(out_of_range) {
            return Err(Diagnostic::error(
                "invalid_value",
                format!(
                    "/prefabs/{}/components/fsm.agent/radius",
                    axiom_core::local::escape(id)
                ),
                "fsm.agent radius must be 0.05..5",
            ));
        }
    }
    for e in &w.entities {
        let c = w.resolved_components(e);
        let Some(raw) = c.get("fsm.agent") else {
            continue;
        };
        let agent: Agent = serde_json::from_value(raw.clone())?;
        if !(agent.radius.is_finite() && (0.05..=5.0).contains(&agent.radius)) {
            return Err(Diagnostic::error(
                "invalid_value",
                format!(
                    "/entities/@{}/components/fsm.agent/radius",
                    axiom_core::local::escape(&e.id)
                ),
                "fsm.agent radius must be 0.05..5",
            ));
        }
    }
    Ok(())
}

/// Cross-object checks `fsm.step` needs to start. Strict on write (`Registry::validate_write`:
/// preview, apply, proposals, editor commits): a revision stored before these checks still
/// opens and undoes, while a write may not introduce an invalid reference.
/// Whether the world runs an FSM agent (authored, or a prefab that can spawn one) whose machine
/// reads or changes health (`health_below`, `attack`): it needs the plugin that owns
/// `core.health` even when no entity has health (packaging). Machines no agent uses do not
/// count, and nothing is compiled, so definitions are only read, never trusted.
pub(crate) fn uses_health(w: &World) -> Result<bool> {
    if !w.systems.iter().any(|s| s == "fsm.step") || !w.resources.contains_key("fsm.machines") {
        return Ok(false);
    }
    let defs: Machines = w.resource("fsm.machines")?;
    let reads_health = |raw: &Value| -> Result<bool> {
        let agent: Agent = serde_json::from_value(raw.clone())?;
        Ok(defs.machines.get(&agent.machine).is_some_and(|m| {
            m.states
                .values()
                .any(|s| matches!(s.action, ActionDef::Attack { .. }))
                || m.transitions
                    .iter()
                    .any(|t| matches!(t.when, Cond::HealthBelow { .. }))
        }))
    };
    for e in &w.entities {
        if let Some(raw) = w.resolved_components(e).get("fsm.agent") {
            if reads_health(raw)? {
                return Ok(true);
            }
        }
    }
    for prefab in w.prefabs.values() {
        if let Some(raw) = prefab.components.get("fsm.agent") {
            if reads_health(raw)? {
                return Ok(true);
            }
        }
    }
    Ok(false)
}
fn validate_world(w: &World) -> Result<()> {
    if !w.systems.iter().any(|s| s == "fsm.step") {
        return Ok(());
    }
    let defs: Machines = if w.resources.contains_key("fsm.machines") {
        w.resource("fsm.machines")?
    } else {
        Machines::default()
    };
    for e in &w.entities {
        let c = w.resolved_components(e);
        let Some(raw) = c.get("fsm.agent") else {
            continue;
        };
        let agent: Agent = serde_json::from_value(raw.clone())?;
        let at = |field: &str| {
            format!(
                "/entities/@{}/components/fsm.agent{field}",
                axiom_core::local::escape(&e.id)
            )
        };
        if !defs.machines.contains_key(&agent.machine) {
            return Err(Diagnostic::error(
                "not_found",
                at("/machine"),
                format!("entity {} uses unknown fsm machine {}", e.id, agent.machine),
            ));
        }
        if !c.contains_key("core.transform") {
            return Err(Diagnostic::error(
                "missing_component",
                at(""),
                format!("fsm agent {} needs core.transform", e.id),
            ));
        }
    }
    emitted_events(w, &defs).map(|_| ())
}

impl FsmSystem {
    pub fn new(state: &RuntimeState) -> Result<Self> {
        let defs: Machines = if state.compiled.source.resources.contains_key("fsm.machines") {
            state.compiled.source.resource("fsm.machines")?
        } else {
            Machines::default()
        };
        defs.validate()?;
        let machines: Vec<Compiled> = defs
            .machines
            .iter()
            .map(|(id, m)| Compiled::new(id, m))
            .collect();
        let mut agents = Agents::default();
        for (slot, e) in state.compiled.entities.iter().enumerate() {
            let Some(raw) = e.components.get("fsm.agent") else {
                continue;
            };
            let agent: Agent = serde_json::from_value(raw.clone())?;
            let m = machines
                .iter()
                .position(|c| c.id == agent.machine)
                .with_context(|| {
                    format!("entity {} uses unknown fsm machine {}", e.id, agent.machine)
                })?;
            ensure!(
                state.transforms[slot].is_some(),
                "fsm agent {} needs core.transform",
                e.id
            );
            // `health_below` and `attack` need the plugin that owns health; without it the
            // world is refused instead of the conditions silently never holding.
            ensure!(
                !machines[m].uses_health()
                    || state.registry.components.contains_key(health::COMPONENT),
                "fsm machine {} uses health (health_below or attack); install the plugin that owns core.health (axiom.stats)",
                agent.machine
            );
            agents.ids.push(e.id.clone());
            agents.slots.push(slot);
            agents.machine.push(m);
            agents.state.push(machines[m].initial);
            agents.ticks.push(0);
            agents.last.push(None);
            agents.cooldown.push(0);
            agents.home.push(Vec3::from_array(
                state.transforms[slot].as_ref().unwrap().position,
            ));
            agents.goal.push(None);
            agents.clip_cued.push(false);
            ensure!(
                agent.radius.is_finite() && (0.05..=5.0).contains(&agent.radius),
                "fsm agent {} radius must be 0.05..5",
                e.id
            );
            agents.radius.push(agent.radius);
            agents.stuck.push(0);
        }
        // Moving bodies: FSM agents and action actors (the player) keep apart.
        let mut bodies = vec![];
        for (slot, e) in state.compiled.entities.iter().enumerate() {
            if let Some(i) = agents.slots.iter().position(|s| *s == slot) {
                bodies.push((slot, agents.radius[i]));
            } else if let Some(actor) = e.components.get("action.actor") {
                let r = actor["radius"].as_f64().unwrap_or(0.3) as f32;
                bodies.push((slot, r));
            }
        }
        let blockers = axiom_core::blocker::blockers(&state.compiled.entities)?;
        let events = emitted_events(&state.compiled.source, &defs)?;
        Ok(Self {
            machines,
            agents,
            blockers,
            bodies,
            events,
            hits: 0,
            emitted: 0,
            fault: None,
        })
    }

    fn emit(&mut self, state: &mut RuntimeState, event: &str, agent: &str) {
        let mut fields = BTreeMap::new();
        if self.events.get(event) == Some(&true) {
            fields.insert(
                "agent".to_owned(),
                axiom_core::gameplay::Scalar::Text(agent.to_owned()),
            );
        }
        let tick = state.tick;
        let result = match state.gameplay.as_mut() {
            Some(g) => g.command(
                &axiom_core::gameplay::RuntimeCommand::Emit {
                    event: event.to_owned(),
                    fields,
                },
                tick,
            ),
            None => Err(anyhow::anyhow!("behavior.execute is not running")),
        };
        match result {
            Ok(_) => {
                self.emitted += 1;
                state.sync_scenes();
            }
            // Keep simulating; surface the first failure through summary/inspect/observe.
            Err(e) => {
                self.fault
                    .get_or_insert_with(|| format!("emit {event}: {e:#}"));
            }
        }
    }

    /// Measured value and verdict for one condition, without side effects.
    fn evaluate(&self, state: &RuntimeState, agent: usize, cond: &Cond) -> (Option<f32>, bool) {
        let slot = self.agents.slots[agent];
        match cond {
            Cond::Near { tag, within } => {
                let d = nearest(state, slot, tag).map(|(d, _)| d);
                (d, d.is_some_and(|d| d <= *within))
            }
            Cond::Far { tag, beyond } => {
                let d = nearest(state, slot, tag).map(|(d, _)| d);
                (d, d.is_none_or(|d| d > *beyond))
            }
            Cond::HealthBelow { value } => {
                let h = health::value(state.extension::<HealthColumn>(health::KEY), slot);
                (h, h.is_some_and(|h| h < *value))
            }
            Cond::InStateTicks { ticks } => {
                let t = self.agents.ticks[agent];
                (Some(t as f32), t >= *ticks)
            }
            // Inspection must not consume randomness; report the probability instead.
            Cond::Chance { per_tick } => (Some(*per_tick), false),
            Cond::Always => (None, true),
            Cond::ClipFinished => (
                None,
                state
                    .animation_cues
                    .finished
                    .contains(&self.agents.ids[agent]),
            ),
        }
    }

    fn inspect(&self, state: &RuntimeState, id: &str) -> Result<Value> {
        let a = self
            .agents
            .ids
            .iter()
            .position(|x| x == id)
            .ok_or_else(|| {
                Diagnostic::error("not_found", "/args/id", format!("{id} is not an fsm agent"))
            })?;
        let m = &self.machines[self.agents.machine[a]];
        let s = self.agents.state[a];
        let slot = self.agents.slots[a];
        let transitions: Vec<Value> = m.outgoing[s]
            .iter()
            .map(|(cond, to)| {
                let (measured, pass) = self.evaluate(state, a, cond);
                json!({"to":m.states[*to].0,"when":cond.describe(),"measured":measured,"pass":pass})
            })
            .collect();
        Ok(json!({
            "id":id,"machine":m.id,"state":m.states[s].0,"action":m.states[s].1,
            "ticks_in_state":self.agents.ticks[a],
            "cooldown":self.agents.cooldown[a],
            "last":self.agents.last[a].map(|l|json!({"from":m.states[l.from].0,"to":m.states[l.to].0,"tick":l.tick})),
            "position":state.transforms[slot].as_ref().map(|t|t.position),
            "health":health::value(state.extension::<HealthColumn>(health::KEY), slot),
            "transitions":transitions,
            "enabled":state.compiled.enabled[slot]
        }))
    }

    /// Overlay labels for debug views: (world position slightly above the agent, text).
    pub fn labels(&self, state: &RuntimeState) -> Vec<([f32; 3], String)> {
        (0..self.agents.ids.len())
            .filter(|&a| state.compiled.enabled[self.agents.slots[a]])
            .filter_map(|a| {
                let slot = self.agents.slots[a];
                let p = state.transforms[slot].as_ref()?.position;
                let m = &self.machines[self.agents.machine[a]];
                Some((
                    [p[0], p[1] + 1.2, p[2]],
                    m.states[self.agents.state[a]].0.clone(),
                ))
            })
            .collect()
    }

    /// Every agent's (entity ID, machine ID, current state), without allocating (editor
    /// graph highlight during Play).
    pub fn agent_states(&self) -> impl Iterator<Item = (&str, &str, &str)> {
        (0..self.agents.ids.len()).map(|a| {
            let m = &self.machines[self.agents.machine[a]];
            (
                self.agents.ids[a].as_str(),
                m.id.as_str(),
                m.states[self.agents.state[a]].0.as_str(),
            )
        })
    }

    fn summary(&self) -> Value {
        let mut counts = BTreeMap::<String, usize>::new();
        for a in 0..self.agents.ids.len() {
            let m = &self.machines[self.agents.machine[a]];
            *counts
                .entry(m.states[self.agents.state[a]].0.clone())
                .or_default() += 1;
        }
        json!({"agents":self.agents.ids.len(),"states":counts,"hits":self.hits,"emitted":self.emitted,"fault":self.fault})
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct SavedAgent {
    id: String,
    state: usize,
    ticks: u32,
    last: Option<Last>,
    cooldown: u32,
    home: Vec3,
    goal: Option<Vec3>,
    clip_cued: bool,
    stuck: u16,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct SavedFsm {
    agents: Vec<SavedAgent>,
    hits: u64,
    emitted: u64,
    fault: Option<String>,
}

impl RuntimeSystem for FsmSystem {
    fn checkpoint_supported(&self) -> bool {
        true
    }
    fn save_state(&self, _: &RuntimeState) -> Option<Result<Value>> {
        let a = &self.agents;
        let agents = a
            .ids
            .iter()
            .enumerate()
            .map(|(i, id)| SavedAgent {
                id: id.clone(),
                state: a.state[i],
                ticks: a.ticks[i],
                last: a.last[i],
                cooldown: a.cooldown[i],
                home: a.home[i],
                goal: a.goal[i],
                clip_cued: a.clip_cued[i],
                stuck: a.stuck[i],
            })
            .collect();
        Some(
            serde_json::to_value(SavedFsm {
                agents,
                hits: self.hits,
                emitted: self.emitted,
                fault: self.fault.clone(),
            })
            .map_err(Into::into),
        )
    }
    fn load_state(&mut self, state: &mut RuntimeState, value: &Value) -> Result<()> {
        let saved: SavedFsm = serde_json::from_value(value.clone())?;
        let a = &mut self.agents;
        ensure!(
            saved.agents.iter().map(|agent| &agent.id).eq(&a.ids),
            "checkpoint FSM agents do not match content"
        );
        for (i, agent) in saved.agents.into_iter().enumerate() {
            let count = self.machines[a.machine[i]].states.len();
            ensure!(
                agent.state < count
                    && agent.last.is_none_or(|last| last.from < count
                        && last.to == agent.state
                        && last.tick <= state.tick)
                    && agent.home.is_finite()
                    && agent.goal.is_none_or(Vec3::is_finite),
                "invalid checkpoint FSM state for {}",
                agent.id
            );
            a.state[i] = agent.state;
            a.ticks[i] = agent.ticks;
            a.last[i] = agent.last;
            a.cooldown[i] = agent.cooldown;
            a.home[i] = agent.home;
            a.goal[i] = agent.goal;
            a.clip_cued[i] = agent.clip_cued;
            a.stuck[i] = agent.stuck;
        }
        self.hits = saved.hits;
        self.emitted = saved.emitted;
        self.fault = saved.fault;
        Ok(())
    }
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn step(&mut self, state: &mut RuntimeState, _input: &ActionMap) {
        for a in 0..self.agents.ids.len() {
            let slot = self.agents.slots[a];
            if !state.compiled.enabled[slot]
                || state
                    .control_suppressed_at(slot)
                    .contains(ControlFlags::MOVE)
            {
                continue;
            }
            let m = &self.machines[self.agents.machine[a]];
            let current = self.agents.state[a];
            let mut next = None;
            for (cond, to) in &m.outgoing[current] {
                let pass = match cond {
                    Cond::Chance { per_tick } => state.random_f32() < *per_tick,
                    other => self.evaluate(state, a, other).1,
                };
                if pass {
                    next = Some(*to);
                    break;
                }
            }
            let mi = self.agents.machine[a];
            let mut entered = None;
            if let Some(to) = next.filter(|to| *to != current) {
                self.agents.last[a] = Some(Last {
                    from: current,
                    to,
                    tick: state.tick,
                });
                self.agents.state[a] = to;
                self.agents.ticks[a] = 0;
                self.agents.goal[a] = None;
                self.agents.clip_cued[a] = false;
                entered = self.machines[mi].emits[to].clone();
            } else {
                self.agents.ticks[a] = self.agents.ticks[a].saturating_add(1);
            }
            let s = self.agents.state[a];
            // A defeated agent (health 0) still transitions, emits and cues clips, but
            // deals no damage. Agents without core.health are never defeated.
            let alive = health::alive(state.extension::<HealthColumn>(health::KEY), slot);
            if let (
                true,
                ActionDef::Attack {
                    tag,
                    range,
                    damage,
                    interval_ticks,
                },
            ) = (alive, &self.machines[mi].states[s].1)
            {
                self.agents.cooldown[a] = self.agents.cooldown[a].saturating_sub(1);
                if self.agents.cooldown[a] == 0 {
                    let target = nearest_slot(state, slot, tag).filter(|(d, _, _)| *d <= *range);
                    let hit = target.is_some_and(|(_, _, t)| {
                        state
                            .extension_mut::<HealthColumn>(health::KEY)
                            .is_some_and(|c| c.damage(t, *damage))
                    });
                    if hit {
                        self.hits += 1;
                        self.agents.cooldown[a] = *interval_ticks;
                    }
                }
            }
            if let Some(event) = entered {
                let id = self.agents.ids[a].clone();
                self.emit(state, &event, &id);
            }
            // Entry clip (also for the initial state on the first step) via animation cues.
            if !self.agents.clip_cued[a] {
                self.agents.clip_cued[a] = true;
                if let Some((clip, looping)) = &self.machines[mi].clips[s] {
                    let id = &self.agents.ids[a];
                    let known = state
                        .animation_cues
                        .catalog
                        .get(id)
                        .is_some_and(|c| c.contains_key(clip));
                    if known {
                        state.animation_cues.pending.retain(|p| &p.entity != id);
                        state
                            .animation_cues
                            .pending
                            .push(axiom_animation::authoring::PlayArgs {
                                entity: id.clone(),
                                clip: clip.clone(),
                                fade_seconds: 0.2,
                                looping: *looping,
                                speed: 1.0,
                            });
                    } else {
                        self.fault.get_or_insert_with(|| {
                            format!("{id}: clip {clip} not found on its animation.player")
                        });
                    }
                }
            }
            if let ActionDef::Wander { radius, .. } = &self.machines[mi].states[s].1 {
                let here = state.transforms[slot]
                    .as_ref()
                    .map_or(Vec3::ZERO, |t| Vec3::from_array(t.position));
                let reached = self.agents.goal[a]
                    .is_none_or(|g| Vec3::new(g.x - here.x, 0.0, g.z - here.z).length() < 0.2);
                if reached || self.agents.stuck[a] > 90 {
                    self.agents.stuck[a] = 0;
                    let home = self.agents.home[a];
                    let body = self.agents.radius[a];
                    // Resample goals that land inside a blocker (bounded tries, seeded).
                    let mut goal = home;
                    for _ in 0..8 {
                        let angle = state.random_f32() * std::f32::consts::TAU;
                        let r = radius * state.random_f32().sqrt();
                        goal = home + Vec3::new(angle.cos() * r, 0.0, angle.sin() * r);
                        let blocked = self.blockers.iter().any(|(min, max)| {
                            goal.x > min[0] - body
                                && goal.x < max[0] + body
                                && goal.z > min[1] - body
                                && goal.z < max[1] + body
                        });
                        if !blocked {
                            break;
                        }
                    }
                    self.agents.goal[a] = Some(goal);
                }
            }
            let action = &self.machines[mi].states[s].1;
            let mut facing = None;
            let step = match action {
                ActionDef::Stop => None,
                ActionDef::MoveToward {
                    tag,
                    speed,
                    stop_within,
                } => nearest(state, slot, tag)
                    .filter(|(d, _)| *d > *stop_within && *d > 1e-4)
                    .map(|(d, dir)| dir / d * speed.min((d - stop_within) / FIXED_DT) * FIXED_DT),
                ActionDef::MoveAway { tag, speed } => nearest(state, slot, tag)
                    .filter(|(d, _)| *d > 1e-4)
                    .map(|(d, dir)| -dir / d * *speed * FIXED_DT),
                ActionDef::Attack { tag, .. } => {
                    facing = nearest(state, slot, tag).map(|(_, dir)| dir);
                    None
                }
                ActionDef::Face { tag } => {
                    facing = nearest(state, slot, tag).map(|(_, dir)| dir);
                    None
                }
                ActionDef::Wander { speed, .. } => {
                    let here = state.transforms[slot]
                        .as_ref()
                        .map_or(Vec3::ZERO, |t| Vec3::from_array(t.position));
                    self.agents.goal[a].and_then(|g| {
                        let d = Vec3::new(g.x - here.x, 0.0, g.z - here.z);
                        let len = d.length();
                        (len > 1e-4).then(|| d / len * speed.min(len / FIXED_DT) * FIXED_DT)
                    })
                }
            };
            let before = state.transforms[slot]
                .as_ref()
                .map_or(Vec3::ZERO, |t| Vec3::from_array(t.position));
            let mut next = before + step.unwrap_or(Vec3::ZERO);
            // Keep apart from other bodies (only this agent yields), then leave blockers.
            let r = self.agents.radius[a];
            for &(other, other_r) in &self.bodies {
                if other == slot
                    || !state.compiled.enabled[other]
                    || health::defeated(state.extension::<HealthColumn>(health::KEY), other)
                {
                    continue;
                }
                let Some(o) = state.transforms[other].as_ref() else {
                    continue;
                };
                let d = Vec3::new(next.x - o.position[0], 0.0, next.z - o.position[2]);
                let len = d.length();
                let min = r + other_r;
                if len < min {
                    let dir = if len > 1e-4 { d / len } else { Vec3::X };
                    next += dir * (min - len);
                }
            }
            for rect in &self.blockers {
                let [x, z] = axiom_core::blocker::push_out([next.x, next.z], r, rect);
                next.x = x;
                next.z = z;
            }
            // Stuck detection for wanderers: little progress against the intended step.
            if let Some(delta) = step {
                let progress = (next - before).dot(delta) / delta.length_squared().max(1e-8);
                self.agents.stuck[a] = if progress < 0.25 {
                    self.agents.stuck[a].saturating_add(1)
                } else {
                    0
                };
            }
            let face = !state
                .control_suppressed_at(slot)
                .contains(ControlFlags::LOOK_AT);
            if let Some(t) = state.transforms[slot].as_mut() {
                t.position = next.to_array();
                // Agents face where they move (or their target); models look along +Z.
                if let Some(dir) = facing
                    .or(step)
                    .filter(|d| face && d.length_squared() > 1e-8)
                {
                    t.rotation = glam::Quat::from_rotation_y(dir.x.atan2(dir.z)).to_array();
                }
            }
        }
    }
    fn transfer(
        &mut self,
        old: &dyn RuntimeSystem,
        _previous: &RuntimeState,
        _next: &mut RuntimeState,
    ) -> Result<()> {
        // Hot reload keeps an agent's state when its ID, machine ID and state name survive.
        if let Some(old) = old.as_any().downcast_ref::<Self>() {
            for a in 0..self.agents.ids.len() {
                let Some(o) = old
                    .agents
                    .ids
                    .iter()
                    .position(|id| *id == self.agents.ids[a])
                else {
                    continue;
                };
                let (om, nm) = (
                    &old.machines[old.agents.machine[o]],
                    &self.machines[self.agents.machine[a]],
                );
                if om.id != nm.id {
                    continue;
                }
                let name = &om.states[old.agents.state[o]].0;
                if let Some(s) = nm.states.iter().position(|(n, _)| n == name) {
                    self.agents.state[a] = s;
                    self.agents.ticks[a] = old.agents.ticks[o];
                }
            }
        }
        Ok(())
    }
    fn command(
        &mut self,
        state: &mut RuntimeState,
        capability: &str,
        action: &str,
        args: &Value,
    ) -> Option<Result<Value>> {
        if capability != "fsm" {
            return None;
        }
        Some(match action {
            "inspect" => args
                .get("id")
                .and_then(Value::as_str)
                .context("fsm.inspect needs {\"id\":\"entity\"}")
                .and_then(|id| self.inspect(state, id)),
            "summary" => Ok(self.summary()),
            other => Err(anyhow::anyhow!("unknown fsm action {other}")),
        })
    }
    fn metrics(&self) -> BTreeMap<String, Value> {
        BTreeMap::from([("fsm".into(), self.summary())])
    }
}

pub fn register(r: &mut RuntimeRegistry) {
    r.authoring.capabilities.insert("fsm".into(), 1);
    r.authoring.resource(
        "fsm.machines",
        "fsm",
        json!({"machines":format!("id -> {{initial, states:{{name:{{action:{{kind:{}}}, emit?: behavior.program event on enter (text field `agent` receives the agent ID), clip?: animation.player clip played on enter, clip_loop?: bool (default true; false plays once and holds)}}}}, transitions:[{{from:state|*, to, when:{{kind:{}}}}}]}}; first passing transition per tick wins", schema_kinds(false), schema_kinds(true))}),
        |v| serde_json::from_value::<Machines>(v.clone())?.validate(),
    );
    r.authoring.component(
        "fsm.agent",
        "fsm",
        json!({"machine":"fsm.machines ID (must exist when fsm.step runs; the entity needs core.transform)","radius":"body radius in meters for separation and blockers, 0.05..5 (default 0.3)"}),
        |v| {
            let a: Agent = serde_json::from_value(v.clone())?;
            // The radius range is checked on write (`validate_radius`).
            valid_id(&a.machine)
        },
    );
    // Added after FSM content was stored: strict on write, never when a revision is read.
    r.authoring.strict_world_validators.push(validate_world);
    r.authoring.strict_world_validators.push(validate_radius);
    r.authoring
        .movers
        .insert("fsm.agent".into(), "fsm.step".into());
    r.authoring.action("fsm.inspect", "fsm", json!({"id":"agent entity ID; returns state, last transition and each outgoing condition with measured value"}), |v| {
        ensure!(v.get("id").and_then(Value::as_str).is_some(), "fsm.inspect needs id");
        Ok(())
    });
    r.authoring
        .action("fsm.summary", "fsm", json!({}), |_| Ok(()));
    r.authoring.systems.insert(
        "fsm.step".into(),
        SystemDescriptor {
            id: "fsm.step".into(),
            capability: "fsm".into(),
            phase: 8,
            reads: vec![
                "fsm.machines".into(),
                "fsm.agent".into(),
                "core.health".into(),
            ],
            writes: vec!["core.transform".into()],
            after: vec![],
        },
    );
    r.factories.insert("fsm.step".into(), |state| {
        Ok(Box::new(FsmSystem::new(state)?))
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn editor_kind_templates_are_valid_and_cover_every_kind() {
        let actions = editor_kinds(false);
        let conditions = editor_kinds(true);
        let mut states = BTreeMap::new();
        for (i, (kind, template, _)) in actions.iter().enumerate() {
            assert_eq!(template["kind"], *kind);
            states.insert(
                format!("s{i}"),
                serde_json::from_value::<StateDef>(json!({"action": template})).unwrap(),
            );
        }
        let transitions = conditions
            .iter()
            .map(|(kind, when, _)| {
                assert_eq!(when["kind"], *kind);
                serde_json::from_value(json!({"from":"s0","to":"s1","when":when})).unwrap()
            })
            .collect();
        let machines = Machines {
            machines: BTreeMap::from([(
                "m".to_owned(),
                Machine {
                    initial: "s0".into(),
                    states,
                    transitions,
                },
            )]),
        };
        machines.validate().unwrap();
        // Six action kinds and seven condition kinds (serde variants of ActionDef / Cond).
        assert_eq!((actions.len(), conditions.len()), (6, 7));
    }
}
