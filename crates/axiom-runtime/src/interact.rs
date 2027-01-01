//! `interact.focus`: runtime side of `interact.target` (see `axiom_core::interact`).
//!
//! Targets, interactor filters and candidate lists are compiled once into dense arrays. Each
//! fixed step first handles input: a rising edge of a target's `action` button uses the target
//! the *local interactor* focused in the previous step (what its prompt showed). Then focus is
//! recomputed for every interactor by testing, per target, only the entities its filter
//! matches: O(Σ targets × filter candidates), bounded by `MAX_INTERACT_PAIRS` (brute force is
//! measured at that bound in docs/interaction.zh-TW.md). Scratch arrays are reused, so a steady
//! step does not allocate. Uses emit `behavior.program` events through the same gameplay
//! command path as trigger zones and FSM state events, so rules and `runtime.bindings` run.
//!
//! A target with `aim` also needs the middle of the interactor's view on it ([`Sight`]).
//!
//! The system runs in phase 7 (after behavior.execute, before fsm.step and the movers): focus
//! is computed from the positions the previous frame showed, exactly the timing the
//! FSM `near` conditions use.
use crate::{
    camera_rig::Moving,
    gameplay::Prompt,
    trigger::{pivot, world_matrix},
    world::*,
};
use anyhow::{ensure, Context, Result};
use axiom_core::{
    camera::{collider_shape, BlockerSource},
    gameplay::{RuntimeCommand, Scalar},
    interact::*,
    raycast::{BlockerGrid, CastScratch, Shape},
    trigger::TriggerFilter,
    InputBindings,
};
use glam::{Mat4, Quat, Vec2, Vec3};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    any::Any,
    collections::{BTreeMap, VecDeque},
    ops::Range,
    sync::Arc,
};

/// Recent uses kept for `observe`.
const RECENT: usize = 32;
/// Interactors listed in `observe` / targets listed by `interact.inspect` (counts are complete).
const OBSERVED: usize = 32;
const NONE: u32 = u32::MAX;

#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Use {
    tick: u64,
    /// Interactor entity slot and target index.
    interactor: u32,
    target: u16,
    by_key: bool,
}

struct Target {
    slot: usize,
    range: f32,
    margin: f32,
    /// cos(view_angle / 2); `None` = any facing.
    min_cos: Option<f32>,
    aim: Option<Aim>,
    prompt: Arc<str>,
    action: Option<usize>,
    event: Option<usize>,
    cooldown_ticks: u64,
    once: bool,
    enabled: bool,
    priority: i32,
    filter: usize,
    uses: u32,
    /// First tick at which the target can be focused / used again.
    ready_at: u64,
}

struct Filter {
    def: TriggerFilter,
    /// Matching entity slots with a transform, ascending.
    slots: Vec<u32>,
}

struct EventInfo {
    name: String,
    interactor_field: bool,
    target_field: bool,
}

struct ActionInfo {
    name: String,
    /// Key label from `input.bindings` ("KeyE" -> "E").
    key: Arc<str>,
    held: bool,
}

/// Why a target is not eligible for an interactor right now.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Reason {
    Disabled,
    Inactive,
    Spent,
    Cooling(u64),
    Filter,
    InteractorUnavailable,
    OutOfRange(f32),
    Facing,
    NotAimed,
    /// By the entity in this slot.
    Hidden(u32),
}

impl Reason {
    fn text(self, state: &RuntimeState, range: f32) -> String {
        match self {
            Reason::Disabled => "target is disabled".into(),
            Reason::Inactive => "target is in an inactive scene".into(),
            Reason::Spent => "target is once and already used".into(),
            Reason::Cooling(t) => format!("target is cooling down ({t} ticks left)"),
            Reason::Filter => "entity does not match the target's interactor filter".into(),
            Reason::InteractorUnavailable => "interactor is disabled or dead".into(),
            Reason::OutOfRange(d) => format!("out of range ({d:.2} m > {range} m)"),
            Reason::Facing => "outside the target's view_angle".into(),
            Reason::NotAimed => "the interactor's view is not on it (aim)".into(),
            Reason::Hidden(by) => {
                let by = &state.compiled.entities[by as usize].id;
                format!("{by} is in the way (aim)")
            }
        }
    }
}

/// Candidate ordering key: higher priority, aimed at, nearer, more in front, earlier authored.
#[derive(Clone, Copy)]
struct Candidate {
    target: u16,
    priority: i32,
    aimed: bool,
    /// Between the pivots; along the ray when `aimed`.
    distance: f32,
    cos: f32,
}

impl Candidate {
    fn beats(&self, other: &Candidate) -> bool {
        let ahead = (self.priority, self.aimed, other.distance, self.cos);
        let behind = (other.priority, other.aimed, self.distance, other.cos);
        (ahead, other.target) > (behind, self.target)
    }
}

/// Where an interactor stands and what it sees.
#[derive(Clone, Copy, Default)]
struct Pose {
    at: Vec3,
    /// XZ direction it faces.
    facing: Vec2,
    /// Enabled and alive.
    usable: bool,
    /// The eye and the direction of its view, looked up only when some target has `aim`.
    view: Option<(Vec3, Vec3)>,
}

/// What decides whether a view is on the targets with `aim`: the cameras, and what blocks sight
/// (the shapes that block follow cameras).
pub(crate) struct Sight {
    /// Slots with `render.camera`, ascending.
    cameras: Vec<u32>,
    grid: BlockerGrid,
    /// The triangles in `grid` of each collider made of a model, by its slot, ascending.
    models: Vec<(u32, Range<usize>)>,
    moving: Moving,
    scratch: CastScratch,
}

/// Meters that a target may lie behind the surface it is set into.
const FLUSH: f32 = 0.05;
/// Blockers tested on the way to a target.
const MAX_SIGHT_TESTS: usize = 512;

impl Sight {
    pub(crate) fn new(state: &RuntimeState) -> Result<Self> {
        let c = &state.compiled;
        let blockers = crate::collision::blockers(state)?;
        // A rectangle on the map says nothing of how high it is.
        let seen = blockers.into_iter().filter(|b| {
            b.source != BlockerSource::NavBlocker || c.entities[b.owner].mesh.is_some()
        });
        let seen: Vec<_> = seen.map(|b| (b.shape, b.owner as u32)).collect();
        // The triangles of one collider follow each other.
        let mut models: Vec<(u32, Range<usize>)> = vec![];
        for (i, (shape, owner)) in seen.iter().enumerate() {
            if matches!(shape, Shape::Triangle { .. }) {
                match models.last_mut().filter(|(slot, _)| slot == owner) {
                    Some((_, all)) => all.end = i + 1,
                    None => models.push((*owner, i..i + 1)),
                }
            }
        }
        let grid = BlockerGrid::new(seen, 0.0);
        // Sized now, so that no step allocates.
        let mut scratch = CastScratch::default();
        grid.cast(Vec3::ZERO, Vec3::ZERO, 0.0, 0, &mut scratch, |_| true);
        Ok(Self {
            cameras: vec![],
            grid,
            models,
            moving: Moving::new(state)?,
            scratch,
        })
    }

    /// Moves what moves to where it is in this step.
    pub(crate) fn place(&mut self, state: &RuntimeState) {
        self.moving.place(state);
    }

    /// The first blocker of an active scene on `way` from `eye`, but for the interactor and the
    /// target with what hangs on them.
    pub(crate) fn blocker(
        &mut self,
        state: &RuntimeState,
        (eye, way): (Vec3, Vec3),
        ends: [usize; 2],
    ) -> Option<u32> {
        let c = &state.compiled;
        let skip = |owner: u32| {
            let mut above = std::iter::successors(Some(owner as usize), |&i| c.parents[i]);
            !c.enabled[owner as usize] || above.any(|i| ends.contains(&i))
        };
        let moving = self.moving.shapes.iter().filter(|(_, owner)| !skip(*owner));
        let moving = moving
            .filter_map(|(shape, owner)| Some((shape.cast(eye, way, 0.0)?, *owner)))
            .min_by(|a, b| a.0.total_cmp(&b.0));
        let still = self
            .grid
            .cast(eye, way, 0.0, MAX_SIGHT_TESTS, &mut self.scratch, skip);
        let still = still.hit.map(|(t, shape)| (t, self.grid.owner(shape)));
        let first = still.into_iter().chain(moving);
        first.min_by(|a, b| a.0.total_cmp(&b.0)).map(|(_, o)| o)
    }
}

/// How far along the unit vector `forward` from `eye` the target of `aim` at `slot` is met.
fn aimed_at(
    (state, sight): (&RuntimeState, Option<&Sight>),
    slot: usize,
    aim: &Aim,
    eye: Vec3,
    forward: Vec3,
) -> Option<f32> {
    let m = world_matrix(state, slot);
    let e = &state.compiled.entities[slot];
    let meets = |shape: Shape| {
        if shape.contains(eye, aim.radius) {
            return Some(0.0);
        }
        let (lo, hi) = shape.bounds(aim.radius);
        let far = (eye - lo).abs().max((eye - hi).abs()).length();
        Some(shape.cast(eye, forward * far, aim.radius)? * far)
    };
    if let Some(size) = aim.size {
        let (size, offset) = (Vec3::from_array(size), Vec3::from_array(aim.offset));
        let to_box = Mat4::from_scale_rotation_translation(size, Quat::IDENTITY, offset);
        return meets(Shape::unit_box(m * to_box));
    }
    if let Some(collider) = &e.collider {
        if let Some(shape) = collider_shape(collider, m) {
            return meets(shape);
        }
        let sight = sight?;
        let own = (sight.models).binary_search_by_key(&(slot as u32), |(slot, _)| *slot);
        let triangles = sight.models[own.ok()?].1.clone();
        return triangles
            .filter_map(|i| meets(*sight.grid.shape(i)))
            .min_by(f32::total_cmp);
    }
    let parts = e.mesh.iter().flat_map(|mesh| &mesh.parts);
    parts
        .filter_map(|p| meets(Shape::unit_box(m * p.transform.matrix())))
        .min_by(f32::total_cmp)
}

pub struct InteractSystem {
    targets: Vec<Target>,
    /// Target entity IDs (parallel to `targets`).
    target_ids: Vec<String>,
    filters: Vec<Filter>,
    events: Vec<EventInfo>,
    actions: Vec<ActionInfo>,
    /// Interactor candidates: union of every filter's slots (ascending) with IDs and focus.
    union: Vec<u32>,
    names: Vec<String>,
    focus: Vec<Option<u16>>,
    /// Entity slot -> index in `union` (`NONE` otherwise).
    union_index: Vec<u32>,
    /// Per union member, refreshed each step.
    poses: Vec<Pose>,
    best: Vec<Option<Candidate>>,
    /// When some target has `aim`.
    sight: Option<Sight>,
    /// Entity slots already matched against the filters (runtime spawns and despawns).
    slots: crate::world::SlotTracker,
    pairs: usize,
    /// Target index whose prompt the gameplay UI currently shows (local interactor's focus).
    published: Option<u16>,
    /// Local interactor (union index) as of the last step, for `observe`.
    local_cached: Option<usize>,
    /// Set by `input_lost` for the next step.
    lost: bool,
    recent: VecDeque<Use>,
    used: u64,
    halted: Option<String>,
    fault: Option<String>,
}

/// "KeyE" -> "E", "Digit1" -> "1", anything else as written.
fn key_label(code: &str) -> String {
    for prefix in ["Key", "Digit"] {
        if let Some(rest) = code.strip_prefix(prefix) {
            if !rest.is_empty() {
                return rest.to_owned();
            }
        }
    }
    code.to_owned()
}

fn alive(state: &RuntimeState, slot: usize) -> bool {
    axiom_core::health::alive(
        state.extension::<axiom_core::health::HealthColumn>(axiom_core::health::KEY),
        slot,
    )
}

impl InteractSystem {
    pub fn new(state: &RuntimeState) -> Result<Self> {
        let source = &state.compiled.source;
        let program = source.resources.get("behavior.program");
        let bindings: InputBindings = match source.resources.get("input.bindings") {
            Some(v) => serde_json::from_value(v.clone())?,
            None => InputBindings::default(),
        };
        let mut system = Self {
            targets: vec![],
            target_ids: vec![],
            filters: vec![],
            events: vec![],
            actions: vec![],
            union: vec![],
            names: vec![],
            focus: vec![],
            union_index: vec![],
            poses: vec![],
            best: vec![],
            sight: None,
            slots: crate::world::SlotTracker::new(state),
            pairs: 0,
            published: None,
            local_cached: None,
            lost: false,
            recent: VecDeque::with_capacity(RECENT),
            used: 0,
            halted: None,
            fault: None,
        };
        for (slot, e) in state.compiled.entities.iter().enumerate() {
            let Some(t) = &e.interact else { continue };
            ensure!(
                state.transforms[slot].is_some(),
                "interactable {} needs core.transform",
                e.id
            );
            let filter = match system.filters.iter().position(|f| f.def == t.interactor) {
                Some(i) => i,
                None => {
                    system.filters.push(Filter {
                        def: t.interactor.clone(),
                        slots: vec![],
                    });
                    system.filters.len() - 1
                }
            };
            let event = if t.event.is_empty() {
                None
            } else if let Some(i) = system.events.iter().position(|x| x.name == t.event) {
                Some(i)
            } else {
                let fields = program
                    .and_then(|p| {
                        p.pointer(&format!(
                            "/events/{}/fields",
                            axiom_core::local::escape(&t.event)
                        ))
                    })
                    .and_then(Value::as_object)
                    .with_context(|| {
                        format!(
                            "interactable emits {}, which behavior.program does not declare",
                            t.event
                        )
                    })?;
                system.events.push(EventInfo {
                    name: t.event.clone(),
                    interactor_field: fields.contains_key("interactor"),
                    target_field: fields.contains_key("target"),
                });
                Some(system.events.len() - 1)
            };
            let action = if t.action.is_empty() {
                None
            } else if let Some(i) = system.actions.iter().position(|a| a.name == t.action) {
                Some(i)
            } else {
                let code = bindings.buttons.get(&t.action).with_context(|| {
                    format!("input.bindings has no button {} ({})", t.action, e.id)
                })?;
                system.actions.push(ActionInfo {
                    name: t.action.clone(),
                    key: key_label(code).into(),
                    held: false,
                });
                Some(system.actions.len() - 1)
            };
            system.targets.push(Target {
                slot,
                range: t.range,
                margin: t.exit_margin,
                min_cos: (t.view_angle < 360.0).then(|| (t.view_angle.to_radians() * 0.5).cos()),
                aim: t.aim.clone(),
                prompt: t.prompt_text().into(),
                action,
                event,
                cooldown_ticks: (t.cooldown / FIXED_DT).round() as u64,
                once: t.once,
                enabled: t.enabled,
                priority: t.priority,
                filter,
                uses: 0,
                ready_at: 0,
            });
            system.target_ids.push(e.id.clone());
        }
        ensure!(
            system.targets.len() <= MAX_INTERACTABLES,
            "interactable budget exceeded ({} > {MAX_INTERACTABLES})",
            system.targets.len()
        );
        if !system.events.is_empty() {
            ensure!(
                source.systems.iter().any(|s| s == "behavior.execute"),
                "interaction events need the behavior.execute system"
            );
        }
        if system.targets.iter().any(|t| t.aim.is_some()) {
            system.sight = Some(Sight::new(state)?);
        }
        system.scan(state, true);
        if let Some(reason) = system.halted.take() {
            anyhow::bail!(reason);
        }
        Ok(system)
    }

    /// Drops a despawned interactor (targets are authored, never despawned).
    fn forget(&mut self, slot: u32) {
        for f in &mut self.filters {
            if let Ok(i) = f.slots.binary_search(&slot) {
                f.slots.remove(i);
            }
        }
        if let Ok(i) = self.union.binary_search(&slot) {
            self.union.remove(i);
            self.names.remove(i);
            self.focus.remove(i);
            self.local_cached = None;
        }
        self.recent.retain(|u| u.interactor != slot);
    }
    /// Matches entity slots spawned since the last scan (all of them on construction) and
    /// forgets despawned ones.
    fn scan(&mut self, state: &RuntimeState, initial: bool) {
        let len = state.compiled.len();
        // Resolved per scan: spawns may intern tags the filters name.
        let required: Vec<_> = self
            .filters
            .iter()
            .map(|f| state.compiled.tag_index.resolve(&f.def.tags))
            .collect();
        let mut added = Vec::new();
        if initial {
            added.extend(0..len);
        } else {
            let mut gone = Vec::new();
            self.slots.update(state, |change| match change {
                crate::world::SlotChange::Despawned(slot) => gone.push(slot as u32),
                crate::world::SlotChange::Spawned(slot) => added.push(slot),
            });
            for slot in gone {
                self.forget(slot);
                if let Some(sight) = &mut self.sight {
                    sight.cameras.retain(|&c| c != slot);
                }
            }
        }
        for slot in added {
            let e = &state.compiled.entities[slot];
            if !initial && e.interact.is_some() {
                self.halted = Some(format!(
                    "runtime-spawned entity {} has interact.target; spawned interactables are not supported (author the target instead)",
                    e.id
                ));
                return;
            }
            if state.transforms[slot].is_none() {
                continue;
            }
            if let Some(sight) = self.sight.as_mut().filter(|_| e.camera.is_some()) {
                let at = sight.cameras.partition_point(|&c| c < slot as u32);
                sight.cameras.insert(at, slot as u32);
            }
            let mut any = false;
            let tags = state.compiled.tag_index.set(slot);
            for (f, required) in self.filters.iter_mut().zip(&required) {
                if f.def
                    .matches_interned(required.as_ref(), tags, |c| e.components.contains_key(c))
                {
                    // Ascending: a spawn may reuse a lower slot.
                    let at = f.slots.partition_point(|&s| s < slot as u32);
                    f.slots.insert(at, slot as u32);
                    any = true;
                }
            }
            if any {
                let at = self.union.partition_point(|&s| s < slot as u32);
                self.union.insert(at, slot as u32);
                self.names.insert(at, e.id.clone());
                self.focus.insert(at, None);
                // Union indices moved; the next step finds the local interactor again.
                self.local_cached = None;
            }
        }
        self.union_index.clear();
        self.union_index.resize(len, NONE);
        for (i, &s) in self.union.iter().enumerate() {
            self.union_index[s as usize] = i as u32;
        }
        self.poses.resize(self.union.len(), Pose::default());
        self.best.resize(self.union.len(), None);
        self.pairs = self
            .targets
            .iter()
            .map(|t| self.filters[t.filter].slots.len())
            .sum();
        if self.pairs > MAX_INTERACT_PAIRS {
            self.halted = Some(format!(
                "interaction candidate budget exceeded ({} interactor x target tests > {MAX_INTERACT_PAIRS} per step)",
                self.pairs
            ));
        }
    }

    /// The local interactor (keyboard and prompt): the first enabled, living candidate.
    fn local(&self, state: &RuntimeState) -> Option<usize> {
        self.union
            .iter()
            .position(|&s| state.compiled.enabled[s as usize] && alive(state, s as usize))
    }

    /// World pivot and XZ facing (world +Z) of an entity that can interact.
    fn pose(state: &RuntimeState, slot: usize) -> Pose {
        let m = world_matrix(state, slot);
        let forward = m.transform_vector3(Vec3::Z);
        Pose {
            at: m.w_axis.truncate(),
            facing: Vec2::new(forward.x, forward.z).normalize_or_zero(),
            usable: true,
            view: None,
        }
    }

    /// Where every interactor stands and what it sees. The view of one is the first active
    /// camera that follows it, is it or hangs on it; the local one sees else through the first
    /// active camera.
    fn look(&mut self, state: &RuntimeState) {
        for (pose, &slot) in self.poses.iter_mut().zip(&self.union) {
            let slot = slot as usize;
            *pose = if state.compiled.enabled[slot] && alive(state, slot) {
                Self::pose(state, slot)
            } else {
                Pose::default()
            };
        }
        let local = self.local(state);
        let Some(sight) = &mut self.sight else {
            return;
        };
        sight.place(state);
        let c = &state.compiled;
        let mut first = None;
        for &camera in &sight.cameras {
            let slot = camera as usize;
            let e = &c.entities[slot];
            if !c.enabled[slot] || e.camera.as_ref().is_none_or(|c| !c.active) {
                continue;
            }
            let m = world_matrix(state, slot);
            let forward = m.transform_vector3(-Vec3::Z).normalize_or_zero();
            if forward == Vec3::ZERO {
                continue;
            }
            let view = (m.w_axis.truncate(), forward);
            first.get_or_insert(view);
            let whose = match &e.camera_follow {
                Some(follow) => c.indices.get(&follow.target).copied(),
                None => Some(slot),
            };
            let whose = std::iter::successors(whose, |&i| c.parents[i])
                .find_map(|i| self.union_index.get(i).filter(|&&u| u != NONE));
            if let Some(&u) = whose {
                self.poses[u as usize].view.get_or_insert(view);
            }
        }
        if let Some(u) = local {
            self.poses[u].view = self.poses[u].view.or(first);
        }
    }

    /// Target-level eligibility (enabled, active scene, once, cooldown), independent of who
    /// asks and where they stand.
    fn ready(&self, state: &RuntimeState, t: usize) -> Result<(), Reason> {
        let target = &self.targets[t];
        if !target.enabled {
            return Err(Reason::Disabled);
        }
        if !state.compiled.enabled[target.slot] {
            return Err(Reason::Inactive);
        }
        if target.once && target.uses > 0 {
            return Err(Reason::Spent);
        }
        if state.tick < target.ready_at {
            return Err(Reason::Cooling(target.ready_at - state.tick));
        }
        Ok(())
    }

    /// How far away target `t` can be used: farther while it is focused.
    fn reach(&self, t: usize, focused: bool) -> f32 {
        let target = &self.targets[t];
        if focused {
            target.range + target.margin
        } else {
            target.range
        }
    }

    /// Eligibility of target `t` for the interactor at `pose`, ignoring the filter and the
    /// interactor's own state. `focused` widens the range by the exit margin.
    fn check(
        &self,
        state: &RuntimeState,
        t: usize,
        pose: Pose,
        at: Vec3,
        focused: bool,
    ) -> Result<Candidate, Reason> {
        self.ready(state, t)?;
        let target = &self.targets[t];
        // Compares the length itself (not squared) so the boundary matches FSM near/far
        // conditions bit for bit.
        let mut distance = (at - pose.at).length();
        if distance > self.reach(t, focused) {
            return Err(Reason::OutOfRange(distance));
        }
        let flat = Vec2::new(at.x - pose.at.x, at.z - pose.at.z);
        let cos = if flat.length_squared() < 1e-8 || pose.facing == Vec2::ZERO {
            1.0
        } else {
            pose.facing.dot(flat.normalize())
        };
        if target.min_cos.is_some_and(|min| cos < min) {
            return Err(Reason::Facing);
        }
        let mut aimed = false;
        if let (Some(aim), Some((eye, forward))) = (&target.aim, pose.view) {
            let at = aimed_at((state, self.sight.as_ref()), target.slot, aim, eye, forward);
            distance = at.ok_or(Reason::NotAimed)?;
            aimed = true;
        }
        Ok(Candidate {
            target: t as u16,
            priority: target.priority,
            aimed,
            distance,
            cos,
        })
    }

    /// Whether nothing is in the way to a target that union member `u` aims at.
    fn seen(&mut self, state: &RuntimeState, u: usize, c: &Candidate) -> Result<(), Reason> {
        let target = &self.targets[usize::from(c.target)];
        let through = target.aim.as_ref().is_none_or(|aim| aim.through);
        let (Some(sight), Some((eye, forward))) = (&mut self.sight, self.poses[u].view) else {
            return Ok(());
        };
        if through || !c.aimed || c.distance <= FLUSH {
            return Ok(());
        }
        let way = forward * (c.distance - FLUSH);
        let ends = [self.union[u] as usize, target.slot];
        match sight.blocker(state, (eye, way), ends) {
            Some(by) => Err(Reason::Hidden(by)),
            None => Ok(()),
        }
    }

    /// Recomputes every interactor's focus (Σ targets × filter candidates tests).
    fn refocus(&mut self, state: &RuntimeState) {
        self.look(state);
        self.best.fill(None);
        for t in 0..self.targets.len() {
            if self.ready(state, t).is_err() {
                continue;
            }
            let filter = self.targets[t].filter;
            let at = pivot(state, self.targets[t].slot);
            for k in 0..self.filters[filter].slots.len() {
                let s = self.filters[filter].slots[k] as usize;
                if s == self.targets[t].slot {
                    continue;
                }
                let u = self.union_index[s] as usize;
                let pose = &self.poses[u];
                let focused = self.focus[u] == Some(t as u16);
                // Nearly every pair ends here; `check` for all of them took three times as long.
                if !pose.usable || (at - pose.at).length() > self.reach(t, focused) {
                    continue;
                }
                let pose = *pose;
                if let Ok(c) = self.check(state, t, pose, at, focused) {
                    if self.best[u].is_none_or(|b| c.beats(&b)) && self.seen(state, u, &c).is_ok() {
                        self.best[u] = Some(c);
                    }
                }
            }
        }
        for (f, b) in self.focus.iter_mut().zip(&self.best) {
            *f = b.map(|c| c.target);
        }
    }

    /// Shows the local interactor's focus through the gameplay `prompt` binding.
    fn publish(&mut self, state: &mut RuntimeState) {
        self.local_cached = self.local(state);
        let focus = self.local_cached.and_then(|u| self.focus[u]);
        let Some(g) = state.gameplay.as_mut() else {
            return;
        };
        if self.published == focus && (focus.is_some() == g.prompt.is_some()) {
            return;
        }
        self.published = focus;
        g.prompt = self.prompt();
    }

    fn prompt(&self) -> Option<Prompt> {
        self.published.map(|t| {
            let target = &self.targets[t as usize];
            Prompt {
                key: target
                    .action
                    .map_or_else(|| Arc::from(""), |a| self.actions[a].key.clone()),
                text: target.prompt.clone(),
            }
        })
    }

    /// Uses target `t` on behalf of union member `u`: event first, then counters, cooldown
    /// and the use record. The gameplay command is transactional, so a failed event leaves
    /// the target unused (a retry can succeed) and nothing is reported as used.
    fn apply(&mut self, state: &mut RuntimeState, u: usize, t: usize, by_key: bool) -> Result<()> {
        let tick = state.tick;
        if let Some(event) = self.targets[t].event {
            let info = &self.events[event];
            let mut fields = BTreeMap::new();
            if info.interactor_field {
                fields.insert("interactor".to_owned(), Scalar::Text(self.names[u].clone()));
            }
            if info.target_field {
                fields.insert(
                    "target".to_owned(),
                    Scalar::Text(self.target_ids[t].clone()),
                );
            }
            let result = match state.gameplay.as_mut() {
                Some(g) => g.command(
                    &RuntimeCommand::Emit {
                        event: info.name.clone(),
                        fields,
                    },
                    tick,
                ),
                None => Err(anyhow::anyhow!("behavior.execute is not running")),
            };
            if let Err(e) = result {
                return Err(axiom_core::Diagnostic::error(
                    "interact_event",
                    "/args/target",
                    format!(
                        "{} using {}: emit {} failed: {e:#}",
                        self.names[u], self.target_ids[t], info.name
                    ),
                ));
            }
            state.sync_scenes();
        }
        let target = &mut self.targets[t];
        target.uses = target.uses.saturating_add(1);
        target.ready_at = tick.saturating_add(target.cooldown_ticks);
        self.used += 1;
        if self.recent.len() == RECENT {
            self.recent.pop_front();
        }
        self.recent.push_back(Use {
            tick,
            interactor: self.union[u],
            target: t as u16,
            by_key,
        });
        Ok(())
    }

    fn target_index(&self, id: &str) -> Option<usize> {
        self.target_ids.iter().position(|x| x == id)
    }

    fn interactor_index(&self, id: &str) -> Option<usize> {
        self.names.iter().position(|x| x == id)
    }

    /// `interact.use`: the interactor (default: local) uses `target` if it is eligible now,
    /// or its current focus.
    fn use_command(&mut self, state: &mut RuntimeState, args: &Value) -> Result<Value> {
        let not_found =
            |path: &str, message: String| axiom_core::Diagnostic::error("not_found", path, message);
        let unavailable =
            |message: String| axiom_core::Diagnostic::error("not_interactable", "/args", message);
        if let Some(reason) = &self.halted {
            return Err(unavailable(format!("interact.focus halted: {reason}")));
        }
        // An interactor or target despawned (or its slot reused) since the last step is
        // rescanned before anything cached about it is used.
        if self.slots.pending(state) {
            self.scan(state, false);
            if let Some(reason) = self.halted.clone() {
                self.focus.fill(None);
                self.publish(state);
                return Err(unavailable(format!("interact.focus halted: {reason}")));
            }
        }
        let u = match args.get("interactor").and_then(Value::as_str) {
            Some(id) => self.interactor_index(id).ok_or_else(|| {
                not_found(
                    "/args/interactor",
                    format!("{id} matches no interact.target interactor filter"),
                )
            })?,
            None => self.local(state).ok_or_else(|| {
                unavailable("no enabled, living interactor (pass args.interactor)".into())
            })?,
        };
        let slot = self.union[u] as usize;
        if !(state.compiled.enabled[slot] && alive(state, slot)) {
            return Err(unavailable(format!(
                "{}: {}",
                self.names[u],
                Reason::InteractorUnavailable.text(state, 0.0)
            )));
        }
        let t = match args.get("target").and_then(Value::as_str) {
            Some(id) => {
                let t = self.target_index(id).ok_or_else(|| {
                    not_found("/args/target", format!("{id} is not an interact.target"))
                })?;
                let filter = &self.filters[self.targets[t].filter];
                if filter.slots.binary_search(&(slot as u32)).is_err()
                    || self.targets[t].slot == slot
                {
                    return Err(unavailable(format!(
                        "{} cannot use {id}: {}",
                        self.names[u],
                        Reason::Filter.text(state, 0.0)
                    )));
                }
                self.look(state);
                let at = pivot(state, self.targets[t].slot);
                let focused = self.focus[u] == Some(t as u16);
                let found = self.check(state, t, self.poses[u], at, focused);
                if let Err(reason) = found.and_then(|c| self.seen(state, u, &c)) {
                    return Err(unavailable(format!(
                        "{} cannot use {id}: {}",
                        self.names[u],
                        reason.text(state, self.targets[t].range)
                    )));
                }
                t
            }
            None => {
                let t = self.focus[u].ok_or_else(|| {
                    unavailable(format!("{} has no target in range", self.names[u]))
                })? as usize;
                // Focus is from the last step; the target may have been used, disabled or
                // deactivated since (range / facing stay as the prompt showed them).
                if let Err(reason) = self.ready(state, t) {
                    return Err(unavailable(reason.text(state, 0.0)));
                }
                t
            }
        };
        self.apply(state, u, t, false)?;
        Ok(json!({
            "interactor":self.names[u],
            "target":self.target_ids[t],
            "event":self.targets[t].event.map(|e| self.events[e].name.as_str()),
            "uses":self.targets[t].uses
        }))
    }

    fn inspect(&mut self, state: &RuntimeState, id: &str) -> Result<Value> {
        if let Some(t) = self.target_index(id) {
            let target = &self.targets[t];
            let focused_by: Vec<&str> = self
                .focus
                .iter()
                .enumerate()
                .filter(|(_, f)| **f == Some(t as u16))
                .map(|(u, _)| self.names[u].as_str())
                .collect();
            return Ok(json!({
                "id":id,"kind":"target","enabled":target.enabled,
                "active":state.compiled.enabled[target.slot],
                "range":target.range,"exit_margin":target.margin,"priority":target.priority,
                "prompt":&*target.prompt,
                "action":target.action.map(|a| self.actions[a].name.as_str()),
                "key":target.action.map(|a| &*self.actions[a].key),
                "event":target.event.map(|e| self.events[e].name.as_str()),
                "once":target.once,"uses":target.uses,
                "cooldown_ticks_left":target.ready_at.saturating_sub(state.tick),
                "focused_by":focused_by,
                "candidates":self.filters[target.filter].slots.len()
            }));
        }
        let u = self.interactor_index(id).ok_or_else(|| {
            axiom_core::Diagnostic::error(
                "not_found",
                "/args/id",
                format!("{id} is neither an interact.target nor an interactor"),
            )
        })?;
        let slot = self.union[u] as usize;
        let usable = state.compiled.enabled[slot] && alive(state, slot);
        self.look(state);
        // Of one that cannot interact now, what it could reach.
        let pose = if usable {
            self.poses[u]
        } else {
            Self::pose(state, slot)
        };
        let listed: Vec<usize> = (0..self.targets.len())
            .filter(|&t| {
                self.targets[t].slot != slot
                    && self.filters[self.targets[t].filter]
                        .slots
                        .binary_search(&(slot as u32))
                        .is_ok()
            })
            .take(OBSERVED)
            .collect();
        let targets: Vec<Value> = listed
            .into_iter()
            .map(|t| {
                let at = pivot(state, self.targets[t].slot);
                let focused = self.focus[u] == Some(t as u16);
                let distance = (at - pose.at).length();
                let found = self.check(state, t, pose, at, focused);
                match found.and_then(|c| self.seen(state, u, &c)) {
                    Ok(_) if usable => {
                        json!({"id":self.target_ids[t],"eligible":true,"distance":distance})
                    }
                    Ok(_) => {
                        json!({"id":self.target_ids[t],"eligible":false,"distance":distance,"reason":Reason::InteractorUnavailable.text(state, 0.0)})
                    }
                    Err(r) => {
                        json!({"id":self.target_ids[t],"eligible":false,"distance":distance,"reason":r.text(state, self.targets[t].range)})
                    }
                }
            })
            .collect();
        Ok(json!({
            "id":id,"kind":"interactor","usable":usable,
            "local":self.local(state) == Some(u),
            "focus":self.focus[u].map(|t| self.target_ids[t as usize].as_str()),
            "targets":targets
        }))
    }

    fn summary(&self) -> Value {
        let focus: serde_json::Map<String, Value> = self
            .focus
            .iter()
            .enumerate()
            .filter_map(|(u, f)| {
                Some((
                    self.names[u].clone(),
                    json!(self.target_ids[(*f)? as usize]),
                ))
            })
            .take(OBSERVED)
            .collect();
        let name = |slot: u32| {
            self.union
                .binary_search(&slot)
                .map_or("?", |i| self.names[i].as_str())
        };
        let recent: Vec<Value> = self
            .recent
            .iter()
            .map(|r| {
                json!([
                    r.tick,
                    name(r.interactor),
                    self.target_ids[r.target as usize],
                    if r.by_key { "key" } else { "call" }
                ])
            })
            .collect();
        json!({
            "targets":self.targets.len(),
            "interactors":self.union.len(),
            "local":self.local_cached.map(|u| self.names[u].as_str()),
            "focus":focus,
            "recent":recent,
            "used":self.used,
            "pairs":self.pairs,
            "halted":self.halted,
            "fault":self.fault,
        })
    }

    /// Editor / Play overlay helper: (interactor pivot, focused target pivot) per focus.
    pub fn focus_lines(&self, state: &RuntimeState) -> Vec<(Vec3, Vec3)> {
        self.focus
            .iter()
            .enumerate()
            .filter_map(|(u, f)| {
                let t = (*f)? as usize;
                Some((
                    pivot(state, self.union[u] as usize),
                    pivot(state, self.targets[t].slot),
                ))
            })
            .collect()
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct SavedInteract {
    targets: Vec<(u32, u64)>,
    focus: Vec<Option<u16>>,
    held: Vec<bool>,
    published: Option<u16>,
    local_cached: Option<usize>,
    lost: bool,
    recent: VecDeque<Use>,
    used: u64,
    halted: Option<String>,
    fault: Option<String>,
}

impl RuntimeSystem for InteractSystem {
    fn checkpoint_supported(&self) -> bool {
        true
    }
    fn save_state(&self, state: &RuntimeState) -> Option<Result<Value>> {
        Some((|| {
            ensure!(!self.slots.pending(state), "interaction scan is pending");
            Ok(serde_json::to_value(SavedInteract {
                targets: self.targets.iter().map(|t| (t.uses, t.ready_at)).collect(),
                focus: self.focus.clone(),
                held: self.actions.iter().map(|a| a.held).collect(),
                published: self.published,
                local_cached: self.local_cached,
                lost: self.lost,
                recent: self.recent.clone(),
                used: self.used,
                halted: self.halted.clone(),
                fault: self.fault.clone(),
            })?)
        })())
    }
    fn load_state(&mut self, state: &mut RuntimeState, value: &Value) -> Result<()> {
        let saved: SavedInteract = serde_json::from_value(value.clone())?;
        let valid_target = |index| usize::from(index) < self.targets.len();
        ensure!(
            saved.targets.len() == self.targets.len()
                && saved.focus.len() == self.union.len()
                && saved.held.len() == self.actions.len()
                && saved.focus.iter().flatten().copied().all(valid_target)
                && saved.published.is_none_or(valid_target)
                && saved.local_cached.is_none_or(|i| i < self.union.len())
                && saved.recent.len() <= RECENT
                && saved.recent.iter().all(|r| {
                    r.tick <= state.tick
                        && valid_target(r.target)
                        && self.union.binary_search(&r.interactor).is_ok()
                }),
            "invalid checkpoint interaction state"
        );
        for (target, (uses, ready_at)) in self.targets.iter_mut().zip(saved.targets) {
            target.uses = uses;
            target.ready_at = ready_at;
        }
        for (action, held) in self.actions.iter_mut().zip(saved.held) {
            action.held = held;
        }
        self.focus = saved.focus;
        self.published = saved.published;
        self.local_cached = saved.local_cached;
        self.lost = saved.lost;
        self.recent = saved.recent;
        self.used = saved.used;
        self.halted = saved.halted;
        self.fault = saved.fault;
        if let Some(g) = &mut state.gameplay {
            g.prompt = self.prompt();
        }
        Ok(())
    }
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn step(&mut self, state: &mut RuntimeState, input: &ActionMap) {
        if self.halted.is_some() {
            return;
        }
        if self.slots.pending(state) {
            self.scan(state, false);
            if self.halted.is_some() {
                // Nothing is focused any more: do not leave a prompt that cannot be used.
                self.focus.fill(None);
                self.publish(state);
                return;
            }
        }
        // Routed away by input contexts this step: buttons count as held, so a key still
        // down when input comes back is not a new press.
        if std::mem::take(&mut self.lost) {
            for a in &mut self.actions {
                a.held = true;
            }
            self.refocus(state);
            self.publish(state);
            return;
        }
        // Input first: a fresh press uses the focus the prompt showed after the last step.
        let local = self.local(state);
        for a in 0..self.actions.len() {
            let pressed = input.pressed(&self.actions[a].name);
            let edge = pressed && !self.actions[a].held;
            self.actions[a].held = pressed;
            if !edge {
                continue;
            }
            let Some(u) = local else { continue };
            let Some(t) = self.focus[u].map(usize::from) else {
                continue;
            };
            if self.targets[t].action == Some(a) && self.ready(state, t).is_ok() {
                // Keep running; surface the first failure through observe.
                if let Err(e) = self.apply(state, u, t, true) {
                    self.fault.get_or_insert_with(|| format!("{e:#}"));
                }
            }
        }
        self.refocus(state);
        self.publish(state);
    }
    fn input_lost(&mut self) {
        // Called right before a step with empty input; that step keeps the buttons held.
        self.lost = true;
    }
    fn transfer(
        &mut self,
        old: &dyn RuntimeSystem,
        _previous: &RuntimeState,
        next: &mut RuntimeState,
    ) -> Result<()> {
        // Hot reload keeps uses / cooldowns per target entity ID, focus per interactor ID and
        // held buttons per action name (a held key does not fire again).
        let Some(old) = old.as_any().downcast_ref::<Self>() else {
            return Ok(());
        };
        for (t, id) in self.target_ids.iter().enumerate() {
            if let Some(o) = old.target_index(id) {
                self.targets[t].uses = old.targets[o].uses;
                self.targets[t].ready_at = old.targets[o].ready_at;
            }
        }
        for (u, id) in self.names.iter().enumerate() {
            let Some(o) = old.interactor_index(id) else {
                continue;
            };
            self.focus[u] = old.focus[o]
                .and_then(|t| self.target_index(&old.target_ids[t as usize]))
                .map(|t| t as u16);
        }
        for a in &mut self.actions {
            a.held = old.actions.iter().any(|o| o.name == a.name && o.held);
        }
        for r in &old.recent {
            let interactor = old
                .union
                .binary_search(&r.interactor)
                .ok()
                .and_then(|i| self.interactor_index(&old.names[i]));
            let target = self.target_index(&old.target_ids[r.target as usize]);
            if let (Some(u), Some(t)) = (interactor, target) {
                self.recent.push_back(Use {
                    interactor: self.union[u],
                    target: t as u16,
                    ..*r
                });
            }
        }
        self.used = old.used;
        self.fault = old.fault.clone();
        // The edit may have changed range, filters or enabled: re-validate the carried focus
        // (hysteresis keeps it while still in reach) before showing it.
        self.refocus(next);
        self.publish(next);
        Ok(())
    }
    fn command(
        &mut self,
        state: &mut RuntimeState,
        capability: &str,
        action: &str,
        args: &Value,
    ) -> Option<Result<Value>> {
        if capability != "interact" {
            return None;
        }
        Some(match action {
            "summary" => Ok(self.summary()),
            "use" => self.use_command(state, args),
            "inspect" => args
                .get("id")
                .and_then(Value::as_str)
                .context("interact.inspect needs {\"id\":\"target or interactor entity\"}")
                .and_then(|id| self.inspect(state, id)),
            other => Err(anyhow::anyhow!("unknown interact action {other}")),
        })
    }
    fn metrics(&self) -> BTreeMap<String, Value> {
        BTreeMap::from([("interact".into(), self.summary())])
    }
}

pub fn register(r: &mut RuntimeRegistry) {
    r.authoring.action(
        "interact.use",
        "interact",
        json!({"interactor":"optional entity ID (default: the local interactor)","target":"optional interact.target entity ID (default: the interactor's focus); must be eligible now (range, view_angle, enabled, cooldown, once)"}),
        |v| {
            let object = v.as_object().context("interact.use arguments must be an object")?;
            for (k, value) in object {
                ensure!(
                    k == "interactor" || k == "target",
                    "interact.use takes interactor and target, not {k}"
                );
                ensure!(value.is_string(), "{k} must be an entity ID string");
            }
            Ok(())
        },
    );
    r.authoring.action(
        "interact.inspect",
        "interact",
        json!({"id":"interact.target entity ID (state, uses, cooldown, who focuses it) or interactor ID (focus and every target with eligibility and reason)"}),
        |v| {
            ensure!(
                v.get("id").and_then(Value::as_str).is_some(),
                "interact.inspect needs id"
            );
            Ok(())
        },
    );
    r.authoring
        .action("interact.summary", "interact", json!({}), |_| Ok(()));
    r.factories.insert("interact.focus".into(), |state| {
        Ok(Box::new(InteractSystem::new(state)?))
    });
}
