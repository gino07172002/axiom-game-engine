//! `character.move`: walks the entities with `character.controller` (see `axiom_core::character`).
//!
//! What walls stop is a capsule that begins `step_height` above the feet, so low edges and the
//! ground never touch it: it only slides sideways, and rays look for the ground below. That keeps
//! stairs from being a special case, and a large floor from pushing people aside through inexact
//! contacts. Boxes are cut down to what is near a person for the same reason.
//!
//! The colliders no system moves are bucketed once per runtime build; the others are placed anew
//! every step, in which they push, carry and block. A steady step does not allocate.
use crate::trigger::world_matrix;
use crate::world::*;
use anyhow::{ensure, Context, Result};
use axiom_core::camera::{collider_shape, damp, damp_angle, damp_vec};
use axiom_core::character::*;
use axiom_core::raycast::{BlockerGrid, CastScratch, Shape};
use glam::{EulerRot, Mat3, Mat4, Quat, Vec3};
use rapier3d::na;
use rapier3d::parry::{query, shape as parry};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{any::Any, collections::BTreeMap, f32::consts::PI};

/// Only this far (meters) beyond its own size a person feels a box.
const FEEL: f32 = 4.0;
/// Whatever moves farther in one step (meters) has jumped there: it takes nobody along.
const LEAP: f32 = 0.5;
const MAX_FALL: f32 = 50.0;
/// Nobody slides down steep ground faster than this (m/s, each way).
const SLIDES: f32 = 3.0;
/// Half-lives (seconds) of the view and the body after a step up or down, and of crouching.
const STEP_SETTLES: f32 = 0.04;
const CROUCH_SETTLES: f32 = 0.05;
/// Changes of height (meters) that are no more than the ground's own unevenness.
const EVEN: f32 = 0.005;
/// Whoever falls out of the world comes back at the latest here.
const BOTTOM: f32 = -9_000.0;
const MAX_PITCH: f32 = 1.5;

/// The simulated state of one character.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct Walk {
    feet: Vec3,
    velocity: Vec3,
    /// Radians: 0 faces +Z, positive to the left. The view of a first person, else the body.
    yaw: f32,
    pitch: f32,
    grounded: bool,
    crouched: bool,
    /// How far the feet are above where they are shown, just after a step.
    lag: f32,
    /// How far crouching has lowered the eyes.
    lowered: f32,
    /// What sliding down steep ground adds to the velocity, sideways.
    slip: Vec3,
    /// The entity it stands on, when that one moves.
    on: Option<Carrier>,
    jump_held: bool,
    /// `character.control`.
    controlled: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct Carrier {
    id: String,
    /// Where that was when it was last stood on.
    at: Mat4,
}

struct Character {
    slot: usize,
    id: String,
    def: CharacterController,
    camera: Option<usize>,
    /// The camera follows somebody: this is a third person.
    third: bool,
    walk: Walk,
    /// Index of `walk.on` in `CharacterSystem::movers`.
    on: Option<usize>,
    /// Position and rotation written last; others mean that something else put it there.
    wrote: Option<([f32; 3], [f32; 4])>,
    squeezed: bool,
    walls: u32,
}

/// A collider that some system moves.
struct Mover {
    slot: usize,
    dynamic: bool,
    now: Mat4,
    shape: Shape,
    bounds: (Vec3, Vec3),
}

#[derive(Clone, Copy)]
struct Near {
    shape: Shape,
    mover: Option<usize>,
    /// It carries but does not stop anybody (`pushes`).
    only_ground: bool,
}

pub struct CharacterSystem {
    all: Vec<Character>,
    grid: BlockerGrid,
    movers: Vec<Mover>,
    scratch: CastScratch,
    near: Vec<Near>,
    slots: SlotTracker,
    /// Set when a spawned entity brings a controller, which is not supported.
    halted: Option<String>,
}

fn yaw_of(rotation: [f32; 4]) -> Option<f32> {
    let ahead = Quat::from_array(rotation) * Vec3::Z;
    (ahead.x.hypot(ahead.z) > 1e-3).then(|| ahead.x.atan2(ahead.z))
}

fn ahead(yaw: f32) -> Vec3 {
    Vec3::new(yaw.sin(), 0.0, yaw.cos())
}

fn flat(v: Vec3) -> Vec3 {
    Vec3::new(v.x, 0.0, v.z)
}

enum Solid {
    Box(parry::Cuboid),
    Capsule(parry::Capsule),
    Ball(parry::Ball),
    Triangle(parry::Triangle),
}

impl Solid {
    fn get(&self) -> &dyn parry::Shape {
        match self {
            Self::Box(s) => s,
            Self::Capsule(s) => s,
            Self::Ball(s) => s,
            Self::Triangle(s) => s,
        }
    }

    /// The part of `shape` within `reach` of `origin`, in coordinates from there.
    fn of(shape: &Shape, origin: Vec3, reach: f32) -> Option<(na::Isometry3<f32>, Self)> {
        match *shape {
            Shape::Box { center, axes, half } => {
                let from = center - origin;
                let (mut middle, mut size) = (from, Vec3::ZERO);
                for i in 0..3 {
                    let own = -from.dot(axes[i]);
                    let (lo, hi) = ((own - reach).max(-half[i]), (own + reach).min(half[i]));
                    if lo > hi {
                        return None;
                    }
                    middle += axes[i] * (lo + hi) * 0.5;
                    size[i] = ((hi - lo) * 0.5).max(1e-4);
                }
                // A mirrored box is the same box; a rotation cannot mirror.
                let mirrored = axes[0].cross(axes[1]).dot(axes[2]) < 0.0;
                let z = if mirrored { -axes[2] } else { axes[2] };
                let turn = Quat::from_mat3(&Mat3::from_cols(axes[0], axes[1], z)).normalize();
                let at = crate::physics::isometry(turn, middle);
                Some((at, Self::Box(parry::Cuboid::new(vector(size)))))
            }
            Shape::Triangle { a, b, c } => {
                let corner = |p: Vec3| na::Point3::from(vector(p - origin));
                let triangle = parry::Triangle::new(corner(a), corner(b), corner(c));
                Some((na::Isometry3::identity(), Self::Triangle(triangle)))
            }
            Shape::Capsule { a, b, radius } => {
                let at = crate::physics::isometry(Quat::IDENTITY, (a + b) * 0.5 - origin);
                let arm = (b - a) * 0.5;
                Some(if arm.length() < 1e-4 {
                    (at, Self::Ball(parry::Ball::new(radius)))
                } else {
                    let end = na::Point3::from(vector(arm));
                    (at, Self::Capsule(parry::Capsule::new(-end, end, radius)))
                })
            }
        }
    }
}

fn vector(v: Vec3) -> na::Vector3<f32> {
    na::Vector3::new(v.x, v.y, v.z)
}
fn vec3(v: &na::Vector3<f32>) -> Vec3 {
    Vec3::new(v.x, v.y, v.z)
}

struct Ground {
    y: f32,
    normal: Vec3,
    mover: Option<usize>,
}

/// One person's body and what is around it.
struct Space<'a> {
    near: &'a [Near],
    radius: f32,
    step: f32,
    height: f32,
}

impl Space<'_> {
    /// The body of somebody `height` tall, from the feet.
    fn body(&self, height: f32) -> (na::Isometry3<f32>, parry::Capsule) {
        let half = (height - self.step) * 0.5 - self.radius;
        let middle = Vec3::Y * (height + self.step) * 0.5;
        (
            crate::physics::isometry(Quat::IDENTITY, middle),
            parry::Capsule::new_y(half, self.radius),
        )
    }

    fn solids(&self, feet: Vec3) -> impl Iterator<Item = (na::Isometry3<f32>, Solid)> + '_ {
        let reach = FEEL + self.height;
        let stops = self.near.iter().filter(|n| !n.only_ground);
        stops.filter_map(move |n| Solid::of(&n.shape, feet, reach))
    }

    /// What the body meets first on the way: which part of it was free, and the direction out of
    /// what is there.
    fn cast(&self, feet: Vec3, way: Vec3) -> Option<(f32, Vec3)> {
        let (at, body) = self.body(self.height);
        let options = query::ShapeCastOptions {
            max_time_of_impact: 1.0,
            target_distance: SKIN,
            stop_at_penetration: false,
            compute_impact_geometry_on_penetration: true,
        };
        let mut first: Option<(f32, Vec3)> = None;
        for (to, solid) in self.solids(feet) {
            let still = na::Vector3::zeros();
            let (move_, to_shape) = (vector(way), solid.get());
            // Every pair of these shapes is supported.
            let hit = query::cast_shapes(&at, &move_, &body, &to, &still, to_shape, options);
            let Ok(Some(hit)) = hit else { continue };
            let out = vec3(&(to.rotation * hit.normal2.into_inner()));
            // Along a wall is not into it.
            if out.dot(way) > -1e-3 * way.length() {
                continue;
            }
            if first.is_none_or(|(t, _)| hit.time_of_impact < t) {
                first = Some((hit.time_of_impact, out));
            }
        }
        first
    }

    /// Goes sideways, along what is in the way. `walls` gets the directions out of it.
    fn slide(&self, mut feet: Vec3, mut way: Vec3, walls: &mut Walls) -> Vec3 {
        for _ in 0..4 {
            if way.length_squared() < 1e-14 {
                break;
            }
            let Some((free, out)) = self.cast(feet, way) else {
                return feet + way;
            };
            feet += way * free;
            way *= 1.0 - free;
            let out = flat(out).try_normalize().unwrap_or(-way.normalize());
            way = not_against(way, out);
            // Into the corner of two walls.
            if walls.iter().any(|w| way.dot(w) < -1e-6) {
                way = Vec3::ZERO;
            }
            walls.add(out);
        }
        feet
    }

    /// The smallest distance to anything (negative: that deep inside), and the direction out.
    fn closest(&self, feet: Vec3, height: f32, sideways: bool) -> Option<(f32, Vec3)> {
        let (at, body) = self.body(height);
        let mut closest: Option<(f32, Vec3)> = None;
        for (to, solid) in self.solids(feet) {
            let Ok(Some(c)) = query::contact(&at, &body, &to, solid.get(), SKIN) else {
                continue;
            };
            let out = vec3(&c.normal2);
            if sideways && flat(out).length() < 0.3 {
                continue;
            }
            if closest.is_none_or(|(d, _)| c.dist < d) {
                closest = Some((c.dist, out));
            }
        }
        closest
    }

    /// Whether somebody `height` tall has room here.
    fn fits(&self, feet: Vec3, height: f32) -> bool {
        self.closest(feet, height, false)
            .is_none_or(|(distance, _)| distance > -EVEN)
    }

    /// Moves aside from what has come too close; whether that did not help.
    fn make_way(&self, mut feet: Vec3) -> (Vec3, bool) {
        for _ in 0..4 {
            match self.closest(feet, self.height, true) {
                Some((distance, out)) if distance < SKIN - 0.002 => {
                    let side = flat(out);
                    let way = side * (SKIN - distance) / side.length_squared();
                    feet = self.slide(feet, way.clamp_length_max(0.25), &mut Walls::default());
                }
                _ => return (feet, false),
            }
        }
        let left = self.closest(feet, self.height, true);
        (feet, left.is_some_and(|(distance, _)| distance < -EVEN))
    }

    /// The ground below the middle, from `up` above the feet to `down` below them; without any (a
    /// gap, an edge) what still carries the rim of the foot.
    fn ground(&self, feet: Vec3, up: f32, down: f32) -> Option<Ground> {
        self.below(feet, up, down).or_else(|| {
            let rim = (0..8).filter_map(|i| {
                let (sin, cos) = (i as f32 * PI / 4.0).sin_cos();
                let aside = Vec3::new(cos, 0.0, sin) * self.radius * 0.7;
                self.below(feet + aside, up, down)
            });
            rim.max_by(|a, b| a.y.total_cmp(&b.y))
        })
    }

    fn below(&self, at: Vec3, up: f32, down: f32) -> Option<Ground> {
        let (from, way) = (at + Vec3::Y * up, Vec3::NEG_Y * (up + down));
        let hits = self.near.iter();
        let hits = hits.filter_map(|n| Some((n.shape.cast(from, way, 0.0)?, n)));
        let (t, on) = hits.min_by(|a, b| a.0.total_cmp(&b.0))?;
        let point = from + way * t;
        Some(Ground {
            y: point.y,
            // Seen from just above: on the edge of a box its top counts, not its side.
            normal: on.shape.normal_at(point + Vec3::Y * 1e-3),
            mover: on.mover,
        })
    }
}

/// The directions out of the walls met in one step.
#[derive(Default)]
struct Walls {
    all: [Vec3; 4],
    count: usize,
}

impl Walls {
    fn add(&mut self, out: Vec3) {
        if self.count < self.all.len() {
            self.all[self.count] = out;
            self.count += 1;
        }
    }
    fn iter(&self) -> impl Iterator<Item = Vec3> + '_ {
        self.all[..self.count].iter().copied()
    }
}

/// What the input asks of one character.
struct Wish {
    /// Meters per second.
    velocity: Vec3,
    crouch: bool,
    jump: bool,
}

impl Character {
    fn authored(state: &RuntimeState, slot: usize) -> (Vec3, f32) {
        let t = state.compiled.entities[slot].transform.as_ref();
        t.map_or((Vec3::ZERO, 0.0), |t| {
            let yaw = yaw_of(t.rotation).unwrap_or(0.0);
            (Vec3::from_array(t.position), yaw)
        })
    }

    /// Puts it at rest somewhere.
    fn place(&mut self, feet: Vec3, yaw: f32) {
        self.walk = Walk {
            feet,
            yaw,
            velocity: Vec3::ZERO,
            slip: Vec3::ZERO,
            grounded: false,
            lag: 0.0,
            on: None,
            ..self.walk.clone()
        };
        self.on = None;
    }

    /// Finds what `walk` says it stands on.
    fn stand(&mut self, movers: &[Mover], state: &RuntimeState) {
        let id = self.walk.on.as_ref().map(|on| &on.id);
        let slot = id.and_then(|id| state.compiled.indices.get(id));
        self.on = slot.and_then(|slot| movers.iter().position(|m| m.slot == *slot));
        if self.on.is_none() {
            self.walk.on = None;
        }
    }

    fn height(&self) -> f32 {
        if self.walk.crouched {
            self.def.crouch_height
        } else {
            self.def.height
        }
    }

    fn wish(&mut self, state: &RuntimeState, input: &ActionMap) -> Wish {
        let (def, w) = (&self.def, &mut self.walk);
        let axis = |name: &str| match name {
            "" => 0.0,
            name => input.axis(name).clamp(-1.0, 1.0),
        };
        let held = |name: &str| !name.is_empty() && input.pressed(name);
        if w.controlled {
            let turn = def.input.look_speed.to_radians() * FIXED_DT;
            w.yaw = wrap(w.yaw + axis(&def.input.yaw) * turn);
            w.pitch = (w.pitch + axis(&def.input.pitch) * turn).clamp(-MAX_PITCH, MAX_PITCH);
        }
        let jump = held(&def.input.jump);
        let pressed = jump && !w.jump_held;
        w.jump_held = jump;
        let stopped = state.control_suppressed_at(self.slot);
        if !w.controlled || stopped.contains(ControlFlags::MOVE) {
            return Wish {
                velocity: Vec3::ZERO,
                crouch: false,
                jump: false,
            };
        }
        // The camera steps later: this is the picture that was last seen.
        let picture = self.camera.filter(|_| self.third).and_then(|camera| {
            let t = state.transforms[camera].as_ref()?;
            let turned = Quat::from_array(t.rotation) * Quat::from_rotation_y(PI);
            yaw_of(turned.to_array())
        });
        let forward = ahead(picture.unwrap_or(w.yaw));
        let right = forward.cross(Vec3::Y);
        let way = forward * axis(&def.input.forward) + right * axis(&def.input.right);
        let crouch = held(&def.input.crouch);
        let speed = match (crouch || w.crouched, held(&def.input.run)) {
            (true, _) => def.crouch_speed,
            (false, true) => def.run_speed,
            (false, false) => def.speed,
        };
        Wish {
            velocity: way.clamp_length_max(1.0) * speed,
            crouch,
            jump: pressed,
        }
    }

    /// One fixed step among what is `near`.
    fn step(&mut self, wish: Wish, near: &[Near], movers: &[Mover]) {
        let dt = FIXED_DT;
        let mut space = Space {
            near,
            radius: self.def.radius,
            step: self.def.step_height,
            height: self.height(),
        };
        let mut feet = self.walk.feet;
        let carrier = self.on.map(|on| &movers[on]).zip(self.walk.on.as_ref());
        if let Some((m, was)) = carrier.filter(|(m, was)| m.now != was.at) {
            let to = (m.now * was.at.inverse()).transform_point3(feet);
            // Not finite: it had no extent before.
            if to.is_finite() && to.distance(feet) < LEAP {
                feet = space.slide(feet, flat(to - feet), &mut Walls::default());
                feet.y = to.y;
            }
        }
        (feet, self.squeezed) = space.make_way(feet);
        if wish.crouch {
            self.walk.crouched = true;
        } else if self.walk.crouched && space.fits(feet, self.def.height) {
            self.walk.crouched = false;
        }
        space.height = self.height();

        let w = &mut self.walk;
        let response = self.def.response * if w.grounded { 1.0 } else { 4.0 };
        let mut speed = damp_vec(flat(w.velocity), wish.velocity, response, dt);
        let mut slip = w.slip;
        if w.grounded {
            slip = damp_vec(slip, Vec3::ZERO, response, dt);
        }
        let mut fall = w.velocity.y;
        if wish.jump && w.grounded && !w.crouched && self.def.jump_speed > 0.0 {
            w.grounded = false;
            fall = self.def.jump_speed;
        }
        let mut walls = Walls::default();
        let mut to = space.slide(feet, (speed + slip) * dt, &mut walls);
        for out in walls.iter() {
            speed = not_against(speed, out);
            slip = not_against(slip, out);
        }
        self.walls = walls.count as u32;

        let steepest = self.def.max_slope.to_radians();
        let walks = |g: &Ground| g.normal.y >= steepest.cos() - 1e-4;
        // Slopes also count where no step may be.
        let reach = |way: f32| self.def.step_height.max(way * steepest.tan()) + 0.02;
        let mut on = None;
        if w.grounded {
            let reach = reach(flat(to - feet).length());
            match space.ground(to, reach, reach) {
                Some(g) if walks(&g) => {
                    let (n, way) = (g.normal, flat(to - feet));
                    let slope = -(n.x * way.x + n.z * way.z) / n.y;
                    let up = Vec3::new(to.x, g.y, to.z);
                    // There may be no room for the head up there.
                    if g.y > feet.y + EVEN
                        && !space.fits(up, space.height)
                        && space.fits(feet, space.height)
                    {
                        to = feet;
                        speed = Vec3::ZERO;
                        on = self.on;
                    } else {
                        let step = g.y - feet.y - slope;
                        if step.abs() > EVEN {
                            w.lag += step;
                        }
                        to = up;
                        on = g.mover;
                    }
                    fall = 0.0;
                }
                Some(g) => {
                    // Too steep: not up there, and down from here.
                    let down = flat(g.normal).normalize_or_zero();
                    to = feet + not_against(to - feet, down);
                    speed = not_against(speed, down);
                    match space.ground(to, reach, reach).filter(walks) {
                        Some(g) => {
                            to.y = g.y;
                            on = g.mover;
                            fall = 0.0;
                        }
                        None => w.grounded = false,
                    }
                }
                None => w.grounded = false,
            }
        }
        if !w.grounded {
            fall = (fall - self.def.gravity * dt).max(-MAX_FALL);
            let way = fall * dt;
            if way > 0.0 {
                match space.cast(to, Vec3::Y * way) {
                    Some((free, _)) => {
                        to.y += way * free;
                        fall = 0.0;
                    }
                    None => to.y += way,
                }
            } else {
                match space.ground(to, reach(0.0), -way) {
                    Some(g) if walks(&g) => {
                        let up = g.y - to.y;
                        if up > EVEN {
                            w.lag += up;
                        }
                        to.y = g.y;
                        fall = 0.0;
                        w.grounded = true;
                        on = g.mover;
                    }
                    Some(g) => {
                        // Down a steep slope, never through it nor up.
                        let down = flat(g.normal).normalize_or_zero();
                        let level = Vec3::new(to.x, feet.y, to.z);
                        let back = feet + not_against(level - feet, down) - level;
                        speed = not_against(speed, down);
                        let surface = g.y - g.normal.dot(back) / g.normal.y;
                        to += back;
                        to.y = (to.y + way).max(surface);
                        fall = fall.max(-SLIDES);
                        slip += flat(g.normal) * g.normal.y * self.def.gravity * dt;
                        slip = slip.clamp_length_max(SLIDES);
                    }
                    None => match space.cast(to, Vec3::Y * way) {
                        // The edge of something beside the feet: off it.
                        Some((free, out)) => {
                            to.y += way * free;
                            let rest = Vec3::Y * way * (1.0 - free);
                            let along = rest - out * rest.dot(out);
                            let aside = space.slide(to, flat(along), &mut Walls::default());
                            // Not between two edges, nor from a point right below.
                            if aside.distance(to) > 0.5 * flat(along).length() && out.y < 0.98 {
                                to = aside + Vec3::Y * along.y;
                            } else {
                                fall = 0.0;
                                w.grounded = true;
                            }
                        }
                        None => to.y += way,
                    },
                }
            }
        }
        w.feet = to;
        w.velocity = speed + Vec3::Y * fall;
        w.slip = slip;
        if on != self.on {
            self.on = on;
            w.on = None;
        }
        if let (Some(on), Some(was)) = (on, &mut w.on) {
            was.at = movers[on].now;
        }
        let most = self.def.step_height + 0.05;
        w.lag = damp(w.lag, 0.0, STEP_SETTLES, dt).clamp(-most, most);
        let lowered = self.def.height - space.height;
        w.lowered = damp(w.lowered, lowered, CROUCH_SETTLES, dt);
        let going = speed + slip;
        if self.third && wish.velocity.length() > 1e-3 && going.length() > 1e-2 {
            let to = going.x.atan2(going.z);
            w.yaw = damp_angle(w.yaw, to, self.def.turn, dt);
        }
    }

    fn write(&mut self, state: &mut RuntimeState) {
        let w = &self.walk;
        let at = w.feet - Vec3::Y * w.lag;
        let turn = Quat::from_rotation_y(w.yaw);
        if let Some(t) = &mut state.transforms[self.slot] {
            t.position = at.to_array();
            t.rotation = turn.to_array();
            self.wrote = Some((t.position, t.rotation));
        }
        let eyes = self.camera.filter(|_| !self.third);
        if let Some(t) = eyes.and_then(|c| state.transforms[c].as_mut()) {
            t.position = (at + Vec3::Y * (self.def.eye_height - w.lowered)).to_array();
            let look = Quat::from_euler(EulerRot::YXZ, w.yaw + PI, w.pitch, 0.0);
            t.rotation = look.to_array();
        }
    }

    fn json(&self) -> Value {
        let w = &self.walk;
        let round = |v: f32| (f64::from(v) * 1000.0).round() / 1000.0;
        json!({
            "feet": w.feet.to_array().map(round),
            "speed": round((flat(w.velocity) + w.slip).length()),
            "fall": round(-w.velocity.y),
            "yaw": round(w.yaw.to_degrees()),
            "pitch": round(w.pitch.to_degrees()),
            "grounded": w.grounded,
            "crouched": w.crouched,
            "on": w.on.as_ref().map(|on| &on.id),
            "walls": self.walls,
            "squeezed": self.squeezed,
            "controlled": w.controlled,
            "view": match self.camera {
                None => "none",
                Some(_) if self.third => "third",
                Some(_) => "first",
            },
        })
    }
}

/// `way` without the part of it that goes against `out`.
fn not_against(way: Vec3, out: Vec3) -> Vec3 {
    way - out * way.dot(out).min(0.0)
}

fn wrap(angle: f32) -> f32 {
    (angle + PI).rem_euclid(2.0 * PI) - PI
}

impl CharacterSystem {
    pub fn new(state: &RuntimeState) -> Result<Self> {
        let c = &state.compiled;
        let mut all = vec![];
        for (slot, e) in c.entities.iter().enumerate() {
            let Some(def) = controller_of(e)? else {
                continue;
            };
            def.validate()
                .with_context(|| format!("{CONTROLLER} on {}", e.id))?;
            let camera = match &def.camera {
                Some(id) => Some(*c.indices.get(id).with_context(|| format!("camera {id}"))?),
                None => None,
            };
            let (feet, yaw) = Character::authored(state, slot);
            all.push(Character {
                slot,
                id: e.id.clone(),
                third: camera.is_some_and(|c_| !is_eyes(&c.entities[c_])),
                camera,
                def,
                walk: Walk {
                    feet,
                    velocity: Vec3::ZERO,
                    slip: Vec3::ZERO,
                    yaw,
                    pitch: 0.0,
                    grounded: false,
                    crouched: false,
                    lag: 0.0,
                    lowered: 0.0,
                    on: None,
                    jump_held: false,
                    controlled: true,
                },
                on: None,
                wrote: None,
                squeezed: false,
                walls: 0,
            });
        }
        let (mut still, mut movers) = (vec![], vec![]);
        let mut triangles = crate::collision::Triangles::default();
        if !all.is_empty() {
            for (slot, e) in c.entities.iter().enumerate() {
                let Some(collider) = e.collider.as_ref().filter(|c| !c.sensor) else {
                    continue;
                };
                if state.transforms[slot].is_none() {
                    continue;
                }
                let moved = axiom_core::navigation::moved_by_system(
                    &c.entities,
                    &c.parents,
                    &state.registry.movers,
                    slot,
                );
                let now = world_matrix(state, slot);
                let Some(shape) = collider_shape(collider, now) else {
                    let place = |shape| still.push((shape, slot as u32));
                    triangles.place(&c.source, collider, now, place)?;
                    continue;
                };
                if moved {
                    let body = e.body.as_ref();
                    movers.push(Mover {
                        slot,
                        dynamic: body
                            .is_some_and(|b| b.kind == axiom_core::physics::BodyKind::Dynamic),
                        now,
                        bounds: shape.bounds(0.0),
                        shape,
                    });
                } else {
                    still.push((shape, slot as u32));
                }
            }
        }
        ensure!(
            movers.len() <= MAX_MOVING_SOLIDS,
            "more than {MAX_MOVING_SOLIDS} colliders are moved by systems"
        );
        Ok(Self {
            all,
            grid: BlockerGrid::new(still, 0.0),
            near: Vec::with_capacity(64),
            movers,
            scratch: CastScratch::default(),
            slots: SlotTracker::new(state),
            halted: None,
        })
    }

    fn place_movers(&mut self, state: &RuntimeState) {
        for m in &mut self.movers {
            let now = world_matrix(state, m.slot);
            if m.now != now {
                m.now = now;
                let collider = state.compiled.entities[m.slot].collider.as_ref();
                if let Some(shape) = collider.and_then(|c| collider_shape(c, m.now)) {
                    m.shape = shape;
                    m.bounds = m.shape.bounds(0.0);
                }
            }
        }
    }

    /// Collects what one character can meet in this step.
    fn look_around(&mut self, state: &RuntimeState, i: usize) {
        let me = &self.all[i];
        let w = &me.walk;
        // As far as a carrier, what pushes it and its own way can take it.
        let far = me.def.radius + LEAP + 1.5 + w.velocity.length() * FIXED_DT;
        let (lo, hi) = (
            w.feet - Vec3::new(far, far + me.def.step_height, far),
            w.feet + Vec3::new(far, far + me.def.height, far),
        );
        let c = &state.compiled;
        let others = |slot: usize| {
            let mut above = std::iter::successors(Some(slot), |&i| c.parents[i]).take(c.len());
            c.enabled[slot] && !above.any(|i| i == me.slot)
        };
        let near = &mut self.near;
        near.clear();
        let grid = &self.grid;
        grid.near(lo, hi, &mut self.scratch, |i| {
            if others(grid.owner(i) as usize) {
                near.push(Near {
                    shape: *grid.shape(i),
                    mover: None,
                    only_ground: false,
                });
            }
        });
        for (i, m) in self.movers.iter().enumerate() {
            let (a, b) = m.bounds;
            if a.cmple(hi).all() && b.cmpge(lo).all() && others(m.slot) {
                near.push(Near {
                    shape: m.shape,
                    mover: Some(i),
                    only_ground: me.def.pushes && m.dynamic,
                });
            }
        }
    }

    fn find(&self, args: &Value) -> Result<usize> {
        let id = args.get("id").and_then(Value::as_str);
        let id = id.with_context(|| format!("needs {{\"id\":\"entity with {CONTROLLER}\"}}"))?;
        self.all.iter().position(|c| c.id == id).ok_or_else(|| {
            axiom_core::Diagnostic::error(
                "not_found",
                "/args/id",
                format!("{id} has no {CONTROLLER}"),
            )
        })
    }

    fn metrics_json(&self) -> Value {
        let all = self.all.iter().map(|c| (c.id.clone(), c.json()));
        json!({
            "characters": all.collect::<serde_json::Map<_, _>>(),
            "solids": self.grid.len(),
            "moving_solids": self.movers.len(),
            "halted": self.halted,
        })
    }
}

fn check_place(args: &Value) -> Result<(Vec3, Option<f32>, Option<f32>)> {
    let position = args.get("position").context("needs position [x,y,z]")?;
    let position: [f32; 3] = serde_json::from_value(position.clone()).context("position")?;
    ensure!(
        position.iter().all(|v| v.is_finite() && v.abs() <= 9_000.0),
        "position must be within 9000 meters"
    );
    let angle = |name: &str, most: f32| -> Result<Option<f32>> {
        let Some(v) = args.get(name) else {
            return Ok(None);
        };
        let v = v.as_f64().map(|v| v as f32).filter(|v| v.abs() <= most);
        let v = v.with_context(|| format!("{name} must be -{most}..{most} degrees"))?;
        Ok(Some(v.to_radians()))
    };
    Ok((
        Vec3::from_array(position),
        angle("yaw", 3600.0)?,
        angle("pitch", 85.0)?,
    ))
}

impl RuntimeSystem for CharacterSystem {
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn step(&mut self, state: &mut RuntimeState, input: &ActionMap) {
        if self.halted.is_some() {
            return;
        }
        let spawned = self
            .slots
            .first_spawned(state, |e| e.components.contains_key(CONTROLLER));
        if let Some(slot) = spawned {
            let id = &state.compiled.entities[slot].id;
            self.halted = Some(format!(
                "{id} was spawned with {CONTROLLER}; spawned characters are not supported"
            ));
            return;
        }
        self.place_movers(state);
        for i in 0..self.all.len() {
            let c = &mut self.all[i];
            let Some(t) = &state.transforms[c.slot] else {
                continue;
            };
            if !c.def.enabled || !state.compiled.enabled[c.slot] {
                continue;
            }
            if c.wrote != Some((t.position, t.rotation)) {
                let yaw = yaw_of(t.rotation).unwrap_or(c.walk.yaw);
                c.place(Vec3::from_array(t.position), yaw);
            }
            let wish = c.wish(state, input);
            self.look_around(state, i);
            let c = &mut self.all[i];
            c.step(wish, &self.near, &self.movers);
            if let (Some(on), None) = (c.on, &c.walk.on) {
                let m = &self.movers[on];
                let id = state.compiled.entities[m.slot].id.clone();
                c.walk.on = Some(Carrier { id, at: m.now });
            }
            let lost = c.def.restart_below.unwrap_or(BOTTOM);
            if c.walk.feet.y < lost.max(BOTTOM) || !c.walk.feet.is_finite() {
                let (feet, yaw) = Character::authored(state, c.slot);
                c.place(feet, yaw);
                c.walk.pitch = 0.0;
            }
            c.write(state);
        }
    }
    fn pointer(&mut self, dx: f32, dy: f32) {
        for c in &mut self.all {
            if !(c.def.input.mouse && c.def.enabled && c.walk.controlled) {
                continue;
            }
            let turn = c.def.input.mouse_speed.to_radians();
            c.walk.yaw = wrap(c.walk.yaw - dx * turn);
            c.walk.pitch = (c.walk.pitch - dy * turn).clamp(-MAX_PITCH, MAX_PITCH);
        }
    }
    fn transfer(
        &mut self,
        old: &dyn RuntimeSystem,
        _previous: &RuntimeState,
        next: &mut RuntimeState,
    ) -> Result<()> {
        // `WorldRuntime::adopt` keeps the place of an entity whose authored one is unchanged;
        // whoever was put elsewhere by the edit starts there.
        let Some(old) = old.as_any().downcast_ref::<Self>() else {
            return Ok(());
        };
        self.place_movers(next);
        for c in &mut self.all {
            let Some(was) = old.all.iter().find(|o| o.id == c.id) else {
                continue;
            };
            let here = next.transforms[c.slot].as_ref();
            let here = here.map(|t| (t.position, t.rotation));
            if was.wrote.is_none() || here != was.wrote {
                c.walk.controlled = was.walk.controlled;
                continue;
            }
            c.walk = was.walk.clone();
            c.wrote = was.wrote;
            c.stand(&self.movers, next);
        }
        Ok(())
    }
    fn checkpoint_supported(&self) -> bool {
        true
    }
    fn save_state(&self, _state: &RuntimeState) -> Option<Result<Value>> {
        let all = self.all.iter().map(|c| (&c.id, &c.walk));
        let all: BTreeMap<_, _> = all.collect();
        Some(serde_json::to_value(all).map_err(Into::into))
    }
    fn load_state(&mut self, state: &mut RuntimeState, saved: &Value) -> Result<()> {
        let mut saved: BTreeMap<String, Walk> =
            serde_json::from_value(saved.clone()).context("character.move checkpoint state")?;
        ensure!(
            saved.len() == self.all.len(),
            "checkpoint characters do not match the content"
        );
        self.place_movers(state);
        for c in &mut self.all {
            let walk = saved.remove(&c.id);
            let walk = walk.with_context(|| format!("checkpoint has no character {}", c.id))?;
            let carried = walk.on.as_ref().is_none_or(|on| on.at.is_finite());
            let numbers = [walk.yaw, walk.pitch, walk.lag, walk.lowered];
            ensure!(
                walk.feet.is_finite()
                    && walk.velocity.is_finite()
                    && walk.slip.is_finite()
                    && carried
                    && numbers.iter().all(|v| v.is_finite()),
                "invalid checkpoint state of character {}",
                c.id
            );
            c.walk = walk;
            c.stand(&self.movers, state);
            // Of somebody disabled the place may be another one: then it is taken over.
            let shown = c.walk.feet - Vec3::Y * c.walk.lag;
            let here = state.transforms[c.slot].as_ref();
            c.wrote = here
                .map(|t| (t.position, t.rotation))
                .filter(|(position, _)| *position == shown.to_array());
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
        if capability != "character" {
            return None;
        }
        Some((|| {
            let i = self.find(args)?;
            match action {
                "inspect" => {}
                "place" => {
                    let (feet, yaw, pitch) = check_place(args)?;
                    let c = &mut self.all[i];
                    c.place(feet, yaw.map_or(c.walk.yaw, wrap));
                    c.walk.pitch = pitch.unwrap_or(c.walk.pitch);
                    c.write(state);
                }
                "control" => {
                    let on = args.get("enabled").and_then(Value::as_bool);
                    self.all[i].walk.controlled = on.context("needs enabled: true or false")?;
                }
                other => anyhow::bail!("unknown character action {other}"),
            }
            Ok(self.all[i].json())
        })())
    }
    fn check_command(
        &self,
        _state: &RuntimeState,
        capability: &str,
        action: &str,
        args: &Value,
    ) -> Option<Result<()>> {
        if capability != "character" {
            return None;
        }
        Some(self.find(args).and_then(|_| match action {
            "place" => check_place(args).map(drop),
            _ => Ok(()),
        }))
    }
    fn metrics(&self) -> BTreeMap<String, Value> {
        BTreeMap::from([("character".into(), self.metrics_json())])
    }
}

fn check_id(args: &Value) -> Result<()> {
    ensure!(
        args.get("id").and_then(Value::as_str).is_some(),
        "needs {{\"id\":\"entity with {CONTROLLER}\"}}"
    );
    Ok(())
}

pub fn register(r: &mut RuntimeRegistry) {
    r.authoring.action(
        "character.place",
        "character",
        json!({"id":"entity with character.controller","position":"[x,y,z] of the feet","yaw":"optional degrees: 0 faces +Z, positive to the left","pitch":"optional degrees, positive looks up","effect":"stands there at rest"}),
        |v| {
            check_id(v)?;
            check_place(v).map(drop)
        },
    );
    r.authoring.action(
        "character.control",
        "character",
        json!({"id":"entity with character.controller","enabled":"bool: whether the input moves and turns it (a cutscene, a menu); gravity, doors and lifts still do"}),
        |v| {
            check_id(v)?;
            ensure!(
                v.get("enabled").is_some_and(Value::is_boolean),
                "needs enabled: true or false"
            );
            Ok(())
        },
    );
    r.authoring.action(
        "character.inspect",
        "character",
        json!({"id":"entity with character.controller; feet, speed, fall (m/s down), yaw, pitch, grounded, crouched, on (the entity that carries it), walls (met in the last step), squeezed, controlled, view"}),
        check_id,
    );
    r.factories.insert(SYSTEM.into(), |state| {
        Ok(Box::new(CharacterSystem::new(state)?))
    });
}
