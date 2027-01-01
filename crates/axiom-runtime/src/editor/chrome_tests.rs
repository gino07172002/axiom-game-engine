//! M-UI chrome driven by real input: the top bar, the Hierarchy toolbar, card menus and
//! the status bar run the same registry commands (and produce the same writes) as the menus,
//! the palette and `editor_view {command}`.
use super::{bars::drive::Driver, Action, Editor};
use crate::ui_shell;
use crate::ui_shell::{vec2, Event, Modifiers, PointerButton, Pos2, Rect};
use crate::world::WorldRuntime;
use axiom_core::{Request, Store, World};

fn lab() -> World {
    serde_json::from_str(include_str!("../../../../content/editor-lab/world.json")).unwrap()
}

struct Harness {
    ctx: ui_shell::Context,
    editor: Editor,
    runtime: WorldRuntime,
}

impl Harness {
    fn new() -> Self {
        let runtime = WorldRuntime::new(lab(), 1, crate::installed_registry()).unwrap();
        let mut editor = Editor::new(lab(), 1, None);
        editor.set_component_hints(&crate::installed_registry().authoring);
        Self {
            ctx: ui_shell::Context::default(),
            editor,
            runtime,
        }
    }
    fn run(&mut self, events: Vec<Event>) -> (Vec<Action>, ui_shell::Output) {
        let mut actions = vec![];
        let (editor, runtime) = (&mut self.editor, &self.runtime);
        let out = self.ctx.run(
            ui_shell::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1366.0, 768.0))),
                events,
                ..Default::default()
            },
            |ctx| actions = editor.draw(ctx, runtime),
        );
        (actions, out)
    }
    fn frame(&mut self) -> ui_shell::Output {
        self.run(vec![]).1
    }
    fn click(&mut self, key: &str) -> Vec<Action> {
        let at = self
            .editor
            .rects
            .get(key)
            .unwrap_or_else(|| panic!("{key} not drawn"))
            .center();
        let press = |pressed| Event::PointerButton {
            pos: at,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        let mut actions = self.run(vec![Event::PointerMoved(at), press(true)]).0;
        actions.extend(self.run(vec![press(false)]).0);
        actions
    }
    /// Opens the menu of a panel's button, then clicks its entry `item`.
    fn pick(&mut self, menu: &str, item: &str) -> Vec<Action> {
        assert!(self.click(menu).is_empty());
        let mut bars = Driver::new(&self.editor);
        assert!(bars.open_panel_menu(&mut self.editor), "no menu");
        bars.pick_open(&mut self.editor, item)
    }
}

/// The edits of the single write in `actions`.
fn edits(actions: &[Action]) -> String {
    match actions {
        [Action::Write {
            request: Request::Apply { edits, .. },
            ..
        }] => serde_json::to_string(edits).unwrap(),
        other => panic!("expected one write, got {}", other.len()),
    }
}

#[test]
fn top_bar_runs_the_play_and_undo_commands() {
    let editor = &mut Harness::new().editor;
    let mut d = Driver::new(editor);
    // Edit mode: no stray "Maximized" toggle; Run is the registry's play.start.
    assert!(!d.shown("chip"));
    assert!(d.text("Run").is_some() && d.text("REV 1").is_some());
    assert!(d.text("Agent API  off").is_some());
    assert!(matches!(d.click(editor, "play").as_slice(), [Action::Play]));
    // The target drop-down flips the Play Maximized preference (play.maximize) and then shows
    // it next to Run; picking it again changes nothing.
    let maximized = "Play Maximized (whole window)";
    for _ in 0..2 {
        assert!(d.pick(editor, d.place("target"), maximized).is_empty());
        assert!(editor.prefs.play_maximized);
        assert!(d.text("Maximized").is_some());
    }
    // Pause / Step / Stop are disabled outside Play (their commands say why).
    assert!(editor.command_blocked("play.stop").is_some());
    assert!(d.click(editor, "stop").is_empty());
    // Undo after a write: the icon sends the same restore as Edit > Undo.
    assert!(d.click(editor, "undo").is_empty());
    editor.undo.push(1);
    let undo = d.click(editor, "undo");
    assert!(matches!(
        undo.as_slice(),
        [Action::Restore {
            rev: 1,
            redo: false
        }]
    ));
    // Gear = Preferences; Agent API = the AI / Protocol tab.
    d.click(editor, "preferences");
    assert!(editor.show_prefs);
    d.click(editor, "agent");
    assert!(editor.dock_shows(super::Dock::Agent));
}

#[test]
fn a_click_on_the_bars_runs_at_the_end_of_the_next_frame() {
    let mut h = Harness::new();
    h.frame();
    let run = super::bars::BarRun::Command("play.start", None);
    h.editor.bar_runs.push(run);
    assert!(matches!(h.run(vec![]).0.as_slice(), [Action::Play]));
    assert!(h.run(vec![]).0.is_empty(), "once");
}

#[test]
fn hierarchy_toolbar_runs_the_same_commands_as_the_menus() {
    let mut h = Harness::new();
    h.editor.select(Some("stage/crate".into()));
    h.frame();
    // Duplicate / Create Group icons = edit.duplicate / object.group.
    let via_icon = edits(&h.click("hierarchy:edit.duplicate"));
    let mut reference = Editor::new(lab(), 1, Some("stage/crate".into()));
    assert_eq!(
        via_icon,
        edits(&reference.run_command("edit.duplicate").unwrap())
    );
    let via_icon = edits(&h.click("hierarchy:object.group"));
    assert_eq!(
        via_icon,
        edits(&reference.run_command("object.group").unwrap())
    );
    // Add ▾ Cube = object.cube.
    let via_add = edits(&h.pick("hierarchy:add", "Cube"));
    assert_eq!(
        via_add,
        edits(&reference.run_command("object.cube").unwrap())
    );
    // Rename icon starts the inline rename (edit.rename).
    h.click("hierarchy:edit.rename");
    assert!(h.editor.renaming.is_some());
    // Without a selection the selection commands are disabled.
    let mut h = Harness::new();
    h.frame();
    assert!(h.click("hierarchy:edit.delete").is_empty());
    assert!(h.click("hierarchy:object.group").is_empty());
}

#[test]
fn scene_toolbar_icons_run_the_tool_and_view_commands() {
    let mut h = Harness::new();
    h.frame();
    h.click("scene:tool.rotate");
    assert!(h.editor.tool == super::Tool::Rotate);
    h.click("scene:view.snap");
    assert!(h.editor.prefs.snap);
    let local = h.editor.prefs.local_space;
    h.click("scene:view.space");
    assert_eq!(h.editor.prefs.local_space, !local);
    // Fullscreen is the registry command (handled by the host window).
    assert!(matches!(
        h.click("scene:view.fullscreen").as_slice(),
        [Action::ToggleFullscreen]
    ));
}

#[test]
fn status_bar_shows_the_render_counters_and_switches_mode() {
    let mut h = Harness::new();
    h.editor.frame_stats = crate::render::FrameStats {
        draw_calls: 7,
        shadow_draw_calls: 0,
        triangles: 1_234_567,
        ui_draw_calls: 3,
        local_lights_culled: 0,
        local_lights_dropped: 0,
    };
    h.editor.gpu_alloc = Some(256 * 1024 * 1024);
    let editor = &mut h.editor;
    let mut d = Driver::new(editor);
    for text in [
        "Draw 7 + 3 UI",
        "Tris 1,234,567",
        "GPU alloc 256 MiB",
        "Entities 6",
    ] {
        assert!(d.text(text).is_some(), "{text}");
    }
    editor.gpu_alloc = None;
    d.frame(editor);
    assert!(d.text("VRAM –").is_some());
    editor.vram = Some(crate::vram::VramReading::Bytes {
        local: 300 << 20,
        shared: 0,
        budget: 2 << 30,
    });
    d.frame(editor);
    assert!(d.text("VRAM 300 MiB").is_some());
    // Play Mode = play.start; while editing, Edit Mode does nothing.
    assert!(d.click(editor, "edit_mode").is_empty());
    assert!(matches!(
        d.click(editor, "play_mode").as_slice(),
        [Action::Play]
    ));
}

#[test]
fn renderer_counters_add_up() {
    let mut s = crate::render::FrameStats::default();
    s.add(1, 1);
    s.add(2, 24);
    assert_eq!((s.draw_calls, s.triangles), (3, 25));
}

#[test]
fn group_command_commits_like_acl_through_the_toolbar() {
    let mut h = Harness::new();
    let mut store = Store::memory_with(crate::installed_registry().authoring, lab()).unwrap();
    h.editor.select(Some("stage/crate".into()));
    h.editor.extra.insert("stage/beacon".into());
    h.frame();
    let actions = h.click("hierarchy:object.group");
    let [Action::Write { request, .. }] = actions.as_slice() else {
        panic!("one write");
    };
    store.execute(request.clone()).unwrap();
    let mut acl = Store::memory_with(crate::installed_registry().authoring, lab()).unwrap();
    acl.execute(Request::Acl {
        text: "group entities[id=stage/crate,id=stage/beacon]".into(),
        preview: false,
        expected_rev: None,
        propose: false,
    })
    .unwrap();
    assert_eq!(store.current().unwrap().1, acl.current().unwrap().1);
}

#[test]
fn narrow_panels_keep_the_hierarchy_toolbar_and_transform_fields_on_screen() {
    // 1366×768 (the harness screen): the Hierarchy toolbar and the Inspector's X / Y / Z
    // fields stay inside their panels instead of running off the right edge.
    let mut h = Harness::new();
    h.editor.select(Some("stage/crate".into()));
    for _ in 0..3 {
        h.frame();
    }
    let rects = &h.editor.rects;
    let row = rects["row:stage/crate"];
    let more = rects["hierarchy:more"];
    assert!(more.max.x <= row.max.x + 1.0, "{more:?} vs row {row:?}");
    for cmd in [
        "edit.duplicate",
        "edit.delete",
        "edit.rename",
        "object.group",
        "edit.frame",
    ] {
        if let Some(r) = rects.get(&format!("hierarchy:{cmd}")) {
            assert!(r.max.x < more.min.x, "{cmd} {r:?} overlaps … {more:?}");
        }
    }
    for key in ["form:/transform/position/2", "form:/transform/scale/2"] {
        let z = rects[key];
        assert!(z.is_positive() && z.max.x <= 1366.0 - 4.0, "{key} {z:?}");
    }
    // A very narrow Hierarchy moves the selection commands into "…" (still reachable there).
    let mut narrow = Harness::new();
    narrow.editor.select(Some("stage/crate".into()));
    let (editor, runtime) = (&mut narrow.editor, &narrow.runtime);
    for _ in 0..2 {
        let _ = narrow.ctx.run(
            ui_shell::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1024.0, 640.0))),
                ..Default::default()
            },
            |ctx| {
                editor.draw(ctx, runtime);
            },
        );
    }
    let rects = &narrow.editor.rects;
    let row = rects["row:stage/crate"];
    assert!(rects["hierarchy:more"].max.x <= row.max.x + 1.0);
    assert!(rects["hierarchy:add"].max.x <= row.max.x);
    let z = rects["form:/transform/position/2"];
    assert!(z.max.x <= 1024.0, "{z:?}");
}

fn two_cameras() -> (World, Harness) {
    let mut store = Store::memory_with(crate::installed_registry().authoring, lab()).unwrap();
    let acl = Request::Acl {
        text: "create camera id=second".into(),
        preview: false,
        expected_rev: None,
        propose: false,
    };
    store.execute(acl).unwrap();
    let world = store.current().unwrap().1;
    let mut h = Harness::new();
    h.runtime = WorldRuntime::new(world.clone(), 1, crate::installed_registry()).unwrap();
    h.editor = Editor::new(world.clone(), 1, None);
    h.editor.run_command("window.game").unwrap();
    h.frame();
    h.frame();
    (world, h)
}

#[test]
fn the_menus_of_the_scene_view_change_what_it_shows() {
    use super::{look::DisplayMode, viewport::ViewMode};
    let mut h = Harness::new();
    h.frame();
    h.frame();
    h.pick("scene:view_mode", "Top (ortho)");
    h.frame();
    assert!(h.editor.orbit.mode == ViewMode::Top);
    assert!(h.editor.panels.says("scene_bar", ViewMode::Top.name()));
    h.pick("scene:view.display_mode", "Unlit");
    h.frame();
    assert!(h.editor.look.display == DisplayMode::Unlit);
    assert!(h.editor.panels.says("scene_bar", "Unlit"));
    // The window with the increments opens and closes with its button.
    for open in [true, false] {
        h.click("scene:snap_steps");
        h.frame();
        assert_eq!(h.editor.snap_open, open);
    }
    // A command that cannot run now is not run.
    let at = h.editor.orbit.mode;
    h.editor.prefs.snap_move = 0.25;
    h.frame();
    assert!(h.editor.panels.says("scene_bar", "Snap 0.25 m"));
    assert!(h.editor.orbit.mode == at);
}

#[test]
fn the_controls_of_the_game_view_pick_what_it_shows_and_write_the_main_camera() {
    let (world, mut h) = two_cameras();
    h.pick("game:aspect", "4:3");
    h.frame();
    assert_eq!(h.editor.prefs.game_aspect, "4:3");
    // The one that is the main one already cannot be set.
    assert!(h.click("game:main").is_empty());
    assert!(h.pick("game:camera", "second").is_empty());
    h.frame();
    h.frame();
    assert_eq!(h.editor.game.camera.as_deref(), Some("second"));
    let actions = h.click("game:main");
    let [Action::Write { request, .. }] = actions.as_slice() else {
        panic!("{} actions", actions.len());
    };
    let written = |request: Request| {
        let registry = crate::installed_registry().authoring;
        let mut store = Store::memory_with(registry, world.clone()).unwrap();
        store.execute(request).unwrap();
        store.current().unwrap().1
    };
    let acl = Request::Acl {
        text: "camera main second".into(),
        preview: false,
        expected_rev: None,
        propose: false,
    };
    assert_eq!(written(request.clone()), written(acl));
}

#[test]
fn the_bars_over_the_views_are_not_drawn_again_while_nothing_changes() {
    let mut h = Harness::new();
    let game = two_cameras().1;
    for (h, bar) in [(&mut h, "scene_bar"), (&mut { game }, "game_bar")] {
        for _ in 0..4 {
            h.frame();
        }
        h.editor.panels.mark_drawn();
        for _ in 0..10 {
            h.frame();
        }
        assert!(!h.editor.panels.stale(bar), "{bar}");
    }
}

#[test]
fn the_bars_over_the_views_are_drawn() {
    use super::panel::testing::picture;
    let mut h = Harness::new();
    if picture(&mut h.editor, &h.runtime, "scene-bar", [1024, 600]).is_none() {
        return;
    }
    let mut h = two_cameras().1;
    h.editor.previewing = true;
    picture(&mut h.editor, &h.runtime, "game-bar", [1024, 600]);
}

#[test]
fn a_camera_picked_right_before_the_button_is_the_one_it_sets() {
    let (_, mut h) = two_cameras();
    // The button is of the camera of the pick that has yet to be taken.
    h.editor.game.camera = Some("second".into());
    h.frame();
    h.frame();
    let main = h.editor.world.entities.iter();
    let main = main.filter(|e| e.components.contains_key("render.camera") && e.id != "second");
    let main = main.map(|e| e.id.clone()).next().unwrap();
    let at = h.editor.rects["game:main"].center();
    h.editor.panel_pick = Some(("game_camera", main.clone()));
    let button = |pressed| Event::PointerButton {
        pos: at,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    };
    let (actions, _) = h.run(vec![Event::PointerMoved(at), button(true), button(false)]);
    assert_eq!(h.editor.game.camera, Some(main));
    assert!(actions.is_empty(), "the one it is already");
}

#[test]
fn the_menu_of_the_cameras_closes_when_the_world_changes() {
    let (world, mut h) = two_cameras();
    h.click("game:camera");
    let mut bars = Driver::sized(&h.editor, [1400, 1300], 1.0);
    assert!(bars.open_panel_menu(&mut h.editor));
    bars.frame(&h.editor);
    assert!(bars.entry("second").is_some());
    h.editor.update(2, world, true);
    bars.frame(&h.editor);
    assert!(bars.entry("second").is_none());
}

/// The marks over the Scene are drawn again when one changed, not for the frame rate, and the
/// pointer goes through them.
#[test]
fn the_marks_over_the_scene_are_drawn_again_only_when_they_change() {
    let mut h = Harness::new();
    h.frame();
    h.frame();
    let texts = h.editor.scene_marks.texts();
    assert!(texts.iter().any(|t| t == "Perspective"), "{texts:?}");
    assert!(texts.iter().any(|t| t.starts_with("RMB orbit")));
    assert_eq!(h.editor.fps_mark.texts(), ["FPS 0  |  0.0 ms"]);
    h.editor.panels.mark_drawn();
    h.editor.fps = 50.0;
    h.frame();
    assert_eq!(h.editor.fps_mark.texts(), ["FPS 50  |  20.0 ms"]);
    assert!(h.editor.panels.stale("scene_fps"));
    assert!(!h.editor.panels.stale("scene_marks"));
    h.editor.run_command("view.top").unwrap();
    h.frame();
    assert!(h.editor.panels.stale("scene_marks"));
    // Nor is the frame of the Game.
    h.editor.run_command("window.game").unwrap();
    h.frame();
    h.editor.panels.mark_drawn();
    h.frame();
    assert!(!h.editor.panels.stale("game_marks"));
}
