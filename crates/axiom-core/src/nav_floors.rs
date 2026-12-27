//! Several storeys for navigation agents: the floors and ramps of `nav.walkable_surfaces` and the
//! links of `nav.link` (see docs/navigation.zh-TW.md).
//!
//! Floors above each other lie in different layers of the grid; floors of one height, or so far
//! apart that no cell of one touches the other, share one. A cell belongs to at most one floor;
//! those of none cannot be entered. Ramps and links are the only ways from a layer to another.
use crate::blocker::Rect2;
use crate::navigation::{NavGrid, MAX_WAYPOINTS, SNAP_DISTANCE};
use crate::spatial::{RampSurface, WalkableSurfaces};
use crate::CompiledEntity;
use anyhow::{ensure, Result};
use glam::{Mat4, Vec2, Vec3};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

pub const LINK: &str = "nav.link";
pub const MAX_NAV_LINKS: usize = 256;
pub const MAX_NAV_LAYERS: usize = 8;
pub const MAX_LINK_POINTS: usize = 8;
/// Heights (meters) that far apart are one level: people walk from one to the other.
pub const LEVEL: f32 = 0.3;
/// People need that much room (meters) above the ground.
const HEAD: f32 = 2.0;
/// How far (meters) the end of a link may be above or below its floor.
const END_REACH: f32 = 0.5;
/// No floor.
pub(crate) const NONE: u16 = u16::MAX;

/// `nav.link` component: a way that the floors do not show, such as a door that may be locked, a
/// ladder or a plank. Points are in the space of the entity.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct NavLink {
    pub from: [f32; 3],
    pub to: [f32; 3],
    /// Points in between.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub via: Vec<[f32; 3]>,
    #[serde(default = "yes")]
    pub both_ways: bool,
    /// How much longer than it is it counts when agents choose their way.
    #[serde(default = "one")]
    pub cost: f32,
    #[serde(default = "yes")]
    pub open: bool,
}

fn yes() -> bool {
    true
}
fn one() -> f32 {
    1.0
}

impl Default for NavLink {
    fn default() -> Self {
        Self {
            from: [0.0, 0.0, -1.0],
            to: [0.0, 0.0, 1.0],
            via: vec![],
            both_ways: true,
            cost: 1.0,
            open: true,
        }
    }
}

impl NavLink {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            self.via.len() <= MAX_LINK_POINTS,
            "nav.link takes at most {MAX_LINK_POINTS} via points"
        );
        let points = [&self.from, &self.to].into_iter().chain(&self.via);
        ensure!(
            points.flatten().all(|v| v.is_finite() && v.abs() <= 1000.0),
            "nav.link points must be within 1000 meters of the entity"
        );
        ensure!(self.from != self.to, "nav.link from and to must differ");
        ensure!(
            (1.0..=1000.0).contains(&self.cost),
            "nav.link cost must be 1..1000"
        );
        Ok(())
    }
}

pub fn link_schema() -> Value {
    json!({
        "about": "a way for nav.agent that the floors do not show: a door that may be locked (its doorway closed by a nav.blocker or collider), a ladder, a plank. Ramps of nav.walkable_surfaces are links already",
        "from": "[x,y,z] in the entity's own space", "to": "[x,y,z]; each end must be within 1.5 m of a floor and 0.5 m of its height",
        "via": format!("up to {MAX_LINK_POINTS} points in between; agents walk the straight parts, up and down too"),
        "both_ways": "bool, default true", "cost": "1..1000, default 1: how many times longer than it is it counts when agents choose their way",
        "open": "bool, default true; at runtime nav.open {id, open} (also with the ID of a ramp)",
        "requires": "a static entity (no mover, not under one). Works without nav.walkable_surfaces too, on the one ground there is then",
        "budget": format!("{MAX_NAV_LINKS} links and ramps per world")
    })
}

#[derive(Clone, Debug, PartialEq)]
pub struct Floor {
    pub id: String,
    pub y: f32,
    pub rect: Rect2,
    pub scene: Option<String>,
    pub layer: u32,
    /// Its obstacles: a part of `NavPlan::rects`.
    pub obstacles: std::ops::Range<usize>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Link {
    /// The entity with `nav.link`, or the ramp.
    pub id: String,
    pub scene: Option<String>,
    pub points: Vec<Vec3>,
    /// Of the first and of the last point.
    pub layers: [u32; 2],
    pub both_ways: bool,
    pub cost: f32,
    pub open: bool,
    pub ramp: Option<RampSurface>,
}

/// The storeys of a world; without `nav.walkable_surfaces` no floors and one layer.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Storeys {
    pub floors: Vec<Floor>,
    pub links: Vec<Link>,
    pub layers: u32,
    /// Ramps that end where no floor is.
    pub loose: Vec<String>,
}

fn invalid(path: String, message: String) -> anyhow::Error {
    crate::Diagnostic::error("invalid_nav", path, message)
}

fn within(rect: &Rect2, p: Vec2, reach: f32) -> bool {
    let (min, max) = (Vec2::from(rect.0), Vec2::from(rect.1));
    p.distance_squared(p.clamp(min, max)) <= reach * reach
}

/// How far along a ramp (0..1) `p` is, and how high it is there.
fn ramp_height(ramp: &RampSurface, p: Vec2) -> (f32, f32) {
    let (a, b) = (Vec3::from_array(ramp.start), Vec3::from_array(ramp.end));
    let flat = Vec2::new(b.x - a.x, b.z - a.z);
    let along = (p - Vec2::new(a.x, a.z)).dot(flat) / flat.length_squared();
    let along = along.clamp(0.0, 1.0);
    (along, a.y + (b.y - a.y) * along)
}

impl Link {
    /// What is still to be walked from the middle of a ramp to its last point or to its first.
    pub fn rest_of_ramp(&self, forward: bool) -> &[Vec3] {
        let ramp = self.ramp.as_ref();
        let start = usize::from(ramp.is_some_and(|r| r.approach.is_some()));
        if forward {
            &self.points[(start + 1).min(self.points.len() - 1)..]
        } else {
            &self.points[..=start]
        }
    }
}

impl Storeys {
    /// `cell` is the edge of a grid cell. Obstacles are filled in by the caller.
    pub fn plan(
        surfaces: Option<&WalkableSurfaces>,
        cell: f32,
        entities: &[CompiledEntity],
        matrix: impl Fn(usize) -> Mat4,
        moved: impl Fn(usize) -> bool,
    ) -> Result<Self> {
        let mut s = Self {
            layers: 1,
            ..Default::default()
        };
        for f in surfaces.iter().flat_map(|s| &s.floors) {
            s.floors.push(Floor {
                id: f.id.clone(),
                y: f.y,
                rect: (f.min, f.max),
                scene: f.scene.clone(),
                layer: 0,
                obstacles: 0..0,
            });
        }
        s.stack(cell)?;
        if !s.floors.is_empty() {
            for ramp in surfaces.iter().flat_map(|s| &s.ramps) {
                let points = [
                    ramp.approach,
                    Some(ramp.start),
                    Some(ramp.end),
                    ramp.landing,
                ];
                let points: Vec<_> = points.into_iter().flatten().map(Vec3::from).collect();
                let Ok(layers) = s.ends(&points) else {
                    s.loose.push(ramp.id.clone());
                    continue;
                };
                s.links.push(Link {
                    id: ramp.id.clone(),
                    scene: ramp.scene.clone(),
                    points,
                    layers,
                    both_ways: true,
                    cost: 1.0,
                    open: true,
                    ramp: Some(ramp.clone()),
                });
            }
        }
        for (slot, e) in entities.iter().enumerate() {
            let Some(v) = e.components.get(LINK) else {
                continue;
            };
            let at = |field: &str| {
                let id = crate::local::escape(&e.id);
                format!("/entities/@{id}/components/{LINK}{field}")
            };
            let def: NavLink = serde_json::from_value(v.clone())?;
            if e.transform.is_none() || moved(slot) {
                let why = "needs a core.transform that no system moves";
                return Err(invalid(at(""), format!("{LINK} on {} {why}", e.id)));
            }
            let m = matrix(slot);
            let points = std::iter::once(&def.from)
                .chain(&def.via)
                .chain([&def.to])
                .map(|p| m.transform_point3(Vec3::from_array(*p)))
                .collect::<Vec<_>>();
            let layers = s.ends(&points).map_err(|(first, message)| {
                let field = if first { "/from" } else { "/to" };
                invalid(at(field), format!("{}: {message}", e.id))
            })?;
            s.links.push(Link {
                id: e.id.clone(),
                scene: None,
                points,
                layers,
                both_ways: def.both_ways,
                cost: def.cost,
                open: def.open,
                ramp: None,
            });
        }
        if s.floors.is_empty() {
            // On the one ground there is then, agents keep their height.
            for p in s.links.iter_mut().flat_map(|l| &mut l.points) {
                p.y = 0.0;
            }
        }
        if s.links.len() > MAX_NAV_LINKS {
            return Err(crate::Diagnostic::error(
                "nav_budget",
                "/entities",
                format!("more than {MAX_NAV_LINKS} ramps and {LINK} components"),
            ));
        }
        Ok(s)
    }

    /// Gives every floor a layer in which it touches no floor of another height.
    fn stack(&mut self, cell: f32) -> Result<()> {
        let apart = |a: &Rect2, b: &Rect2| {
            let gap = |i: usize| (a.0[i] - b.1[i]).max(b.0[i] - a.1[i]);
            gap(0).max(gap(1)) >= 2.0 * cell
        };
        let mut order: Vec<_> = (0..self.floors.len()).collect();
        order.sort_by(|&a, &b| self.floors[a].y.total_cmp(&self.floors[b].y));
        let mut layers: Vec<Vec<usize>> = vec![];
        for i in order {
            let f = &self.floors[i];
            let fits = |members: &Vec<usize>| {
                members.iter().all(|&m| {
                    let other = &self.floors[m];
                    (other.y - f.y).abs() <= LEVEL || apart(&other.rect, &f.rect)
                })
            };
            let layer = layers.iter().position(fits).unwrap_or(layers.len());
            if layer == layers.len() {
                layers.push(vec![]);
            }
            layers[layer].push(i);
            self.floors[i].layer = layer as u32;
        }
        if layers.len() > MAX_NAV_LAYERS {
            return Err(crate::Diagnostic::error(
                "nav_budget",
                "/resources/nav.walkable_surfaces",
                format!(
                    "agents walk on at most {MAX_NAV_LAYERS} storeys above each other, not {}",
                    layers.len()
                ),
            ));
        }
        self.layers = layers.len().max(1) as u32;
        Ok(())
    }

    /// The layers of the floors at both ends, or which end (the first?) has none and why.
    fn ends(&self, points: &[Vec3]) -> Result<[u32; 2], (bool, String)> {
        if self.floors.is_empty() {
            return Ok([0, 0]);
        }
        let floor = |p: Vec3| {
            let near = self.floors.iter().filter(|f| {
                (f.y - p.y).abs() <= END_REACH
                    && within(&f.rect, Vec2::new(p.x, p.z), SNAP_DISTANCE)
            });
            let height = |f: &&Floor| (f.y - p.y).abs();
            near.min_by(|a, b| height(a).total_cmp(&height(b)))
                .map(|f| f.layer)
                .ok_or_else(|| {
                    format!(
                        "no floor of nav.walkable_surfaces within {SNAP_DISTANCE} m of ({:.2}, {:.2}, {:.2}) and {END_REACH} m of its height",
                        p.x, p.y, p.z
                    )
                })
        };
        Ok([
            floor(points[0]).map_err(|e| (true, e))?,
            floor(points[points.len() - 1]).map_err(|e| (false, e))?,
        ])
    }

    /// Whether agents have to mind heights at all.
    pub fn flat(&self) -> bool {
        self.floors.is_empty()
    }

    /// The rectangle all floors lie in.
    pub fn bounds(&self) -> Option<(Vec2, Vec2)> {
        let rects = self.floors.iter().map(|f| f.rect);
        let rects = rects.map(|(a, b)| (Vec2::from(a), Vec2::from(b)));
        rects.reduce(|(a, b), (c, d)| (a.min(c), b.max(d)))
    }

    /// The floor somebody at `p` stands on or is above: the highest that is not above `p` (by more
    /// than half a meter), else the lowest. Where there is none, one close by.
    pub fn floor_at(&self, p: Vec3, closed: &[bool]) -> Option<usize> {
        let xz = Vec2::new(p.x, p.z);
        let find = |reach: f32| {
            let here = (0..self.floors.len()).filter(|&i| {
                !closed.get(i).copied().unwrap_or(false) && within(&self.floors[i].rect, xz, reach)
            });
            let y = |i: usize| self.floors[i].y;
            here.min_by(|&a, &b| {
                let above = |i: usize| y(i) > p.y + END_REACH;
                let order = above(a).cmp(&above(b));
                order.then_with(|| {
                    let (a, b) = if above(a) { (a, b) } else { (b, a) };
                    y(a).total_cmp(&y(b))
                })
            })
        };
        find(0.0).or_else(|| find(SNAP_DISTANCE))
    }

    /// The ramp that somebody at `p` is on, at most `up` above it: its link, whether the last of
    /// its points is nearer than the first, and how high the ramp is there. Where it is level
    /// with a floor, they are on that.
    pub fn ramp_at(&self, p: Vec3, up: f32, closed: &[bool]) -> Option<(usize, bool, f32)> {
        let xz = Vec2::new(p.x, p.z);
        let on = self.links.iter().enumerate().filter_map(|(k, link)| {
            let ramp = link.ramp.as_ref()?;
            if !within(&(ramp.min, ramp.max), xz, 0.0) {
                return None;
            }
            let (along, height) = ramp_height(ramp, xz);
            ((-END_REACH..=up).contains(&(p.y - height))).then_some((k, along > 0.5, height))
        });
        let off = |h: f32| (p.y - h).abs();
        let (k, upper, height) = on.min_by(|a, b| off(a.2).total_cmp(&off(b.2)))?;
        let floor = self.floor_at(p, closed).map(|f| self.floors[f].y);
        let level = floor.is_some_and(|y| (y - height).abs() <= LEVEL);
        (!level).then_some((k, upper, height))
    }

    /// Marks the cells of every layer with their floor; those of none are `NONE`.
    pub(crate) fn raster(&self, spec: &crate::navigation::GridSpec) -> Vec<u16> {
        if self.floors.is_empty() {
            return vec![];
        }
        let mut cells = vec![NONE; spec.cells()];
        for (i, f) in self.floors.iter().enumerate() {
            spec.each_cell(f.rect, |c, index| {
                let p = spec.center(c);
                let at = &mut cells[f.layer as usize * spec.plane() + index];
                let higher = *at == NONE || self.floors[*at as usize].y < f.y;
                if within(&f.rect, p, 0.0) && higher {
                    *at = i as u16;
                }
            });
        }
        cells
    }

    /// Calls `block` with the cells that a ramp takes from the floors: those it has too little
    /// room above (its stairs stand there), and those of the opening it comes up through.
    pub(crate) fn ramp_cells(
        &self,
        spec: &crate::navigation::GridSpec,
        floor_of: &[u16],
        mut block: impl FnMut(usize),
    ) {
        for ramp in self.links.iter().filter_map(|l| l.ramp.as_ref()) {
            let top = ramp.start[1].max(ramp.end[1]);
            spec.each_cell((ramp.min, ramp.max), |c, index| {
                let p = spec.center(c);
                if !within(&(ramp.min, ramp.max), p, 0.0) {
                    return;
                }
                let height = ramp_height(ramp, p).1;
                for layer in 0..self.layers as usize {
                    let i = layer * spec.plane() + index;
                    if floor_of[i] == NONE {
                        continue;
                    }
                    let over = height - self.floors[floor_of[i] as usize].y;
                    let ends_here = (top - self.floors[floor_of[i] as usize].y).abs() <= LEVEL;
                    let stairs = over > LEVEL && over < HEAD;
                    let opening = over < -LEVEL && (ends_here || over > -HEAD);
                    if stairs || opening {
                        block(i);
                    }
                }
            });
        }
    }
}

/// A place on the way of an agent.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Waypoint {
    /// Without floors `y` is 0 and means nothing.
    pub at: Vec3,
    /// The link that leads there, and whether it is walked from its first point to its last.
    pub link: Option<(u16, bool)>,
}

/// A way through a link for agents of some width: from cell to cell.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LinkEnd {
    pub from: u32,
    pub to: u32,
    pub cost: u32,
    pub link: u16,
    pub forward: bool,
}

/// The grid as one agent sees it.
#[derive(Clone, Copy)]
pub struct Walker<'a> {
    pub grid: &'a NavGrid,
    pub threshold: u16,
    /// By floor; what it does not name is open.
    pub closed: &'a [bool],
}

impl Walker<'_> {
    pub fn walkable(&self, index: usize) -> bool {
        self.grid.walkable(index, self.threshold)
            && (self.grid.floor_of(index))
                .is_none_or(|f| !self.closed.get(f).copied().unwrap_or(false))
    }

    pub fn walkable_cell(&self, layer: u32, c: [i32; 2]) -> bool {
        let spec = &self.grid.spec;
        spec.index(c)
            .is_some_and(|i| self.walkable(layer as usize * spec.plane() + i))
    }
}

/// Buffers of [`route`].
#[derive(Default)]
pub struct RouteScratch {
    cells: Vec<[i32; 2]>,
    corners: Vec<Vec2>,
}

/// Turns a cell path into waypoints: parts on a floor are straightened, links walked point by
/// point. `path` holds the cells after that of `start`, up to that of `goal`. Returns the work
/// spent on it, `Err` when there would be more than `MAX_WAYPOINTS`.
#[allow(clippy::too_many_arguments)]
pub fn route(
    walker: &Walker,
    open: &dyn Fn(&LinkEnd) -> bool,
    ends: &[LinkEnd],
    (start, start_index): (Vec2, usize),
    path: &[u32],
    goal: Vec2,
    max_work: usize,
    scratch: &mut RouteScratch,
    out: &mut Vec<Waypoint>,
) -> Result<usize, usize> {
    let grid = walker.grid;
    let spec = &grid.spec;
    let layer = |i: usize| (i / spec.plane()) as u32;
    let mut work = 0;
    let (mut start, mut here) = (start, start_index);
    scratch.cells.clear();
    for &next in path {
        let next = next as usize;
        let (a, b) = (spec.cell_at(here), spec.cell_at(next));
        let beside = (a[0] - b[0]).abs() <= 1 && (a[1] - b[1]).abs() <= 1;
        if layer(here) == layer(next) && beside {
            scratch.cells.push(b);
            here = next;
            continue;
        }
        let by = links_from(ends, here).filter(|e| e.to == next as u32 && open(e));
        // The search came this way, so there is one.
        let Some(end) = by.min_by_key(|e| e.cost) else {
            return Err(work);
        };
        work += crate::navigation::straighten(
            walker,
            layer(here),
            (start, &scratch.cells, spec.center(a)),
            max_work.saturating_sub(work),
            &mut scratch.corners,
            out,
        )
        .map_err(|more| work + more)?;
        let points = grid.storeys.links[end.link as usize].points.iter().copied();
        let link = Some((end.link, end.forward));
        let after = Vec3::new(spec.center(b).x, grid.height(next), spec.center(b).y);
        if end.forward {
            out.extend(points.map(|at| Waypoint { at, link }));
        } else {
            out.extend(points.rev().map(|at| Waypoint { at, link }));
        }
        out.push(Waypoint { at: after, link });
        if out.len() > MAX_WAYPOINTS {
            return Err(work);
        }
        start = spec.center(b);
        here = next;
        scratch.cells.clear();
    }
    work += crate::navigation::straighten(
        walker,
        layer(here),
        (start, &scratch.cells, goal),
        max_work.saturating_sub(work),
        &mut scratch.corners,
        out,
    )
    .map_err(|more| work + more)?;
    Ok(work)
}

/// The links that start at a cell.
pub fn links_from(ends: &[LinkEnd], index: usize) -> impl Iterator<Item = &LinkEnd> {
    let first = ends.partition_point(|e| (e.from as usize) < index);
    ends[first..]
        .iter()
        .take_while(move |e| e.from as usize == index)
}

impl NavGrid {
    /// Where agents of one width enter and leave the links, sorted by cell. A link with no room
    /// for them at an end is missing.
    pub fn link_ends(&self, threshold: u16) -> Vec<LinkEnd> {
        let walker = Walker {
            grid: self,
            threshold,
            closed: &[],
        };
        let mut all = vec![];
        for (k, link) in self.storeys.links.iter().enumerate() {
            let xz = |p: Vec3| Vec2::new(p.x, p.z);
            let (first, last) = (link.points[0], link.points[link.points.len() - 1]);
            let a = walker.nearest(link.layers[0], xz(first)).0;
            let b = walker.nearest(link.layers[1], xz(last)).0;
            let (Some(a), Some(b)) = (a, b) else { continue };
            let spec = &self.spec;
            let (ca, cb) = (spec.cell_at(a), spec.cell_at(b));
            let mut length = spec.center(ca).distance(xz(first));
            length += spec.center(cb).distance(xz(last));
            length += link
                .points
                .windows(2)
                .map(|w| w[0].distance(w[1]))
                .sum::<f32>();
            let (dx, dz) = (
                (ca[0] - cb[0]).unsigned_abs(),
                (ca[1] - cb[1]).unsigned_abs(),
            );
            // What the search counts on for the distance.
            let least = 10 * dx.max(dz) + 4 * dx.min(dz);
            let cost = ((length / spec.cell * 10.0 * link.cost).min(1e8) as u32).max(least);
            let mut add = |from: usize, to: usize, forward: bool| {
                all.push(LinkEnd {
                    from: from as u32,
                    to: to as u32,
                    cost,
                    link: k as u16,
                    forward,
                })
            };
            add(a, b, true);
            if link.both_ways {
                add(b, a, false);
            }
        }
        all.sort_by_key(|e| (e.from, e.link));
        all
    }
}
