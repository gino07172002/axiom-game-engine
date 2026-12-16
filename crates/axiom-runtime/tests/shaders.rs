use axiom_core::{ContentPackage, Request, Store};
use axiom_official::installed_registry;
use axiom_runtime::WorldRuntime;
use serde_json::{json, Value};
use std::path::PathBuf;

fn pack() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../content/shader-lab")
}

fn edit(op: &str, field: &str, value: Value) -> Request {
    serde_json::from_value(json!({
        "op":op, "expected_rev":1, "edits":[{
            "kind":"set_field", "target":{"kind":"resource","id":"render.shaders"},
            "field":field, "value":value
        }]
    }))
    .unwrap()
}

#[test]
fn shader_assets_resolve_to_immutable_sources_and_material_runs() {
    let registry = installed_registry();
    let pkg = ContentPackage::load(pack(), &registry.authoring).unwrap();
    let scan = &pkg.world.resources["render.shaders"]["shaders"]["scan"];
    assert!(scan.get("file").is_none());
    assert!(scan["wgsl"].as_str().unwrap().contains("fn surface"));
    let runtime = WorldRuntime::new(pkg.world, 1, registry).unwrap();
    let frame = runtime.render_frame();
    assert_eq!(frame.cube_materials.len(), 6);
    assert_eq!(
        frame.shaders.materials["scanner"].values[..4],
        [8., 1., 0., 0.]
    );
    assert!(frame.shaders.materials["scanner"].values[4..]
        .iter()
        .all(|v| *v == 0.0));
    assert_eq!(
        frame.shaders.materials["violet"].values[..4],
        [3., 0.18, 0., 0.]
    );
}

#[test]
fn shader_preview_rejects_wgsl_and_parameters_at_stable_paths_without_a_commit() {
    let registry = installed_registry();
    let pkg = ContentPackage::load(pack(), &registry.authoring).unwrap();
    let mut store = Store::memory_with(registry.authoring, pkg.world).unwrap();
    let result = store.execute(edit(
        "preview",
        "/shaders/scan/wgsl",
        json!("fn surface(s: SurfaceInput) -> vec4<f32> {\n    return missing;\n}"),
    ));
    let error = axiom_core::error_response(&result.unwrap_err());
    assert_eq!(
        error["diagnostics"][0]["path"],
        "/resources/render.shaders/shaders/scan/wgsl"
    );
    assert!(error["error"].as_str().unwrap().contains("line 2"));
    let result = store.execute(edit(
        "apply",
        "/materials/scanner/parameters/frequency",
        json!(99),
    ));
    let error = axiom_core::error_response(&result.unwrap_err());
    assert_eq!(
        error["diagnostics"][0]["path"],
        "/resources/render.shaders/materials/scanner/parameters/frequency"
    );
    assert_eq!(store.revision().unwrap(), 1);
    let preview = store
        .execute(edit(
            "preview",
            "/materials/scanner/parameters/frequency",
            json!(12),
        ))
        .unwrap();
    assert!(preview["diff"]["changes"]
        .as_array()
        .unwrap()
        .iter()
        .any(|c| c["path"].as_str().unwrap().contains("frequency")));
    assert_eq!(store.revision().unwrap(), 1);
    store
        .execute(edit(
            "apply",
            "/materials/scanner/parameters/frequency",
            json!(12),
        ))
        .unwrap();
    let (rev, world) = store.current().unwrap();
    let runtime = WorldRuntime::new(world, rev, installed_registry()).unwrap();
    assert_eq!(
        runtime.render_frame().shaders.materials["scanner"].values[0],
        12.0
    );
}

#[test]
fn surface_hooks_cannot_install_entry_points_bindings_or_loops() {
    use axiom_runtime::shader::validate_hook;
    let valid = "fn surface(s: SurfaceInput) -> vec4<f32> { return s.base_color; }";
    assert!(validate_hook("test", valid).is_ok());
    for suffix in [
        "@group(3) @binding(0) var<uniform> external_value: vec4<f32>;",
        "@compute @workgroup_size(1) fn extra() {}",
        "fn helper() { loop { break; } }",
    ] {
        assert!(validate_hook("test", &format!("{valid}\n{suffix}")).is_err());
    }
}

/// A hook helper named like an engine template function (`scene_shadow` of shadow.wgsl)
/// passed the stand-alone probe but redefined the function in the module the GPU compiles:
/// `preview` / `apply` accepted it and the next window start failed in `prepare_shaders`.
/// Validation now checks the assembled cube and mesh modules and maps the location back to
/// the hook.
#[test]
fn shader_preview_rejects_hook_names_reserved_by_the_engine_templates() {
    let registry = installed_registry();
    let pkg = ContentPackage::load(pack(), &registry.authoring).unwrap();
    let mut store = Store::memory_with(registry.authoring, pkg.world).unwrap();
    let hook = "fn surface(s: SurfaceInput) -> vec4<f32> { return s.base_color; }\nfn scene_shadow(light: vec4<f32>) -> f32 { return 1.0; }";
    let result = store.execute(edit("preview", "/shaders/scan/wgsl", json!(hook)));
    let error = axiom_core::error_response(&result.unwrap_err());
    assert_eq!(
        error["diagnostics"][0]["path"],
        "/resources/render.shaders/shaders/scan/wgsl"
    );
    let text = error["error"].as_str().unwrap();
    assert!(
        text.contains("scene_shadow") && text.contains("line 2"),
        "{text}"
    );
    assert_eq!(store.revision().unwrap(), 1);
    // Any other helper name is still the hook's own.
    let renamed = hook.replace("scene_shadow", "my_shadow");
    store
        .execute(edit("preview", "/shaders/scan/wgsl", json!(renamed)))
        .unwrap();
}

#[test]
fn material_slots_pick_custom_materials_per_primitive_and_refuse_unknown_names_on_write() {
    let registry = installed_registry();
    let world = ContentPackage::load(pack(), &registry.authoring)
        .unwrap()
        .world;
    let runtime = WorldRuntime::new(world.clone(), 1, registry.clone()).unwrap();
    let frame = runtime.render_frame();
    let mesh = frame.meshes.iter().find(|m| m.id == "slots").unwrap();
    let by_name = |name: &str| {
        let i = mesh
            .asset
            .materials
            .iter()
            .position(|m| m.name.as_deref() == Some(name))
            .unwrap();
        mesh.material_for(i)
    };
    assert_eq!(by_name("hair"), Some("slot-scan"));
    assert_eq!(by_name("white"), Some("slot-toon"));
    assert_eq!(by_name("skin"), None);

    let authoring = &registry.authoring;
    let slots = |w: &mut axiom_core::World| {
        w.entities
            .iter_mut()
            .find(|e| e.id == "slots")
            .unwrap()
            .components
            .insert(
                "render.material_slots".into(),
                json!({"names":{"cape":"scanner"}}),
            );
    };
    let mut bad = world.clone();
    slots(&mut bad);
    let error =
        axiom_core::error_response(&authoring.validate_write(&bad, Some(&world)).unwrap_err());
    assert_eq!(error["diagnostics"][0]["code"], "unknown_material_slot");
    assert_eq!(
        error["diagnostics"][0]["path"],
        "/entities/@slots/components/render.material_slots/names/cape"
    );
    // A stored revision that already names a missing slot stays editable elsewhere.
    let mut renamed = bad.clone();
    renamed.title = "Renamed".into();
    authoring.validate_write(&renamed, Some(&bad)).unwrap();
    // A slot that masks to built-in shading is not checked against the model.
    let mut masked = world.clone();
    masked
        .entities
        .iter_mut()
        .find(|e| e.id == "slots")
        .unwrap()
        .components
        .insert(
            "render.material_slots".into(),
            json!({"names":{"cape":null}}),
        );
    authoring.validate_write(&masked, Some(&world)).unwrap();
    let mut unknown = world.clone();
    unknown
        .entities
        .iter_mut()
        .find(|e| e.id == "slots")
        .unwrap()
        .components
        .insert(
            "render.material_slots".into(),
            json!({"names":{"hair":"nosuch"}}),
        );
    let error = axiom_core::error_response(&authoring.validate_world(&unknown).unwrap_err());
    assert_eq!(error["diagnostics"][0]["code"], "unknown_material");
}

#[test]
fn material_library_abi_compiles_on_cubes_and_meshes_without_reducing_function_budget() {
    // validate_hook parses and Naga-validates both assembled GPU modules.
    let mut hook = r#"
fn surface(s: SurfaceInput) -> vec4<f32> {
    let p = s.world_position;
    let n = axiom_face_normal(s.normal, vec3<f32>(0.0, 1.0, 0.0), 0.1);
    let main = axiom_main_light(p);
    let l = axiom_additional_light(axiom_light_count(), p, n);
    let sun = axiom_sun(axiom_sun_count(), p);
    let ndl = dot(n, main.direction);
    let ramp = axiom_toon_ramp(ndl, 3.0, 0.1, 0.0, 0.2);
    let term = axiom_toon_terminator(ndl, 0.0, 0.2);
    let rim = axiom_rim(n, s.view_direction, 4.0);
    let fills = axiom_local_light(p, n) + axiom_local_lights_banded(p, n, 3.0, 0.1);
    return s.params + s.params1 + s.params2 + s.params3
        + vec4<f32>(fills + main.color * ramp * main.shadow + l.color + sun.color,
                    main.attenuation + term + rim);
}
"#
    .to_owned();
    for i in 0..15 {
        hook.push_str(&format!(
            "fn helper_{i}() -> f32 {{ return 0.0; }}
"
        ));
    }
    let validate = axiom_runtime::shader::validate_hook;
    validate("library", &hook).unwrap();
    assert!(validate("library", &(hook + "fn one_too_many() {}")).is_err());
}

#[test]
fn sixteen_parameter_slots_and_hdr_colors_validate_with_leaf_diagnostics() {
    let registry = installed_registry();
    let mut world = axiom_core::World::empty("material-parameters");
    for capability in ["render", "shader"] {
        world.capabilities.insert(capability.into(), 1);
    }
    world.resources.insert(
        "render.shaders".into(),
        json!({
            "shaders":{"paint":{
                "wgsl":"fn surface(s: SurfaceInput) -> vec4<f32> { return s.base_color; }",
                "parameters":{
                    "base":{"slot":0,"kind":"color","default":[0,0.5,16,1]},
                    "float_last":{"slot":11,"default":2,"min":0,"max":8},
                    "rgba_last":{"slot":12,"kind":"color","default":[1,2,3,4]}
                }
            }},
            "materials":{"paint":{"shader":"paint"}}
        }),
    );
    let mut store = Store::memory_with(registry.authoring, world).unwrap();
    let cases = [
        (
            "/shaders/paint/parameters/float_last",
            json!({"slot":16,"default":2,"min":0,"max":8}),
        ),
        ("/shaders/paint/parameters/rgba_last/slot", json!(16)),
        ("/shaders/paint/parameters/base/slot", json!(1)),
        ("/shaders/paint/parameters/rgba_last/slot", json!(0)),
        ("/shaders/paint/parameters/rgba_last/slot", json!(8)),
        (
            "/shaders/paint/parameters/base/default",
            json!([0, 0, 16.00000001, 0]),
        ),
        ("/shaders/paint/parameters/base/default", json!(1)),
        ("/shaders/paint/parameters/base/default", json!([1, 2, 3])),
        ("/materials/paint/parameters/base", json!(0.25)),
        ("/materials/paint/parameters/base", json!([1, 2, 3])),
        ("/materials/paint/parameters/base", json!([1, 2, 3, 4, 5])),
        ("/materials/paint/parameters/base", json!([1, 2, "3", 4])),
        ("/materials/paint/parameters/base", json!([-0.01, 0, 1, 1])),
        (
            "/materials/paint/parameters/float_last",
            json!([1, 2, 3, 4]),
        ),
    ];
    for (field, value) in cases {
        let error =
            axiom_core::error_response(&store.execute(edit("preview", field, value)).unwrap_err());
        let path = if field.starts_with("/shaders/") {
            field.split('/').take(5).collect::<Vec<_>>().join("/")
        } else {
            field.to_string()
        };
        assert_eq!(
            error["diagnostics"][0]["path"],
            format!("/resources/render.shaders{path}")
        );
        assert_eq!(error["diagnostics"][0]["code"], "invalid_shader_parameter");
    }
    assert_eq!(store.revision().unwrap(), 1);
    store
        .execute(edit(
            "apply",
            "/materials/paint/parameters/rgba_last",
            json!([0, 16, 8, 16]),
        ))
        .unwrap();
    let (_, world) = store.current().unwrap();
    let prepared = axiom_runtime::shader::Prepared::from_world(&world).unwrap();
    assert_eq!(
        prepared.materials["paint"].values.as_slice(),
        &[0., 0.5, 16., 1., 0., 0., 0., 0., 0., 0., 0., 2., 0., 16., 8., 16.]
    );
    // A scalar is also legal in slot 15 when no color reserves the containing vector.
    let mut scalar = world;
    let lib = scalar.resources.get_mut("render.shaders").unwrap();
    lib["shaders"]["paint"]["parameters"]
        .as_object_mut()
        .unwrap()
        .remove("rgba_last");
    lib["shaders"]["paint"]["parameters"]["float_last"]["slot"] = json!(15);
    lib["materials"]["paint"]
        .as_object_mut()
        .unwrap()
        .remove("parameters");
    let prepared = axiom_runtime::shader::Prepared::from_world(&scalar).unwrap();
    assert_eq!(prepared.materials["paint"].values.as_slice()[15], 2.0);
}
