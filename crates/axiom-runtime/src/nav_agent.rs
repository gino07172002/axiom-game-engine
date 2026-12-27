//! `nav.steer`: runtime side of `nav.agent` (see `axiom_core::navigation`).
//!
//! The clearance grid is built once per runtime build from the static obstacles and shared
//! through a process-wide cache keyed by the exact grid inputs, so revisions that do not move
//! obstacles reuse it. Path requests wait in a FIFO queue; each fixed step spends at most
//! `nav.grid.expansions_per_step` units of work (A* node expansions plus line-of-sight cells)
//! on them, resuming an unfinished search on the next step, so a long query never spikes one
//! frame. Found cell paths are straightened into at most `MAX_WAYPOINTS` waypoints.
//!
//! Steering: accelerate toward the next waypoint, brake to stop at the goal, keep apart from
//! other agents (simple pairwise separation through a bucket grid), then push the body out of
//! obstacle rectangles exactly (`axiom_core::blocker::push_out`). Agents that make no
//! progress re-plan a few times, then fail with `stuck`. A steady step does not allocate.
//!
//! With `nav.walkable_surfaces` agents walk on several floors and stand on them; ramps and
//! `nav.link`s lead from one to another (`axiom_core::nav_floors`). An agent is on a link while
//! the waypoint it heads for belongs to one: it then walks straight from point to point, up and
//! down too, and nothing pushes it. `nav.open` closes and opens links.
use crate::trigger::world_matrix;
use crate::world::*;
use anyhow::{bail, ensure, Context, Result};
use axiom_core::{
    blocker::{push_out, Rect2},
    gameplay::{RuntimeCommand, Scalar},
    grid_search::{GridSearch, Neighbourhood, Progress},
    nav_floors::{links_from, route, LinkEnd, RouteScratch, Walker, Waypoint, MAX_LINK_POINTS},
    navigation::*,
};
use glam::{Quat, Vec2, Vec3};
use serde_json::{json, Value};
use std::{
    any::Any,
    collections::{BTreeMap, VecDeque},
    f32::consts::{PI, TAU},
    sync::{Arc, Mutex},
};

/// Agents listed with state and position in `observe` (counts are always complete).
const OBSERVED: usize = 32;
const OBSERVED_FAILURES: usize = 16;
/// An agent that is that far (meters) from where it was left has been moved by something else.
const MOVED: f32 = 0.25;
/// How fast (m/s) feet follow small steps between floors of one level.
const STEP_RATE: f32 = 3.0;
/// How high above a ramp the pivot of an entity on it may be.
const PIVOT: f32 = 1.2;
/// How high above a ramp the feet of an agent put onto it may be.
const PUT: f32 = 0.5;
/// Ticks of no progress before a re-plan, and re-plans before failing with `stuck`.
const STUCK_TICKS: u16 = 60;
const MAX_REPATHS: u8 = 3;
/// Line-of-sight work a path may always spend on straightening, even when the step's budget
/// is spent (bounds the overshoot of one step).
const MIN_STRAIGHTEN_WORK: usize = 1024;
/// Separation bucket grid side (buckets grow to keep at most this many per side).
const MAX_BUCKET_SIDE: u32 = 128;
/// Total node budget of an editor path preview, and the work (A* expansions, then
/// line-of-sight cells) one editor frame may spend on it; a longer search resumes on the
/// next frame (the viewport requests a repaint while `preview_pending`).
const PREVIEW_EXPANSIONS: usize = 65_536;
const PREVIEW_FRAME_WORK: usize = 4_096;
const GRID_CACHE_ENTRIES: usize = 8;

static GRID_CACHE: Mutex<BTreeMap<Vec<u32>, Arc<NavGrid>>> = Mutex::new(BTreeMap::new());

/// The grid for `plan`, built or taken from the cache; `true` when cached.
fn cached_grid(plan: &NavPlan, key: &[u32]) -> (Arc<NavGrid>, bool) {
    if let Some(grid) = GRID_CACHE.lock().ok().and_then(|c| c.get(key).cloned()) {
        return (grid, true);
    }
    let grid = Arc::new(NavGrid::build(plan));
    if let Ok(mut cache) = GRID_CACHE.lock() {
        if cache.len() >= GRID_CACHE_ENTRIES {
            cache.retain(|_, g| Arc::strong_count(g) > 1);
        }
        if cache.len() < GRID_CACHE_ENTRIES {
            cache.insert(key.to_vec(), grid.clone());
        }
    }
    (grid, false)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    Idle,
    /// Waiting for a path (queued or being searched); may still walk an older path.
    Pending,
    Moving,
    Arrived,
    Failed,
}

impl State {
    fn name(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Pending => "pending",
            Self::Moving => "moving",
            Self::Arrived => "arrived",
            Self::Failed => "failed",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
enum Goal {
    /// Its height only tells the floor.
    Point(Vec3),
    /// Target entity slot and ID (re-resolved by ID on hot reload).
    Entity(usize, String),
}

struct Agent {
    slot: usize,
    speed: f32,
    acceleration: f32,
    /// Radians per fixed step (0 = face the walking direction at once).
    turn: f32,
    radius: f32,
    arrive: f32,
    threshold: u16,
    avoidance: bool,
    follow_target: bool,
    enabled: bool,
    on_arrive: Option<usize>,
    on_fail: Option<usize>,
    authored_target: Option<NavTarget>,
    goal: Option<Goal>,
    state: State,
    reason: &'static str,
    /// Those of a link stay when the way is given up on it, so that the agent knows where it is.
    waypoints: Vec<Waypoint>,
    next: usize,
    /// The layer of the floor it is on, or comes from when on a link.
    layer: u32,
    /// Height of the pivot above the ground.
    lift: f32,
    /// Speed along a link.
    pace: f32,
    /// World position it was left at.
    left: Vec3,
    /// Of `NavSystem::ends`.
    ends: usize,
    /// Goal position the current path was planned for (entity targets re-plan when it moves).
    planned_for: Vec3,
    velocity: Vec2,
    yaw: Option<f32>,
    queued: bool,
    /// The goal was inside an obstacle and moved to the nearest walkable cell: arrival is
    /// judged against that point, not the target itself.
    goal_snapped: bool,
    stuck: u16,
    repaths: u8,
}

struct Active {
    agent: usize,
    /// Where the way starts, and its cell.
    start: (Vec2, usize),
    goal: Vec2,
    /// The start was inside an obstacle's clearance: walk to this cell center first.
    snapped_start: Option<Waypoint>,
    goal_snapped: bool,
    /// The link the agent was on; the way starts where that ends.
    on: Option<(u16, bool)>,
}

impl Agent {
    /// The link it is on.
    fn link(&self) -> Option<(u16, bool)> {
        self.waypoints.get(self.next).and_then(|w| w.link)
    }

    /// Forgets the way, except what is left of the link it is on.
    fn drop_way(&mut self) {
        let on = self.link();
        let rest = self.waypoints.iter().skip(self.next);
        let rest = rest.take_while(|w| on.is_some() && w.link == on).count();
        self.waypoints.truncate(self.next + rest);
        self.waypoints.drain(..self.next.min(self.waypoints.len()));
        self.next = 0;
    }
}

struct EventInfo {
    name: String,
    agent_field: bool,
    target_field: bool,
    reason_field: bool,
}

/// Bucket grid over the navigation area (separation and obstacle lookup).
struct Buckets {
    origin: Vec2,
    size: f32,
    side: [u32; 2],
    /// Static obstacle rectangles near each bucket: `rect_items[rect_start[b]..rect_start[b+1]]`.
    rect_start: Vec<u32>,
    rect_items: Vec<u32>,
    /// Agents per bucket this step (counting sort into reused arrays).
    agent_start: Vec<u32>,
    agent_cursor: Vec<u32>,
    agent_items: Vec<u32>,
}

impl Buckets {
    fn new(spec: &GridSpec, rects: &[Rect2], max_radius: f32, agents: usize) -> Self {
        let extent = Vec2::new(spec.width as f32, spec.height as f32) * spec.cell;
        let mut size = (2.0 * max_radius + 0.25).max(1.0);
        size = size.max(extent.max_element() / MAX_BUCKET_SIDE as f32);
        let side = [
            ((extent.x / size).ceil() as u32).clamp(1, MAX_BUCKET_SIDE),
            ((extent.y / size).ceil() as u32).clamp(1, MAX_BUCKET_SIDE),
        ];
        let mut b = Self {
            origin: Vec2::from(spec.origin),
            size,
            side,
            rect_start: vec![],
            rect_items: vec![],
            agent_start: vec![0; (side[0] * side[1]) as usize + 1],
            agent_cursor: vec![0; (side[0] * side[1]) as usize],
            agent_items: vec![0; agents],
        };
        let mut lists: Vec<Vec<u32>> = vec![vec![]; (side[0] * side[1]) as usize];
        for (k, (min, max)) in rects.iter().enumerate() {
            let lo = b.coords(Vec2::from(*min) - max_radius);
            let hi = b.coords(Vec2::from(*max) + max_radius);
            for z in lo[1]..=hi[1] {
                for x in lo[0]..=hi[0] {
                    lists[(z * side[0] + x) as usize].push(k as u32);
                }
            }
        }
        b.rect_start.push(0);
        for list in &lists {
            b.rect_items.extend_from_slice(list);
            b.rect_start.push(b.rect_items.len() as u32);
        }
        b
    }

    fn coords(&self, p: Vec2) -> [u32; 2] {
        let c = ((p - self.origin) / self.size).floor();
        [
            (c.x.max(0.0) as u32).min(self.side[0] - 1),
            (c.y.max(0.0) as u32).min(self.side[1] - 1),
        ]
    }

    fn bucket(&self, p: Vec2) -> usize {
        let [x, z] = self.coords(p);
        (z * self.side[0] + x) as usize
    }

    fn rects(&self, p: Vec2) -> &[u32] {
        let b = self.bucket(p);
        &self.rect_items[self.rect_start[b] as usize..self.rect_start[b + 1] as usize]
    }

    /// Sorts agent indices into buckets by position (no allocation).
    fn sort_agents(&mut self, positions: &[Vec2]) {
        self.agent_cursor.fill(0);
        for p in positions {
            let b = self.bucket(*p);
            self.agent_cursor[b] += 1;
        }
        let mut sum = 0;
        for (b, count) in self.agent_cursor.iter_mut().enumerate() {
            self.agent_start[b] = sum;
            sum += *count;
            *count = self.agent_start[b];
        }
        let n = self.agent_cursor.len();
        self.agent_start[n] = sum;
        for (i, p) in positions.iter().enumerate() {
            let b = self.bucket(*p);
            self.agent_items[self.agent_cursor[b] as usize] = i as u32;
            self.agent_cursor[b] += 1;
        }
    }
}

/// Agent slot, start and goal cells, threshold, the exact goal point (bits) and which links
/// were closed.
type PreviewKey = (usize, usize, usize, u16, [u32; 2], u64);

/// Editor path preview, cached by its inputs. The search is spread over editor frames:
/// each call spends at most `PREVIEW_FRAME_WORK` units and resumes the same search.
#[derive(Default)]
struct Preview {
    search: Option<GridSearch>,
    /// Inputs of the finished preview in `path`.
    key: Option<PreviewKey>,
    path: Option<Vec<Vec3>>,
    /// Inputs of the search in progress, and the expansions spent so far.
    running: Option<PreviewKey>,
    spent: usize,
    cells: Vec<u32>,
    scratch: RouteScratch,
}

/// A floor or link: whether it may be used now.
#[derive(Clone, Copy)]
struct Gate {
    slot: Option<usize>,
    /// Index of its scene; `Some(128)` for one that does not exist.
    scene: Option<u32>,
}

impl Gate {
    fn shut(self, state: &RuntimeState, scenes: u128) -> bool {
        self.slot.is_some_and(|s| !state.compiled.enabled[s])
            || (self.scene).is_some_and(|s| scenes.checked_shr(s).unwrap_or(0) & 1 == 0)
    }
}

pub struct NavSystem {
    grid: Option<Arc<NavGrid>>,
    key: Vec<u32>,
    rects: Vec<Rect2>,
    obstacles: usize,
    blockers: usize,
    grid_cached: bool,
    build_ms: f64,
    settings: NavSettings,
    search: GridSearch,
    raw: Vec<u32>,
    scratch: RouteScratch,
    route: Vec<Waypoint>,
    /// Where agents enter and leave the links, per clearance threshold.
    ends: Vec<(u16, Vec<LinkEnd>)>,
    floor_gates: Vec<Gate>,
    link_gates: Vec<Gate>,
    /// `nav.open`, by link.
    open: Vec<bool>,
    floor_closed: Vec<bool>,
    link_closed: Vec<bool>,
    /// Counts the changes of the two.
    closings: u64,
    /// The layer of each of `rects`.
    rect_layer: Vec<u8>,
    agents: Vec<Agent>,
    ids: Vec<String>,
    /// World XZ per agent this step.
    positions: Vec<Vec2>,
    buckets: Option<Buckets>,
    queue: VecDeque<usize>,
    active: Option<Active>,
    events: Vec<EventInfo>,
    /// (agent, arrived?) events of this step (capacity = event budget).
    fired: Vec<(usize, bool)>,
    used: usize,
    used_max: usize,
    deferred_steps: u64,
    searches: u64,
    emitted: u64,
    pointer_agent: Option<usize>,
    slots: crate::world::SlotTracker,
    halted: Option<String>,
    fault: Option<String>,
    preview: Mutex<Preview>,
}

/// Approaches `to` from `from` (radians) by at most `max`, the short way round.
fn approach(from: f32, to: f32, max: f32) -> f32 {
    let delta = (to - from + PI).rem_euclid(TAU) - PI;
    (from + delta.clamp(-max, max) + PI).rem_euclid(TAU) - PI
}

fn xz(v: Vec3) -> Vec2 {
    Vec2::new(v.x, v.z)
}

/// World position of entity `slot` (pivot).
fn world_position(state: &RuntimeState, slot: usize) -> Vec3 {
    let p = state.transforms[slot]
        .as_ref()
        .map_or(Vec3::ZERO, |t| Vec3::from_array(t.position));
    match state.compiled.parents[slot] {
        None => p,
        Some(parent) => world_matrix(state, parent).transform_point3(p),
    }
}

fn round(v: f32, scale: f64) -> f64 {
    (f64::from(v) * scale).round() / scale
}

impl NavSystem {
    pub fn new(state: &RuntimeState) -> Result<Self> {
        let started = std::time::Instant::now();
        let compiled = &state.compiled;
        let plan = plan(
            &compiled.source,
            &state.registry.movers,
            &compiled.entities,
            &compiled.parents,
        )?;
        let mut system = Self {
            grid: None,
            key: vec![],
            rects: vec![],
            obstacles: 0,
            blockers: 0,
            grid_cached: false,
            build_ms: 0.0,
            settings: NavSettings::default(),
            search: GridSearch::new(0, 0),
            raw: vec![],
            scratch: RouteScratch::default(),
            route: vec![],
            ends: vec![],
            floor_gates: vec![],
            link_gates: vec![],
            open: vec![],
            floor_closed: vec![],
            link_closed: vec![],
            closings: 0,
            rect_layer: vec![],
            agents: vec![],
            ids: vec![],
            positions: vec![],
            buckets: None,
            queue: VecDeque::new(),
            active: None,
            events: vec![],
            fired: Vec::with_capacity(MAX_NAV_EVENTS_PER_STEP),
            used: 0,
            used_max: 0,
            deferred_steps: 0,
            searches: 0,
            emitted: 0,
            pointer_agent: None,
            slots: crate::world::SlotTracker::new(state),
            halted: None,
            fault: None,
            preview: Mutex::new(Preview::default()),
        };
        let Some(plan) = plan else {
            return Ok(system);
        };
        let key = plan.key();
        let (grid, cached) = cached_grid(&plan, &key);
        let program = compiled.source.resources.get("behavior.program");
        let mut order = vec![0; compiled.len()];
        for (rank, &slot) in compiled.transform_order.iter().enumerate() {
            order[slot] = rank;
        }
        let mut slots: Vec<usize> = (0..compiled.len())
            .filter(|&i| compiled.entities[i].nav_agent.is_some())
            .collect();
        slots.sort_by_key(|&i| order[i]);
        ensure!(
            slots.len() <= MAX_NAV_AGENTS,
            "nav agent budget exceeded ({} > {MAX_NAV_AGENTS})",
            slots.len()
        );
        let mut event = |name: &str| -> Result<Option<usize>> {
            if name.is_empty() {
                return Ok(None);
            }
            if let Some(i) = system.events.iter().position(|v| v.name == name) {
                return Ok(Some(i));
            }
            let fields = program
                .and_then(|p| {
                    p.pointer(&format!(
                        "/events/{}/fields",
                        axiom_core::local::escape(name)
                    ))
                })
                .and_then(Value::as_object)
                .with_context(|| {
                    format!("nav agent emits {name}, which behavior.program does not declare")
                })?;
            system.events.push(EventInfo {
                name: name.to_owned(),
                agent_field: fields.contains_key("agent"),
                target_field: fields.contains_key("target"),
                reason_field: fields.contains_key("reason"),
            });
            Ok(Some(system.events.len() - 1))
        };
        let mut agents = vec![];
        let mut ids = vec![];
        for &slot in &slots {
            let e = &compiled.entities[slot];
            let def = e.nav_agent.as_ref().unwrap();
            def.validate()
                .with_context(|| format!("nav agent {}", e.id))?;
            ensure!(
                state.transforms[slot].is_some(),
                "nav agent {} needs core.transform",
                e.id
            );
            agents.push(Agent {
                slot,
                speed: def.speed,
                acceleration: def.acceleration,
                turn: def.turn_rate.to_radians() * FIXED_DT,
                radius: def.radius,
                arrive: def.arrive_distance,
                threshold: grid.threshold(def.radius),
                avoidance: def.avoidance,
                follow_target: def.follow_target,
                enabled: def.enabled,
                on_arrive: event(&def.on_arrive)?,
                on_fail: event(&def.on_fail)?,
                authored_target: def.target.clone(),
                goal: None,
                state: State::Idle,
                reason: "",
                waypoints: Vec::with_capacity(MAX_WAYPOINTS + MAX_LINK_POINTS + 4),
                next: 0,
                layer: 0,
                lift: 0.0,
                pace: 0.0,
                left: Vec3::ZERO,
                ends: 0,
                planned_for: Vec3::ZERO,
                velocity: Vec2::ZERO,
                yaw: None,
                queued: false,
                goal_snapped: false,
                stuck: 0,
                repaths: 0,
            });
            ids.push(e.id.clone());
        }
        if !system.events.is_empty() {
            ensure!(
                compiled
                    .source
                    .systems
                    .iter()
                    .any(|s| s == "behavior.execute"),
                "nav events need the behavior.execute system"
            );
        }
        system.agents = agents;
        system.ids = ids;
        system.prepare_storeys(state, &grid);
        for a in 0..system.agents.len() {
            if let Some(target) = system.agents[a].authored_target.clone() {
                let goal = system.resolve(state, &target)?;
                system.set_goal(a, goal);
            }
        }
        let max_radius = system
            .agents
            .iter()
            .map(|a| a.radius)
            .fold(0.0f32, f32::max);
        system.buckets = Some(Buckets::new(
            &grid.spec,
            &plan.rects,
            max_radius,
            system.agents.len(),
        ));
        system.search = GridSearch::layered(grid.spec.width, grid.spec.height, grid.spec.layers);
        system.route.reserve(MAX_WAYPOINTS + MAX_LINK_POINTS + 4);
        // Where the agents stand before the first step (inspect / observe at tick 0).
        system.positions = system
            .agents
            .iter()
            .map(|a| xz(world_position(state, a.slot)))
            .collect();
        system.queue.reserve(system.agents.len());
        system.pointer_agent = system
            .ids
            .iter()
            .position(|id| *id == plan.settings.pointer_agent);
        system.obstacles = plan.rects.len();
        system.blockers = plan.blockers;
        system.rects = plan.rects;
        system.settings = plan.settings;
        system.key = key;
        system.grid = Some(grid);
        system.grid_cached = cached;
        for a in 0..system.agents.len() {
            let slot = system.agents[a].slot;
            system.place(a, world_position(state, slot));
        }
        system.build_ms = started.elapsed().as_secs_f64() * 1000.0;
        Ok(system)
    }

    /// What agents need to know about floors and links, apart from the grid.
    fn prepare_storeys(&mut self, state: &RuntimeState, grid: &NavGrid) {
        let compiled = &state.compiled;
        let gate = |id: Option<&str>, scene: &Option<String>| Gate {
            slot: id.and_then(|id| compiled.indices.get(id).copied()),
            scene: scene.as_ref().map(|id| {
                let at = compiled.source.scenes.iter().position(|s| s.id == *id);
                at.map_or(128, |i| i as u32)
            }),
        };
        let storeys = &grid.storeys;
        self.floor_gates = storeys
            .floors
            .iter()
            .map(|f| gate(None, &f.scene))
            .collect();
        let links = storeys.links.iter();
        self.link_gates = links
            .map(|l| gate(l.ramp.is_none().then_some(l.id.as_str()), &l.scene))
            .collect();
        self.open = storeys.links.iter().map(|l| l.open).collect();
        let scenes = state.scene_mask();
        let shut = |g: &Gate| g.shut(state, scenes);
        self.floor_closed = self.floor_gates.iter().map(shut).collect();
        let links = self.link_gates.iter().zip(&self.open);
        self.link_closed = links.map(|(g, open)| !open || shut(g)).collect();
        self.rect_layer = storeys
            .floors
            .iter()
            .flat_map(|f| std::iter::repeat_n(f.layer as u8, f.obstacles.len()))
            .collect();
        for agent in &mut self.agents {
            let known = self.ends.iter().position(|(t, _)| *t == agent.threshold);
            agent.ends = known.unwrap_or_else(|| {
                let ends = grid.link_ends(agent.threshold);
                self.ends.push((agent.threshold, ends));
                self.ends.len() - 1
            });
            // How high the pivot is above the feet shows where it is authored.
            let (entities, parents) = (&compiled.entities, &compiled.parents);
            let p = authored_matrix(entities, parents, agent.slot).transform_point3(Vec3::ZERO);
            let ramp = storeys.ramp_at(p, PIVOT, &[]).map(|(.., y)| y);
            let floor = || storeys.floor_at(p, &[]).map(|f| storeys.floors[f].y);
            agent.lift = ramp.or_else(floor).map_or(0.0, |y| p.y - y);
        }
    }

    /// Finds out which floor or ramp an agent at `world` is on, and forgets its way.
    fn place(&mut self, a: usize, world: Vec3) {
        let grid = self.grid.clone().unwrap();
        let storeys = &grid.storeys;
        let agent = &mut self.agents[a];
        agent.left = world;
        agent.waypoints.clear();
        agent.next = 0;
        agent.pace = 0.0;
        if storeys.flat() {
            return;
        }
        let feet = world - Vec3::Y * agent.lift;
        if let Some(f) = storeys.floor_at(feet, &self.floor_closed) {
            agent.layer = storeys.floors[f].layer;
        }
        let Some((k, forward, _)) = storeys.ramp_at(feet, PUT, &self.floor_closed) else {
            return;
        };
        let ends = &self.ends[agent.ends].1;
        let end = ends
            .iter()
            .find(|e| e.link as usize == k && e.forward == forward);
        let Some(end) = end else { return };
        let link = Some((k as u16, forward));
        let points = storeys.links[k].rest_of_ramp(forward).iter().copied();
        let points = points.map(|at| Waypoint { at, link });
        if forward {
            agent.waypoints.extend(points);
        } else {
            agent.waypoints.extend(points.rev());
        }
        agent.waypoints.push(Waypoint {
            at: center_of(&grid, end.to as usize),
            link,
        });
        agent.layer = storeys.links[k].layers[usize::from(!forward)];
    }

    /// Notices agents that something else has moved: they go on from where they are now.
    fn notice_moves(&mut self, state: &RuntimeState) {
        for a in 0..self.agents.len() {
            let world = world_position(state, self.agents[a].slot);
            self.positions[a] = xz(world);
            let agent = &self.agents[a];
            if agent.left.distance_squared(world) <= MOVED * MOVED {
                continue;
            }
            let (link, layer) = (agent.link(), agent.layer);
            let grid = self.grid.as_ref().unwrap();
            if grid.storeys.flat() && link.is_none() {
                self.agents[a].left = world;
                continue;
            }
            let feet = world - Vec3::Y * agent.lift;
            let floor = grid.storeys.floor_at(feet, &self.floor_closed);
            let same = floor.is_none_or(|f| grid.storeys.floors[f].layer == layer);
            let ramp = grid.storeys.ramp_at(feet, PUT, &self.floor_closed);
            if link.is_none() && same && ramp.is_none() {
                self.agents[a].left = world;
                continue;
            }
            self.place(a, world);
            self.cancel_search(a);
            let agent = &self.agents[a];
            if agent.goal.is_some() && matches!(agent.state, State::Moving | State::Pending) {
                self.enqueue(a);
            }
        }
    }

    /// Closes and opens floors and links with their scenes, entities and `nav.open`. Who was to
    /// use one that is closed now looks for another way; who is on it walks to its end.
    fn notice_gates(&mut self, state: &RuntimeState) {
        if self.floor_gates.is_empty() && self.link_gates.is_empty() {
            return;
        }
        let scenes = state.scene_mask();
        let (mut changed, mut floors, mut links) = (false, false, false);
        for (g, closed) in self.floor_gates.iter().zip(&mut self.floor_closed) {
            let shut = g.shut(state, scenes);
            changed |= shut != *closed;
            floors |= shut && !*closed;
            *closed = shut;
        }
        let gates = self.link_gates.iter().zip(&self.open);
        for ((g, open), closed) in gates.zip(&mut self.link_closed) {
            let shut = !open || g.shut(state, scenes);
            changed |= shut != *closed;
            links |= shut && !*closed;
            *closed = shut;
        }
        self.closings += u64::from(changed);
        if !floors && !links {
            return;
        }
        for a in 0..self.agents.len() {
            let agent = &self.agents[a];
            let on = agent.link();
            let ahead = agent.waypoints.iter().skip(agent.next);
            let ahead = ahead.skip_while(|w| on.is_some() && w.link == on);
            let through = ahead
                .filter_map(|w| w.link)
                .any(|(k, _)| self.link_closed[k as usize]);
            let searching = self.active.as_ref().is_some_and(|x| x.agent == a);
            let moving = agent.state == State::Moving;
            if searching || (moving && (through || floors)) {
                self.cancel_search(a);
                if through || floors {
                    self.agents[a].drop_way();
                }
                self.enqueue(a);
            }
        }
    }

    /// How far `a` and `b` are from each other for somebody who walks: on other floors, very.
    fn apart(&self, a: Vec3, b: Vec3) -> f32 {
        let storeys = &self.grid.as_ref().unwrap().storeys;
        let layer = |p| {
            let f = storeys.floor_at(p, &self.floor_closed);
            f.map(|f| storeys.floors[f].layer)
        };
        if !storeys.flat() && (a.y - b.y).abs() > 0.3 && layer(a) != layer(b) {
            return f32::INFINITY;
        }
        xz(a).distance(xz(b))
    }

    /// The cell a way to `p` ends at, the point in it and whether that is not `p` itself; and
    /// the cells looked at.
    fn goal_end(
        &self,
        grid: &NavGrid,
        a: usize,
        p: Vec3,
    ) -> (Result<GoalEnd, &'static str>, usize) {
        let agent = &self.agents[a];
        let (spec, storeys) = (&grid.spec, &grid.storeys);
        let Some(cell) = spec.cell_of(xz(p)) else {
            return (Err("outside_grid"), 0);
        };
        let layer = if storeys.flat() {
            0
        } else {
            if let Some((k, forward, _)) = storeys.ramp_at(p, PIVOT, &self.floor_closed) {
                // Nobody stops on stairs: they wait at the nearer end.
                let mut ends = self.ends[agent.ends].1.iter();
                if let Some(e) = ends.find(|e| e.link as usize == k && e.forward == forward) {
                    let index = e.to as usize;
                    return (Ok((index, xz(center_of(grid, index)), true)), 0);
                }
            }
            match storeys.floor_at(p, &self.floor_closed) {
                Some(f) => storeys.floors[f].layer,
                None => return (Err("goal_blocked"), 0),
            }
        };
        let (to, work) = self.walker(grid, agent.threshold).nearest(layer, xz(p));
        let Some(to) = to else {
            return (Err("goal_blocked"), work);
        };
        let snapped = spec.cell_at(to) != cell;
        let point = if snapped {
            spec.center(spec.cell_at(to))
        } else {
            xz(p)
        };
        (Ok((to, point, snapped)), work)
    }

    fn walker<'a>(&'a self, grid: &'a NavGrid, threshold: u16) -> Walker<'a> {
        Walker {
            grid,
            threshold,
            closed: &self.floor_closed,
        }
    }

    /// The navigation grid (None when the world has no agents).
    pub fn grid(&self) -> Option<&NavGrid> {
        self.grid.as_deref()
    }

    /// Walkable-cell threshold of the agent on entity slot `slot` (editor overlays).
    pub fn threshold(&self, slot: usize) -> Option<u16> {
        self.agents
            .iter()
            .find(|a| a.slot == slot)
            .map(|a| a.threshold)
    }

    /// The layer of the grid that somebody at `p` walks on (editor overlays).
    pub fn layer_at(&self, p: Vec3) -> u32 {
        let storeys = self.grid.as_ref().map(|g| &g.storeys);
        let floor = storeys.and_then(|s| Some(s.floors[s.floor_at(p, &self.floor_closed)?].layer));
        floor.unwrap_or(0)
    }

    fn resolve(&self, state: &RuntimeState, target: &NavTarget) -> Result<Goal> {
        Ok(match target {
            NavTarget::Point(p) => Goal::Point(Vec3::from_array(*p)),
            NavTarget::Entity(id) => {
                let &slot = state.compiled.indices.get(id).ok_or_else(|| {
                    axiom_core::Diagnostic::error(
                        "not_found",
                        "/args/entity",
                        format!("target entity {id} does not exist"),
                    )
                })?;
                ensure!(
                    state.transforms[slot].is_some(),
                    "target entity {id} has no core.transform"
                );
                Goal::Entity(slot, id.clone())
            }
        })
    }

    fn goal_position(state: &RuntimeState, goal: &Goal) -> Vec3 {
        match goal {
            Goal::Point(p) => *p,
            Goal::Entity(slot, _) => world_position(state, *slot),
        }
    }

    /// Sets a new goal and queues a path request (cancelling one in progress for the agent).
    fn set_goal(&mut self, a: usize, goal: Goal) {
        if self.active.as_ref().is_some_and(|x| x.agent == a) {
            self.active = None;
        }
        let agent = &mut self.agents[a];
        agent.goal = Some(goal);
        agent.state = State::Pending;
        agent.reason = "";
        agent.drop_way();
        agent.stuck = 0;
        agent.repaths = 0;
        self.enqueue(a);
    }

    fn enqueue(&mut self, a: usize) {
        let agent = &mut self.agents[a];
        if agent.state != State::Moving || agent.waypoints.is_empty() {
            agent.state = State::Pending;
        }
        if !agent.queued && !self.active.as_ref().is_some_and(|x| x.agent == a) {
            agent.queued = true;
            self.queue.push_back(a);
        }
    }

    /// Drops the agent's running search (a queued request keeps its place in the FIFO).
    fn cancel_search(&mut self, a: usize) {
        if self.active.as_ref().is_some_and(|x| x.agent == a) {
            self.active = None;
        }
    }

    /// Drops the agent's queued or running path request (a stale result must not reopen an
    /// arrived, failed or stopped agent). The queue entry is removed too, so each agent has
    /// at most one FIFO entry and a later request queues at the back.
    fn cancel(&mut self, a: usize) {
        self.cancel_search(a);
        if std::mem::take(&mut self.agents[a].queued) {
            if let Some(i) = self.queue.iter().position(|&x| x == a) {
                self.queue.remove(i);
            }
        }
    }

    fn stop(&mut self, a: usize) {
        self.cancel(a);
        let agent = &mut self.agents[a];
        agent.goal = None;
        agent.state = State::Idle;
        agent.reason = "";
        agent.drop_way();
        agent.queued = false;
    }

    fn fail(&mut self, a: usize, reason: &'static str) {
        self.cancel(a);
        let agent = &mut self.agents[a];
        agent.state = State::Failed;
        agent.reason = reason;
        agent.drop_way();
        agent.queued = false;
        if agent.on_fail.is_some() {
            self.fire(a, false);
        }
    }

    fn fire(&mut self, a: usize, arrived: bool) {
        if self.fired.len() < MAX_NAV_EVENTS_PER_STEP {
            self.fired.push((a, arrived));
        } else {
            self.halted.get_or_insert_with(|| {
                format!("nav event budget exceeded (> {MAX_NAV_EVENTS_PER_STEP} on_arrive/on_fail events in one step)")
            });
        }
    }

    /// Starts the next queued request that needs a search; false when the queue is empty or
    /// the budget is spent (requests answered by a straight line finish here).
    fn begin_next(&mut self, budget: usize) -> bool {
        let grid = self.grid.clone().unwrap();
        loop {
            if self.used >= budget {
                return false;
            }
            let Some(a) = self.queue.pop_front() else {
                return false;
            };
            let agent = &mut self.agents[a];
            if !agent.queued {
                continue;
            }
            agent.queued = false;
            let Some(goal) = &agent.goal else { continue };
            let goal = match goal {
                Goal::Point(p) => *p,
                Goal::Entity(..) => agent.planned_for,
            };
            // On a link the way starts where that ends.
            let on = agent.link();
            let ahead = agent.waypoints.iter().skip(agent.next);
            let exit = ahead.take_while(|w| on.is_some() && w.link == on).last();
            let (start, layer) = match (exit, on) {
                (Some(exit), Some((k, forward))) => {
                    let layers = grid.storeys.links[k as usize].layers;
                    (xz(exit.at), layers[usize::from(forward)])
                }
                _ => (self.positions[a], agent.layer),
            };
            let threshold = agent.threshold;
            self.searches += 1;
            let spec = &grid.spec;
            let (Some(start_cell), Some(_)) = (spec.cell_of(start), spec.cell_of(xz(goal))) else {
                self.fail(a, "outside_grid");
                continue;
            };
            let (from, work) = self.walker(&grid, threshold).nearest(layer, start);
            self.used += work;
            let Some(from) = from else {
                self.fail(a, "start_blocked");
                continue;
            };
            let (end, work) = self.goal_end(&grid, a, goal);
            self.used += work;
            let (to, goal_point, goal_snapped) = match end {
                Ok(end) => end,
                Err(reason) => {
                    self.fail(a, reason);
                    continue;
                }
            };
            let snapped_start = (spec.cell_at(from) != start_cell).then(|| Waypoint {
                at: center_of(&grid, from),
                link: None,
            });
            let begin = snapped_start.map_or(start, |s| xz(s.at));
            self.agents[a].goal_snapped = goal_snapped;
            let (from_layer, to_layer) = (from / spec.plane(), to / spec.plane());
            if from_layer == to_layer {
                let walker = self.walker(&grid, threshold);
                let (clear, work) = walker.sees(layer, begin, goal_point);
                self.used += work;
                if clear {
                    let agent = &mut self.agents[a];
                    agent.drop_way();
                    agent.waypoints.extend(snapped_start);
                    agent.waypoints.push(Waypoint {
                        at: Vec3::new(goal_point.x, grid.height(to), goal_point.y),
                        link: None,
                    });
                    agent.state = State::Moving;
                    continue;
                }
            }
            self.search.begin_at(from, to, Neighbourhood::Eight);
            self.active = Some(Active {
                agent: a,
                start: (begin, from),
                goal: goal_point,
                snapped_start,
                goal_snapped,
                on,
            });
            return true;
        }
    }

    /// Spends this step's pathfinding budget on queued requests.
    fn service(&mut self) {
        let budget = self.settings.expansions_per_step as usize;
        while self.used < budget {
            if self.active.is_none() && !self.begin_next(budget) {
                break;
            }
            let Some(active) = &self.active else { continue };
            let a = active.agent;
            let grid = self.grid.clone().unwrap();
            let threshold = self.agents[a].threshold;
            let before = self.search.expanded();
            let ends = &self.ends[self.agents[a].ends].1;
            let walker = Walker {
                grid: &grid,
                threshold,
                closed: &self.floor_closed,
            };
            let links = |i: usize, go: &mut dyn FnMut(usize, u32)| {
                let open = |e: &&LinkEnd| !self.link_closed[e.link as usize];
                for e in links_from(ends, i).filter(open) {
                    go(e.to as usize, e.cost);
                }
            };
            let budget_left = budget.saturating_sub(self.used);
            let progress = (self.search).run_linked(budget_left, |i| walker.walkable(i), links);
            self.used += self.search.expanded() - before;
            match progress {
                Progress::Pending => break,
                Progress::Unreachable => {
                    self.active = None;
                    self.fail(a, "unreachable");
                }
                Progress::Found => {
                    let active = self.active.take().unwrap();
                    let (now, layer) = (self.agents[a].link(), self.agents[a].layer);
                    let begun = (active.start.1 / grid.spec.plane()) as u32;
                    if now != active.on && (now.is_some() || layer != begun) {
                        // Meanwhile it walked onto another link: the way starts after that.
                        self.enqueue(a);
                        continue;
                    }
                    self.search.path_indices(&mut self.raw);
                    let work = budget.saturating_sub(self.used).max(MIN_STRAIGHTEN_WORK);
                    self.route.clear();
                    let result = route(
                        &walker,
                        &|e: &LinkEnd| !self.link_closed[e.link as usize],
                        ends,
                        active.start,
                        &self.raw,
                        active.goal,
                        work,
                        &mut self.scratch,
                        &mut self.route,
                    );
                    // The line-of-sight work counts whether or not the path fits.
                    let (Ok(spent) | Err(spent)) = result;
                    self.used += spent;
                    let agent = &mut self.agents[a];
                    let room = active.snapped_start.is_none() || self.route.len() < MAX_WAYPOINTS;
                    match result {
                        Ok(_) if room => {
                            agent.drop_way();
                            agent.waypoints.extend(active.snapped_start);
                            agent.waypoints.extend_from_slice(&self.route);
                            agent.goal_snapped = active.goal_snapped;
                            agent.state = State::Moving;
                        }
                        _ => self.fail(a, "path_too_long"),
                    }
                }
            }
        }
        if self.active.is_some() || self.queue.iter().any(|&a| self.agents[a].queued) {
            self.deferred_steps += 1;
        }
    }

    /// Entity targets: re-plan when the target moved away from the planned goal; resume
    /// following after arrival when `follow_target` is set.
    fn track(&mut self, state: &RuntimeState) {
        let cell = self.grid.as_ref().map_or(0.25, |g| g.spec.cell);
        let repath = (4.0 * cell).max(1.0);
        for a in 0..self.agents.len() {
            let agent = &self.agents[a];
            let Some(goal) = &agent.goal else { continue };
            if !agent.enabled || !state.compiled.enabled[agent.slot] {
                continue;
            }
            let target = Self::goal_position(state, goal);
            let is_entity = matches!(goal, Goal::Entity(..));
            let (current, queued, follow, arrive, planned) = (
                agent.state,
                agent.queued,
                agent.follow_target,
                agent.arrive,
                agent.planned_for,
            );
            match current {
                State::Pending if queued => {
                    // Not started yet: plan for where the target is now.
                    self.agents[a].planned_for = target;
                }
                State::Moving if is_entity && self.apart(target, planned) > repath => {
                    // A search still running for the old position is restarted; a request
                    // already queued keeps its place and plans for the new position.
                    self.cancel_search(a);
                    self.agents[a].planned_for = target;
                    self.enqueue(a);
                }
                State::Arrived
                    if is_entity
                        && follow
                        && self.apart(target, self.feet(a)) > arrive + 0.5
                        // Where the target cannot be reached it stays until that moves.
                        && (!self.agents[a].goal_snapped || self.apart(target, planned) > 0.5) =>
                {
                    self.agents[a].planned_for = target;
                    self.agents[a].repaths = 0;
                    self.enqueue(a);
                }
                _ => {}
            }
        }
    }

    /// Where the feet of an agent are.
    fn feet(&self, a: usize) -> Vec3 {
        let (p, agent) = (self.positions[a], &self.agents[a]);
        Vec3::new(p.x, agent.left.y - agent.lift, p.y)
    }

    fn steer(&mut self, state: &mut RuntimeState) {
        let Some(grid) = self.grid.clone() else {
            return;
        };
        let flat = grid.storeys.flat();
        let searching = self.active.as_ref().map(|x| x.agent);
        let Some(buckets) = self.buckets.as_mut() else {
            return;
        };
        buckets.sort_agents(&self.positions);
        for a in 0..self.agents.len() {
            let slot = self.agents[a].slot;
            if !self.agents[a].enabled || !state.compiled.enabled[slot] {
                continue;
            }
            let here = self.positions[a];
            let goal_entity = match &self.agents[a].goal {
                Some(Goal::Entity(s, _)) => Some(xz(world_position(state, *s))),
                _ => None,
            };
            let agent = &mut self.agents[a];
            let mut desired = Vec2::ZERO;
            let walking = matches!(agent.state, State::Moving | State::Pending)
                && agent.next < agent.waypoints.len();
            if walking && agent.link().is_none() {
                // Pass reached corners (at most a couple per step).
                let corner = (agent.radius * 0.75).clamp(0.1, 0.6);
                while agent.next + 1 < agent.waypoints.len()
                    && agent.link().is_none()
                    && xz(agent.waypoints[agent.next].at).distance(here) <= corner
                {
                    agent.next += 1;
                }
                agent.pace = agent.velocity.length();
            }
            if agent.link().is_some() {
                let world = world_position(state, slot);
                if walking {
                    let next = climb(agent, &grid, world, flat);
                    self.positions[a] = xz(next);
                    let facing = self.turn(a);
                    self.write(state, a, next, facing);
                } else {
                    // Given up on the way: it stays where it is until it gets another.
                    agent.velocity = Vec2::ZERO;
                    agent.pace = 0.0;
                }
                continue;
            }
            let mut arrived = false;
            if walking {
                let last = agent.next + 1 == agent.waypoints.len();
                // The last leg to an entity heads for where it is now (the planned goal is
                // stale once it moves; a large move re-plans), unless the goal was snapped.
                let wp = match goal_entity {
                    Some(g) if last && !agent.goal_snapped => g,
                    _ => xz(agent.waypoints[agent.next].at),
                };
                let to = wp - here;
                let distance = to.length();
                let remaining = if last { distance } else { f32::INFINITY };
                // A new way may be needed because the goal is on another floor now.
                let asking = !flat && (agent.queued || searching == Some(a));
                if last && remaining <= agent.arrive && agent.state == State::Moving && !asking {
                    arrived = true;
                } else if distance > 1e-5 {
                    let mut speed = agent.speed;
                    if last {
                        let brake =
                            (2.0 * agent.acceleration * (remaining - agent.arrive * 0.5).max(0.0))
                                .sqrt();
                        speed = speed.min(brake);
                    }
                    desired = to / distance * speed;
                }
            }
            if arrived {
                agent.state = State::Arrived;
                agent.waypoints.clear();
                agent.next = 0;
                agent.repaths = 0;
                agent.stuck = 0;
                let event = agent.on_arrive.is_some();
                self.cancel(a);
                if event {
                    self.fire(a, true);
                }
            }
            let agent = &mut self.agents[a];
            let dv = desired - agent.velocity;
            agent.velocity += dv.clamp_length_max(agent.acceleration * FIXED_DT);
            if agent.velocity.length_squared() < 1e-8 && desired == Vec2::ZERO {
                agent.velocity = Vec2::ZERO;
            }
            let intended = agent.velocity * FIXED_DT;
            let mut next = here + intended;
            let (r, layer) = (agent.radius, agent.layer);
            if agent.avoidance {
                let buckets = self.buckets.as_ref().unwrap();
                let [bx, bz] = buckets.coords(next);
                for z in bz.saturating_sub(1)..=(bz + 1).min(buckets.side[1] - 1) {
                    for x in bx.saturating_sub(1)..=(bx + 1).min(buckets.side[0] - 1) {
                        let b = (z * buckets.side[0] + x) as usize;
                        let items = &buckets.agent_items
                            [buckets.agent_start[b] as usize..buckets.agent_start[b + 1] as usize];
                        for &o in items {
                            let o = o as usize;
                            let other = &self.agents[o];
                            if o == a
                                || !other.avoidance
                                || !other.enabled
                                || !state.compiled.enabled[other.slot]
                                || other.layer != layer
                                || other.link().is_some()
                            {
                                continue;
                            }
                            let d = next - self.positions[o];
                            let len = d.length();
                            let min = r + other.radius;
                            if len < min {
                                // Both agents yield half; a perfect overlap splits along X.
                                let dir = if len > 1e-4 { d / len } else { Vec2::X };
                                let push = (min - len) * 0.5;
                                next += dir * push;
                                // Head-on: also step to the walker's right (both do, so
                                // they pass instead of pushing each other back).
                                let heading = desired.normalize_or_zero();
                                if dir.dot(heading) < -0.5 {
                                    next += Vec2::new(-heading.y, heading.x) * push;
                                }
                            }
                        }
                    }
                }
            }
            let buckets = self.buckets.as_ref().unwrap();
            for &k in buckets.rects(next) {
                if !flat && u32::from(self.rect_layer[k as usize]) != layer {
                    continue;
                }
                let [x, z] = push_out(next.to_array(), r, &self.rects[k as usize]);
                next = Vec2::new(x, z);
            }
            if !flat {
                next = keep_on_floor(&grid, layer, here, next);
            }
            let agent = &mut self.agents[a];
            let moved = next - here;
            if agent.state == State::Moving && intended.length_squared() > 1e-10 {
                let progress = moved.dot(intended) / intended.length_squared();
                agent.stuck = if progress < 0.25 {
                    agent.stuck.saturating_add(1)
                } else {
                    agent.stuck.saturating_sub(1)
                };
            }
            let lift = agent.lift;
            let facing = self.turn(a);
            self.positions[a] = next;
            if moved.length_squared() > 0.0 || facing.is_some() {
                let mut y = world_position(state, slot).y;
                if !flat {
                    let spec = &grid.spec;
                    let cell = spec.cell_of(next).and_then(|c| spec.index(c));
                    let index = cell.map(|i| layer as usize * spec.plane() + i);
                    if let Some(f) = index.and_then(|i| grid.floor_of(i)) {
                        let step = STEP_RATE * FIXED_DT;
                        y += (grid.storeys.floors[f].y + lift - y).clamp(-step, step);
                    }
                }
                self.write(state, a, Vec3::new(next.x, y, next.y), facing);
            }
            if self.agents[a].stuck > STUCK_TICKS {
                self.agents[a].stuck = 0;
                if self.agents[a].repaths >= MAX_REPATHS {
                    self.fail(a, "stuck");
                } else {
                    self.agents[a].repaths += 1;
                    if let Some(Goal::Point(p)) = self.agents[a].goal {
                        self.agents[a].planned_for = p;
                    }
                    self.enqueue(a);
                }
            }
        }
    }

    /// Turns an agent toward where it walks; the new yaw, if it walks.
    fn turn(&mut self, a: usize) -> Option<f32> {
        let agent = &mut self.agents[a];
        (agent.velocity.length_squared() > 0.0025).then(|| {
            let target = agent.velocity.x.atan2(agent.velocity.y);
            let yaw = match agent.yaw {
                Some(yaw) if agent.turn > 0.0 => approach(yaw, target, agent.turn),
                _ => target,
            };
            agent.yaw = Some(yaw);
            yaw
        })
    }

    /// Puts an agent at `world`, turned to `facing`.
    fn write(&mut self, state: &mut RuntimeState, a: usize, world: Vec3, facing: Option<f32>) {
        let agent = &mut self.agents[a];
        let slot = agent.slot;
        agent.left = world;
        let rotation = facing.map(Quat::from_rotation_y);
        let (position, rotation) = match state.compiled.parents[slot] {
            None => (world, rotation),
            Some(parent) => {
                let m = world_matrix(state, parent);
                let (_, parent_rotation, _) = m.to_scale_rotation_translation();
                (
                    m.inverse().transform_point3(world),
                    rotation.map(|q| parent_rotation.inverse() * q),
                )
            }
        };
        if let Some(t) = &mut state.transforms[slot] {
            t.position = position.to_array();
            if let Some(q) = rotation {
                t.rotation = q.normalize().to_array();
            }
        }
    }

    fn emit(&mut self, state: &mut RuntimeState, a: usize, arrived: bool) {
        let agent = &self.agents[a];
        let Some(event) = (if arrived {
            agent.on_arrive
        } else {
            agent.on_fail
        }) else {
            return;
        };
        let info = &self.events[event];
        let mut fields = BTreeMap::new();
        if info.agent_field {
            fields.insert("agent".to_owned(), Scalar::Text(self.ids[a].clone()));
        }
        if info.target_field {
            let target = match &agent.goal {
                Some(Goal::Entity(_, id)) => id.clone(),
                Some(Goal::Point(p)) => format!("{},{}", round(p.x, 100.0), round(p.z, 100.0)),
                None => String::new(),
            };
            fields.insert("target".to_owned(), Scalar::Text(target));
        }
        if info.reason_field {
            let reason = if arrived { "arrived" } else { agent.reason };
            fields.insert("reason".to_owned(), Scalar::Text(reason.to_owned()));
        }
        let tick = state.tick;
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
        match result {
            Ok(()) => self.emitted += 1,
            Err(e) => {
                let name = &self.events[event].name;
                self.fault
                    .get_or_insert_with(|| format!("emit {name}: {e:#}"));
            }
        }
    }

    fn find(&self, args: &Value) -> Result<usize> {
        let id = args
            .get("id")
            .and_then(Value::as_str)
            .context("nav actions need {\"id\":\"agent entity\"}")?;
        self.ids.iter().position(|x| x == id).ok_or_else(|| {
            axiom_core::Diagnostic::error(
                "not_found",
                "/args/id",
                format!("{id} is not a nav agent"),
            )
        })
    }

    fn target_json(goal: &Option<Goal>) -> Value {
        match goal {
            None => Value::Null,
            Some(Goal::Point(p)) => json!({"point":[round(p.x, 1000.0), round(p.z, 1000.0)]}),
            Some(Goal::Entity(_, id)) => json!({ "entity": id }),
        }
    }

    fn agent_json(&self, a: usize) -> Value {
        let agent = &self.agents[a];
        let p = self.positions[a];
        let waypoints: Vec<Value> = agent.waypoints[agent.next.min(agent.waypoints.len())..]
            .iter()
            .take(OBSERVED)
            .map(|w| json!([round(w.at.x, 100.0), round(w.at.z, 100.0)]))
            .collect();
        let storeys = self.grid.as_ref().map(|g| &g.storeys);
        let link = agent.link().zip(storeys);
        let link = link.map(|((k, _), s)| s.links[k as usize].id.as_str());
        let floor = storeys.and_then(|s| {
            let f = s.floor_at(self.feet(a), &self.floor_closed);
            f.map(|f| s.floors[f].id.as_str())
        });
        json!({
            "id":self.ids[a],
            "state":agent.state.name(),
            "reason":(agent.state == State::Failed).then_some(agent.reason),
            "target":Self::target_json(&agent.goal),
            "position":[round(p.x, 1000.0), round(p.y, 1000.0)],
            "floor":floor,
            "link":link,
            "speed":round(agent.velocity.length(), 1000.0),
            "waypoints":waypoints,
            "remaining":agent.waypoints.len().saturating_sub(agent.next),
            "queued":agent.queued,
            "goal_snapped":agent.goal_snapped,
            "searching":self.active.as_ref().is_some_and(|x| x.agent == a),
            "repaths":agent.repaths,
            "radius":agent.radius,
            "enabled":agent.enabled,
        })
    }

    fn summary(&self) -> Value {
        let count = |s: State| self.agents.iter().filter(|a| a.state == s).count();
        let at: serde_json::Map<String, Value> = self
            .agents
            .iter()
            .zip(&self.ids)
            .zip(&self.positions)
            .take(OBSERVED)
            .map(|((a, id), p)| {
                (
                    id.clone(),
                    json!([a.state.name(), round(p.x, 100.0), round(p.y, 100.0)]),
                )
            })
            .collect();
        let failures: serde_json::Map<String, Value> = self
            .agents
            .iter()
            .zip(&self.ids)
            .filter(|(a, _)| a.state == State::Failed)
            .take(OBSERVED_FAILURES)
            .map(|(a, id)| (id.clone(), json!(a.reason)))
            .collect();
        let grid = self.grid.as_ref().map(|g| {
            let room = |k: usize| {
                let mut ends = self.ends.iter().flat_map(|(_, ends)| ends);
                ends.any(|e| e.link as usize == k)
            };
            let links = g.storeys.links.iter().zip(&self.link_closed).take(OBSERVED);
            let links: serde_json::Map<String, Value> = links
                .enumerate()
                .map(|(k, (l, closed))| {
                    let state = match closed {
                        true => "closed",
                        // Nobody finds a cell to stand on at one of its ends.
                        false if !room(k) => "no_room",
                        false => "open",
                    };
                    (l.id.clone(), json!(state))
                })
                .collect();
            json!({
                "layers":g.spec.layers,
                "floors":g.storeys.floors.len(),
                "links":links,
                "more_links":g.storeys.links.len().saturating_sub(OBSERVED),
                "ramps_without_floor":g.storeys.loose,
                "size":[g.spec.width, g.spec.height],
                "cell":g.spec.cell,
                "origin":[round(g.spec.origin[0], 1000.0), round(g.spec.origin[1], 1000.0)],
                "obstacles":self.obstacles,
                "blockers":self.blockers,
                "blocked_cells":g.blocked,
                "build_ms":(self.build_ms * 1000.0).round() / 1000.0,
                "cached":self.grid_cached,
            })
        });
        json!({
            "grid":grid,
            "agents":self.agents.len(),
            "idle":count(State::Idle),
            "pending":count(State::Pending),
            "moving":count(State::Moving),
            "arrived":count(State::Arrived),
            "failed":count(State::Failed),
            "at":at,
            "more":self.agents.len().saturating_sub(OBSERVED),
            "failures":failures,
            "queue":self.queue.iter().filter(|&&a| self.agents[a].queued).count(),
            "searching":self.active.as_ref().map(|x| self.ids[x.agent].as_str()),
            "budget":{
                "per_step":self.settings.expansions_per_step,
                "last":self.used,
                "max":self.used_max,
                "deferred_steps":self.deferred_steps,
                "searches":self.searches,
            },
            "emitted":self.emitted,
            "halted":self.halted,
            "fault":self.fault,
        })
    }

    /// Play-preview overlay: (agent world position, remaining waypoints at the agent's height).
    pub fn routes(&self, state: &RuntimeState) -> Vec<(Vec3, Vec<Vec3>)> {
        self.agents
            .iter()
            .filter(|a| a.enabled && state.compiled.enabled[a.slot])
            .map(|a| {
                let p = world_position(state, a.slot);
                let rest = a.waypoints[a.next.min(a.waypoints.len())..]
                    .iter()
                    .map(|w| self.shown(w, a, p.y))
                    .collect();
                (p, rest)
            })
            .collect()
    }

    /// Where to draw a waypoint of agent `a`, whose pivot is at `y`.
    fn shown(&self, w: &Waypoint, a: &Agent, y: f32) -> Vec3 {
        let flat = self.grid.as_ref().is_none_or(|g| g.storeys.flat());
        Vec3::new(w.at.x, if flat { y } else { w.at.y + a.lift }, w.at.z)
    }

    /// Whether an editor path preview search is unfinished (call `preview_path` again on a
    /// later frame to continue it).
    pub fn preview_pending(&self) -> bool {
        self.preview.lock().is_ok_and(|p| p.running.is_some())
    }

    /// Editor preview: the path the agent on `slot` would walk to its authored target from
    /// where it stands, as waypoints of its pivot. Each call spends at most
    /// `PREVIEW_FRAME_WORK` units (the search resumes on the next call with the same
    /// inputs, at most `PREVIEW_EXPANSIONS` in total) and the result is cached by its
    /// inputs; `None` while searching (`preview_pending`), or when there is no target or no
    /// path within the bound.
    pub fn preview_path(&self, state: &RuntimeState, slot: usize) -> Option<Vec<Vec3>> {
        let grid = self.grid.as_ref()?;
        let mut preview = self.preview.lock().ok()?;
        let inputs = (|| {
            let a = self.agents.iter().position(|a| a.slot == slot)?;
            let agent = &self.agents[a];
            let target = match agent.authored_target.as_ref()? {
                NavTarget::Point(p) => Vec3::from_array(*p),
                NavTarget::Entity(id) => world_position(state, *state.compiled.indices.get(id)?),
            };
            let start = world_position(state, slot);
            let feet = start - Vec3::Y * agent.lift;
            let floor = grid.storeys.floor_at(feet, &self.floor_closed);
            let layer = floor.map_or(0, |f| grid.storeys.floors[f].layer);
            let walker = self.walker(grid, agent.threshold);
            let from = walker.nearest(layer, xz(start)).0?;
            let (to, goal, _) = self.goal_end(grid, a, target).0.ok()?;
            Some((agent, start.y, goal, from, to))
        })();
        let Some((agent, height, goal, from, to)) = inputs else {
            // Nothing to preview: an unfinished search for other inputs is abandoned.
            preview.running = None;
            return None;
        };
        let key = (
            slot,
            from,
            to,
            agent.threshold,
            [goal.x.to_bits(), goal.y.to_bits()],
            self.closings,
        );
        if preview.key == Some(key) {
            preview.running = None;
            return preview.path.clone();
        }
        let p = &mut *preview;
        let search = p.search.get_or_insert_with(|| {
            GridSearch::layered(grid.spec.width, grid.spec.height, grid.spec.layers)
        });
        let walker = self.walker(grid, agent.threshold);
        let ends = &self.ends[agent.ends].1;
        let open = |e: &LinkEnd| !self.link_closed[e.link as usize];
        if p.running != Some(key) {
            // New inputs: drop the old search (if any) and start this one.
            search.begin_at(from, to, Neighbourhood::Eight);
            p.running = Some(key);
            p.spent = 0;
        }
        let before = search.expanded();
        let budget = PREVIEW_FRAME_WORK.min(PREVIEW_EXPANSIONS - p.spent);
        let links = |i: usize, go: &mut dyn FnMut(usize, u32)| {
            for e in links_from(ends, i).filter(|e| open(e)) {
                go(e.to as usize, e.cost);
            }
        };
        let progress = search.run_linked(budget, |i| walker.walkable(i), links);
        let used = search.expanded() - before;
        p.spent += used;
        let path = match progress {
            Progress::Pending if p.spent < PREVIEW_EXPANSIONS => return None,
            Progress::Found => {
                search.path_indices(&mut p.cells);
                let mut out = vec![];
                let begin = (grid.spec.center(grid.spec.cell_at(from)), from);
                let work = PREVIEW_FRAME_WORK.saturating_sub(used);
                let work = work.max(MIN_STRAIGHTEN_WORK);
                // Bounded like the search; past the bound corners stay (still a valid path).
                let (cells, scratch) = (&p.cells, &mut p.scratch);
                route(
                    &walker, &open, ends, begin, cells, goal, work, scratch, &mut out,
                )
                .ok()
                .map(|_| out.iter().map(|w| self.shown(w, agent, height)).collect())
            }
            _ => None,
        };
        p.running = None;
        p.key = Some(key);
        p.path = path;
        p.path.clone()
    }
}

impl RuntimeSystem for NavSystem {
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn step(&mut self, state: &mut RuntimeState, _input: &ActionMap) {
        if self.halted.is_some() {
            return;
        }
        if let Some(e) = self
            .slots
            .first_spawned(state, |e| e.nav_agent.is_some())
            .map(|slot| &state.compiled.entities[slot])
        {
            self.halted = Some(format!(
                "runtime-spawned entity {} has nav.agent; spawned agents are not supported (author them instead)",
                e.id
            ));
            return;
        }
        if self.agents.is_empty() {
            return;
        }
        self.fired.clear();
        self.used = 0;
        self.notice_gates(state);
        self.notice_moves(state);
        self.track(state);
        self.service();
        self.used_max = self.used_max.max(self.used);
        self.steer(state);
        if self.halted.is_some() {
            // Event budget exceeded: this step emits none and the system stops.
            return;
        }
        if self.fired.is_empty() {
            return;
        }
        for k in 0..self.fired.len() {
            let (a, arrived) = self.fired[k];
            self.emit(state, a, arrived);
        }
        state.sync_scenes();
    }
    fn transfer(
        &mut self,
        old: &dyn RuntimeSystem,
        _previous: &RuntimeState,
        next: &mut RuntimeState,
    ) -> Result<()> {
        // Hot reload keeps each agent's progress by entity ID while its authored target and
        // radius are unchanged. With an unchanged grid the current path is kept; otherwise
        // the agent re-plans to the same goal.
        let Some(old) = old.as_any().downcast_ref::<Self>() else {
            return Ok(());
        };
        let same_grid = old.key == self.key;
        if let (Some(grid), Some(was)) = (&self.grid, &old.grid) {
            // What was closed is known; what is closed now although it was not is noticed at the
            // next step, by those on their way there too.
            for (k, floor) in grid.storeys.floors.iter().enumerate() {
                let before = was.storeys.floors.iter().position(|f| f.id == floor.id);
                if let Some(o) = before {
                    self.floor_closed[k] = old.floor_closed[o];
                }
            }
            // What nav.open did stays until the link is authored otherwise.
            for (k, link) in grid.storeys.links.iter().enumerate() {
                let same = |l: &&axiom_core::nav_floors::Link| l.id == link.id;
                let before = was.storeys.links.iter().position(|l| same(&l));
                let Some(o) = before else { continue };
                self.link_closed[k] = old.link_closed[o];
                if was.storeys.links[o].open == link.open {
                    self.open[k] = old.open[o];
                }
            }
        }
        let previous: BTreeMap<&str, usize> = old
            .ids
            .iter()
            .enumerate()
            .map(|(i, id)| (id.as_str(), i))
            .collect();
        for a in 0..self.agents.len() {
            let Some(&o) = previous.get(self.ids[a].as_str()) else {
                continue;
            };
            let was = &old.agents[o];
            let agent = &self.agents[a];
            if was.authored_target != agent.authored_target || was.radius != agent.radius {
                continue;
            }
            // Re-resolve an entity goal by ID in the new world.
            let goal = match &was.goal {
                Some(Goal::Entity(_, id)) => match next.compiled.indices.get(id) {
                    Some(&slot) if next.transforms[slot].is_some() => {
                        Some(Goal::Entity(slot, id.clone()))
                    }
                    _ => None,
                },
                other => other.clone(),
            };
            if was.goal.is_some() && goal.is_none() {
                continue;
            }
            let replan = matches!(was.state, State::Pending)
                || (matches!(was.state, State::Moving) && !same_grid)
                || was.queued
                || old.active.as_ref().is_some_and(|x| x.agent == o);
            // The fresh request of the new build is replaced by the carried state (and its
            // queue entry removed, so a re-plan below queues exactly once).
            self.cancel(a);
            let agent = &mut self.agents[a];
            agent.goal = goal;
            agent.state = was.state;
            agent.reason = was.reason;
            agent.velocity = was.velocity;
            agent.yaw = was.yaw;
            agent.planned_for = was.planned_for;
            agent.repaths = was.repaths;
            if same_grid && agent.lift == was.lift {
                // Its place: on a link, whatever becomes of the rest of the way.
                agent.waypoints.clear();
                agent.waypoints.extend_from_slice(&was.waypoints);
                agent.next = was.next;
                agent.layer = was.layer;
                agent.left = was.left;
                agent.pace = was.pace;
                if replan {
                    agent.drop_way();
                }
            }
            if same_grid && !replan {
                agent.waypoints.clear();
                agent.waypoints.extend_from_slice(&was.waypoints);
                agent.next = was.next;
                // The kept path ends at a snapped goal: keep steering to it, not into the
                // blocked entity position.
                agent.goal_snapped = was.goal_snapped;
            }
            if replan && agent.goal.is_some() {
                agent.state = State::Pending;
                self.enqueue(a);
            }
        }
        self.queue.retain(|&a| self.agents[a].queued);
        self.deferred_steps = old.deferred_steps;
        self.searches = old.searches;
        self.used_max = old.used_max;
        self.emitted = old.emitted;
        self.fault = old.fault.clone();
        Ok(())
    }
    fn uses_screen_pointer(&self) -> bool {
        self.pointer_agent.is_some()
    }
    fn screen_pointer(&mut self, _state: &mut RuntimeState, pointer: &ScreenPointer) -> Result<()> {
        let (Some(a), PointerKind::PrimaryDown) = (self.pointer_agent, pointer.kind) else {
            return Ok(());
        };
        let origin = Vec3::from_array(pointer.origin);
        let direction = Vec3::from_array(pointer.direction);
        if direction.y.abs() < 1e-5 {
            return Ok(());
        }
        let at = |y: f32| (y - origin.y) / direction.y;
        let floors = self.grid.as_ref().map(|g| &g.storeys.floors);
        let floors = floors.filter(|f| !f.is_empty());
        let t = floors.map_or(at(self.settings.floor_y), |floors| {
            // The first floor that the ray meets.
            let open = floors.iter().zip(&self.floor_closed).filter(|(_, c)| !**c);
            let hits = open.filter_map(|(f, _)| {
                let (t, (min, max)) = (at(f.y), f.rect);
                let p = xz(origin + direction * t);
                let inside = Vec2::from(min).cmple(p).all() && p.cmple(Vec2::from(max)).all();
                (t > 0.0 && inside).then_some(t)
            });
            hits.min_by(f32::total_cmp).unwrap_or(-1.0)
        });
        if t <= 0.0 || !t.is_finite() {
            return Ok(());
        }
        let hit = origin + direction * t;
        self.set_goal(a, Goal::Point(hit));
        Ok(())
    }
    fn command(
        &mut self,
        state: &mut RuntimeState,
        capability: &str,
        action: &str,
        args: &Value,
    ) -> Option<Result<Value>> {
        if capability != "nav" {
            return None;
        }
        Some(match action {
            "summary" => Ok(self.summary()),
            "inspect" => self.find(args).map(|a| self.agent_json(a)),
            "stop" => self.find(args).map(|a| {
                self.stop(a);
                self.agent_json(a)
            }),
            "go" => (|| {
                let a = self.find(args)?;
                let target: NavTarget = match (args.get("point"), args.get("entity")) {
                    (Some(p), None) => NavTarget::Point(
                        serde_json::from_value(p.clone()).context("point must be [x,y,z]")?,
                    ),
                    (None, Some(Value::String(id))) => NavTarget::Entity(id.clone()),
                    _ => bail!("nav.go needs {{\"id\":..}} and either point:[x,y,z] or entity:ID"),
                };
                target.validate()?;
                let goal = self.resolve(state, &target)?;
                if let Goal::Entity(slot, id) = &goal {
                    ensure!(*slot != self.agents[a].slot, "{id} cannot walk to itself");
                }
                ensure!(
                    self.agents[a].enabled,
                    "{} is a disabled agent (enabled false)",
                    self.ids[a]
                );
                // Plan for where the target is now.
                self.agents[a].planned_for = Self::goal_position(state, &goal);
                self.set_goal(a, goal);
                Ok(self.agent_json(a))
            })(),
            "open" => (|| {
                let id = args.get("id").and_then(Value::as_str);
                let id = id.context("nav.open needs {\"id\":\"nav.link entity or ramp\"}")?;
                let open = args.get("open").and_then(Value::as_bool).unwrap_or(true);
                let links = self.grid.as_ref().map(|g| g.storeys.links.as_slice());
                let mut links = links.unwrap_or_default().iter();
                let k = links.position(|l| l.id == id).ok_or_else(|| {
                    axiom_core::Diagnostic::error(
                        "not_found",
                        "/args/id",
                        format!("{id} is neither a nav.link nor a ramp that agents use"),
                    )
                })?;
                self.open[k] = open;
                Ok(json!({"id":id,"open":open}))
            })(),
            other => Err(anyhow::anyhow!("unknown nav action {other}")),
        })
    }
    fn metrics(&self) -> BTreeMap<String, Value> {
        BTreeMap::from([("nav".into(), self.summary())])
    }
}

type GoalEnd = (usize, Vec2, bool);

/// The middle of a cell, on its floor.
fn center_of(grid: &NavGrid, index: usize) -> Vec3 {
    let p = grid.spec.center(grid.spec.cell_at(index));
    Vec3::new(p.x, grid.height(index), p.y)
}

/// Walks an agent, whose pivot is at `world`, along the link it is on.
fn climb(agent: &mut Agent, grid: &NavGrid, world: Vec3, flat: bool) -> Vec3 {
    let gain = agent.acceleration * FIXED_DT;
    agent.pace += (agent.speed - agent.pace).clamp(-gain, gain);
    let mut left = agent.pace * FIXED_DT;
    let mut at = world;
    let on = agent.link();
    while let Some(w) = agent.waypoints.get(agent.next).filter(|w| w.link == on) {
        let y = if flat { world.y } else { w.at.y + agent.lift };
        let to = Vec3::new(w.at.x, y, w.at.z);
        let distance = at.distance(to);
        if distance > left {
            at += (to - at) / distance * left;
            break;
        }
        at = to;
        left -= distance;
        agent.next += 1;
    }
    agent.velocity = xz(at - world) / FIXED_DT;
    agent.stuck = 0;
    if agent.link() != on {
        let (k, forward) = on.unwrap_or_default();
        agent.layer = grid.storeys.links[k as usize].layers[usize::from(forward)];
    }
    at
}

/// `next`, or as much of the step from `here` as does not leave the floor: other agents must not
/// push anybody off a gallery or down the opening for the stairs.
fn keep_on_floor(grid: &NavGrid, layer: u32, here: Vec2, next: Vec2) -> Vec2 {
    let spec = &grid.spec;
    let ground = |p: Vec2| {
        let index = spec.cell_of(p).and_then(|c| spec.index(c));
        // Cells without a floor and those of an opening have no clearance at all.
        index.is_some_and(|i| grid.walkable(layer as usize * spec.plane() + i, 1))
    };
    if ground(next) || !ground(here) {
        return next;
    }
    let part = [Vec2::new(next.x, here.y), Vec2::new(here.x, next.y)];
    part.into_iter().find(|p| ground(*p)).unwrap_or(here)
}

fn id_arg(v: &Value) -> Result<()> {
    ensure!(
        v.get("id").and_then(Value::as_str).is_some(),
        "needs {{\"id\":\"agent entity ID\"}}"
    );
    Ok(())
}

pub fn register(r: &mut RuntimeRegistry) {
    r.authoring.action(
        "nav.go",
        "nav",
        json!({"id":"agent entity ID","point":"[x,y,z] world point (Y only tells the floor of nav.walkable_surfaces)","entity":"target entity ID (instead of point; followed while it moves)","effect":"queues a path request; on_arrive / on_fail fire later"}),
        |v| {
            id_arg(v)?;
            match (v.get("point"), v.get("entity")) {
                (Some(Value::Array(p)), None)
                    if p.len() == 3 && p.iter().all(|x| x.as_f64().is_some_and(f64::is_finite)) => {}
                (None, Some(Value::String(_))) => {}
                _ => bail!("nav.go needs either point:[x,y,z] or entity:ID"),
            }
            Ok(())
        },
    );
    r.authoring.action(
        "nav.stop",
        "nav",
        json!({"id":"agent entity ID","effect":"clears the target; the agent brakes to a stop"}),
        id_arg,
    );
    r.authoring.action(
        "nav.inspect",
        "nav",
        json!({"id":"agent entity ID; state, reason, target, position, speed, remaining waypoints"}),
        id_arg,
    );
    r.authoring.action(
        "nav.open",
        "nav",
        json!({"id":"entity with nav.link, or a ramp of nav.walkable_surfaces","open":"bool, default true","effect":"agents that were to use a closed one look for another way, those on it walk on to its end; one that failed because of it needs a new nav.go"}),
        |v| {
            ensure!(
                v.get("id").and_then(Value::as_str).is_some(),
                "needs {{\"id\":\"nav.link entity or ramp\"}}"
            );
            ensure!(
                v.get("open").is_none_or(Value::is_boolean),
                "open must be true or false"
            );
            Ok(())
        },
    );
    r.authoring
        .action("nav.summary", "nav", json!({}), |_| Ok(()));
    r.factories.insert("nav.steer".into(), |state| {
        Ok(Box::new(NavSystem::new(state)?))
    });
}
