//! Native Action adapter. Input, HUD and replay use registered capability commands.
mod combat;
mod hud;
mod navigation;

use anyhow::{ensure, Context, Result};
use axiom_action::{
    simulation::{forward, walkable, walkable_with, ControlSuppression, Simulation},
    *,
};
use axiom_core::{gameplay::RuntimeCommand, local::escape, *};
use axiom_runtime::{
    animation::PlayOptions,
    presentation::{Instance, RenderFrame},
    ui::{self, Action, UiState},
    world::*,
};
use glam::{Mat4, Quat, Vec2, Vec3};
use navigation::Navigation;
use serde_json::{json, Value};
use std::{
    any::Any,
    collections::{BTreeMap, BTreeSet},
};

pub struct ActionSystem {
    pub sim: Simulation,
    navigation: Option<Navigation>,
    yaw: f32,
    pitch: f32,
    /// Camera distance now and where the `zoom` axis is taking it (meters; 0 = first person).
    zoom: f32,
    zoom_target: f32,
    /// Actual boom length while obstructed or recovering. None means it follows zoom directly.
    shortened_boom: Option<f32>,
    clamp_distance: f32,
    effective_pitch: f32,
    /// The camera is inside or next to the hero's head: its mesh is not drawn.
    hide_hero: bool,
    held: BTreeSet<String>,
    clips: BTreeMap<String, String>,
    definitions: Value,
    buttons: BTreeMap<String, String>,
    victory_sent: bool,
}

/// The Action (capability `action`, system `action.simulate`) plugin. Worlds that share combat also need the combat plugin
/// (`axiom.combat`); without it this controller runs alone.
pub struct ActionPlugin;
impl axiom_runtime::world::Plugin for ActionPlugin {
    fn id(&self) -> &str {
        "axiom.action"
    }
    fn version(&self) -> &str {
        env!("CARGO_PKG_VERSION")
    }
    fn requires(&self) -> Vec<axiom_runtime::world::PluginRequirement> {
        vec![axiom_runtime::world::PluginRequirement::new(
            "axiom.stats",
            env!("CARGO_PKG_VERSION"),
        )]
    }
    fn register(&self, registry: &mut RuntimeRegistry) {
        register(registry);
    }
}
pub fn register(registry: &mut RuntimeRegistry) {
    axiom_action::register(&mut registry.authoring);
    let descriptor = registry
        .authoring
        .systems
        .get_mut("action.simulate")
        .unwrap();
    descriptor.after = vec!["animation.evaluate".into(), "audio.events".into()];
    registry
        .factories
        .insert("action.simulate".into(), |state| {
            let sim = Simulation::new(&state.compiled)?;
            let bindings: InputBindings = state.compiled.source.resource("input.bindings")?;
            ensure!(
                ["attack", "dodge", "lock"]
                    .iter()
                    .all(|k| bindings.buttons.contains_key(*k))
                    && ["move_x", "move_z", "orbit"]
                        .iter()
                        .all(|k| bindings.axes.contains_key(*k)),
                "action input bindings missing"
            );
            let check = |entity: &str, clip: &str| -> Result<()> {
                if !state
                    .animation_clips(entity)
                    .is_some_and(|c| c.contains_key(clip))
                {
                    return Err(Diagnostic::error(
                        "action_clip",
                        format!("/entities/@{}/components/action.actor", escape(entity)),
                        format!("clip {clip} is missing"),
                    ));
                }
                Ok(())
            };
            for actor in &sim.actors {
                for clip in [
                    &actor.def.idle_clip,
                    &actor.def.run_clip,
                    &actor.def.death_clip,
                ] {
                    check(&actor.id, clip)?;
                }
                // Only abilities reachable from this actor's attack chain need its skeleton.
                let mut reachable = BTreeSet::from([actor.def.dodge.as_str()]);
                let mut id = Some(actor.def.attack.as_str());
                while let Some(ability) = id {
                    if !reachable.insert(ability) {
                        break;
                    }
                    id = sim.library.abilities[ability].chain.as_deref();
                }
                for id in reachable {
                    check(&actor.id, &sim.library.abilities[id].clip)?;
                    let a = &sim.library.abilities[id];
                    let duration = state
                        .animation_clips(&actor.id)
                        .and_then(|clips| clips.get(&a.clip))
                        .copied()
                        .unwrap_or(0.0);
                    ensure!(
                        duration > 0.0 && duration / (a.duration as f32 * FIXED_DT) <= 8.0,
                        "ability {id} duration is too short for the prepared clip"
                    );
                }
            }
            for sound in sim
                .library
                .abilities
                .values()
                .flat_map(|a| a.events.iter().map(|e| e.sound.as_str()))
                .chain([sim.session.hit_sound.as_str()])
            {
                ensure!(
                    state.audio_cues().any(|cue| cue == sound),
                    "audio cue missing {sound}"
                );
            }
            let mut system = ActionSystem::new_system(sim, state, bindings.buttons)?;
            system.sync(state, false);
            Ok(Box::new(system))
        });
}
impl ActionSystem {
    fn new_system(
        mut sim: Simulation,
        state: &RuntimeState,
        buttons: BTreeMap<String, String>,
    ) -> Result<Self> {
        let navigation = Navigation::new(&mut sim, state)?;
        let definitions = definitions(state, navigation.is_some());
        let session = &sim.session;
        Ok(Self {
            yaw: session.camera_yaw,
            pitch: tuning(session).orbit.map_or(0.0, |orbit| {
                orbit.pitch(session.camera_height, session.camera_distance)
            }),
            zoom: session.camera_distance,
            zoom_target: session.camera_distance,
            shortened_boom: None,
            clamp_distance: 0.0,
            effective_pitch: 0.0,
            hide_hero: false,
            sim,
            navigation,
            held: BTreeSet::new(),
            clips: BTreeMap::new(),
            definitions,
            buttons,
            victory_sent: false,
        })
    }
    /// Queues `clip` on `entity` (replacing a queued one), timed to `duration` fixed ticks or
    /// looping. Construction checked every clip an actor plays, so a refusal means the entity
    /// no longer has it and there is nothing to animate.
    fn cue(state: &mut RuntimeState, entity: &str, clip: &str, duration: Option<u32>) {
        let speed = match duration {
            None => 1.0f32,
            Some(ticks) => {
                let Some(&seconds) = state.animation_clips(entity).and_then(|c| c.get(clip)) else {
                    return;
                };
                seconds / (ticks as f32 * FIXED_DT)
            }
        }
        .clamp(0.01, 8.0);
        let options = PlayOptions {
            fade_seconds: 0.07,
            looping: duration.is_none(),
            speed,
        };
        let _ = state.play_animation(entity, clip, options);
    }
    fn sync(&mut self, state: &mut RuntimeState, camera_step: bool) {
        for event in self.sim.drain_events() {
            match event.kind.as_str() {
                "ability" => {
                    let a = &self.sim.library.abilities[event.value.as_ref().unwrap()];
                    Self::cue(state, &event.actor, &a.clip, Some(a.duration));
                    self.clips.insert(event.actor, a.clip.clone());
                }
                "death" => {
                    let faction = self
                        .sim
                        .actors
                        .iter()
                        .find(|a| a.id == event.actor)
                        .unwrap()
                        .def
                        .faction;
                    state.events.publish(
                        "action.simulate",
                        "action.defeated",
                        state.tick,
                        [
                            (
                                "entity".into(),
                                axiom_core::gameplay::Scalar::Text(event.actor.clone()),
                            ),
                            (
                                "faction".into(),
                                axiom_core::gameplay::Scalar::Int(i64::from(faction)),
                            ),
                        ]
                        .into(),
                    );
                    let clip = event.value.unwrap();
                    Self::cue(state, &event.actor, &clip, Some(70));
                    self.clips.insert(event.actor, clip);
                }
                // Cues were checked at construction and the timeline never runs ahead of the
                // host tick, so the stamped emit cannot be refused.
                "sound" => {
                    let _ = state.emit_audio_at(event.value.as_ref().unwrap(), event.tick);
                }
                _ => {}
            }
        }
        if self.sim.victory() && !self.victory_sent {
            state.events.publish(
                "action.simulate",
                "action.victory",
                state.tick,
                BTreeMap::new(),
            );
            self.victory_sent = true;
        }
        for (i, actor) in self.sim.actors.iter().enumerate() {
            let slot = state.compiled.indices[&actor.id];
            let t = state.transforms[slot].as_mut().unwrap();
            let y = if i == self.sim.hero {
                self.hero_y()
            } else {
                0.0
            };
            t.position = [actor.position.x, y, actor.position.y];
            t.rotation = Quat::from_rotation_y(actor.yaw + actor.def.model_yaw).to_array();
            set_health(state, &actor.id, actor.health);
            if actor.active.is_none() && actor.health > 0.0 {
                let clip = if actor.moving {
                    &actor.def.run_clip
                } else {
                    &actor.def.idle_clip
                };
                if self.clips.get(&actor.id) != Some(clip) {
                    Self::cue(state, &actor.id, clip, None);
                    self.clips.insert(actor.id.clone(), clip.clone());
                }
            }
        }
        self.camera(state, camera_step);
    }
    fn camera(&mut self, state: &mut RuntimeState, camera_step: bool) {
        let hero = self.sim.actors[self.sim.hero].position;
        let session = &self.sim.session;
        let tune = tuning(session);
        let mut view = camera_view(session, hero, self.yaw, self.zoom, self.pitch);
        if let Some(nav) = &self.navigation {
            view.eye.y += nav.hero_y;
            view.pivot.y += nav.hero_y;
        }
        if let Some(obstruction) = tune.obstruction {
            let boom = view.eye - view.pivot;
            let desired = boom.length();
            let limit = self.navigation.as_ref().map_or_else(
                || {
                    navigation::camera_wall_limit(
                        session.obstacles.iter(),
                        view.pivot,
                        boom,
                        obstruction.clearance,
                    )
                },
                |nav| nav.camera_limit(view.pivot, boom, obstruction.clearance),
            );
            let safe = desired * limit;
            let previous = self.shortened_boom.unwrap_or(desired);
            let distance = if safe <= previous {
                safe
            } else if camera_step {
                let gap = safe - previous;
                if gap < 1e-3 {
                    safe
                } else {
                    previous + gap * obstruction.recovery
                }
            } else {
                previous
            };
            self.shortened_boom = (distance < desired).then_some(distance);
            if distance < desired {
                view.eye = view.pivot + boom * (distance / desired);
                view.hide_hero |= distance < tune.hide_within();
            }
        } else if let Some(nav) = &self.navigation {
            view.eye = nav.clamp_camera(view.pivot, view.eye);
        }
        if tune.orbit.is_some() || tune.obstruction.is_some() {
            self.clamp_distance = view.eye.distance(view.pivot);
            self.effective_pitch = (view.rotation * Vec3::Z).y.clamp(-1.0, 1.0).asin();
        }
        self.hide_hero = view.hide_hero;
        let slot = state.compiled.indices[&self.sim.session.camera];
        let transform = state.transforms[slot].as_mut().unwrap();
        transform.position = view.eye.to_array();
        transform.rotation = view.rotation.to_array();
    }

    fn hero_y(&self) -> f32 {
        self.navigation.as_ref().map_or(0.0, |nav| nav.hero_y)
    }
    /// Sets the target distance like the wheel does: past the closest third-person distance
    /// it is first person (0) when the session has one, else the closest third-person view.
    fn set_zoom(&mut self, distance: f32) {
        let session = &self.sim.session;
        let closest = tuning(session).first_person_from();
        self.zoom_target = if distance < closest {
            if session.first_person.is_some() {
                0.0
            } else {
                closest
            }
        } else {
            distance.min(session.camera_distance)
        };
    }
    /// One `zoom` axis step: a wheel notch scales the target distance; zooming in past the
    /// closest third-person distance snaps to first person (when the session has one), and
    /// the camera eases toward the target every fixed step.
    fn zoom(&mut self, axis: f32) {
        let session = &self.sim.session;
        let full = session.camera_distance;
        let tune = tuning(session);
        let closest = tune.first_person_from();
        if axis < 0.0 {
            self.zoom_target *= tune.zoom_step();
            if self.zoom_target < closest {
                self.zoom_target = if session.first_person.is_some() {
                    0.0
                } else {
                    closest
                };
            }
        } else if axis > 0.0 {
            self.zoom_target = (self.zoom_target / tune.zoom_step()).max(closest);
        }
        self.zoom_target = self.zoom_target.min(full);
        let gap = self.zoom_target - self.zoom;
        self.zoom = if gap.abs() < 1e-3 {
            self.zoom_target
        } else {
            self.zoom + gap * tune.zoom_ease()
        };
    }
    fn lock(sim: &mut Simulation, state: &RuntimeState) {
        sim.lock_with_filter(|id| {
            !state
                .control_suppressed(id)
                .contains(ControlFlags::TARGETABLE)
        });
    }

    fn input(&mut self, state: &RuntimeState, input: &ActionMap, direction: Vec2) {
        let pressed = ["attack", "dodge", "lock"]
            .into_iter()
            .filter(|id| input.pressed(id))
            .map(str::to_owned)
            .collect::<BTreeSet<_>>();
        let hero = &self.sim.actors[self.sim.hero];
        let flags = state.control_suppressed(&hero.id);
        let dodge_direction = if flags.contains(ControlFlags::LOOK_AT) {
            Vec2::ZERO
        } else {
            direction
        };
        for id in pressed.difference(&self.held) {
            match id.as_str() {
                "lock" => Self::lock(&mut self.sim, state),
                "attack" => {
                    let _ = self.sim.request(Kind::Attack, direction);
                }
                _ => {
                    let _ = self.sim.request(Kind::Dodge, dodge_direction);
                }
            }
        }
        self.held = pressed;
    }
    fn direction(&self, input: &ActionMap) -> Vec2 {
        let forward = Vec2::new(-self.yaw.sin(), -self.yaw.cos());
        let right = Vec2::new(self.yaw.cos(), -self.yaw.sin());
        (right * input.axis("move_x") + forward * input.axis("move_z")).clamp_length_max(1.0)
    }
}
/// The session's camera feel (plan C1); the defaults when it has none.
fn tuning(session: &Session) -> &axiom_action::CameraTuning {
    static DEFAULT: axiom_action::CameraTuning = axiom_action::CameraTuning {
        zoom_step: None,
        first_person_from: None,
        first_person_at: None,
        zoom_ease: None,
        hide_within: None,
        orbit_speed: None,
        orbit: None,
        obstruction: None,
    };
    session.camera_tuning.as_ref().unwrap_or(&DEFAULT)
}

/// The follow camera at `zoom` meters: the authored third-person view at
/// `camera_distance`, moving in along the same direction toward the hero's eyes, and blended
/// into a first-person view looking along `yaw` below `FIRST_PERSON_FROM`.
pub(crate) struct CameraView {
    pub eye: Vec3,
    pivot: Vec3,
    pub rotation: Quat,
    /// 0 = third person, 1 = first person.
    pub first_person: f32,
    pub hide_hero: bool,
}
fn camera_view(session: &Session, hero: Vec2, yaw: f32, zoom: f32, pitch: f32) -> CameraView {
    let full = session.camera_distance;
    let look = |eye: Vec3, target: Vec3| {
        Quat::from_mat4(&Mat4::look_at_rh(eye, target, Vec3::Y).inverse()).normalize()
    };
    let eye_point = session
        .first_person
        .as_ref()
        .map(|f| Vec3::new(hero.x, f.eye_height, hero.y));
    let tune = tuning(session);
    let (from, at) = (tune.first_person_from(), tune.first_person_at());
    let weight = match &session.first_person {
        Some(_) => {
            let t = ((from - zoom) / (from - at)).clamp(0.0, 1.0);
            t * t * (3.0 - 2.0 * t)
        }
        None => 0.0,
    };
    // Third person (never evaluated fully in first person, where the offset vanishes).
    let third = (weight < 1.0).then(|| {
        let s = (zoom / full).clamp(0.0, 1.0);
        let height = session.first_person.as_ref().map_or(1.0, |f| f.eye_height);
        let target = Vec3::new(hero.x, 1.0 + (height - 1.0) * (1.0 - s), hero.y);
        let (horizontal, vertical) = if tune.orbit.is_some() {
            let length = full.hypot(session.camera_height);
            (length * pitch.cos(), length * pitch.sin())
        } else {
            (full, session.camera_height)
        };
        let offset = Vec3::new(yaw.sin() * horizontal, vertical, yaw.cos() * horizontal) * s;
        let eye = target + offset;
        (eye, look(eye, target), target)
    });
    let first = session
        .first_person
        .as_ref()
        .filter(|_| weight > 0.0)
        .map(|f| {
            let forward = Vec3::new(-yaw.sin(), 0.0, -yaw.cos());
            let eye = Vec3::new(hero.x, f.eye_height, hero.y) + forward * f.eye_forward;
            let forward = if tune.orbit.is_some() {
                forward * pitch.cos() - Vec3::Y * pitch.sin()
            } else {
                forward
            };
            (eye, look(eye, eye + forward), eye_point.unwrap())
        });
    let (eye, rotation, pivot) = match (third, first) {
        (Some((te, tr, tp)), Some((fe, fr, fp))) => (
            te.lerp(fe, weight),
            tr.slerp(fr, weight),
            tp.lerp(fp, weight),
        ),
        (Some(t), None) => t,
        (None, Some(f)) => f,
        (None, None) => unreachable!("weight is in 0..=1"),
    };
    let hide_hero = eye_point.is_some_and(|p| {
        let f = session.first_person.as_ref().map_or(0.0, |f| f.eye_forward);
        weight > 0.0 && eye.distance(p) < tune.hide_within().max(f + 0.1)
    });
    CameraView {
        eye,
        pivot,
        rotation,
        first_person: weight,
        hide_hero,
    }
}

fn definitions(state: &RuntimeState, spatial: bool) -> Value {
    let mut definitions = json!({"world":state.compiled.source.id,"session":state.compiled.source.resources[SESSION],
        "abilities":state.compiled.source.resources[ABILITIES],
        "actors":state.compiled.entities.iter().filter(|e|e.components.contains_key("action.actor"))
        .map(|e|(&e.id,json!({"actor":e.components["action.actor"],"animation":e.components["animation.player"],"transform":e.transform,"health":axiom_core::health::Health::of(&e.components).ok().flatten(),"enabled":state.compiled.enabled[state.compiled.indices[&e.id]]})))
        .collect::<BTreeMap<_,_>>()});
    if spatial {
        definitions["navigation"] = json!({
            "walkable_surfaces":state.compiled.source.resources.get(axiom_core::spatial::WALKABLE_SURFACES),
            "areas":state.compiled.source.resources.get(axiom_core::spatial::AREAS),
            "blockers":state.compiled.entities.iter().filter_map(|e| e.components.get("nav.blocker")
                .map(|b| (&e.id, json!([b, e.transform])))).collect::<BTreeMap<_,_>>(),
        });
    }
    definitions
}
impl RuntimeSystem for ActionSystem {
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn pointer_drag(&self) -> bool {
        tuning(&self.sim.session).orbit.is_some()
    }
    fn pointer(&mut self, dx: f32, dy: f32) {
        self.yaw = (self.yaw - dx * 0.0035).rem_euclid(std::f32::consts::TAU);
        if let Some(orbit) = tuning(&self.sim.session).orbit {
            self.pitch = (self.pitch + dy * 0.0035).clamp(orbit.min_pitch, orbit.max_pitch);
        }
    }
    fn step(&mut self, state: &mut RuntimeState, input: &ActionMap) {
        self.sim.combat = combat::combat(state).map(|c| c.scene.clone());
        // Scene switches (commands, rules, reloads) reach collision at the next fixed step;
        // they are never refused. Switches that do not change scoped blockers or floors leave
        // the hero alone.
        let scenes = state.scene_mask();
        if self
            .navigation
            .as_mut()
            .is_some_and(|nav| nav.update_scenes(&mut self.sim, state, scenes))
        {
            if let Some(combat) = combat::combat_mut(state) {
                let hero = &self.sim.actors[self.sim.hero];
                combat.scene.set_position(&hero.id, hero.position);
            }
        }
        self.yaw = (self.yaw
            + input.axis("orbit") * FIXED_DT * tuning(&self.sim.session).orbit_speed())
        .rem_euclid(std::f32::consts::TAU);
        self.zoom(input.axis("zoom"));
        let direction = self.direction(input);
        self.input(state, input, direction);
        self.sim.step_with_controls(
            direction,
            |session, proposed, radius| match &mut self.navigation {
                Some(nav) => nav.move_hero(session, proposed, radius),
                None => walkable(session, proposed, radius),
            },
            |id| {
                let flags = state.control_suppressed(id);
                ControlSuppression {
                    movement: flags.contains(ControlFlags::MOVE),
                    targeting: flags.contains(ControlFlags::TARGETABLE),
                    facing: flags.contains(ControlFlags::LOOK_AT),
                }
            },
        );
        if combat::active(state) {
            combat::snapshot(state, self.sim.combat_bodies());
            combat::submit(state, std::mem::take(&mut self.sim.hits));
        }
        self.sync(state, true);
    }
    fn begin_tick(&mut self, state: &mut RuntimeState) {
        if combat::active(state) {
            combat::snapshot(state, self.sim.combat_bodies());
        }
    }
    fn world_ready(&mut self, state: &mut RuntimeState) -> Result<()> {
        // Shared combat owns a static planar scene. Scoped obstacles are resolved by Action.
        if let Some(combat) = combat::combat_mut(state) {
            let obstacles = self
                .navigation
                .as_ref()
                .map_or(&self.sim.session.obstacles, |nav| &nav.obstacles)
                .iter()
                .filter(|o| o.is_planar())
                .map(|o| axiom_combat::Rect {
                    min: o.min,
                    max: o.max,
                });
            combat.scene.config.obstacles.extend(obstacles);
        }
        Ok(())
    }
    fn commit_tick(&mut self, state: &mut RuntimeState) {
        if let Some(combat) = combat::combat(state) {
            self.sim.commit_combat(&combat.scene, &combat.receipts);
            self.sync(state, false);
        }
    }
    fn command(
        &mut self,
        state: &mut RuntimeState,
        capability: &str,
        action: &str,
        args: &Value,
    ) -> Option<Result<Value>> {
        if capability != "action" {
            return None;
        }
        if action == "zoom" {
            // The same target the wheel sets; the camera eases there over the next steps.
            return Some((|| {
                let distance = args["distance"]
                    .as_f64()
                    .context("expected {distance: meters}")? as f32;
                self.set_zoom(distance);
                Ok(json!({"status":"zooming","target_distance":self.zoom_target}))
            })());
        }
        self.sim.combat = combat::combat(state).map(|c| c.scene.clone());
        Some((|| {
            let result = match action {
                "lock" => {
                    Self::lock(&mut self.sim, state);
                    "toggled"
                }
                "attack" => self.sim.request(Kind::Attack, Vec2::ZERO)?,
                "dodge" => self.sim.request(Kind::Dodge, Vec2::ZERO)?,
                _ => anyhow::bail!("unknown action command {action}"),
            };
            self.sync(state, false);
            Ok(json!({"status":result,"hero":self.sim.observation()["hero"]}))
        })())
    }
    fn transfer(
        &mut self,
        old: &dyn RuntimeSystem,
        previous: &RuntimeState,
        next: &mut RuntimeState,
    ) -> Result<()> {
        let old = old
            .as_any()
            .downcast_ref::<Self>()
            .context("action transfer type")?;
        if self.definitions == old.definitions {
            self.victory_sent = old.victory_sent;
            self.sim = old.sim.clone();
            if let (Some(nav), Some(old)) = (&mut self.navigation, &old.navigation) {
                nav.carry_placement(old);
            }
            self.held = old.held.clone();
            self.clips = old.clips.clone();
            self.yaw = old.yaw;
            self.pitch = old.pitch;
            self.zoom = old.zoom;
            self.zoom_target = old.zoom_target;
            self.shortened_boom = old.shortened_boom;
            for entity in self.clips.keys() {
                next.cancel_animation_play(entity);
            }
            for (entity, clip, options) in previous.pending_animation_plays() {
                if self.clips.contains_key(entity) {
                    let _ = next.play_animation(entity, clip, options);
                }
            }
        } else {
            // Timeline changes start a new round at the host's current fixed tick; the old
            // round's queued clips do not apply to it.
            self.sim.tick = next.tick;
            for entity in old.clips.keys() {
                next.cancel_animation_play(entity);
            }
            self.clips.clear();
        }
        self.sync(next, false);
        Ok(())
    }
    fn metrics(&self) -> BTreeMap<String, Value> {
        let mut observation = self.sim.observation();
        if let Some(nav) = &self.navigation {
            observation["hero_y"] = json!(nav.hero_y);
            if nav.placement_blocked {
                observation["placement_blocked"] = json!(true);
                observation["placement_scene_ids"] = json!(nav.active_scene_ids());
            }
        }
        // Only for worlds that use the zoom: others keep their observation (and the
        // recordings' state_hash) unchanged.
        let full = self.sim.session.camera_distance;
        let tune = tuning(&self.sim.session);
        let extended = tune.orbit.is_some() || tune.obstruction.is_some();
        if !extended
            && self.sim.session.first_person.is_none()
            && self.zoom == full
            && self.zoom_target == full
        {
            return BTreeMap::from([("action".into(), observation)]);
        }
        let view = camera_view(
            &self.sim.session,
            self.sim.actors[self.sim.hero].position,
            self.yaw,
            self.zoom,
            self.pitch,
        );
        observation["camera"] = json!({
            "distance": self.zoom,
            "target_distance": self.zoom_target,
            "first_person": view.first_person,
            "hero_hidden": self.hide_hero,
        });
        if extended {
            observation["camera"]["pitch"] = json!(self.effective_pitch);
            observation["camera"]["clamp_distance"] = json!(self.clamp_distance);
        }
        BTreeMap::from([("action".into(), observation)])
    }
    fn validate(&self, state: &RuntimeState) -> Result<()> {
        ensure!(
            self.hero_y().is_finite()
                && self
                    .sim
                    .actors
                    .iter()
                    .enumerate()
                    .all(|(i, a)| a.position.is_finite()
                        && a.health.is_finite()
                        && a.stamina.is_finite()
                        && (0.0..=a.def.stamina).contains(&a.stamina)
                        && (self.navigation.as_ref().is_some_and(|nav| {
                            // A newly active wall can leave an actor on the obstructed side.
                            i != self.sim.hero
                                || nav.placement_blocked
                                || a.health <= 0.0
                                || !state.compiled.enabled[state.compiled.indices[&a.id]]
                        }) || walkable_with(
                            &self.sim.session.bounds,
                            self.sim.obstacles_for(i).iter(),
                            a.position,
                            a.def.radius,
                        ))),
            "invalid action state"
        );
        state.validate()
    }
    fn extract(&self, _state: &RuntimeState, frame: &mut RenderFrame) {
        // First person: the hero's own mesh (and its shadow) would fill the view from inside.
        // `animation.evaluate` extracts before this system.
        if self.hide_hero {
            let hero = &self.sim.actors[self.sim.hero].id;
            for mesh in frame.meshes.iter_mut().filter(|m| &m.id == hero) {
                mesh.hidden = [u64::MAX; 4];
            }
        }
        for (i, actor) in self.sim.actors.iter().enumerate() {
            if actor.health <= 0.0 {
                continue;
            }
            let color = if i == self.sim.hero {
                [0.1, 0.85, 0.87]
            } else {
                [1.0, 0.25, 0.10]
            };
            let y = if i == self.sim.hero {
                self.hero_y()
            } else {
                0.0
            };
            if let Some(active) = &actor.active {
                let ability = &self.sim.library.abilities[&active.ability];
                let elapsed = (self.sim.tick - active.started) as u32;
                if let Some(window) = ability.active {
                    let active_now = window.contains(elapsed);
                    let radius = ability.range;
                    let arc = ability.arc_degrees.to_radians() * 0.5;
                    for j in 0..14 {
                        let angle = actor.yaw - arc + 2.0 * arc * j as f32 / 13.0;
                        let p = actor.position + forward(angle) * radius;
                        frame.instances.push(Instance::new(
                            Mat4::from_scale_rotation_translation(
                                Vec3::new(0.07, if active_now { 0.25 } else { 0.025 }, 0.07),
                                Quat::IDENTITY,
                                Vec3::new(p.x, y + if active_now { 0.5 } else { 0.025 }, p.y),
                            ),
                            color,
                            if active_now { 1.4 } else { 0.4 },
                            false,
                        ));
                    }
                }
            }
            if self.sim.target == Some(i) {
                for j in 0..24 {
                    let angle = j as f32 * std::f32::consts::TAU / 24.0;
                    let p = actor.position + Vec2::new(angle.sin(), angle.cos()) * 0.5;
                    frame.instances.push(Instance::new(
                        Mat4::from_scale_rotation_translation(
                            Vec3::new(0.045, 0.014, 0.045),
                            Quat::IDENTITY,
                            Vec3::new(p.x, y + 0.018, p.y),
                        ),
                        [1.0, 0.65, 0.15],
                        1.0,
                        false,
                    ));
                }
            }
        }
    }
    fn legacy_hud(&self) -> Option<&dyn axiom_runtime::legacy_hud::LegacyHud> {
        Some(self)
    }
    fn hud(&self) -> Option<&dyn axiom_runtime::plugin_hud::Hud> {
        Some(self)
    }
}

/// A button of the HUD.
fn call(action: &str) -> Action {
    Action::Gameplay(RuntimeCommand::Call {
        capability: "action".into(),
        action: action.into(),
        args: json!({}),
    })
}

/// Writes a controller's health into the column of the plugin that owns `core.health`.
fn set_health(state: &mut RuntimeState, id: &str, hp: f32) {
    if let Some(&slot) = state.compiled.indices.get(id) {
        if let Some(column) =
            state.extension_mut::<axiom_core::health::HealthColumn>(axiom_core::health::KEY)
        {
            column.set(slot, hp);
        }
    }
}

impl axiom_runtime::legacy_hud::LegacyHud for ActionSystem {
    fn draw_ui(
        &self,
        ctx: &egui::Context,
        state: &RuntimeState,
        ui_state: &mut UiState,
    ) -> Option<Vec<Action>> {
        if !self.sim.session.hud {
            // Fall back to the generic bar plus the content's bound ui.document.
            return None;
        }
        let mut actions = ui::draw_generic(ctx, state, ui_state);
        egui::Area::new("action_status".into())
            .anchor(egui::Align2::LEFT_TOP, [22.0, 48.0])
            .interactable(false)
            .show(ctx, |ui| {
                let gold = egui::Color32::from_rgb(247, 184, 112);
                ui.label(
                    egui::RichText::new("AXIOM / ACTION LAB")
                        .monospace()
                        .color(gold),
                );
                ui.label(
                    egui::RichText::new(
                        state
                            .compiled
                            .source
                            .title
                            .split('/')
                            .next()
                            .unwrap_or(&state.compiled.source.title)
                            .trim(),
                    )
                    .size(27.0)
                    .strong(),
                );
                let h = &self.sim.actors[self.sim.hero];
                ui.add(
                    egui::ProgressBar::new(h.health / h.max_health)
                        .desired_width(195.0)
                        .text(format!("HP {:.0}/{:.0}", h.health, h.max_health)),
                );
                ui.add(
                    egui::ProgressBar::new(h.stamina / h.def.stamina)
                        .desired_width(195.0)
                        .fill(egui::Color32::from_rgb(69, 169, 135))
                        .text(format!("STAMINA {:.0}", h.stamina)),
                );
                if let Some(active) = &h.active {
                    let a = &self.sim.library.abilities[&active.ability];
                    let elapsed = (self.sim.tick - active.started) as u32;
                    let phase = if a.invulnerable.is_some_and(|w| w.contains(elapsed)) {
                        "INVULNERABLE"
                    } else if a.active.is_some_and(|w| w.contains(elapsed)) {
                        "ACTIVE"
                    } else {
                        "WINDUP / RECOVERY"
                    };
                    ui.label(format!("{} · {phase}", active.ability));
                }
                ui.label(format!(
                    "LOCK · {}",
                    self.sim.external_target.as_deref().unwrap_or_else(|| self
                        .sim
                        .target
                        .map_or("free", |i| &self.sim.actors[i].id))
                ));
                if self.sim.victory() {
                    ui.label(egui::RichText::new("COURT CLEARED").size(23.0).color(gold));
                }
                if let Some(i) = self.sim.target {
                    let target = &self.sim.actors[i];
                    ui.add(
                        egui::ProgressBar::new(target.health / target.max_health)
                            .desired_width(195.0)
                            .fill(egui::Color32::from_rgb(183, 94, 62))
                            .text(format!(
                                "TARGET {:.0}/{:.0}",
                                target.health, target.max_health
                            )),
                    );
                }
                if let Some(target) = self
                    .sim
                    .external_target
                    .as_ref()
                    .and_then(|id| self.sim.combat.as_ref()?.bodies.get(id))
                {
                    ui.add(
                        egui::ProgressBar::new(target.health / target.max_health)
                            .desired_width(195.0)
                            .fill(egui::Color32::from_rgb(183, 94, 62))
                            .text(format!(
                                "TARGET {:.0}/{:.0}",
                                target.health, target.max_health
                            )),
                    );
                }
                if self.sim.defeated() {
                    ui.label(
                        egui::RichText::new("FALLEN · Restart to retry")
                            .size(22.0)
                            .color(gold),
                    );
                }
            });
        if state.compiled.source.resources.contains_key("ui.document") {
            return Some(actions);
        }
        egui::Area::new("action_controls".into())
            .anchor(egui::Align2::CENTER_BOTTOM, [0.0, -20.0])
            .show(ctx, |ui| {
                egui::Frame::new()
                    .fill(egui::Color32::from_black_alpha(205))
                    .inner_margin(12)
                    .show(ui, |ui| {
                        ui.label(if self.pointer_drag() {
                            "WASD move  ·  Middle drag / Q E orbit  ·  Esc pause"
                        } else {
                            "WASD move  ·  Mouse / Q E orbit  ·  Esc pause"
                        });
                        ui.horizontal(|ui| {
                            for name in ["attack", "dodge", "lock"] {
                                let label = format!(
                                    "{} [{}]",
                                    name,
                                    self.buttons[name]
                                        .strip_prefix("Key")
                                        .unwrap_or(&self.buttons[name])
                                );
                                if ui.button(label).clicked() {
                                    actions.push(call(name));
                                }
                            }
                        });
                    });
            });
        Some(actions)
    }
}
