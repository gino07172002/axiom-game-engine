//! Axiom UI migration M2 (acceptance A4): `observe`'s `ui_layout` of the content HUD against the
//! egui HUD that it replaced, on the same scenes. That one's layouts were recorded before it was
//! removed (`data/egui-hud-layout.json`). Both have the same regions, panels (with their
//! parents), panel widgets, scale, screen and diagnostics; rectangles differ by text
//! measurement, so only their places are compared.
use axiom_core::gameplay::RuntimeCommand;
use axiom_core::{ContentPackage, World};
use axiom_official::installed_registry;
use axiom_runtime::content_hud::{ContentHud, HudInput};
use axiom_runtime::{ActionMap, WorldRuntime};
use serde_json::Value;
use std::collections::BTreeSet;

fn world(content: &str) -> World {
    ContentPackage::load(
        format!("{}/../../content/{content}", env!("CARGO_MANIFEST_DIR")),
        &installed_registry().authoring,
    )
    .unwrap()
    .world
}

fn runtime(world: World) -> WorldRuntime {
    let mut r = WorldRuntime::new(world, 1, installed_registry()).unwrap();
    r.step(&ActionMap::default());
    r
}

fn open(r: &mut WorldRuntime, page: &str) {
    r.command(&RuntimeCommand::Open { page: page.into() })
        .unwrap();
}

/// The egui HUD's `ui_layout` of `scene` in `window`, and the logical pixels its development bar
/// took at the top.
fn recorded(scene: &str, window: &str) -> (Option<Value>, f32) {
    static ALL: std::sync::LazyLock<Value> = std::sync::LazyLock::new(|| {
        serde_json::from_str(include_str!("data/egui-hud-layout.json")).unwrap()
    });
    let was = &ALL[format!("{scene} {window}")];
    let layout = was["layout"].clone();
    let top = was["top"].as_f64().expect("recorded") as f32;
    ((!layout.is_null()).then_some(layout), top)
}

fn hud_layout(r: &WorldRuntime, size: [f32; 2], scale: f32, top: f32) -> Option<Value> {
    let mut hud = ContentHud::new();
    hud.prepare(
        r.state().gameplay.as_ref(),
        (size[0] * scale).round() as u32,
        (size[1] * scale).round() as u32,
        scale,
        HudInput {
            live: true,
            top,
            ..Default::default()
        },
    )
    .unwrap();
    hud.ui_layout()
}

fn ids(layout: &Value, list: &str, keys: &[&str]) -> Vec<String> {
    layout[list]
        .as_array()
        .unwrap()
        .iter()
        // A widget egui lays out empty (no choices to show) is not drawn by Axiom UI.
        .filter(|e| list != "widgets" || e["rect"][2] != 0.0 && e["rect"][3] != 0.0)
        .map(|e| {
            keys.iter()
                .map(|k| e[*k].to_string())
                .collect::<Vec<_>>()
                .join(" ")
        })
        .collect()
}

fn centre(layout: &Value, list: &str, key: &str, id: &str) -> [f64; 2] {
    let e = layout[list]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e[key] == id)
        .unwrap();
    let r: [f64; 4] = serde_json::from_value(e["rect"].clone()).unwrap();
    [r[0] + r[2] / 2.0, r[1] + r[3] / 2.0]
}

/// Compares the two layouts of `scene`. A child panel's place adds up the heights of the widgets
/// before it, which differ.
fn same_layout(scene: &str, old: Option<Value>, new: Option<Value>) {
    let (old, new) = match (old, new) {
        (None, None) => return,
        (Some(old), Some(new)) => (old, new),
        (old, new) => panic!("{scene}: egui {old:?}, Axiom UI {new:?}"),
    };
    let say = || format!("{scene}\negui     {old}\naxiom ui {new}");
    assert_eq!(old["screen"], new["screen"], "{}", say());
    assert!(
        (old["scale"].as_f64().unwrap() - new["scale"].as_f64().unwrap()).abs() <= 0.001,
        "{}",
        say()
    );
    assert_eq!(
        ids(&old, "regions", &["region"]),
        ids(&new, "regions", &["region"]),
        "{}",
        say()
    );
    assert_eq!(
        ids(&old, "panels", &["id", "parent"]),
        ids(&new, "panels", &["id", "parent"]),
        "{}",
        say()
    );
    let widgets = |l: &Value| -> BTreeSet<String> {
        ids(l, "widgets", &["id", "panel"]).into_iter().collect()
    };
    assert_eq!(widgets(&old), widgets(&new), "{}", say());
    // Diagnostics about widgets depend on their rectangles: Axiom UI's span their column or grid
    // cell, egui's fit the text. Panels that overlap by a few pixels do so because one font is
    // taller than the other.
    let slight = |l: &Value, d: &Value| {
        let rect = |id: &Value| -> Option<[f64; 4]> {
            let id = id.as_str()?.strip_prefix("panel:")?;
            let panel = l["panels"].as_array()?.iter().find(|p| p["id"] == id)?;
            serde_json::from_value(panel["rect"].clone()).ok()
        };
        let (Some(a), Some(b)) = (rect(&d["ids"][0]), rect(&d["ids"][1])) else {
            return false;
        };
        let common = |i: usize| (a[i] + a[i + 2]).min(b[i] + b[i + 2]) - a[i].max(b[i]);
        common(0).min(common(1)) < 16.0 * l["scale"].as_f64().unwrap()
    };
    let diagnostics = |l: &Value| -> BTreeSet<String> {
        l["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|d| !slight(l, d))
            .map(|d| format!("{} {} {}", d["code"], d["id"], d["ids"]))
            .filter(|d| !d.contains("widget:"))
            .collect()
    };
    assert_eq!(diagnostics(&old), diagnostics(&new), "{}", say());
    let screen: [f64; 2] = serde_json::from_value(old["screen"].clone()).unwrap();
    for e in old["panels"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["parent"].is_null())
    {
        let id = e["id"].as_str().unwrap();
        let [ax, ay] = centre(&old, "panels", "id", id);
        let [bx, by] = centre(&new, "panels", "id", id);
        let d = ((ax - bx) / screen[0])
            .abs()
            .max(((ay - by) / screen[1]).abs());
        assert!(
            d < 0.1,
            "panel {id} moved by {d:.3} of the screen\n{}",
            say()
        );
    }
}

/// The scenes compared: the town HUD (panels, a modal page, a page opened over it, overlapping
/// and off-screen panels), two region documents and a document without regions or panels.
fn scenes() -> Vec<(&'static str, WorldRuntime)> {
    let town = || runtime(world("axiom-town"));
    let mut pause = town();
    open(&mut pause, "pause");
    let mut settings = town();
    open(&mut settings, "pause");
    open(&mut settings, "settings");
    let mut crowded = world("axiom-town");
    let doc = crowded.resources.get_mut("ui.document").unwrap();
    let emotes = doc["panels"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|p| p["id"] == "emotes")
        .unwrap();
    emotes["anchor"] = serde_json::json!("bottom");
    emotes["offset"] = serde_json::json!([0, -20]);
    emotes["width"] = serde_json::json!(4000);
    vec![
        ("town", town()),
        ("town pause", pause),
        ("town settings over pause", settings),
        ("town crowded", runtime(crowded)),
        ("street", runtime(world("street"))),
        ("rts", runtime(world("rts"))),
        ("adv", runtime(world("adv"))),
    ]
}

#[test]
fn the_axiom_ui_hud_reports_the_layout_the_egui_hud_did() {
    for (scene, r) in scenes() {
        for (window, size, scale) in [
            ("player", [1280.0, 720.0], 1.0),
            ("player 1.5", [1280.0, 720.0], 1.5),
            ("player large", [1600.0, 900.0], 1.0),
            ("player large 1.5", [1600.0, 900.0], 1.5),
        ] {
            let (old, top) = recorded(scene, window);
            assert_eq!(top, 0.0, "the shipped player has no chrome");
            let new = hud_layout(&r, size, scale, 0.0);
            same_layout(&format!("{scene} {window}"), old, new);
        }
    }
}

/// In development Play the HUD sits below the development bar, as the egui HUD does
/// (GAPS G-38): nothing it draws or reports is above the bar, and its scale stays that of the
/// whole window.
#[test]
fn in_development_play_the_hud_is_laid_out_below_the_bar() {
    for (scene, r) in scenes() {
        let (old, top) = recorded(scene, "development");
        // Compact chrome (street, rts) floats its buttons over the window instead of a bar.
        let compact = matches!(scene, "street" | "rts");
        assert_eq!(
            top > 10.0,
            !compact,
            "{scene}: the development bar takes {top}"
        );
        let new = hud_layout(&r, [1280.0, 720.0], 1.0, top);
        let Some(layout) = &new else {
            assert!(old.is_none(), "{scene}");
            continue;
        };
        for list in ["regions", "panels", "widgets"] {
            for e in layout[list].as_array().unwrap() {
                assert!(
                    e["rect"][1].as_f64().unwrap() >= f64::from(top) - 0.05,
                    "{scene}: {e} is under the bar ({top})"
                );
            }
        }
        same_layout(&format!("{scene} development"), old, new);
    }
}

/// The RTS regions are as large as egui's (their widgets in rows that wrap, not one column) and
/// do not cover each other (GAPS G-40).
#[test]
fn the_rts_regions_take_the_room_they_do_in_egui() {
    let r = runtime(world("rts"));
    let size = [1280.0, 720.0];
    let (old, _) = recorded("rts", "player");
    let new = hud_layout(&r, size, 1.0, 0.0);
    let rects = |l: &Value| -> Vec<(String, [f64; 4])> {
        let regions = l["regions"].as_array().unwrap().iter();
        let rect = |e: &Value| serde_json::from_value(e["rect"].clone()).unwrap();
        regions
            .map(|e| (e["region"].as_str().unwrap().to_owned(), rect(e)))
            .collect()
    };
    let (old, new) = (rects(&old.unwrap()), rects(&new.unwrap()));
    println!("egui     {old:?}\naxiom ui {new:?}");
    for ((region, a), (_, b)) in old.iter().zip(&new) {
        assert!((a[2] - b[2]).abs() < 120.0, "{region} width: {a:?} {b:?}");
        assert!((a[3] - b[3]).abs() < 40.0, "{region} height: {a:?} {b:?}");
    }
    for (i, (name, a)) in new.iter().enumerate() {
        for (other, b) in &new[i + 1..] {
            let apart = a[0] + a[2] <= b[0]
                || b[0] + b[2] <= a[0]
                || a[1] + a[3] <= b[1]
                || b[1] + b[3] <= a[1];
            assert!(apart, "{name} {a:?} covers {other} {b:?}");
        }
    }
}
