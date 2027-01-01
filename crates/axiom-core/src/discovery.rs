//! Compact, cacheable JSON Schemas for the stable authoring surface.
use serde_json::{json, Value};
fn record(properties: Value, required: &[&str]) -> Value {
    json!({"type":"object","properties":properties,"required":required,"additionalProperties":false})
}
fn tagged(kind: &str, mut properties: Value, required: &[&str]) -> Value {
    properties["kind"] = json!({"const":kind});
    let mut names = required.to_vec();
    names.push("kind");
    record(properties, &names)
}
pub fn local_schema() -> Value {
    let mut targets = vec![];
    for kind in [
        "entity", "resource", "prefab", "scene", "node", "rule", "widget", "variable",
    ] {
        targets.push(tagged(
            kind,
            json!({"id":{"type":"string","minLength":1,"maxLength":128}}),
            &["id"],
        ));
    }
    targets.push(tagged(
        "choice",
        json!({"node":{"type":"string"},"id":{"type":"string"}}),
        &["node", "id"],
    ));
    let strings = json!({"type":"array","items":{"type":"string"},"maxItems":32});
    let predicate = record(
        json!({"field":{"type":"string","description":"JSON pointer into the record, e.g. /components/core.health/value"},"op":{"enum":["eq","ne","lt","le","gt","ge"]},"value":{}}),
        &["field", "op", "value"],
    );
    use crate::local::{MAX_SELECT_LIMIT, MAX_SET_WHERE_BYTES, MAX_SET_WHERE_MATCHES};
    // Matching is shared by reads and `set_where`; projection, paging and the match limit are
    // not (a `set_where` selector takes no cursor or fields and caps matches higher).
    let mut matching = json!({"from":{"enum":["entities","resources","prefabs","scenes","nodes","choices","rules","widgets","variables"]},"ids":{"type":"array","items":{"type":"string"},"maxItems":128},"id_glob":{"type":["string","null"],"description":"* any run, ? one char, e.g. enemy/*"},"where":{"type":"array","maxItems":16,"items":predicate,"description":"AND of clauses; entity records include prefab-inherited components; missing field never matches"},"tags":strings,"components":strings,"parent":{"type":["string","null"]}});
    let mut read = matching.clone();
    read.as_object_mut().unwrap().extend(
        json!({"format":{"enum":["json","lines"],"description":"lines returns {text:'id field=value...\\nmatched=N rev=R'}"},"fields":strings,"cursor":{"type":["string","null"]},"limit":{"type":["integer","null"],"minimum":1,"maximum":MAX_SELECT_LIMIT},"max_bytes":{"type":["integer","null"],"minimum":256,"maximum":65536}})
            .as_object()
            .unwrap()
            .clone(),
    );
    matching["limit"] = json!({"type":["integer","null"],"minimum":1,"maximum":MAX_SET_WHERE_MATCHES,"description":format!("caps matches (default {MAX_SET_WHERE_MATCHES}); more matches fail")});
    let selection = record(read, &["from"]);
    let edit_selection = record(matching, &["from"]);
    let target = json!({"oneOf":targets});
    json!({"$schema":"https://json-schema.org/draft/2020-12/schema","$defs":{"target":target,"selection":selection,"edit_selection":edit_selection},"oneOf":[record(json!({"op":{"const":"select"},"query":{"$ref":"#/$defs/selection"}}),&["op","query"]),tagged("set_field",json!({"target":{"$ref":"#/$defs/target"},"field":{"type":"string","description":"JSON pointer relative to the selected object; plain root field name also accepted"},"value":{}}),&["target","field","value"]),tagged("set_where",json!({"select":{"$ref":"#/$defs/edit_selection","description":format!("zero matches fails; matches x value bytes at most {MAX_SET_WHERE_BYTES}")},"field":{"type":"string"},"value":{}}),&["select","field","value"]),tagged("put_object",json!({"target":{"$ref":"#/$defs/target"},"value":{}}),&["target","value"]),tagged("remove_object",json!({"target":{"$ref":"#/$defs/target"}}),&["target"])],"description":"Edit variants are members of an apply/preview edits array. Select uses stable IDs, id_glob and where; empty fields return metadata only. Cursor is bound to revision and selection. set_where edits every match in one revision."})
}
pub fn gameplay_schema() -> Value {
    let operand = json!({"oneOf":[tagged("literal",json!({"value":{"type":["boolean","integer","number","string"]}}),&["value"]),tagged("variable",json!({"id":{"type":"string"}}),&["id"]),tagged("event",json!({"field":{"type":"string"}}),&["field"]),tagged("animation",json!({"entity":{"type":"string"},"field":{"enum":["clip","time","normalized","speed","playing","finished","state","param"]},"param":{"type":"string","description":"controller parameter (field param only)"}}),&["entity","field"])]});
    let read = json!({"$ref":"#/$defs/operand"});
    let test = json!({"$ref":"#/$defs/condition"});
    let condition = json!({"oneOf":[tagged("always",json!({}),&[]),tagged("eq",json!({"left":read,"right":read}),&["left","right"]),tagged("ge",json!({"left":read,"right":read}),&["left","right"]),tagged("all",json!({"conditions":{"type":"array","maxItems":32,"items":test}}),&["conditions"]),tagged("not",json!({"condition":test}),&["condition"])]});
    let mut actions = vec![];
    for kind in ["set", "add"] {
        actions.push(tagged(
            kind,
            json!({"variable":{"type":"string"},"value":read}),
            &["variable", "value"],
        ));
    }
    actions.push(tagged(
        "emit",
        json!({"event":{"type":"string"},"fields":{"type":"object","additionalProperties":read}}),
        &["event"],
    ));
    actions.push(tagged("delay",json!({"event":{"type":"string"},"fields":{"type":"object","additionalProperties":read},"ticks":{"type":"integer","minimum":1,"maximum":1000000}}),&["event","ticks"]));
    for (kind, field) in [("go_to", "node"), ("scene", "scene"), ("end", "ending")] {
        let mut p = json!({});
        p[field] = json!({"type":"string"});
        actions.push(tagged(kind, p, &[field]));
    }
    actions.push(tagged(
        "call",
        json!({"capability":{"type":"string"},"action":{"type":"string"},"args":{"type":"object","description":"default {}"}}),
        &["capability", "action"],
    ));
    let action_list = json!({"type":"array","maxItems":64,"items":{"$ref":"#/$defs/action"}});
    let choice = record(
        json!({"id":{"type":"string"},"text":{"type":"string"},"when":test,"actions":action_list,"next":{"type":"string"}}),
        &["id", "text", "next"],
    );
    let node = record(
        json!({"id":{"type":"string"},"speaker":{"type":"string"},"text":{"type":"string"},"on_enter":action_list,"choices":{"type":"array","maxItems":16,"items":{"$ref":"#/$defs/choice"}},"ending":{"type":["string","null"]}}),
        &["id", "speaker", "text"],
    );
    let graph = record(
        json!({"start":{"type":"string"},"nodes":{"type":"array","minItems":1,"maxItems":256,"items":{"$ref":"#/$defs/node"}}}),
        &["start", "nodes"],
    );
    // A batch holds the plain commands only (no nested batch or slide), as the runtime checks.
    let plain = json!({"oneOf":[tagged("choose",json!({"node":{"type":"string"},"choice":{"type":"string"}}),&["node","choice"]),tagged("emit",json!({"event":{"type":"string"},"fields":{"type":"object","additionalProperties":{"type":["boolean","integer","number","string"]}}}),&["event"]),tagged("locale",json!({"locale":{"type":"string"}}),&["locale"]),tagged("call",json!({"capability":{"type":"string"},"action":{"type":"string"},"args":{"type":"object"}}),&["capability","action","args"]),tagged("open",json!({"page":{"type":"string","description":"ui.document page (plan M6), opened on top"}}),&["page"]),tagged("close",json!({"page":{"type":"string","description":"open page to close; omit for the top one"}}),&[])]});
    let mut command = plain.clone();
    let commands = command["oneOf"].as_array_mut().unwrap();
    commands.push(tagged("batch",json!({"commands":{"type":"array","minItems":1,"maxItems":crate::gameplay::MAX_BATCH,"items":{"$ref":"#/$defs/batch_command"},"description":"run in order in one tick, all validated first; no nested batch or slide"}}),&["commands"]));
    // Player settings are applied by the host: never inside a batch.
    commands.push(tagged("setting",json!({"key":{"type":"string","description":"player setting (discover resource game.settings)"},"value":{"description":"number, bool or name; a slider fills it in"}}),&["key"]));
    commands.push(tagged(
        "slide",
        json!({"widget":{"type":"string"},"value":{"type":"number"}}),
        &["widget", "value"],
    ));
    json!({"$schema":"https://json-schema.org/draft/2020-12/schema","$defs":{"operand":operand,"condition":condition,"action":{"oneOf":actions},"choice":choice,"node":node,"graph":graph,"command":command,"batch_command":plain},"$ref":"#/$defs/graph","description":"Graph resource schema. Shared condition/action/command schemas are available through $defs. Runtime also validates types, references and budgets."})
}

/// Unity URP / Engine concept mapping for AI agents transitioning from Unity terminology.
pub fn unity_mapping() -> Value {
    json!({
        "description": "Maps Unity / URP terminology and workflows to Axiom Engine equivalents, plus workarounds for unsupported features.",
        "entries": [
            {
                "unity": "MeshFilter + MeshRenderer (static GLB/FBX)",
                "axiom": "render.static_mesh component + render.mesh_library resource",
                "notes": "First-class static GLB/glTF mesh without animation.player quota or CPU skinning; supports multi-submesh, static AABB frustum culling, shadows, PBR textures, and hot reload even when nodes change."
            },
            {
                "unity": "Primitive meshes (Cube / Sphere / Plane / Torus)",
                "axiom": "render.mesh (instanced box parts, supports optional part tags) or render.geometry (sphere | plane | torus)",
                "notes": "Use render.mesh for blockout walls/props with semantic part tags; use render.geometry for smooth procedural primitives."
            },
            {
                "unity": "SkinnedMeshRenderer + Animator",
                "axiom": "animation.player + animation.library (+ animation.animator / animation.spring / animation.look_at)",
                "notes": "Up to 64 active skinned players. Never put static architectural GLBs into animation.player; use render.static_mesh instead."
            },
            {
                "unity": "URP Lit Material (BaseMap, BumpMap/Normal, MetallicGlossMap, OcclusionMap, EmissionMap, Tiling/Offset)",
                "axiom": "glTF 2.0 PBR textures on render.static_mesh / animation.player + optional render.surface scalar override",
                "notes": "Supports baseColorTexture, normalTexture (with TANGENT or auto-computed tangents), metallicRoughnessTexture, occlusionTexture, emissiveTexture + emissiveFactor + KHR_materials_emissive_strength, KHR_materials_unlit, KHR_texture_transform (offset/scale/rotation), and TEXCOORD_1 (UV1)."
            },
            {
                "unity": "URP Unlit / Emissive Glow + Bloom",
                "axiom": "glTF KHR_materials_unlit or emissiveFactor / emissiveTexture / KHR_materials_emissive_strength, or render.mesh emission, with render.environment.post.bloom",
                "notes": "Emissive output > 1.0 drives HDR bloom directly."
            },
            {
                "unity": "ShaderGraph / Custom HLSL Shader",
                "axiom": "render.shaders resource + render.material component; render.material_values changes tint and parameters while the game runs (Material.SetFloat / SetColor on the shared material)",
                "notes": "Provide fn surface(s: SurfaceInput) -> vec4<f32> and optional fn vertex_offset(p, n, uv, time, params) -> vec3<f32>. Supports 4 float params, up to 4 custom texture slots via axiom_sample_tex0..3(uv), s.tangent, and s.uv1. axiom_environment(direction, roughness, position) is the light of the reflection probes and sky, axiom_lightmap_light(s) the baked lightmap, axiom_scene_behind(axiom_screen_uv(position)) the opaque picture and depth behind a blended surface (water, glass)."
            },
            {
                "unity": "Toon / Anime Cel Shader + Inverted-Hull Outline + Decal Projector",
                "axiom": "render.toon + render.outline + render.decal",
                "notes": "Attach alongside render.static_mesh, render.geometry, or animation.player."
            },
            {
                "unity": "Directional / Point / Spot / Area Light",
                "axiom": "render.light component",
                "notes": "GPU packs up to 4 directional lights and top 32 frustum-culled, distance/influence-prioritized local lights per frame (up to 512 authored local lights in the active scenes, 1024 per world, those that are off included). Shadow casters: Sun 0 + up to 2 spots + 1 point cube."
            },
            {
                "unity": "Lighting Settings (Skybox, Ambient Trilight, Fog, PostProcess Volume)",
                "axiom": "render.environment (world default) + Scene.environment (per-scene override) + render.set_environment runtime action + postfx.volume",
                "notes": "Ambient supports color, gradient (Unity Trilight), and sky irradiance. Switching scenes automatically applies Scene.environment, Scene.shadow_extent and Scene.shadow_distance; render.set_environment supports smooth cross-fade."
            },
            {
                "unity": "Reflection Probe / HDRI Skybox / Image-Based Lighting (IBL)",
                "axiom": "render.reflection_probe component + Sky::Equirectangular (render.environment.sky mode: 'equirectangular') + render.bake_probes action",
                "notes": "Up to 256 probes per world, 8 in use at once: by priority, then the nearest to the cameras (box-projected parallax correction, smooth blend_distance falloff, priority sorting, split-sum GGX specular prefilter + diffuse irradiance) sourced from live 6-face HDR scene capture ('scene'), '.hdr'/'.png' equirectangular maps ('equirectangular'), or analytic trilight ('gradient'). Equirectangular HDRI skies also provide automatic global IBL."
            },
            {
                "unity": "Mirror / planar reflection (a second Camera with a RenderTexture)",
                "axiom": "render.planar_reflection component {size, tint?, intensity?, fresnel?, ripple?, resolution?, max_distance?}",
                "notes": "A flat mirror, shiny floor or water surface. One per frame: the nearest the first camera sees. Draws the world once more at half resolution by default; no particles or post effects in the image."
            },
            {
                "unity": "Screen Space Ambient Occlusion (URP SSAO Renderer Feature)",
                "axiom": "render.environment.post.ssao {intensity, radius, bias, power} (or ACL: post ssao on|off)",
                "notes": "Depth-based horizon/hemisphere SSAO with edge-preserving normal reconstruction and separable cross-bilateral depth blur. Works in both LDR and HDR pipelines, perspective and orthographic cameras, and split-screen viewports; runs on opaque geometry before transparents, VFX, bloom, and tone mapping."
            },
            {
                "unity": "Baked Lightmap (Mixed lights, Baked Indirect; LightmapSettings.lightmaps, MeshRenderer.lightmapIndex / lightmapScaleOffset)",
                "axiom": "render.lightmaps resource (atlases) + render.lightmap component {map, scale_offset, intensity, weight, layers, ambient}; render.lightmap_weights fades light groups (Unity has no weights: it swaps LightmapSettings.lightmaps)",
                "notes": "Atlases are baked outside the engine (Blender Cycles, UV1 = glTF TEXCOORD_1) and declared by the content package. The atlas replaces ambient / IBL diffuse; direct, local and specular light stay dynamic. Steps, budget and diagnostics: discover lightmaps."
            },
            {
                "unity": "Light Probe (baked SH for dynamic objects)",
                "axiom": "not_supported_yet",
                "workaround": "render.reflection_probe diffuse_intensity bounce, per-scene render.environment ambient, render.environment.post.ssao, local point/spot lights."
            },
            {
                "unity": "Scene / SceneManager.LoadScene",
                "axiom": "world.scenes (with active flag, optional environment, shadow_extent and shadow_distance) + behavior 'scene' action",
                "notes": "Light budgets are scene-aware: inactive scenes do not consume active light budgets."
            },
            {
                "unity": "Camera / Cinemachine / Scene View inspection",
                "axiom": "render.camera + camera.follow + core camera.override action + CLI 'axiom snapshot --camera-script' + 'axiom inspect-glb'",
                "notes": "Use camera.override {eye, target, fov} to place a review camera in any game, 'axiom snapshot --camera-script' for single-startup multi-angle PNG capture, and 'axiom inspect-glb' for standalone GLB turntable + coplanar z-fighting analysis."
            },
            {
                "unity": "CharacterController / Starter Assets first and third person",
                "axiom": "character.controller + character.move (with a plain render.camera: first person; with camera.follow: third person)",
                "notes": "Walks on and against physics.collider shapes: stairs up to step_height, slopes up to max_slope, crouch, jump, doors that push and lifts that carry (tween.clips on an entity with a collider). See docs/character.zh-TW.md."
            },
            {
                "unity": "NavMesh / NavMeshObstacle / OffMeshLink / Area Volumes",
                "axiom": "nav.grid + nav.agent + nav.blocker + nav.link + nav.walkable_surfaces + nav.zones + nav.waypoints + nav.areas",
                "notes": "Declare every floor (the ground too) and the stairs/ramps between them in nav.walkable_surfaces: nav.agent walks up and down them. nav.link adds doors, ladders and planks; nav.open {id, open} closes and opens links and ramps. See docs/navigation.zh-TW.md. For game code: named 3D room volumes in nav.zones, multi-floor waypoint graphs in nav.waypoints, and per-area bounds/3D obstacles in nav.areas."
            },
            {
                "unity": "Box/Sphere/Capsule Collider & Trigger vs MeshCollider",
                "axiom": "physics.collider (box | capsule | sphere | mesh | convex; the last two from render.mesh_library, static only) + physics.body + trigger.zone",
                "notes": "MeshCollider and Terrain Heightmap are not supported yet; approximate with compound boxes/obstacles and nav.walkable_surfaces ramps/floors."
            },
            {
                "unity": "ScriptableObject / Large Data Configs",
                "axiom": "world.resources entries + rule call {\"$resource\": \"resource.id\"} reference",
                "notes": "Rule call inline args are capped at 16 KiB; store large configs in world.resources and reference them via $resource or typed resources."
            },
            {
                "unity": "Scene View Wireframe / Gizmos / Debug.DrawLine",
                "axiom": "core debug.overlay action, F2 (shading: lit/normals/uv_checker/wireframe), F3 (colliders/walkable/zones), F4 (light ranges), and snapshot shot debug_overlay",
                "notes": "Renders 3D depth-tested gizmo overlays and surface inspection modes in play, editor, and headless snapshots."
            }
        ]
    })
}
