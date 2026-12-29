//! Data-driven multi-floor spatial layout resources (`nav.walkable_surfaces`, `nav.zones`,
//! `nav.waypoints`, `nav.areas`) (G-07 / G-08 / G-14 / G-16).
//!
//! Decouples room zones, staircase/ramp elevations, multi-floor waypoint routing, and
//! per-area 3D obstacles/bounds from Rust simulation code so any scene layout can be
//! authored purely in `world.json`.
use anyhow::{ensure, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BinaryHeap};

pub const WALKABLE_SURFACES: &str = "nav.walkable_surfaces";
pub const ZONES: &str = "nav.zones";
pub const WAYPOINTS: &str = "nav.waypoints";
pub const AREAS: &str = "nav.areas";

pub const MAX_FLOORS: usize = 256;
pub const MAX_RAMPS: usize = 256;
pub const MAX_ZONES: usize = 512;
pub const MAX_WAYPOINT_NODES: usize = 1024;
pub const MAX_WAYPOINT_EDGES: usize = 4096;
pub const MAX_AREAS: usize = 64;
pub const MAX_AREA_OBSTACLES: usize = 512;

fn default_step_delta() -> f32 {
    1.5
}
fn default_true() -> bool {
    true
}
fn default_one() -> f32 {
    1.0
}
fn default_zone_id() -> String {
    "default".into()
}

/// 2D/3D axis-aligned obstacle box with optional vertical `[min_y, max_y]` and scene scope.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Obstacle3D {
    pub min: [f32; 2],
    pub max: [f32; 2],
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_y: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_y: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scene: Option<String>,
}

impl Obstacle3D {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            self.min
                .iter()
                .chain(self.max.iter())
                .all(|v| v.is_finite() && v.abs() <= 10_000.0)
                && self.min[0] < self.max[0]
                && self.min[1] < self.max[1],
            "invalid obstacle XZ bounds"
        );
        if let (Some(lo), Some(hi)) = (self.min_y, self.max_y) {
            ensure!(
                lo.is_finite() && hi.is_finite() && lo < hi,
                "invalid obstacle Y bounds (min_y must be < max_y)"
            );
        } else {
            if let Some(lo) = self.min_y {
                ensure!(lo.is_finite(), "non-finite obstacle min_y");
            }
            if let Some(hi) = self.max_y {
                ensure!(hi.is_finite(), "non-finite obstacle max_y");
            }
        }
        Ok(())
    }

    /// True if an actor standing at `foot_y` with height `actor_height` overlaps this obstacle vertically.
    pub fn overlaps_y(&self, foot_y: f32, actor_height: f32) -> bool {
        let head_y = foot_y + actor_height;
        if let Some(min_y) = self.min_y {
            if head_y <= min_y + 0.05 {
                return false;
            }
        }
        if let Some(max_y) = self.max_y {
            if foot_y >= max_y - 0.05 {
                return false;
            }
        }
        true
    }

    pub fn active_for_scene(&self, active_scene: Option<&str>) -> bool {
        match (&self.scene, active_scene) {
            (None, _) => true,
            (Some(s), Some(cur)) => s == cur,
            (Some(_), None) => false,
        }
    }

    pub fn to_rect(&self) -> crate::blocker::Rect2 {
        (self.min, self.max)
    }
}

/// Flat walkable floor deck at elevation `y` over an XZ rectangle.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct FloorSurface {
    pub id: String,
    pub y: f32,
    pub min: [f32; 2],
    pub max: [f32; 2],
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scene: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub area: Option<String>,
    /// Optional minimum previous Y required to stay/snap onto this floor.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_enter_y: Option<f32>,
    /// Optional maximum previous Y required to stay/snap onto this floor.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_enter_y: Option<f32>,
}

/// Sloped walkable ramp or staircase connecting `start` to `end` inside an XZ footprint.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct RampSurface {
    pub id: String,
    pub min: [f32; 2],
    pub max: [f32; 2],
    pub start: [f32; 3],
    pub end: [f32; 3],
    #[serde(default = "default_step_delta")]
    pub max_step_delta: f32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scene: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub area: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approach: Option<[f32; 3]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub landing: Option<[f32; 3]>,
}

/// Data-driven multi-floor decks and stairs/ramps (`nav.walkable_surfaces`, G-07).
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct WalkableSurfaces {
    #[serde(default)]
    pub floors: Vec<FloorSurface>,
    #[serde(default)]
    pub ramps: Vec<RampSurface>,
}

impl WalkableSurfaces {
    pub fn is_empty(&self) -> bool {
        self.floors.is_empty() && self.ramps.is_empty()
    }

    pub fn validate(&self) -> Result<()> {
        ensure!(
            self.floors.len() <= MAX_FLOORS,
            "nav.walkable_surfaces supports at most {MAX_FLOORS} floors"
        );
        ensure!(
            self.ramps.len() <= MAX_RAMPS,
            "nav.walkable_surfaces supports at most {MAX_RAMPS} ramps"
        );
        for f in &self.floors {
            crate::valid_id(&f.id)?;
            ensure!(
                f.y.is_finite()
                    && f.min.iter().chain(f.max.iter()).all(|v| v.is_finite())
                    && f.min[0] < f.max[0]
                    && f.min[1] < f.max[1],
                "invalid floor surface '{}'",
                f.id
            );
        }
        for r in &self.ramps {
            crate::valid_id(&r.id)?;
            ensure!(
                r.min.iter().chain(r.max.iter()).all(|v| v.is_finite())
                    && r.min[0] < r.max[0]
                    && r.min[1] < r.max[1]
                    && r.start.iter().chain(r.end.iter()).all(|v| v.is_finite())
                    && r.max_step_delta.is_finite()
                    && r.max_step_delta > 0.0,
                "invalid ramp surface '{}'",
                r.id
            );
            let dx = r.end[0] - r.start[0];
            let dz = r.end[2] - r.start[2];
            ensure!(
                dx * dx + dz * dz > 1e-4,
                "ramp '{}' start and end must differ in XZ",
                r.id
            );
        }
        Ok(())
    }

    /// Evaluates walkable ground Y at XZ `pos_xz` given `prev_y` and optional active scene/area.
    pub fn sample_elevation(
        &self,
        pos_xz: [f32; 2],
        prev_y: f32,
        active_scene: Option<&str>,
    ) -> Option<f32> {
        self.sample_elevation_in(pos_xz, prev_y, active_scene, None)
    }

    /// Evaluates walkable ground Y filtering by both optional `active_scene` and `active_area`.
    pub fn sample_elevation_in(
        &self,
        pos_xz: [f32; 2],
        prev_y: f32,
        active_scene: Option<&str>,
        active_area: Option<&str>,
    ) -> Option<f32> {
        self.sample_elevation_where(pos_xz, prev_y, |scene, area| {
            scene.is_none_or(|scene| Some(scene) == active_scene)
                && area.is_none_or(|area| Some(area) == active_area)
        })
    }

    /// Samples with a caller-supplied scene and area filter, including multiple active scenes.
    pub fn sample_elevation_where(
        &self,
        pos_xz: [f32; 2],
        prev_y: f32,
        scope_ok: impl Fn(Option<&str>, Option<&str>) -> bool,
    ) -> Option<f32> {
        // 1. Check ramps/stairs first when actor is within `max_step_delta` of the ramp surface.
        let mut best_ramp: Option<(f32, f32)> = None;
        for r in &self.ramps {
            if !scope_ok(r.scene.as_deref(), r.area.as_deref()) {
                continue;
            }
            if pos_xz[0] < r.min[0]
                || pos_xz[0] > r.max[0]
                || pos_xz[1] < r.min[1]
                || pos_xz[1] > r.max[1]
            {
                continue;
            }
            let dx = r.end[0] - r.start[0];
            let dz = r.end[2] - r.start[2];
            let len_sq = dx * dx + dz * dz;
            if len_sq <= 1e-6 {
                continue;
            }
            let t = (((pos_xz[0] - r.start[0]) * dx + (pos_xz[1] - r.start[2]) * dz) / len_sq)
                .clamp(0.0, 1.0);
            let y = r.start[1] + (r.end[1] - r.start[1]) * t;
            let dy = (y - prev_y).abs();
            if dy <= r.max_step_delta && best_ramp.is_none_or(|(best_dy, _)| dy < best_dy) {
                best_ramp = Some((dy, y));
            }
        }
        if let Some((_, y)) = best_ramp {
            return Some(y);
        }
        // 2. Otherwise pick the matching floor deck closest to `prev_y`.
        let mut best_floor: Option<(f32, f32)> = None;
        for f in &self.floors {
            if !scope_ok(f.scene.as_deref(), f.area.as_deref()) {
                continue;
            }
            if pos_xz[0] < f.min[0]
                || pos_xz[0] > f.max[0]
                || pos_xz[1] < f.min[1]
                || pos_xz[1] > f.max[1]
            {
                continue;
            }
            if let Some(lo) = f.min_enter_y {
                if prev_y < lo {
                    continue;
                }
            }
            if let Some(hi) = f.max_enter_y {
                if prev_y > hi {
                    continue;
                }
            }
            let dy = (f.y - prev_y).abs();
            if best_floor.is_none_or(|(best_dy, _)| dy < best_dy) {
                best_floor = Some((dy, f.y));
            }
        }
        best_floor.map(|(_, y)| y)
    }

    /// True if `(pos_xz, y)` lies on any ramp surface active for `(active_scene, active_area)`
    /// within `r.max_step_delta` of the ramp's interpolated surface Y at `pos_xz`.
    pub fn on_ramp(&self, pos_xz: [f32; 2], y: f32) -> bool {
        self.on_ramp_at(pos_xz, y, None, None)
    }

    pub fn on_ramp_in(&self, pos_xz: [f32; 2], y: f32, active_scene: Option<&str>) -> bool {
        self.on_ramp_at(pos_xz, y, active_scene, None)
    }

    pub fn on_ramp_at(
        &self,
        pos_xz: [f32; 2],
        y: f32,
        active_scene: Option<&str>,
        active_area: Option<&str>,
    ) -> bool {
        let scope_ok = |s: &Option<String>, cur: Option<&str>| match (s, cur) {
            (None, _) => true,
            (Some(want), Some(c)) => want == c,
            (Some(_), None) => false,
        };
        self.ramps.iter().any(|r| {
            if !scope_ok(&r.scene, active_scene) || !scope_ok(&r.area, active_area) {
                return false;
            }
            if pos_xz[0] < r.min[0]
                || pos_xz[0] > r.max[0]
                || pos_xz[1] < r.min[1]
                || pos_xz[1] > r.max[1]
            {
                return false;
            }
            let dx = r.end[0] - r.start[0];
            let dz = r.end[2] - r.start[2];
            let len_sq = dx * dx + dz * dz;
            if len_sq <= 1e-6 {
                return false;
            }
            let t = (((pos_xz[0] - r.start[0]) * dx + (pos_xz[1] - r.start[2]) * dz) / len_sq)
                .clamp(0.0, 1.0);
            let ramp_y = r.start[1] + (r.end[1] - r.start[1]) * t;
            (ramp_y - y).abs() <= r.max_step_delta
        })
    }

    /// Returns the ID of the matching floor deck closest to `y` at `pos_xz`, if any.
    pub fn floor_id_at(
        &self,
        pos_xz: [f32; 2],
        y: f32,
        active_scene: Option<&str>,
    ) -> Option<&str> {
        self.floor_id_at_in(pos_xz, y, active_scene, None)
    }

    pub fn floor_id_at_in(
        &self,
        pos_xz: [f32; 2],
        y: f32,
        active_scene: Option<&str>,
        active_area: Option<&str>,
    ) -> Option<&str> {
        let scope_ok = |s: &Option<String>, cur: Option<&str>| match (s, cur) {
            (None, _) => true,
            (Some(want), Some(c)) => want == c,
            (Some(_), None) => false,
        };
        self.floors
            .iter()
            .filter(|f| {
                scope_ok(&f.scene, active_scene)
                    && scope_ok(&f.area, active_area)
                    && pos_xz[0] >= f.min[0]
                    && pos_xz[0] <= f.max[0]
                    && pos_xz[1] >= f.min[1]
                    && pos_xz[1] <= f.max[1]
                    && f.min_enter_y.is_none_or(|lo| y >= lo)
                    && f.max_enter_y.is_none_or(|hi| y <= hi)
            })
            .min_by(|a, b| {
                (a.y - y)
                    .abs()
                    .partial_cmp(&(b.y - y).abs())
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
            .map(|f| f.id.as_str())
    }
}

/// Named 3D spatial zone volume (`nav.zones`, G-08).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ZoneVolume {
    pub id: String,
    #[serde(default)]
    pub label: String,
    pub min: [f32; 3],
    pub max: [f32; 3],
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scene: Option<String>,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub priority: i32,
    /// Optional preferred spectator camera yaw (radians) for events inside this zone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spectate_yaw: Option<f32>,
}

impl ZoneVolume {
    pub fn contains(&self, p: [f32; 3]) -> bool {
        p[0] >= self.min[0]
            && p[0] <= self.max[0]
            && p[1] >= self.min[1]
            && p[1] <= self.max[1]
            && p[2] >= self.min[2]
            && p[2] <= self.max[2]
    }
    pub fn volume(&self) -> f32 {
        (self.max[0] - self.min[0]) * (self.max[1] - self.min[1]) * (self.max[2] - self.min[2])
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct NavZones {
    #[serde(default = "default_zone_id")]
    pub default_zone: String,
    #[serde(default)]
    pub default_label: String,
    #[serde(default)]
    pub zones: Vec<ZoneVolume>,
}

impl NavZones {
    pub fn is_empty(&self) -> bool {
        self.zones.is_empty()
    }

    pub fn validate(&self) -> Result<()> {
        ensure!(
            self.zones.len() <= MAX_ZONES,
            "nav.zones supports at most {MAX_ZONES} zones"
        );
        for z in &self.zones {
            crate::valid_id(&z.id)?;
            ensure!(
                z.min.iter().chain(z.max.iter()).all(|v| v.is_finite())
                    && z.min[0] < z.max[0]
                    && z.min[1] < z.max[1]
                    && z.min[2] < z.max[2],
                "invalid zone volume '{}'",
                z.id
            );
        }
        Ok(())
    }

    /// Returns the highest-priority zone containing `pos` (tie-broken by smallest volume).
    pub fn zone_at(&self, pos: [f32; 3]) -> Option<&ZoneVolume> {
        self.zone_at_in(pos, None)
    }

    /// Returns the highest-priority zone containing `pos` that is active for `active_scene`.
    pub fn zone_at_in(&self, pos: [f32; 3], active_scene: Option<&str>) -> Option<&ZoneVolume> {
        self.zones
            .iter()
            .filter(|z| {
                let scene_ok = match (&z.scene, active_scene) {
                    (None, _) => true,
                    (Some(want), Some(cur)) => want == cur,
                    (Some(_), None) => false,
                };
                scene_ok && z.contains(pos)
            })
            .max_by(|a, b| {
                a.priority.cmp(&b.priority).then_with(|| {
                    b.volume()
                        .partial_cmp(&a.volume())
                        .unwrap_or(std::cmp::Ordering::Equal)
                })
            })
    }

    pub fn by_id(&self, id: &str) -> Option<&ZoneVolume> {
        self.zones.iter().find(|z| z.id == id)
    }

    pub fn label_for<'a>(&'a self, id: &'a str) -> &'a str {
        if let Some(z) = self.by_id(id) {
            if !z.label.is_empty() {
                return &z.label;
            }
        }
        if id == self.default_zone && !self.default_label.is_empty() {
            return &self.default_label;
        }
        id
    }
}

/// Multi-floor waypoint node (`nav.waypoints`, G-08).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct WaypointNode {
    pub id: String,
    pub pos: [f32; 3],
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub floor_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub zone_id: Option<String>,
    #[serde(default)]
    pub tags: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct WaypointEdge {
    pub from: String,
    pub to: String,
    #[serde(default = "default_true")]
    pub bidirectional: bool,
    #[serde(default = "default_one")]
    pub cost_scale: f32,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct NavWaypoints {
    #[serde(default)]
    pub nodes: Vec<WaypointNode>,
    #[serde(default)]
    pub edges: Vec<WaypointEdge>,
}

impl NavWaypoints {
    pub fn is_empty(&self) -> bool {
        self.nodes.is_empty()
    }

    pub fn validate(&self) -> Result<()> {
        ensure!(
            self.nodes.len() <= MAX_WAYPOINT_NODES,
            "nav.waypoints supports at most {MAX_WAYPOINT_NODES} nodes"
        );
        ensure!(
            self.edges.len() <= MAX_WAYPOINT_EDGES,
            "nav.waypoints supports at most {MAX_WAYPOINT_EDGES} edges"
        );
        let mut ids = std::collections::BTreeSet::new();
        for n in &self.nodes {
            crate::valid_id(&n.id)?;
            ensure!(ids.insert(n.id.as_str()), "duplicate waypoint '{}'", n.id);
            ensure!(
                n.pos.iter().all(|v| v.is_finite()),
                "non-finite waypoint position '{}'",
                n.id
            );
        }
        for e in &self.edges {
            ensure!(
                ids.contains(e.from.as_str()) && ids.contains(e.to.as_str()),
                "waypoint edge references unknown node ({} -> {})",
                e.from,
                e.to
            );
            ensure!(
                e.cost_scale.is_finite() && e.cost_scale > 0.0,
                "waypoint edge cost_scale must be > 0"
            );
        }
        Ok(())
    }

    /// Finds the shortest 3D waypoint path from `start` to `goal` using Dijkstra over the graph.
    /// Connects `start` and `goal` to their nearest same-floor nodes (`|dy| <= 1.8`, falling
    /// back to nearest 3D node). Returns intermediate node positions (excluding `start` & `goal`).
    pub fn find_path(&self, start: [f32; 3], goal: [f32; 3]) -> Vec<[f32; 3]> {
        self.find_path_in(start, goal, None, None, None)
    }

    /// Zone- and floor-aware 3D waypoint graph search: prefers nodes whose `zone_id` / `floor_id`
    /// match `start` and `goal` when attaching endpoints to the graph.
    pub fn find_path_in(
        &self,
        start: [f32; 3],
        goal: [f32; 3],
        zones: Option<&NavZones>,
        walkable: Option<&WalkableSurfaces>,
        active_scene: Option<&str>,
    ) -> Vec<[f32; 3]> {
        self.find_path_scoped(start, goal, zones, walkable, active_scene, None, None)
    }

    /// Scene-, area-, zone-, and floor-aware 3D waypoint graph search.
    /// Endpoints only attach to waypoint nodes within `FLOOR_STEP_EPS` (1.2 m) vertically
    /// so cross-floor queries never snap both ends onto the same deck.
    #[allow(clippy::too_many_arguments)]
    pub fn find_path_scoped(
        &self,
        start: [f32; 3],
        goal: [f32; 3],
        zones: Option<&NavZones>,
        walkable: Option<&WalkableSurfaces>,
        active_scene: Option<&str>,
        start_area: Option<&str>,
        goal_area: Option<&str>,
    ) -> Vec<[f32; 3]> {
        const FLOOR_STEP_EPS: f32 = 1.2;
        if self.nodes.is_empty() || self.edges.is_empty() {
            return vec![];
        }
        let dist3 = |a: [f32; 3], b: [f32; 3]| -> f32 {
            let dx = a[0] - b[0];
            let dy = a[1] - b[1];
            let dz = a[2] - b[2];
            (dx * dx + dy * dy + dz * dz).sqrt()
        };
        let nearest = |p: [f32; 3], area: Option<&str>| -> Option<usize> {
            let want_zone = zones
                .and_then(|zs| zs.zone_at_in(p, active_scene))
                .map(|z| z.id.as_str());
            let want_floor =
                walkable.and_then(|w| w.floor_id_at_in([p[0], p[2]], p[1], active_scene, area));
            let score = |node: &WaypointNode| -> f32 {
                let mut d = dist3(p, node.pos);
                if let (Some(wz), Some(nz)) = (want_zone, node.zone_id.as_deref()) {
                    if wz != nz {
                        d += 4.0;
                    }
                }
                if let (Some(wf), Some(nf)) = (want_floor, node.floor_id.as_deref()) {
                    if wf != nf {
                        d += 8.0;
                    }
                }
                d
            };
            self.nodes
                .iter()
                .enumerate()
                .filter(|(_, n)| (n.pos[1] - p[1]).abs() <= FLOOR_STEP_EPS)
                .min_by(|(_, a), (_, b)| {
                    score(a)
                        .partial_cmp(&score(b))
                        .unwrap_or(std::cmp::Ordering::Equal)
                })
                .map(|(i, _)| i)
        };
        let (Some(src), Some(dst)) = (nearest(start, start_area), nearest(goal, goal_area)) else {
            return vec![];
        };
        // If both endpoints attach to the same single node, no graph edge is traversed.
        if src == dst {
            return vec![];
        }
        let n = self.nodes.len();
        let idx_map: BTreeMap<&str, usize> = self
            .nodes
            .iter()
            .enumerate()
            .map(|(i, node)| (node.id.as_str(), i))
            .collect();
        let mut adj: Vec<Vec<(usize, f32)>> = vec![vec![]; n];
        for e in &self.edges {
            if let (Some(&a), Some(&b)) = (idx_map.get(e.from.as_str()), idx_map.get(e.to.as_str()))
            {
                let w = dist3(self.nodes[a].pos, self.nodes[b].pos).max(0.05) * e.cost_scale;
                adj[a].push((b, w));
                if e.bidirectional {
                    adj[b].push((a, w));
                }
            }
        }
        #[derive(Copy, Clone, PartialEq)]
        struct State(f32, usize);
        impl Eq for State {}
        impl Ord for State {
            fn cmp(&self, other: &Self) -> std::cmp::Ordering {
                other
                    .0
                    .partial_cmp(&self.0)
                    .unwrap_or(std::cmp::Ordering::Equal)
                    .then_with(|| self.1.cmp(&other.1))
            }
        }
        impl PartialOrd for State {
            fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
                Some(self.cmp(other))
            }
        }
        let mut dist = vec![f32::INFINITY; n];
        let mut prev = vec![usize::MAX; n];
        let mut heap = BinaryHeap::new();
        dist[src] = 0.0;
        heap.push(State(0.0, src));
        while let Some(State(d, u)) = heap.pop() {
            if d > dist[u] {
                continue;
            }
            if u == dst {
                break;
            }
            for &(v, w) in &adj[u] {
                let nd = d + w;
                if nd < dist[v] {
                    dist[v] = nd;
                    prev[v] = u;
                    heap.push(State(nd, v));
                }
            }
        }
        if !dist[dst].is_finite() {
            return vec![];
        }
        let mut chain = vec![];
        let mut cur = dst;
        while cur != usize::MAX {
            chain.push(self.nodes[cur].pos);
            if cur == src {
                break;
            }
            cur = prev[cur];
        }
        chain.reverse();
        chain
    }

    /// Combined 3D routing: uses the multi-floor waypoint graph when switching floors/wings
    /// and inserts local 2D A* detours around furniture/wall obstacles on any blocked same-floor
    /// segment. Returns `Some(waypoints)` (excluding `start` and `goal`) on success, or `None`
    /// when `goal` is unreachable (no connected cross-floor waypoint link or walled-off segment).
    #[allow(clippy::too_many_arguments)]
    pub fn route_3d(
        &self,
        start: [f32; 3],
        goal: [f32; 3],
        radius: f32,
        obstacles: &[Obstacle3D],
        zones: Option<&NavZones>,
        walkable: Option<&WalkableSurfaces>,
        active_scene: Option<&str>,
    ) -> Option<Vec<[f32; 3]>> {
        self.route_3d_scoped(
            start,
            goal,
            radius,
            obstacles,
            zones,
            walkable,
            active_scene,
            None,
            None,
        )
    }

    /// Area-scoped combined 3D routing.
    #[allow(clippy::too_many_arguments)]
    pub fn route_3d_scoped(
        &self,
        start: [f32; 3],
        goal: [f32; 3],
        radius: f32,
        obstacles: &[Obstacle3D],
        zones: Option<&NavZones>,
        walkable: Option<&WalkableSurfaces>,
        active_scene: Option<&str>,
        start_area: Option<&str>,
        goal_area: Option<&str>,
    ) -> Option<Vec<[f32; 3]>> {
        const FLOOR_STEP_EPS: f32 = 1.2;
        let cross_floor = (start[1] - goal[1]).abs() > FLOOR_STEP_EPS;
        let mut coarse = Vec::new();
        coarse.push(start);
        if cross_floor || !self.nodes.is_empty() {
            let graph_pts = self.find_path_scoped(
                start,
                goal,
                zones,
                walkable,
                active_scene,
                start_area,
                goal_area,
            );
            if cross_floor {
                if graph_pts.len() < 2 {
                    return None;
                }
                let first = graph_pts[0];
                let last = *graph_pts.last().unwrap();
                if (first[1] - start[1]).abs() > FLOOR_STEP_EPS
                    || (last[1] - goal[1]).abs() > FLOOR_STEP_EPS
                {
                    return None;
                }
            }
            for p in graph_pts {
                if coarse.last().is_none_or(|l| dist3_sq(*l, p) > 0.12) {
                    coarse.push(p);
                }
            }
        }
        if coarse.last().is_none_or(|l| dist3_sq(*l, goal) > 0.04) {
            coarse.push(goal);
        }
        if obstacles.is_empty() {
            if coarse.len() <= 2 {
                return Some(vec![]);
            }
            return Some(coarse[1..coarse.len() - 1].to_vec());
        }
        let mut refined = Vec::new();
        for pair in coarse.windows(2) {
            let a = pair[0];
            let b = pair[1];
            let detour = detour_around_obstacles(a, b, radius, obstacles, active_scene)?;
            for p in detour {
                if refined.last().is_none_or(|l| dist3_sq(*l, p) > 0.09)
                    && dist3_sq(start, p) > 0.09
                    && dist3_sq(goal, p) > 0.09
                {
                    refined.push(p);
                }
            }
            if dist3_sq(b, goal) > 0.04 && refined.last().is_none_or(|l| dist3_sq(*l, b) > 0.09) {
                refined.push(b);
            }
        }
        Some(refined)
    }
}

fn dist3_sq(a: [f32; 3], b: [f32; 3]) -> f32 {
    let dx = a[0] - b[0];
    let dy = a[1] - b[1];
    let dz = a[2] - b[2];
    dx * dx + dy * dy + dz * dz
}

fn point_in_expanded(p: [f32; 2], o: &Obstacle3D, pad: f32) -> bool {
    p[0] >= o.min[0] - pad
        && p[0] <= o.max[0] + pad
        && p[1] >= o.min[1] - pad
        && p[1] <= o.max[1] + pad
}

fn seg_hits_aabb_2d(a: [f32; 2], b: [f32; 2], mn: [f32; 2], mx: [f32; 2]) -> bool {
    let dx = b[0] - a[0];
    let dz = b[1] - a[1];
    let mut tmin = 0.0f32;
    let mut tmax = 1.0f32;
    for axis in 0..2 {
        let d = if axis == 0 { dx } else { dz };
        if d.abs() < 1e-6 {
            if a[axis] < mn[axis] || a[axis] > mx[axis] {
                return false;
            }
        } else {
            let inv = 1.0 / d;
            let mut t1 = (mn[axis] - a[axis]) * inv;
            let mut t2 = (mx[axis] - a[axis]) * inv;
            if t1 > t2 {
                std::mem::swap(&mut t1, &mut t2);
            }
            tmin = tmin.max(t1);
            tmax = tmax.min(t2);
            if tmin > tmax {
                return false;
            }
        }
    }
    tmax > 0.02 && tmin < 0.98
}

/// Returns true if the 2D floor segment `a -> b` at height `y` intersects any active obstacle
/// inflated by `radius` (ignoring obstacles already containing `a` or `b` so endpoint props
/// like beds/desks do not self-block).
pub fn segment_blocked_by_obstacles(
    a: [f32; 2],
    b: [f32; 2],
    y: f32,
    actor_height: f32,
    radius: f32,
    obstacles: &[Obstacle3D],
    active_scene: Option<&str>,
) -> bool {
    for o in obstacles {
        if !o.overlaps_y(y, actor_height) || !o.active_for_scene(active_scene) {
            continue;
        }
        if point_in_expanded(a, o, radius) || point_in_expanded(b, o, radius) {
            continue;
        }
        if seg_hits_aabb_2d(
            a,
            b,
            [o.min[0] - radius, o.min[1] - radius],
            [o.max[0] + radius, o.max[1] + radius],
        ) {
            return true;
        }
    }
    false
}

/// Computes a bounded local 2D A* detour (using `crate::grid_search::GridSearch`) around
/// floor obstacles blocking `start -> goal`:
/// - `Some(vec![])`: segment is clear (no detour needed)
/// - `Some(waypoints)`: smoothed intermediate 3D waypoints avoiding obstacles
/// - `None`: segment is blocked and no valid detour exists within search bounds
pub fn detour_around_obstacles(
    start: [f32; 3],
    goal: [f32; 3],
    radius: f32,
    obstacles: &[Obstacle3D],
    active_scene: Option<&str>,
) -> Option<Vec<[f32; 3]>> {
    if (start[1] - goal[1]).abs() > 1.2 {
        return Some(vec![]);
    }
    let y = (start[1] + goal[1]) * 0.5;
    let a2 = [start[0], start[2]];
    let b2 = [goal[0], goal[2]];
    let span = ((b2[0] - a2[0]).powi(2) + (b2[1] - a2[1]).powi(2)).sqrt();
    if span < 1e-4
        || !segment_blocked_by_obstacles(a2, b2, y, 1.75, radius, obstacles, active_scene)
    {
        return Some(vec![]);
    }
    if span > 60.0 {
        return None;
    }
    let pad = 4.5f32;
    let min_x = a2[0].min(b2[0]) - pad;
    let min_z = a2[1].min(b2[1]) - pad;
    let max_x = a2[0].max(b2[0]) + pad;
    let max_z = a2[1].max(b2[1]) + pad;
    let max_dim = (max_x - min_x).max(max_z - min_z);
    let cell = (max_dim / 64.0).max(0.15);
    let w = (((max_x - min_x) / cell).ceil() as u32 + 1).clamp(4, 80);
    let h = (((max_z - min_z) / cell).ceil() as u32 + 1).clamp(4, 80);
    let to_cell = |p: [f32; 2]| -> [i32; 2] {
        [
            (((p[0] - min_x) / cell).floor() as i32).clamp(0, w as i32 - 1),
            (((p[1] - min_z) / cell).floor() as i32).clamp(0, h as i32 - 1),
        ]
    };
    let to_world = |c: [i32; 2]| -> [f32; 2] {
        [
            min_x + (c[0] as f32 + 0.5) * cell,
            min_z + (c[1] as f32 + 0.5) * cell,
        ]
    };
    let sc = to_cell(a2);
    let gc = to_cell(b2);
    if sc == gc {
        return None;
    }
    let relevant: Vec<&Obstacle3D> = obstacles
        .iter()
        .filter(|o| {
            o.overlaps_y(y, 1.75)
                && o.active_for_scene(active_scene)
                && !point_in_expanded(a2, o, radius)
                && !point_in_expanded(b2, o, radius)
                && o.max[0] + radius >= min_x
                && o.min[0] - radius <= max_x
                && o.max[1] + radius >= min_z
                && o.min[1] - radius <= max_z
        })
        .collect();
    if relevant.is_empty() {
        return Some(vec![]);
    }
    let seg_hits_relevant = |p0: [f32; 2], p1: [f32; 2]| -> bool {
        relevant.iter().any(|o| {
            seg_hits_aabb_2d(
                p0,
                p1,
                [o.min[0] - radius, o.min[1] - radius],
                [o.max[0] + radius, o.max[1] + radius],
            )
        })
    };
    let mut grid = vec![true; (w * h) as usize];
    let min_half = cell * 0.51;
    for cz in 0..h as i32 {
        for cx in 0..w as i32 {
            if [cx, cz] == sc || [cx, cz] == gc {
                continue;
            }
            let p = to_world([cx, cz]);
            // Ensure ultra-thin walls (< cell) cannot slip between adjacent grid cell centers
            // without over-inflating wider walls or closing tight doorways.
            if relevant.iter().any(|o| {
                let cx_o = (o.min[0] + o.max[0]) * 0.5;
                let cz_o = (o.min[1] + o.max[1]) * 0.5;
                let hx = ((o.max[0] - o.min[0]) * 0.5 + radius).max(min_half);
                let hz = ((o.max[1] - o.min[1]) * 0.5 + radius).max(min_half);
                (p[0] - cx_o).abs() <= hx && (p[1] - cz_o).abs() <= hz
            }) {
                grid[cz as usize * w as usize + cx as usize] = false;
            }
        }
    }
    let mut search = crate::grid_search::GridSearch::new(w, h);
    search.begin(sc, gc, crate::grid_search::Neighbourhood::Eight);
    if search.run(6144, |i| grid[i]) != crate::grid_search::Progress::Found {
        return None;
    }
    let mut cells = Vec::new();
    search.path(&mut cells);
    if cells.len() <= 1 {
        return None;
    }
    // Convert grid path to world XZ points and string-pull against the exact `relevant`
    // obstacle set (never re-ignoring obstacles at intermediate waypoints).
    let mut pts: Vec<[f32; 2]> = Vec::with_capacity(cells.len() + 1);
    pts.push(a2);
    for &c in &cells[..cells.len().saturating_sub(1)] {
        pts.push(to_world(c));
    }
    pts.push(b2);
    let mut out = Vec::new();
    let mut anchor = 0usize;
    while anchor + 1 < pts.len() {
        let mut furthest = None;
        for cand in (anchor + 1)..pts.len() {
            if !seg_hits_relevant(pts[anchor], pts[cand]) {
                furthest = Some(cand);
            }
        }
        let next = furthest?;
        if next + 1 < pts.len() {
            let wp = pts[next];
            out.push([wp[0], y, wp[1]]);
        }
        anchor = next;
    }
    Some(out)
}

/// Self-contained navigable play area with its own bounds, 3D obstacles, entry & spots (`nav.areas`, G-16).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct NavArea {
    pub id: String,
    #[serde(default)]
    pub home: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scene: Option<String>,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub center: [f32; 3],
    pub bounds: Obstacle3D,
    #[serde(default)]
    pub obstacles: Vec<Obstacle3D>,
    #[serde(default)]
    pub entry: [f32; 3],
    #[serde(default)]
    pub entry_yaw: f32,
    #[serde(default)]
    pub spots: BTreeMap<String, [f32; 3]>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct NavAreas {
    #[serde(default)]
    pub areas: Vec<NavArea>,
}

impl NavAreas {
    pub fn is_empty(&self) -> bool {
        self.areas.is_empty()
    }

    pub fn validate(&self) -> Result<()> {
        ensure!(
            self.areas.len() <= MAX_AREAS,
            "nav.areas supports at most {MAX_AREAS} areas"
        );
        for a in &self.areas {
            crate::valid_id(&a.id)?;
            a.bounds.validate()?;
            ensure!(
                a.obstacles.len() <= MAX_AREA_OBSTACLES,
                "area '{}' supports at most {MAX_AREA_OBSTACLES} obstacles",
                a.id
            );
            for o in &a.obstacles {
                o.validate()?;
            }
        }
        Ok(())
    }

    pub fn area_at(&self, pos: [f32; 3], pad: f32) -> Option<&NavArea> {
        self.area_at_in(pos, pad, None)
    }

    pub fn area_at_in(
        &self,
        pos: [f32; 3],
        pad: f32,
        active_scene: Option<&str>,
    ) -> Option<&NavArea> {
        self.areas.iter().find(|a| {
            let scene_ok = match (&a.scene, active_scene) {
                (None, _) => true,
                (Some(want), Some(cur)) => want == cur,
                (Some(_), None) => false,
            };
            scene_ok
                && a.bounds.overlaps_y(pos[1], 1.75)
                && pos[0] >= a.bounds.min[0] - pad
                && pos[0] <= a.bounds.max[0] + pad
                && pos[2] >= a.bounds.min[1] - pad
                && pos[2] <= a.bounds.max[1] + pad
        })
    }

    pub fn by_id(&self, id: &str) -> Option<&NavArea> {
        self.areas.iter().find(|a| a.id == id)
    }

    /// Pushes `pos` out of 3D obstacles belonging to the area containing `pos`, clamped to that
    /// area's bounds. Leaves points outside all declared areas untouched.
    pub fn safe_floor_pos(&self, pos: [f32; 3], radius: f32, actor_height: f32) -> [f32; 3] {
        self.safe_floor_pos_in(pos, radius, actor_height, None)
    }

    pub fn safe_floor_pos_in(
        &self,
        pos: [f32; 3],
        radius: f32,
        actor_height: f32,
        active_scene: Option<&str>,
    ) -> [f32; 3] {
        let Some(area) = self.area_at_in(pos, 1.0, active_scene) else {
            return pos;
        };
        let mut p = [pos[0], pos[2]];
        let b = &area.bounds;
        p[0] = p[0].clamp(b.min[0] + radius, b.max[0] - radius);
        p[1] = p[1].clamp(b.min[1] + radius, b.max[1] - radius);
        for _ in 0..3 {
            for o in &area.obstacles {
                if !o.overlaps_y(pos[1], actor_height) || !o.active_for_scene(active_scene) {
                    continue;
                }
                p = crate::blocker::push_out(p, radius, &o.to_rect());
            }
            p[0] = p[0].clamp(b.min[0] + radius, b.max[0] - radius);
            p[1] = p[1].clamp(b.min[1] + radius, b.max[1] - radius);
        }
        [p[0], pos[1], p[1]]
    }
}

pub fn walkable_schema() -> Value {
    json!({
        "floors": "array of {id, y, min:[x,z], max:[x,z], scene?, area?, min_enter_y?, max_enter_y?}; up to 256",
        "ramps": "array of {id, min:[x,z], max:[x,z], start:[x,y,z], end:[x,y,z], max_step_delta?: 1.5, scene?, area?, approach?, landing?}; up to 256"
    })
}

pub fn zones_schema() -> Value {
    json!({
        "default_zone": "fallback zone id (default 'default')",
        "default_label": "fallback display label",
        "zones": "array of {id, label, min:[x,y,z], max:[x,y,z], scene?, tags?, priority?, spectate_yaw?}; up to 512"
    })
}

pub fn waypoints_schema() -> Value {
    json!({
        "nodes": "array of {id, pos:[x,y,z], floor_id?, zone_id?, tags?}; up to 1024",
        "edges": "array of {from, to, bidirectional?: true, cost_scale?: 1.0}; up to 4096"
    })
}

pub fn areas_schema() -> Value {
    json!({
        "areas": "array of {id, home?, scene?, label?, center?, bounds:{min,max,min_y?,max_y?}, obstacles?:[...], entry?, entry_yaw?, spots?:{name:[x,y,z]}}; up to 64"
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn walkable_surfaces_interpolates_ramp_and_snaps_floors() {
        let ws = WalkableSurfaces {
            floors: vec![
                FloorSurface {
                    id: "f1".into(),
                    y: 0.0,
                    min: [-20.0, -20.0],
                    max: [20.0, 35.0],
                    scene: None,
                    area: None,
                    min_enter_y: None,
                    max_enter_y: Some(3.39),
                },
                FloorSurface {
                    id: "f2".into(),
                    y: 4.2,
                    min: [-20.0, -20.0],
                    max: [20.0, 15.0],
                    scene: None,
                    area: None,
                    min_enter_y: Some(3.4),
                    max_enter_y: None,
                },
            ],
            ramps: vec![RampSurface {
                id: "east_stairs".into(),
                min: [8.15, 4.85],
                max: [11.25, 10.95],
                start: [9.65, 0.0, 10.80],
                end: [9.65, 4.2, 5.00],
                max_step_delta: 1.45,
                scene: None,
                area: None,
                approach: Some([9.65, 0.0, 11.15]),
                landing: Some([9.65, 4.2, 4.30]),
            }],
        };
        ws.validate().unwrap();
        // Halfway up the stairs (z = 7.9 -> t = 0.5 -> y = 2.1).
        let mid = ws.sample_elevation([9.65, 7.9], 2.0, None).unwrap();
        assert!((mid - 2.1).abs() < 1e-3, "{mid}");
        // Walking under stairs on 1F (prev_y = 0) at top z=5.0 stays on 1F (delta 4.2 > 1.45).
        let under = ws.sample_elevation([9.65, 5.0], 0.0, None).unwrap();
        assert!((under - 0.0).abs() < 1e-3, "{under}");
        // Stepping off top of stairs at prev_y = 4.0 snaps cleanly to 2F (y = 4.2).
        let top = ws.sample_elevation([9.65, 4.0], 4.0, None).unwrap();
        assert!((top - 4.2).abs() < 1e-3, "{top}");
    }

    #[test]
    fn zones_and_waypoints_route_across_floors() {
        let zones = NavZones {
            default_zone: "hall".into(),
            default_label: "Hall".into(),
            zones: vec![
                ZoneVolume {
                    id: "hq".into(),
                    label: "HQ".into(),
                    min: [-20.0, -1.0, -20.0],
                    max: [20.0, 10.0, 35.0],
                    scene: None,
                    tags: vec![],
                    priority: 0,
                    spectate_yaw: Some(0.72),
                },
                ZoneVolume {
                    id: "bath".into(),
                    label: "Bathhouse".into(),
                    min: [-4.4, -1.0, -17.0],
                    max: [2.2, 2.2, -8.0],
                    scene: None,
                    tags: vec!["bath".into()],
                    priority: 10,
                    spectate_yaw: Some(0.5),
                },
            ],
        };
        zones.validate().unwrap();
        assert_eq!(zones.zone_at([-1.0, 0.0, -11.0]).unwrap().id, "bath");
        assert_eq!(zones.zone_at([0.0, 0.0, 0.0]).unwrap().id, "hq");

        let wp = NavWaypoints {
            nodes: vec![
                WaypointNode {
                    id: "f1_foot".into(),
                    pos: [9.65, 0.0, 10.75],
                    floor_id: Some("f1".into()),
                    zone_id: None,
                    tags: vec!["stair".into()],
                },
                WaypointNode {
                    id: "f2_top".into(),
                    pos: [9.65, 4.2, 5.0],
                    floor_id: Some("f2".into()),
                    zone_id: None,
                    tags: vec!["stair".into()],
                },
                WaypointNode {
                    id: "f2_nw".into(),
                    pos: [-9.6, 4.2, -6.6],
                    floor_id: Some("f2".into()),
                    zone_id: None,
                    tags: vec!["corridor".into()],
                },
            ],
            edges: vec![
                WaypointEdge {
                    from: "f1_foot".into(),
                    to: "f2_top".into(),
                    bidirectional: true,
                    cost_scale: 1.0,
                },
                WaypointEdge {
                    from: "f2_top".into(),
                    to: "f2_nw".into(),
                    bidirectional: true,
                    cost_scale: 1.0,
                },
            ],
        };
        wp.validate().unwrap();
        let path = wp.find_path([0.0, 0.0, 5.0], [-14.0, 4.2, -5.0]);
        assert_eq!(path.len(), 3);
        assert!((path[0][1] - 0.0).abs() < 1e-3);
        assert!((path[2][1] - 4.2).abs() < 1e-3);
    }

    #[test]
    fn obstacle_aware_detour_routes_around_furniture_and_respects_height() {
        let furniture = vec![Obstacle3D {
            min: [-1.0, -1.0],
            max: [1.0, 1.0],
            min_y: Some(0.0),
            max_y: Some(1.5),
            scene: None,
        }];
        let start = [-3.0, 0.0, 0.0];
        let goal = [3.0, 0.0, 0.0];
        let detour = detour_around_obstacles(start, goal, 0.3, &furniture, None)
            .expect("reachable furniture detour must succeed");
        assert!(
            !detour.is_empty(),
            "blocked straight path must produce detour waypoints around furniture"
        );
        // Every leg of the smoothed path must clear the furniture obstacle.
        let mut chain = vec![start];
        chain.extend(detour);
        chain.push(goal);
        for leg in chain.windows(2) {
            assert!(
                !segment_blocked_by_obstacles(
                    [leg[0][0], leg[0][2]],
                    [leg[1][0], leg[1][2]],
                    0.0,
                    1.75,
                    0.25,
                    &furniture,
                    None
                ),
                "detour leg {leg:?} still clipped obstacle"
            );
        }
        // On 2F (y = 4.2) above the 1F furniture (max_y = 1.5), no detour is needed!
        assert_eq!(
            detour_around_obstacles([-3.0, 4.2, 0.0], [3.0, 4.2, 0.0], 0.3, &furniture, None),
            Some(vec![])
        );
    }

    #[test]
    fn unreachable_detour_cross_floor_and_ramp_area_y_filtering() {
        // 1. Sealed wall enclosure around goal => detour_around_obstacles returns None.
        let sealed = vec![
            Obstacle3D {
                min: [1.0, -2.0],
                max: [1.6, 2.0],
                min_y: Some(0.0),
                max_y: Some(3.0),
                scene: None,
            },
            Obstacle3D {
                min: [4.4, -2.0],
                max: [5.0, 2.0],
                min_y: Some(0.0),
                max_y: Some(3.0),
                scene: None,
            },
            Obstacle3D {
                min: [1.0, -2.0],
                max: [5.0, -1.4],
                min_y: Some(0.0),
                max_y: Some(3.0),
                scene: None,
            },
            Obstacle3D {
                min: [1.0, 1.4],
                max: [5.0, 2.0],
                min_y: Some(0.0),
                max_y: Some(3.0),
                scene: None,
            },
        ];
        assert!(
            detour_around_obstacles([-1.0, 0.0, 0.0], [3.0, 0.0, 0.0], 0.3, &sealed, None)
                .is_none(),
            "completely walled-off goal must return None instead of clipping straight through"
        );

        // 2. Disconnected cross-floor waypoint graph => route_3d returns None.
        let disconnected = NavWaypoints {
            nodes: vec![
                WaypointNode {
                    id: "f1".into(),
                    pos: [0.0, 0.0, 0.0],
                    floor_id: None,
                    zone_id: None,
                    tags: vec![],
                },
                WaypointNode {
                    id: "f2".into(),
                    pos: [0.0, 4.2, 0.0],
                    floor_id: None,
                    zone_id: None,
                    tags: vec![],
                },
            ],
            edges: vec![],
        };
        assert!(
            disconnected
                .route_3d([0.0, 0.0, 0.0], [0.0, 4.2, 0.0], 0.3, &[], None, None, None)
                .is_none(),
            "cross-floor route without connected waypoint edges must return None"
        );

        // 3. Cross-floor query with dy = 1.7 > 1.2 against a 1F-only waypoint graph must return None
        // (must not snap goal onto y=0 node within an oversized 1.8m tolerance).
        let f1_only = NavWaypoints {
            nodes: vec![
                WaypointNode {
                    id: "a".into(),
                    pos: [0.0, 0.0, 0.0],
                    floor_id: None,
                    zone_id: None,
                    tags: vec![],
                },
                WaypointNode {
                    id: "b".into(),
                    pos: [5.0, 0.0, 0.0],
                    floor_id: None,
                    zone_id: None,
                    tags: vec![],
                },
            ],
            edges: vec![WaypointEdge {
                from: "a".into(),
                to: "b".into(),
                bidirectional: true,
                cost_scale: 1.0,
            }],
        };
        assert!(
            f1_only
                .route_3d([0.0, 0.0, 0.0], [5.0, 1.7, 0.0], 0.3, &[], None, None, None)
                .is_none(),
            "cross-floor query without destination-floor node must return None"
        );

        // 4. Ultra-thin sealed enclosure (0.02m walls, radius=0.0) must not leak between grid centers.
        let thin_sealed = vec![
            Obstacle3D {
                min: [1.0, -2.0],
                max: [1.02, 2.0],
                min_y: Some(0.0),
                max_y: Some(3.0),
                scene: None,
            },
            Obstacle3D {
                min: [4.98, -2.0],
                max: [5.0, 2.0],
                min_y: Some(0.0),
                max_y: Some(3.0),
                scene: None,
            },
            Obstacle3D {
                min: [1.0, -2.0],
                max: [5.0, -1.98],
                min_y: Some(0.0),
                max_y: Some(3.0),
                scene: None,
            },
            Obstacle3D {
                min: [1.0, 1.98],
                max: [5.0, 2.0],
                min_y: Some(0.0),
                max_y: Some(3.0),
                scene: None,
            },
        ];
        assert!(
            detour_around_obstacles([-1.0, 0.0, 0.0], [3.0, 0.0, 0.0], 0.0, &thin_sealed, None)
                .is_none(),
            "thin walls must never leak between A* grid cell centers"
        );

        // 4b. Single midpoint waypoint node at y=1.0 must NOT satisfy a cross-floor 0m -> 2m route
        // without traversing any graph edge.
        let single_mid = NavWaypoints {
            nodes: vec![
                WaypointNode {
                    id: "mid".into(),
                    pos: [0.0, 1.0, 0.0],
                    floor_id: None,
                    zone_id: None,
                    tags: vec![],
                },
                WaypointNode {
                    id: "other".into(),
                    pos: [10.0, 1.0, 0.0],
                    floor_id: None,
                    zone_id: None,
                    tags: vec![],
                },
            ],
            edges: vec![WaypointEdge {
                from: "mid".into(),
                to: "other".into(),
                bidirectional: true,
                cost_scale: 1.0,
            }],
        };
        assert!(
            single_mid
                .route_3d([0.0, 0.0, 0.0], [0.0, 2.0, 0.0], 0.3, &[], None, None, None)
                .is_none(),
            "cross-floor query snapping both ends to one midpoint node must return None"
        );

        // 4c. Short 0.40m segment blocked by a wall must still be checked (not skipped via span < 0.45).
        let short_wall = vec![Obstacle3D {
            min: [0.18, -1.0],
            max: [0.22, 1.0],
            min_y: Some(0.0),
            max_y: Some(3.0),
            scene: None,
        }];
        let short_detour =
            detour_around_obstacles([0.0, 0.0, 0.0], [0.40, 0.0, 0.0], 0.05, &short_wall, None)
                .expect("short blocked segment around finite wall should detour");
        assert!(
            !short_detour.is_empty(),
            "0.40m blocked segment must not bypass obstacle check as empty direct path"
        );

        // 5. on_ramp_at filters by area and exact interpolated surface Y at XZ.
        let surfaces = WalkableSurfaces {
            floors: vec![],
            ramps: vec![RampSurface {
                id: "east_stairs".into(),
                min: [0.0, 0.0],
                max: [2.0, 8.0],
                start: [1.0, 0.0, 0.0],
                end: [1.0, 4.0, 8.0],
                max_step_delta: 0.5,
                scene: Some("hq".into()),
                area: Some("east_wing".into()),
                approach: None,
                landing: None,
            }],
        };
        // At z = 2.0 (t = 0.25), exact ramp Y is 1.0.
        assert!(surfaces.on_ramp_at([1.0, 2.0], 1.1, Some("hq"), Some("east_wing")));
        // Wrong area in same scene => false.
        assert!(!surfaces.on_ramp_at([1.0, 2.0], 1.1, Some("hq"), Some("west_wing")));
        // Same XZ, within global ramp [0..4] Y span, but 2.5m above the local surface (y=3.5 vs 1.0) => false!
        assert!(!surfaces.on_ramp_at([1.0, 2.0], 3.5, Some("hq"), Some("east_wing")));
    }

    #[test]
    fn tagged_parts_query_and_scene_exclusive_group_validation() {
        let mut w = crate::World::empty("parts_and_groups");
        w.capabilities.insert("render".into(), 1);
        let mut bed = crate::Entity::new("room/bed");
        bed.set(
            "core.transform",
            crate::Transform {
                position: [4.0, 4.2, -2.0],
                ..Default::default()
            },
        )
        .unwrap();
        bed.set(
            "render.mesh",
            crate::RenderMesh {
                parts: vec![crate::MeshPart {
                    transform: crate::Transform {
                        position: [0.0, 0.35, 0.0],
                        scale: [2.0, 0.7, 1.4],
                        ..Default::default()
                    },
                    color: [0.8, 0.7, 0.7],
                    emission: 0.0,
                    grid: false,
                    tags: vec!["bed".into(), "surface".into()],
                }],
            },
        )
        .unwrap();
        w.entities.push(bed);

        let reg = crate::Registry::core();
        let compiled = w.compile(&reg).unwrap();
        let beds = compiled.tagged_parts(Some("bed"));
        assert_eq!(beds.len(), 1);
        assert_eq!(beds[0].entity, "room/bed");
        // Top of mattress: entity y=4.2 + part y=0.35 + half height 0.35 = 4.9.
        assert!((beds[0].top_anchor[1] - 4.9).abs() < 1e-4, "{:?}", beds[0]);

        let mut sel = crate::local::Selection::all(crate::local::Collection::Entities);
        sel.part_tags = vec!["bed".into()];
        let hits = crate::local::matches(&w, &reg, &sel).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].0.id(), "room/bed");

        // Two initially active scenes sharing exclusive_group are rejected at compile time.
        w.scenes.push(crate::Scene {
            id: "a".into(),
            entities: vec![],
            active: true,
            environment: None,
            shadow_extent: None,
            shadow_distance: None,
            exclusive_group: Some("region".into()),
        });
        w.scenes.push(crate::Scene {
            id: "b".into(),
            entities: vec![],
            active: true,
            environment: None,
            shadow_extent: None,
            shadow_distance: None,
            exclusive_group: Some("region".into()),
        });
        assert!(w.compile(&reg).is_err());
        w.scenes[1].active = false;
        w.compile(&reg).unwrap();
    }
}
