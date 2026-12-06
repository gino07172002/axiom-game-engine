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
use std::collections::BTreeMap;

const ACTOR_HEIGHT: f32 = 1.75;
const MAX_EXIT_CANDIDATES: usize = 64;

pub(super) struct Navigation {
    surfaces: WalkableSurfaces,
    areas: NavAreas,
    pub(super) obstacles: Vec<Obstacle>,
    scene_indices: BTreeMap<String, usize>,
    obstacle_scenes: Vec<Option<usize>>,
    // Scene validation limits the world to 128 scenes.
    active_scenes: u128,
    requested_scenes: u128,
    pub(super) hero_y: f32,
}

fn requested_scenes(state: &RuntimeState) -> u128 {
    let flags = state
        .scene_active_override
        .as_deref()
        .or_else(|| state.gameplay.as_ref().map(|g| g.active.as_slice()));
    state
        .compiled
        .source
        .scenes
        .iter()
        .enumerate()
        .fold(0, |mask, (i, scene)| {
            let active = flags
                .and_then(|flags| flags.get(i))
                .copied()
                .unwrap_or(scene.active);
            mask | (u128::from(active) << i)
        })
}

fn scene_enabled(scenes: u128, index: usize) -> bool {
    scenes & (1 << index) != 0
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
        let scene_indices: BTreeMap<_, _> = source
            .scenes
            .iter()
            .enumerate()
            .map(|(i, scene)| (scene.id.clone(), i))
            .collect();
        let obstacle_scenes = obstacles
            .iter()
            .map(|o| o.scene.as_ref().map(|id| scene_indices[id]))
            .collect();
        let mut navigation = Self {
            surfaces,
            areas,
            obstacles,
            scene_indices,
            obstacle_scenes,
            active_scenes: 0,
            requested_scenes: 0,
            hero_y,
        };
        ensure!(
            navigation.prepare(sim, state),
            "no safe action actor placement near the authored start"
        );
        Ok(Some(navigation))
    }

    fn sample(&self, p: Vec2, prev_y: f32, scenes: u128) -> Option<f32> {
        let active = |id: &str| {
            self.scene_indices
                .get(id)
                .is_some_and(|&i| scene_enabled(scenes, i))
        };
        self.surfaces
            .sample_elevation_where(p.to_array(), prev_y, |scene, area| {
                scene.is_none_or(active)
                    && area.is_none_or(|id| {
                        self.areas.by_id(id).is_some_and(|area| {
                            area.scene.as_deref().is_none_or(active)
                                && area.bounds.overlaps_y(prev_y, ACTOR_HEIGHT)
                                && p.cmpge(Vec2::from_array(area.bounds.min)).all()
                                && p.cmple(Vec2::from_array(area.bounds.max)).all()
                        })
                    })
            })
    }

    fn active_obstacles(&self, scenes: u128) -> impl Iterator<Item = &Obstacle> {
        self.obstacles
            .iter()
            .zip(&self.obstacle_scenes)
            .filter_map(move |(o, scene)| {
                scene.is_none_or(|i| scene_enabled(scenes, i)).then_some(o)
            })
    }

    fn blockers(&self, y: f32, scenes: u128) -> impl Iterator<Item = &Obstacle> {
        self.active_obstacles(scenes)
            .filter(move |o| o.overlaps_y(y, ACTOR_HEIGHT))
    }

    fn project_obstacles(&self, obstacles: &mut Vec<Obstacle>, y: f32) {
        obstacles.clear();
        obstacles.reserve(self.obstacles.len());
        obstacles.extend(
            self.blockers(y, self.active_scenes)
                .map(|o| Obstacle::planar(o.min, o.max)),
        );
    }

    /// Construction and reload must validate placement before publishing the runtime.
    pub(super) fn prepare(&mut self, sim: &mut Simulation, state: &RuntimeState) -> bool {
        self.requested_scenes = requested_scenes(state);
        self.try_scenes(sim, self.requested_scenes)
    }

    pub(super) fn update_scenes(&mut self, sim: &mut Simulation, state: &RuntimeState) {
        let scenes = requested_scenes(state);
        if scenes != self.requested_scenes {
            // A rejected configuration is tried once. Keep the previous projections and
            // surfaces until the request changes.
            self.requested_scenes = scenes;
            if scenes != self.active_scenes {
                self.try_scenes(sim, scenes);
            }
        }
    }

    pub(super) fn scene_placement_blocked(&self) -> bool {
        self.requested_scenes != self.active_scenes
    }

    fn try_scenes(&mut self, sim: &mut Simulation, scenes: u128) -> bool {
        if !sim.actors.iter().enumerate().all(|(i, actor)| {
            i == sim.hero
                || walkable_with(
                    &sim.session.bounds,
                    self.blockers(0.0, scenes),
                    actor.position,
                    actor.def.radius,
                )
        }) {
            return false;
        }
        let Some((position, y)) = self.find_placement(sim, scenes) else {
            return false;
        };
        self.active_scenes = scenes;
        self.hero_y = y;
        sim.actors[sim.hero].position = position;
        if let Some(scene) = &mut sim.combat {
            scene.set_position(&sim.actors[sim.hero].id, position);
        }
        self.project_obstacles(&mut sim.session.obstacles, y);
        self.project_obstacles(sim.ground_obstacles.get_or_insert_default(), 0.0);
        true
    }

    fn find_placement(&self, sim: &Simulation, scenes: u128) -> Option<(Vec2, f32)> {
        let hero = &sim.actors[sim.hero];
        let current = hero.position;
        let radius = hero.def.radius;
        let sample = |p| self.sample(p, self.hero_y, scenes);
        let ground = sample(current);
        let clear = |p, y| {
            walkable_with(&sim.session.bounds, self.blockers(y, scenes), p, radius)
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
        if clear(current, ground.unwrap_or(self.hero_y)) {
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
                let exits = self.blockers(y, scenes).filter_map(|o| {
                    let rect = (o.min, o.max);
                    let pushed = Vec2::from_array(push_out(p.to_array(), clearance, &rect));
                    (pushed != p).then_some([
                        pushed,
                        Vec2::new(o.min[0] - clearance, p.y),
                        Vec2::new(o.max[0] + clearance, p.y),
                        Vec2::new(p.x, o.min[1] - clearance),
                        Vec2::new(p.x, o.max[1] + clearance),
                    ])
                });
                for candidate in exits.flatten().take(MAX_EXIT_CANDIDATES) {
                    consider(candidate.clamp(lo, hi));
                }
                // Adjacent rectangles can invalidate individual exits. Try successive push-outs.
                let mut pushed = p;
                for _ in 0..4 {
                    for o in self.blockers(sample(pushed).unwrap_or(y), scenes) {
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
        }
    }

    pub(super) fn move_hero(&mut self, session: &mut Session, proposed: Vec2, radius: f32) -> bool {
        let y = self
            .sample(proposed, self.hero_y, self.active_scenes)
            .unwrap_or(self.hero_y);
        if !walkable_with(
            &session.bounds,
            self.blockers(y, self.active_scenes),
            proposed,
            radius,
        ) {
            return false;
        }
        if self.hero_y != y {
            self.hero_y = y;
            self.project_obstacles(&mut session.obstacles, y);
        }
        true
    }

    pub(super) fn clamp_camera(&self, target: Vec3, eye: Vec3) -> Vec3 {
        let delta = eye - target;
        let len = delta.length();
        if len == 0.0 {
            return eye;
        }
        let nearest = self
            .active_obstacles(self.active_scenes)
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
