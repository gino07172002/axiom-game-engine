use crate::world::RuntimeState;
use anyhow::{ensure, Result};
use axiom_action::{
    simulation::{walkable_with, Simulation},
    Obstacle, Session,
};
use axiom_core::{
    blocker::push_out,
    spatial::{NavAreas, WalkableSurfaces, AREAS, WALKABLE_SURFACES},
};
use glam::{Vec2, Vec3};

const HERO_HEIGHT: f32 = 1.75;

pub(super) struct Navigation {
    surfaces: WalkableSurfaces,
    areas: NavAreas,
    pub(super) obstacles: Vec<Obstacle>,
    pub(super) hero_y: f32,
}

pub(super) fn active_scenes(state: &RuntimeState) -> impl Fn(&str) -> bool + '_ {
    let flags = state
        .scene_active_override
        .as_deref()
        .or_else(|| state.gameplay.as_ref().map(|g| g.active.as_slice()));
    move |id| {
        state
            .compiled
            .source
            .scenes
            .iter()
            .enumerate()
            .any(|(i, scene)| {
                scene.id == id
                    && flags
                        .and_then(|flags| flags.get(i))
                        .copied()
                        .unwrap_or(scene.active)
            })
    }
}

impl Navigation {
    pub(super) fn new(sim: &mut Simulation, state: &RuntimeState) -> Result<Option<Self>> {
        let source = &state.compiled.source;
        let surfaces: WalkableSurfaces = if source.resources.contains_key(WALKABLE_SURFACES) {
            source.resource(WALKABLE_SURFACES)?
        } else {
            WalkableSurfaces::default()
        };
        if surfaces.is_empty() && sim.session.obstacles.iter().all(Obstacle::is_planar) {
            return Ok(None);
        }
        let areas = if source.resources.contains_key(AREAS) {
            source.resource(AREAS)?
        } else {
            NavAreas::default()
        };
        let hero = &sim.actors[sim.hero];
        let hero_y = state.transforms[state.compiled.indices[&hero.id]]
            .as_ref()
            .unwrap()
            .position[1];
        let obstacles = std::mem::take(&mut sim.session.obstacles);
        sim.session.obstacles.reserve(obstacles.len());
        let mut navigation = Self {
            surfaces,
            areas,
            obstacles,
            hero_y,
        };
        ensure!(
            navigation.prepare(sim, &active_scenes(state)),
            "no safe action hero placement near the authored start"
        );
        Ok(Some(navigation))
    }

    fn sample(&self, p: Vec2, prev_y: f32, active: &impl Fn(&str) -> bool) -> Option<f32> {
        self.surfaces
            .sample_elevation_where(p.to_array(), prev_y, |scene, area| {
                scene.is_none_or(active)
                    && area.is_none_or(|id| {
                        self.areas.by_id(id).is_some_and(|area| {
                            area.scene.as_deref().is_none_or(active)
                                && area.bounds.overlaps_y(prev_y, HERO_HEIGHT)
                                && p.cmpge(Vec2::from_array(area.bounds.min)).all()
                                && p.cmple(Vec2::from_array(area.bounds.max)).all()
                        })
                    })
            })
    }

    fn blockers<'a>(
        &'a self,
        y: f32,
        active: &'a impl Fn(&str) -> bool,
    ) -> impl Iterator<Item = &'a Obstacle> {
        self.obstacles
            .iter()
            .filter(move |o| o.overlaps_y(y, HERO_HEIGHT) && o.scene.as_deref().is_none_or(active))
    }

    fn refresh(&self, session: &mut Session, active: &impl Fn(&str) -> bool) {
        session.obstacles.clear();
        session.obstacles.extend(
            self.blockers(self.hero_y, active)
                .map(|o| Obstacle::planar(o.min, o.max)),
        );
    }

    /// Resamples the current position for scene changes and repairs a blocked placement.
    pub(super) fn prepare(&mut self, sim: &mut Simulation, active: &impl Fn(&str) -> bool) -> bool {
        let hero = &sim.actors[sim.hero];
        let current = hero.position;
        let radius = hero.def.radius;
        let sample = |p| self.sample(p, self.hero_y, active);
        let ground = sample(current);
        let clear = |p, y| {
            walkable_with(&sim.session.bounds, self.blockers(y, active), p, radius)
                && sim.actors.iter().enumerate().all(|(i, actor)| {
                    i == sim.hero
                        || actor.health <= 0.0
                        || p.distance_squared(actor.position) + 1e-6
                            >= (radius + actor.def.radius).powi(2)
                })
                && sim
                    .combat
                    .as_ref()
                    .is_none_or(|scene| scene.clear(&hero.id, p, radius))
        };
        let placement = if clear(current, ground.unwrap_or(self.hero_y)) {
            Some((current, ground.unwrap_or(self.hero_y)))
        } else {
            let mut nearest = None;
            let mut distance = f32::INFINITY;
            let mut consider = |p| {
                let d = current.distance_squared(p);
                if d >= distance {
                    return;
                }
                let y = sample(p);
                if ground.is_some() && y.is_none() {
                    return;
                }
                let y = y.unwrap_or(self.hero_y);
                if clear(p, y) {
                    nearest = Some((p, y));
                    distance = d;
                }
            };
            let lo = Vec2::from_array(sim.session.bounds.min) + Vec2::splat(radius);
            let hi = Vec2::from_array(sim.session.bounds.max) - Vec2::splat(radius);
            if lo.cmple(hi).all() {
                let p = current.clamp(lo, hi);
                consider(p);
                let clearance = radius + 0.0001;
                let y = ground.unwrap_or(self.hero_y);
                for o in self.blockers(y, active) {
                    let rect = (o.min, o.max);
                    let pushed = Vec2::from_array(push_out(p.to_array(), clearance, &rect));
                    if pushed != p {
                        for candidate in [
                            pushed,
                            Vec2::new(o.min[0] - clearance, p.y),
                            Vec2::new(o.max[0] + clearance, p.y),
                            Vec2::new(p.x, o.min[1] - clearance),
                            Vec2::new(p.x, o.max[1] + clearance),
                        ] {
                            consider(candidate.clamp(lo, hi));
                        }
                    }
                }
                // Adjacent rectangles can invalidate individual exits. Try successive push-outs.
                let mut pushed = p;
                for _ in 0..4 {
                    for o in self.blockers(sample(pushed).unwrap_or(y), active) {
                        pushed = Vec2::from_array(push_out(
                            pushed.to_array(),
                            clearance,
                            &(o.min, o.max),
                        ))
                        .clamp(lo, hi);
                    }
                    consider(pushed);
                }
            }
            nearest
        };
        if let Some((position, y)) = placement {
            self.hero_y = y;
            sim.actors[sim.hero].position = position;
            if let Some(scene) = &mut sim.combat {
                scene.set_position(&sim.actors[sim.hero].id, position);
            }
        }
        self.refresh(&mut sim.session, active);
        placement.is_some()
    }

    pub(super) fn move_hero(
        &mut self,
        session: &mut Session,
        proposed: Vec2,
        radius: f32,
        active: &impl Fn(&str) -> bool,
    ) -> bool {
        let y = self
            .sample(proposed, self.hero_y, active)
            .unwrap_or(self.hero_y);
        if !walkable_with(&session.bounds, self.blockers(y, active), proposed, radius) {
            return false;
        }
        if self.hero_y != y {
            self.hero_y = y;
            self.refresh(session, active);
        }
        true
    }

    pub(super) fn clamp_camera(
        &self,
        target: Vec3,
        eye: Vec3,
        active: &impl Fn(&str) -> bool,
    ) -> Vec3 {
        let delta = eye - target;
        let len = delta.length();
        if len == 0.0 {
            return eye;
        }
        let nearest = self
            .obstacles
            .iter()
            .filter(|o| o.scene.as_deref().is_none_or(active))
            .filter_map(|o| wall_entry(o, target, delta))
            .min_by(f32::total_cmp);
        nearest.map_or(eye, |t| target + delta * (t - 0.08 / len).max(0.0))
    }
}

fn wall_entry(o: &Obstacle, origin: Vec3, delta: Vec3) -> Option<f32> {
    let mut enter = 0.0_f32;
    let mut exit = 1.0_f32;
    for (start, d, lo, hi) in [
        (origin.x, delta.x, o.min[0], o.max[0]),
        (
            origin.y,
            delta.y,
            o.min_y.unwrap_or(f32::NEG_INFINITY),
            o.max_y.unwrap_or(f32::INFINITY),
        ),
        (origin.z, delta.z, o.min[1], o.max[1]),
    ] {
        if d == 0.0 {
            if start < lo || start > hi {
                return None;
            }
        } else {
            let a = (lo - start) / d;
            let b = (hi - start) / d;
            enter = enter.max(a.min(b));
            exit = exit.min(a.max(b));
            if enter > exit {
                return None;
            }
        }
    }
    Some(enter)
}
