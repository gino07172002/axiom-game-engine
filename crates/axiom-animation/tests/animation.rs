use axiom_animation::{
    clip::*, coordinates::Coordinates, humanoid::*, ik::*, skin::*, twist::*, *,
};
use glam::{Mat4, Quat, Vec2, Vec3, Vec4};
use serde_json::json;
use std::{collections::BTreeMap, path::PathBuf};
fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}
fn chain() -> CompiledSkeleton {
    let mut s = Skeleton {
        bones: (0..4)
            .map(|i| Bone {
                id: format!("b{i}"),
                aliases: vec![],
                parent: if i == 0 { None } else { Some(i - 1) },
                rest: Trs {
                    translation: if i == 0 { Vec3::ZERO } else { Vec3::X },
                    ..Default::default()
                },
                inverse_bind: Mat4::IDENTITY,
            })
            .collect(),
    }
    .compile()
    .unwrap();
    s.rebind();
    s
}
fn asset(s: CompiledSkeleton) -> Asset {
    Asset {
        key: "test".into(),
        skeleton: s,
        vertices: vec![Vertex {
            position: Vec3::new(1., 1., 0.),
            normal: Vec3::Z,
            uv: Vec2::ZERO,
            tangent: [1.0, 0.0, 0.0, 1.0],
            uv1: Vec2::ZERO,
            joints: [0, 1, 0, 0],
            weights: [0.5, 0.5, 0., 0.],
            sdef: None,
            dual_quaternion: false,
        }],
        indices: vec![0, 0, 0],
        materials: vec![Material {
            id: "m".into(),
            name: None,
            first_index: 0,
            index_count: 3,
            color: [1.; 4],
            texture: None,
            double_sided: false,
            alpha: AlphaMode::Opaque,
            groups: vec![],
            pbr: Default::default(),
        }],
        textures: vec![],
        clips: vec![],
        diagnostics: vec![],
        humanoid: None,
        morphs: Default::default(),
        has_skin: true,
    }
}
fn near(a: Vec3, b: Vec3) {
    assert!(a.distance(b) < 2e-4, "{a:?} != {b:?}")
}
#[test]
fn skeleton_validates_cycles_duplicates_and_parent_order() {
    let mut source = chain().source;
    source.bones[0].parent = Some(3);
    assert!(source.compile().is_err());
    source.bones[0].parent = None;
    source.bones[3].id = "b0".into();
    assert!(source.compile().is_err());
    let mut source = chain().source;
    source.bones.swap(0, 3);
    source.bones[0].parent = Some(2);
    source.bones[1].parent = Some(3);
    source.bones[3].parent = None;
    let s = source.compile().unwrap();
    assert_eq!(s.order, vec![3, 1, 2, 0]);
}
#[test]
fn coordinate_presets_convert_points_rotations_units_and_reflection() {
    near(
        Coordinates::preset("blender")
            .unwrap()
            .point(Vec3::Z)
            .unwrap(),
        Vec3::Y,
    );
    near(
        Coordinates::preset("unity")
            .unwrap()
            .point(Vec3::Z)
            .unwrap(),
        -Vec3::Z,
    );
    near(
        Coordinates::preset("unreal")
            .unwrap()
            .point(Vec3::new(0., 0., 100.))
            .unwrap(),
        Vec3::Y,
    );
    for name in ["gltf", "blender", "unity", "unreal"] {
        let c = Coordinates::preset(name).unwrap();
        let q = Quat::from_rotation_y(0.7);
        let p = Vec3::new(0.2, 0.7, 1.1);
        near(
            c.point(q * p).unwrap(),
            c.rotation(q).unwrap() * c.point(p).unwrap(),
        );
    }
    let mut invalid = Coordinates::default();
    invalid.basis[0] = [2., 0., 0.];
    assert!(invalid.matrix().is_err());
}
#[test]
fn clips_interpolate_step_linear_cubic_and_antipodal_rotations() {
    let s = chain();
    let mut track = Track {
        bone: "b0".into(),
        property: Property::Translation,
        interpolation: Interpolation::Linear,
        times: vec![0., 1.],
        values: vec![Vec4::ZERO, Vec3::X.extend(0.)],
    };
    near(track.sample(0.25).truncate(), Vec3::X * 0.25);
    track.interpolation = Interpolation::Step;
    near(track.sample(0.5).truncate(), Vec3::ZERO);
    track.interpolation = Interpolation::CubicSpline;
    track.values = vec![
        Vec4::ZERO,
        Vec4::ZERO,
        Vec3::X.extend(0.),
        Vec3::X.extend(0.),
        Vec3::X.extend(0.),
        Vec4::ZERO,
    ];
    near(track.sample(0.5).truncate(), Vec3::X * 0.5);
    track.property = Property::Rotation;
    track.interpolation = Interpolation::Linear;
    track.values = vec![Vec4::W, -Vec4::W];
    assert!(Quat::from_array(track.sample(0.5).to_array()).abs_diff_eq(Quat::IDENTITY, 1e-5));
    let mut clip = Clip {
        id: "clip".into(),
        duration: 1.,
        tracks: vec![track],
        morphs: vec![],
    };
    let c = clip.compile(&s).unwrap();
    c.sample(&s, -3.5, true).unwrap();
    clip.tracks[0].times = vec![1., 0.];
    assert!(clip.compile(&s).is_err());
}
#[test]
fn linear_sdef_and_dual_quaternion_preserve_bind_pose_and_rigid_translation() {
    let s = chain();
    let mut a = asset(s);
    a.validate().unwrap();
    let mut p = a.skeleton.rest_pose();
    for mode in [Skinning::Linear, Skinning::Auto, Skinning::DualQuaternion] {
        near(
            deform(&a, &p, mode).unwrap()[0].position,
            a.vertices[0].position,
        );
    }
    a.vertices[0].sdef = Some(Sdef {
        c: Vec3::new(0.3, 0.2, 0.),
        r0: Vec3::X,
        r1: Vec3::Y,
    });
    near(
        deform(&a, &p, Skinning::Auto).unwrap()[0].position,
        a.vertices[0].position,
    );
    p.local[0].translation = Vec3::new(2., 3., 4.);
    for mode in [Skinning::Linear, Skinning::Auto, Skinning::DualQuaternion] {
        near(
            deform(&a, &p, mode).unwrap()[0].position,
            a.vertices[0].position + Vec3::new(2., 3., 4.),
        );
    }
}
#[test]
fn skinning_uses_inverse_transpose_normals_under_nonuniform_scale() {
    let mut a = asset(chain());
    a.vertices[0].normal = Vec3::new(1., 1., 0.).normalize();
    a.vertices[0].weights = [1., 0., 0., 0.];
    let mut p = a.skeleton.rest_pose();
    p.local[0].scale = Vec3::new(2., 1., 1.);
    let v = deform(&a, &p, Skinning::Linear).unwrap()[0];
    near(v.normal, Vec3::new(0.5, 1., 0.).normalize());
}
#[test]
fn twist_fractions_are_absolute_avoid_double_twist_and_preserve_end_rotation() {
    let s = chain();
    let mut p = s.rest_pose();
    p.local[0].rotation = Quat::from_rotation_x(2.);
    let old = s.globals(&p).unwrap()[3].to_scale_rotation_translation().1;
    let config = Twist {
        driver: "b0".into(),
        axis: Vec3::X,
        driver_fraction: 0.,
        bones: vec![
            TwistBone {
                bone: "b1".into(),
                fraction: 0.5,
            },
            TwistBone {
                bone: "b2".into(),
                fraction: 0.75,
            },
        ],
        preserve: vec!["b3".into()],
        ..Default::default()
    };
    config.compile(&s).unwrap().apply(&s, &mut p).unwrap();
    let g = s.globals(&p).unwrap();
    for (i, angle) in [(0, 0.), (1, 1.), (2, 1.5)] {
        assert!(g[i]
            .to_scale_rotation_translation()
            .1
            .abs_diff_eq(Quat::from_rotation_x(angle), 1e-4));
    }
    assert!(g[3]
        .to_scale_rotation_translation()
        .1
        .abs_diff_eq(old, 1e-4));
    let mut off = config.clone();
    off.enabled = false;
    let original = json!(p);
    off.compile(&s).unwrap().apply(&s, &mut p).unwrap();
    assert_eq!(json!(p), original);
    let mut clamp = config;
    clamp.max_angle = 0.4;
    let mut p = s.rest_pose();
    p.local[0].rotation = Quat::from_rotation_x(2.);
    let angle = clamp.compile(&s).unwrap().apply(&s, &mut p).unwrap();
    assert!((angle - 0.4).abs() < 1e-5);
}
#[test]
fn two_bone_ik_uses_pole_preserves_lengths_and_reports_unreachable() {
    let s = chain();
    let mut p = s.rest_pose();
    let config = TwoBoneIk {
        root: "b0".into(),
        middle: "b1".into(),
        end: "b2".into(),
        target: Vec3::new(1., 1., 0.),
        pole: Vec3::Y,
        weight: 1.,
        end_rotation: None,
        socket: None,
        aim_only: false,
    };
    let result = config.compile(&s).unwrap().apply(&s, &mut p).unwrap();
    assert!(result.reachable && result.residual < 1e-4);
    let g = s.globals(&p).unwrap();
    near(g[2].w_axis.truncate(), config.target);
    assert!((g[0].w_axis.truncate().distance(g[1].w_axis.truncate()) - 1.).abs() < 1e-5);
    let mut far = config;
    far.target = Vec3::X * 10.;
    let r = far.compile(&s).unwrap().apply(&s, &mut p).unwrap();
    assert!(!r.reachable && r.residual > 7.9);
    far.weight = 0.;
    let before = json!(p);
    far.compile(&s).unwrap().apply(&s, &mut p).unwrap();
    assert_eq!(json!(p), before);
}

#[test]
fn aim_only_keeps_both_segments_straight_at_a_close_target() {
    let s = chain();
    let goal = Vec3::new(0.4, 0.4, 0.0);
    let ik = TwoBoneIk {
        root: s.source.bones[0].id.clone(),
        middle: s.source.bones[1].id.clone(),
        end: s.source.bones[2].id.clone(),
        target: goal,
        pole: Vec3::Z,
        weight: 1.0,
        end_rotation: None,
        socket: None,
        aim_only: true,
    }
    .compile(&s)
    .unwrap();
    let mut pose = s.rest_pose();
    let result = ik.apply(&s, &mut pose).unwrap();
    let globals = s.globals(&pose).unwrap();
    let [root, middle, end] = [0, 1, 2].map(|i| globals[i].w_axis.truncate());
    let direction = (goal - root).normalize();
    near(middle - root, direction);
    near(end - middle, direction);
    assert!(!result.reachable);
    assert!((result.residual - (2.0 - root.distance(goal))).abs() < 1e-5);
}
#[test]
fn retarget_respects_reference_frames_without_changing_limb_lengths() {
    let source = chain();
    let mut target = chain();
    target.source.bones[1].rest.rotation = Quat::from_rotation_z(0.4);
    target = target.source.compile().unwrap();
    target.rebind();
    let map = Profile {
        mapping: BTreeMap::from([
            ("LeftUpperArm".into(), "b0".into()),
            ("LeftLowerArm".into(), "b1".into()),
            ("LeftHand".into(), "b2".into()),
        ]),
        reference: BTreeMap::new(),
    };
    let rt = Retargeter::new(&source, &map, &target, &map, false).unwrap();
    let mut pose = source.rest_pose();
    pose.local[0].rotation = Quat::from_rotation_y(0.8);
    pose.local[1].rotation = Quat::from_rotation_x(0.3);
    let out = rt.apply(&pose, false).unwrap();
    let a = source.globals(&pose).unwrap();
    let b = target.globals(&out).unwrap();
    let expected = a[1].to_scale_rotation_translation().1
        * target.rest_global[1].to_scale_rotation_translation().1;
    assert!(b[1]
        .to_scale_rotation_translation()
        .1
        .abs_diff_eq(expected, 1e-4));
    for (i, t) in out.local.iter().enumerate() {
        near(t.translation, target.source.bones[i].rest.translation);
    }
}
#[test]
fn actual_blender_rigify_glb_maps_complete_humanoid_and_matches_evaluated_bones() {
    let a = import::load(
        &root().join("content/animation/rigify.glb"),
        &Default::default(),
    )
    .unwrap();
    let (profile, report) = auto_map(&a.skeleton);
    assert_eq!(report["missing_required"], json!([]));
    profile.compile(&a.skeleton, true).unwrap();
    assert!(a.vertices.len() > 1000);
    let expected: serde_json::Value = serde_json::from_slice(
        &std::fs::read(root().join("content/animation/rigify-expected.json")).unwrap(),
    )
    .unwrap();
    let clip = a.clips[0].compile(&a.skeleton).unwrap();
    let offset = clip
        .source
        .tracks
        .iter()
        .flat_map(|t| t.times.first().copied())
        .fold(f32::INFINITY, f32::min);
    let mut error = 0.0_f32;
    for sample in expected["expected"].as_array().unwrap() {
        let time = sample["seconds"].as_f64().unwrap() as f32 + offset;
        let pose = clip.sample(&a.skeleton, time, false).unwrap();
        let g = a.skeleton.globals(&pose).unwrap();
        for (id, value) in sample["positions"].as_object().unwrap() {
            let expected: Vec3 = serde_json::from_value(value.clone()).unwrap();
            error = error.max(
                g[a.skeleton.bone(id).unwrap()]
                    .w_axis
                    .truncate()
                    .distance(expected),
            );
        }
    }
    assert!(
        error < 0.001,
        "Blender evaluated-bone disagreement: {error} meters, key offset {offset}"
    );
}
#[test]
fn unity_bundle_roundtrip_converts_handedness_and_preserves_humanoid_mapping() {
    let glb = import::load(
        &root().join("content/animation/rigify.glb"),
        &Default::default(),
    )
    .unwrap();
    let (profile, _) = auto_map(&glb.skeleton);
    let c = Coordinates::preset("unity").unwrap();
    let mut skeleton = glb.skeleton.source.clone();
    for b in &mut skeleton.bones {
        b.rest = Trs::from_matrix(c.transform(b.rest.matrix()).unwrap()).unwrap();
        b.inverse_bind = c.transform(b.inverse_bind).unwrap();
    }
    let bundle = import::bundle::Bundle {
        version: 1,
        coordinates: c,
        skeleton,
        vertices: vec![],
        indices: vec![],
        materials: vec![],
        textures: vec![],
        clips: vec![],
        humanoid: profile,
    };
    let path = std::env::temp_dir().join(format!("axiom-unity-{}.axrig", std::process::id()));
    std::fs::write(&path, serde_json::to_vec(&bundle).unwrap()).unwrap();
    let imported = import::load(&path, &Default::default()).unwrap();
    std::fs::remove_file(path).unwrap();
    imported
        .humanoid
        .as_ref()
        .unwrap()
        .compile(&imported.skeleton, true)
        .unwrap();
    for (a, b) in glb
        .skeleton
        .rest_global
        .iter()
        .zip(&imported.skeleton.rest_global)
    {
        assert!(a.abs_diff_eq(*b, 1e-4));
    }
}
#[test]
fn malformed_assets_fail_recoverably_and_clip_queries_stay_compact() {
    let file = std::env::temp_dir().join(format!("axiom-bad-{}.pmx", std::process::id()));
    std::fs::write(&file, b"PMX \0\0").unwrap();
    assert!(import::load(&file, &Default::default()).is_err());
    std::fs::remove_file(file).unwrap();
    let a = import::load(
        &root().join("content/animation/rigify.glb"),
        &Default::default(),
    )
    .unwrap();
    assert!(serde_json::to_vec(&a.summary()).unwrap().len() < 4096);
}

#[test]
fn gltf_pbr_emissive_unlit_uv_transform_and_generated_tangents() {
    // Build a minimal valid binary GLB (single unskinned triangle with TEXCOORD_0, TEXCOORD_1,
    // KHR_materials_unlit, KHR_materials_emissive_strength, emissiveFactor, no TANGENT).
    let positions: [[f32; 3]; 3] = [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]];
    let normals: [[f32; 3]; 3] = [[0.0, 0.0, 1.0]; 3];
    let uv0: [[f32; 2]; 3] = [[0.0, 0.0], [1.0, 0.0], [0.0, 1.0]];
    let uv1: [[f32; 2]; 3] = [[0.1, 0.2], [0.8, 0.2], [0.1, 0.9]];
    let indices: [u16; 3] = [0, 1, 2];
    let mut bin = Vec::new();
    let push_f32s = |buf: &mut Vec<u8>, xs: &[f32]| {
        let off = buf.len();
        for f in xs {
            buf.extend_from_slice(&f.to_le_bytes());
        }
        (off, buf.len() - off)
    };
    let (p_off, p_len) = push_f32s(&mut bin, positions.as_flattened());
    let (n_off, n_len) = push_f32s(&mut bin, normals.as_flattened());
    let (u0_off, u0_len) = push_f32s(&mut bin, uv0.as_flattened());
    let (u1_off, u1_len) = push_f32s(&mut bin, uv1.as_flattened());
    let i_off = bin.len();
    for idx in indices {
        bin.extend_from_slice(&idx.to_le_bytes());
    }
    let i_len = bin.len() - i_off;
    while bin.len() % 4 != 0 {
        bin.push(0);
    }
    let json_val = serde_json::json!({
        "asset": { "version": "2.0" },
        "extensionsUsed": ["KHR_materials_unlit", "KHR_materials_emissive_strength"],
        "scene": 0,
        "scenes": [{ "nodes": [0] }],
        "nodes": [{ "name": "neon_sign", "mesh": 0 }],
        "meshes": [{
            "name": "sign",
            "primitives": [{
                "attributes": { "POSITION": 0, "NORMAL": 1, "TEXCOORD_0": 2, "TEXCOORD_1": 3 },
                "indices": 4,
                "material": 0
            }]
        }],
        "materials": [{
            "name": "neon",
            "pbrMetallicRoughness": {
                "baseColorFactor": [0.9, 0.2, 0.6, 1.0],
                "metallicFactor": 0.25,
                "roughnessFactor": 0.4
            },
            "emissiveFactor": [1.0, 0.3, 0.8],
            "extensions": {
                "KHR_materials_unlit": {},
                "KHR_materials_emissive_strength": { "emissiveStrength": 3.5 }
            }
        }],
        "buffers": [{ "byteLength": bin.len() }],
        "bufferViews": [
            { "buffer": 0, "byteOffset": p_off, "byteLength": p_len },
            { "buffer": 0, "byteOffset": n_off, "byteLength": n_len },
            { "buffer": 0, "byteOffset": u0_off, "byteLength": u0_len },
            { "buffer": 0, "byteOffset": u1_off, "byteLength": u1_len },
            { "buffer": 0, "byteOffset": i_off, "byteLength": i_len }
        ],
        "accessors": [
            { "bufferView": 0, "componentType": 5126, "count": 3, "type": "VEC3", "min": [0,0,0], "max": [1,1,0] },
            { "bufferView": 1, "componentType": 5126, "count": 3, "type": "VEC3" },
            { "bufferView": 2, "componentType": 5126, "count": 3, "type": "VEC2" },
            { "bufferView": 3, "componentType": 5126, "count": 3, "type": "VEC2" },
            { "bufferView": 4, "componentType": 5123, "count": 3, "type": "SCALAR" }
        ]
    });
    let load = |json_val: &serde_json::Value| {
        let mut json_bytes = serde_json::to_vec(json_val).unwrap();
        while !json_bytes.len().is_multiple_of(4) {
            json_bytes.push(b' ');
        }
        let total_len = 12 + 8 + json_bytes.len() + 8 + bin.len();
        let mut glb = Vec::with_capacity(total_len);
        glb.extend_from_slice(b"glTF");
        glb.extend_from_slice(&2u32.to_le_bytes());
        glb.extend_from_slice(&(total_len as u32).to_le_bytes());
        glb.extend_from_slice(&(json_bytes.len() as u32).to_le_bytes());
        glb.extend_from_slice(&0x4E4F534Au32.to_le_bytes());
        glb.extend_from_slice(&json_bytes);
        glb.extend_from_slice(&(bin.len() as u32).to_le_bytes());
        glb.extend_from_slice(&0x004E4942u32.to_le_bytes());
        glb.extend_from_slice(&bin);
        let path = std::env::temp_dir().join(format!("axiom-pbr-{}.glb", std::process::id()));
        std::fs::write(&path, &glb).unwrap();
        let asset = import::load(&path, &Default::default()).unwrap();
        std::fs::remove_file(&path).unwrap();
        asset
    };
    let asset = load(&json_val);
    // Without TEXCOORD_1 the importer copies UV0 and records that UV1 was not authored.
    let mut no_uv1 = json_val.clone();
    no_uv1["meshes"][0]["primitives"][0]["attributes"]
        .as_object_mut()
        .unwrap()
        .remove("TEXCOORD_1");
    let copied = load(&no_uv1);
    assert!(!copied.materials[0].pbr.has_uv1);
    assert_eq!(copied.vertices[0].uv1, copied.vertices[0].uv);

    assert!(!asset.has_skin, "static GLB must report has_skin == false");
    assert_eq!(asset.materials.len(), 1);
    let pbr = &asset.materials[0].pbr;
    assert!(pbr.unlit);
    assert!(pbr.has_uv1);
    assert!((pbr.emissive_strength - 3.5).abs() < 1e-4);
    assert!((pbr.emissive_factor[0] - 1.0).abs() < 1e-4);
    assert!(pbr.has_pbr_factors);
    assert!((pbr.metallic_factor - 0.25).abs() < 1e-4);
    assert!((pbr.roughness_factor - 0.4).abs() < 1e-4);
    assert_eq!(asset.vertices.len(), 3);
    assert!((asset.vertices[0].uv1.x - 0.1).abs() < 1e-4);
    // Auto-generated tangent along +X for triangle in XY plane with UV aligned to XY.
    let t = asset.vertices[0].tangent;
    assert!(t.iter().all(|v| v.is_finite()));
    assert!((t[0] - 1.0).abs() < 1e-3 && t[3].abs() > 0.5, "{t:?}");
}

#[test]
fn gltf_per_texture_uv_sets_and_independent_transforms() {
    // 1x1 white PNG encoded inline so texture slots resolve cleanly.
    let mut png_bytes = Vec::new();
    {
        let img = image::RgbaImage::from_pixel(1, 1, image::Rgba([255, 255, 255, 255]));
        let mut cursor = std::io::Cursor::new(&mut png_bytes);
        img.write_to(&mut cursor, image::ImageFormat::Png).unwrap();
    }
    let positions: [[f32; 3]; 3] = [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]];
    let normals: [[f32; 3]; 3] = [[0.0, 0.0, 1.0]; 3];
    let uv0: [[f32; 2]; 3] = [[0.0, 0.0], [1.0, 0.0], [0.0, 1.0]];
    let uv1: [[f32; 2]; 3] = [[0.2, 0.2], [0.8, 0.2], [0.2, 0.8]];
    let indices: [u16; 3] = [0, 1, 2];
    let mut bin = Vec::new();
    let push_f32s = |buf: &mut Vec<u8>, xs: &[f32]| {
        let off = buf.len();
        for f in xs {
            buf.extend_from_slice(&f.to_le_bytes());
        }
        (off, buf.len() - off)
    };
    let (p_off, p_len) = push_f32s(&mut bin, positions.as_flattened());
    let (n_off, n_len) = push_f32s(&mut bin, normals.as_flattened());
    let (u0_off, u0_len) = push_f32s(&mut bin, uv0.as_flattened());
    let (u1_off, u1_len) = push_f32s(&mut bin, uv1.as_flattened());
    let i_off = bin.len();
    for idx in indices {
        bin.extend_from_slice(&idx.to_le_bytes());
    }
    let i_len = bin.len() - i_off;
    while !bin.len().is_multiple_of(4) {
        bin.push(0);
    }
    let img_off = bin.len();
    bin.extend_from_slice(&png_bytes);
    let img_len = bin.len() - img_off;
    while !bin.len().is_multiple_of(4) {
        bin.push(0);
    }
    let json_val = serde_json::json!({
        "asset": { "version": "2.0" },
        "extensionsUsed": ["KHR_texture_transform"],
        "scene": 0,
        "scenes": [{ "nodes": [0] }],
        "nodes": [{ "name": "panel", "mesh": 0 }],
        "images": [{ "bufferView": 5, "mimeType": "image/png" }],
        "textures": [{ "source": 0 }],
        "meshes": [{
            "name": "panel",
            "primitives": [{
                "attributes": { "POSITION": 0, "NORMAL": 1, "TEXCOORD_0": 2, "TEXCOORD_1": 3 },
                "indices": 4,
                "material": 0
            }]
        }],
        "materials": [{
            "name": "multi_uv",
            "pbrMetallicRoughness": {
                "baseColorTexture": {
                    "index": 0,
                    "texCoord": 0,
                    "extensions": { "KHR_texture_transform": { "offset": [0.1, 0.2], "scale": [2.0, 3.0] } }
                },
                "metallicRoughnessTexture": {
                    "index": 0,
                    "texCoord": 0,
                    "extensions": { "KHR_texture_transform": { "scale": [5.0, 5.0] } }
                }
            },
            "normalTexture": {
                "index": 0,
                "texCoord": 0,
                "extensions": { "KHR_texture_transform": { "scale": [4.0, 4.0], "rotation": 0.5 } }
            },
            "occlusionTexture": {
                "index": 0,
                "texCoord": 1,
                "extensions": { "KHR_texture_transform": { "offset": [0.25, 0.0] } }
            },
            "emissiveTexture": {
                "index": 0,
                "texCoord": 0,
                "extensions": { "KHR_texture_transform": { "texCoord": 1, "scale": [0.5, 0.5] } }
            },
            "emissiveFactor": [1.0, 1.0, 1.0]
        }],
        "buffers": [{ "byteLength": bin.len() }],
        "bufferViews": [
            { "buffer": 0, "byteOffset": p_off, "byteLength": p_len },
            { "buffer": 0, "byteOffset": n_off, "byteLength": n_len },
            { "buffer": 0, "byteOffset": u0_off, "byteLength": u0_len },
            { "buffer": 0, "byteOffset": u1_off, "byteLength": u1_len },
            { "buffer": 0, "byteOffset": i_off, "byteLength": i_len },
            { "buffer": 0, "byteOffset": img_off, "byteLength": img_len }
        ],
        "accessors": [
            { "bufferView": 0, "componentType": 5126, "count": 3, "type": "VEC3", "min": [0,0,0], "max": [1,1,0] },
            { "bufferView": 1, "componentType": 5126, "count": 3, "type": "VEC3" },
            { "bufferView": 2, "componentType": 5126, "count": 3, "type": "VEC2" },
            { "bufferView": 3, "componentType": 5126, "count": 3, "type": "VEC2" },
            { "bufferView": 4, "componentType": 5123, "count": 3, "type": "SCALAR" }
        ]
    });
    let mut json_bytes = serde_json::to_vec(&json_val).unwrap();
    while !json_bytes.len().is_multiple_of(4) {
        json_bytes.push(b' ');
    }
    let total_len = 12 + 8 + json_bytes.len() + 8 + bin.len();
    let mut glb = Vec::with_capacity(total_len);
    glb.extend_from_slice(b"glTF");
    glb.extend_from_slice(&2u32.to_le_bytes());
    glb.extend_from_slice(&(total_len as u32).to_le_bytes());
    glb.extend_from_slice(&(json_bytes.len() as u32).to_le_bytes());
    glb.extend_from_slice(&0x4E4F534Au32.to_le_bytes());
    glb.extend_from_slice(&json_bytes);
    glb.extend_from_slice(&(bin.len() as u32).to_le_bytes());
    glb.extend_from_slice(&0x004E4942u32.to_le_bytes());
    glb.extend_from_slice(&bin);

    let path = std::env::temp_dir().join(format!("axiom-multi-uv-{}.glb", std::process::id()));
    std::fs::write(&path, &glb).unwrap();
    let asset = import::load(&path, &Default::default()).unwrap();
    std::fs::remove_file(&path).unwrap();

    let pbr = &asset.materials[0].pbr;
    assert!(pbr.any_uv_transform());
    assert!(pbr.uses_uv1());
    assert_eq!(pbr.uv_transform.tex_coord, 0);
    assert!((pbr.uv_transform.scale[0] - 2.0).abs() < 1e-4);
    assert!((pbr.uv_normal.scale[0] - 4.0).abs() < 1e-4);
    assert!((pbr.uv_normal.rotation - 0.5).abs() < 1e-4);
    assert!((pbr.uv_mr.scale[0] - 5.0).abs() < 1e-4);
    assert_eq!(pbr.uv_ao.tex_coord, 1);
    assert!((pbr.uv_ao.offset[0] - 0.25).abs() < 1e-4);
    assert_eq!(pbr.uv_emissive.tex_coord, 1);
    assert!((pbr.uv_emissive.scale[0] - 0.5).abs() < 1e-4);
}

#[test]
fn gltf_malformed_raw_texture_transform_is_rejected() {
    let mut png_bytes = Vec::new();
    {
        let img = image::RgbaImage::from_pixel(1, 1, image::Rgba([128, 128, 255, 255]));
        let mut cursor = std::io::Cursor::new(&mut png_bytes);
        img.write_to(&mut cursor, image::ImageFormat::Png).unwrap();
    }
    let positions: [[f32; 3]; 3] = [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]];
    let normals: [[f32; 3]; 3] = [[0.0, 0.0, 1.0]; 3];
    let uv0: [[f32; 2]; 3] = [[0.0, 0.0], [1.0, 0.0], [0.0, 1.0]];
    let indices: [u16; 3] = [0, 1, 2];
    let mut bin = Vec::new();
    let p_off = bin.len();
    for p in positions {
        for v in p {
            bin.extend_from_slice(&v.to_le_bytes());
        }
    }
    let p_len = bin.len() - p_off;
    let n_off = bin.len();
    for n in normals {
        for v in n {
            bin.extend_from_slice(&v.to_le_bytes());
        }
    }
    let n_len = bin.len() - n_off;
    let u0_off = bin.len();
    for u in uv0 {
        for v in u {
            bin.extend_from_slice(&v.to_le_bytes());
        }
    }
    let u0_len = bin.len() - u0_off;
    let i_off = bin.len();
    for i in indices {
        bin.extend_from_slice(&i.to_le_bytes());
    }
    let i_len = bin.len() - i_off;
    while !bin.len().is_multiple_of(4) {
        bin.push(0);
    }
    let img_off = bin.len();
    bin.extend_from_slice(&png_bytes);
    let img_len = bin.len() - img_off;
    while !bin.len().is_multiple_of(4) {
        bin.push(0);
    }

    let bad_cases = [
        ("non_object", serde_json::json!(123)),
        ("short_offset", serde_json::json!({ "offset": [0.5] })),
        ("bad_scale", serde_json::json!({ "scale": ["x", 1.0] })),
        (
            "u64_wrap_texcoord",
            serde_json::json!({ "texCoord": 4294967296u64 }),
        ),
    ];
    for (tag, bad_ext) in bad_cases {
        let json_val = serde_json::json!({
            "asset": { "version": "2.0" },
            "extensionsUsed": ["KHR_texture_transform"],
            "scene": 0,
            "scenes": [{ "nodes": [0] }],
            "nodes": [{ "name": "panel", "mesh": 0 }],
            "images": [{ "bufferView": 4, "mimeType": "image/png" }],
            "textures": [{ "source": 0 }],
            "meshes": [{
                "name": "panel",
                "primitives": [{
                    "attributes": { "POSITION": 0, "NORMAL": 1, "TEXCOORD_0": 2 },
                    "indices": 3,
                    "material": 0
                }]
            }],
            "materials": [{
                "name": "bad_mat",
                "normalTexture": {
                    "index": 0,
                    "texCoord": 0,
                    "extensions": { "KHR_texture_transform": bad_ext }
                }
            }],
            "buffers": [{ "byteLength": bin.len() }],
            "bufferViews": [
                { "buffer": 0, "byteOffset": p_off, "byteLength": p_len },
                { "buffer": 0, "byteOffset": n_off, "byteLength": n_len },
                { "buffer": 0, "byteOffset": u0_off, "byteLength": u0_len },
                { "buffer": 0, "byteOffset": i_off, "byteLength": i_len },
                { "buffer": 0, "byteOffset": img_off, "byteLength": img_len }
            ],
            "accessors": [
                { "bufferView": 0, "componentType": 5126, "count": 3, "type": "VEC3", "min": [0,0,0], "max": [1,1,0] },
                { "bufferView": 1, "componentType": 5126, "count": 3, "type": "VEC3" },
                { "bufferView": 2, "componentType": 5126, "count": 3, "type": "VEC2" },
                { "bufferView": 3, "componentType": 5123, "count": 3, "type": "SCALAR" }
            ]
        });
        let mut json_bytes = serde_json::to_vec(&json_val).unwrap();
        while !json_bytes.len().is_multiple_of(4) {
            json_bytes.push(b' ');
        }
        let total_len = 12 + 8 + json_bytes.len() + 8 + bin.len();
        let mut glb = Vec::with_capacity(total_len);
        glb.extend_from_slice(b"glTF");
        glb.extend_from_slice(&2u32.to_le_bytes());
        glb.extend_from_slice(&(total_len as u32).to_le_bytes());
        glb.extend_from_slice(&(json_bytes.len() as u32).to_le_bytes());
        glb.extend_from_slice(&0x4E4F534Au32.to_le_bytes());
        glb.extend_from_slice(&json_bytes);
        glb.extend_from_slice(&(bin.len() as u32).to_le_bytes());
        glb.extend_from_slice(&0x004E4942u32.to_le_bytes());
        glb.extend_from_slice(&bin);

        let path =
            std::env::temp_dir().join(format!("axiom-bad-xform-{tag}-{}.glb", std::process::id()));
        std::fs::write(&path, &glb).unwrap();
        let res = import::load(&path, &Default::default());
        std::fs::remove_file(&path).unwrap();
        assert!(
            res.is_err(),
            "malformed normalTexture KHR_texture_transform ({tag}) must be rejected"
        );
    }
}
