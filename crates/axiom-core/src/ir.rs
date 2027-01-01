//! Versioned, genre-independent authoring data and typed compiled storage.
use crate::{Diagnostic, Registry};
use anyhow::{ensure, Context, Result};
use glam::{Mat4, Quat, Vec3};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
pub const MAX_ENTITIES: usize = 4096;
pub const MAX_INSTANCES: usize = 8192;
pub const MAX_CAMERAS: usize = 8;
pub type Components = BTreeMap<String, Value>;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct World {
    pub schema_version: u32,
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub capabilities: BTreeMap<String, u32>,
    #[serde(default)]
    pub component_schemas: BTreeMap<String, RecordSchema>,
    #[serde(default)]
    pub resource_schemas: BTreeMap<String, RecordSchema>,
    #[serde(default)]
    pub entities: Vec<Entity>,
    #[serde(default)]
    pub prefabs: BTreeMap<String, Prefab>,
    #[serde(default)]
    pub resources: BTreeMap<String, Value>,
    #[serde(default)]
    pub relations: Vec<Relation>,
    #[serde(default)]
    pub scenes: Vec<Scene>,
    #[serde(default)]
    pub systems: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub packages: Option<crate::package::PackageLock>,
}
impl World {
    pub fn empty(id: impl Into<String>) -> Self {
        Self {
            schema_version: 2,
            id: id.into(),
            title: "Empty world".into(),
            capabilities: BTreeMap::from([("core".into(), 1)]),
            component_schemas: BTreeMap::new(),
            resource_schemas: BTreeMap::new(),
            entities: vec![],
            prefabs: BTreeMap::new(),
            resources: BTreeMap::new(),
            relations: vec![],
            scenes: vec![],
            systems: vec![],
            packages: None,
        }
    }
    pub fn entity(&self, id: &str) -> Option<&Entity> {
        self.entities.iter().find(|e| e.id == id)
    }
    pub fn entity_mut(&mut self, id: &str) -> Option<&mut Entity> {
        self.entities.iter_mut().find(|e| e.id == id)
    }
    pub fn resolved_components(&self, entity: &Entity) -> Components {
        let mut values = entity
            .prefab
            .as_ref()
            .and_then(|p| self.prefabs.get(p))
            .map(|p| p.components.clone())
            .unwrap_or_default();
        for (id, value) in &entity.components {
            if let Some(old) = values.get_mut(id) {
                merge_json(old, value);
            } else {
                values.insert(id.clone(), value.clone());
            }
        }
        values
    }
    pub fn resource<T: serde::de::DeserializeOwned>(&self, id: &str) -> Result<T> {
        serde_json::from_value(
            self.resources
                .get(id)
                .with_context(|| format!("missing resource {id}"))?
                .clone(),
        )
        .with_context(|| format!("resource {id}"))
    }
    pub fn compile(&self, r: &Registry) -> Result<CompiledWorld> {
        if let Some(packages) = &self.packages {
            packages.validate(self, r)?;
        }
        ensure!(
            self.schema_version == 2,
            "unsupported schema_version {}; expected 2",
            self.schema_version
        );
        valid_id(&self.id)?;
        ensure!(self.title.len() <= 128, "title exceeds 128 bytes");
        ensure!(
            self.entities.len() <= MAX_ENTITIES
                && self.prefabs.len() <= 256
                && self.resources.len() <= 256
                && self.component_schemas.len() <= 64
                && self.resource_schemas.len() <= 64,
            "definition budget exceeded"
        );
        ensure!(
            self.relations.len() <= 8192 && self.scenes.len() <= 128 && self.systems.len() <= 64,
            "graph budget exceeded"
        );
        r.validate_capabilities(self)?;
        for (id, s) in &self.component_schemas {
            valid_id(id)?;
            ensure!(
                !r.components.contains_key(id),
                "cannot shadow native component {id}"
            );
            s.validate_definition()?;
        }
        for (id, s) in &self.resource_schemas {
            valid_id(id)?;
            ensure!(
                !r.resources.contains_key(id),
                "cannot shadow native resource {id}"
            );
            s.validate_definition()?;
        }
        let ids: BTreeMap<String, usize> = self
            .entities
            .iter()
            .enumerate()
            .map(|(i, e)| (e.id.clone(), i))
            .collect();
        ensure!(ids.len() == self.entities.len(), "duplicate entity id");
        for (id, p) in &self.prefabs {
            valid_id(id)?;
            r.validate_components(self, &p.components, &ids)
                .with_context(|| format!("prefabs/{id}"))?;
        }
        let mut entities = vec![];
        let mut columns = BTreeMap::new();
        let mut instances = 0;
        let mut cameras = 0;
        for e in &self.entities {
            valid_id(&e.id)?;
            if let Some(label) = &e.label {
                crate::local::at(
                    &format!("/entities/@{}/label", crate::local::escape(&e.id)),
                    (|| {
                        ensure!(
                            !label.trim().is_empty()
                                && label.len() <= 128
                                && !label.chars().any(char::is_control),
                            "label must contain 1..128 bytes of display text"
                        );
                        Ok(())
                    })(),
                )?;
            }
            ensure!(
                e.tags.len() <= 32 && e.tags.iter().all(|t| t.len() <= 64),
                "tag budget exceeded"
            );
            let mut c = match &e.prefab {
                Some(id) => self
                    .prefabs
                    .get(id)
                    .with_context(|| format!("missing prefab {id}"))?
                    .components
                    .clone(),
                None => BTreeMap::new(),
            };
            for (k, v) in &e.components {
                if let Some(old) = c.get_mut(k) {
                    merge_json(old, v);
                } else {
                    c.insert(k.clone(), v.clone());
                }
            }
            r.validate_components(self, &c, &ids).map_err(|err| {
                Diagnostic::error(
                    "invalid_component",
                    format!("entities/{}/components", e.id),
                    format!("{err:#}"),
                )
            })?;
            let transform = decode::<Transform>(&c, "core.transform")?;
            let mesh = decode::<RenderMesh>(&c, "render.mesh")?;
            let material = decode::<MaterialBinding>(&c, "render.material")?;
            let material_slots =
                decode::<MaterialSlots>(&c, MaterialSlots::COMPONENT)?.map(std::sync::Arc::new);
            let camera = decode::<Camera>(&c, "render.camera")?;
            let light = decode::<crate::light::RenderLight>(&c, "render.light")?;
            let surface = decode::<crate::light::RenderSurface>(&c, "render.surface")?;
            let reflection_probe =
                decode::<crate::light::RenderReflectionProbe>(&c, "render.reflection_probe")?;
            let planar_reflection =
                decode::<crate::light::RenderPlanarReflection>(&c, "render.planar_reflection")?;
            let trigger = decode::<crate::trigger::TriggerZone>(&c, "trigger.zone")?;
            let path = decode::<crate::path::PathSpline>(&c, "path.spline")?;
            let follow = decode::<crate::path::PathFollow>(&c, "path.follow")?;
            let nav_agent = decode::<crate::navigation::NavAgent>(&c, "nav.agent")?;
            let interact = decode::<crate::interact::InteractTarget>(&c, "interact.target")?;
            let tween = decode::<crate::tween::TweenClips>(&c, "tween.clips")?;
            let audio_source = decode::<crate::audio::AudioSource>(&c, "audio.source")?;
            let audio_listener = decode::<crate::audio::AudioListener>(&c, "audio.listener")?;
            let audio_zone = decode::<crate::audio::AudioZone>(&c, "audio.zone")?;
            let camera_follow = decode::<crate::camera::CameraFollow>(&c, "camera.follow")?;
            let collider = decode::<Collider>(&c, "physics.collider")?;
            let body = decode::<crate::physics::RigidBody>(&c, crate::physics::BODY)?;
            let motion = decode::<Motion>(&c, "core.motion")?;
            ensure!(
                (mesh.is_none()
                    && camera.is_none()
                    && light.is_none()
                    && reflection_probe.is_none()
                    && planar_reflection.is_none()
                    && trigger.is_none()
                    && path.is_none()
                    && follow.is_none()
                    && nav_agent.is_none()
                    && interact.is_none()
                    && audio_zone.is_none()
                    && camera_follow.is_none()
                    && collider.is_none()
                    && body.is_none()
                    && motion.is_none())
                    || transform.is_some(),
                "spatial component requires core.transform on {}",
                e.id
            );
            instances += mesh.as_ref().map_or(0, |m| m.parts.len());
            cameras += usize::from(camera.as_ref().is_some_and(|c| c.active));
            for (name, s) in &self.component_schemas {
                if let Some(v) = c.get(name) {
                    columns
                        .entry(name.clone())
                        .or_insert_with(|| ComponentTable::new(s))
                        .push(entities.len(), s, v, &ids)?;
                }
            }
            entities.push(CompiledEntity {
                id: e.id.clone(),
                tags: e.tags.clone(),
                components: c,
                transform,
                mesh,
                material,
                material_slots,
                camera,
                light,
                surface,
                reflection_probe,
                planar_reflection,
                trigger,
                path,
                follow,
                nav_agent,
                interact,
                tween,
                audio_source,
                audio_listener,
                audio_zone,
                camera_follow,
                collider,
                body,
                motion,
            });
        }
        let zones: Vec<(&str, &crate::trigger::TriggerZone)> = entities
            .iter()
            .filter_map(|e| Some((e.id.as_str(), e.trigger.as_ref()?)))
            .collect();
        crate::trigger::validate_world(self, &zones)?;
        crate::interact::validate_world(self, &entities)?;
        let sources: Vec<_> = entities
            .iter()
            .filter_map(|e| {
                Some((
                    e.id.as_str(),
                    e.audio_source.as_ref()?,
                    e.transform.is_some(),
                ))
            })
            .collect();
        let listeners: Vec<_> = entities
            .iter()
            .filter_map(|e| {
                Some((
                    e.id.as_str(),
                    e.audio_listener.as_ref()?,
                    e.transform.is_some(),
                ))
            })
            .collect();
        let zones: Vec<&str> = entities
            .iter()
            .filter(|e| e.audio_zone.is_some())
            .map(|e| e.id.as_str())
            .collect();
        crate::audio::validate_world(self, &sources, &listeners, &zones)?;
        ensure!(
            instances <= MAX_INSTANCES,
            "render instance budget exceeded"
        );
        ensure!(cameras <= MAX_CAMERAS, "active camera budget exceeded");
        for (id, v) in &self.resources {
            r.validate_resource(self, id, v, &ids)?;
        }
        let mut parents = vec![None; entities.len()];
        let mut edges = BTreeSet::new();
        for rel in &self.relations {
            valid_id(&rel.kind)?;
            let &a = ids.get(&rel.source).context("missing relation source")?;
            let &b = ids.get(&rel.target).context("missing relation target")?;
            ensure!(edges.insert((a, b, rel.kind.clone())), "duplicate relation");
            if rel.kind == "parent" {
                ensure!(parents[a].replace(b).is_none(), "multiple parents");
            }
        }
        fn visit(
            i: usize,
            p: &[Option<usize>],
            marks: &mut [u8],
            out: &mut Vec<usize>,
        ) -> Result<()> {
            let mut cursor = Some(i);
            let mut trail = vec![];
            while let Some(node) = cursor {
                ensure!(marks[node] != 1, "parent cycle");
                if marks[node] == 2 {
                    break;
                }
                marks[node] = 1;
                trail.push(node);
                cursor = p[node];
            }
            while let Some(node) = trail.pop() {
                marks[node] = 2;
                out.push(node);
            }
            Ok(())
        }
        let mut transform_order = vec![];
        let mut marks = vec![0; entities.len()];
        for i in 0..entities.len() {
            visit(i, &parents, &mut marks, &mut transform_order)?;
        }
        let mut scene_ids = BTreeSet::new();
        let mut active_groups: BTreeMap<&str, &str> = BTreeMap::new();
        let mut mentioned = BTreeSet::new();
        let mut active = BTreeSet::new();
        let mut scene_members: Vec<(&str, bool, BTreeSet<usize>)> =
            Vec::with_capacity(self.scenes.len());
        for s in &self.scenes {
            valid_id(&s.id)?;
            ensure!(scene_ids.insert(&s.id), "duplicate scene");
            if let Some(group) = &s.exclusive_group {
                valid_id(group)?;
                if s.active {
                    if let Some(prev) = active_groups.insert(group.as_str(), s.id.as_str()) {
                        return Err(Diagnostic::error(
                            "scene_conflict",
                            format!("/scenes/@{}", crate::local::escape(&s.id)),
                            format!(
                                "scenes '{prev}' and '{}' share exclusive_group '{group}' and cannot both be initially active",
                                s.id
                            ),
                        ));
                    }
                }
            }
            if let Some(env) = &s.environment {
                env.validate()
                    .with_context(|| format!("scenes/{}/environment", s.id))?;
            }
            if let Some(extent) = s.shadow_extent {
                ensure!(
                    extent.is_finite() && (1.0..=1000.0).contains(&extent),
                    "invalid shadow_extent in scene '{}'",
                    s.id
                );
            }
            if let Some(far) = s.shadow_distance {
                ensure!(
                    far == 0.0 || (1.0..=1000.0).contains(&far),
                    "invalid shadow_distance in scene '{}': 0 or 1..=1000",
                    s.id
                );
            }
            let mut local = BTreeSet::new();
            for id in &s.entities {
                let &i = ids.get(id).context("scene references missing entity")?;
                ensure!(local.insert(i), "duplicate scene member");
                mentioned.insert(i);
                if s.active {
                    active.insert(i);
                }
            }
            scene_members.push((s.id.as_str(), s.active, local));
        }
        let light_entries: Vec<(usize, crate::LightKind, bool)> = entities
            .iter()
            .enumerate()
            .filter_map(|(i, e)| e.light.as_ref().map(|l| (i, l.kind, l.shadows)))
            .collect();
        crate::light::validate_scene_budgets(&light_entries, &scene_members)
            .map_err(|err| Diagnostic::error("light_budget", "/entities", format!("{err:#}")))?;
        let probe_count = entities
            .iter()
            .filter(|e| e.reflection_probe.is_some())
            .count();
        crate::light::validate_reflection_probe_budget(probe_count)
            .map_err(|err| Diagnostic::error("probe_budget", "/entities", format!("{err:#}")))?;
        let mirrors = (entities.iter().filter(|e| e.planar_reflection.is_some())).count();
        if mirrors > crate::light::MAX_PLANAR_REFLECTIONS {
            return Err(Diagnostic::error(
                "mirror_budget",
                "/entities",
                format!(
                    "planar reflection budget exceeded ({mirrors} > {})",
                    crate::light::MAX_PLANAR_REFLECTIONS
                ),
            ));
        }
        let enabled = (0..entities.len())
            .map(|i| !mentioned.contains(&i) || active.contains(&i))
            .collect();
        crate::path::validate_world(self, r, &entities, &ids, &parents)?;
        crate::navigation::validate_world(self, r, &entities, &ids, &parents)?;
        crate::tween::validate_world(self, r, &entities, &ids, &parents)?;
        crate::camera::validate_world(self, r, &entities, &ids, &parents)?;
        crate::physics::validate_world(self, r, &entities, &parents)?;
        crate::character::validate_world(self, r, &entities, &ids, &parents)?;
        let schedule = r.schedule(self)?;
        r.validate_world(self)?;
        Ok(CompiledWorld {
            source: self.clone(),
            tag_index: crate::tags::TagIndex::build(&entities),
            entities,
            indices: ids,
            parents,
            transform_order,
            columns,
            enabled,
            schedule,
        })
    }
}
fn decode<T: serde::de::DeserializeOwned>(c: &Components, k: &str) -> Result<Option<T>> {
    c.get(k)
        .map(|v| serde_json::from_value(v.clone()).map_err(Into::into))
        .transpose()
}
pub fn valid_id(id: &str) -> Result<()> {
    ensure!(
        !id.is_empty()
            && id.len() <= 128
            && id
                .chars()
                .all(|c| c.is_alphanumeric() || "._/-".contains(c)),
        "invalid id: {id}"
    );
    Ok(())
}
pub fn merge_json(a: &mut Value, b: &Value) {
    if let (Some(a), Some(b)) = (a.as_object_mut(), b.as_object()) {
        for (k, v) in b {
            if let Some(old) = a.get_mut(k) {
                merge_json(old, v);
            } else {
                a.insert(k.clone(), v.clone());
            }
        }
    } else {
        *a = b.clone();
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Entity {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default)]
    pub prefab: Option<String>,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub components: Components,
}
impl Entity {
    pub fn new(id: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            label: None,
            prefab: None,
            tags: vec![],
            components: BTreeMap::new(),
        }
    }
    pub fn set<T: Serialize>(&mut self, k: &str, v: T) -> Result<()> {
        self.components.insert(k.into(), serde_json::to_value(v)?);
        Ok(())
    }
}
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Prefab {
    pub components: Components,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Relation {
    pub source: String,
    pub kind: String,
    pub target: String,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Scene {
    pub id: String,
    pub entities: Vec<String>,
    pub active: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub environment: Option<crate::RenderEnvironment>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shadow_extent: Option<f32>,
    /// Optional mutual-exclusion group ID: at most one scene per `exclusive_group` may be
    /// active at a time (validated at compile time and enforced at runtime).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exclusive_group: Option<String>,
    /// `render.settings.shadow_distance` while the scene is active; 0 = only `shadow_extent`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shadow_distance: Option<f32>,
}

fn rotation() -> [f32; 4] {
    [0.0, 0.0, 0.0, 1.0]
}
fn scale() -> [f32; 3] {
    [1.0; 3]
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Transform {
    #[serde(default)]
    pub position: [f32; 3],
    #[serde(default = "rotation")]
    pub rotation: [f32; 4],
    #[serde(default = "scale")]
    pub scale: [f32; 3],
}
impl Default for Transform {
    fn default() -> Self {
        Self {
            position: [0.0; 3],
            rotation: rotation(),
            scale: scale(),
        }
    }
}
impl Transform {
    pub fn matrix(&self) -> Mat4 {
        Mat4::from_scale_rotation_translation(
            Vec3::from_array(self.scale),
            Quat::from_array(self.rotation),
            Vec3::from_array(self.position),
        )
    }
    pub fn validate(&self) -> Result<()> {
        ensure!(
            self.position
                .iter()
                .chain(self.rotation.iter())
                .chain(self.scale.iter())
                .all(|v| v.is_finite()),
            "non-finite transform"
        );
        ensure!(
            self.position.iter().all(|v| v.abs() <= 1_000_000.0)
                && self.scale.iter().all(|&v| (0.0001..=10000.0).contains(&v)),
            "transform out of range"
        );
        ensure!(
            (Quat::from_array(self.rotation).length_squared() - 1.0).abs() < 0.001,
            "rotation must be a unit quaternion"
        );
        Ok(())
    }
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct MeshPart {
    #[serde(default)]
    pub transform: Transform,
    pub color: [f32; 3],
    #[serde(default)]
    pub emission: f32,
    #[serde(default)]
    pub grid: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct RenderMesh {
    pub parts: Vec<MeshPart>,
}
impl RenderMesh {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            !self.parts.is_empty() && self.parts.len() <= 1024,
            "mesh part budget is 1..1024"
        );
        for p in &self.parts {
            p.transform.validate()?;
            ensure!(
                p.color
                    .iter()
                    .all(|&v| v.is_finite() && (0.0..=1.0).contains(&v))
                    && p.emission.is_finite()
                    && (0.0..=16.0).contains(&p.emission),
                "invalid material"
            );
            ensure!(
                p.tags.len() <= 16 && p.tags.iter().all(|t| !t.is_empty() && t.len() <= 64),
                "invalid mesh part tags (at most 16 non-empty tags <= 64 chars)"
            );
        }
        Ok(())
    }
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Projection {
    Perspective { fov_degrees: f32 },
    Orthographic { height: f32 },
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Camera {
    pub projection: Projection,
    pub near: f32,
    pub far: f32,
    pub viewport: [f32; 4],
    pub active: bool,
}
impl Camera {
    pub fn perspective() -> Self {
        Self {
            projection: Projection::Perspective { fov_degrees: 75.0 },
            near: 0.04,
            far: 180.0,
            viewport: [0.0, 0.0, 1.0, 1.0],
            active: true,
        }
    }
    pub fn validate(&self) -> Result<()> {
        ensure!(
            self.near.is_finite()
                && self.far.is_finite()
                && self.near > 0.0
                && self.far > self.near
                && self.far <= 100000.0,
            "invalid camera clipping planes"
        );
        match self.projection {
            Projection::Perspective { fov_degrees } => ensure!(
                fov_degrees.is_finite() && (5.0..=160.0).contains(&fov_degrees),
                "invalid fov"
            ),
            Projection::Orthographic { height } => ensure!(
                height.is_finite() && (0.01..=100000.0).contains(&height),
                "invalid orthographic height"
            ),
        };
        let [x, y, w, h] = self.viewport;
        ensure!(
            self.viewport.iter().all(|v| v.is_finite())
                && x >= 0.0
                && y >= 0.0
                && w >= 0.001
                && h >= 0.001
                && x + w <= 1.00001
                && y + h <= 1.00001,
            "invalid viewport"
        );
        Ok(())
    }
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(tag = "shape", rename_all = "snake_case", deny_unknown_fields)]
pub enum ColliderShape {
    Box {
        half_extents: [f32; 3],
    },
    /// Along the local Y axis: `half_height` is half the segment between the cap centers.
    Capsule {
        half_height: f32,
        radius: f32,
    },
    Sphere {
        radius: f32,
    },
    /// The surface of an entry of `render.mesh_library`. Only for what nothing moves.
    Mesh {
        mesh: String,
    },
    /// The convex hull around an entry of `render.mesh_library`. Only for what nothing moves.
    Convex {
        mesh: String,
    },
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Collider {
    pub shape: ColliderShape,
    /// Contact friction coefficient for `physics.step` (absent = engine default).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub friction: Option<f32>,
    /// Bounciness 0..1 for `physics.step` (absent = 0).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub restitution: Option<f32>,
    /// `physics.step` trigger volume: reports overlaps, never pushes or stops anything. Not a
    /// camera blocker, navigation obstacle or FPS cover.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub sensor: bool,
    /// `behavior.program` event when another physics collider starts touching (solid) or
    /// overlapping (sensor) this one ("" = none).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub on_enter: String,
    /// Event when that contact / overlap ends ("" = none).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub on_exit: String,
}
impl Collider {
    pub fn new(shape: ColliderShape) -> Self {
        Self {
            shape,
            friction: None,
            restitution: None,
            sensor: false,
            on_enter: String::new(),
            on_exit: String::new(),
        }
    }
    /// Whether this collider emits contact events.
    pub fn has_events(&self) -> bool {
        !self.on_enter.is_empty() || !self.on_exit.is_empty()
    }
    pub fn validate(&self) -> Result<()> {
        let v = match self.shape {
            ColliderShape::Box { half_extents } => half_extents.to_vec(),
            ColliderShape::Capsule {
                half_height,
                radius,
            } => vec![half_height, radius],
            ColliderShape::Sphere { radius } => vec![radius],
            ColliderShape::Mesh { ref mesh } | ColliderShape::Convex { ref mesh } => {
                valid_id(mesh).context("mesh")?;
                vec![]
            }
        };
        ensure!(
            v.iter()
                .all(|&n| n.is_finite() && (0.001..=10000.0).contains(&n)),
            "invalid collider dimensions"
        );
        ensure!(
            self.friction
                .is_none_or(|f| f.is_finite() && (0.0..=crate::physics::MAX_FRICTION).contains(&f)),
            "friction must be 0..{}",
            crate::physics::MAX_FRICTION
        );
        ensure!(
            self.restitution
                .is_none_or(|r| r.is_finite() && (0.0..=1.0).contains(&r)),
            "restitution must be 0..1"
        );
        for (field, event) in [("on_enter", &self.on_enter), ("on_exit", &self.on_exit)] {
            if !event.is_empty() {
                valid_id(event).context(field)?;
            }
        }
        Ok(())
    }
}
/// Moved to [`crate::health`] (owned by an optional plugin); re-exported for old paths.
pub use crate::health::Health;
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Motion {
    #[serde(default)]
    pub velocity: [f32; 3],
    #[serde(default)]
    pub angular_velocity: [f32; 3],
}
impl Motion {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            self.velocity
                .iter()
                .chain(self.angular_velocity.iter())
                .all(|v| v.is_finite() && v.abs() <= 10000.0),
            "invalid motion"
        );
        Ok(())
    }
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct RenderSettings {
    pub accent: [f32; 3],
    pub shadow_extent: f32,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub shadow_follow_camera: bool,
    /// How far from their centre the sun shadows reach (m), in coarser maps beyond
    /// `shadow_extent`. Absent: only as far as that.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shadow_distance: Option<f32>,
}
impl Default for RenderSettings {
    fn default() -> Self {
        Self {
            accent: [0.18, 0.93, 0.78],
            shadow_extent: 33.0,
            shadow_follow_camera: false,
            shadow_distance: None,
        }
    }
}
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct InputBindings {
    #[serde(default)]
    pub axes: BTreeMap<String, AxisBinding>,
    #[serde(default)]
    pub buttons: BTreeMap<String, String>,
    #[serde(default)]
    pub capture_pointer: bool,
    /// Gamepad inputs of existing actions (absent in worlds without any).
    #[serde(default, skip_serializing_if = "GamepadBindings::is_empty")]
    pub gamepad: GamepadBindings,
}
/// Named gamepad inputs (XInput), each a 0..1 level: buttons, triggers and the four
/// directions of both sticks (see `docs/input.zh-TW.md`). The first 14 are digital buttons.
pub const PAD_INPUTS: [&str; 24] = [
    "PadA",
    "PadB",
    "PadX",
    "PadY",
    "PadLB",
    "PadRB",
    "PadBack",
    "PadStart",
    "PadLS",
    "PadRS",
    "PadDpadUp",
    "PadDpadDown",
    "PadDpadLeft",
    "PadDpadRight",
    "PadLT",
    "PadRT",
    "PadLStickUp",
    "PadLStickDown",
    "PadLStickLeft",
    "PadLStickRight",
    "PadRStickUp",
    "PadRStickDown",
    "PadRStickLeft",
    "PadRStickRight",
];
/// Default radial stick deadzone (fraction of full deflection; XInput's left-stick value
/// 7849 / 32767).
pub const PAD_STICK_DEADZONE: f32 = 0.24;
/// Trigger values at or below this (of 255) read as 0 (XInput's threshold).
pub const PAD_TRIGGER_THRESHOLD: u8 = 30;
fn default_deadzone() -> f32 {
    PAD_STICK_DEADZONE
}
/// `input.bindings.gamepad`: a second input for actions already bound in `buttons` / `axes`
/// (same kind). Button levels >= 0.5 press; axis values add to the keyboard's (clamped).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct GamepadBindings {
    #[serde(default)]
    pub axes: BTreeMap<String, AxisBinding>,
    #[serde(default)]
    pub buttons: BTreeMap<String, String>,
    #[serde(default = "default_deadzone")]
    pub deadzone: f32,
}
impl Default for GamepadBindings {
    fn default() -> Self {
        Self {
            axes: BTreeMap::new(),
            buttons: BTreeMap::new(),
            deadzone: PAD_STICK_DEADZONE,
        }
    }
}
impl GamepadBindings {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}
/// Index of a gamepad input name in [`PAD_INPUTS`].
pub fn pad_input(name: &str) -> Option<usize> {
    PAD_INPUTS.iter().position(|n| *n == name)
}
impl InputBindings {
    /// An action is either a button or an axis: the same name in both would make the button
    /// overwrite the axis value every step. Key names must be keys the native host produces.
    pub fn validate_keys(&self) -> Result<()> {
        self.validate_keys_since(None)
    }
    /// `validate_keys` for the actions whose button or axis differs from `before` (all of
    /// them without `before`): bindings stored before these rules keep working, and an edit
    /// that leaves an old binding alone (e.g. `input remove` of another action) commits.
    pub fn validate_keys_since(&self, before: Option<&InputBindings>) -> Result<()> {
        let changed = |action: &str| {
            before.is_none_or(|b| {
                b.buttons.get(action) != self.buttons.get(action)
                    || b.axes.get(action) != self.axes.get(action)
            })
        };
        if let Some(action) = self
            .buttons
            .keys()
            .find(|a| self.axes.contains_key(*a) && changed(a))
        {
            let escaped = crate::local::escape(action);
            return Err(crate::Diagnostic::error(
                "action_kind",
                format!("/resources/input.bindings/buttons/{escaped}"),
                format!(
                    "{action} is both a button and an axis (/resources/input.bindings/axes/{escaped}); keep one (input remove {action} clears both)"
                ),
            )
            );
        }
        let keys = self
            .buttons
            .iter()
            .filter(|(a, _)| changed(a))
            .map(|(a, k)| (format!("buttons/{}", crate::local::escape(a)), k))
            .chain(
                self.axes
                    .iter()
                    .filter(|(a, _)| changed(a))
                    .flat_map(|(a, axis)| {
                        let at = format!("axes/{}", crate::local::escape(a));
                        [
                            (format!("{at}/positive"), &axis.positive),
                            (format!("{at}/negative"), &axis.negative),
                        ]
                    }),
            );
        for (at, key) in keys {
            if let Err(message) = crate::ops_tuning::check_key_name(key) {
                return Err(crate::Diagnostic::error(
                    "invalid_value",
                    format!("/resources/input.bindings/{at}"),
                    message,
                ));
            }
        }
        Ok(())
    }
    /// The `input.bindings` write rule (`Registry::write_validators`): `validate_keys` for
    /// the actions this write changes.
    pub fn validate_written(next: &World, previous: Option<&World>) -> Result<()> {
        let read = |w: &World| {
            w.resources
                .get("input.bindings")
                .map(|v| serde_json::from_value::<InputBindings>(v.clone()))
        };
        let Some(bindings) = read(next) else {
            return Ok(());
        };
        // A previous value that is absent or no longer decodes checks every action.
        let before = previous.map(|p| read(p).and_then(Result::ok).unwrap_or_default());
        bindings?.validate_keys_since(before.as_ref())
    }
    /// Gamepad entries name known inputs and rebind existing actions of the same kind.
    pub fn validate_gamepad(&self) -> Result<()> {
        let pad = &self.gamepad;
        ensure!(
            pad.deadzone.is_finite() && (0.0..=0.9).contains(&pad.deadzone),
            "gamepad deadzone must be 0..0.9"
        );
        let known = |name: &str| -> Result<()> {
            ensure!(
                pad_input(name).is_some(),
                "unknown gamepad input {name} (use {})",
                PAD_INPUTS.join(", ")
            );
            Ok(())
        };
        for (action, input) in &pad.buttons {
            ensure!(
                self.buttons.contains_key(action),
                "gamepad button {action} is not a button of input.bindings (bind a key first; gamepad entries are a second input of an existing action)"
            );
            known(input)?;
        }
        for (action, axis) in &pad.axes {
            ensure!(
                self.axes.contains_key(action),
                "gamepad axis {action} is not an axis of input.bindings (bind keys first; gamepad entries are a second input of an existing action)"
            );
            known(&axis.positive)?;
            known(&axis.negative)?;
        }
        Ok(())
    }
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct AxisBinding {
    pub positive: String,
    pub negative: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum FieldType {
    Bool,
    Int,
    Float,
    String,
    Vec3,
    Entity,
    Asset,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct FieldSchema {
    pub ty: FieldType,
    #[serde(default)]
    pub optional: bool,
    #[serde(default)]
    pub default: Option<Value>,
    #[serde(default)]
    pub min: Option<f64>,
    #[serde(default)]
    pub max: Option<f64>,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct RecordSchema {
    pub fields: BTreeMap<String, FieldSchema>,
}
impl RecordSchema {
    pub fn validate_definition(&self) -> Result<()> {
        ensure!(
            !self.fields.is_empty() && self.fields.len() <= 64,
            "field budget is 1..64"
        );
        for (id, f) in &self.fields {
            valid_id(id)?;
            ensure!(
                f.min.is_none_or(f64::is_finite) && f.max.is_none_or(f64::is_finite),
                "non-finite bound"
            );
            if let (Some(a), Some(b)) = (f.min, f.max) {
                ensure!(a <= b, "min exceeds max");
            }
            if let Some(v) = &f.default {
                f.validate(v, &BTreeMap::new(), false)?;
            }
        }
        Ok(())
    }
    pub fn validate(&self, v: &Value, ids: &BTreeMap<String, usize>) -> Result<()> {
        let obj = v.as_object().context("expected record object")?;
        ensure!(
            obj.keys().all(|k| self.fields.contains_key(k)),
            "unknown field"
        );
        for (id, f) in &self.fields {
            match obj.get(id).or(f.default.as_ref()) {
                Some(v) => f
                    .validate(v, ids, true)
                    .with_context(|| format!("field {id}"))?,
                None => ensure!(f.optional, "missing field {id}"),
            }
        }
        Ok(())
    }
}
impl FieldSchema {
    fn validate(&self, v: &Value, ids: &BTreeMap<String, usize>, refs: bool) -> Result<()> {
        let valid = match self.ty {
            FieldType::Bool => v.is_boolean(),
            FieldType::Int => v.as_i64().is_some(),
            FieldType::Float => v
                .as_f64()
                .is_some_and(|n| n.is_finite() && (n as f32).is_finite()),
            FieldType::String | FieldType::Asset => v.as_str().is_some_and(|s| s.len() <= 4096),
            FieldType::Entity => v.as_str().is_some_and(|s| !refs || ids.contains_key(s)),
            FieldType::Vec3 => v.as_array().is_some_and(|a| {
                a.len() == 3
                    && a.iter().all(|v| {
                        v.as_f64()
                            .is_some_and(|n| n.is_finite() && (n as f32).is_finite())
                    })
            }),
        };
        ensure!(valid, "incorrect field type or missing entity reference");
        if let Some(n) = v.as_f64() {
            ensure!(
                self.min.is_none_or(|m| n >= m) && self.max.is_none_or(|m| n <= m),
                "value outside range"
            );
        }
        Ok(())
    }
}
#[derive(Clone, Debug)]
pub enum Column {
    Bool(Vec<Option<bool>>),
    Int(Vec<Option<i64>>),
    Float(Vec<Option<f32>>),
    String(Vec<Option<String>>),
    Vec3(Vec<Option<[f32; 3]>>),
    Entity(Vec<Option<usize>>),
}
impl Column {
    pub fn preserve_scalar(&mut self, row: usize, old: &Self, old_row: usize) -> bool {
        fn copy<T: Clone>(dst: &mut [T], i: usize, src: &[T], j: usize) {
            dst[i] = src[j].clone();
        }
        match (self, old) {
            (Self::Bool(a), Self::Bool(b)) => copy(a, row, b, old_row),
            (Self::Int(a), Self::Int(b)) => copy(a, row, b, old_row),
            (Self::Float(a), Self::Float(b)) => copy(a, row, b, old_row),
            (Self::String(a), Self::String(b)) => copy(a, row, b, old_row),
            (Self::Vec3(a), Self::Vec3(b)) => copy(a, row, b, old_row),
            _ => return false,
        }
        true
    }
}
#[derive(Clone, Debug)]
pub struct ComponentTable {
    pub entities: Vec<usize>,
    pub fields: BTreeMap<String, Column>,
}
impl ComponentTable {
    pub fn new(s: &RecordSchema) -> Self {
        Self {
            entities: vec![],
            fields: s
                .fields
                .iter()
                .map(|(id, f)| {
                    (
                        id.clone(),
                        match f.ty {
                            FieldType::Bool => Column::Bool(vec![]),
                            FieldType::Int => Column::Int(vec![]),
                            FieldType::Float => Column::Float(vec![]),
                            FieldType::String | FieldType::Asset => Column::String(vec![]),
                            FieldType::Vec3 => Column::Vec3(vec![]),
                            FieldType::Entity => Column::Entity(vec![]),
                        },
                    )
                })
                .collect(),
        }
    }
    /// Drops the row of entity slot `slot`, if it has one (despawn).
    pub fn remove_slot(&mut self, slot: usize) {
        if let Some(row) = self.entities.iter().position(|&e| e == slot) {
            self.entities.remove(row);
            for column in self.fields.values_mut() {
                match column {
                    Column::Bool(c) => drop(c.remove(row)),
                    Column::Int(c) => drop(c.remove(row)),
                    Column::Float(c) => drop(c.remove(row)),
                    Column::String(c) => drop(c.remove(row)),
                    Column::Vec3(c) => drop(c.remove(row)),
                    Column::Entity(c) => drop(c.remove(row)),
                }
            }
        }
        // References to the removed entity no longer resolve, whether or not it had a row of
        // its own in this table (a reused slot must never inherit them).
        for column in self.fields.values_mut() {
            if let Column::Entity(c) = column {
                for v in c.iter_mut().filter(|v| **v == Some(slot)) {
                    *v = None;
                }
            }
        }
    }
    pub fn push(
        &mut self,
        e: usize,
        s: &RecordSchema,
        v: &Value,
        ids: &BTreeMap<String, usize>,
    ) -> Result<()> {
        // Rows stay in slot order (a runtime spawn may reuse a lower slot). Parsed before any
        // column changes, so a refused value leaves the table as it was.
        let row = self.entities.partition_point(|&x| x < e);
        let mut vec3 = BTreeMap::new();
        for (id, f) in &s.fields {
            if let (Column::Vec3(_), Some(v)) = (&self.fields[id], v.get(id).or(f.default.as_ref()))
            {
                vec3.insert(id, serde_json::from_value::<[f32; 3]>(v.clone())?);
            }
        }
        self.entities.insert(row, e);
        for (id, f) in &s.fields {
            let v = v.get(id).or(f.default.as_ref());
            match self.fields.get_mut(id).unwrap() {
                Column::Bool(c) => c.insert(row, v.and_then(Value::as_bool)),
                Column::Int(c) => c.insert(row, v.and_then(Value::as_i64)),
                Column::Float(c) => c.insert(row, v.and_then(Value::as_f64).map(|n| n as f32)),
                Column::String(c) => c.insert(row, v.and_then(Value::as_str).map(str::to_owned)),
                Column::Vec3(c) => c.insert(row, vec3.get(id).copied()),
                Column::Entity(c) => c.insert(
                    row,
                    v.and_then(Value::as_str).and_then(|s| ids.get(s)).copied(),
                ),
            }
        }
        Ok(())
    }
}
/// A compiled entity. A runtime-despawned slot holds the empty default (`id` empty, no
/// components) until the runtime reuses or drops it.
#[derive(Clone, Debug, Default)]
pub struct CompiledEntity {
    pub id: String,
    pub tags: Vec<String>,
    pub components: Components,
    pub transform: Option<Transform>,
    pub mesh: Option<RenderMesh>,
    pub material: Option<MaterialBinding>,
    pub material_slots: Option<std::sync::Arc<MaterialSlots>>,
    pub camera: Option<Camera>,
    pub light: Option<crate::light::RenderLight>,
    /// `render.surface`: metallic / smoothness of the entity's parts and meshes.
    pub surface: Option<crate::light::RenderSurface>,
    /// `render.reflection_probe`: local box-projected IBL reflection probe volume.
    pub reflection_probe: Option<crate::light::RenderReflectionProbe>,
    /// `render.planar_reflection`: a flat mirror.
    pub planar_reflection: Option<crate::light::RenderPlanarReflection>,
    pub trigger: Option<crate::trigger::TriggerZone>,
    pub path: Option<crate::path::PathSpline>,
    pub follow: Option<crate::path::PathFollow>,
    pub nav_agent: Option<crate::navigation::NavAgent>,
    pub interact: Option<crate::interact::InteractTarget>,
    pub tween: Option<crate::tween::TweenClips>,
    pub audio_source: Option<crate::audio::AudioSource>,
    pub audio_listener: Option<crate::audio::AudioListener>,
    pub audio_zone: Option<crate::audio::AudioZone>,
    pub camera_follow: Option<crate::camera::CameraFollow>,
    pub collider: Option<Collider>,
    /// `physics.body` (dynamic / kinematic rigid body; needs `physics.collider`).
    pub body: Option<crate::physics::RigidBody>,
    pub motion: Option<Motion>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct MaterialBinding {
    pub id: String,
}

/// `render.material_slots`: per-primitive material overrides for imported meshes, keyed by
/// exact glTF material name or, for unnamed materials, by imported primitive index. A null entry
/// selects built-in shading; a primitive without an entry uses `render.material`, else built-in
/// shading.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct MaterialSlots {
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub names: BTreeMap<String, Option<String>>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub indices: BTreeMap<usize, Option<String>>,
}

impl MaterialSlots {
    pub const COMPONENT: &str = "render.material_slots";
    pub const MAX_SLOTS: usize = 64;

    pub fn validate(&self) -> Result<()> {
        ensure!(
            self.names.len() + self.indices.len() <= Self::MAX_SLOTS,
            "at most {} material slots per component",
            Self::MAX_SLOTS
        );
        for name in self.names.keys() {
            ensure!(
                !name.is_empty() && name.len() <= 256,
                "material slot names must contain 1..256 bytes"
            );
        }
        for id in self.names.values().chain(self.indices.values()).flatten() {
            valid_id(id)?;
        }
        Ok(())
    }

    pub fn is_empty(&self) -> bool {
        self.names.is_empty() && self.indices.is_empty()
    }

    /// The entry of an imported primitive: `Some(Some(id))` a material, `Some(None)` built-in
    /// shading, `None` no entry. Named materials match by name only; unnamed ones by index.
    pub fn slot(&self, name: Option<&str>, index: usize) -> Option<Option<&str>> {
        match name.filter(|name| !name.is_empty()) {
            Some(name) => self.names.get(name),
            None => self.indices.get(&index),
        }
        .map(Option::as_deref)
    }
}
#[derive(Clone, Debug)]
pub struct CompiledWorld {
    pub source: World,
    pub entities: Vec<CompiledEntity>,
    pub indices: BTreeMap<String, usize>,
    pub parents: Vec<Option<usize>>,
    pub transform_order: Vec<usize>,
    pub columns: BTreeMap<String, ComponentTable>,
    pub enabled: Vec<bool>,
    pub schedule: Vec<crate::SystemDescriptor>,
    /// Interned entity tags (one set per slot) for runtime tag queries.
    pub tag_index: crate::tags::TagIndex,
}
/// World-space bounding volume and top surface anchor of a tagged `render.mesh` part (附記 2/4).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct TaggedPart {
    pub entity: String,
    pub part_index: usize,
    pub tags: Vec<String>,
    pub world_min: [f32; 3],
    pub world_max: [f32; 3],
    pub center: [f32; 3],
    /// `[center.x, world_max.y, center.z]` — exact top-surface furniture anchor point.
    pub top_anchor: [f32; 3],
}

/// Computes `(world_min, world_max, center, top_anchor)` for a unit-cube `MeshPart` under `entity_matrix`.
pub fn part_world_bounds(
    entity_matrix: Mat4,
    part: &MeshPart,
) -> ([f32; 3], [f32; 3], [f32; 3], [f32; 3]) {
    let m = entity_matrix * part.transform.matrix();
    let mut lo = Vec3::splat(f32::INFINITY);
    let mut hi = Vec3::splat(f32::NEG_INFINITY);
    for sx in [-0.5f32, 0.5] {
        for sy in [-0.5f32, 0.5] {
            for sz in [-0.5f32, 0.5] {
                let p = m.transform_point3(Vec3::new(sx, sy, sz));
                lo = lo.min(p);
                hi = hi.max(p);
            }
        }
    }
    let c = (lo + hi) * 0.5;
    (lo.to_array(), hi.to_array(), c.to_array(), [c.x, hi.y, c.z])
}

impl CompiledWorld {
    pub fn len(&self) -> usize {
        self.entities.len()
    }
    pub fn is_empty(&self) -> bool {
        self.entities.is_empty()
    }
    /// Composed world transform matrices for every entity in `transform_order`.
    pub fn world_matrices(&self) -> Vec<Mat4> {
        let mut out = vec![Mat4::IDENTITY; self.entities.len()];
        for &i in &self.transform_order {
            let local = self.entities[i]
                .transform
                .as_ref()
                .map_or(Mat4::IDENTITY, Transform::matrix);
            out[i] = match self.parents[i] {
                Some(p) => out[p] * local,
                None => local,
            };
        }
        out
    }
    /// Returns every `render.mesh` `MeshPart` carrying `tag` (or any non-empty tags when `None`),
    /// with its world-space AABB and top-surface anchor point.
    pub fn tagged_parts(&self, tag: Option<&str>) -> Vec<TaggedPart> {
        let matrices = self.world_matrices();
        self.tagged_parts_with_matrices(&matrices, tag, false)
    }
    /// Same as [`tagged_parts`] using caller-supplied world matrices (e.g. live runtime transforms).
    pub fn tagged_parts_with_matrices(
        &self,
        matrices: &[Mat4],
        tag: Option<&str>,
        only_enabled: bool,
    ) -> Vec<TaggedPart> {
        let mut out = Vec::new();
        for (slot, e) in self.entities.iter().enumerate() {
            if only_enabled && !self.enabled[slot] {
                continue;
            }
            let Some(mesh) = &e.mesh else {
                continue;
            };
            let mat = matrices.get(slot).copied().unwrap_or(Mat4::IDENTITY);
            for (part_index, p) in mesh.parts.iter().enumerate() {
                let matched = match tag {
                    Some(want) => p.tags.iter().any(|t| t == want),
                    None => !p.tags.is_empty(),
                };
                if matched {
                    let (world_min, world_max, center, top_anchor) = part_world_bounds(mat, p);
                    out.push(TaggedPart {
                        entity: e.id.clone(),
                        part_index,
                        tags: p.tags.clone(),
                        world_min,
                        world_max,
                        center,
                        top_anchor,
                    });
                }
            }
        }
        out
    }
}
