//! Whole bakes of small packages, against light that can be worked out by hand.
use axiom_bake::{bake_package, job::Job};
use axiom_runtime::world::RuntimeRegistry;
use glam::Vec3;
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
        let mut all = json!({"targets": ["floor"], "texels_per_meter": 4, "samples": 32});
        axiom_core::merge_json(&mut all, &job);
        let job = Job::parse(&all.to_string()).map_err(|e| format!("{e:#}"))?;
        let registry = RuntimeRegistry::core();
        let out = self.0.join(out);
        bake_package(&self.pack(), &job, &out, &registry, threads, &|_, _| {})
            .map_err(|e| format!("{e:#}"))
    }
    fn bake(&self, job: Value) -> Value {
        self.try_bake(job, "out", 4).unwrap()
    }
    fn image(&self) -> Image {
        let bytes = fs::read(self.0.join("out/lightmaps/light.hdr")).unwrap();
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
    let side = cube("side", [1.5, 1.0, 0.0], [0.2, 2.0, 3.0]);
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
        lab.try_bake(json!({"layers": layers}), out, threads)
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
