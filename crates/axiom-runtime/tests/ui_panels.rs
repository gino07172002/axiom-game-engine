//! ui.document v2 panels (plan M1b), laid out without a window: the Axiom Town dialog sits in a
//! framed bottom panel (nine-slice `ui/dialog-frame.png`) instead of the old bottom region.
use axiom_core::{ContentPackage, World};
use axiom_official::installed_registry;
use axiom_runtime::{ActionMap, WorldRuntime};
use axiom_ui::ResourceHandle;
use hud::{holds, Hud, Rect};
use std::collections::BTreeMap;

mod hud;

const HD: [u32; 2] = [1920, 1080];

fn town() -> World {
    ContentPackage::load(
        concat!(env!("CARGO_MANIFEST_DIR"), "/../../content/axiom-town"),
        &installed_registry().authoring,
    )
    .unwrap()
    .world
}

/// Walks the hero to Lumi and talks (the town-dance scenario's opening).
fn talking() -> WorldRuntime {
    let mut r = WorldRuntime::new(town(), 1, installed_registry()).unwrap();
    let walk = ActionMap(BTreeMap::from([
        ("move_z".into(), 1.0),
        ("move_x".into(), 0.45),
    ]));
    for _ in 0..250 {
        r.step(&walk);
    }
    for _ in 0..50 {
        r.step(&ActionMap::default());
    }
    let talk = ActionMap(BTreeMap::from([("interact".into(), 1.0)]));
    for _ in 0..2 {
        r.step(&talk);
    }
    for _ in 0..20 {
        r.step(&ActionMap::default());
    }
    assert_eq!(
        r.observation().metrics["gameplay"]["node"],
        "lumi",
        "the dialog is open"
    );
    r
}

fn idle(world: World) -> WorldRuntime {
    WorldRuntime::new(world, 1, installed_registry()).unwrap()
}

/// The frame drawn on the whole of `area`.
fn frame_on(hud: &Hud, area: Rect) -> Option<ResourceHandle> {
    let same = |a: &Rect| holds(*a, area) && holds(area, *a);
    let mut images = hud.images().into_iter();
    images.find_map(|(at, image, frame)| (frame && same(&at)).then_some(image))
}

fn choices(hud: &Hud) -> Vec<Rect> {
    let all = hud.hud.controls();
    let choices: Vec<Rect> = all
        .filter(|(k, _)| k.starts_with("choice"))
        .map(|(_, r)| r)
        .collect();
    assert!(!choices.is_empty());
    choices
}

#[test]
fn the_town_dialog_keeps_its_framed_place_at_720p_and_1080p() {
    // theme.reference = 1280x720, fit_height: the panels scale by window height / 720.
    let r = talking();
    let mut seen = vec![];
    for size in [HD, [1280, 720]] {
        let hud = Hud::new(&r, size, false);
        let [w, h] = size.map(|v| v as f32);
        let s = h / 720.0;
        let dialog = hud.panel("dialog");
        let [x, y, dw, dh] = dialog;
        assert!(frame_on(&hud, dialog).is_some(), "{size:?}: no frame");
        assert!((dw - 900.0 * s).abs() < 1.0, "{size:?}: {dialog:?}");
        assert!((x + dw / 2.0 - w / 2.0).abs() < 1.0, "{size:?}: {dialog:?}");
        // 14 reference px above the bottom.
        assert!((h - y - dh - 14.0 * s).abs() < 1.0, "{size:?}: {dialog:?}");
        seen.push((dw / w, dh / h));
        // The choices are the panel's last child.
        for c in choices(&hud) {
            assert!(holds(dialog, c), "{size:?}: {c:?} outside {dialog:?}");
        }
    }
    assert!(
        (seen[0].0 - seen[1].0).abs() < 0.002 && (seen[0].1 - seen[1].1).abs() < 0.002,
        "same proportions of the window: {seen:?}"
    );
}

#[test]
fn session_controls_stay_on_screen_when_every_widget_is_in_a_region_or_panel() {
    // Regression (M1b): with the dialog widgets moved into a panel, no bottom document panel
    // is drawn; the locale / save / load controls must then sit in the top-right region.
    let hud = Hud::new(&idle(town()), HD, false);
    // The town overrides the engine strings with axiom.save / axiom.load (plan U1).
    for (label, key) in [("存檔", "save"), ("讀檔", "load")] {
        assert!(hud.says(label), "{label} is missing");
        let at = hud.control(&format!("button/axiom.session.{key}")).unwrap();
        assert!(holds([0.0, 0.0, 1920.0, 1080.0], at), "{at:?}");
        assert!(at[0] > 960.0 && at[1] < 200.0, "{at:?}");
    }
}

/// At 1280x720 the panels are scaled by 2/3; what is pressed is still what is drawn there.
#[test]
fn emote_buttons_switch_frames_for_hover_and_press() {
    let r = idle(town());
    for size in [HD, [1280, 720]] {
        let mut hud = Hud::new(&r, size, true);
        let wave = "button/emote_wave";
        let button = hud.control(wave).unwrap();
        assert!(holds([0.0, 0.0, size[0] as f32, size[1] as f32], button));
        let normal = frame_on(&hud, button).expect("normal frame");
        let at = hud.middle(wave);
        hud.cursor = Some(at);
        hud.frame(&r);
        let hover = frame_on(&hud, button).expect("hover frame");
        assert!(
            hud.hud
                .pointer(axiom_runtime::ui_host::Pointer::Down, at[0], at[1])
                .0
        );
        hud.frame(&r);
        let pressed = frame_on(&hud, button).expect("pressed frame");
        assert_ne!(normal, hover, "hover shows its own frame");
        assert_ne!(hover, pressed, "pressed shows its own frame");
        assert_ne!(normal, pressed);
        let (_, action) = hud
            .hud
            .pointer(axiom_runtime::ui_host::Pointer::Up, at[0], at[1]);
        assert!(matches!(
            action,
            Some(axiom_runtime::ui::Action::Gameplay(_))
        ));
    }
}

#[test]
fn a_stopped_game_shows_buttons_in_the_disabled_text_colour() {
    let hud = Hud::new(&idle(town()), HD, false); // buttons cannot be used
    let texts = hud.texts();
    let wave = texts.iter().find(|t| t.text == "1 揮手").unwrap();
    let c = wave.color;
    assert_eq!([c.r, c.g, c.b], [150, 140, 130]);
}

#[test]
fn the_speaker_name_uses_its_text_class_with_a_shadow() {
    let hud = Hud::new(&talking(), HD, false);
    let texts = hud.texts();
    let rgb = |t: &hud::Text| [t.color.r, t.color.g, t.color.b];
    let main = texts.iter().find(|t| rgb(t) == [233, 196, 120]);
    let main = main.expect("gold speaker text");
    // 2 reference px down-right, 1080 / 720 = 1.5x.
    let shadow = |t: &&hud::Text| {
        rgb(t) == [0, 0, 0]
            && t.text == main.text
            && (0..2).all(|i| (t.at[i] - main.at[i] - 3.0).abs() < 0.01)
    };
    assert!(texts.iter().any(|t| shadow(&t)), "of {:?}", main.text);
}

#[test]
fn emotes_sit_in_a_three_column_grid_and_observe_reports_the_layout() {
    let r = talking();
    let layout = Hud::new(&r, HD, false).layout();
    let widgets = layout["widgets"].as_array().unwrap();
    let rect = |id: &str| -> [f64; 4] {
        let w = widgets
            .iter()
            .find(|w| w["id"] == id)
            .unwrap_or_else(|| panic!("{id} in {layout}"));
        assert_eq!(
            w["panel"],
            if id.starts_with("emote") {
                "emotes"
            } else {
                "dialog"
            }
        );
        serde_json::from_value(w["rect"].clone()).unwrap()
    };
    let emotes = [
        "emote_wave",
        "emote_bow",
        "emote_dance",
        "emote_cheer",
        "emote_pose",
        "emote_think",
    ];
    let rects: Vec<[f64; 4]> = emotes.iter().map(|id| rect(id)).collect();
    let rows: std::collections::BTreeSet<i64> = rects.iter().map(|r| r[1].round() as i64).collect();
    let cols: std::collections::BTreeSet<i64> = rects.iter().map(|r| r[0].round() as i64).collect();
    assert_eq!(
        (rows.len(), cols.len()),
        (2, 3),
        "2 rows x 3 columns: {rects:?}"
    );
    // Row-major: wave, bow, dance on the first row.
    assert!(rects[0][1] < rects[3][1] && rects[0][0] < rects[1][0] && rects[1][0] < rects[2][0]);
    rect("line");
    let panels: Vec<&str> = layout["panels"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["id"].as_str().unwrap())
        .collect();
    // Child panels are recorded before their parent (coins_row sits in tracker).
    assert_eq!(
        panels,
        ["coins_row", "tracker", "prompt_bar", "dialog", "emotes"],
        "{layout}"
    );
    assert_eq!(layout["scale"], 1.5, "1080 / the 720 reference");
    assert_eq!(
        layout["diagnostics"],
        serde_json::json!([]),
        "no overlap or off-screen HUD: {layout}"
    );
}

#[test]
fn observe_reports_overlapping_and_offscreen_panels() {
    // Put the emote grid onto the dialog and make it wider than the window (off screen).
    let mut world = town();
    let doc = world.resources.get_mut("ui.document").unwrap();
    let emotes = doc["panels"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|p| p["id"] == "emotes")
        .unwrap();
    emotes["anchor"] = serde_json::json!("bottom");
    emotes["offset"] = serde_json::json!([0, -20]);
    emotes["width"] = serde_json::json!(4000);
    let mut r = WorldRuntime::new(world, 1, installed_registry()).unwrap();
    r.step(&ActionMap::default());
    let layout = Hud::new(&r, HD, false).layout();
    let codes: Vec<(String, String)> = layout["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| (d["code"].as_str().unwrap().to_owned(), d.to_string()))
        .collect();
    assert!(
        codes
            .iter()
            .any(|(c, d)| c == "ui_offscreen" && d.contains("panel:emotes")),
        "{codes:?}"
    );
    assert!(
        codes.iter().any(|(c, d)| c == "ui_overlap"
            && d.contains("panel:emotes")
            && d.contains("panel:dialog")),
        "{codes:?}"
    );
}

#[test]
fn the_dialog_line_is_drawn_in_the_content_font() {
    // Plan M4: the pack's own font (content/axiom-town/ui/axiom-pixel.ttf), from the first frame.
    let mut r = idle(town());
    r.step(&ActionMap::default());
    let line = r.observation().metrics["gameplay"]["bindings"]["line"]
        .as_str()
        .map(str::to_owned)
        .expect("the opening line");
    let hud = Hud::new(&r, [1280, 720], false);
    let fonts: Vec<String> = hud
        .texts()
        .into_iter()
        .filter(|t| t.text == line)
        .map(|t| t.font)
        .collect();
    assert!(
        !fonts.is_empty() && fonts.iter().all(|f| f == "pixel"),
        "{fonts:?}"
    );
}

#[test]
fn a_font_file_that_is_not_a_font_fails_activation_with_its_id() {
    let dir = std::env::temp_dir().join(format!("axiom-ui-font-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let bad = dir.join("bad.ttf");
    std::fs::write(&bad, b"not a font at all").unwrap();
    let mut world = town();
    world.resources.get_mut("ui.document").unwrap()["theme"]["fonts"]["pixel"]["path"] =
        serde_json::json!(bad.to_string_lossy());
    let error = WorldRuntime::new(world, 1, installed_registry())
        .err()
        .expect("refused");
    let text = format!("{error:#}");
    assert!(
        text.contains("ui.document font pixel") && text.contains("TrueType"),
        "{text}"
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_counted_template_use_shows_one_instance_per_unit_of_its_variable() {
    // Plan M5: 25 instances with count=coins; coins starts at 20, so 20 are drawn.
    let mut world = town();
    let doc = world.resources.get_mut("ui.document").unwrap();
    doc["templates"]["pip"] = serde_json::json!({
        "widgets": [{"kind": "text", "id": "pip_{i}", "binding": {"kind": "key", "id": "e_wave"}}]
    });
    doc["panels"]
        .as_array_mut()
        .unwrap()
        .push(serde_json::json!({
            "id": "pips", "anchor": "top_left", "offset": [0, 200], "layout": "grid", "columns": 5,
            "children": []
        }));
    doc["uses"].as_array_mut().unwrap().push(serde_json::json!({
        "id": "pip_row", "template": "pip", "into": "pips", "count": "coins",
        "instances": vec![serde_json::json!({}); 25]
    }));
    let mut r = WorldRuntime::new(world, 1, installed_registry()).unwrap();
    r.step(&ActionMap::default());
    assert_eq!(
        r.observation().metrics["gameplay"]["variables"]["coins"],
        20
    );
    let layout = Hud::new(&r, [1280, 720], false).layout();
    let pips: Vec<&str> = layout["widgets"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|w| w["panel"] == "pips")
        .map(|w| w["id"].as_str().unwrap())
        .collect();
    assert_eq!(pips.len(), 20, "{pips:?}");
    assert_eq!(pips.first(), Some(&"pip_0"));
    assert_eq!(pips.last(), Some(&"pip_19"));
}
