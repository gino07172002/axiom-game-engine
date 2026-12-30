//! Whole bakes of small packages, against light that can be worked out by hand.
use axiom_bake::{bake_package, job::Job, Run};
use axiom_runtime::standard_registry;
use base64::Engine;
use glam::{Quat, Vec2, Vec3};
use serde_json::{json, Value};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU32, Ordering},
};

struct Lab(PathBuf);

impl Drop for Lab {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn plane(id: &str, position: [f32; 3], rotation: [f32; 4], half: [f32; 2]) -> Value {
    json!({"id": id, "components": {
        "core.transform": {"position": position, "rotation": rotation, "scale": [half[0], 1, half[1]]},
        "render.geometry": {"shape": "plane", "segments": 4, "rings": 4}
    }})
}
fn floor() -> Value {
    plane("floor", [0.0; 3], [0.0, 0.0, 0.0, 1.0], [2.0, 2.0])
}
fn cube(id: &str, position: [f32; 3], scale: [f32; 3]) -> Value {
    json!({"id": id, "components": {
        "core.transform": {"position": position, "scale": scale},
        "render.mesh": {"parts": [{"color": [0.5, 0.5, 0.5]}]}
    }})
}
fn lamp(id: &str, position: [f32; 3], light: Value) -> Value {
    json!({"id": id, "components": {"core.transform": {"position": position}, "render.light": light}})
}

struct Image {
    width: u32,
    pixels: Vec<Vec3>,
}

impl Lab {
    fn new(ambient: f32, entities: Vec<Value>) -> Self {
        static COUNT: AtomicU32 = AtomicU32::new(0);
        let n = COUNT.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!("axiom-bake-{}-{n}", std::process::id()));
        let lab = Self(root);
        fs::create_dir_all(lab.pack()).unwrap();
        let manifest = json!({"id": "bake.lab", "version": 1, "world": "world.json",
            "capabilities": {"core": 1, "render": 1, "physics": 1}});
        fs::write(lab.pack().join("manifest.json"), manifest.to_string()).unwrap();
        lab.write(&json!({
            "schema_version": 2, "id": "bake-lab", "title": "Bake Lab",
            "capabilities": {"core": 1, "render": 1, "physics": 1},
            "systems": ["geometry.prepare", "static_mesh.prepare", "physics.step"],
            "resources": {"render.environment": {"ambient":
                {"mode": "color", "color": [ambient, ambient, ambient]}}},
            "entities": entities,
        }));
        lab
    }
    fn pack(&self) -> PathBuf {
        self.0.join("pack")
    }
    fn write(&self, world: &Value) {
        fs::write(self.pack().join("world.json"), world.to_string()).unwrap();
    }
    fn world(folder: &Path) -> Value {
        serde_json::from_str(&fs::read_to_string(folder.join("world.json")).unwrap()).unwrap()
    }
    fn try_bake(&self, job: Value, out: &str, threads: usize) -> Result<Value, String> {
        let run = Run {
            threads,
            cache: None,
            progress: &|_, _| true,
        };
        self.run(job, out, &run)
    }
    fn run(&self, job: Value, out: &str, run: &Run) -> Result<Value, String> {
        let mut all = json!({"targets": ["floor"], "texels_per_meter": 4, "samples": 32,
            "denoise": false});
        axiom_core::merge_json(&mut all, &job);
        let job = Job::parse(&all.to_string()).map_err(|e| format!("{e:#}"))?;
        let registry = standard_registry();
        let out = self.0.join(out);
        bake_package(&self.pack(), &job, &out, &registry, run).map_err(|e| format!("{e:#}"))
    }
    fn bake(&self, job: Value) -> Value {
        self.try_bake(job, "out", 4).unwrap()
    }
    fn image(&self) -> Image {
        self.image_of("out")
    }
    fn image_of(&self, out: &str) -> Image {
        let bytes = fs::read(self.0.join(out).join("lightmaps/light.hdr")).unwrap();
        let decoder = image::codecs::hdr::HdrDecoder::new(std::io::Cursor::new(bytes)).unwrap();
        let width = decoder.metadata().width;
        let image = image::DynamicImage::from_decoder(decoder)
            .unwrap()
            .into_rgb32f();
        let pixels = image.pixels().map(|p| Vec3::from_array(p.0)).collect();
        Image { width, pixels }
    }
}

impl Image {
    /// The texel of the floor (`rect` of the report) nearest to x, z.
    fn floor(&self, report: &Value, x: f32, z: f32) -> Vec3 {
        let rect = |i: usize| report["targets"][0]["rect"][i].as_u64().unwrap() as f32;
        let u = rect(0) + (x / 4.0 + 0.5) * (rect(2) - 1.0);
        let v = rect(1) + (z / 4.0 + 0.5) * (rect(3) - 1.0);
        self.pixels[(v.round() as u32 * self.width + u.round() as u32) as usize]
    }
}

fn sky() -> Value {
    json!([{"map": "light", "environment": true}])
}
fn direct() -> Value {
    json!([{"map": "light", "lights": ["lamp"], "direct": true}])
}

#[test]
fn an_open_floor_gets_the_ambient_light_and_the_source_stays() {
    let lab = Lab::new(0.35, vec![floor()]);
    let before = fs::read(lab.pack().join("world.json")).unwrap();
    let report = lab.bake(json!({"layers": sky()}));
    let target = &report["targets"][0];
    // 4 m at 4 texels per meter, and one more: the edges are texel centres.
    assert_eq!(target["rect"][2], 17);
    assert_eq!(
        (&target["texels"], &target["inside"]),
        (&json!(289), &json!(0))
    );
    let image = lab.image();
    for (i, light) in image.pixels.iter().enumerate() {
        let (x, y) = (i as u32 % image.width, i as u32 / image.width);
        // The floor and one texel around it.
        if x < 19 && y < 19 {
            assert!(
                (*light - 0.35).abs().max_element() < 2e-3,
                "{x} {y}: {light}"
            );
        }
    }
    assert_eq!(fs::read(lab.pack().join("world.json")).unwrap(), before);
    assert!(!lab.pack().join("lightmaps").exists());
    let world = Lab::world(&lab.0.join("out"));
    let maps = &world["resources"]["render.lightmaps"]["maps"];
    assert_eq!(maps["light"]["path"], "lightmaps/light.hdr");
    assert_eq!(
        world["entities"][0]["components"]["render.lightmap"]["map"],
        "light"
    );
    let names: Vec<_> = fs::read_dir(&lab.0)
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert_eq!(names.len(), 2, "{names:?}");
}

#[test]
fn direct_light_is_that_of_the_engine_with_shadows() {
    let light = json!({"kind": "point", "range": 6, "intensity": 2, "color": [1, 0.5, 0.25]});
    let shade = cube("shade", [-0.9, 1.0, 0.0], [0.6, 0.1, 0.6]);
    let lab = Lab::new(
        0.0,
        vec![floor(), lamp("lamp", [0.0, 2.0, 0.0], light), shade],
    );
    let report = lab.bake(json!({"layers": direct(), "bounces": 0}));
    // The lamp is off for it now.
    assert_eq!(
        report["without_light"],
        json!({"count": 1, "first": ["shade"]})
    );
    let image = lab.image();
    for (x, z) in [(0.0f32, 0.0f32), (1.0, 0.5), (2.0, 2.0), (1.5, -1.0)] {
        let distance = Vec3::new(x, 2.0, z).length();
        let expected = 2.0 * (1.0 - distance / 6.0).powi(2) * 2.0 / distance;
        let seen = image.floor(&report, x, z);
        let color = Vec3::new(1.0, 0.5, 0.25) * expected;
        assert!(
            (seen - color).abs().max_element() < 0.01,
            "{x} {z}: {seen} {color}"
        );
    }
    // The shade is half way up: its shadow is twice as large and twice as far.
    assert_eq!(image.floor(&report, -1.75, 0.0), Vec3::ZERO);
    assert!(image.floor(&report, -1.75, 1.5).x > 0.1);
    // The lamp must not light the floor again.
    let world = Lab::world(&lab.0.join("out"));
    assert_eq!(
        world["entities"][1]["components"]["render.light"]["enabled"],
        false
    );
    assert_eq!(
        world["entities"][1]["components"]["render.light"]["range"],
        6
    );
}

#[test]
fn a_bulb_does_not_stand_in_its_own_light() {
    let lit = |radius: f32| {
        let light = json!({"kind": "point", "range": 6, "source_radius": radius});
        let bulb = cube("bulb", [0.0, 2.0, 0.0], [0.2, 0.2, 0.2]);
        let lab = Lab::new(
            0.0,
            vec![floor(), lamp("lamp", [0.0, 2.0, 0.0], light), bulb],
        );
        let report = lab.bake(json!({"layers": direct(), "bounces": 0}));
        lab.image().floor(&report, 0.0, 0.0).x
    };
    assert!(lit(0.3) > 0.1);
    assert_eq!(lit(0.02), 0.0);
}

/// The outermost texels of the floor lie exactly below the wall.
#[test]
fn no_light_comes_in_where_a_wall_meets_the_floor() {
    let half = std::f32::consts::FRAC_1_SQRT_2;
    let wall = plane(
        "wall",
        [-2.0, 2.0, 0.0],
        [0.0, 0.0, -half, half],
        [2.0, 4.0],
    );
    let mut sun = lamp("lamp", [0.0; 3], json!({"kind": "directional"}));
    let turn = Quat::from_rotation_arc(Vec3::NEG_Z, Vec3::new(1.0, -1.0, 0.0).normalize());
    sun["components"]["core.transform"]["rotation"] = json!(turn.to_array());
    let lab = Lab::new(0.0, vec![floor(), wall, sun]);
    let report = lab.bake(json!({"layers": direct(), "bounces": 0}));
    let image = lab.image();
    for step in 0..=16 {
        let z = step as f32 * 0.25 - 2.0;
        assert_eq!(image.floor(&report, -2.0, z), Vec3::ZERO, "{z}");
    }
}

#[test]
fn a_sun_that_is_baked_stays_dark() {
    let mut sun = lamp(
        "lamp",
        [0.0, 5.0, 0.0],
        json!({"kind": "directional", "intensity": 0.8}),
    );
    // Along -Y.
    sun["components"]["core.transform"]["rotation"] = json!([-0.707_106_77, 0, 0, 0.707_106_77]);
    let lab = Lab::new(0.0, vec![floor(), sun]);
    let report = lab.bake(json!({"layers": direct(), "bounces": 0}));
    let light = lab.image().floor(&report, 0.5, 0.5);
    assert!((light - 0.8).abs().max_element() < 5e-3, "{light}");
    let world = Lab::world(&lab.0.join("out"));
    let sun = &world["entities"][1]["components"]["render.light"];
    // Without any directional light on, the engine would put its own sun there.
    assert_eq!(
        (&sun["intensity"], &sun["enabled"]),
        (&json!(0), &Value::Null)
    );
}

/// A white wall next to a white floor, in light from all around: what the wall keeps from the
/// floor it gives back.
#[test]
fn white_surfaces_give_back_the_light_they_keep_out() {
    let half = std::f32::consts::FRAC_1_SQRT_2;
    let wall = plane(
        "wall",
        [-2.0, 2.0, 0.0],
        [0.0, 0.0, -half, half],
        [2.0, 2.0],
    );
    let lab = Lab::new(0.5, vec![floor(), wall]);
    let near = |bounces: u32| {
        let _ = fs::remove_dir_all(lab.0.join("out"));
        let report = lab.bake(json!({"layers": sky(), "bounces": bounces, "samples": 1024}));
        let image = lab.image();
        [-1.75, 1.75].map(|x| image.floor(&report, x, 0.0).x)
    };
    let [close, far] = near(0);
    assert!(close < 0.32 && far > 0.45 && far < 0.5, "{close} {far}");
    let [close, far] = near(16);
    assert!(
        (close - 0.5).abs() < 0.01 && (far - 0.5).abs() < 0.01,
        "{close} {far}"
    );
}

/// The lamp lights the box beside the floor, and only that lights the floor.
#[test]
fn a_lamp_that_stays_on_leaves_its_reflected_light_only() {
    let light = json!({"kind": "point", "range": 6, "intensity": 3});
    let mut side = cube("side", [1.5, 1.0, 0.0], [0.2, 2.0, 3.0]);
    side["components"]["render.mesh"]["parts"][0]["color"] = json!([0.8, 0.4, 0.0]);
    let lab = Lab::new(
        0.0,
        vec![floor(), lamp("lamp", [0.0, 1.5, 0.0], light), side],
    );
    let layers = json!([{"map": "light", "lights": ["lamp"]}]);
    let report = lab.bake(json!({"layers": layers, "bounces": 1, "samples": 256}));
    let image = lab.image();
    let (near, far) = (
        image.floor(&report, 1.0, 0.0).x,
        image.floor(&report, -1.75, 0.0).x,
    );
    assert!(near > 0.03 && far > 0.0 && near > far * 3.0, "{near} {far}");
    // In the color of the box.
    let color = image.floor(&report, 1.0, 0.0);
    assert!(
        (color.y / color.x - 0.5).abs() < 0.02 && color.z == 0.0,
        "{color}"
    );
    let world = Lab::world(&lab.0.join("out"));
    assert_eq!(world["entities"][1], Lab::world(&lab.pack())["entities"][1]);
}

#[test]
fn what_is_inside_of_a_box_gets_the_light_beside_it() {
    let lab = Lab::new(
        0.4,
        vec![floor(), cube("box", [0.0, 0.2, 0.0], [1.0, 0.5, 1.0])],
    );
    let report = lab.bake(json!({"layers": sky(), "samples": 128}));
    // 0.25 m apart, up to 0.5 m from the middle: on the edges they may count as either.
    let inside = report["targets"][0]["inside"].as_u64().unwrap();
    assert!((9..=25).contains(&inside), "{inside}");
    let image = lab.image();
    let (middle, beside) = (
        image.floor(&report, 0.0, 0.0).x,
        image.floor(&report, 0.75, 0.0).x,
    );
    assert!(middle > beside * 0.5 && beside > 0.15, "{middle} {beside}");
}

#[test]
fn what_moves_or_is_left_out_keeps_no_light_away() {
    let lid = || cube("lid", [0.0, 0.5, 0.0], [4.0, 0.1, 4.0]);
    let middle = |entities, exclude: Value| {
        let lab = Lab::new(0.4, entities);
        let report = lab.bake(json!({"layers": sky(), "bounces": 0, "exclude": exclude}));
        lab.image().floor(&report, 0.0, 0.0).x
    };
    assert!(middle(vec![floor(), lid()], json!([])) < 0.1);
    assert!(middle(vec![floor(), lid()], json!(["li*"])) > 0.39);
    let mut crate_lid = lid();
    crate_lid["components"]["physics.body"] = json!({"mass": 2});
    crate_lid["components"]["physics.collider"] =
        json!({"shape": {"shape": "box", "half_extents": [0.5, 0.5, 0.5]}});
    assert!(middle(vec![floor(), crate_lid], json!([])) > 0.39);
}

#[test]
fn any_number_of_threads_makes_the_same_package() {
    let light = json!({"kind": "point", "range": 6});
    let entities = vec![
        floor(),
        lamp("lamp", [0.0, 2.0, 0.0], light),
        cube("box", [0.7, 0.5, 0.0], [0.5, 1.0, 0.5]),
    ];
    let lab = Lab::new(0.2, entities);
    let layers = json!([{"map": "light", "environment": true, "lights": ["lamp"], "direct": true}]);
    let read = |out: &str, threads| {
        lab.try_bake(json!({"layers": layers, "denoise": true}), out, threads)
            .unwrap();
        ["world.json", "lightmaps/light.hdr"].map(|f| fs::read(lab.0.join(out).join(f)).unwrap())
    };
    assert!(read("one", 1) == read("many", 7));
}

#[test]
fn a_bake_that_cannot_work_writes_nothing() {
    let light = json!({"kind": "point", "range": 6});
    let mut other = plane("other", [9.0, 0.0, 0.0], [0.0, 0.0, 0.0, 1.0], [1.0, 1.0]);
    other["components"]["render.lightmap"] = json!({"map": "old"});
    let lab = Lab::new(
        0.2,
        vec![floor(), lamp("lamp", [0.0, 2.0, 0.0], light), other],
    );
    let mut world = Lab::world(&lab.pack());
    world["resources"]["render.lightmaps"] = json!({"maps": {"old": {"path": "old.hdr"}}});
    lab.write(&world);
    fs::write(
        lab.pack().join("old.hdr"),
        "#?RADIANCE\nFORMAT=32-bit_rle_rgbe\n\n-Y 1 +X 1\n\0\0\0\0",
    )
    .unwrap();
    let refused = |job: Value, out: &str| lab.try_bake(job, out, 2).unwrap_err();
    for (job, error) in [
        (
            json!({"layers": sky(), "targets": ["lamp"]}),
            "render.static_mesh or render.geometry",
        ),
        (
            json!({"layers": [{"map": "light", "lights": ["lam"]}]}),
            "render.light that is on",
        ),
        (
            json!({"layers": [{"map": "old", "environment": true}]}),
            "is not a target",
        ),
        (
            json!({"layers": sky(), "texels_per_meter": 900}),
            "lower texels_per_meter",
        ),
    ] {
        let said = refused(job.clone(), "out");
        assert!(said.contains(error), "{job}: {said}");
    }
    assert!(refused(json!({"layers": sky()}), "pack").contains("exists already"));
    assert!(refused(json!({"layers": sky()}), "pack/out").contains("inside of the package"));
    assert_eq!(fs::read_dir(&lab.0).unwrap().count(), 1);

    let mut world = Lab::world(&lab.pack());
    world["resources"] = json!({});
    world["entities"].as_array_mut().unwrap().truncate(2);
    lab.write(&world);
    assert!(refused(json!({"layers": sky()}), "out").contains("does not author its lighting"));
}

/// A box of 1 m whose corners are repeated for each side, without TEXCOORD_1.
fn box_model() -> Value {
    let (mut positions, mut normals, mut indices) = (vec![], vec![], vec![]);
    for axis in 0..3 {
        for side in [-1.0f32, 1.0] {
            let mut n = Vec3::ZERO;
            n[axis] = side;
            let mut u = Vec3::ZERO;
            u[(axis + 1) % 3] = 0.5;
            let v = n.cross(u);
            let first = (positions.len() / 3) as u16;
            for p in [-u - v, u - v, u + v, v - u] {
                positions.extend((p + n * 0.5).to_array());
                normals.extend(n.to_array());
            }
            indices.extend([0, 1, 2, 0, 2, 3].map(|i| first + i));
        }
    }
    let mut data: Vec<u8> = vec![];
    data.extend(
        positions
            .iter()
            .chain(&normals)
            .flat_map(|v| v.to_le_bytes()),
    );
    data.extend(indices.iter().flat_map(|v: &u16| v.to_le_bytes()));
    let text = base64::engine::general_purpose::STANDARD.encode(&data);
    json!({
        "asset": {"version": "2.0"},
        "buffers": [{"byteLength": data.len(), "uri": format!("data:application/octet-stream;base64,{text}")}],
        "bufferViews": [{"buffer": 0, "byteLength": 288}, {"buffer": 0, "byteOffset": 288, "byteLength": 288},
            {"buffer": 0, "byteOffset": 576, "byteLength": 72}],
        "accessors": [
            {"bufferView": 0, "componentType": 5126, "count": 24, "type": "VEC3", "min": [-0.5, -0.5, -0.5], "max": [0.5, 0.5, 0.5]},
            {"bufferView": 1, "componentType": 5126, "count": 24, "type": "VEC3"},
            {"bufferView": 2, "componentType": 5123, "count": 36, "type": "SCALAR"}],
        "meshes": [{"primitives": [{"attributes": {"POSITION": 0, "NORMAL": 1}, "indices": 2}]}],
        "nodes": [{"mesh": 0}], "scenes": [{"nodes": [0]}], "scene": 0
    })
}

/// Two boxes of one model, one of them turned and stretched, under a slanted sun: each
/// side has the light of its direction, found through what is written.
#[test]
fn a_model_without_a_second_set_of_coordinates_gets_one() {
    boxes_get_their_light(&Default::default());
}

/// The importer turns the triangles of such a file round.
#[test]
fn a_model_of_a_mirrored_axis_system_gets_one() {
    boxes_get_their_light(&axiom_animation::import::ImportOptions {
        coordinates: axiom_animation::coordinates::Coordinates::preset("unity").ok(),
        ..Default::default()
    });
}

fn boxes_get_their_light(options: &axiom_animation::import::ImportOptions) {
    let turned = Quat::from_rotation_y(0.4);
    let boxes = [
        (Vec3::new(0.0, 5.0, 0.0), Quat::IDENTITY, Vec3::ONE),
        (Vec3::new(9.0, 5.0, 0.0), turned, Vec3::new(3.0, 0.15, 2.0)),
        // Few texels for all of it, and still none of them for two sides.
        (Vec3::new(-9.0, 5.0, 0.0), turned, Vec3::new(0.3, 0.2, 0.25)),
    ];
    let sun_turn = Quat::from_rotation_arc(Vec3::NEG_Z, Vec3::new(-0.3, -0.8, -0.4).normalize());
    let mut sun = lamp(
        "lamp",
        [0.0, 9.0, 0.0],
        json!({"kind": "directional", "intensity": 0.8}),
    );
    sun["components"]["core.transform"]["rotation"] = json!(sun_turn.to_array());
    let mut entities = vec![sun];
    for (i, (position, rotation, scale)) in boxes.iter().enumerate() {
        entities.push(json!({"id": format!("box-{i}"), "components": {
            "core.transform": {"position": position.to_array(), "rotation": rotation.to_array(), "scale": scale.to_array()},
            "render.static_mesh": {"mesh": "box"}
        }}));
    }
    // Near the first box: its light is another one at each place.
    let bulb = Vec3::new(1.5, 6.6, 1.3);
    let light = json!({"kind": "point", "range": 6, "intensity": 2});
    entities.push(lamp("bulb", bulb.to_array(), light));
    let lab = Lab::new(0.0, entities);
    let mut world = Lab::world(&lab.pack());
    world["resources"]["render.mesh_library"] = json!({"meshes": {"box":
        {"path": "box.gltf", "options": options}}});
    lab.write(&world);
    let model = box_model().to_string();
    fs::write(lab.pack().join("box.gltf"), &model).unwrap();

    let layers = json!([{"map": "light", "lights": ["lamp"], "direct": true},
        {"map": "near", "lights": ["bulb"], "direct": true}]);
    let job = json!({"targets": ["box-*"], "layers": layers, "bounces": 0, "samples": 1,
        "texels_per_meter": 12});
    let report = lab.bake(job);
    assert_eq!(report["models"], json!(["box.gltf"]));
    assert_eq!(
        fs::read(lab.pack().join("box.gltf")).unwrap(),
        model.as_bytes()
    );
    let out = lab.0.join("out");
    let asset = axiom_animation::import::load(&out.join("box.gltf"), options).unwrap();
    let image = lab.image();
    let maps = out.join("lightmaps");
    fs::copy(maps.join("near.hdr"), maps.join("light.hdr")).unwrap();
    let near_image = lab.image();
    let height = image.pixels.len() as u32 / image.width;
    let world = Lab::world(&out);
    let sun = sun_turn * Vec3::Z;
    let mut lit = 0;
    for (i, (position, rotation, scale)) in boxes.iter().enumerate() {
        let at = &world["entities"][i + 1]["components"]["render.lightmap"]["scale_offset"];
        let at = [0, 1, 2, 3].map(|k| at[k].as_f64().unwrap() as f32);
        for t in asset.indices.as_chunks::<3>().0 {
            let v = t.map(|i| &asset.vertices[i as usize]);
            let normal = (*rotation * (v[0].normal / *scale)).normalize();
            let expected = 0.8 * normal.dot(sun).max(0.0);
            lit += usize::from(expected > 0.05);
            // The corners too: nothing of another side may be there.
            for weights in [
                [1.0, 0.0, 0.0],
                [0.0, 1.0, 0.0],
                [0.0, 0.0, 1.0],
                [0.3, 0.3, 0.4],
            ] {
                let uv = (0..3).map(|k| v[k].uv1 * weights[k]).sum::<Vec2>();
                let x = (uv.x * at[0] + at[2]) * image.width as f32 - 0.5;
                let y = (uv.y * at[1] + at[3]) * height as f32 - 0.5;
                let (left, up) = (x.floor(), y.floor());
                let mix = |a: f32, b: f32, t: f32| a + (b - a) * t;
                let shown = |image: &Image| {
                    let near = |x: f32, y: f32| {
                        image.pixels[(y as u32 * image.width + x as u32) as usize].x
                    };
                    let row = |y: f32| mix(near(left, y), near(left + 1.0, y), x - left);
                    mix(row(up), row(up + 1.0), y - up)
                };
                let seen = shown(&image);
                assert!(
                    (seen - expected).abs() < 0.01,
                    "{i} {normal}: {seen} {expected}"
                );
                let place = (0..3).map(|k| v[k].position * weights[k]).sum::<Vec3>();
                let toward = bulb - (*rotation * (place * *scale) + *position);
                let fall = (1.0 - toward.length() / 6.0).max(0.0).powi(2);
                let expected = 2.0 * fall * normal.dot(toward.normalize()).max(0.0);
                let seen = shown(&near_image);
                assert!(
                    (seen - expected).abs() < 0.04,
                    "bulb {i} {normal} {weights:?}: {seen} {expected}"
                );
            }
        }
    }
    assert_eq!(lit, 18);

    // What was written can be baked again as it is.
    let again = Lab(lab.0.with_extension("again"));
    fs::create_dir_all(&again.0).unwrap();
    fs::rename(&out, again.pack()).unwrap();
    let report = again.bake(json!({"targets": ["box-*"], "layers": sky(), "samples": 1}));
    assert_eq!(report["models"], json!([]));
}

/// The second box of a file gets a mesh of its own, and a name that no longer fits is noticed.
#[test]
fn a_file_with_one_mesh_twice_is_baked_at_both_places() {
    let mut model = box_model();
    model["nodes"] = json!([{"mesh": 0}, {"mesh": 0, "translation": [0, -3, 0]}]);
    let entity = |hidden: Value| {
        json!({"id": "boxes", "components": {
            "core.transform": {"position": [0, 5, 0]},
            "render.static_mesh": {"mesh": "box", "hidden": hidden}
        }})
    };
    let bake = |hidden: Value| {
        let lab = Lab::new(0.3, vec![entity(hidden)]);
        let mut world = Lab::world(&lab.pack());
        world["resources"]["render.mesh_library"] =
            json!({"meshes": {"box": {"path": "box.gltf"}}});
        lab.write(&world);
        fs::write(lab.pack().join("box.gltf"), model.to_string()).unwrap();
        let report = lab.try_bake(json!({"targets": ["boxes"], "layers": sky()}), "out", 4)?;
        assert_eq!(report["models"], json!(["box.gltf"]));
        let path = lab.0.join("out/box.gltf");
        let asset = axiom_animation::import::load(&path, &Default::default()).unwrap();
        let mut places: Vec<_> = (asset.vertices.iter())
            .map(|v| v.uv1.to_array().map(f32::to_bits))
            .collect();
        places.sort_unstable();
        places.dedup();
        Ok::<_, String>(places.len())
    };
    // 12 sides, 4 corners each.
    assert_eq!(bake(json!([])), Ok(48));
    let error = bake(json!(["1/0/0"])).unwrap_err();
    assert!(error.contains("the models written"), "{error}");
}

#[test]
fn layers_are_baked_together_as_they_are_alone() {
    let light = json!({"kind": "point", "range": 6});
    let entities = vec![
        floor(),
        lamp("lamp", [0.0, 2.0, 0.0], light),
        cube("box", [0.7, 0.5, 0.0], [0.5, 1.0, 0.5]),
    ];
    let lab = Lab::new(0.2, entities);
    let night = json!({"map": "light", "lights": ["lamp"], "direct": true, "weight": "evening"});
    let day = json!({"map": "day", "environment": true});
    lab.try_bake(json!({"layers": [night]}), "alone", 3)
        .unwrap();
    let report = lab.bake(json!({"layers": [day, night]}));
    let read = |out: &str| fs::read(lab.0.join(out).join("lightmaps/light.hdr")).unwrap();
    assert!(read("alone") == read("out"));
    assert_eq!(report["maps"][1]["id"], "light");
    let world = Lab::world(&lab.0.join("out"));
    let maps = &world["resources"]["render.lightmaps"];
    assert_eq!(maps["maps"].as_object().unwrap().len(), 2);
    assert_eq!(
        maps["weights"],
        json!({"evening": {"value": 1, "keep": true}})
    );
    let shown = &world["entities"][0]["components"]["render.lightmap"];
    assert_eq!(
        (&shown["map"], &shown["weight"]),
        (&json!("day"), &Value::Null)
    );
    let layer = &shown["layers"][0];
    assert_eq!(
        (&layer["map"], &layer["weight"]),
        (&json!("light"), &json!("evening"))
    );
    assert_eq!(layer["scale_offset"], shown["scale_offset"]);

    let twice = json!({"map": "more", "lights": ["lamp"]});
    let error = lab.try_bake(json!({"layers": [night, twice]}), "no", 1);
    assert!(error.unwrap_err().contains("it is there twice"));
}

/// Two floors far apart, a roof over the second alone.
#[test]
fn equal_meshes_can_share_the_light_of_one() {
    let twin = plane("twin", [50.0, 0.0, 0.0], [0.0, 0.0, 0.0, 1.0], [2.0, 2.0]);
    let roof = cube("roof", [50.0, 0.5, 0.0], [4.0, 0.1, 4.0]);
    let lab = Lab::new(0.4, vec![floor(), twin, roof]);
    let report = lab.bake(json!({"targets": ["*"], "layers": sky(), "bounces": 0,
        "shared": [["twin", "floor"]]}));
    let targets = report["targets"].as_array().unwrap();
    assert_eq!(targets.len(), 1);
    assert_eq!(targets[0]["shared"], json!(["floor"]));
    assert!(lab.image().floor(&report, 0.0, 0.0).x < 0.1);
    let world = Lab::world(&lab.0.join("out"));
    let shown = |i: usize| world["entities"][i]["components"]["render.lightmap"].clone();
    assert!(shown(0)["map"] == "light" && shown(0) == shown(1));
}

#[test]
fn what_does_not_fit_into_one_map_gets_another() {
    let twin = plane("twin", [50.0, 0.0, 0.0], [0.0, 0.0, 0.0, 1.0], [2.0, 2.0]);
    let roof = cube("roof", [50.0, 0.5, 0.0], [9.0, 0.1, 9.0]);
    let lab = Lab::new(0.4, vec![floor(), twin, roof]);
    let report = lab.bake(
        json!({"targets": ["floor", "twin"], "layers": sky(), "bounces": 0,
        "samples": 1, "texels_per_meter": 270}),
    );
    let ids: Vec<_> = (report["maps"].as_array().unwrap().iter())
        .map(|m| m["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, ["light", "light-2"]);
    assert_eq!(report["targets"][1]["page"], 2);
    let world = Lab::world(&lab.0.join("out"));
    let shown = |i: usize| world["entities"][i]["components"]["render.lightmap"]["map"].clone();
    assert_eq!((shown(0), shown(1)), (json!("light"), json!("light-2")));
    // The open floor is on the first.
    assert!((lab.image().floor(&report, 0.0, 0.0).x - 0.4).abs() < 0.01);
    // The one under the roof is on the second, and dark.
    let maps = lab.0.join("out/lightmaps");
    fs::copy(maps.join("light-2.hdr"), maps.join("light.hdr")).unwrap();
    let second = lab.image();
    let middle = second.floor(&json!({"targets": [report["targets"][1]]}), 0.0, 0.0);
    assert!(middle.x < 0.35, "{middle}");
    // Light that sees past the edge of the roof is there all the same.
    assert!(second.pixels.iter().any(|p| p.x > 0.0));
}

/// A sheet above the floor that is all hole keeps nothing away.
#[test]
fn light_falls_through_what_is_cut_out() {
    let lit = |mode: &str| {
        let sheet = json!({"id": "sheet", "components": {
            "core.transform": {"position": [0, 1, 0], "scale": [9, 0.1, 9]},
            "render.static_mesh": {"mesh": "box"}
        }});
        let mut sun = lamp("lamp", [0.0; 3], json!({"kind": "directional"}));
        sun["components"]["core.transform"]["rotation"] =
            json!([-0.707_106_77, 0, 0, 0.707_106_77]);
        let lab = Lab::new(0.0, vec![floor(), sheet, sun]);
        let mut world = Lab::world(&lab.pack());
        world["resources"]["render.mesh_library"] =
            json!({"meshes": {"box": {"path": "box.gltf"}}});
        world["resources"]["render.environment"]["ambient"]["color"] = json!([0.25, 0.25, 0.25]);
        lab.write(&world);
        let mut model = box_model();
        model["materials"] = json!([{"alphaMode": mode, "alphaCutoff": 0.5,
            "pbrMetallicRoughness": {"baseColorFactor": [1, 1, 1, 0.4]}}]);
        model["meshes"][0]["primitives"][0]["material"] = json!(0);
        fs::write(lab.pack().join("box.gltf"), model.to_string()).unwrap();
        let layers =
            json!([{"map": "light", "environment": true, "lights": ["lamp"], "direct": true}]);
        let report = lab.bake(json!({"layers": layers, "bounces": 0}));
        lab.image().floor(&report, 0.0, 0.0).x
    };
    assert!((lit("MASK") - 1.25).abs() < 0.02);
    assert!((lit("BLEND") - 1.25).abs() < 0.02);
    assert!(lit("OPAQUE") < 0.1);
}

/// A floor with things on it, in the light of the sky and of a lamp.
fn furnished(intensity: f32, width: f32) -> Vec<Value> {
    let light = json!({"kind": "point", "range": 6, "intensity": intensity});
    vec![
        floor(),
        lamp("lamp", [0.0, 2.0, 0.0], light),
        cube("box", [0.7, 0.5, 0.0], [width, 1.0, 0.5]),
        cube("post", [-1.0, 1.0, -1.0], [0.3, 2.0, 0.3]),
    ]
}

#[test]
fn only_layers_that_changed_are_baked_again() {
    let lab = Lab::new(0.3, furnished(2.0, 0.5));
    let folder = lab.0.join("cache");
    let layers = json!([{"map": "day", "environment": true},
        {"map": "light", "lights": ["lamp"], "direct": true}]);
    let mut count = 0;
    let mut bake = |samples: u32, kept: bool| {
        count += 1;
        let run = Run {
            threads: 3,
            cache: kept.then_some(folder.as_path()),
            progress: &|_, _| true,
        };
        let out = format!("out-{count}");
        let job = json!({"layers": layers, "samples": samples, "denoise": true});
        let report = lab.run(job, &out, &run).unwrap();
        let files = ["day", "light"]
            .map(|m| fs::read(lab.0.join(&out).join(format!("lightmaps/{m}.hdr"))).unwrap());
        (report, files)
    };
    let (first, fresh) = bake(16, true);
    assert_eq!(first["cached"], json!([]));
    let (again, same) = bake(16, true);
    assert_eq!(
        (&again["cached"], &again["rays"]),
        (&json!(["day", "light"]), &json!(0))
    );
    assert_eq!(again["targets"], first["targets"]);
    assert!(fresh == same);
    let change = |entities: Vec<Value>| {
        let mut world = Lab::world(&lab.pack());
        world["entities"] = json!(entities);
        lab.write(&world);
    };
    // Another lamp: the sky is still the same.
    change(furnished(3.0, 0.5));
    let (report, files) = bake(16, true);
    assert_eq!(report["cached"], json!(["day"]));
    assert!(files == bake(16, false).1 && files[0] == fresh[0] && files[1] != fresh[1]);
    // What stands in the light, or how it is baked, concerns all layers.
    assert_eq!(bake(17, true).0["cached"], json!([]));
    change(furnished(3.0, 0.6));
    let (report, files) = bake(16, true);
    assert_eq!(report["cached"], json!([]));
    // Files that are not whole count as none.
    for entry in fs::read_dir(&folder).unwrap() {
        let path = entry.unwrap().path();
        let bytes = fs::read(&path).unwrap();
        fs::write(&path, &bytes[..bytes.len() - 12]).unwrap();
    }
    let (report, repaired) = bake(16, true);
    assert_eq!(report["cached"], json!([]));
    assert!(files == repaired);
}

#[test]
fn a_bake_can_be_ended() {
    let lab = Lab::new(0.3, vec![floor()]);
    let run = Run {
        threads: 2,
        cache: None,
        progress: &|done, _| done < 64,
    };
    let error = lab.run(json!({"layers": sky()}), "out", &run).unwrap_err();
    assert!(error.contains("ended"), "{error}");
    for folder in [lab.pack().join("cache"), lab.0.join("out/cache")] {
        let run = Run {
            cache: Some(&folder),
            progress: &|_, _| true,
            ..run
        };
        let error = lab.run(json!({"layers": sky()}), "out", &run).unwrap_err();
        assert!(error.contains("the cache must not"), "{error}");
    }
    assert_eq!(fs::read_dir(&lab.0).unwrap().count(), 1);
    assert_eq!(fs::read_dir(lab.pack()).unwrap().count(), 2);
}

/// Against many more rays: less noise, and the shadows around the feet of things still there.
#[test]
fn a_denoised_bake_is_closer_to_the_truth() {
    // Dark but for what comes in by a door.
    let room = vec![
        floor(),
        cube("box", [0.7, 0.5, 0.0], [0.5, 1.0, 0.5]),
        cube("north", [0.0, 1.5, -2.1], [4.4, 3.0, 0.2]),
        cube("south", [-1.6, 1.5, 2.1], [2.0, 3.0, 0.2]),
        cube("west", [-2.1, 1.5, 0.0], [0.2, 3.0, 4.4]),
        cube("east", [2.1, 1.5, 0.0], [0.2, 3.0, 4.4]),
        cube("top", [0.0, 3.1, 0.0], [4.4, 0.2, 4.4]),
    ];
    let sky = json!([{"map": "light", "environment": true}]);
    let lamp = json!([{"map": "light", "environment": true, "lights": ["lamp"]}]);
    for (name, entities, layers) in [("open", furnished(2.0, 0.5), lamp), ("room", room, sky)] {
        let lab = Lab::new(0.3, entities);
        let bake = |samples: u32, denoise: bool| {
            let out = format!("{samples}-{denoise}");
            let job = json!({"layers": layers, "samples": samples, "denoise": denoise,
                "texels_per_meter": 6});
            lab.try_bake(job, &out, 6).unwrap();
            lab.image_of(&out).pixels
        };
        let truth = bake(4000, false);
        let error = |samples: u32, denoise: bool| {
            let sum: f32 = (bake(samples, denoise).iter().zip(&truth))
                .map(|(a, b)| (*a - *b).length_squared())
                .sum();
            (sum / truth.len() as f32).sqrt()
        };
        // Also where little noise is left to take away.
        for (samples, most) in [(64, 0.7), (256, 0.9)] {
            let (raw, smooth) = (error(samples, false), error(samples, true));
            assert!(smooth < raw * most, "{name} {samples}: {raw} {smooth}");
        }
    }
}

#[test]
fn light_straight_from_a_lamp_is_not_smoothed() {
    let lab = Lab::new(0.3, furnished(2.0, 0.5));
    let layers = |direct| json!([{"map": "light", "lights": ["lamp"], "direct": direct}]);
    let bake = |direct: bool, bounces: u32, denoise: bool, out: &str| {
        let job = json!({"layers": layers(direct), "bounces": bounces, "denoise": denoise});
        lab.try_bake(job, out, 6).unwrap();
        lab.image_of(out).pixels
    };
    let straight = bake(true, 0, false, "straight");
    assert!(straight.iter().any(|p| p.x > 0.0));
    assert_eq!(straight, bake(true, 0, true, "smooth"));
    let (all, around) = (bake(true, 2, true, "all"), bake(false, 2, true, "around"));
    for ((all, straight), around) in all.iter().zip(&straight).zip(&around) {
        // Numbers of an .hdr share an exponent.
        let least = all.max_element() * 0.02 + 1.0e-4;
        assert!(
            all.abs_diff_eq(*straight + *around, least),
            "{all} {straight} {around}"
        );
    }
}

#[test]
fn a_texel_shows_the_shadow_of_all_of_it() {
    let light = json!({"kind": "point", "range": 6, "intensity": 2});
    let entities = vec![
        floor(),
        lamp("lamp", [0.0, 2.0, 0.0], light),
        cube("shade", [-0.6, 1.0, 0.1], [0.6, 0.1, 0.5]),
        // Beside the floor: its shadow is not on it.
        cube("wall", [2.25, 0.5, 0.0], [0.5, 1.0, 4.0]),
    ];
    let lab = Lab::new(0.0, entities);
    let bake = |density: u32| {
        let out = format!("{density}");
        let job = json!({"layers": direct(), "bounces": 0, "texels_per_meter": density});
        let report = lab.try_bake(job, &out, 6).unwrap();
        (lab.image_of(&out), report)
    };
    let ((coarse, report), (fine, fine_report)) = (bake(4), bake(64));
    let (mut half, step) = (0, 4.0 / 16.0);
    for z in -7..=7 {
        for x in -7..=7 {
            let (x, z) = (x as f32 * step, z as f32 * step);
            let seen = coarse.floor(&report, x, z).x;
            let mut mean = 0.0;
            for i in 0..64 {
                let part = |i: i32| ((i as f32 + 0.5) / 8.0 - 0.5) * step;
                mean += fine.floor(&fine_report, x + part(i % 8), z + part(i / 8)).x / 64.0;
            }
            let open = 2.0 * (1.0 - Vec3::new(x, 2.0, z).length() / 6.0).powi(2) * 2.0
                / Vec3::new(x, 2.0, z).length();
            half += usize::from(mean > open * 0.3 && mean < open * 0.7);
            assert!((seen - mean).abs() < open * 0.16, "{x} {z}: {seen} {mean}");
        }
    }
    assert!(half >= 4, "{half}");
    // The outermost texels reach over the edge, but not into the wall.
    let distance = 8.0f32.sqrt();
    let open = 2.0 * (1.0 - distance / 6.0).powi(2) * 2.0 / distance;
    let edge = coarse.floor(&report, 2.0, 0.0).x;
    assert!((edge - open).abs() < 0.01, "{edge} {open}");
}
