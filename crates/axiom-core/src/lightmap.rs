//! Baked lightmaps (Phase E3): `render.lightmaps` lists the atlases of a world, and
//! `render.lightmap` places one entity's TEXCOORD_1 inside an atlas — Unity's
//! `LightmapSettings.lightmaps` plus `MeshRenderer.lightmapIndex` / `lightmapScaleOffset`.
//! The sample replaces the ambient / IBL diffuse term (Baked Indirect); direct, local and
//! specular lighting stay dynamic. Atlas paths share the environment-image provenance
//! (`collect_world_env_paths_with_ptrs`).
use anyhow::{ensure, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;

pub const LIGHTMAPS: &str = "render.lightmaps";
pub const LIGHTMAP: &str = "render.lightmap";
/// Atlases a world may list.
pub const MAX_LIGHTMAPS: usize = 8;
/// Longest side of one atlas.
pub const MAX_LIGHTMAP_SIDE: u32 = 2048;
/// Texels of all distinct atlas images of a world (64 MiB as `Rgba16Float`).
pub const MAX_LIGHTMAP_TEXELS: u64 = 8 * 1024 * 1024;
/// Components whose meshes sample a baked atlas; skinned and cube meshes do not.
pub const LIGHTMAP_MESHES: [&str; 2] = ["render.static_mesh", "render.geometry"];

/// One baked atlas: a package-relative `.hdr` (linear) or `.png` (sRGB) image, resolved to a
/// verified canonical path when the package loads.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct LightmapImage {
    pub path: String,
}

/// `render.lightmaps`: atlas ID -> image.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct RenderLightmaps {
    #[serde(default)]
    pub maps: BTreeMap<String, LightmapImage>,
}

impl RenderLightmaps {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            self.maps.len() <= MAX_LIGHTMAPS,
            "render.lightmaps lists at most {MAX_LIGHTMAPS} maps (got {})",
            self.maps.len()
        );
        for (id, image) in &self.maps {
            ensure!(
                !id.is_empty() && id.len() <= 64 && !id.chars().any(char::is_control),
                "lightmap ID must be 1..64 bytes without control characters"
            );
            crate::light::validate_env_image_path(&image.path, "lightmap")?;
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

/// `render.lightmap`: the atlas and the rectangle of it this entity's TEXCOORD_1 maps to.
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
}

impl RenderLightmap {
    pub fn validate(&self) -> Result<()> {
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

pub fn lightmaps_schema() -> Value {
    json!({
        "maps": "id -> {path: package-relative .hdr (linear, preferred) or .png (sRGB) baked indirect-diffuse atlas}; up to 8 maps",
        "budget": "8 maps; each image <= 2048x2048 and <= 32 MiB; distinct images together <= 8388608 texels (8M, 64 MiB as Rgba16Float); checked from the image headers when render.lightmaps changes",
        "requires": "the world's content package declares the files (same provenance as render.environment sky images)"
    })
}

/// `discover lightmaps`: the agent workflow (details in `docs/lightmaps.zh-TW.md`).
pub fn topic() -> Value {
    json!({
        "unity": "Baked Lightmaps, Mixed lights in Baked Indirect mode: LightmapSettings.lightmaps = render.lightmaps; MeshRenderer.lightmapIndex / lightmapScaleOffset = render.lightmap {map, scale_offset}",
        "steps": [
            "bake outside the engine onto UV map 2 (Blender Cycles Diffuse, Color off: all indirect light plus the sky's direct light, not the lamps' direct light, which the engine computes; keep the rest of the scene as occluders; objects baked into one image need non-overlapping UV map 2 islands) and save .hdr (linear, preferred; Blender Image.save() applies a display transform, so verify the values) or .png (sRGB); export the mesh as glTF with both UV maps (UV map 2 = TEXCOORD_1). a verified headless Blender bake script and its light-unit calibration are in docs/lightmaps.zh-TW.md",
            "put the atlas in the content package (manifest.json + world.json with a title) and declare it in world.json before editing: resources.render.lightmaps.maps.ID.path (package-relative); initialize a new database from it with a command that opens the world, e.g. axiom --db NEW --pack DIR query (discover does not open the database). A path written by apply / acl that no package declared is refused (unverified_env_path). Then edit and play without --pack: play --pack re-imports the package and replaces the edited world",
            "the world must author lighting (a directional light, or render.environment ambient / fog / sky), else the legacy look ignores lightmaps",
            "add ENTITY render.lightmap (default: the alphabetically first map, scale_offset [1,1,0,0], intensity 1) on a render.static_mesh (glTF with TEXCOORD_1) or render.geometry (procedural, e.g. create empty id=X + add X render.geometry; UV1 = its surface unwrap). With no map declared, add reports no_default and naming one reports unknown_lightmap: declare it in the package first",
            "objects sharing one atlas: if their UV map 2 was already laid out in atlas space at bake time keep scale_offset [1,1,0,0]; if each object was baked 0..1 and composited into a rect afterwards, scale_offset = [scale_u, scale_v, offset_u, offset_v] of that rect, glTF UV (v down, origin top-left). From Unity lightmapScaleOffset (v up): keep scale and offset_u, offset_v = 1 - scale_v - unity_offset_v",
            "verify: play --smoke-frames N --screenshot PNG prints the observation (lightmaps.bound_entities / unused); a live host (play --port P) answers --connect 127.0.0.1:P observe. The strict screenshot refuses the frame (render_lightmap_not_ready, no PNG) when a declared atlas is unreadable, or when an atlas an entity samples is over budget; entities that skip sampling (unused reasons, e.g. missing_uv1) still render with ambient"
        ],
        "semantics": "the atlas replaces the ambient / IBL diffuse light of the built-in lit shader; direct, local, specular and emissive light stay dynamic; intensity 0 = no indirect light (remove the component to get the ambient back)",
        "observe": "metrics.lightmaps {atlases, texels, gpu_bytes, budget_texels, bound_entities, unused: {reason: {entities, example, map, error?}}}",
        "unused": {
            "pending": "atlas still decoding",
            "failed": "atlas unreadable or corrupt (error has the decoder message); the entity falls back to ambient",
            "over_budget": "atlas replaced on disk beyond the budget",
            "custom_material": "render.material surface shaders do not sample lightmaps",
            "legacy_look": "the world does not author lighting",
            "unlit": "KHR_materials_unlit primitive",
            "toon": "render.toon primitive",
            "missing_uv1": "glTF primitive without TEXCOORD_1"
        },
        "budget": "8 maps; each side <= 2048; distinct atlases together <= 8M texels; checked at commit (lightmap_budget)",
        "errors": {
            "unknown_lightmap": "render.lightmap/map names no map",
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
        "requires": "an imported (render.static_mesh) or procedural (render.geometry) mesh with TEXCOORD_1, in a world that authors lighting. Replaces the ambient / IBL diffuse light of the built-in shader (Baked Indirect); direct, local and specular light stay dynamic. Workflow: discover lightmaps"
    })
}

/// The stored JSON must have the object shape the path collectors read: serde's derived
/// structs also accept arrays (`{"room": ["x.hdr"]}`), which `collect_world_env_paths_with_ptrs`
/// and the package resolver would not see. A `render.lightmap` must name a map of
/// `render.lightmaps` (prefab overrides may omit `map`).
pub fn validate_world(world: &crate::World) -> Result<()> {
    let shape = |path: String, message: &str| {
        Err(crate::Diagnostic::error("invalid_lightmap", path, message))
    };
    let mut maps = None;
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
        let map = match object.get("map") {
            None => continue,
            Some(Value::String(map)) => map,
            Some(_) => return shape(format!("{at}/map"), "map must be a lightmap ID"),
        };
        if !maps.is_some_and(|m| m.contains_key(map)) {
            return Err(crate::Diagnostic::error(
                "unknown_lightmap",
                format!("/{kind}/{owner}/components/{LIGHTMAP}/map"),
                format!("{map} is not a map of {LIGHTMAPS}"),
            ));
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

/// Atlas sizes of one world, in map order: texels of every readable distinct image, the
/// unreadable or per-side oversized paths with their errors, and where the total first passed
/// [`MAX_LIGHTMAP_TEXELS`].
struct AtlasBudget<'a> {
    /// u128: eight headers may each claim u32::MAX x u32::MAX.
    total: u128,
    bad: Vec<(&'a str, anyhow::Error)>,
    over: Option<anyhow::Error>,
}

impl AtlasBudget<'_> {
    fn excess(&self) -> u128 {
        self.total.saturating_sub(u128::from(MAX_LIGHTMAP_TEXELS))
    }
}

fn atlas_budget(world: &crate::World) -> AtlasBudget<'_> {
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
    let mut seen = std::collections::BTreeSet::new();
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
                budget.total += u128::from(w) * u128::from(h);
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
                        "lightmaps reach {} texels at '{id}'; all distinct atlases together must stay within {MAX_LIGHTMAP_TEXELS} (8M)",
                        budget.total
                    )));
                }
            }
        }
    }
    budget
}

/// Atlas size budget of a write that changes `render.lightmaps`: each image at most
/// [`MAX_LIGHTMAP_SIDE`] per side, distinct images together at most [`MAX_LIGHTMAP_TEXELS`].
/// Reads at most [`MAX_LIGHTMAPS`] image headers through the verified opener, only on writes that
/// change `render.lightmaps` (runs after the provenance rule).
/// A previous revision already over budget may still commit a write that adds no unreadable or
/// oversized image and does not grow the texels beyond the cap; a refusal names what the write
/// introduced.
pub fn validate_written_budget(next: &crate::World, previous: Option<&crate::World>) -> Result<()> {
    let Some(value) = next.resources.get(LIGHTMAPS) else {
        return Ok(());
    };
    if previous.is_some_and(|p| p.resources.get(LIGHTMAPS) == Some(value)) {
        return Ok(());
    }
    let mut budget = atlas_budget(next);
    if budget.bad.is_empty() && budget.over.is_none() {
        return Ok(());
    }
    if let Some(old) = previous.map(atlas_budget) {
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
        let (a, b, small, wide) = (
            png("a.png", 2048, 2048),
            png("b.png", 2048, 2048),
            png("small.png", 1, 1),
            png("wide.png", 4096, 16),
        );
        let world = |maps: Value| {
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
        assert!(diag.message.contains("8388609"), "{}", diag.message);
        let diag = budget_error(&world(json!({"w/1": {"path": wide}})));
        assert_eq!(diag.path, "/resources/render.lightmaps/maps/w~11/path");
        assert!(diag.message.contains("4096x16"), "{}", diag.message);
        // A write that leaves the maps alone is not re-checked.
        validate_written_budget(&over, Some(&over)).unwrap();
        assert!(validate_written_budget(&over, Some(&full)).is_err());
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
