//! UI leftovers (docs/plan-player-settings.zh-TW.md U1) in the town: dialogue choices take a
//! button class (not another kind), and engine strings come from the catalogs.
use axiom_core::{ContentPackage, World};
use axiom_official::installed_registry;
use axiom_runtime::WorldRuntime;

mod hud;

fn town() -> World {
    ContentPackage::load(
        concat!(env!("CARGO_MANIFEST_DIR"), "/../../content/axiom-town"),
        &installed_registry().authoring,
    )
    .unwrap()
    .world
}

#[test]
fn choices_take_a_button_class_only() {
    let w = town();
    let doc = &w.resources["ui.document"];
    assert_eq!(doc["classes"]["choices"], "emote");
    WorldRuntime::new(w.clone(), 1, installed_registry()).unwrap();
    let mut wrong = w;
    wrong.resources.get_mut("ui.document").unwrap()["classes"]["choices"] = "affection".into();
    let msg = format!(
        "{:#}",
        WorldRuntime::new(wrong, 1, installed_registry())
            .err()
            .unwrap()
    );
    assert!(msg.contains("/classes/choices"), "{msg}");
}

fn package(name: &str) -> World {
    ContentPackage::load(
        format!("{}/../../content/{name}", env!("CARGO_MANIFEST_DIR")),
        &installed_registry().authoring,
    )
    .unwrap()
    .world
}

#[test]
fn the_default_prompt_takes_the_theme_prompt_look() {
    // The street without its own prompt widget: the engine draws the default prompt.
    let mut w = package("street");
    let ming = w.entities.iter_mut().find(|e| e.id == "npc/ming").unwrap();
    ming.components.get_mut("interact.target").unwrap()["range"] = serde_json::json!(100.0);
    let doc = w.resources.get_mut("ui.document").unwrap();
    doc["widgets"]
        .as_array_mut()
        .unwrap()
        .retain(|x| x["id"] != "prompt");
    doc["regions"].as_object_mut().unwrap().remove("prompt");
    doc["theme"] = serde_json::json!({
        "text": {"hint": {"size": 22, "color": [255, 224, 160, 255]}},
        "panel": {"hint_box": {"fill": [16, 24, 32, 224], "corner": 10, "padding": 14}},
        "prompt": {"class": "hint", "style": "hint_box"}
    });
    let mut r = WorldRuntime::new(w, 1, installed_registry()).unwrap();
    for _ in 0..4 {
        r.step(&axiom_runtime::ActionMap::default());
    }
    assert!(
        r.state().gameplay.as_ref().unwrap().prompt.is_some(),
        "the player is in range of Ming"
    );
    let hud = hud::Hud::new(&r, [1280, 720], true);
    let boxes = hud.boxes();
    let fill = |c: &axiom_ui::Color| [c.r, c.g, c.b, c.a] == [16, 24, 32, 224];
    assert!(
        boxes.iter().any(|(_, c)| fill(c)),
        "the prompt box has the panel style's fill: {boxes:?}"
    );
    let texts = hud.texts();
    let prompt = texts.iter().find(|t| t.text.contains("[E]")).unwrap();
    let c = prompt.color;
    assert_eq!([c.r, c.g, c.b, c.a], [255, 224, 160, 255], "the text class");
}
