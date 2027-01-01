//! Dock tabs driven by real input: drag a tab to split, close / reopen through commands
//! and bridge names, saved layouts and bad preferences, Scene visibility and render frames.
use super::{layout, Dock, Editor};
use crate::ui_shell;
use crate::ui_shell::{vec2, Event, Modifiers, PointerButton, Pos2, Rect};
use crate::world::WorldRuntime;
use axiom_core::World;
use serde_json::json;

fn lab() -> World {
    serde_json::from_str(include_str!("../../../../content/editor-lab/world.json")).unwrap()
}

struct Harness {
    ctx: ui_shell::Context,
    editor: Editor,
    runtime: WorldRuntime,
    time: f64,
    screen: Rect,
}

impl Harness {
    fn new() -> Self {
        let world = lab();
        Self {
            ctx: ui_shell::Context::default(),
            runtime: WorldRuntime::new(world.clone(), 1, crate::installed_registry()).unwrap(),
            editor: Editor::new(world, 1, None),
            time: 0.0,
            screen: Rect::from_min_size(Pos2::ZERO, vec2(1280.0, 760.0)),
        }
    }
    fn frame(&mut self, events: Vec<Event>) -> ui_shell::Output {
        self.time += 1.0 / 60.0;
        let (editor, runtime) = (&mut self.editor, &self.runtime);
        self.ctx.run(
            ui_shell::RawInput {
                screen_rect: Some(self.screen),
                time: Some(self.time),
                events,
                ..Default::default()
            },
            |ctx| {
                editor.draw(ctx, runtime);
            },
        )
    }
    fn settle(&mut self) {
        self.frame(vec![]);
        self.frame(vec![]);
    }
    /// The middle of a tab in its strip.
    fn tab(&self, tab: Dock) -> Pos2 {
        let at = self.editor.layout.view().tab(tab);
        at.unwrap_or_else(|| panic!("{tab:?} not drawn")).center()
    }
    fn click(&mut self, at: Pos2) {
        self.frame(vec![Event::PointerMoved(at)]);
        self.button(at, true);
        self.button(at, false);
        self.settle();
    }
    fn button(&mut self, at: Pos2, pressed: bool) -> ui_shell::Output {
        self.frame(vec![
            Event::PointerMoved(at),
            Event::PointerButton {
                pos: at,
                button: PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            },
        ])
    }
    /// Press at `from`, move there in steps, keep `hold` callback running while held.
    fn drag(&mut self, from: Pos2, to: Pos2, mut held: impl FnMut(&mut Self)) {
        self.frame(vec![Event::PointerMoved(from)]);
        self.button(from, true);
        for k in 1..=12 {
            let p = from + (to - from) * (k as f32 / 12.0);
            self.frame(vec![Event::PointerMoved(p)]);
        }
        for _ in 0..3 {
            self.frame(vec![Event::PointerMoved(to)]);
        }
        held(self);
        self.button(to, false);
        for _ in 0..2 {
            self.frame(vec![]);
        }
    }
    fn state(&self) -> &layout::DockState {
        &self.editor.layout.dock
    }
    /// The leaf that shows `tab`.
    fn leaf(&self, tab: Dock) -> Rect {
        self.editor.layout.view().leaf_of(tab).expect("tab shown")
    }
}

fn temp_prefs(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("axiom-dock-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir.join("w.editor-prefs.json")
}

#[test]
fn dragging_a_tab_onto_the_scene_splits_it_and_saves_the_layout_on_release() {
    let path = temp_prefs("split");
    let mut h = Harness::new();
    h.editor.set_prefs_path(path.clone());
    h.frame(vec![]);
    h.frame(vec![]);
    assert!(!path.exists(), "an untouched default layout writes nothing");
    let before = h.editor.viewport;
    assert!(
        before.width() > 600.0 && before.height() > 350.0,
        "{before:?}"
    );
    // Drop History on the right part of the Scene.
    let history = h.tab(Dock::History);
    let scene = h.leaf(Dock::Scene);
    let target = ui_shell::pos2(scene.max.x - 40.0, scene.center().y);
    h.drag(history, target, |_| {
        assert!(
            !path.exists(),
            "nothing is written while the button is held"
        );
    });
    h.frame(vec![]);
    let spec = layout::to_spec(h.state());
    let split = &spec["main"]["b"]["a"]["a"];
    assert_eq!(split["split"], "h");
    assert_eq!(split["a"]["tabs"], json!(["scene", "game", "graphs"]));
    assert_eq!(split["b"]["tabs"], json!(["history"]));
    let history_rect = h.leaf(Dock::History);
    // The scene view now covers the left part only, and History sits to its right.
    let after = h.editor.viewport;
    assert!(after.width() < before.width() * 0.75, "{after:?}");
    assert!(
        history_rect.min.x >= after.max.x - 1.0,
        "{history_rect:?} {after:?}"
    );
    assert!(h.editor.scene_visible);
    h.editor.flush_prefs();
    // Saved on release: a new editor with the same preferences shows the same layout.
    let saved: super::commands::Prefs =
        serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    assert_eq!(saved.layout, layout::to_spec(h.state()));
    let mut again = Harness::new();
    again.editor.set_prefs_path(path.clone());
    assert_eq!(layout::to_spec(again.state()), saved.layout);
    // Dragging the separator: written once, after release.
    let fraction = |h: &Harness| {
        let spec = layout::to_spec(h.state());
        spec["main"]["b"]["a"]["a"]["fraction"].as_f64().unwrap()
    };
    let grab = h.editor.layout.view().gap(0, 12).unwrap().center();
    let text = std::fs::read_to_string(&path).unwrap();
    let old = fraction(&h);
    h.drag(grab, grab - vec2(120.0, 0.0), |h| {
        assert!(fraction(h) < old, "the split follows the pointer");
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            text,
            "no write while held"
        );
    });
    h.editor.flush_prefs();
    assert_ne!(
        std::fs::read_to_string(&path).unwrap(),
        text,
        "written after release"
    );
    let _ = std::fs::remove_dir_all(path.parent().unwrap());
}

#[test]
fn tabs_close_and_reopen_through_commands_and_bridge_names_and_the_scene_stops_rendering() {
    let mut h = Harness::new();
    h.frame(vec![]);
    let screen = h.screen;
    let frame = h.editor.render_frame(&mut h.runtime, screen);
    assert!(frame.draw_world && frame.views[0].id == "editor.orbit");
    // Close by name, reopen through its window command: back among the bottom tabs.
    h.editor
        .run_command_with("window.close", Some("history"))
        .unwrap();
    assert!(!layout::is_open(h.state(), Dock::History));
    assert!(h
        .editor
        .run_command_with("window.close", Some("history"))
        .is_err_and(|e| e.to_string().contains("not open")));
    h.editor.run_command("window.history").unwrap();
    assert!(h.editor.dock_shows(Dock::History));
    assert!(tabs(&h, Dock::History).contains(&Dock::Assets));
    // Without an argument the focused tab closes.
    h.editor.run_command("window.problems").unwrap();
    h.editor.run_command("window.close").unwrap();
    assert!(!layout::is_open(h.state(), Dock::Problems));
    // Closing the Scene: no editor view, nothing acts on its old rectangle. The Game tab that
    // shared its leaf comes to the front and shows only the game camera.
    h.editor
        .run_command_with("window.close", Some("scene"))
        .unwrap();
    h.frame(vec![]);
    assert!(!h.editor.scene_visible);
    assert_eq!(h.editor.viewport, Rect::NOTHING);
    let frame = h.editor.render_frame(&mut h.runtime, screen);
    assert!(frame.views.iter().all(|v| v.id != "editor.orbit"));
    // Game closed too: no view and no world pass.
    h.editor
        .run_command_with("window.close", Some("game"))
        .unwrap();
    h.frame(vec![]);
    let frame = h.editor.render_frame(&mut h.runtime, screen);
    assert!(!frame.draw_world && frame.views.is_empty() && frame.instances.is_empty());
    let observed = h.editor.observation();
    assert_eq!(observed["scene_visible"], false);
    assert!(!observed["tabs"].to_string().contains("\"scene\""));
    // Old and new dock names over the bridge: open/focus, unknown names list the choices.
    h.editor.remote_view(&[], false, Some("assets")).unwrap();
    assert!(h.editor.dock_shows(Dock::Assets));
    let error = h
        .editor
        .remote_view(&[], false, Some("terminal"))
        .unwrap_err();
    assert!(
        error.to_string().contains("hierarchy|scene|game|inspector"),
        "{error}"
    );
    h.editor.remote_view(&[], false, Some("scene")).unwrap();
    h.frame(vec![]);
    assert!(h.editor.scene_visible && h.editor.viewport.is_positive());
    let observed = h.editor.observation();
    assert!(observed["tabs"]
        .as_array()
        .unwrap()
        .iter()
        .any(|t| t["tab"] == "scene" && t["focused"] == true));
    let frame = h.editor.render_frame(&mut h.runtime, screen);
    assert!(frame.draw_world && frame.views.len() == 1);
    // A smaller window: the scene view follows its tab.
    let big = h.editor.viewport;
    h.screen = Rect::from_min_size(Pos2::ZERO, vec2(960.0, 600.0));
    h.frame(vec![]);
    h.frame(vec![]);
    let small = h.editor.viewport;
    assert!(small.width() < big.width() && small.height() < big.height());
    assert!(h.screen.contains_rect(small));
    // The Scene behind another tab in the same leaf is not rendered either.
    h.editor.prefs.layouts.insert(
        "Stack".into(),
        json!({"v":1,"main":{"split":"h","fraction":0.3,
            "a":{"tabs":["hierarchy"]},"b":{"tabs":["scene","inspector"],"active":1}}}),
    );
    h.editor
        .run_command_with("layout.load", Some("Stack"))
        .unwrap();
    h.frame(vec![]);
    assert!(!h.editor.scene_visible);
    assert!(!h.editor.render_frame(&mut h.runtime, h.screen).draw_world);
    // World keeps its toggle and opens floating.
    h.editor.run_command("window.world").unwrap();
    assert_ne!(slot(&h, Dock::World), 0);
    h.frame(vec![]);
    h.editor.run_command("window.world").unwrap();
    assert!(!layout::is_open(h.state(), Dock::World));
}

#[test]
fn layouts_save_load_and_bad_or_old_preferences_fall_back_with_a_notice() {
    let path = temp_prefs("layouts");
    let mut h = Harness::new();
    h.editor.set_prefs_path(path.clone());
    h.editor
        .run_command_with("layout.load", Some("Tall Inspector"))
        .unwrap();
    h.editor
        .run_command_with("window.close", Some("graphs"))
        .unwrap();
    h.editor
        .run_command_with("layout.save_as", Some("Mine 中文"))
        .unwrap();
    h.frame(vec![]);
    h.editor.flush_prefs();
    assert!(path.exists());
    let tall_without_graphs = layout::to_spec(h.state());
    assert!(h
        .editor
        .run_command_with("layout.save_as", Some("Default"))
        .is_err());
    assert!(h
        .editor
        .run_command_with("layout.save_as", Some("  "))
        .is_err());
    assert!(h
        .editor
        .run_command_with("layout.load", Some("nope"))
        .is_err_and(|e| e.to_string().contains("no layout named nope")));
    assert!(h
        .editor
        .run_command_with("layout.reset", Some("x"))
        .is_err());
    // A second editor with the same file: same layout, same saved names.
    let mut b = Harness::new();
    b.editor.set_prefs_path(path.clone());
    assert_eq!(layout::to_spec(b.state()), tall_without_graphs);
    b.editor.run_command("layout.reset").unwrap();
    assert!(layout::is_open(b.state(), Dock::Graphs));
    assert_eq!(
        layout::to_spec(b.state()),
        layout::to_spec(&layout::default_state())
    );
    b.editor
        .run_command_with("layout.load", Some("Mine 中文"))
        .unwrap();
    assert_eq!(layout::to_spec(b.state()), tall_without_graphs);
    b.editor
        .run_command_with("layout.delete", Some("Mine 中文"))
        .unwrap();
    assert!(b
        .editor
        .run_command_with("layout.delete", Some("Default"))
        .is_err());
    b.frame(vec![]);
    b.editor.flush_prefs();
    let saved: super::commands::Prefs =
        serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    assert!(saved.layouts.is_empty());
    // Bad layouts: Default plus a visible notice; the other preferences survive.
    for (layout_json, notice) in [
        (json!({"v":1,"main":{"split":"q"}}), "Saved layout ignored"),
        (json!("garbage"), "Saved layout ignored"),
        (json!({"v":7}), "Saved layout ignored"),
        (
            json!({"v":1,"main":{"tabs":["terminal","scene"]}}),
            "unknown panel(s) ignored: terminal",
        ),
    ] {
        std::fs::write(
            &path,
            serde_json::to_vec(&json!({"snap":true,"snap_move":0.5,"layout":layout_json,"layout_version":layout::LAYOUT_VERSION})).unwrap(),
        )
        .unwrap();
        let mut c = Harness::new();
        c.editor.set_prefs_path(path.clone());
        assert!(
            c.editor.error && c.editor.status.contains(notice),
            "{}",
            c.editor.status
        );
        assert!(c.editor.prefs.snap && c.editor.prefs.snap_move == 0.5);
        c.frame(vec![]);
        assert!(layout::is_open(c.state(), Dock::Scene));
    }
    // A layout saved under the previous built-in Default (no layout_version): replaced by the
    // new Default once, with a notice (not an error); the old one is kept as "Previous".
    let classic = layout::builtin("Classic").unwrap();
    std::fs::write(
        &path,
        serde_json::to_vec(&json!({"snap":true,"layout":classic.clone()})).unwrap(),
    )
    .unwrap();
    let mut m = Harness::new();
    m.editor.set_prefs_path(path.clone());
    assert!(
        !m.editor.error && m.editor.status.contains("layout updated"),
        "{}",
        m.editor.status
    );
    assert!(m.editor.prefs.snap);
    assert!(!layout::is_open(m.state(), Dock::Changes) && layout::is_open(m.state(), Dock::Assets));
    m.frame(vec![]);
    m.editor.flush_prefs();
    let migrated: super::commands::Prefs =
        serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    assert_eq!(migrated.layout_version, layout::LAYOUT_VERSION);
    // The replaced arrangement is kept as the named layout Previous.
    assert_eq!(migrated.layouts.get("Previous"), Some(&classic));
    assert_eq!(migrated.layout, layout::to_spec(m.state()));
    // Preferences from before the dock: only the active bottom tab. Default + that tab, and
    // the file is not rewritten just for loading it.
    std::fs::write(&path, r#"{"dock":"history"}"#).unwrap();
    let mut d = Harness::new();
    d.editor.set_prefs_path(path.clone());
    assert!(!d.editor.error);
    assert!(d.editor.dock_shows(Dock::History) && d.editor.dock_shows(Dock::Scene));
    d.frame(vec![]);
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        r#"{"dock":"history"}"#
    );
    let _ = std::fs::remove_dir_all(path.parent().unwrap());
}

#[test]
fn steady_state_frames_do_not_grow_or_resync_the_dock() {
    let mut h = Harness::new();
    for _ in 0..5 {
        h.frame(vec![]);
    }
    let syncs = h.editor.layout.syncs;
    h.editor.panels.mark_drawn();
    let print = layout::fingerprint(h.state());
    for _ in 0..200 {
        h.frame(vec![]);
    }
    assert_eq!(h.editor.layout.syncs, syncs, "no spec rebuild per frame");
    assert!(!h.editor.panels.stale("dock"), "drawn again");
    // A tab under the pointer is another picture, once.
    let at = h.tab(Dock::Game);
    h.frame(vec![Event::PointerMoved(at)]);
    h.settle();
    assert!(h.editor.panels.stale("dock"));
    h.editor.panels.mark_drawn();
    h.settle();
    assert!(!h.editor.panels.stale("dock"));
    assert_eq!(layout::fingerprint(h.state()), print);
    // The open-tab list for observe is cached, not rebuilt per call.
    let a = h.editor.observation()["tabs"].clone();
    // Hierarchy, Scene, Game, Graphs, Inspector, Assets, Console, Problems, History.
    assert_eq!(a.as_array().unwrap().len(), 9, "the Default layout's tabs");
    assert_eq!(h.editor.observation()["tabs"], a);
}

fn tabs(h: &Harness, tab: Dock) -> Vec<Dock> {
    h.state().leaf(tab).expect("tab open").0.to_vec()
}

fn slot(h: &Harness, tab: Dock) -> usize {
    h.state().find(tab).expect("tab open").0
}

#[test]
fn a_tab_is_pulled_out_into_a_window_that_moves_sizes_and_docks_again() {
    let mut h = Harness::new();
    h.settle();
    // All of the window is the editor's: the game gets no press, also none on the 3D view.
    h.frame(vec![Event::PointerMoved(h.leaf(Dock::Scene).center())]);
    assert!(h.ctx.wants_pointer_input());
    let window = |h: &Harness, tab: Dock| {
        let slot = slot(h, tab);
        let mut windows = h.state().windows.iter();
        windows.find(|w| w.slot == slot).expect("a window").rect
    };
    // Over what it shows itself, it comes out of its leaf.
    let out = h.leaf(Dock::Assets).center();
    h.drag(h.tab(Dock::Console), out, |h| {
        assert!(h.editor.panels.drawn("dock.drop"));
        assert!(h.editor.layout.view().dropping(), "where it would go");
        assert_eq!(slot(h, Dock::Console), 0, "not before it is let go");
    });
    assert_eq!(slot(&h, Dock::Console), 1);
    assert!(!tabs(&h, Dock::Assets).contains(&Dock::Console));
    let first = window(&h, Dock::Console);
    assert!(first.contains(out) && h.screen.contains_rect(first));
    // The free part of its strip moves it, the corner sizes it.
    let strip = first.right_top() + vec2(-60.0, 18.0);
    h.drag(strip, strip - vec2(90.0, 150.0), |_| {});
    let moved = window(&h, Dock::Console);
    assert_eq!(moved, first.translate(vec2(-90.0, -150.0)));
    let corner = moved.max - vec2(4.0, 4.0);
    h.drag(corner, corner + vec2(50.0, -40.0), |_| {});
    let sized = window(&h, Dock::Console);
    assert_eq!(
        (sized.min, sized.max),
        (moved.min, moved.max + vec2(50.0, -40.0))
    );
    let edge = ui_shell::pos2(sized.max.x - 3.0, sized.center().y);
    h.drag(edge, edge - vec2(4000.0, 0.0), |_| {});
    let least = window(&h, Dock::Console);
    assert_eq!(least.width(), layout::MIN_WINDOW.x);
    assert_eq!(least.height(), sized.height());
    // Wide enough again for two tabs.
    let edge = ui_shell::pos2(least.max.x - 3.0, least.center().y);
    h.drag(edge, edge + vec2(200.0, 0.0), |_| {});
    // Another tab joins it from the main surface; the Game cannot.
    let into = h.tab(Dock::Console);
    h.drag(h.tab(Dock::Game), into, |h| {
        assert!(!h.editor.layout.view().dropping(), "not there");
    });
    assert_eq!(slot(&h, Dock::Game), 0);
    h.drag(h.tab(Dock::History), into + vec2(30.0, 0.0), |_| {});
    assert_eq!(tabs(&h, Dock::Console), [Dock::Console, Dock::History]);
    // A split in the window, and its gap.
    let body = h.leaf(Dock::History);
    let lower = ui_shell::pos2(body.center().x, body.max.y - 20.0);
    h.drag(h.tab(Dock::Console), lower, |_| {});
    assert_eq!(slot(&h, Dock::Console), 1);
    let gap = h.editor.layout.view().gap(1, 1).unwrap().center();
    h.drag(gap, gap - vec2(0.0, 30.0), |_| {});
    let moved = h.editor.layout.view().gap(1, 1).unwrap().center();
    assert!((moved.y - (gap.y - 30.0)).abs() < 1.5, "{gap:?} {moved:?}");
    // Two quick clicks on it: both parts are as high.
    for _ in 0..2 {
        h.button(moved, true);
        h.button(moved, false);
    }
    h.settle();
    let spec = layout::to_spec(h.state());
    assert_eq!(spec["windows"][0]["node"]["fraction"], 0.5);
    // Back among the tabs at the bottom, before Problems.
    let problems = h.tab(Dock::Problems);
    for tab in [Dock::Console, Dock::History] {
        h.drag(h.tab(tab), problems - vec2(20.0, 0.0), |_| {});
    }
    assert!(h.state().windows.is_empty());
    let bottom = tabs(&h, Dock::Assets);
    let at = |tab| bottom.iter().position(|t| *t == tab).unwrap();
    assert!(at(Dock::Assets) < at(Dock::Console) && at(Dock::Console) < at(Dock::Problems));
    // Escape ends a drag where it is.
    let before = layout::to_spec(h.state());
    let from = h.tab(Dock::Problems);
    h.frame(vec![Event::PointerMoved(from)]);
    h.button(from, true);
    let away = h.leaf(Dock::Game).center();
    h.frame(vec![Event::PointerMoved(away)]);
    assert!(h.editor.layout.view().dropping());
    h.frame(vec![Event::Key {
        key: ui_shell::Key::Escape,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::NONE,
    }]);
    h.button(away, false);
    h.settle();
    let mut after = layout::to_spec(h.state());
    // Only shown by the press.
    after["main"]["b"]["a"]["b"]["active"] = before["main"]["b"]["a"]["b"]["active"].clone();
    assert_eq!(after, before);
}

#[test]
fn the_window_on_top_takes_the_click_and_a_click_puts_one_on_top() {
    let mut h = Harness::new();
    // Two windows, the second over the right part of the first.
    h.editor.prefs.layouts.insert(
        "Two".into(),
        json!({"v":1,"main":{"tabs":["scene","graphs"],"active":0},"windows":[
            {"rect":[200,200,300,300],"node":{"tabs":["console","trace"],"active":0}},
            {"rect":[260,190,300,300],"node":{"tabs":["history","changes"],"active":0}}]}),
    );
    h.editor
        .run_command_with("layout.load", Some("Two"))
        .unwrap();
    h.settle();
    let both = h.tab(Dock::Trace);
    assert!(
        h.leaf(Dock::History).contains(both),
        "it is under the other"
    );
    h.click(both);
    assert!(h.editor.dock_shows(Dock::Console), "the lower one got it");
    let order = |h: &Harness| h.state().windows.iter().map(|w| w.slot).collect::<Vec<_>>();
    assert_eq!(order(&h), [1, 2]);
    // Its content comes on top, and gets the focus, with a click in it.
    h.click(ui_shell::pos2(230.0, 400.0));
    assert_eq!(order(&h), [2, 1]);
    assert_eq!(layout::focused(h.state()), Some(Dock::Console));
    h.click(both);
    assert!(h.editor.dock_shows(Dock::Trace));
    // A command puts the other one back on top, in the shell too.
    h.editor.run_command("window.changes").unwrap();
    h.settle();
    assert_eq!(order(&h), [1, 2]);
    h.click(both);
    assert!(h.editor.dock_shows(Dock::Trace) && order(&h) == [1, 2]);
    // The right button raises too, and it stays so.
    let low = ui_shell::pos2(230.0, 400.0);
    for pressed in [true, false] {
        h.frame(vec![
            Event::PointerMoved(low),
            Event::PointerButton {
                pos: low,
                button: PointerButton::Secondary,
                pressed,
                modifiers: Modifiers::NONE,
            },
        ]);
    }
    h.settle();
    assert_eq!(order(&h), [2, 1]);
    let top = h.ctx.layer_id_at(both).unwrap();
    assert_eq!(top, h.ctx.layer_id_at(low).unwrap());
    h.editor.run_command("window.changes").unwrap();
    h.settle();
    // A smaller main window: the strip can still be reached, and nothing is written.
    let spec = layout::to_spec(h.state());
    h.screen = Rect::from_min_size(Pos2::ZERO, vec2(240.0, 190.0));
    h.settle();
    assert!(h.screen.intersects(h.leaf(Dock::Changes)));
    assert_eq!(layout::to_spec(h.state()), spec);
}

#[test]
fn the_menu_of_a_leaf_has_the_tabs_without_room_and_closes_the_shown_one() {
    let mut h = Harness::new();
    let mut d = super::bars::drive::Driver::new(&h.editor);
    h.editor
        .run_command_with("layout.load", Some("Classic"))
        .unwrap();
    h.screen.max.x = 700.0;
    h.settle();
    assert!(h.editor.layout.view().tab(Dock::Changes).is_some());
    assert_eq!(h.editor.layout.view().tab(Dock::Trace), None, "no room");
    let more = h.editor.rects["panel:more:changes"].center();
    h.click(more);
    assert!(d.open_panel_menu(&mut h.editor));
    assert_eq!(d.checked(), ["Changes"]);
    let runs = d.pick_open(&mut h.editor, "Event Trace");
    assert!(runs.is_empty());
    h.settle();
    assert!(h.editor.dock_shows(Dock::Trace));
    assert!(
        h.editor.layout.view().tab(Dock::Trace).is_some(),
        "it is seen"
    );
    assert_eq!(h.editor.layout.view().tab(Dock::Changes), None);
    // Dropped behind the hidden ones: the order counts them.
    let last = h.editor.layout.view().tab(Dock::Trace).unwrap();
    h.drag(
        h.tab(Dock::Hierarchy),
        last.right_center() + vec2(8.0, 0.0),
        |_| {},
    );
    let bottom = tabs(&h, Dock::Trace);
    assert_eq!(bottom.last(), Some(&Dock::Hierarchy));
    let more = h.editor.rects["panel:more:hierarchy"].center();
    h.click(more);
    assert!(d.open_panel_menu(&mut h.editor));
    d.pick_open(&mut h.editor, "Close Hierarchy");
    h.settle();
    assert!(!layout::is_open(h.state(), Dock::Hierarchy));
    // The right button on a tab shows it and opens the same menu.
    let profiler = h.tab(Dock::Profiler);
    for pressed in [true, false] {
        h.frame(vec![
            Event::PointerMoved(profiler),
            Event::PointerButton {
                pos: profiler,
                button: PointerButton::Secondary,
                pressed,
                modifiers: Modifiers::NONE,
            },
        ]);
    }
    h.settle();
    assert!(h.editor.dock_shows(Dock::Profiler));
    assert!(d.open_panel_menu(&mut h.editor));
    d.pick_open(&mut h.editor, "Move to a Window");
    h.settle();
    assert_ne!(slot(&h, Dock::Profiler), 0);
    assert_eq!(tabs(&h, Dock::Profiler), [Dock::Profiler]);
    // The menu of a leaf that shows something else now is gone.
    let more = h.editor.rects["panel:more:scene"].center();
    h.click(more);
    assert!(d.open_panel_menu(&mut h.editor));
    h.editor.run_command("window.game").unwrap();
    h.frame(vec![]);
    d.menu_open(&mut h.editor);
    assert!(!d.check_panel_menu(&h.editor, &h.ctx));
}

#[test]
fn a_small_pull_is_a_click_and_a_gap_leaves_room_for_both_parts() {
    let mut h = Harness::new();
    h.settle();
    // A click that slips a little shows the tab, which stays where it is.
    let console = h.tab(Dock::Console);
    h.frame(vec![Event::PointerMoved(console)]);
    h.button(console, true);
    h.frame(vec![Event::PointerMoved(console + vec2(4.0, 0.0))]);
    assert!(!h.editor.layout.view().dropping());
    h.button(console + vec2(4.0, 0.0), false);
    h.settle();
    assert!(h.editor.dock_shows(Dock::Console));
    // Drawn again when something else is shown, and only then.
    h.editor.panels.mark_drawn();
    h.frame(vec![]);
    assert!(!h.editor.panels.stale("dock"));
    h.editor.run_command("window.problems").unwrap();
    h.frame(vec![]);
    assert!(h.editor.panels.stale("dock"));
    // The gap under the Scene has the resize cursor, the 3D view beside it does not.
    let gap = h.editor.layout.view().gap(0, 6).unwrap();
    let cursor = |h: &mut Harness, at: Pos2| {
        h.frame(vec![Event::PointerMoved(at)]);
        h.frame(vec![]).cursor_icon
    };
    let resize = ui_shell::CursorIcon::ResizeVertical;
    assert_eq!(cursor(&mut h, gap.center()), resize);
    let above = ui_shell::pos2(gap.center().x, gap.min.y - 2.0);
    assert_ne!(cursor(&mut h, above), resize);
    // Pulled as far as it goes, the Hierarchy can still be seen.
    let gap = h.editor.layout.view().gap(0, 1).unwrap().center();
    h.drag(gap, ui_shell::pos2(0.0, gap.y), |_| {});
    let width = h.leaf(Dock::Hierarchy).width();
    assert!((width - 80.0).abs() < 1.5, "{width}");
    // The leaf of a closed tab keeps the focus.
    assert!(h.editor.layout.dock.select(Dock::Console));
    assert!(layout::close(&mut h.editor.layout.dock, Dock::Console));
    assert_eq!(layout::focused(h.state()), Some(Dock::Assets));
}

/// `AXIOM_PANEL_PNG` writes the picture.
#[test]
fn the_dock_is_drawn_with_the_3d_view_open_and_a_window_over_it() {
    let mut h = Harness::new();
    h.editor.run_command("window.world").unwrap();
    let Some(pixels) =
        super::panel::testing::picture(&mut h.editor, &h.runtime, "dock", [1280, 768])
    else {
        eprintln!("no GPU: not checked");
        return;
    };
    let at = |p: Pos2| {
        let k = (p.y as usize * 1280 + p.x as usize) * 4;
        [pixels[k + 2], pixels[k + 1], pixels[k]]
    };
    let rgb = |c: ui_shell::Color32| [c.r(), c.g(), c.b()];
    let near = |a: [u8; 3], b: [u8; 3]| a.iter().zip(b).all(|(a, b)| a.abs_diff(b) < 4);
    // Nothing is drawn over the 3D view: the target was cleared to black.
    let view = h.editor.viewport;
    let free = ui_shell::pos2(view.max.x - 40.0, view.center().y);
    assert_eq!(at(free), [0, 0, 0]);
    // The strips have the ground of the panels, a window too.
    for tab in [Dock::Hierarchy, Dock::World] {
        let strip = h.editor.layout.view().leaf_of(tab).unwrap();
        let p = ui_shell::pos2(strip.max.x - 50.0, strip.min.y + 8.0);
        assert!(
            near(at(p), rgb(super::theme::SURFACE)),
            "{tab:?} {:?}",
            at(p)
        );
    }
    let tab = h.editor.layout.view().tab(Dock::Assets).unwrap();
    let p = ui_shell::pos2(tab.min.x + 5.0, tab.center().y);
    assert!(near(at(p), rgb(super::theme::ACCENT_SOFT)), "{:?}", at(p));
}
