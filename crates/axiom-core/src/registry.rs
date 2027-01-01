use crate::*;
use anyhow::{bail, ensure, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Diagnostic {
    pub code: String,
    pub path: String,
    pub message: String,
}
impl Diagnostic {
    pub fn error(
        code: impl Into<String>,
        path: impl Into<String>,
        message: impl Into<String>,
    ) -> anyhow::Error {
        anyhow::Error::new(Self {
            code: code.into(),
            path: path.into(),
            message: message.into(),
        })
    }
}
impl std::fmt::Display for Diagnostic {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} at {}: {}", self.code, self.path, self.message)
    }
}
impl std::error::Error for Diagnostic {}
/// Validator for a built-in struct type `T`.
pub(crate) fn typed_value<T: serde::de::DeserializeOwned + serde::Serialize>(
    v: &Value,
    f: fn(&T) -> Result<()>,
) -> Result<()> {
    let t: T = serde_json::from_value(v.clone())?;
    // Serde also decodes a struct from a JSON array (its fields in order). Authoring ops edit
    // the stored JSON in place and expect the object form, so the sequence form of an object
    // type is refused here instead of being stored. Stored revisions from before this rule are
    // rewritten to the object form by `decode` (`object_form`), so only new writes can reach
    // this refusal.
    anyhow::ensure!(
        !v.is_array() || !serde_json::to_value(&t)?.is_object(),
        "must be a JSON object, not an array"
    );
    f(&t)
}
pub fn error_response(e: &anyhow::Error) -> Value {
    let d = e
        .downcast_ref::<Diagnostic>()
        .cloned()
        .unwrap_or_else(|| Diagnostic {
            code: "invalid_request".into(),
            path: "/".into(),
            message: format!("{e:#}"),
        });
    json!({"ok":false,"error":format!("{e:#}"),"diagnostics":[d]})
}
pub type ValueValidator = fn(&Value) -> Result<()>;
pub type WorldValidator = fn(&World) -> Result<()>;
/// A rule only new content must satisfy: `next` is the world a write would commit and
/// `previous` the revision it edits (`None` when there is none, e.g. a new database). See
/// [`Registry::validate_write`].
pub type WriteValidator = fn(&World, Option<&World>) -> Result<()>;
pub type Migrator = fn(Value) -> Result<World>;
pub type EditHandler = fn(&mut World, &str, &Value) -> Result<bool>;
pub type SummaryProvider = fn(&World) -> Value;
pub type ResourceMerger = fn(&Value, &Value) -> Result<Value>;
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct NativeEvent {
    pub version: u32,
    pub publisher: String,
    pub fields: BTreeMap<String, crate::gameplay::ScalarType>,
}
#[derive(Clone)]
pub struct TypeDescriptor {
    pub capability: String,
    pub schema: Value,
    pub validate: ValueValidator,
    /// Rewrites a legacy stored representation to the current one (`None` when the value is
    /// already current or cannot be read), applied by `Registry::decode`.
    pub normalize: Option<ValueNormalizer>,
}
/// `(stored value, inherited)`: `inherited` is the (normalized) prefab value an entity
/// override merges into, passed only when the stored pair relied on the legacy
/// whole-replacement merge (see [`Registry::normalize`]).
pub type ValueNormalizer = fn(&Value, Option<&Value>) -> Option<Value>;
/// The object form of a struct type `T` stored as a JSON array (serde reads a struct from its
/// fields in order). Older revisions could store e.g. `audio.library: []`; validation now
/// refuses that form for new writes, and reading an old revision rewrites it with this.
///
/// With `inherited`, `v` is an entity override that replaced its prefab value whole when it
/// was stored (`merge_json` replaces anything that is not object-on-object). The object form
/// is merged per field instead, so every inherited field the object form leaves out is
/// written explicitly with a value that reads as `T`'s default (`null` for an `Option`,
/// `false`, `""`, ...). Each fill is checked by decoding, and the whole rewrite must decode
/// to exactly the old replacement; when no such override exists the plain object form is
/// returned.
fn object_form<T: serde::de::DeserializeOwned + Serialize>(
    v: &Value,
    inherited: Option<&Value>,
) -> Option<Value> {
    let t: T = serde_json::from_value(v.clone()).ok()?;
    let want = serde_json::to_value(&t).ok().filter(Value::is_object)?;
    match inherited.filter(|b| b.is_object()) {
        Some(base) => Some(replacing_override::<T>(&want, base, v).unwrap_or(want)),
        None => v.is_array().then_some(want),
    }
}
/// An override that, merged into `base` with `merge_json`, decodes to the same `T` as `want`
/// (an object form of `stored`). `None` when some inherited field has no fill that reads as
/// the value `want` leaves out.
fn replacing_override<T: serde::de::DeserializeOwned + Serialize>(
    want: &Value,
    base: &Value,
    stored: &Value,
) -> Option<Value> {
    /// Most scalars of the stored value tried as fills (a bounded cost per legacy pair).
    const MAX_STORED_FILLS: usize = 64;
    fn scalars(v: &Value, out: &mut Vec<Value>) {
        match v {
            Value::Array(items) => items.iter().for_each(|i| scalars(i, out)),
            Value::Object(fields) => fields.values().for_each(|i| scalars(i, out)),
            _ if out.len() < MAX_STORED_FILLS && !out.contains(v) => out.push(v.clone()),
            _ => {}
        }
    }
    fn omitted(over: &Value, base: &Value, at: &mut Vec<String>, out: &mut Vec<Vec<String>>) {
        let (Some(over), Some(base)) = (over.as_object(), base.as_object()) else {
            return;
        };
        for (k, b) in base {
            at.push(k.clone());
            match over.get(k) {
                None => out.push(at.clone()),
                Some(o) => omitted(o, b, at, out),
            }
            at.pop();
        }
    }
    fn get<'a>(v: &'a Value, path: &[String]) -> Option<&'a Value> {
        path.iter().try_fold(v, |v, k| v.get(k))
    }
    fn put(v: &mut Value, path: &[String], value: Value) {
        let Some((last, parents)) = path.split_last() else {
            return;
        };
        let parent = parents
            .iter()
            .try_fold(v, |v, k| v.get_mut(k))
            .and_then(Value::as_object_mut);
        if let Some(parent) = parent {
            parent.insert(last.clone(), value);
        }
    }
    let decoded = |over: &Value| -> Option<Value> {
        let mut merged = base.clone();
        crate::merge_json(&mut merged, over);
        let t: T = serde_json::from_value(merged).ok()?;
        serde_json::to_value(&t).ok()
    };
    let mut paths = vec![];
    omitted(want, base, &mut vec![], &mut paths);
    // Fills: values that read as a serde default, then the stored value's own scalars. A
    // field serialization skips at a custom default (e.g. `camera.follow` `input.drag_yaw`
    // 360) is left out of `want` even when the stored value spelled it; its stored value
    // is the fill that keeps it.
    let mut fills = vec![json!(null), json!(false), json!(""), json!([]), json!(0)];
    if !paths.is_empty() {
        scalars(stored, &mut fills);
    }
    let mut over = want.clone();
    for path in &paths {
        // Fields decode independently: try each fill alone, inheriting the others.
        let fill = fills.iter().find(|candidate| {
            let mut probe = want.clone();
            put(&mut probe, path, (*candidate).clone());
            decoded(&probe).is_some_and(|got| get(&got, path) == get(want, path))
        })?;
        put(&mut over, path, fill.clone());
    }
    (decoded(&over)? == *want).then_some(over)
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct SystemDescriptor {
    pub id: String,
    pub capability: String,
    pub phase: u32,
    pub reads: Vec<String>,
    pub writes: Vec<String>,
    pub after: Vec<String>,
}
#[derive(Clone, Default)]
pub struct Registry {
    pub native_events: BTreeMap<String, NativeEvent>,
    pub event_consumers: BTreeSet<String>,
    pub resource_mergers: BTreeMap<String, ResourceMerger>,
    pub actions: BTreeMap<String, TypeDescriptor>,
    pub capabilities: BTreeMap<String, u32>,
    pub components: BTreeMap<String, TypeDescriptor>,
    pub resources: BTreeMap<String, TypeDescriptor>,
    pub systems: BTreeMap<String, SystemDescriptor>,
    pub topics: BTreeMap<String, Value>,
    pub migrations: BTreeMap<u32, Migrator>,
    pub world_validators: Vec<WorldValidator>,
    /// Whole-world rules added after content was already stored ("strict on write"):
    /// checked by `validate_write`, never when a stored revision is read. A write is refused
    /// only when it introduces a violation: `next` fails while `previous` passed.
    pub strict_world_validators: Vec<WorldValidator>,
    /// Write rules that compare `next` with `previous` themselves (e.g. check only the
    /// entries an edit changed). Checked by `validate_write`, never on read.
    pub write_validators: Vec<WriteValidator>,
    pub package_resolvers: Vec<fn(&std::path::Path, &mut World) -> Result<()>>,
    pub edit_handlers: Vec<EditHandler>,
    pub summaries: Vec<SummaryProvider>,
    /// Non-fatal static verification hooks (e.g. font glyph coverage) run by `Registry::verify`.
    pub verify_warnings: Vec<fn(&World) -> Vec<Value>>,
    /// Component -> the system that writes the transform of entities carrying it. An entity
    /// may have at most one mover; `path.follow` or `nav.agent` next to one of these is an
    /// authoring error.
    pub movers: BTreeMap<String, String>,
}
impl Registry {
    /// The base authoring registry. `core.health` is not part of it: the plugin that owns
    /// health registers it with [`crate::health::register`].
    pub fn core() -> Self {
        let mut r = Self::default();
        for id in [
            "core",
            "character",
            "render",
            "physics",
            "motion",
            "trigger",
            "path",
            "nav",
            "interact",
            "tween",
            "audio",
            "camera",
            "debug",
        ] {
            r.capabilities.insert(id.into(), 1);
        }
        use typed_value as typed;
        // A built-in struct type: validated through `typed`, and its legacy array form read
        // back as the object form.
        macro_rules! typed {
            ($r:ident . component($id:expr, $cap:expr, $schema:expr, $t:ty)) => {
                $r.typed_component::<$t>($id, $cap, $schema, |v| typed::<$t>(v, <$t>::validate))
            };
            ($r:ident . resource($id:expr, $cap:expr, $schema:expr, $t:ty)) => {
                $r.typed_resource::<$t>($id, $cap, $schema, |v| typed::<$t>(v, <$t>::validate))
            };
        }
        typed!(r.component(
            "core.transform",
            "core",
            json!({"position":"vec3","rotation":"unit quaternion xyzw","scale":"positive vec3"}),
            Transform
        ));
        typed!(r.component(
            "nav.blocker",
            "core",
            json!({"half":"[hx,hz] meters 0.01..500","offset":"optional [ox,oz] from the entity position"}), crate::blocker::NavBlocker));
        typed!(r.component(
            crate::nav_floors::LINK,
            "nav",
            crate::nav_floors::link_schema(),
            crate::nav_floors::NavLink
        ));
        typed!(r.component(
            "core.motion",
            "motion",
            json!({"velocity":"vec3","angular_velocity":"radians/second vec3"}),
            Motion
        ));
        typed!(r.component(
            "render.mesh",
            "render",
            json!({"parts":"1..1024 cube parts: transform, color[3], emission, grid, tags? (up to 16 semantic tags)"}),
            RenderMesh
        ));
        typed!(r.component("render.camera","render",json!({"projection":"{kind:perspective,fov_degrees} | {kind:orthographic,height}","near":"positive number","far":"number > near","viewport":"normalized [x,y,width,height]","active":"bool"}), Camera));
        typed!(r.component(
            "render.light",
            "render",
            crate::light::light_schema(),
            crate::light::RenderLight
        ));
        typed!(r.component(
            "render.surface",
            "render",
            crate::light::surface_schema(),
            crate::light::RenderSurface
        ));
        typed!(r.component(
            "render.reflection_probe",
            "render",
            crate::light::reflection_probe_schema(),
            crate::light::RenderReflectionProbe
        ));
        typed!(r.component(
            "render.planar_reflection",
            "render",
            crate::light::planar_reflection_schema(),
            crate::light::RenderPlanarReflection
        ));
        typed!(r.component(
            "render.toon",
            "render",
            crate::style::toon_schema(),
            crate::style::RenderToon
        ));
        typed!(r.component(
            "render.outline",
            "render",
            crate::style::outline_schema(),
            crate::style::RenderOutline
        ));
        typed!(r.component(
            "render.decal",
            "render",
            crate::style::decal_schema(),
            crate::style::RenderDecal
        ));
        r.world_validators.push(crate::style::validate_world);
        typed!(r.resource(
            "render.environment",
            "render",
            crate::light::environment_schema(),
            crate::light::RenderEnvironment
        ));
        typed!(r.resource(
            crate::lightmap::LIGHTMAPS,
            "render",
            crate::lightmap::lightmaps_schema(),
            crate::lightmap::RenderLightmaps
        ));
        typed!(r.component(
            crate::lightmap::LIGHTMAP,
            "render",
            crate::lightmap::lightmap_schema(),
            crate::lightmap::RenderLightmap
        ));
        r.world_validators.push(crate::lightmap::validate_world);
        typed!(r.resource(
            crate::rooms::ROOMS,
            "render",
            crate::rooms::rooms_schema(),
            crate::rooms::RenderRooms
        ));
        r.resource_mergers
            .insert(crate::rooms::ROOMS.into(), crate::rooms::merge);
        typed!(r.component(
            "trigger.zone",
            "trigger",
            crate::trigger::trigger_schema(),
            crate::trigger::TriggerZone
        ));
        typed!(r.component(
            "path.spline",
            "path",
            crate::path::spline_schema(),
            crate::path::PathSpline
        ));
        typed!(r.component(
            "path.follow",
            "path",
            crate::path::follow_schema(),
            crate::path::PathFollow
        ));
        typed!(r.component(
            "nav.agent",
            "nav",
            crate::navigation::agent_schema(),
            crate::navigation::NavAgent
        ));
        typed!(r.resource(
            "nav.grid",
            "nav",
            crate::navigation::settings_schema(),
            crate::navigation::NavSettings
        ));
        typed!(r.component(
            "interact.target",
            "interact",
            crate::interact::target_schema(),
            crate::interact::InteractTarget
        ));
        typed!(r.component(
            "tween.clips",
            "tween",
            crate::tween::clips_schema(),
            crate::tween::TweenClips
        ));
        typed!(r.resource(
            "audio.library",
            "audio",
            crate::audio::library_schema(),
            crate::audio::AudioLibrary
        ));
        typed!(r.component(
            "audio.source",
            "audio",
            crate::audio::source_schema(),
            crate::audio::AudioSource
        ));
        typed!(r.component(
            "audio.listener",
            "audio",
            crate::audio::listener_schema(),
            crate::audio::AudioListener
        ));
        typed!(r.component(
            "audio.zone",
            "audio",
            crate::audio::zone_schema(),
            crate::audio::AudioZone
        ));
        typed!(r.component(
            "camera.follow",
            "camera",
            crate::camera::follow_schema(),
            crate::camera::CameraFollow
        ));
        typed!(r.component(
            crate::camera::BLOCKER_COMPONENT,
            "camera",
            crate::camera::blocker_schema(),
            crate::camera::CameraBlocker
        ));
        r.movers
            .insert("core.motion".into(), "motion.integrate".into());
        r.movers.insert("nav.agent".into(), "nav.steer".into());
        r.movers.insert("camera.follow".into(), "camera.rig".into());
        typed!(r.component(
            crate::character::CONTROLLER,
            "character",
            crate::character::schema(),
            crate::character::CharacterController
        ));
        r.movers.insert(
            crate::character::CONTROLLER.into(),
            crate::character::SYSTEM.into(),
        );
        typed!(r.component(
            "physics.collider",
            "physics",
            json!({"shape":"box + half_extents[3] | capsule + half_height, radius (along local Y) | sphere + radius | mesh + mesh (id in render.mesh_library: its surface, faces point out) | convex + mesh (the convex hull around it); the last two only on entities nothing moves, no sensor, and the navigation grid does not see them","friction":format!("optional number 0..{}, default 0.5 (physics.step; two touching colliders use the average)", crate::physics::MAX_FRICTION),"restitution":"optional number 0..1, default 0 (physics.step bounciness; the larger of two touching colliders applies)","sensor":"bool, default false: physics.step trigger volume (reports overlaps, never pushes; not a camera blocker, nav obstacle or FPS cover; not on a dynamic body)","on_enter":"behavior.program event when another physics collider starts touching (solid) or overlapping (sensor) this one (\"\" = none); may declare text fields self, other","on_exit":"behavior.program event when that contact or overlap ends (\"\" = none); same payload rule"}), Collider));
        typed!(r.component(
            crate::physics::BODY,
            "physics",
            crate::physics::body_schema(),
            crate::physics::RigidBody
        ));
        typed!(r.component(
            crate::physics::JOINT,
            "physics",
            crate::physics::joint_schema(),
            crate::physics::PhysicsJoint
        ));
        typed!(r.resource(
            crate::physics::SETTINGS,
            "physics",
            crate::physics::settings_schema(),
            crate::physics::PhysicsSettings
        ));
        r.movers
            .insert(crate::physics::BODY.into(), crate::physics::SYSTEM.into());
        typed!(r.resource(
            crate::spatial::WALKABLE_SURFACES,
            "core",
            crate::spatial::walkable_schema(),
            crate::spatial::WalkableSurfaces
        ));
        typed!(r.resource(
            crate::spatial::ZONES,
            "core",
            crate::spatial::zones_schema(),
            crate::spatial::NavZones
        ));
        typed!(r.resource(
            crate::spatial::WAYPOINTS,
            "core",
            crate::spatial::waypoints_schema(),
            crate::spatial::NavWaypoints
        ));
        typed!(r.resource(
            crate::spatial::AREAS,
            "core",
            crate::spatial::areas_schema(),
            crate::spatial::NavAreas
        ));
        r.resource(
            "render.settings",
            "render",
            json!({"accent":"rgb[3]","shadow_extent":"positive number","shadow_follow_camera":"optional bool (default false): center sun shadow box on active camera focus","shadow_distance":"optional 1..1000 (m): sun shadows reach this far from their center, coarser beyond shadow_extent (up to 3 shadow maps); absent = only shadow_extent"}),
            |v| {
                let s: RenderSettings = serde_json::from_value(v.clone())?;
                ensure!(
                    s.accent
                        .iter()
                        .all(|&v| v.is_finite() && (0.0..=1.0).contains(&v))
                        && s.shadow_extent.is_finite()
                        && (1.0..=1000.0).contains(&s.shadow_extent)
                        && s.shadow_distance.is_none_or(|far| (1.0..=1000.0).contains(&far)),
                    "invalid render settings"
                );
                Ok(())
            },
        );
        typed!(r.resource(
            crate::ops::LAYOUT_RESOURCE,
            "core",
            json!({"graphs":"graph key (fsm/MACHINE) -> node name -> [x,y] canvas position; editor metadata, never read by the runtime"}), crate::ops::EditorLayout));
        r.resource("input.bindings","core",json!({"axes":"action -> positive/negative key names","buttons":"action -> key name","capture_pointer":"bool","gamepad":"optional {buttons: action -> pad input, axes: action -> {positive, negative} pad inputs, deadzone: 0..0.9 (0.24)}: a second (XInput) input of actions already in buttons / axes; pad inputs: PadA PadB PadX PadY PadLB PadRB PadBack PadStart PadLS PadRS PadDpadUp/Down/Left/Right PadLT PadRT PadLStickUp/Down/Left/Right PadRStickUp/Down/Left/Right (0..1 levels)"}),|v|{let b:InputBindings=serde_json::from_value(v.clone())?;ensure!(b.axes.len()+b.buttons.len()<=64,"input binding budget exceeded");ensure!(b.buttons.iter().all(|(k,v)|k.len()<=64&&v.len()<=64)&&b.axes.iter().all(|(k,v)|k.len()<=64&&v.positive.len()<=64&&v.negative.len()<=64),"invalid input binding");b.validate_gamepad()?;Ok(())});
        // Key names and the button-or-axis rule came after bindings were already stored:
        // strict on write, and only for the actions an edit changes.
        r.write_validators.push(InputBindings::validate_written);
        // Environment .hdr/.png paths must come from a package resolver (never raw import/edits).
        r.write_validators
            .push(crate::light::validate_written_env_paths);
        // After provenance: the budget opens the atlas headers through the verified opener.
        r.write_validators
            .push(crate::lightmap::validate_written_budget);
        r.write_validators
            .push(crate::lightmap::validate_written_owners);
        r.systems.insert(
            "motion.integrate".into(),
            SystemDescriptor {
                id: "motion.integrate".into(),
                capability: "motion".into(),
                phase: 10,
                reads: vec!["core.motion".into()],
                writes: vec!["core.transform".into()],
                after: vec![],
            },
        );
        r.systems.insert(
            "trigger.detect".into(),
            SystemDescriptor {
                id: "trigger.detect".into(),
                capability: "trigger".into(),
                // After the movers (fsm 8, motion 10, rts 15, action/fps 20), before animation.
                phase: 25,
                reads: vec!["trigger.zone".into(), "core.transform".into()],
                writes: vec!["runtime.events".into()],
                after: vec![],
            },
        );
        r.systems.insert(
            crate::physics::SYSTEM.into(),
            SystemDescriptor {
                id: crate::physics::SYSTEM.into(),
                capability: "physics".into(),
                // After the movers (fsm 8, motion 10, path 12, nav 13, tween 14, rts 15,
                // fps 20) so kinematic followers push from this step's pose (action.simulate
                // runs after animation / audio: its actors push with the previous step's
                // pose); before trigger.detect (25) so zones see the bodies' new positions.
                // Static colliders and followers are read too, but only physics.body
                // schedules the system.
                phase: 22,
                reads: vec![
                    crate::physics::BODY.into(),
                    crate::physics::JOINT.into(),
                    crate::physics::SETTINGS.into(),
                ],
                writes: vec!["core.transform".into()],
                after: vec![],
            },
        );
        r.systems.insert(
            crate::character::SYSTEM.into(),
            SystemDescriptor {
                id: crate::character::SYSTEM.into(),
                capability: "character".into(),
                // After the movers of doors and lifts (motion 10, path 12, nav 13, tween 14);
                // before physics.step (22), whose bodies its collider pushes, and the zones (25).
                phase: 18,
                reads: vec![
                    crate::character::CONTROLLER.into(),
                    "core.transform".into(),
                    "physics.collider".into(),
                    "input.bindings".into(),
                ],
                writes: vec!["core.transform".into()],
                after: vec![],
            },
        );
        r.systems.insert(
            "interact.focus".into(),
            SystemDescriptor {
                id: "interact.focus".into(),
                capability: "interact".into(),
                // After behavior.execute (5), before fsm.step (8) and the movers: focus uses the
                // positions the last frame showed (the timing of FSM near/far conditions).
                phase: 7,
                reads: vec![
                    "interact.target".into(),
                    "core.transform".into(),
                    "input.bindings".into(),
                ],
                writes: vec!["runtime.events".into()],
                after: vec![],
            },
        );
        r.systems.insert(
            "path.move".into(),
            SystemDescriptor {
                id: "path.move".into(),
                capability: "path".into(),
                // After motion (10) so a moving path parent is current; before rts (15) and
                // trigger.detect (25) so zones see the followers' new positions.
                phase: 12,
                reads: vec![
                    "path.spline".into(),
                    "path.follow".into(),
                    "core.transform".into(),
                ],
                writes: vec!["core.transform".into(), "runtime.events".into()],
                after: vec![],
            },
        );
        r.systems.insert(
            "nav.steer".into(),
            SystemDescriptor {
                id: "nav.steer".into(),
                capability: "nav".into(),
                // After path.move (12) so entity targets that follow paths are current;
                // before rts (15) and trigger.detect (25) so zones see the agents' new positions.
                phase: 13,
                reads: vec![
                    "nav.agent".into(),
                    "nav.link".into(),
                    "nav.blocker".into(),
                    "core.transform".into(),
                ],
                writes: vec!["core.transform".into(), "runtime.events".into()],
                after: vec![],
            },
        );
        r.systems.insert(
            "tween.animate".into(),
            SystemDescriptor {
                id: "tween.animate".into(),
                capability: "tween".into(),
                // After the authored movers of other entities (fsm 8, motion 10, path 12,
                // nav 13) so a tweened child sees its parent of this step; before rts (15),
                // action/fps (20) and trigger.detect (25), which see the tweened poses.
                phase: 14,
                reads: vec!["tween.clips".into()],
                writes: vec![
                    "core.transform".into(),
                    "render.light".into(),
                    "render.mesh".into(),
                    "runtime.events".into(),
                ],
                after: vec![],
            },
        );
        r.systems.insert(
            "audio.spatial".into(),
            SystemDescriptor {
                id: "audio.spatial".into(),
                capability: "audio".into(),
                // Last: every mover, tween, camera rig (action/fps 20) and trigger (25) has
                // written this step's poses, and audio.events (40) its cues.
                phase: 45,
                reads: vec![
                    "audio.source".into(),
                    "audio.listener".into(),
                    "audio.zone".into(),
                    "audio.library".into(),
                    "core.transform".into(),
                ],
                writes: vec!["audio.voices".into()],
                after: vec![],
            },
        );
        r.systems.insert(
            "camera.rig".into(),
            SystemDescriptor {
                id: "camera.rig".into(),
                capability: "camera".into(),
                // After every mover and camera rig of gameplay controllers (action.simulate
                // runs after animation 30 / audio.events 40), so the camera sees this step's
                // target pose; before audio.spatial (45), whose fallback listener is the
                // active camera.
                phase: 44,
                reads: vec![
                    "camera.follow".into(),
                    "render.camera".into(),
                    "core.transform".into(),
                    "physics.collider".into(),
                    "nav.blocker".into(),
                    "render.mesh".into(),
                ],
                writes: vec!["core.transform".into(), "render.camera".into()],
                after: vec![],
            },
        );
        crate::gameplay::register(&mut r);
        r.resource_mergers.insert("input.bindings".into(), |a, b| {
            crate::package::merge_resource(a, b, &["axes", "buttons"], &[])
        });
        r.topics.insert("packages".into(),json!({
            "format_version":1,"content_version":"positive integer; dependency pins require exact equality",
            "dependencies":"package ID -> {path,content_version,fingerprint?}; local paths stay inside the root package",
            "exports":{"events":"ID -> {version,publisher,fields}","resources":"ID -> {version,owner}"},
            "imports":{"events":"ID -> {package,version,consumer,fields}","resources":"ID -> {package,version,consumer}"},
            "composition":"stable IDs must be unique; installed resource types opt into disjoint map/list merges",
            "query":{"op":"query","scope":"packages"},"lock":"World.packages persists the resolved graph and source fingerprints",
            "fingerprint":"FNV source identity covers manifest and World JSON, including the declared asset digest inventory",
            "assets":"optional relative filename -> SHA-256; checked at import, 256 files, 32 MiB each, 128 MiB across the graph"
        }));
        r.topics
            .insert("local".into(), crate::discovery::local_schema());
        r.topics
            .insert("unity_mapping".into(), crate::discovery::unity_mapping());
        r.topics
            .insert("lightmaps".into(), crate::lightmap::topic());
        r.topics.insert(
            "acl".into(),
            json!({"op":"acl","request":{"op":"acl","text":"script","preview":"optional bool","expected_rev":"optional CAS revision"},"cli":"axiom acl -e \"select enemy/* fields core.health/value limit 5\" | axiom acl FILE | stdin","grammar":crate::acl::GRAMMAR}),
        );
        r.topics.insert(
            "narrative.graph".into(),
            crate::discovery::gameplay_schema(),
        );
        r.topics.insert("observe_delta".into(),json!({"op":"observe_delta","cursor":"optional opaque cursor from previous response","fields":"optional array of JSON pointers; default excludes timing noise and UI text","trace_limit":"0..128; optional recent trace records","max_bytes":"256..65536; default 8192","responses":"snapshot + reset reason, or changes + cursor; expired cursors reset explicitly","missing_fields":"explicit fields this observation does not have (a misspelled pointer, or an optional value absent right now); omitted when none"}));
        r.topics.insert("editor".into(),json!({
            "commands":"discover editor_commands; run with {\"op\":\"editor_view\",\"command\":ID}",
            "read":{"op":"scene_tree","query":{"parent":"optional immediate parent ID","roots_only":"optional; mutually exclusive with parent","scene":"optional scene ID","text":"optional label or ID substring","limit":"1..128, default 32","max_bytes":"256..65536, default 8192","cursor":"next_cursor from same revision and filters"}},
            "inspect":{"op":"select","query":{"from":"entities","ids":["object-id"],"fields":["label","components/core.transform"]}},
            "edits":[
                {"kind":"reparent","entity":"object-id","parent":null,"keep_world":true},
                {"kind":"duplicate_entity","source":"object-id","id":"new-id"},
                {"kind":"delete_entity","id":"object-id"},
                {"kind":"move_entity","id":"object-id","before":"sibling-id, or null for the end"},
                {"kind":"set_scene_membership","scene":"scene-id","entity":"object-id","member":true}
            ],
            "rules":["label is mutable; ID is stable","sibling order is the authored entity order; move_entity reorders it","duplicate copies one entity, its parent and scene memberships","delete removes incident relations and memberships; children become roots with local transforms","keep_world can reject shear or out-of-range local TRS"],
            "write":"Use preview or apply with expected_rev; use execute with a request ID for durable retries",
            "observe":{"op":"observe_delta","fields":["/editor","/activation"]},
            "view":{"op":"editor_view","select":["object-id"],"focus":true,"dock":"opens/focuses a tab: hierarchy|scene|game|inspector|world|changes|proposals|history|problems|scenarios|graphs|assets|agent (discover editor_layout, editor_game)","capture":"name -> artifacts/captures/<name>.png on the next frame; refused while a human draft is dirty"},
            "review":{"propose":{"op":"propose","edits":[],"note":"why"},"list":{"op":"proposals","status":"pending"},"all_changes":{"op":"proposal_diff","id":1,"offset":0,"limit":32,"note":"pages every change a proposal makes on its base revision (list keeps the first 64)"},"resolve":{"op":"resolve_proposal","id":1,"approve":true,"rebase":false}}
        }));
        crate::assets::register(&mut r);
        r.topics.insert("execute".into(),json!({"op":"execute","request_id":"1..128 ASCII letters/digits/-_.:","runtime_session":"required for command/save/load; from observe.runtime_session","request":"one apply/undo/command/save/load; nesting prohibited","guarantees":{"apply_undo":"receipt and revision commit atomically in SQLite, durable across process restarts","runtime":"successful results cached for the host session; foreign sessions rejected; cache never silently evicts"},"failures":"failed operations do not reserve request_id; conflicting successful payloads rejected"}));
        r
    }
    pub fn component(
        &mut self,
        id: &str,
        capability: &str,
        schema: Value,
        validate: ValueValidator,
    ) {
        self.components.insert(
            id.into(),
            TypeDescriptor {
                capability: capability.into(),
                schema,
                validate,
                normalize: None,
            },
        );
    }
    /// `component` for a struct type `T` whose legacy array form `decode` rewrites.
    pub(crate) fn typed_component<T: serde::de::DeserializeOwned + Serialize>(
        &mut self,
        id: &str,
        capability: &str,
        schema: Value,
        validate: ValueValidator,
    ) {
        self.component(id, capability, schema, validate);
        if let Some(d) = self.components.get_mut(id) {
            d.normalize = Some(object_form::<T>);
        }
    }
    /// `resource` for a struct type `T` whose legacy array form `decode` rewrites.
    fn typed_resource<T: serde::de::DeserializeOwned + Serialize>(
        &mut self,
        id: &str,
        capability: &str,
        schema: Value,
        validate: ValueValidator,
    ) {
        self.resource(id, capability, schema, validate);
        if let Some(d) = self.resources.get_mut(id) {
            d.normalize = Some(object_form::<T>);
        }
    }
    pub fn resource(
        &mut self,
        id: &str,
        capability: &str,
        schema: Value,
        validate: ValueValidator,
    ) {
        self.resources.insert(
            id.into(),
            TypeDescriptor {
                capability: capability.into(),
                schema,
                validate,
                normalize: None,
            },
        );
    }
    pub fn action(&mut self, id: &str, capability: &str, schema: Value, validate: ValueValidator) {
        self.actions.insert(
            id.into(),
            TypeDescriptor {
                capability: capability.into(),
                schema,
                validate,
                normalize: None,
            },
        );
    }
    /// A stored or imported world in the current IR. Legacy representations that validation
    /// no longer accepts for new writes are rewritten (`normalize`), so every revision that
    /// was once committed still opens, edits and undoes.
    pub fn decode(&self, v: Value) -> Result<World> {
        let version = v
            .get("schema_version")
            .and_then(Value::as_u64)
            .context("missing numeric schema_version")?;
        let mut w = if version == 2 {
            serde_json::from_value(v)?
        } else if let Some(m) = self.migrations.get(&(version as u32)) {
            m(v)?
        } else {
            bail!("unsupported world schema version {version}; no migration installed")
        };
        self.normalize(&mut w);
        Ok(w)
    }
    /// A world sent as new content (`replace_world`, `import`): `decode` without rewriting
    /// legacy forms, so validation refuses the array form of object types exactly as it does
    /// for `set_component` / `set_resource`. Stored revisions are read with `decode`.
    pub fn decode_new(&self, v: Value) -> Result<World> {
        let version = v
            .get("schema_version")
            .and_then(Value::as_u64)
            .context("missing numeric schema_version")?;
        if version == 2 {
            Ok(serde_json::from_value(v)?)
        } else if let Some(m) = self.migrations.get(&(version as u32)) {
            m(v)
        } else {
            bail!("unsupported world schema version {version}; no migration installed")
        }
    }
    /// Rewrites legacy forms of registered component and resource values in place.
    ///
    /// `World::compile` merges an entity override into its prefab value per field only when
    /// both are objects; an older revision whose override or prefab value was an array relied
    /// on the override replacing the prefab value whole. Such an override is rewritten so
    /// the per-field merge of the normalized pair still reads as that replacement.
    pub fn normalize(&self, w: &mut World) {
        fn fix(
            types: &BTreeMap<String, TypeDescriptor>,
            id: &str,
            v: &mut Value,
            inherited: Option<&Value>,
        ) {
            // Only array values (or overrides of one) can be legacy forms: everything else
            // costs one type check.
            if !v.is_array() && inherited.is_none() {
                return;
            }
            if let Some(n) = types.get(id).and_then(|d| d.normalize) {
                if let Some(current) = n(v, inherited) {
                    *v = current;
                }
            }
        }
        // Prefab values stored as arrays: an override of one replaced it whole.
        let array_prefabs: BTreeSet<(String, String)> = w
            .prefabs
            .iter()
            .flat_map(|(p, prefab)| {
                prefab
                    .components
                    .iter()
                    .filter(|(_, v)| v.is_array())
                    .map(move |(id, _)| (p.clone(), id.clone()))
            })
            .collect();
        for prefab in w.prefabs.values_mut() {
            for (id, v) in prefab.components.iter_mut() {
                fix(&self.components, id, v, None);
            }
        }
        let prefabs = &w.prefabs;
        for e in w.entities.iter_mut() {
            let prefab = e
                .prefab
                .as_ref()
                .and_then(|p| prefabs.get(p).map(|v| (p, v)));
            for (id, v) in e.components.iter_mut() {
                let inherited = prefab.and_then(|(p, prefab)| {
                    let base = prefab.components.get(id)?;
                    let legacy = v.is_array()
                        || (!array_prefabs.is_empty()
                            && array_prefabs.contains(&(p.clone(), id.clone())));
                    legacy.then_some(base)
                });
                fix(&self.components, id, v, inherited);
            }
        }
        for (id, v) in w.resources.iter_mut() {
            fix(&self.resources, id, v, None);
        }
    }
    pub fn validate_capabilities(&self, w: &World) -> Result<()> {
        ensure!(
            w.capabilities.get("core") == Some(&1),
            "world requires core capability version 1"
        );
        for (id, v) in &w.capabilities {
            if self.capabilities.get(id) != Some(v) {
                return Err(Diagnostic::error(
                    "missing_capability",
                    format!("capabilities/{id}"),
                    format!("version {v} not installed"),
                ));
            }
        }
        Ok(())
    }
    fn require(w: &World, d: &TypeDescriptor) -> Result<()> {
        ensure!(
            w.capabilities.get(&d.capability) == Some(&1),
            "component/resource requires capability {}",
            d.capability
        );
        Ok(())
    }
    pub fn validate_components(
        &self,
        w: &World,
        values: &Components,
        ids: &BTreeMap<String, usize>,
    ) -> Result<()> {
        ensure!(values.len() <= 64, "component budget exceeded");
        for (id, v) in values {
            if let Some(d) = self.components.get(id) {
                Self::require(w, d)?;
                (d.validate)(v).with_context(|| id.clone())?;
            } else if let Some(s) = w.component_schemas.get(id) {
                s.validate(v, ids)?;
            } else {
                bail!("unregistered component {id}");
            }
        }
        Ok(())
    }
    pub fn validate_resource(
        &self,
        w: &World,
        id: &str,
        v: &Value,
        ids: &BTreeMap<String, usize>,
    ) -> Result<()> {
        if let Some(d) = self.resources.get(id) {
            Self::require(w, d)?;
            (d.validate)(v).with_context(|| format!("resources/{id}"))
        } else if let Some(s) = w.resource_schemas.get(id) {
            s.validate(v, ids)
        } else {
            bail!("unregistered resource {id}")
        }
    }
    pub fn validate_world(&self, w: &World) -> Result<()> {
        for f in &self.world_validators {
            f(w)?;
        }
        // UI button / slider commands (and batch items), `call` rule and narrative actions.
        for call in crate::gameplay::authored_calls(w)? {
            let path = &call.path;
            let descriptor = self
                .actions
                .get(&format!("{}.{}", call.capability, call.action))
                .ok_or_else(|| {
                    Diagnostic::error("unknown_action", format!("{path}/action"), &call.action)
                })?;
            if !w.capabilities.contains_key(&call.capability) {
                return Err(Diagnostic::error(
                    "missing_capability",
                    format!("{path}/capability"),
                    &call.capability,
                ));
            }
            let resolved = crate::local::at(
                &format!("{path}/args"),
                crate::gameplay::resolve_call_args(w, &call.args),
            )?;
            crate::local::at(&format!("{path}/args"), (descriptor.validate)(&resolved))?;
        }
        Ok(())
    }
    /// Rules for new writes only, run after `next.compile` succeeded: preview, apply,
    /// proposals (propose and approve), editor staging, `replace_world` and the first
    /// revision of a new database. Reading a stored revision (open, the previous revision
    /// of an edit, undo, review of a stored proposal) never runs them, so content committed
    /// before a rule existed still opens, edits and undoes, and an edit that repairs or
    /// leaves alone the old violation commits.
    pub fn validate_write(&self, next: &World, previous: Option<&World>) -> Result<()> {
        for f in &self.strict_world_validators {
            if let Err(e) = f(next) {
                // Only a violation this write introduces is refused.
                if previous.is_none_or(|p| f(p).is_ok()) {
                    return Err(e);
                }
            }
        }
        for f in &self.write_validators {
            f(next, previous)?;
        }
        Ok(())
    }
    /// What `verify` checks of `w`: compiles it (the error when it does not compile) and
    /// returns the compiled entity count with the diagnostics a readable revision still
    /// reports (deprecations, and `write_warnings`: rules newer than the revision are
    /// reported, not enforced). Protocol `verify` and the editor's Verify World share it.
    pub fn verify(&self, w: &World) -> Result<(usize, Vec<Value>)> {
        let entities = w.compile(self)?.len();
        let mut diagnostics = crate::camera::deprecations(w);
        diagnostics.extend(self.write_warnings(w));
        for check in &self.verify_warnings {
            diagnostics.extend(check(w));
        }
        Ok((entities, diagnostics))
    }
    /// Strict-on-write rules `w` breaks, as `verify` warnings (never an error: the revision
    /// is stored and stays readable; the next write that touches the data must fix it).
    pub fn write_warnings(&self, w: &World) -> Vec<Value> {
        let warn = |e: anyhow::Error| {
            let mut d = error_response(&e)["diagnostics"][0].clone();
            d["severity"] = json!("warning");
            d
        };
        let mut out: Vec<Value> = self
            .strict_world_validators
            .iter()
            .filter_map(|f| f(w).err().map(warn))
            .collect();
        out.extend(
            self.write_validators
                .iter()
                .filter_map(|f| f(w, None).err().map(warn)),
        );
        out
    }
    pub fn schedule(&self, w: &World) -> Result<Vec<SystemDescriptor>> {
        let mut pending = BTreeMap::new();
        for id in &w.systems {
            let d = self
                .systems
                .get(id)
                .with_context(|| format!("unregistered system {id}"))?;
            ensure!(
                w.capabilities.contains_key(&d.capability),
                "system {id} requires {}",
                d.capability
            );
            ensure!(
                pending.insert(id.clone(), d.clone()).is_none(),
                "duplicate system {id}"
            );
        }
        for d in pending.values() {
            for after in &d.after {
                ensure!(
                    pending.contains_key(after),
                    "system {} requires scheduled dependency {after}",
                    d.id
                );
            }
        }
        let mut out = vec![];
        let mut done = BTreeSet::new();
        while !pending.is_empty() {
            let mut ready = pending
                .values()
                .filter(|d| d.after.iter().all(|id| done.contains(id)))
                .cloned()
                .collect::<Vec<_>>();
            ready.sort_by(|a, b| (a.phase, &a.id).cmp(&(b.phase, &b.id)));
            let d = ready.first().context("system dependency cycle")?.clone();
            pending.remove(&d.id);
            done.insert(d.id.clone());
            out.push(d);
        }
        Ok(out)
    }
    pub fn schema(&self, topic: Option<&str>) -> Result<Value> {
        match topic {
            None => Ok(
                json!({"engine":"axiom","protocol":2,"world_schema":2,"operations":["schema","discover","query","select","scene_tree","preview","apply","diff","verify","observe","observe_delta","execute","undo","history","command","save","load"],"runtime_operations":["command","save","load"],"capabilities":self.capabilities,"topics":["world","components","resources","systems","actions","events","edits","packages","typed:ID"],"components":self.components.keys().collect::<Vec<_>>(),"resources":self.resources.keys().collect::<Vec<_>>(),"actions":self.actions.keys().collect::<Vec<_>>(),"package_topics":self.topics.keys().collect::<Vec<_>>(),"limits":{"entities":MAX_ENTITIES,"instances":MAX_INSTANCES,"cameras":MAX_CAMERAS,"edits":256,"request_bytes":1048576}}),
            ),
            Some("world") => Ok(
                json!({"example":World::empty("example"),"format":"strict schema v2; unknown fields rejected","entity":{"id":"box","prefab":null,"tags":[],"components":{"core.transform":{"position":[0,0,0]}}},"custom_schema_example":{"fields":{"active":{"ty":"bool"},"score":{"ty":"int","min":0}}},"scenes":"entities absent from scenes remain active"}),
            ),
            Some("components") => Ok(Value::Object(
                self.components
                    .iter()
                    .map(|(k, v)| {
                        (
                            k.clone(),
                            json!({"capability":v.capability,"schema":v.schema}),
                        )
                    })
                    .collect(),
            )),
            Some("resources") => Ok(Value::Object(
                self.resources
                    .iter()
                    .map(|(k, v)| {
                        (
                            k.clone(),
                            json!({"capability":v.capability,"schema":v.schema}),
                        )
                    })
                    .collect(),
            )),
            Some("systems") => Ok(json!({"systems":self.systems.values().collect::<Vec<_>>() })),
            Some("events") => Ok(
                json!({"native_events":self.native_events,"consumers":self.event_consumers,"delivery":"bounded batch at the fixed-step boundary; contracts are declared by packages"}),
            ),
            Some("actions") => Ok(Value::Object(
                self.actions
                    .iter()
                    .map(|(k, v)| {
                        (
                            k.clone(),
                            json!({"capability":v.capability,"schema":v.schema}),
                        )
                    })
                    .collect(),
            )),
            Some("edits") => Ok(
                json!({"kinds":crate::protocol::EDIT_KINDS,"set":"JSON pointer beginning with /, or id/title; legacy paths require adapter","example":{"op":"preview","expected_rev":1,"edits":[{"kind":"put_entity","entity":{"id":"box","components":{"core.transform":{"position":[1,0,0]}}}}]},"activation":"authoring commit is distinct from runtime applied revision"}),
            ),
            Some(name) if name.starts_with("typed:") => {
                let id = &name["typed:".len()..];
                crate::typed_schema::typed_schema(self, &World::empty("discover"), id)
                    .with_context(|| format!("unknown component or resource {id}"))
            }
            Some(name) => self
                .topics
                .get(name)
                .cloned()
                .or_else(|| self.components.get(name).map(|d| d.schema.clone()))
                .or_else(|| self.resources.get(name).map(|d| d.schema.clone()))
                .or_else(|| self.actions.get(name).map(|d| d.schema.clone()))
                .with_context(|| format!("unknown schema topic {name}")),
        }
    }
}
