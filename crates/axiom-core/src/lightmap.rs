//! Baked lightmaps (Phase E3): `render.lightmaps` lists the atlases of a world, and
//! `render.lightmap` places one entity's TEXCOORD_1 inside an atlas — Unity's
//! `LightmapSettings.lightmaps` plus `MeshRenderer.lightmapIndex` / `lightmapScaleOffset`.
//! The sample replaces the ambient / IBL diffuse term (Baked Indirect); direct, local and
//! specular lighting stay dynamic. A mesh may add up to [`MAX_LIGHTMAP_LAYERS`] atlases, each
//! scaled by a named weight of `render.lightmaps` that `render.lightmap_weights` fades while the
//! game runs: light adds up, so a lamp is one layer whatever else is on. Atlas paths share the
//! environment-image provenance (`collect_world_env_paths_with_ptrs`).
use anyhow::{ensure, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};

pub const LIGHTMAPS: &str = "render.lightmaps";
pub const LIGHTMAP: &str = "render.lightmap";
/// Atlases a world may list.
pub const MAX_LIGHTMAPS: usize = 32;
/// Atlases one mesh adds up: `render.lightmap` itself and its `layers`. The built-in mesh shader
/// has this many texture bindings left.
pub const MAX_LIGHTMAP_LAYERS: usize = 4;
/// Named weights a world may list.
pub const MAX_LIGHTMAP_WEIGHTS: usize = 256;
/// Largest weight and intensity.
pub const MAX_LIGHTMAP_WEIGHT: f32 = 16.0;
/// Longest side of one atlas.
pub const MAX_LIGHTMAP_SIDE: u32 = 2048;
/// Texels of all distinct atlas images a world needs at the same time (64 MiB on the GPU):
/// those of a weight at 0 do not count ([`AtlasUses`]).
pub const MAX_LIGHTMAP_TEXELS: u64 = 16 * 1024 * 1024;
/// Components whose meshes sample a baked atlas; skinned and cube meshes do not.
pub const LIGHTMAP_MESHES: [&str; 2] = ["render.static_mesh", "render.geometry"];

/// One baked atlas: a package-relative `.hdr` (linear) or `.png` (sRGB) image, resolved to a
/// verified canonical path when the package loads.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct LightmapImage {
    pub path: String,
}

/// A named weight: how much of the light of the layers that name it there is.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct LightmapWeight {
    /// Until `render.lightmap_weights` changes it.
    #[serde(default = "one")]
    pub value: f32,
    /// The atlases of its layers stay on the GPU at 0, so that they show at once when it rises.
    #[serde(default)]
    pub keep: bool,
}

/// `render.lightmaps`: atlas ID -> image, and the weights by name.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct RenderLightmaps {
    #[serde(default)]
    pub maps: BTreeMap<String, LightmapImage>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub weights: BTreeMap<String, LightmapWeight>,
}

fn validate_name(what: &str, id: &str) -> Result<()> {
    ensure!(
        !id.is_empty() && id.len() <= 64 && !id.chars().any(char::is_control),
        "{what} must be 1..64 bytes without control characters"
    );
    Ok(())
}

/// A weight that can be shown: 0..16.
pub fn validate_weight(value: f32) -> Result<()> {
    ensure!(
        value.is_finite() && (0.0..=MAX_LIGHTMAP_WEIGHT).contains(&value),
        "a lightmap weight must be 0..16"
    );
    Ok(())
}

impl RenderLightmaps {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            self.maps.len() <= MAX_LIGHTMAPS,
            "render.lightmaps lists at most {MAX_LIGHTMAPS} maps (got {})",
            self.maps.len()
        );
        for (id, image) in &self.maps {
            validate_name("lightmap ID", id)?;
            crate::light::validate_env_image_path(&image.path, "lightmap")?;
        }
        ensure!(
            self.weights.len() <= MAX_LIGHTMAP_WEIGHTS,
            "render.lightmaps lists at most {MAX_LIGHTMAP_WEIGHTS} weights (got {})",
            self.weights.len()
        );
        for (name, weight) in &self.weights {
            validate_name("lightmap weight name", name)?;
            validate_weight(weight.value)?;
        }
        Ok(())
    }
}

fn identity_scale_offset() -> [f32; 4] {
    [1.0, 1.0, 0.0, 0.0]
}
fn one() -> f32 {
    1.0
}

/// One atlas of a mesh: the rectangle of it the TEXCOORD_1 maps to and how bright it is.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct LightmapLayer {
    pub map: String,
    /// As `RenderLightmap::scale_offset`.
    #[serde(default = "identity_scale_offset")]
    pub scale_offset: [f32; 4],
    #[serde(default = "one")]
    pub intensity: f32,
    /// The weight of `render.lightmaps` that scales it; none = always there.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub weight: Option<String>,
}

impl LightmapLayer {
    fn validate(&self) -> Result<()> {
        ensure!(
            !self.map.is_empty(),
            "render.lightmap map must name a lightmap"
        );
        ensure!(
            self.scale_offset
                .iter()
                .all(|v| v.is_finite() && v.abs() <= 1024.0),
            "render.lightmap scale_offset must be finite numbers within -1024..1024"
        );
        ensure!(
            self.scale_offset[0] != 0.0 && self.scale_offset[1] != 0.0,
            "render.lightmap scale_offset scale must be non-zero"
        );
        ensure!(
            self.intensity.is_finite() && (0.0..=16.0).contains(&self.intensity),
            "render.lightmap intensity must be 0..16"
        );
        Ok(())
    }
}

/// `render.lightmap`: the atlas and the rectangle of it this entity's TEXCOORD_1 maps to, and
/// the layers whose light is added to it.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct RenderLightmap {
    pub map: String,
    /// `[scale_u, scale_v, offset_u, offset_v]`: atlas uv = uv1 * scale + offset (glTF UV
    /// space, v down).
    #[serde(default = "identity_scale_offset")]
    pub scale_offset: [f32; 4],
    #[serde(default = "one")]
    pub intensity: f32,
    /// As `LightmapLayer::weight`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub weight: Option<String>,
    /// Atlases added to this one.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub layers: Vec<LightmapLayer>,
    /// The weight that says how much of the ambient / IBL diffuse light stays; none = nothing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ambient: Option<String>,
}

impl RenderLightmap {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            self.layers.len() < MAX_LIGHTMAP_LAYERS,
            "render.lightmap adds at most {} layers (got {})",
            MAX_LIGHTMAP_LAYERS - 1,
            self.layers.len()
        );
        self.all_layers().iter().try_for_each(|l| l.validate())
    }

    /// Itself and its `layers`.
    pub fn all_layers(&self) -> Vec<LightmapLayer> {
        std::iter::once(LightmapLayer {
            map: self.map.clone(),
            scale_offset: self.scale_offset,
            intensity: self.intensity,
            weight: self.weight.clone(),
        })
        .chain(self.layers.iter().cloned())
        .collect()
    }
}

/// `render.lightmap_weights`: weights to change, and the seconds they take to get there.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct LightmapWeightsArgs {
    #[serde(default)]
    pub weights: BTreeMap<String, f32>,
    #[serde(default)]
    pub duration: f32,
    /// Back to the values of `render.lightmaps`, except those `weights` names.
    #[serde(default)]
    pub clear: bool,
}

/// Longest fade of `render.lightmap_weights`.
pub const MAX_WEIGHT_SECONDS: f32 = 60.0;

impl LightmapWeightsArgs {
    pub fn parse(value: &Value) -> Result<Self> {
        ensure!(
            value.is_object(),
            "render.lightmap_weights arguments must be an object"
        );
        let args: Self = serde_json::from_value(value.clone())?;
        ensure!(
            args.clear || !args.weights.is_empty(),
            "render.lightmap_weights needs weights or clear"
        );
        args.weights
            .values()
            .try_for_each(|v| validate_weight(*v))?;
        ensure!(
            args.duration.is_finite() && (0.0..=MAX_WEIGHT_SECONDS).contains(&args.duration),
            "duration must be 0..{MAX_WEIGHT_SECONDS} seconds"
        );
        Ok(args)
    }
}

pub fn weights_action_schema() -> Value {
    json!({
        "weights?": "{NAME: 0..16} of render.lightmaps.weights",
        "duration?": "seconds 0..60 to fade from the present values (default 0)",
        "clear?": "bool: the other weights go back to their value in render.lightmaps",
        "refused": "lightmap_budget: the atlases needed at the same time exceed the texel budget; nothing changes",
        "observe": "metrics.lightmap_weights"
    })
}

pub fn lightmaps_schema() -> Value {
    json!({
        "maps": "id -> {path: package-relative .hdr (linear, preferred) or .png (sRGB) baked indirect-diffuse atlas}; up to 32 maps",
        "weights": "name -> {value: 0..16 (default 1), keep: bool (default false: the atlases of its layers leave the GPU while it is 0)}; up to 256; faded by the action render.lightmap_weights",
        "budget": "32 maps; each image <= 2048x2048 and <= 32 MiB; distinct images needed at the same time <= 16777216 texels (16M, 64 MiB), not counting those only layers with a weight of 0 use; checked from the image headers when render.lightmaps or what needs them changes",
        "requires": "the world's content package declares the files (same provenance as render.environment sky images)"
    })
}

/// `discover lightmaps`: the agent workflow (details in `docs/lightmaps.zh-TW.md`).
pub fn topic() -> Value {
    json!({
        "unity": "Baked Lightmaps, Mixed lights in Baked Indirect mode: LightmapSettings.lightmaps = render.lightmaps; MeshRenderer.lightmapIndex / lightmapScaleOffset = render.lightmap {map, scale_offset}",
        "steps": [
            "bake with the engine: axiom --pack PACK lightmap-bake --job bake.json --out NEW_PACK [--cache DIR: bake only layers that changed] writes a copy of the package with the map and the render.lightmap of the targets, and turns lights off that were baked with their direct light. bake.json: {texels_per_meter: 16, samples: 64, bounces: 4, targets: [ENTITY | \"wall-*\"], exclude: [what moves], shared: [[ENTITY shown as baked, ENTITY of the same mesh]], layers: [{map: ID, environment: bool, lights: [ENTITY], direct: bool, weight: NAME}]} (1..4 layers; a lamp that is switched is a layer of its own with direct and a weight). Models without a TEXCOORD_1 get one in the copy (glTF only); one that is there must have no overlaps. Then go on at verify",
            "or bake outside the engine onto UV map 2 (Blender Cycles Diffuse, Color off: all indirect light plus the sky's direct light, not the lamps' direct light, which the engine computes; keep the rest of the scene as occluders; objects baked into one image need non-overlapping UV map 2 islands) and save .hdr (linear, preferred; Blender Image.save() applies a display transform, so verify the values) or .png (sRGB); export the mesh as glTF with both UV maps (UV map 2 = TEXCOORD_1). a verified headless Blender bake script and its light-unit calibration are in docs/lightmaps.zh-TW.md",
            "put the atlas in the content package (manifest.json + world.json with a title) and declare it in world.json before editing: resources.render.lightmaps.maps.ID.path (package-relative); initialize a new database from it with a command that opens the world, e.g. axiom --db NEW --pack DIR query (discover does not open the database). A path written by apply / acl that no package declared is refused (unverified_env_path). Then edit and play without --pack: play --pack re-imports the package and replaces the edited world",
            "the world must author lighting (a directional light, or render.environment ambient / fog / sky), else the legacy look ignores lightmaps",
            "light that changes (lamps, time of day): bake every light group into its own atlas, declare weights, e.g. weights: {\"lamp\": {\"value\": 0, \"keep\": true}}, add the atlases as layers: render.lightmap/layers [{\"map\":\"room_lamp\",\"weight\":\"lamp\"}], and switch with the action render.lightmap_weights {\"weights\":{\"lamp\":1},\"duration\":0.5}. ambient: \"day\" keeps that share of the ambient light, to fade between unbaked and baked light",
            "add ENTITY render.lightmap (default: the alphabetically first map, scale_offset [1,1,0,0], intensity 1) on a render.static_mesh (glTF with TEXCOORD_1) or render.geometry (procedural, e.g. create empty id=X + add X render.geometry; UV1 = its surface unwrap). With no map declared, add reports no_default and naming one reports unknown_lightmap: declare it in the package first",
            "objects sharing one atlas: if their UV map 2 was already laid out in atlas space at bake time keep scale_offset [1,1,0,0]; if each object was baked 0..1 and composited into a rect afterwards, scale_offset = [scale_u, scale_v, offset_u, offset_v] of that rect, glTF UV (v down, origin top-left). From Unity lightmapScaleOffset (v up): keep scale and offset_u, offset_v = 1 - scale_v - unity_offset_v",
            "verify: play --smoke-frames N --screenshot PNG prints the observation (lightmaps.bound_entities / unused); a live host (play --port P) answers --connect 127.0.0.1:P observe. The strict screenshot refuses the frame (render_lightmap_not_ready, no PNG) when a declared atlas is unreadable (not one that only layers with a weight of 0 name, unless it is also a sky or the image of a probe), or when an atlas an entity samples is over budget; entities that skip sampling (unused reasons, e.g. missing_uv1) still render with ambient"
        ],
        "semantics": "the atlas replaces the ambient / IBL diffuse light of the built-in lit shader; direct, local, specular and emissive light stay dynamic; intensity 0 = no indirect light (remove the component to get the ambient back)",
        "observe": "metrics.lightmaps {atlases, texels, gpu_bytes, budget_texels, bound_entities, unused: {reason: {entities, example, map, error?}}}",
        "unused": {
            "pending": "atlas still decoding",
            "failed": "atlas unreadable or corrupt (error has the decoder message); that layer is missing, and the entity falls back to ambient when none of its layers is there",
            "over_budget": "atlas replaced on disk beyond the budget",
            "custom_material": "render.material surface shaders do not sample lightmaps",
            "legacy_look": "the world does not author lighting",
            "unlit": "KHR_materials_unlit primitive",
            "toon": "render.toon primitive",
            "missing_uv1": "glTF primitive without TEXCOORD_1"
        },
        "budget": "32 maps; each side <= 2048; distinct atlases needed at the same time <= 16M texels (layers with a weight of 0 and without keep need none); checked at commit and by render.lightmap_weights (lightmap_budget)",
        "errors": {
            "unknown_lightmap": "render.lightmap/map or layers/N/map names no map",
            "unknown_lightmap_weight": "a weight or ambient names no weight of render.lightmaps",
            "lightmap_owner": "render.lightmap on an entity without render.static_mesh / render.geometry",
            "lightmap_budget": "atlas too large, total over budget, or its header unreadable",
            "unverified_env_path": "atlas path not declared by a content package",
            "render_lightmap_not_ready": "headless capture with an atlas that failed / is over budget; no PNG written"
        },
        "hot_reload": "play --watch or reload_assets: a changed atlas re-uploads and OnChange reflection probes re-bake; a deleted or corrupt atlas falls back and reports failed. Repairs are picked up automatically only with --watch; otherwise send reload_assets again",
        "docs": "docs/lightmaps.zh-TW.md"
    })
}

pub fn lightmap_schema() -> Value {
    json!({
        "map": "lightmap ID in render.lightmaps",
        "scale_offset": "[scale_u, scale_v, offset_u, offset_v], default [1,1,0,0]: atlas uv = TEXCOORD_1 * scale + offset (glTF UV, v down; from Unity lightmapScaleOffset: offset_v = 1 - scale_v - unity_offset_v)",
        "intensity": "0..16, default 1",
        "weight": "optional text: name of a render.lightmaps weight that scales this atlas; none = 1",
        "layers": "[{map, scale_offset, intensity, weight}]: up to 3 more atlases whose light is added",
        "ambient": "optional text: name of a render.lightmaps weight, the share of ambient / IBL diffuse light that stays; none = 0",
        "requires": "an imported (render.static_mesh) or procedural (render.geometry) mesh with TEXCOORD_1, in a world that authors lighting. Replaces the ambient / IBL diffuse light of the built-in shader (Baked Indirect); direct, local and specular light stay dynamic. Workflow: discover lightmaps"
    })
}

/// The stored JSON must have the object shape the path collectors read: serde's derived
/// structs also accept arrays (`{"room": ["x.hdr"]}`), which `collect_world_env_paths_with_ptrs`
/// and the package resolver would not see. A `render.lightmap` must name a map of
/// `render.lightmaps` (prefab overrides may omit `map`), as must each of its layers; weights must
/// be listed too.
pub fn validate_world(world: &crate::World) -> Result<()> {
    let shape = |path: String, message: &str| {
        Err(crate::Diagnostic::error("invalid_lightmap", path, message))
    };
    let (mut maps, mut weights) = (None, None);
    if let Some(value) = world.resources.get(LIGHTMAPS) {
        let root = format!("/resources/{LIGHTMAPS}");
        let Some(object) = value.as_object() else {
            return shape(root, "render.lightmaps must be an object {maps}");
        };
        match object.get("maps") {
            None => {}
            Some(Value::Object(m)) => {
                for (id, map) in m {
                    // `Value::get` with a key is `None` for anything but an object.
                    if !map.get("path").is_some_and(Value::is_string) {
                        return shape(
                            format!("{root}/maps/{}", crate::local::escape(id)),
                            "a lightmap must be an object {path}",
                        );
                    }
                }
                maps = Some(m);
            }
            Some(_) => return shape(format!("{root}/maps"), "maps must be an object"),
        }
        match object.get("weights") {
            None => {}
            Some(Value::Object(w)) => {
                if let Some((name, _)) = w.iter().find(|(_, weight)| !weight.is_object()) {
                    return shape(
                        format!("{root}/weights/{}", crate::local::escape(name)),
                        "a lightmap weight must be an object {value, keep}",
                    );
                }
                weights = Some(w);
            }
            Some(_) => return shape(format!("{root}/weights"), "weights must be an object"),
        }
    }
    let owners = world
        .entities
        .iter()
        .map(|e| (format!("@{}", crate::local::escape(&e.id)), &e.components))
        .chain(
            world
                .prefabs
                .iter()
                .map(|(id, p)| (crate::local::escape(id), &p.components)),
        );
    for (owner, components) in owners {
        let Some(value) = components.get(LIGHTMAP) else {
            continue;
        };
        let kind = if owner.starts_with('@') {
            "entities"
        } else {
            "prefabs"
        };
        let at = format!("/{kind}/{owner}/components/{LIGHTMAP}");
        let Some(object) = value.as_object() else {
            return shape(
                at,
                "render.lightmap must be an object {map, scale_offset, intensity}",
            );
        };
        let known = |layer: &serde_json::Map<String, Value>, at: &str| {
            match layer.get("map") {
                None => {}
                Some(Value::String(map)) if maps.is_some_and(|m| m.contains_key(map)) => {}
                Some(Value::String(map)) => {
                    return Err(crate::Diagnostic::error(
                        "unknown_lightmap",
                        format!("{at}/map"),
                        format!("{map} is not a map of {LIGHTMAPS}"),
                    ))
                }
                Some(_) => return shape(format!("{at}/map"), "map must be a lightmap ID"),
            }
            for field in ["weight", "ambient"] {
                match layer.get(field) {
                    None | Some(Value::Null) => {}
                    Some(Value::String(w)) if weights.is_some_and(|l| l.contains_key(w)) => {}
                    Some(Value::String(w)) => {
                        return Err(crate::Diagnostic::error(
                            "unknown_lightmap_weight",
                            format!("{at}/{field}"),
                            format!("{w} is not a weight of {LIGHTMAPS}"),
                        ))
                    }
                    Some(_) => {
                        return shape(format!("{at}/{field}"), "must be the name of a weight")
                    }
                }
            }
            Ok(())
        };
        known(object, &at)?;
        match object.get("layers") {
            None => {}
            Some(Value::Array(layers)) => {
                for (i, layer) in layers.iter().enumerate() {
                    let at = format!("{at}/layers/{i}");
                    let Some(layer) = layer.as_object() else {
                        return shape(
                            at,
                            "a layer must be an object {map, scale_offset, intensity, weight}",
                        );
                    };
                    known(layer, &at)?;
                }
            }
            Some(_) => return shape(format!("{at}/layers"), "layers must be an array"),
        }
    }
    Ok(())
}

/// Entities whose `render.lightmap` (with their prefab's components) has no static or procedural
/// mesh to light.
fn unlit_owners(world: &crate::World) -> impl Iterator<Item = &crate::Entity> {
    world.entities.iter().filter(|e| {
        let prefab = e.prefab.as_ref().and_then(|id| world.prefabs.get(id));
        let has = |k: &str| {
            e.components.contains_key(k) || prefab.is_some_and(|p| p.components.contains_key(k))
        };
        has(LIGHTMAP) && !LIGHTMAP_MESHES.into_iter().any(has)
    })
}

/// New writes: a `render.lightmap` entity must be drawn by a static or procedural mesh. Only
/// entities that were not already in violation in the previous revision are refused.
pub fn validate_written_owners(next: &crate::World, previous: Option<&crate::World>) -> Result<()> {
    let old: std::collections::BTreeSet<&str> = previous
        .map(|p| unlit_owners(p).map(|e| e.id.as_str()).collect())
        .unwrap_or_default();
    if let Some(e) = unlit_owners(next).find(|e| !old.contains(e.id.as_str())) {
        return Err(crate::Diagnostic::error(
            "lightmap_owner",
            format!(
                "/entities/@{}/components/{LIGHTMAP}",
                crate::local::escape(&e.id)
            ),
            "render.lightmap needs render.static_mesh or render.geometry on the same entity; skinned and cube meshes have no baked lightmap",
        ));
    }
    Ok(())
}

/// What needs each atlas, by path: whether the world has to hold it for given weights.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AtlasUses(BTreeMap<String, AtlasUse>);

#[derive(Clone, Debug, Default, PartialEq)]
struct AtlasUse {
    /// Some layer names it.
    used: bool,
    /// A layer without a weight names it.
    always: bool,
    weights: BTreeSet<String>,
}

impl AtlasUses {
    /// `lightmaps` is the resource, `components` the `render.lightmap` of the entities with that
    /// of their prefab merged in.
    pub fn new<'a>(
        lightmaps: Option<&Value>,
        components: impl IntoIterator<Item = Cow<'a, Value>>,
    ) -> Self {
        let Some(maps) = lightmaps
            .and_then(|v| v.get("maps"))
            .and_then(Value::as_object)
        else {
            return Self::default();
        };
        let path = |map: &str| maps.get(map)?.get("path")?.as_str();
        let mut uses: BTreeMap<String, AtlasUse> = maps
            .keys()
            .filter_map(|map| Some((path(map)?.to_owned(), AtlasUse::default())))
            .collect();
        for component in components {
            let more = component.get("layers").and_then(Value::as_array);
            for layer in std::iter::once(component.as_ref()).chain(more.into_iter().flatten()) {
                let atlas = layer.get("map").and_then(Value::as_str).and_then(path);
                let Some(atlas) = atlas.and_then(|p| uses.get_mut(p)) else {
                    continue;
                };
                atlas.used = true;
                match layer.get("weight").and_then(Value::as_str) {
                    None => atlas.always = true,
                    Some(w) if atlas.weights.contains(w) => {}
                    Some(w) => {
                        atlas.weights.insert(w.to_owned());
                    }
                }
            }
        }
        Self(uses)
    }

    fn of(world: &crate::World) -> Self {
        let of_entities = world.entities.iter().filter_map(|e| {
            let prefab = e.prefab.as_ref().and_then(|id| world.prefabs.get(id));
            let base = prefab.and_then(|p| p.components.get(LIGHTMAP));
            match (base, e.components.get(LIGHTMAP)) {
                (Some(base), Some(over)) => {
                    let mut merged = base.clone();
                    crate::merge_json(&mut merged, over);
                    Some(Cow::Owned(merged))
                }
                (one, other) => one.or(other).map(Cow::Borrowed),
            }
        });
        Self::new(world.resources.get(LIGHTMAPS), of_entities)
    }

    /// The atlases that layers with a weight name for which `on` holds.
    pub fn weighted(&self, on: impl Fn(&str) -> bool) -> BTreeSet<&str> {
        self.0
            .iter()
            .filter(|(_, u)| u.weights.iter().any(|w| on(w)))
            .map(|(path, _)| path.as_str())
            .collect()
    }

    /// The atlases to hold when `on` says which weights are not 0 (or keep theirs). One that
    /// nothing names counts: something may name it next.
    pub fn needed(&self, on: impl Fn(&str) -> bool) -> BTreeSet<&str> {
        self.0
            .iter()
            .filter(|(_, u)| !u.used || u.always || u.weights.iter().any(|w| on(w)))
            .map(|(path, _)| path.as_str())
            .collect()
    }
}

/// The atlases `world` needs before the game changes a weight.
fn needed_at_start(world: &crate::World) -> BTreeSet<String> {
    let weights = world
        .resources
        .get(LIGHTMAPS)
        .and_then(|v| v.get("weights"));
    let on = |name: &str| {
        let weight = weights.and_then(|w| w.get(name));
        weight.is_some_and(|w| {
            w.get("value").and_then(Value::as_f64).map(|v| v as f32) != Some(0.0)
                || w.get("keep").and_then(Value::as_bool) == Some(true)
        })
    };
    let uses = AtlasUses::of(world);
    uses.needed(on).into_iter().map(str::to_owned).collect()
}

/// Texels of an atlas by its header, read from the file; none for one that has none or is too
/// large: it takes no memory, and the renderer reports it.
pub fn atlas_texels(path: &str) -> Option<u64> {
    let (w, h) = atlas_size(path).ok()?;
    (w <= MAX_LIGHTMAP_SIDE && h <= MAX_LIGHTMAP_SIDE).then_some(u64::from(w) * u64::from(h))
}

/// Refuses weights that need atlases with `total` texels at the same time.
pub fn validate_needed_together(total: u64) -> Result<()> {
    if total > MAX_LIGHTMAP_TEXELS {
        return Err(crate::Diagnostic::error(
            "lightmap_budget",
            "/command/args/weights",
            format!(
                "these weights need {total} texels of lightmaps at the same time; at most {MAX_LIGHTMAP_TEXELS} (16M) fit (bring others to 0 first)"
            ),
        ));
    }
    Ok(())
}

/// Atlas sizes of one world, in map order: texels of every readable distinct image, the
/// unreadable or per-side oversized paths with their errors, and where the total first passed
/// [`MAX_LIGHTMAP_TEXELS`].
struct AtlasBudget<'a> {
    /// Of the atlases needed at the start. u128: the headers may each claim u32::MAX x u32::MAX.
    total: u128,
    bad: Vec<(&'a str, anyhow::Error)>,
    over: Option<anyhow::Error>,
}

impl AtlasBudget<'_> {
    fn excess(&self) -> u128 {
        self.total.saturating_sub(u128::from(MAX_LIGHTMAP_TEXELS))
    }
}

fn atlas_budget<'a>(world: &'a crate::World, needed: &BTreeSet<String>) -> AtlasBudget<'a> {
    let mut budget = AtlasBudget {
        total: 0,
        bad: vec![],
        over: None,
    };
    let Some(maps) = world
        .resources
        .get(LIGHTMAPS)
        .and_then(|v| v.get("maps"))
        .and_then(Value::as_object)
    else {
        return budget;
    };
    let mut seen = BTreeSet::new();
    for (id, map) in maps {
        let Some(path) = map.get("path").and_then(Value::as_str) else {
            continue;
        };
        if !seen.insert(path) {
            continue;
        }
        let error = |message: String| {
            crate::Diagnostic::error(
                "lightmap_budget",
                format!(
                    "/resources/{LIGHTMAPS}/maps/{}/path",
                    crate::local::escape(id)
                ),
                message,
            )
        };
        match atlas_size(path) {
            Err(e) => budget.bad.push((
                path,
                error(format!("cannot read the size of lightmap '{id}': {e:#}")),
            )),
            Ok((w, h)) => {
                if needed.contains(path) {
                    budget.total += u128::from(w) * u128::from(h);
                }
                if w > MAX_LIGHTMAP_SIDE || h > MAX_LIGHTMAP_SIDE {
                    budget.bad.push((
                        path,
                        error(format!(
                            "lightmap '{id}' is {w}x{h}; each side must be at most {MAX_LIGHTMAP_SIDE}"
                        )),
                    ));
                }
                if budget.over.is_none() && budget.excess() > 0 {
                    budget.over = Some(error(format!(
                        "lightmaps reach {} texels at '{id}'; the distinct atlases needed at the same time must stay within {MAX_LIGHTMAP_TEXELS} (16M)",
                        budget.total
                    )));
                }
            }
        }
    }
    budget
}

/// Atlas size budget of a write that changes `render.lightmaps` or which of its atlases are
/// needed at the start: each image at most [`MAX_LIGHTMAP_SIDE`] per side, the distinct images
/// needed together at most [`MAX_LIGHTMAP_TEXELS`]. Reads at most [`MAX_LIGHTMAPS`] image headers
/// through the verified opener, only on such writes (runs after the provenance rule).
/// A previous revision already over budget may still commit a write that adds no unreadable or
/// oversized image and does not grow the texels beyond the cap; a refusal names what the write
/// introduced.
pub fn validate_written_budget(next: &crate::World, previous: Option<&crate::World>) -> Result<()> {
    let Some(value) = next.resources.get(LIGHTMAPS) else {
        return Ok(());
    };
    let needed = needed_at_start(next);
    let old_needed = previous.map(needed_at_start).unwrap_or_default();
    if previous.is_some_and(|p| p.resources.get(LIGHTMAPS) == Some(value))
        && needed.is_subset(&old_needed)
    {
        return Ok(());
    }
    let mut budget = atlas_budget(next, &needed);
    if budget.bad.is_empty() && budget.over.is_none() {
        return Ok(());
    }
    if let Some(old) = previous.map(|p| atlas_budget(p, &old_needed)) {
        if !old.bad.is_empty() || old.over.is_some() {
            if let Some(i) = budget
                .bad
                .iter()
                .position(|(p, _)| !old.bad.iter().any(|(q, _)| q == p))
            {
                return Err(budget.bad.swap_remove(i).1);
            }
            return match budget.over {
                Some(over) if budget.excess() > old.excess() => Err(over),
                _ => Ok(()),
            };
        }
    }
    match budget.bad.into_iter().next() {
        Some((_, first)) => Err(first),
        None => Err(budget.over.expect("checked above")),
    }
}

/// Size of an atlas read fresh through the verified opener (no cache: a path-keyed size could be
/// stale after a rebake, and the opener is the only provenance-checked read).
fn atlas_size(path: &str) -> Result<(u32, u32)> {
    let path = std::path::Path::new(path);
    let (file, _) = crate::light::open_verified_env_file(path)?;
    let png = path
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("png"));
    let mut head = Vec::new();
    std::io::Read::read_to_end(&mut std::io::Read::take(file, HEADER_BYTES), &mut head)?;
    // The runtime picks the decoder by extension, not by signature.
    ensure!(
        head.starts_with(b"\x89PNG") == png,
        "file content does not match its .{} extension",
        if png { "png" } else { "hdr" }
    );
    header_size(&head)
}

/// Bytes read for the size: the PNG IHDR, or a Radiance header with its resolution line.
/// `header_size` gives width and height from them.
const HEADER_BYTES: u64 = 64 * 1024;

fn header_size(head: &[u8]) -> Result<(u32, u32)> {
    if let Some(ihdr) = head.strip_prefix(b"\x89PNG\r\n\x1a\n") {
        let be = |b: &[u8]| u32::from_be_bytes([b[0], b[1], b[2], b[3]]);
        ensure!(
            // Length, type, 13 data bytes and the CRC: the chunk the decoder reads.
            ihdr.len() >= 25 && be(&ihdr[0..4]) == 13 && &ihdr[4..8] == b"IHDR",
            "PNG has no IHDR chunk"
        );
        let (w, h) = (be(&ihdr[8..12]), be(&ihdr[12..16]));
        ensure!(w > 0 && h > 0, "PNG is {w}x{h}");
        return Ok((w, h));
    }
    // The signatures the runtime Radiance decoder accepts.
    ensure!(
        head.starts_with(b"#?RADIANCE") || head.starts_with(b"#?RGBE"),
        "not a Radiance .hdr (#?RADIANCE or #?RGBE) or PNG image"
    );
    // Lines as the runtime decoder reads them: LF-separated, a trailing CR ignored; the header
    // ends at the first empty line and the resolution line follows.
    let mut lines = head
        .split(|&b| b == b'\n')
        .map(|l| l.strip_suffix(b"\r").unwrap_or(l));
    let mut format_ok = false;
    let mut ended = false;
    for line in lines.by_ref() {
        if line.is_empty() {
            ended = true;
            break;
        }
        if let Some(format) = line.strip_prefix(b"FORMAT=") {
            format_ok = format.trim_ascii() == b"32-bit_rle_rgbe";
        }
    }
    ensure!(
        ended,
        "Radiance header has no end within {} KiB",
        HEADER_BYTES / 1024
    );
    ensure!(
        format_ok,
        "unsupported Radiance format (need 32-bit_rle_rgbe)"
    );
    let line = lines
        .next()
        .and_then(|l| std::str::from_utf8(l).ok())
        .unwrap_or_default();
    // A line cut off by the bounded read could hide digits of the size.
    ensure!(
        lines.next().is_some(),
        "Radiance resolution line is not terminated within {} KiB",
        HEADER_BYTES / 1024
    );
    let tokens: Vec<&str> = line.split_whitespace().collect();
    let parse = |s: &str| s.parse::<u32>().ok();
    // `-Y H +X W` (and the other orientations); X-major lines put the width first.
    let y = |t: &str| t == "-Y" || t == "+Y";
    let x = |t: &str| t == "-X" || t == "+X";
    match tokens.as_slice() {
        [a, h, b, w] if y(a) && x(b) => parse(w).zip(parse(h)),
        [a, w, b, h] if x(a) && y(b) => parse(w).zip(parse(h)),
        _ => None,
    }
    .filter(|&(w, h)| w > 0 && h > 0)
    .ok_or_else(|| anyhow::anyhow!("invalid Radiance resolution line '{line}'"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_and_limits_validate() {
        let lm: RenderLightmap = serde_json::from_value(json!({"map": "room"})).unwrap();
        assert_eq!(lm.scale_offset, [1.0, 1.0, 0.0, 0.0]);
        assert_eq!(lm.intensity, 1.0);
        lm.validate().unwrap();
        for bad in [
            json!({"map": ""}),
            json!({"map": "a", "intensity": 17.0}),
            json!({"map": "a", "intensity": -0.1}),
            json!({"map": "a", "scale_offset": [0.0, 1.0, 0.0, 0.0]}),
            json!({"map": "a", "scale_offset": [1.0, 1.0, 2000.0, 0.0]}),
        ] {
            let lm: RenderLightmap = serde_json::from_value(bad.clone()).unwrap();
            assert!(lm.validate().is_err(), "{bad}");
        }
        assert!(serde_json::from_value::<RenderLightmap>(json!({"map": "a", "uv": 1})).is_err());
        let layered = |n: usize, intensity: f32| -> RenderLightmap {
            let layer = json!({"map": "b", "weight": "lamp", "intensity": intensity});
            serde_json::from_value(json!({"map": "a", "layers": vec![layer; n]})).unwrap()
        };
        layered(MAX_LIGHTMAP_LAYERS - 1, 1.0).validate().unwrap();
        assert_eq!(layered(2, 1.0).all_layers().len(), 3);
        assert!(layered(MAX_LIGHTMAP_LAYERS, 1.0).validate().is_err());
        assert!(layered(1, 17.0).validate().is_err());

        let weights = |weights: Value| -> RenderLightmaps {
            serde_json::from_value(json!({ "weights": weights })).unwrap()
        };
        let lamp = weights(json!({"lamp": {}}));
        lamp.validate().unwrap();
        assert_eq!(
            lamp.weights["lamp"],
            LightmapWeight {
                value: 1.0,
                keep: false
            }
        );
        for bad in [
            json!({"": {}}),
            json!({"lamp": {"value": -0.5}}),
            json!({"lamp": {"value": 16.5}}),
        ] {
            assert!(weights(bad.clone()).validate().is_err(), "{bad}");
        }
        let many = |n: usize| {
            let names = (0..n).map(|i| (format!("w{i}"), json!({})));
            weights(Value::Object(names.collect()))
        };
        many(MAX_LIGHTMAP_WEIGHTS).validate().unwrap();
        assert!(many(MAX_LIGHTMAP_WEIGHTS + 1).validate().is_err());

        let maps = |n: usize, ext: &str| RenderLightmaps {
            maps: (0..n)
                .map(|i| {
                    (
                        format!("m{i}"),
                        LightmapImage {
                            path: format!("lm/{i}.{ext}"),
                        },
                    )
                })
                .collect(),
            weights: BTreeMap::new(),
        };
        maps(MAX_LIGHTMAPS, "hdr").validate().unwrap();
        maps(1, "png").validate().unwrap();
        assert!(maps(MAX_LIGHTMAPS + 1, "hdr").validate().is_err());
        assert!(maps(1, "exr").validate().is_err());
        let escape = RenderLightmaps {
            maps: [(
                "m".to_string(),
                LightmapImage {
                    path: "../outside.hdr".into(),
                },
            )]
            .into(),
            weights: BTreeMap::new(),
        };
        assert!(escape.validate().is_err());
    }

    /// Atlas paths join the environment-image provenance, and an entity must name a listed map.
    #[test]
    fn atlas_paths_are_provenance_checked_and_maps_must_exist() {
        let mut world = crate::World::empty("lm");
        world.resources.insert(
            LIGHTMAPS.into(),
            json!({"maps": {"room/a": {"path": "D:/nowhere/lm_unverified_e3.hdr"}}}),
        );
        let paths = crate::collect_world_env_paths_with_ptrs(&world);
        assert_eq!(
            paths,
            vec![(
                "/resources/render.lightmaps/maps/room~1a/path".to_string(),
                "D:/nowhere/lm_unverified_e3.hdr".to_string()
            )]
        );
        let err = crate::validate_written_env_paths(&world, None).unwrap_err();
        let diag = err.downcast_ref::<crate::Diagnostic>().unwrap();
        assert_eq!(diag.code, "unverified_env_path");
        assert_eq!(diag.path, "/resources/render.lightmaps/maps/room~1a/path");

        let mut entity = crate::Entity::new("floor");
        entity
            .components
            .insert(LIGHTMAP.into(), json!({"map": "room/a"}));
        world.entities.push(entity);
        validate_world(&world).unwrap();
        world.entities[0]
            .components
            .insert(LIGHTMAP.into(), json!({"map": "missing"}));
        let err = validate_world(&world).unwrap_err();
        let diag = err.downcast_ref::<crate::Diagnostic>().unwrap();
        assert_eq!(diag.code, "unknown_lightmap");
        assert_eq!(diag.path, "/entities/@floor/components/render.lightmap/map");
        world.resources.remove(LIGHTMAPS);
        assert!(validate_world(&world).is_err());

        // Array forms serde accepts for structs would hide the path from the collectors.
        let invalid = |world: &crate::World| {
            let err = validate_world(world).unwrap_err();
            let diag = err.downcast_ref::<crate::Diagnostic>().unwrap();
            assert_eq!(diag.code, "invalid_lightmap");
            diag.path.clone()
        };
        world.entities.clear();
        let hidden: RenderLightmaps =
            serde_json::from_value(json!({"maps": {"room": ["C:/x.hdr"]}})).unwrap();
        assert_eq!(hidden.maps["room"].path, "C:/x.hdr");
        for (resource, at) in [
            (
                json!({"maps": {"room": ["C:/x.hdr"]}}),
                "/resources/render.lightmaps/maps/room",
            ),
            (
                json!({"maps": [["room", {"path": "C:/x.hdr"}]]}),
                "/resources/render.lightmaps/maps",
            ),
            (
                json!([{"room": {"path": "C:/x.hdr"}}]),
                "/resources/render.lightmaps",
            ),
        ] {
            world.resources.insert(LIGHTMAPS.into(), resource);
            assert_eq!(invalid(&world), at);
        }
        world.resources.insert(
            LIGHTMAPS.into(),
            json!({"maps": {"room": {"path": "C:/x.hdr"}}}),
        );
        let mut entity = crate::Entity::new("floor");
        entity.components.insert(LIGHTMAP.into(), json!(["room"]));
        world.entities.push(entity);
        assert_eq!(
            invalid(&world),
            "/entities/@floor/components/render.lightmap"
        );
        world.entities[0]
            .components
            .insert(LIGHTMAP.into(), json!({"map": 3}));
        assert_eq!(
            invalid(&world),
            "/entities/@floor/components/render.lightmap/map"
        );
        // Layers and weights are held to the same rules.
        let mut layered = world.clone();
        layered.resources.insert(
            LIGHTMAPS.into(),
            json!({"maps": {"room": {"path": "C:/x.hdr"}}, "weights": {"lamp": {}}}),
        );
        let mut at = |lightmap: Value| {
            layered.entities[0]
                .components
                .insert(LIGHTMAP.into(), lightmap);
            validate_world(&layered).err().map(|e| {
                let d = e.downcast_ref::<crate::Diagnostic>().unwrap();
                let field = d.path.rsplit_once("render.lightmap").unwrap().1.to_owned();
                (d.code.clone(), field)
            })
        };
        let error = |code: &str, field: &str| Some((code.to_string(), field.to_string()));
        assert_eq!(
            at(
                json!({"map": "room", "weight": null, "ambient": "lamp", "layers": [{"map": "room", "weight": "lamp"}]})
            ),
            None
        );
        for (lightmap, expected) in [
            (
                json!({"map": "room", "layers": [{"map": "room"}, {"map": "no"}]}),
                error("unknown_lightmap", "/layers/1/map"),
            ),
            (
                json!({"map": "room", "layers": [{"map": "room", "weight": "no"}]}),
                error("unknown_lightmap_weight", "/layers/0/weight"),
            ),
            (
                json!({"map": "room", "weight": "no"}),
                error("unknown_lightmap_weight", "/weight"),
            ),
            (
                json!({"map": "room", "ambient": "no"}),
                error("unknown_lightmap_weight", "/ambient"),
            ),
            (
                json!({"map": "room", "layers": [["room"]]}),
                error("invalid_lightmap", "/layers/0"),
            ),
            (
                json!({"map": "room", "layers": {"map": "room"}}),
                error("invalid_lightmap", "/layers"),
            ),
        ] {
            assert_eq!(at(lightmap.clone()), expected, "{lightmap}");
        }
        layered.resources.insert(
            LIGHTMAPS.into(),
            json!({"maps": {"room": {"path": "C:/x.hdr"}}, "weights": {"lamp": [1]}}),
        );
        assert!(validate_world(&layered).is_err());
        // A prefab instance may override only some fields.
        world.entities[0]
            .components
            .insert(LIGHTMAP.into(), json!({"intensity": 2.0}));
        validate_world(&world).unwrap();
    }

    #[test]
    fn header_sizes_parse_png_and_both_radiance_orders() {
        let mut png = b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR".to_vec();
        png.extend_from_slice(&300u32.to_be_bytes());
        png.extend_from_slice(&200u32.to_be_bytes());
        // Cut off after width and height: incomplete IHDR.
        assert!(header_size(&png).is_err());
        png.extend_from_slice(&[8, 6, 0, 0, 0, 0, 0, 0, 0]);
        assert_eq!(header_size(&png).unwrap(), (300, 200));
        let hdr = |res: &str| format!("#?RADIANCE\nFORMAT=32-bit_rle_rgbe\n\n{res}\n").into_bytes();
        assert_eq!(header_size(&hdr("-Y 64 +X 128")).unwrap(), (128, 64));
        assert_eq!(header_size(&hdr("+X 128 -Y 64")).unwrap(), (128, 64));
        assert!(header_size(&hdr("-Y 64")).is_err());
        let crlf = b"#?RADIANCE\r\nFORMAT=32-bit_rle_rgbe\r\n\r\n-Y 2 +X 3\r\n";
        assert_eq!(header_size(crlf).unwrap(), (3, 2));
        assert!(header_size(b"#?RADIANCE\nno end").is_err());
        assert!(header_size(b"#?RADIANCE\nFORMAT=32-bit_rle_xyze\n\n-Y 1 +X 1\n").is_err());
        assert!(header_size(b"#?RADIANCE\n\n-Y 1 +X 1\n").is_err());
        assert!(header_size(&png[..20]).is_err());
        let mut zero = png.clone();
        zero[16..20].copy_from_slice(&0u32.to_be_bytes());
        assert!(header_size(&zero).is_err());
        assert!(header_size(&hdr("badY 64 badX 128")).is_err());
        assert!(header_size(&hdr("-Y 0 +X 128")).is_err());
        let cut = b"#?RADIANCE\nFORMAT=32-bit_rle_rgbe\n\n-Y 1 +X 2";
        assert!(header_size(cut).is_err());
        assert!(header_size(b"GIF89a").is_err());
        assert!(header_size(b"#?OTHER\nFORMAT=32-bit_rle_rgbe\n\n-Y 1 +X 1\n").is_err());
        assert_eq!(
            header_size(b"#?RGBE\nFORMAT=32-bit_rle_rgbe\n\n-Y 1 +X 1\n").unwrap(),
            (1, 1)
        );
    }

    /// `add ENTITY render.lightmap` without JSON names the first declared map; with none
    /// declared there is no default. `discover lightmaps` and the Unity row point at each other.
    #[test]
    fn default_names_the_first_declared_map_and_discovery_lists_the_workflow() {
        let registry = crate::Registry::core();
        let mut world = crate::World::empty("lm");
        assert_eq!(crate::ops::default_value(&world, &registry, LIGHTMAP), None);
        assert_eq!(
            crate::ops::default_value(&world, &registry, LIGHTMAPS),
            Some(json!({"maps": {}}))
        );
        world.resources.insert(
            LIGHTMAPS.into(),
            json!({"maps": {"zeta": {"path": "z.hdr"}, "alpha": {"path": "a.hdr"}}}),
        );
        assert_eq!(
            crate::ops::default_value(&world, &registry, LIGHTMAP),
            Some(json!({"map": "alpha", "scale_offset": [1.0, 1.0, 0.0, 0.0], "intensity": 1.0}))
        );
        // A malformed entry is never the default.
        world.resources.insert(
            LIGHTMAPS.into(),
            json!({"maps": {"alpha": null, "beta": {"path": 3}, "room": {"path": "r.hdr"}}}),
        );
        assert_eq!(
            crate::ops::default_value(&world, &registry, LIGHTMAP).unwrap()["map"],
            "room"
        );

        let topic = &registry.topics["lightmaps"];
        assert_eq!(topic["docs"], "docs/lightmaps.zh-TW.md");
        assert_eq!(topic["unused"].as_object().unwrap().len(), 8);
        let unity = registry.topics["unity_mapping"].to_string();
        assert!(unity.contains("Baked Lightmap") && unity.contains("discover lightmaps"));
    }

    /// Only static and procedural meshes may carry a lightmap (with prefab components).
    #[test]
    fn lightmap_owner_must_be_a_static_or_procedural_mesh() {
        let mut world = crate::World::empty("lm");
        let mut skinned = crate::Entity::new("hero");
        skinned
            .components
            .insert(LIGHTMAP.into(), json!({"map": "room"}));
        skinned.components.insert("render.mesh".into(), json!({}));
        world.entities.push(skinned);
        let err = validate_written_owners(&world, None).unwrap_err();
        let diag = err.downcast_ref::<crate::Diagnostic>().unwrap();
        assert_eq!(diag.code, "lightmap_owner");
        assert_eq!(diag.path, "/entities/@hero/components/render.lightmap");
        world.entities[0]
            .components
            .insert("render.static_mesh".into(), json!({}));
        validate_written_owners(&world, None).unwrap();
        let mut prefab = crate::Prefab::default();
        prefab
            .components
            .insert("render.geometry".into(), json!({}));
        world.prefabs.insert("ball".into(), prefab);
        let mut instance = crate::Entity::new("b1");
        instance.prefab = Some("ball".into());
        instance
            .components
            .insert(LIGHTMAP.into(), json!({"map": "room"}));
        world.entities = vec![instance];
        validate_written_owners(&world, None).unwrap();
        world.prefabs.clear();
        assert!(validate_written_owners(&world, None).is_err());
        // A stored violation does not hide a new one, and may stay while others are edited.
        let previous = world.clone();
        validate_written_owners(&world, Some(&previous)).unwrap();
        let mut cube = crate::Entity::new("cube2");
        cube.components
            .insert(LIGHTMAP.into(), json!({"map": "room"}));
        world.entities.push(cube);
        let err = validate_written_owners(&world, Some(&previous)).unwrap_err();
        let diag = err.downcast_ref::<crate::Diagnostic>().unwrap();
        assert_eq!(diag.path, "/entities/@cube2/components/render.lightmap");
    }

    /// The budget reads verified headers, counts a shared image once and skips unchanged writes.
    #[test]
    fn atlas_budget_is_enforced_on_writes_that_change_the_maps() {
        let root = std::env::temp_dir().join(format!("axiom_lm_budget_{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let root = root.canonicalize().unwrap();
        let png = |name: &str, w: u32, h: u32| {
            let mut b = b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR".to_vec();
            b.extend_from_slice(&w.to_be_bytes());
            b.extend_from_slice(&h.to_be_bytes());
            b.extend_from_slice(&[8, 6, 0, 0, 0, 0, 0, 0, 0]);
            let p = root.join(name);
            std::fs::write(&p, b).unwrap();
            let p = p.canonicalize().unwrap().to_string_lossy().into_owned();
            crate::record_verified_env_path(p.clone(), root.clone());
            p
        };
        // Half of the budget goes to these two.
        let base = [png("0.png", 2048, 2048), png("1.png", 2048, 2048)];
        let (a, b, small, wide) = (
            png("a.png", 2048, 2048),
            png("b.png", 2048, 2048),
            png("small.png", 1, 1),
            png("wide.png", 4096, 16),
        );
        let world = |mut maps: Value| {
            maps["0"] = json!({"path": base[0]});
            maps["1"] = json!({"path": base[1]});
            let mut w = crate::World::empty("lm");
            w.resources
                .insert(LIGHTMAPS.into(), json!({ "maps": maps }));
            w
        };
        let budget_error = |w: &crate::World| {
            let err = validate_written_budget(w, None).unwrap_err();
            let diag = err.downcast_ref::<crate::Diagnostic>().unwrap().clone();
            assert_eq!(diag.code, "lightmap_budget");
            diag
        };
        let full = world(json!({"a": {"path": a}, "b": {"path": b}, "again": {"path": a}}));
        validate_written_budget(&full, None).unwrap();
        let over = world(json!({"a": {"path": a}, "b": {"path": b}, "c": {"path": small}}));
        let diag = budget_error(&over);
        assert_eq!(diag.path, "/resources/render.lightmaps/maps/c/path");
        assert!(diag.message.contains("16777217"), "{}", diag.message);
        let diag = budget_error(&world(json!({"w/1": {"path": wide}})));
        assert_eq!(diag.path, "/resources/render.lightmaps/maps/w~11/path");
        assert!(diag.message.contains("4096x16"), "{}", diag.message);
        // A write that leaves the maps alone is not re-checked.
        validate_written_budget(&over, Some(&over)).unwrap();
        assert!(validate_written_budget(&over, Some(&full)).is_err());
        // An atlas that only layers with a weight of 0 name does not count.
        let layered = |weight: Value, lightmaps: &[Value]| {
            let mut w = over.clone();
            w.resources.get_mut(LIGHTMAPS).unwrap()["weights"] = json!({ "lamp": weight });
            for (i, lightmap) in lightmaps.iter().enumerate() {
                let mut entity = crate::Entity::new(format!("e{i}"));
                entity.components.insert(LIGHTMAP.into(), lightmap.clone());
                w.entities.push(entity);
            }
            w
        };
        let lamp = json!({"map": "a", "layers": [{"map": "c", "weight": "lamp"}]});
        let off = layered(json!({"value": 0}), std::slice::from_ref(&lamp));
        validate_written_budget(&off, None).unwrap();
        // Nor one with a weight that is 0 for the runtime.
        let tiny = layered(json!({"value": 1e-50}), std::slice::from_ref(&lamp));
        validate_written_budget(&tiny, None).unwrap();
        for weight in [json!({}), json!({"value": 0, "keep": true})] {
            budget_error(&layered(weight, std::slice::from_ref(&lamp)));
        }
        budget_error(&layered(
            json!({"value": 0}),
            &[lamp.clone(), json!({"map": "c"})],
        ));
        // An edit of an entity alone can need it too, as can one that merges with its prefab.
        let mut edited = off.clone();
        edited.entities[0]
            .components
            .insert(LIGHTMAP.into(), json!({"map": "c"}));
        assert!(validate_written_budget(&edited, Some(&off)).is_err());
        let mut prefab = crate::Prefab::default();
        prefab
            .components
            .insert(LIGHTMAP.into(), json!({"map": "c", "weight": "lamp"}));
        let mut instance = off.clone();
        instance.prefabs.insert("lit".into(), prefab);
        instance.entities[0].prefab = Some("lit".into());
        instance.entities[0].components.clear();
        validate_written_budget(&instance, Some(&off)).unwrap();
        instance.entities[0]
            .components
            .insert(LIGHTMAP.into(), json!({"weight": null}));
        assert!(validate_written_budget(&instance, Some(&off)).is_err());
        // From a revision already over budget, a partial repair commits; growing it does not.
        let stored = world(
            json!({"a": {"path": a}, "b": {"path": b}, "c": {"path": small}, "w": {"path": wide}}),
        );
        let repaired = world(json!({"a": {"path": a}, "b": {"path": b}, "w": {"path": wide}}));
        validate_written_budget(&repaired, Some(&stored)).unwrap();
        let grown = world(
            json!({"a": {"path": a}, "b": {"path": b}, "c": {"path": small}, "d": {"path": png("d.png", 2, 2)}, "w": {"path": wide}}),
        );
        assert!(validate_written_budget(&grown, Some(&stored)).is_err());
        let new_bad = world(json!({"a": {"path": a}, "w2": {"path": png("w2.png", 1, 4096)}}));
        let err = validate_written_budget(&new_bad, Some(&stored)).unwrap_err();
        // The refusal names the image the write introduced, not the stored one.
        let diag = err.downcast_ref::<crate::Diagnostic>().unwrap();
        assert_eq!(diag.path, "/resources/render.lightmaps/maps/w2/path");
        // Replacing an oversized image shrinks the total that counts it: the repair commits.
        let big = png("big.png", 4096, 2048);
        let stored = world(json!({"a": {"path": a}, "b": {"path": b}, "big": {"path": big}}));
        let fixed = world(
            json!({"a": {"path": a}, "b": {"path": b}, "big": {"path": png("mid.png", 1024, 1024)}}),
        );
        validate_written_budget(&fixed, Some(&stored)).unwrap();
        // Unreadable images replaced by a readable one under the cap: the total may grow.
        let broken = (png("x1.png", 1, 1), png("x2.png", 1, 1));
        std::fs::write(&broken.0, b"broken").unwrap();
        std::fs::write(&broken.1, b"broken").unwrap();
        let stored = world(json!({"x1": {"path": broken.0}, "x2": {"path": broken.1}}));
        let fixed =
            world(json!({"x1": {"path": png("ok.png", 1024, 1024)}, "x2": {"path": broken.1}}));
        validate_written_budget(&fixed, Some(&stored)).unwrap();
        // A PNG saved as .hdr would reach the Radiance decoder.
        let fake = png("fake.hdr", 2, 2);
        let diag = budget_error(&world(json!({"f": {"path": fake}})));
        assert!(diag.message.contains(".hdr extension"), "{}", diag.message);
        // Headers are read fresh: a rebake under the same name is seen by the next write.
        std::fs::write(&small, b"not an image").unwrap();
        assert!(validate_written_budget(&world(json!({"s": {"path": small}})), None).is_err());
        // Absurd headers do not overflow the total.
        let huge = (
            png("h1.png", u32::MAX, u32::MAX),
            png("h2.png", u32::MAX, u32::MAX),
        );
        let diag = budget_error(&world(
            json!({"h1": {"path": huge.0}, "h2": {"path": huge.1}}),
        ));
        assert!(
            diag.message.contains("4294967295x4294967295"),
            "{}",
            diag.message
        );
        let _ = std::fs::remove_dir_all(&root);
    }
}
