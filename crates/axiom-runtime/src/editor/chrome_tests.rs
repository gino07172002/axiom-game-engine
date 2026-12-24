//! M-UI chrome driven by real egui input: the top bar, the Hierarchy toolbar, card menus and
//! the status bar run the same registry commands (and produce the same writes) as the menus,
//! the palette and `editor_view {command}`.
use super::{bars::drive::Driver, Action, Editor};
use crate::world::WorldRuntime;
use axiom_core::{Request, Store, World};
use egui::{vec2, Event, Modifiers, PointerButton, Pos2, Rect};

fn lab() -> World {
    serde_json::from_str(include_str!("../../../../content/editor-lab/world.json")).unwrap()
}

struct Harness {
    ctx: egui::Context,
    editor: Editor,
    runtime: WorldRuntime,
}

impl Harness {
    fn new() -> Self {
        let runtime = WorldRuntime::new(lab(), 1, crate::installed_registry()).unwrap();
        let mut editor = Editor::new(lab(), 1, None);
        editor.set_component_hints(&crate::installed_registry().authoring);
        Self {
            ctx: egui::Context::default(),
            editor,
            runtime,
        }
    }
    fn run(&mut self, events: Vec<Event>) -> (Vec<Action>, egui::FullOutput) {
        let mut actions = vec![];
        let (editor, runtime) = (&mut self.editor, &self.runtime);
        let out = self.ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1366.0, 768.0))),
                events,
                ..Default::default()
            },
            |ctx| actions = editor.draw(ctx, runtime),
        );
        (actions, out)
    }
    fn frame(&mut self) -> egui::FullOutput {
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
    for key in ["inspector:position.z", "inspector:scale.z"] {
        let z = rects[key];
        assert!(z.is_positive() && z.max.x <= 1366.0 - 4.0, "{key} {z:?}");
    }
    // A very narrow Hierarchy moves the selection commands into "…" (still reachable there).
    let mut narrow = Harness::new();
    narrow.editor.select(Some("stage/crate".into()));
    let (editor, runtime) = (&mut narrow.editor, &narrow.runtime);
    for _ in 0..2 {
        let _ = narrow.ctx.run(
            egui::RawInput {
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
    let z = rects["inspector:position.z"];
    assert!(z.max.x <= 1024.0, "{z:?}");
}
