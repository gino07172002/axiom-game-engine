//! `character.controller`: somebody on foot. The runtime system `character.move` walks the entity
//! through the `physics.collider` shapes of the world: walls stop it, steps up to `step_height`
//! and slopes up to `max_slope` do not, doors push it aside and lifts carry it.
//!
//! The entity is where the feet are and faces its local +Z, like everything that walks. Whose
//! view it is comes from `camera`: a camera with `camera.follow` makes a third person (the
//! directions are those of the picture, the body turns to where it goes), a plain one is the eyes
//! of a first person, and without one the entity steers by its own heading.
//! See docs/character.zh-TW.md.
use crate::{CompiledEntity, Diagnostic};
use anyhow::{ensure, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;

pub const CONTROLLER: &str = "character.controller";
pub const SYSTEM: &str = "character.move";
pub const MAX_CHARACTERS: usize = 16;
/// Colliders that other systems move, per world with characters.
pub const MAX_MOVING_SOLIDS: usize = 1024;
/// The body ends this far from what it touches (meters).
pub const SKIN: f32 = 0.015;

fn yes() -> bool {
    true
}
fn is_false(v: &bool) -> bool {
    !*v
}
fn default_height() -> f32 {
    1.7
}
fn default_radius() -> f32 {
    0.25
}
fn default_step_height() -> f32 {
    0.3
}
fn default_max_slope() -> f32 {
    50.0
}
fn default_speed() -> f32 {
    2.3
}
fn default_run_speed() -> f32 {
    4.8
}
fn default_crouch_height() -> f32 {
    1.1
}
fn default_crouch_speed() -> f32 {
    1.2
}
fn default_response() -> f32 {
    0.06
}
fn default_turn() -> f32 {
    0.08
}
fn default_gravity() -> f32 {
    9.81
}
fn default_eye_height() -> f32 {
    1.55
}
fn default_look_speed() -> f32 {
    120.0
}
fn default_mouse_speed() -> f32 {
    0.12
}

/// `input.bindings` names (never keys); "" = none.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields, default)]
pub struct CharacterInput {
    /// Axis: positive walks forward.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub forward: String,
    /// Axis: positive walks to the right.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub right: String,
    /// Axis: positive turns the view to the left, like the yaw axis of `camera.follow`.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub yaw: String,
    /// Axis: positive looks up.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub pitch: String,
    /// Buttons, while they are held.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub run: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub crouch: String,
    /// Button, when it goes down.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub jump: String,
    /// The captured mouse turns the view.
    #[serde(skip_serializing_if = "is_false")]
    pub mouse: bool,
    /// Degrees per second at full `yaw` and `pitch`.
    pub look_speed: f32,
    /// Degrees per count of the mouse.
    pub mouse_speed: f32,
}

impl Default for CharacterInput {
    fn default() -> Self {
        Self {
            forward: String::new(),
            right: String::new(),
            yaw: String::new(),
            pitch: String::new(),
            run: String::new(),
            crouch: String::new(),
            jump: String::new(),
            mouse: false,
            look_speed: default_look_speed(),
            mouse_speed: default_mouse_speed(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct CharacterController {
    /// Meters from the feet to the top of the head.
    #[serde(default = "default_height")]
    pub height: f32,
    #[serde(default = "default_radius")]
    pub radius: f32,
    /// Edges up to this high are walked over, up and down.
    #[serde(default = "default_step_height")]
    pub step_height: f32,
    /// Degrees; steeper ground is slid down.
    #[serde(default = "default_max_slope")]
    pub max_slope: f32,
    /// Meters per second.
    #[serde(default = "default_speed")]
    pub speed: f32,
    #[serde(default = "default_run_speed")]
    pub run_speed: f32,
    #[serde(default = "default_crouch_height")]
    pub crouch_height: f32,
    #[serde(default = "default_crouch_speed")]
    pub crouch_speed: f32,
    /// Half-life (seconds) of the speed following the input; four times that in the air.
    #[serde(default = "default_response")]
    pub response: f32,
    /// Half-life (seconds) of a third person's body turning to where it goes.
    #[serde(default = "default_turn")]
    pub turn: f32,
    #[serde(default = "default_gravity")]
    pub gravity: f32,
    /// Meters per second upwards of a jump (0 = none).
    #[serde(default)]
    pub jump_speed: f32,
    /// The camera entity that shows this character's view.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub camera: Option<String>,
    /// Meters from the feet to a first person's eyes; crouching lowers them with the head.
    #[serde(default = "default_eye_height")]
    pub eye_height: f32,
    /// Dynamic `physics.body` entities do not stop it: its own `physics.collider` pushes them.
    #[serde(default, skip_serializing_if = "is_false")]
    pub pushes: bool,
    /// Whoever falls below this height starts again at the authored place.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub restart_below: Option<f32>,
    #[serde(default)]
    pub input: CharacterInput,
    #[serde(default = "yes")]
    pub enabled: bool,
}

impl Default for CharacterController {
    fn default() -> Self {
        serde_json::from_value(json!({})).expect("every field has a default")
    }
}

impl CharacterController {
    pub fn validate(&self) -> Result<()> {
        let within = |name: &str, v: f32, lo: f32, hi: f32| {
            ensure!(
                v.is_finite() && (lo..=hi).contains(&v),
                "{name} must be {lo}..{hi}"
            );
            Ok(())
        };
        within("height", self.height, 0.2, 10.0)?;
        within("radius", self.radius, 0.05, 2.0)?;
        within("step_height", self.step_height, 0.0, 2.0)?;
        within("max_slope", self.max_slope, 0.0, 80.0)?;
        for (name, v) in [
            ("speed", self.speed),
            ("run_speed", self.run_speed),
            ("crouch_speed", self.crouch_speed),
            ("jump_speed", self.jump_speed),
        ] {
            within(name, v, 0.0, 30.0)?;
        }
        within("response", self.response, 0.0, 5.0)?;
        within("turn", self.turn, 0.0, 5.0)?;
        within("gravity", self.gravity, 0.0, 100.0)?;
        within("eye_height", self.eye_height, 0.0, 10.0)?;
        within("input look_speed", self.input.look_speed, 0.0, 720.0)?;
        within("input mouse_speed", self.input.mouse_speed, 0.0, 10.0)?;
        if let Some(y) = self.restart_below {
            within("restart_below", y, -10_000.0, 10_000.0)?;
        }
        ensure!(
            self.crouch_height <= self.height,
            "crouch_height must not exceed height"
        );
        // What stops it is a capsule from step_height up to the head.
        let least = self.step_height + 2.0 * self.radius + 0.02;
        ensure!(
            self.crouch_height.is_finite() && self.crouch_height >= least,
            "height and crouch_height must be at least step_height + 2 radius + 0.02 = {least:.2}"
        );
        // Its round lower end would touch steeper ground before the feet are there.
        let reach = self.radius + SKIN;
        let limit = (reach / (reach + self.step_height)).acos().to_degrees();
        ensure!(
            self.max_slope <= limit,
            "with radius {} and step_height {} max_slope can be at most {limit:.1} degrees; a larger step_height or a smaller radius allows more",
            self.radius,
            self.step_height
        );
        for (field, name) in self.input.axes().into_iter().chain(self.input.buttons()) {
            if !name.is_empty() {
                crate::valid_id(name).map_err(|e| anyhow::anyhow!("input.{field}: {e:#}"))?;
            }
        }
        if let Some(camera) = &self.camera {
            crate::valid_id(camera).map_err(|e| anyhow::anyhow!("camera: {e:#}"))?;
        }
        Ok(())
    }
}

impl CharacterInput {
    pub fn axes(&self) -> [(&'static str, &str); 4] {
        [
            ("forward", &self.forward),
            ("right", &self.right),
            ("yaw", &self.yaw),
            ("pitch", &self.pitch),
        ]
    }
    pub fn buttons(&self) -> [(&'static str, &str); 3] {
        [
            ("run", &self.run),
            ("crouch", &self.crouch),
            ("jump", &self.jump),
        ]
    }
}

pub fn schema() -> Value {
    json!({
        "about": "somebody on foot: walks through the physics.collider shapes of the world. The entity is where the feet are and faces its local +Z",
        "height": "meters 0.2..10, default 1.7, feet to head", "radius": "meters 0.05..2, default 0.25",
        "step_height": "meters 0..2, default 0.3: edges up to this are walked over, up and down",
        "max_slope": "degrees 0..80, default 50: steeper ground is slid down; at most acos(r / (r + step_height)) with r = radius + 0.015",
        "speed": "m/s 0..30, default 2.3", "run_speed": "default 4.8", "crouch_speed": "default 1.2",
        "crouch_height": "meters, default 1.1; it stays crouched where there is no room to stand",
        "response": "half-life seconds 0..5, default 0.06: how the speed follows the input", "turn": "half-life seconds, default 0.08: a third person's body turning to where it goes",
        "gravity": "m/s2 0..100, default 9.81", "jump_speed": "m/s 0..30, default 0 = no jump",
        "camera": "optional camera entity. With camera.follow: third person, directions are those of the picture. Without: first person, the controller puts it at the eyes (a root entity that nothing else moves). No camera: the entity steers by its own heading",
        "eye_height": "meters 0..10, default 1.55 (first person)",
        "pushes": "bool, default false: dynamic physics.body entities do not stop it; its own physics.collider pushes them (needed then)",
        "restart_below": "optional height: whoever falls below it starts again at the authored place",
        "input": "{forward, right, yaw, pitch: input.bindings axes; run, crouch, jump: buttons (\"\" = none); mouse: bool, the captured mouse turns the view (input.bindings capture_pointer; not in third person, where camera.follow has the view); look_speed deg/s default 120; mouse_speed deg per count default 0.12}",
        "enabled": "bool, default true",
        "solids": "physics.collider of every entity but its own hierarchy, not sensors, in active scenes: those no system moves at the authored pose, the others where they are now (doors push it aside, lifts and platforms carry it). Not nav.blocker. Colliders spawned at runtime are not seen",
        "requires": "system character.move (capability character), core.transform, a root entity without another mover",
        "actions": "character.place {id, position, yaw?, pitch?} | character.control {id, enabled} | character.inspect {id}",
        "budget": format!("{MAX_CHARACTERS} characters, {MAX_MOVING_SOLIDS} colliders that move"),
        "checkpoint": "supported"
    })
}

/// Whether `e` is a first person's eyes, which the controller places: a camera that does not follow.
pub fn is_eyes(e: &CompiledEntity) -> bool {
    e.camera_follow.is_none()
}

pub fn controller_of(e: &CompiledEntity) -> Result<Option<CharacterController>> {
    let value = e.components.get(CONTROLLER);
    Ok(value
        .map(|v| serde_json::from_value(v.clone()))
        .transpose()?)
}

pub fn validate_world(
    world: &crate::World,
    registry: &crate::Registry,
    entities: &[CompiledEntity],
    indices: &BTreeMap<String, usize>,
    parents: &[Option<usize>],
) -> Result<()> {
    let mut count = 0;
    let mut eyes: BTreeMap<usize, &str> = BTreeMap::new();
    let bindings = world.resources.get("input.bindings");
    let bindings: crate::InputBindings = bindings
        .map(|v| serde_json::from_value(v.clone()))
        .transpose()?
        .unwrap_or_default();
    for (slot, e) in entities.iter().enumerate() {
        let Some(def) = controller_of(e)? else {
            continue;
        };
        let invalid = |field: &str, message: String| {
            let id = crate::local::escape(&e.id);
            let path = format!("/entities/@{id}/components/{CONTROLLER}{field}");
            Diagnostic::error("invalid_character", path, message)
        };
        count += 1;
        if count > MAX_CHARACTERS {
            return Err(Diagnostic::error(
                "character_budget",
                "/entities",
                format!("more than {MAX_CHARACTERS} entities have {CONTROLLER}"),
            ));
        }
        if !world.systems.iter().any(|s| s == SYSTEM) {
            return Err(invalid(
                "",
                format!("{CONTROLLER} needs the {SYSTEM} system (add it to systems)"),
            ));
        }
        if e.transform.is_none() {
            return Err(invalid("", format!("{} has no core.transform", e.id)));
        }
        if let Some(p) = parents[slot] {
            return Err(invalid(
                "",
                format!(
                    "{} has a parent ({}); somebody on foot must be a root entity",
                    e.id, entities[p].id
                ),
            ));
        }
        let other_mover = |e: &CompiledEntity, but: &str| {
            let mut all = e.components.keys();
            let found = all
                .find(|c| *c != but && (*c == "path.follow" || registry.movers.contains_key(*c)));
            found.cloned()
        };
        if let Some(other) = other_mover(e, CONTROLLER) {
            return Err(invalid(
                "",
                format!("{} also has {other}; an entity takes one mover", e.id),
            ));
        }
        if def.pushes && e.collider.as_ref().is_none_or(|c| c.sensor) {
            return Err(invalid(
                "/pushes",
                format!(
                    "{} needs a physics.collider of its own (not a sensor) to push with",
                    e.id
                ),
            ));
        }
        for (names, known, what) in [
            (
                &def.input.axes()[..],
                &bindings.axes.keys().collect::<Vec<_>>(),
                "axis",
            ),
            (
                &def.input.buttons()[..],
                &bindings.buttons.keys().collect(),
                "button",
            ),
        ] {
            let missing = names
                .iter()
                .find(|(_, name)| !name.is_empty() && !known.iter().any(|k| k == name));
            if let Some((field, name)) = missing {
                return Err(invalid(
                    &format!("/input/{field}"),
                    format!("input.bindings has no {what} {name}"),
                ));
            }
        }
        let Some(camera) = &def.camera else { continue };
        let at = |message: String| invalid("/camera", message);
        let Some(&c) = indices.get(camera) else {
            return Err(at(format!("camera entity {camera} does not exist")));
        };
        let view = &entities[c];
        if view.camera.is_none() {
            return Err(at(format!("{camera} has no render.camera")));
        }
        if !is_eyes(view) {
            if def.input.mouse || !def.input.yaw.is_empty() || !def.input.pitch.is_empty() {
                return Err(invalid(
                    "/input",
                    format!("{camera} has camera.follow, which turns the view itself; leave mouse, yaw and pitch out here"),
                ));
            }
            continue;
        }
        if c == slot || parents[c].is_some() {
            return Err(at(format!(
                "{camera} must be a root entity of its own: the controller puts it at the eyes"
            )));
        }
        if let Some(other) = other_mover(view, "") {
            return Err(at(format!("{camera} has {other}, which moves it too")));
        }
        let driver = world
            .resources
            .iter()
            .find(|(_, v)| v.get("camera").and_then(Value::as_str) == Some(camera));
        if let Some((resource, _)) = driver {
            return Err(at(format!(
                "resource {resource} drives camera {camera} itself"
            )));
        }
        if let Some(other) = eyes.insert(c, &e.id) {
            return Err(at(format!("{camera} already shows what {other} sees")));
        }
    }
    if count > 0 {
        let moving = (0..entities.len()).filter(|&i| {
            entities[i].collider.as_ref().is_some_and(|c| !c.sensor)
                && crate::navigation::moved_by_system(entities, parents, &registry.movers, i)
        });
        let moving = moving.count();
        if moving > MAX_MOVING_SOLIDS {
            return Err(Diagnostic::error(
                "character_budget",
                "/entities",
                format!("{moving} colliders are moved by systems; a world with characters takes at most {MAX_MOVING_SOLIDS}"),
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn error(v: Value) -> String {
        let c: CharacterController = serde_json::from_value(v).unwrap();
        format!("{:#}", c.validate().unwrap_err())
    }

    #[test]
    fn the_defaults_are_valid_and_impossible_bodies_are_refused() {
        CharacterController::default().validate().unwrap();
        assert!(error(json!({"radius": 0.6})).contains("step_height + 2 radius"));
        assert!(error(json!({"crouch_height": 1.8})).contains("exceed height"));
        // A thick body that lifts its feet little meets a steep slope with its side first.
        let steep = error(json!({"radius": 0.3, "step_height": 0.05}));
        assert!(steep.contains("at most 30.3 degrees"), "{steep}");
        let gentle: CharacterController =
            serde_json::from_value(json!({"radius": 0.3, "step_height": 0.05, "max_slope": 30}))
                .unwrap();
        gentle.validate().unwrap();
        assert!(serde_json::from_value::<CharacterController>(json!({"hight": 2})).is_err());
    }
}
