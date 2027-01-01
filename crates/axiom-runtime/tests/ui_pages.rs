//! ui.document pages (plan M6): the Axiom Town pause menu opens with a typed command (the
//! host maps Esc / gamepad Start to it), stops the fixed step, blocks the HUD, takes arrow-key
//! focus, and is saved in checkpoints.
use axiom_core::gameplay::RuntimeCommand;
use axiom_core::{ContentPackage, World};
use axiom_official::installed_registry;
use axiom_runtime::{content_hud::Nav, ui::Action, ActionMap, WorldRuntime};
use hud::Hud;

mod hud;

fn town() -> World {
    ContentPackage::load(
        concat!(env!("CARGO_MANIFEST_DIR"), "/../../content/axiom-town"),
        &installed_registry().authoring,
    )
    .unwrap()
    .world
}

fn open() -> RuntimeCommand {
    RuntimeCommand::Open {
        page: "pause".into(),
    }
}

fn pages(r: &WorldRuntime) -> serde_json::Value {
    r.observation().metrics["gameplay"]["pages"].clone()
}

#[test]
fn the_pause_page_stops_the_fixed_step_until_it_closes() {
    let mut r = WorldRuntime::new(town(), 1, installed_registry()).unwrap();
    r.step(&ActionMap::default());
    assert_eq!(r.escape_page(), Some(("pause".into(), false)));
    assert_eq!(pages(&r), serde_json::json!([]));
    r.command(&open()).unwrap();
    assert_eq!(pages(&r), serde_json::json!(["pause"]));
    assert!(r.ui_paused());
    let tick = r.state().tick;
    for _ in 0..30 {
        r.step(&ActionMap::default());
    }
    assert_eq!(r.state().tick, tick, "paused: no fixed steps");
    // Closing (the page's own button, or Esc again) resumes.
    r.command(&RuntimeCommand::Close { page: None }).unwrap();
    assert!(!r.ui_paused());
    r.step(&ActionMap::default());
    assert_eq!(r.state().tick, tick + 1);
    assert!(
        r.command(&RuntimeCommand::Close { page: None }).is_err(),
        "nothing open"
    );
    assert!(r
        .command(&RuntimeCommand::Open {
            page: "nope".into()
        })
        .is_err());
}

#[test]
fn the_open_modal_page_blocks_the_hud_and_takes_arrow_key_focus() {
    let mut r = WorldRuntime::new(town(), 1, installed_registry()).unwrap();
    r.step(&ActionMap::default());
    r.command(&open()).unwrap();
    let mut hud = Hud::new(&r, [1280, 720], true);
    assert_eq!(
        hud.hud.focus(),
        Some("button/pause_resume"),
        "focus starts on the first button"
    );
    // An emote button under the backdrop does nothing when clicked.
    assert!(hud.click("button/emote_wave").is_none(), "HUD blocked");
    // Down twice (Settings, then English); Enter fires it (locale en).
    for next in ["pause_settings", "pause_en"] {
        assert!(hud.key(Nav::Next).is_none());
        assert_eq!(hud.hud.focus(), Some(&*format!("button/{next}")));
    }
    let fired = hud.key(Nav::Activate);
    assert!(
        matches!(&fired, Some(Action::Gameplay(RuntimeCommand::Locale { locale })) if locale == "en")
    );
    // Up twice back to Resume; Enter closes the page.
    hud.key(Nav::Prev);
    hud.key(Nav::Prev);
    assert_eq!(hud.hud.focus(), Some("button/pause_resume"));
    let Some(Action::Gameplay(close)) = hud.key(Nav::Activate) else {
        panic!("no command")
    };
    r.command(&close).unwrap();
    assert_eq!(pages(&r), serde_json::json!([]));
    hud.frame(&r);
    assert!(hud.hud.focus().is_none());
    assert!(hud.click("button/emote_wave").is_some());
}

/// The ADV demo (it enables saves) with a pause page holding one new text widget.
fn adv_with_a_page() -> World {
    let mut world = ContentPackage::load(
        concat!(env!("CARGO_MANIFEST_DIR"), "/../../content/adv"),
        &installed_registry().authoring,
    )
    .unwrap()
    .world;
    let doc = world.resources.get_mut("ui.document").unwrap();
    doc["widgets"]
        .as_array_mut()
        .unwrap()
        .push(serde_json::json!(
            {"kind": "text", "id": "menu_title", "binding": {"kind": "key", "id": "title"}}
        ));
    doc["panels"] =
        serde_json::json!([{"id": "menu", "anchor": "center", "children": ["menu_title"]}]);
    doc["pages"] = serde_json::json!({"pause": {"panels": ["menu"], "pause": true}});
    world
}

#[test]
fn checkpoints_keep_the_open_page() {
    let mut r = WorldRuntime::new(adv_with_a_page(), 1, installed_registry()).unwrap();
    r.step(&ActionMap::default());
    r.command(&open()).unwrap();
    let saved = r.checkpoint().unwrap();
    r.command(&RuntimeCommand::Close { page: None }).unwrap();
    assert_eq!(pages(&r), serde_json::json!([]));
    r.restore_checkpoint(&saved).unwrap();
    assert_eq!(pages(&r), serde_json::json!(["pause"]));
    assert!(r.ui_paused());
    // A save that names a page the document does not have is refused, not silently dropped.
    let mut bad = saved.clone();
    bad.gameplay.as_mut().unwrap().pages = vec!["ghost".into()];
    let error = r.restore_checkpoint(&bad).expect_err("refused");
    assert!(
        format!("{error:#}").contains("save page missing"),
        "{error:#}"
    );
}

#[test]
fn an_open_modal_page_dims_the_screen_behind_it() {
    let mut r = WorldRuntime::new(town(), 1, installed_registry()).unwrap();
    r.step(&ActionMap::default());
    r.command(&open()).unwrap();
    let hud = Hud::new(&r, [1280, 720], true);
    // A dark translucent box over the whole window.
    let window = [0.0, 0.0, 1280.0, 720.0];
    let dim = hud.boxes().into_iter().any(|(at, color)| {
        hud::holds(at, window) && color.r == 0 && (100..=140).contains(&color.a)
    });
    assert!(dim, "no full-window backdrop");
}
