use crate::*;
use glam::Vec2;
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;

const DT: f32 = 1.0 / 120.0;
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Active {
    pub ability: String,
    pub started: u64,
    attempted: BTreeSet<String>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Buffered {
    kind: Kind,
    direction: Vec2,
    expires: u64,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Actor {
    pub id: String,
    pub def: ActorDef,
    pub position: Vec2,
    pub yaw: f32,
    pub health: f32,
    pub max_health: f32,
    pub stamina: f32,
    pub active: Option<Active>,
    pub cooldowns: BTreeMap<String, u64>,
    buffered: Option<Buffered>,
    pub moving: bool,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Event {
    pub seq: u64,
    pub tick: u64,
    pub actor: String,
    pub kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Stats {
    pub hits: u64,
    pub dodged: u64,
    pub attacks: u64,
    pub rolls: u64,
    pub chains: u64,
    pub denied: u64,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Simulation {
    pub session: Session,
    /// Spatial sessions project obstacles separately for actors whose feet stay at Y = 0.
    pub ground_obstacles: Option<Vec<Obstacle>>,
    pub library: Library,
    pub actors: Vec<Actor>,
    pub hero: usize,
    pub target: Option<usize>,
    pub tick: u64,
    pub stats: Stats,
    pub trace: VecDeque<Event>,
    pub events: Vec<Event>,
    sequence: u64,
    #[serde(skip)]
    pub combat: Option<axiom_combat::Scene>,
    #[serde(skip)]
    pub hits: Vec<axiom_combat::Hit>,
    pub external_target: Option<String>,
}

/// Controller overrides supplied by the host for the current fixed step.
#[derive(Clone, Copy, Debug, Default)]
pub struct ControlSuppression {
    pub movement: bool,
    pub targeting: bool,
    pub facing: bool,
}
pub fn walkable(s: &Session, p: Vec2, radius: f32) -> bool {
    walkable_with(&s.bounds, s.obstacles.iter(), p, radius)
}
pub fn walkable_with<'a>(
    bounds: &Obstacle,
    mut obstacles: impl Iterator<Item = &'a Obstacle>,
    p: Vec2,
    radius: f32,
) -> bool {
    p.x >= bounds.min[0] + radius
        && p.x <= bounds.max[0] - radius
        && p.y >= bounds.min[1] + radius
        && p.y <= bounds.max[1] - radius
        && obstacles.all(|o| {
            let q = p.clamp(Vec2::from_array(o.min), Vec2::from_array(o.max));
            p.distance_squared(q) >= radius * radius
        })
}
fn clear_segment(obstacles: &[Obstacle], a: Vec2, b: Vec2) -> bool {
    obstacles.iter().all(|o| {
        !axiom_combat::Rect {
            min: o.min,
            max: o.max,
        }
        .intersects_segment(a, b)
    })
}
pub fn forward(yaw: f32) -> Vec2 {
    Vec2::new(-yaw.sin(), -yaw.cos())
}
pub fn facing(d: Vec2) -> f32 {
    (-d.x).atan2(-d.y)
}

impl Simulation {
    /// Shared combat holds host-owned handles and uses a separate system without checkpoints.
    pub fn checkpoint_ready(&self) -> Result<()> {
        ensure!(
            self.combat.is_none() && self.hits.is_empty() && self.external_target.is_none(),
            "action checkpoints require standalone combat with no pending shared hits"
        );
        Ok(())
    }

    /// Validate serialized standalone state against a fresh simulation of the same content.
    pub fn validate_checkpoint(
        &self,
        authored: &Self,
        host_tick: u64,
        entity_exists: impl Fn(&str) -> bool,
    ) -> Result<()> {
        self.checkpoint_ready()?;
        let mut session = self.session.clone();
        session.bounds.clone_from(&authored.session.bounds);
        session.obstacles.clone_from(&authored.session.obstacles);
        ensure!(
            session == authored.session
                && self.library == authored.library
                && self.hero == authored.hero
                && self.tick <= host_tick
                && self
                    .target
                    .is_none_or(|i| i < self.actors.len() && i != self.hero)
                && self.actors.len() == authored.actors.len(),
            "checkpoint action timeline or definitions mismatch"
        );
        for (actor, expected) in self.actors.iter().zip(&authored.actors) {
            ensure!(
                actor.id == expected.id
                    && actor.def == expected.def
                    && actor.max_health == expected.max_health
                    && (0.0..=actor.max_health).contains(&actor.health)
                    && (0.0..=actor.def.stamina).contains(&actor.stamina)
                    && actor.position.is_finite()
                    && actor.yaw.is_finite()
                    && actor
                        .cooldowns
                        .keys()
                        .all(|id| self.library.abilities.contains_key(id))
                    && actor
                        .buffered
                        .as_ref()
                        .is_none_or(|buffer| buffer.direction.is_finite()),
                "invalid checkpoint controller actor {}",
                actor.id
            );
            if let Some(active) = &actor.active {
                let ability = self
                    .library
                    .abilities
                    .get(&active.ability)
                    .with_context(|| format!("unknown checkpoint ability {}", active.ability))?;
                ensure!(
                    self.tick
                        .checked_sub(active.started)
                        .is_some_and(|age| age <= u64::from(ability.duration))
                        && active.attempted.iter().all(|id| entity_exists(id)),
                    "invalid active checkpoint ability for {}",
                    actor.id
                );
            }
        }
        ensure!(
            self.trace.len() <= 64 && self.events.len() <= 512,
            "checkpoint action event budget exceeded"
        );
        for event in self.trace.iter().chain(&self.events) {
            let actor = self
                .actors
                .iter()
                .find(|a| a.id == event.actor)
                .with_context(|| {
                    format!("unknown checkpoint action event actor {}", event.actor)
                })?;
            let value = event
                .value
                .as_deref()
                .context("checkpoint action event lacks value")?;
            let valid = match event.kind.as_str() {
                "ability" => self.library.abilities.contains_key(value),
                "death" => value == actor.def.death_clip,
                "hit" | "evade" => entity_exists(value),
                "sound" => {
                    value == self.session.hit_sound
                        || self
                            .library
                            .abilities
                            .values()
                            .any(|ability| ability.events.iter().any(|e| e.sound == value))
                }
                _ => false,
            };
            ensure!(
                valid && event.tick <= self.tick && (1..=self.sequence).contains(&event.seq),
                "invalid checkpoint action event {}",
                event.kind
            );
        }
        Ok(())
    }

    pub fn new(compiled: &CompiledWorld) -> Result<Self> {
        Self::with_session(compiled, compiled.source.resource(SESSION)?)
    }

    /// Builds the simulation from a host-provided session and the shared actor and ability data.
    pub fn with_session(compiled: &CompiledWorld, mut session: Session) -> Result<Self> {
        // Shared static blockers join the session's own obstacle list.
        for (min, max) in axiom_core::blocker::blockers(&compiled.entities)? {
            session.obstacles.push(Obstacle::planar(min, max));
        }
        anyhow::ensure!(
            session.obstacles.len() <= 640,
            "action obstacle budget (session + nav.blocker) is 640"
        );
        let library: Library = compiled.source.resource(ABILITIES)?;
        let mut actors = vec![];
        for e in &compiled.entities {
            if let Some(value) = e.components.get("action.actor") {
                let def: ActorDef = serde_json::from_value(value.clone())?;
                let t = e.transform.as_ref().context("action transform missing")?;
                let h = axiom_core::health::Health::of(&e.components)?
                    .context("action health missing")?;
                let position = Vec2::new(t.position[0], t.position[2]);
                ensure!(
                    compiled.enabled[compiled.indices[&e.id]],
                    "action actor must belong to an active scene"
                );
                actors.push(Actor {
                    id: e.id.clone(),
                    stamina: def.stamina,
                    def,
                    position,
                    yaw: facing((glam::Quat::from_array(t.rotation) * -glam::Vec3::Z).xz()),
                    health: h.value,
                    max_health: h.max,
                    active: None,
                    cooldowns: BTreeMap::new(),
                    buffered: None,
                    moving: false,
                });
            }
        }
        let hero = actors
            .iter()
            .position(|a| a.id == session.hero)
            .context("hero missing")?;
        // Opponents are optional: social and exploration scenes use the same controller.
        for i in 0..actors.len() {
            for b in &actors[i + 1..] {
                ensure!(
                    actors[i].position.distance(b.position) + 0.001
                        >= actors[i].def.radius + b.def.radius,
                    "actors overlap at spawn"
                );
            }
        }
        Ok(Self {
            session,
            ground_obstacles: None,
            library,
            actors,
            hero,
            target: None,
            tick: 0,
            stats: Stats::default(),
            trace: VecDeque::new(),
            events: vec![],
            sequence: 0,
            combat: None,
            hits: vec![],
            external_target: None,
        })
    }
    pub fn obstacles_for(&self, actor: usize) -> &[Obstacle] {
        if actor == self.hero {
            &self.session.obstacles
        } else {
            self.ground_obstacles
                .as_deref()
                .unwrap_or(&self.session.obstacles)
        }
    }
    pub fn victory(&self) -> bool {
        // A scene without opponents is never "won", with or without shared combat.
        if let Some(scene) = &self.combat {
            let mut opponents = scene
                .bodies
                .values()
                .filter(|b| b.faction != self.actors[self.hero].def.faction)
                .peekable();
            return opponents.peek().is_some() && opponents.all(|b| !b.alive());
        }
        let mut opponents = self
            .actors
            .iter()
            .filter(|a| a.def.faction != self.actors[self.hero].def.faction)
            .peekable();
        opponents.peek().is_some() && opponents.all(|a| a.health <= 0.0)
    }
    pub fn defeated(&self) -> bool {
        self.actors[self.hero].health <= 0.0
    }
    fn emit(&mut self, i: usize, kind: &str, value: Option<String>) {
        self.sequence += 1;
        let event = Event {
            seq: self.sequence,
            tick: self.tick,
            actor: self.actors[i].id.clone(),
            kind: kind.into(),
            value,
        };
        if self.events.len() == 512 {
            self.events.remove(0);
        }
        self.events.push(event.clone());
        self.trace.push_back(event);
        if self.trace.len() > 64 {
            self.trace.pop_front();
        }
    }
    pub fn lock(&mut self) {
        self.lock_with_filter(|_| true);
    }

    pub fn lock_with_filter(&mut self, targetable: impl Fn(&str) -> bool) {
        if self.target.take().is_some() || self.external_target.take().is_some() {
            return;
        }
        let hero = &self.actors[self.hero];
        if let Some(scene) = &self.combat {
            let candidate = scene
                .bodies
                .values()
                .filter(|b| {
                    targetable(&b.handle.id)
                        && b.alive()
                        && b.faction != hero.def.faction
                        && b.position.distance(hero.position) <= self.session.lock_range
                        && scene.line_clear(hero.position, b.position)
                        && clear_segment(self.obstacles_for(self.hero), hero.position, b.position)
                })
                .min_by(|a, b| {
                    a.position
                        .distance_squared(hero.position)
                        .total_cmp(&b.position.distance_squared(hero.position))
                });
            self.external_target = candidate.map(|b| b.handle.id.clone());
            return;
        }
        self.target = self
            .actors
            .iter()
            .enumerate()
            .filter(|(_, a)| {
                targetable(&a.id)
                    && a.health > 0.0
                    && a.def.faction != hero.def.faction
                    && a.position.distance(hero.position) <= self.session.lock_range
                    && clear_segment(self.obstacles_for(self.hero), hero.position, a.position)
            })
            .min_by(|(_, a), (_, b)| {
                a.position
                    .distance_squared(hero.position)
                    .total_cmp(&b.position.distance_squared(hero.position))
            })
            .map(|(i, _)| i);
    }
    fn choice(&self, i: usize, kind: Kind) -> String {
        let a = &self.actors[i];
        if kind == Kind::Dodge {
            return a.def.dodge.clone();
        }
        a.active
            .as_ref()
            .and_then(|active| self.library.abilities[&active.ability].chain.clone())
            .unwrap_or_else(|| a.def.attack.clone())
    }
    fn startable(&self, i: usize, id: &str) -> bool {
        let a = &self.actors[i];
        if let Some(active) = &a.active {
            let current = &self.library.abilities[&active.ability];
            let elapsed = self
                .tick
                .saturating_sub(active.started)
                .min(u64::from(u32::MAX)) as u32;
            match self.library.abilities[id].kind {
                Kind::Attack => {
                    current.chain.as_deref() == Some(id)
                        && current.chain_window.is_some_and(|w| w.contains(elapsed))
                }
                Kind::Dodge => current.dodge_window.is_some_and(|w| w.contains(elapsed)),
            }
        } else {
            true
        }
    }
    fn funded(&self, i: usize, id: &str) -> bool {
        self.actors[i].stamina + 1e-6 >= self.library.abilities[id].cost
            && self.actors[i]
                .cooldowns
                .get(id)
                .is_none_or(|&ready| ready <= self.tick)
    }
    fn start(&mut self, i: usize, id: String) {
        let ability = &self.library.abilities[&id];
        let actor = &mut self.actors[i];
        if actor.active.is_some() && ability.kind == Kind::Attack {
            self.stats.chains += 1;
        }
        actor.stamina = (actor.stamina - ability.cost).max(0.0);
        actor
            .cooldowns
            .insert(id.clone(), self.tick + u64::from(ability.cooldown));
        actor.active = Some(Active {
            ability: id.clone(),
            started: self.tick,
            attempted: BTreeSet::new(),
        });
        actor.buffered = None;
        if ability.kind == Kind::Attack {
            self.stats.attacks += 1;
        } else {
            self.stats.rolls += 1;
        }
        let sounds = ability
            .events
            .iter()
            .filter(|e| e.tick == 0)
            .map(|e| e.sound.clone())
            .collect::<Vec<_>>();
        self.emit(i, "ability", Some(id));
        for sound in sounds {
            self.emit(i, "sound", Some(sound));
        }
    }
    pub fn request(&mut self, kind: Kind, direction: Vec2) -> Result<&'static str> {
        ensure!(!self.defeated() && !self.victory(), "round has ended");
        let i = self.hero;
        let id = self.choice(i, kind);
        if !self.funded(i, &id) {
            self.stats.denied += 1;
            anyhow::bail!("ability unavailable: stamina or cooldown");
        }
        if self.startable(i, &id) {
            if kind == Kind::Dodge && direction.length_squared() > 1e-6 {
                self.actors[i].yaw = facing(direction);
            }
            self.start(i, id);
            Ok("started")
        } else {
            self.actors[i].buffered = Some(Buffered {
                kind,
                direction,
                expires: self.tick + u64::from(self.session.input_buffer_ticks),
            });
            Ok("buffered")
        }
    }
    fn try_buffer(&mut self, i: usize, suppress_facing: bool) {
        let Some(buffer) = self.actors[i].buffered.clone() else {
            return;
        };
        if self.tick > buffer.expires {
            self.actors[i].buffered = None;
            return;
        }
        let id = self.choice(i, buffer.kind);
        if self.startable(i, &id) && self.funded(i, &id) {
            if !suppress_facing
                && buffer.kind == Kind::Dodge
                && buffer.direction.length_squared() > 1e-6
            {
                self.actors[i].yaw = facing(buffer.direction);
            }
            self.start(i, id);
        }
    }
    fn move_actor(
        &mut self,
        i: usize,
        delta: Vec2,
        place_hero: &mut impl FnMut(&mut Session, Vec2, f32) -> bool,
    ) {
        // Substeps prevent a fast authored roll from tunneling across a thin blocker.
        let steps = (delta.length() / 0.08).ceil().max(1.0) as usize;
        let step = delta / steps as f32;
        for _ in 0..steps {
            for offset in [Vec2::new(step.x, 0.0), Vec2::new(0.0, step.y)] {
                let proposed = self.actors[i].position + offset;
                let radius = self.actors[i].def.radius;
                if self
                    .combat
                    .as_ref()
                    .is_none_or(|scene| scene.clear(&self.actors[i].id, proposed, radius))
                    && self.actors.iter().enumerate().all(|(j, a)| {
                        j == i
                            || a.health <= 0.0
                            || proposed.distance_squared(a.position) + 1e-6
                                >= (radius + a.def.radius).powi(2)
                    })
                    && if i == self.hero {
                        place_hero(&mut self.session, proposed, radius)
                    } else {
                        walkable_with(
                            &self.session.bounds,
                            self.obstacles_for(i).iter(),
                            proposed,
                            radius,
                        )
                    }
                {
                    self.actors[i].position = proposed;
                    if let Some(scene) = &mut self.combat {
                        scene.set_position(&self.actors[i].id, proposed);
                    }
                }
            }
        }
    }
    pub fn step(&mut self, movement: Vec2) {
        self.step_with_hero_movement(movement, |session, position, radius| {
            walkable(session, position, radius)
        });
    }

    /// Tests each proposed hero substep. The caller can update the planar obstacle projection
    /// when it accepts a position, before the simulation processes hits.
    pub fn step_with_hero_movement(
        &mut self,
        movement: Vec2,
        place_hero: impl FnMut(&mut Session, Vec2, f32) -> bool,
    ) {
        self.step_with_controls(movement, place_hero, |_| ControlSuppression::default());
    }

    pub fn step_with_controls(
        &mut self,
        movement: Vec2,
        mut place_hero: impl FnMut(&mut Session, Vec2, f32) -> bool,
        suppression: impl Fn(&str) -> ControlSuppression,
    ) {
        self.tick += 1;
        if self.external_target.as_ref().is_some_and(|id| {
            suppression(id).targeting
                || self
                    .combat
                    .as_ref()
                    .and_then(|s| s.bodies.get(id))
                    .is_none_or(|b| {
                        !b.alive()
                            || b.position.distance(self.actors[self.hero].position)
                                > self.session.lock_range
                    })
        }) {
            self.external_target = None;
        }
        if self.target.is_some_and(|i| {
            suppression(&self.actors[i].id).targeting
                || self.actors[i].health <= 0.0
                || self.actors[i]
                    .position
                    .distance(self.actors[self.hero].position)
                    > self.session.lock_range
        }) {
            self.target = None;
        }
        for i in 0..self.actors.len() {
            self.actors[i].moving = false;
            if self.actors[i].health <= 0.0 {
                continue;
            }
            let controls = suppression(&self.actors[i].id);
            let finished = self.actors[i].active.as_ref().is_some_and(|a| {
                self.tick - a.started >= u64::from(self.library.abilities[&a.ability].duration)
            });
            if finished {
                self.actors[i].active = None;
            }
            self.try_buffer(i, controls.facing);
            if self.actors[i].active.is_none() {
                self.actors[i].stamina = (self.actors[i].stamina + self.actors[i].def.regen * DT)
                    .min(self.actors[i].def.stamina);
            }
            let target_position = if let Some(scene) = &self.combat {
                if i == self.hero {
                    self.external_target
                        .as_ref()
                        .and_then(|id| scene.bodies.get(id))
                        .map(|b| b.position)
                } else {
                    scene
                        .bodies
                        .values()
                        .filter(|b| {
                            b.alive()
                                && b.faction != self.actors[i].def.faction
                                && !suppression(&b.handle.id).targeting
                        })
                        .min_by(|a, b| {
                            a.position
                                .distance_squared(self.actors[i].position)
                                .total_cmp(&b.position.distance_squared(self.actors[i].position))
                        })
                        .map(|b| b.position)
                }
            } else {
                let target = if i == self.hero {
                    self.target
                } else {
                    (!suppression(&self.actors[self.hero].id).targeting).then_some(self.hero)
                };
                target.map(|j| self.actors[j].position)
            };
            let direction = target_position.map_or(Vec2::ZERO, |p| p - self.actors[i].position);
            if !controls.facing
                && self.actors[i].active.is_none()
                && direction.length_squared() > 1e-6
                && (i == self.hero || direction.length() <= self.session.enemy_notice_range)
            {
                self.actors[i].yaw = facing(direction);
            }
            if let Some(target) = target_position
                .filter(|_| self.actors[i].def.ai && !self.defeated() && !self.victory())
            {
                let id = self.actors[i].def.attack.clone();
                let distance = direction.length();
                if self.actors[i].active.is_none()
                    && distance <= self.library.abilities[&id].range * 0.90
                    && self
                        .combat
                        .as_ref()
                        .is_none_or(|s| s.line_clear(self.actors[i].position, target))
                    && clear_segment(self.obstacles_for(i), self.actors[i].position, target)
                    && self.funded(i, &id)
                {
                    self.start(i, id);
                } else if !controls.movement
                    && self.actors[i].active.is_none()
                    && distance <= self.session.enemy_notice_range
                    && distance > self.library.abilities[&id].range * 0.80
                {
                    let delta = direction.normalize_or_zero() * self.actors[i].def.speed * DT;
                    self.move_actor(i, delta, &mut place_hero);
                    self.actors[i].moving = true;
                }
            }
            if let Some(active) = self.actors[i].active.clone() {
                let ability = &self.library.abilities[&active.ability];
                let elapsed = (self.tick - active.started) as u32;
                let sounds = ability
                    .events
                    .iter()
                    .filter(|e| elapsed > 0 && e.tick == elapsed)
                    .map(|e| e.sound.clone())
                    .collect::<Vec<_>>();
                if !controls.movement {
                    let travel = forward(self.actors[i].yaw) * ability.travel_speed * DT;
                    self.move_actor(i, travel, &mut place_hero);
                }
                for sound in sounds {
                    self.emit(i, "sound", Some(sound));
                }
            } else if i == self.hero && !self.defeated() && !controls.movement {
                let movement = movement.clamp_length_max(1.0);
                self.move_actor(i, movement * self.actors[i].def.speed * DT, &mut place_hero);
                self.actors[i].moving = movement.length_squared() > 1e-6;
                if !controls.facing
                    && self.target.is_none()
                    && self.external_target.is_none()
                    && self.actors[i].moving
                {
                    self.actors[i].yaw = facing(movement);
                }
            }
        }
        if let Some(scene) = &self.combat {
            for i in 0..self.actors.len() {
                let a = &self.actors[i];
                let Some(active) = &a.active else { continue };
                let ability = &self.library.abilities[&active.ability];
                if !ability
                    .active
                    .is_some_and(|w| w.contains((self.tick - active.started) as u32))
                {
                    continue;
                }
                let hits = scene
                    .bodies
                    .values()
                    .filter(|b| !active.attempted.contains(&b.handle.id))
                    .filter_map(|b| {
                        scene
                            .attempt(
                                &a.id,
                                &b.handle.id,
                                ability.damage,
                                ability.range,
                                Some((
                                    forward(a.yaw),
                                    (ability.arc_degrees.to_radians() * 0.5).cos(),
                                )),
                            )
                            .filter(|h| {
                                scene.in_range(h)
                                    && clear_segment(self.obstacles_for(i), a.position, b.position)
                            })
                    })
                    .collect::<Vec<_>>();
                for hit in hits {
                    self.actors[i]
                        .active
                        .as_mut()
                        .unwrap()
                        .attempted
                        .insert(hit.target.id.clone());
                    self.hits.push(hit);
                }
            }
            return;
        }
        // Snapshot attempts before damage, so actors attacking on the same tick can trade hits.
        let mut attempts = vec![];
        for (i, a) in self.actors.iter().enumerate() {
            let Some(active) = &a.active else {
                continue;
            };
            let ability = &self.library.abilities[&active.ability];
            if !ability
                .active
                .is_some_and(|w| w.contains((self.tick - active.started) as u32))
            {
                continue;
            }
            for (j, b) in self.actors.iter().enumerate() {
                let d = b.position - a.position;
                if b.health > 0.0
                    && a.health > 0.0
                    && a.def.faction != b.def.faction
                    && !active.attempted.contains(&b.id)
                    && d.length() <= ability.range + b.def.radius
                    && (d.length_squared() < 1e-6
                        || forward(a.yaw).dot(d.normalize()) + 1e-6
                            >= (ability.arc_degrees.to_radians() * 0.5).cos())
                    && clear_segment(self.obstacles_for(i), a.position, b.position)
                {
                    let invulnerable = b.active.as_ref().is_some_and(|active| {
                        self.library.abilities[&active.ability]
                            .invulnerable
                            .is_some_and(|w| w.contains((self.tick - active.started) as u32))
                    });
                    attempts.push((i, j, ability.damage, invulnerable));
                }
            }
        }
        for (i, j, damage, invulnerable) in attempts {
            let target_id = self.actors[j].id.clone();
            if let Some(active) = &mut self.actors[i].active {
                active.attempted.insert(target_id);
            }
            if invulnerable {
                self.stats.dodged += 1;
                self.emit(j, "evade", Some(self.actors[i].id.clone()));
            } else {
                let alive = self.actors[j].health > 0.0;
                self.actors[j].health = (self.actors[j].health - damage).max(0.0);
                self.stats.hits += 1;
                self.emit(i, "hit", Some(self.actors[j].id.clone()));
                self.emit(i, "sound", Some(self.session.hit_sound.clone()));
                if alive && self.actors[j].health <= 0.0 {
                    self.actors[j].active = None;
                    self.actors[j].buffered = None;
                    self.emit(j, "death", Some(self.actors[j].def.death_clip.clone()));
                }
            }
        }
    }
    pub fn combat_bodies(&self) -> Vec<axiom_combat::Body> {
        self.actors
            .iter()
            .map(|a| axiom_combat::Body {
                handle: axiom_combat::Handle {
                    id: a.id.clone(),
                    generation: 0,
                },
                owner: "action.simulate".into(),
                position: a.position,
                radius: a.def.radius,
                faction: a.def.faction,
                health: a.health,
                max_health: a.max_health,
                invulnerable: a.active.as_ref().is_some_and(|active| {
                    self.library.abilities[&active.ability]
                        .invulnerable
                        .is_some_and(|w| w.contains((self.tick - active.started) as u32))
                }),
            })
            .collect()
    }
    pub fn commit_combat(
        &mut self,
        scene: &axiom_combat::Scene,
        receipts: &[axiom_combat::Receipt],
    ) {
        for i in 0..self.actors.len() {
            if let Some(b) = scene.bodies.get(&self.actors[i].id) {
                let died = self.actors[i].health > 0.0 && b.health <= 0.0;
                self.actors[i].health = b.health;
                if died {
                    self.actors[i].active = None;
                    self.actors[i].buffered = None;
                    self.emit(i, "death", Some(self.actors[i].def.death_clip.clone()));
                }
            }
        }
        for r in receipts {
            if r.owner != "action.simulate" {
                continue;
            }
            let Some(i) = self.actors.iter().position(|a| a.id == r.source) else {
                continue;
            };
            match r.outcome {
                axiom_combat::Outcome::Hit => {
                    self.stats.hits += 1;
                    self.emit(i, "hit", Some(r.target.clone()));
                    self.emit(i, "sound", Some(self.session.hit_sound.clone()));
                }
                axiom_combat::Outcome::Evaded => {
                    self.stats.dodged += 1;
                    self.emit(i, "evade", Some(r.target.clone()));
                }
                _ => {}
            }
        }
        self.combat = Some(scene.clone());
    }
    pub fn drain_events(&mut self) -> Vec<Event> {
        std::mem::take(&mut self.events)
    }
    pub fn observation(&self) -> Value {
        let describe = |a: &Actor| {
            json!({
                "id":a.id,"position":a.position.to_array(),"health":a.health,"max_health":a.max_health,
                "stamina":a.stamina,"max_stamina":a.def.stamina,
                "ability":a.active.as_ref().map(|a|&a.ability),
                "elapsed":a.active.as_ref().map(|a|self.tick-a.started),
                "buffered":a.buffered.as_ref().map(|b|b.kind)
            })
        };
        json!({"tick":self.tick,"hero":describe(&self.actors[self.hero]),
            "target":self.external_target.as_ref().and_then(|id|self.combat.as_ref()?.bodies.get(id)).map(|b|json!({"id":b.handle.id,"position":b.position.to_array(),"health":b.health,"max_health":b.max_health})).or_else(||self.target.map(|i|describe(&self.actors[i]))),
            "opponents_alive":self.combat.as_ref().map_or_else(||self.actors.iter().filter(|a|a.def.faction!=self.actors[self.hero].def.faction && a.health>0.0).count(),|scene|scene.bodies.values().filter(|b|b.alive()&&b.faction!=self.actors[self.hero].def.faction).count()),
            "victory":self.victory(),"defeated":self.defeated(),"stats":self.stats,
            "trace":self.trace.iter().rev().take(12).collect::<Vec<_>>()})
    }
}

use glam::Vec3Swizzles;
