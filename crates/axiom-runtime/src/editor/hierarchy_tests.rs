//! Hierarchy interaction tests driven by real input events (pointer, keys, text).
use super::{Action, Editor};
use crate::ui_shell;
use crate::ui_shell::{pos2, vec2, Event, Key, Modifiers, PointerButton, Pos2, Rect};
use crate::world::WorldRuntime;
use axiom_core::{CoreEdit, Edit, Entity, Request, Store, Transform, World};

fn lab() -> World {
    serde_json::from_str(include_str!("../../../../content/editor-lab/world.json")).unwrap()
}

struct Harness {
    ctx: ui_shell::Context,
    editor: Editor,
    runtime: WorldRuntime,
}

impl Harness {
    fn new(world: World) -> Self {
        let runtime = WorldRuntime::new(world.clone(), 1, crate::installed_registry()).unwrap();
        Self {
            ctx: ui_shell::Context::default(),
            editor: Editor::new(world, 1, None),
            runtime,
        }
    }
    fn frame(&mut self, events: Vec<Event>) -> Vec<Action> {
        let mut actions = vec![];
        let (editor, runtime) = (&mut self.editor, &self.runtime);
        let _ = self.ctx.run(
            ui_shell::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1280.0, 760.0))),
                events,
                ..Default::default()
            },
            |ctx| actions = editor.draw(ctx, runtime),
        );
        actions
    }
    fn rect(&self, key: &str) -> Rect {
        *self
            .editor
            .rects
            .get(key)
            .unwrap_or_else(|| panic!("{key} not drawn; have {:?}", self.editor.rects.keys()))
    }
    /// Clicks `label` in the menu the panel asked for.
    fn pick(&mut self, label: &str) -> Vec<Action> {
        let mut bars = super::bars::drive::Driver::new(&self.editor);
        assert!(bars.open_panel_menu(&mut self.editor), "no menu");
        bars.pick_open(&mut self.editor, label)
    }
    /// Press and release `button` at `at` over two frames; returns the actions of both.
    fn click(&mut self, at: Pos2, button: PointerButton) -> Vec<Action> {
        let press = |pressed| Event::PointerButton {
            pos: at,
            button,
            pressed,
            modifiers: Modifiers::NONE,
        };
        let mut actions = self.frame(vec![Event::PointerMoved(at), press(true)]);
        actions.extend(self.frame(vec![press(false)]));
        actions
    }
    fn key(&mut self, key: Key, modifiers: Modifiers) -> Vec<Action> {
        self.frame(vec![Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        }])
    }
}

/// The single edit batch written by `actions`.
fn edits(actions: &[Action]) -> Vec<Edit> {
    let [Action::Write {
        request: Request::Apply { edits, .. },
        ..
    }] = actions
    else {
        panic!("expected exactly one write, got {}", actions.len());
    };
    edits.clone()
}

fn json(edits: Vec<Edit>) -> serde_json::Value {
    serde_json::to_value(edits).unwrap()
}

fn commit(world: &World, edits: Vec<Edit>) -> World {
    let mut store =
        Store::memory_with(crate::installed_registry().authoring, world.clone()).unwrap();
    store
        .execute(Request::Apply {
            expected_rev: None,
            edits,
        })
        .unwrap();
    store.current().unwrap().1
}

#[test]
fn context_menu_rename_commits_cjk_label() {
    let mut h = Harness::new(lab());
    h.frame(vec![]);
    let row = h.rect("label:stage/crate").center();
    // Right-click selects the row and opens the context menu.
    h.click(row, PointerButton::Secondary);
    assert_eq!(h.editor.selected.as_deref(), Some("stage/crate"));
    assert!(h.pick("Rename").is_empty());
    assert!(
        h.editor.renaming.is_some(),
        "Rename starts the inline editor"
    );
    h.frame(vec![]);
    let ctrl = Modifiers::CTRL | Modifiers::COMMAND;
    h.key(Key::A, ctrl);
    h.frame(vec![Event::Text("信號箱 A".into())]);
    assert_eq!(h.editor.renaming.as_ref().unwrap().text, "信號箱 A");
    let actions = h.key(Key::Enter, Modifiers::NONE);
    let edits = edits(&actions);
    assert_eq!(
        json(edits.clone()),
        json(axiom_core::ops::rename(&lab(), "stage/crate", "信號箱 A").unwrap())
    );
    let after = commit(&lab(), edits);
    assert_eq!(
        after.entity("stage/crate").unwrap().label.as_deref(),
        Some("信號箱 A")
    );
    assert!(h.editor.renaming.is_none());
}

#[test]
fn f2_rename_then_escape_cancels_without_writing() {
    let mut h = Harness::new(lab());
    h.editor.select(Some("stage/crate".into()));
    h.frame(vec![]);
    assert!(h.key(Key::F2, Modifiers::NONE).is_empty());
    assert!(h.editor.renaming.is_some(), "F2 starts renaming");
    h.frame(vec![]);
    h.frame(vec![Event::Text("zzz".into())]);
    assert!(h.editor.renaming.as_ref().unwrap().text.ends_with("zzz"));
    let actions = h.key(Key::Escape, Modifiers::NONE);
    assert!(actions.is_empty(), "Esc writes nothing");
    assert!(h.editor.renaming.is_none());
    assert_eq!(
        h.editor.selected.as_deref(),
        Some("stage/crate"),
        "Esc in the text box does not also clear the selection"
    );
    // Enter with unchanged text writes nothing either.
    h.key(Key::F2, Modifiers::NONE);
    h.frame(vec![]);
    assert!(h.key(Key::Enter, Modifiers::NONE).is_empty());
}

/// Drags the row of `from` to `to_y` inside the row of `onto`, releasing there.
fn drag_row(h: &mut Harness, from: &str, onto: &str, fraction: f32) -> Vec<Action> {
    h.frame(vec![]);
    let start = h.rect(&format!("row:{from}"));
    // Grab the label (the drag source), not the eye/lock toggles at the row start.
    let grab = pos2(start.left() + 80.0, start.center().y);
    let target = h.rect(&format!("row:{onto}"));
    let drop = pos2(
        target.left() + 80.0,
        target.top() + target.height() * fraction,
    );
    let button = |pos, pressed| Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    };
    let mut actions = h.frame(vec![Event::PointerMoved(grab), button(grab, true)]);
    for step in 1..=6 {
        let p = grab + (drop - grab) * (step as f32 / 6.0);
        actions.extend(h.frame(vec![Event::PointerMoved(p)]));
    }
    actions.extend(h.frame(vec![button(drop, false)]));
    actions.extend(h.frame(vec![]));
    actions
}

#[test]
fn drop_on_row_edges_reorders_and_on_the_middle_reparents() {
    let mut h = Harness::new(lab());
    let actions = drag_row(&mut h, "stage/camera", "stage/floor", 0.1);
    assert_eq!(
        json(edits(&actions)),
        json(vec![Edit::Core(CoreEdit::MoveEntity {
            id: "stage/camera".into(),
            before: Some("stage/floor".into()),
        })]),
        "top edge = move before"
    );
    let mut h = Harness::new(lab());
    let actions = drag_row(&mut h, "stage/floor", "stage/beacon", 0.9);
    assert_eq!(
        json(edits(&actions)),
        json(
            axiom_core::ops::move_entity(
                &lab(),
                "stage/floor",
                &axiom_core::ops::Order::After("stage/beacon".into())
            )
            .unwrap()
        ),
        "bottom edge = move after"
    );
    let mut h = Harness::new(lab());
    let actions = drag_row(&mut h, "stage/crate", "stage/beacon", 0.5);
    assert!(
        matches!(edits(&actions).as_slice(), [Edit::Core(CoreEdit::Reparent { entity, parent: Some(p), .. })] if entity == "stage/crate" && p == "stage/beacon"),
        "middle = reparent (existing behaviour)"
    );
}

#[test]
fn hierarchy_rows_follow_the_authored_order() {
    let mut h = Harness::new(lab());
    h.frame(vec![]);
    let y = |h: &Harness, id: &str| h.rect(&format!("row:{id}")).top();
    assert!(y(&h, "stage/floor") < y(&h, "stage/camera"));
    let moved = commit(
        &lab(),
        axiom_core::ops::move_entity(
            &lab(),
            "stage/camera",
            &axiom_core::ops::Order::Before("stage/floor".into()),
        )
        .unwrap(),
    );
    h.editor.update(2, moved, true);
    h.frame(vec![]);
    assert!(y(&h, "stage/camera") < y(&h, "stage/floor"));
}

#[test]
fn hidden_and_locked_flags_persist_per_world_in_prefs_only() {
    let dir = std::env::temp_dir().join(format!("axiom-view-flags-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("lab.editor-prefs.json");
    let mut h = Harness::new(lab());
    h.editor.set_prefs_path(path.clone());
    h.editor.select(Some("stage/rack".into()));
    h.frame(vec![]);
    assert!(
        h.key(Key::H, Modifiers::NONE).is_empty(),
        "H writes nothing"
    );
    assert!(
        h.key(Key::L, Modifiers::NONE).is_empty(),
        "L writes nothing"
    );
    assert_eq!(*h.editor.world, lab());
    // Clicking the eye of another row toggles that row only.
    let eye = h.rect("eye:stage/beacon").center();
    assert!(h.click(eye, PointerButton::Primary).is_empty());
    h.editor.flush_prefs();
    let mut again = Editor::new(lab(), 1, None);
    again.set_prefs_path(path.clone());
    let hidden = again.view_flagged(false);
    assert_eq!(
        hidden.iter().map(String::as_str).collect::<Vec<_>>(),
        ["stage/beacon", "stage/rack", "stage/rack/cargo"],
        "descendants inherit"
    );
    assert!(again.view_flagged(true).contains("stage/rack/cargo"));
    // Another world in the same prefs file is unaffected.
    let other = Editor::new(World::empty("other"), 1, None);
    assert!(other.view_flagged(false).is_empty());
    // Toggling again shows it.
    h.editor.select(Some("stage/rack".into()));
    h.key(Key::H, Modifiers::NONE);
    assert!(!h.editor.view_flagged(false).contains("stage/rack"));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn context_menu_create_child_and_prefab_and_select_children() {
    let mut h = Harness::new(lab());
    h.frame(vec![]);
    let row = h.rect("label:stage/rack").center();
    h.click(row, PointerButton::Secondary);
    h.frame(vec![]);
    assert!(h.pick("Select Children").is_empty());
    assert_eq!(h.editor.selection(), ["stage/rack", "stage/rack/cargo"]);
    h.frame(vec![]);
    let row = h.rect("label:stage/beacon").center();
    h.click(row, PointerButton::Secondary);
    assert_eq!(
        h.editor.selection(),
        ["stage/beacon"],
        "right-click on an unselected row selects it"
    );
    h.frame(vec![]);
    let actions = h.pick("Create Prefab From Selection");
    assert_eq!(
        json(edits(&actions)),
        json(
            axiom_core::ops::create_prefab(&lab(), None, "stage/beacon")
                .unwrap()
                .edits
        )
    );
}

#[test]
fn hierarchy_with_2000_objects_draws_only_visible_rows() {
    let mut world = World::empty("big");
    world.capabilities.insert("render".into(), 1);
    for i in 0..2000 {
        let mut e = Entity::new(format!("obj/{i:04}"));
        e.label = Some(format!("Object {i}"));
        let transform = Transform {
            position: [(i % 50) as f32, 0.0, (i / 50) as f32],
            ..Default::default()
        };
        e.set("core.transform", transform).unwrap();
        world.entities.push(e);
        if i % 10 != 0 {
            world.relations.push(axiom_core::Relation {
                source: format!("obj/{i:04}"),
                kind: "parent".into(),
                target: format!("obj/{:04}", i - i % 10),
            });
        }
    }
    let mut h = Harness::new(world);
    h.frame(vec![]);
    let times: Vec<f64> = (0..20)
        .map(|_| {
            let t = std::time::Instant::now();
            h.frame(vec![]);
            t.elapsed().as_secs_f64() * 1000.0
        })
        .collect();
    let rows = h
        .editor
        .rects
        .keys()
        .filter(|k| k.starts_with("row:"))
        .count();
    assert!(rows > 10 && rows < 80, "{rows} rows laid out of 2000");
    let mut sorted = times.clone();
    sorted.sort_by(f64::total_cmp);
    eprintln!(
        "hierarchy 2000 objects ({} build): {rows} rows laid out; full editor frame median {:.2} ms, max {:.2} ms over 20 frames",
        if cfg!(debug_assertions) { "debug" } else { "release" },
        sorted[10],
        sorted[19]
    );
    // Selecting the last object scrolls it into view and lays out its row.
    h.editor.select(Some("obj/1999".into()));
    h.frame(vec![]);
    h.frame(vec![]);
    assert!(h.editor.rects.contains_key("row:obj/1999"));
}

/// Workstream E: the first-party Sakura Plaza demo is organized in group folders like the
/// mockup, built with `group` (ops::create_group), and the Hierarchy shows them as a
/// collapsible folder tree.
#[test]
fn sakura_plaza_is_a_folder_tree_of_groups() {
    let registry = crate::installed_registry();
    let world = axiom_core::ContentPackage::load("../../content/plaza", &registry.authoring)
        .unwrap()
        .world;
    let graph = axiom_core::scene_edit::Hierarchy::new(&world);
    let label = |id: &str| world.entity(id).unwrap().label.clone().unwrap_or_default();
    let roots: Vec<String> = graph.children[&None].iter().map(|id| label(id)).collect();
    assert_eq!(roots, ["Environment", "Lighting", "Characters", "Cameras"]);
    let under =
        |id: &str| -> Vec<String> { graph.children[&Some(id)].iter().map(|c| label(c)).collect() };
    assert_eq!(
        under("env"),
        ["PlazaFloor", "Buildings", "Props", "Vegetation"]
    );
    assert!(under("env/props").contains(&"Fountain".to_owned()));
    assert!(under("characters").contains(&"Axiom_Long".to_owned()));
    // Groups are plain objects (no components besides the transform): folder rows.
    let mut h = Harness::new(world);
    h.frame(vec![]);
    h.frame(vec![]);
    for group in ["env", "env/buildings", "env/props", "env/vegetation"] {
        h.rect(&format!("fold:{group}"));
    }
    // A fold arrow collapses the folder: its children leave the tree.
    let fold = h.rect("fold:env").center();
    h.click(fold, PointerButton::Primary);
    assert!(h.editor.collapsed.contains("env"));
    h.frame(vec![]);
    assert!(h.editor.rects.contains_key("row:env"));
    assert!(!h.editor.rects.contains_key("row:env/props"));
}

fn press(at: Pos2, button: PointerButton, pressed: bool) -> Event {
    Event::PointerButton {
        pos: at,
        button,
        pressed,
        modifiers: Modifiers::NONE,
    }
}

#[test]
fn a_toolbar_button_and_a_menu_are_for_the_selection_they_were_opened_on() {
    let left = PointerButton::Primary;
    let mut h = Harness::new(lab());
    h.editor.select(Some("stage/crate".into()));
    h.frame(vec![]);
    let delete = h.rect("hierarchy:edit.delete").center();
    h.frame(vec![Event::PointerMoved(delete), press(delete, left, true)]);
    h.editor.select(Some("stage/beacon".into()));
    h.frame(vec![]);
    assert!(h.frame(vec![press(delete, left, false)]).is_empty());
    assert_eq!(edits(&h.click(delete, left)).len(), 1, "pressed anew");
    // A right click on one of several selected objects keeps them all.
    h.editor.extra.insert("stage/crate".into());
    h.frame(vec![]);
    let both = h.editor.selection();
    let row = h.rect("label:stage/crate").center();
    h.click(row, PointerButton::Secondary);
    assert_eq!(h.editor.selection(), both);
    assert_eq!(both.len(), 2);
    h.editor.extra.clear();
    h.frame(vec![]);
    // The menu of a row closes when something else is selected.
    let row = h.rect("label:stage/beacon").center();
    h.click(row, PointerButton::Secondary);
    let mut bars = super::bars::drive::Driver::new(&h.editor);
    assert!(bars.open_panel_menu(&mut h.editor));
    assert!(bars.check_panel_menu(&h.editor, &h.ctx));
    h.editor.select(Some("stage/crate".into()));
    h.frame(vec![]);
    bars.frame(&h.editor);
    assert!(!bars.check_panel_menu(&h.editor, &h.ctx));
}

#[test]
fn rows_are_picked_by_what_they_are_and_folded_by_their_arrow() {
    let left = PointerButton::Primary;
    let mut h = Harness::new(lab());
    h.frame(vec![]);
    let crate_row = h.rect("label:stage/crate").center();
    assert!(h.click(crate_row, left).is_empty());
    assert_eq!(h.editor.selected.as_deref(), Some("stage/crate"));
    // With Ctrl one more.
    let beacon = h.rect("label:stage/beacon").center();
    let ctrl = Modifiers::CTRL | Modifiers::COMMAND;
    let button = |pressed| Event::PointerButton {
        pos: beacon,
        button: left,
        pressed,
        modifiers: ctrl,
    };
    let runtime = &h.runtime;
    for events in [
        vec![Event::PointerMoved(beacon), button(true)],
        vec![button(false)],
    ] {
        let input = ui_shell::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1280.0, 760.0))),
            events,
            modifiers: ctrl,
            ..Default::default()
        };
        let _ = h.ctx.run(input, |ctx| {
            h.editor.draw(ctx, runtime);
        });
    }
    assert_eq!(h.editor.selection(), ["stage/crate", "stage/beacon"]);
    // The row under the pointer is another one before the button is up: nothing is picked.
    let rack = h.rect("label:stage/rack").center();
    h.frame(vec![Event::PointerMoved(rack), press(rack, left, true)]);
    let first = axiom_core::ops::Order::Before("stage/floor".into());
    let moved = axiom_core::ops::move_entity(&lab(), "stage/camera", &first).unwrap();
    let mut world = commit(&lab(), moved);
    world.entities.retain(|e| e.id != "stage/beacon");
    h.editor.update(2, world, true);
    h.frame(vec![press(rack, left, false)]);
    assert_ne!(h.editor.selected.as_deref(), Some("stage/camera"));
    // The arrow folds and selects nothing.
    let mut h = Harness::new(lab());
    h.frame(vec![]);
    let fold = h.rect("fold:stage/rack").center();
    h.click(fold, left);
    assert!(h.editor.collapsed.contains("stage/rack") && h.editor.selected.is_none());
    assert!(!h.editor.rects.contains_key("row:stage/rack/cargo"));
    // Selecting what is in it opens it again.
    h.editor.select(Some("stage/rack/cargo".into()));
    h.frame(vec![]);
    h.frame(vec![]);
    assert!(h.editor.rects.contains_key("row:stage/rack/cargo"));
}

#[test]
fn a_drop_on_the_count_makes_a_root_and_escape_or_the_row_itself_do_nothing() {
    let left = PointerButton::Primary;
    let drag = |h: &mut Harness, to: Pos2, before_up: Vec<Event>| {
        let from = h.rect("label:stage/rack/cargo").center();
        let mut actions = h.frame(vec![Event::PointerMoved(from), press(from, left, true)]);
        actions.extend(h.frame(vec![Event::PointerMoved(from + vec2(0.0, 9.0))]));
        assert!(ui_shell::DragAndDrop::has_any_payload(&h.ctx));
        actions.extend(h.frame(vec![Event::PointerMoved(to)]));
        actions.extend(h.frame(before_up));
        actions.extend(h.frame(vec![press(to, left, false)]));
        actions.extend(h.frame(vec![]));
        assert!(!ui_shell::DragAndDrop::has_any_payload(&h.ctx));
        actions
    };
    let mut h = Harness::new(lab());
    h.frame(vec![]);
    let count = h.rect("hierarchy:count").left_center() + vec2(20.0, 0.0);
    let actions = drag(&mut h, count, vec![]);
    assert!(matches!(
        edits(&actions).as_slice(),
        [Edit::Core(CoreEdit::Reparent { entity, parent: None, .. })] if entity == "stage/rack/cargo"
    ));
    let mut h = Harness::new(lab());
    h.frame(vec![]);
    let own = h.rect("label:stage/rack/cargo").center();
    assert!(drag(&mut h, own, vec![]).is_empty());
    let escape = Event::Key {
        key: Key::Escape,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::NONE,
    };
    assert!(drag(&mut h, count, vec![escape]).is_empty());
}

#[test]
fn scenes_are_created_switched_and_deleted_from_the_menu() {
    let left = PointerButton::Primary;
    let mut h = Harness::new(lab());
    h.frame(vec![]);
    let more = |h: &mut Harness, entry: &str| {
        let at = h.rect("hierarchy:more").center();
        assert!(h.click(at, left).is_empty());
        let mut actions = h.pick(entry);
        actions.extend(h.frame(vec![]));
        h.frame(vec![]);
        actions
    };
    assert!(more(&mut h, "New scene…").is_empty());
    let field = h.rect("hierarchy:scene_text").center();
    h.click(field, left);
    h.frame(vec![Event::Text("night".into())]);
    let actions = h.key(Key::Enter, Modifiers::NONE);
    let created = edits(&actions);
    assert_eq!(
        json(created.clone()),
        json(axiom_core::ops::create_scene(&lab(), "night", true).unwrap())
    );
    let world = commit(&lab(), created);
    h.editor.update(2, world.clone(), true);
    h.editor.scene = Some("night".into());
    h.frame(vec![]);
    let actions = more(&mut h, "Deactivate scene night");
    assert_eq!(
        json(edits(&actions)),
        json(axiom_core::ops::set_scene_active(&world, "night", false).unwrap())
    );
    // Deleting asks first, and only for the scene that is shown.
    assert!(more(&mut h, "Delete scene night").is_empty());
    let delete = h.rect("hierarchy:scene_delete").center();
    h.editor.scene = None;
    h.frame(vec![]);
    h.frame(vec![]);
    assert!(!h.editor.rects.contains_key("hierarchy:scene_delete"));
    h.editor.scene = Some("night".into());
    more(&mut h, "Delete scene night");
    let actions = h.click(delete, left);
    assert_eq!(
        json(edits(&actions)),
        json(axiom_core::ops::delete_scene(&world, "night").unwrap())
    );
}

#[test]
fn a_rename_is_committed_by_a_click_elsewhere_and_dropped_with_its_row() {
    let left = PointerButton::Primary;
    let start = || {
        let mut h = Harness::new(lab());
        h.editor.select(Some("stage/crate".into()));
        h.frame(vec![]);
        h.key(Key::F2, Modifiers::NONE);
        h.frame(vec![]);
        h.key(Key::A, Modifiers::CTRL | Modifiers::COMMAND);
        h.frame(vec![Event::Text("box".into())]);
        h
    };
    let mut h = start();
    let field = h.rect("rename");
    assert!(h.rect("row:stage/crate").contains_rect(field), "{field:?}");
    let count = h.rect("hierarchy:count").center();
    let mut actions = h.click(count, left);
    actions.extend(h.frame(vec![]));
    let renamed = axiom_core::ops::rename(&lab(), "stage/crate", "box").unwrap();
    assert_eq!(json(edits(&actions)), json(renamed));
    // Filtered away: there is nothing to type into, and shortcuts work again.
    let mut h = start();
    h.editor.search = "beacon".into();
    assert!(h.frame(vec![]).is_empty());
    assert!(h.editor.renaming.is_none());
}

#[test]
fn an_idle_hierarchy_is_neither_made_nor_drawn_again() {
    let mut h = Harness::new(lab());
    h.editor.select(Some("stage/crate".into()));
    for _ in 0..3 {
        h.frame(vec![]);
    }
    h.editor.panels.mark_drawn();
    let builds = h.editor.hierarchy.builds;
    for _ in 0..30 {
        assert!(h.frame(vec![]).is_empty());
    }
    assert!(!h.editor.panels.stale("hierarchy"));
    assert_eq!(h.editor.hierarchy.builds, builds);
    // What it shows changed.
    h.editor.search = "tag:none".into();
    h.frame(vec![]);
    assert_eq!(h.editor.hierarchy.builds, builds + 1);
    assert!(h.editor.panels.stale("hierarchy"));
}

/// Writes `hierarchy.png` to `AXIOM_PANEL_PNG`.
#[test]
fn the_hierarchy_is_drawn() {
    let mut h = Harness::new(lab());
    h.editor.select(Some("stage/crate".into()));
    h.editor.extra.insert("stage/beacon".into());
    h.editor.set_view_flag(&["stage/rack".into()], false);
    let size = [1280, 768];
    let name = "hierarchy";
    let Some(pixels) = super::panel::testing::picture(&mut h.editor, &h.runtime, name, size) else {
        return;
    };
    let row = h.rect("row:stage/crate");
    let count = |c: ui_shell::Color32| {
        let mut count = 0;
        for y in row.top() as usize..row.bottom() as usize {
            for x in row.left() as usize..row.right() as usize {
                let at = (y * 1280 + x) * 4;
                let near = |a: u8, b: u8| a.abs_diff(b) < 4;
                let p = &pixels[at..at + 3];
                count += usize::from(near(p[0], c.b()) && near(p[1], c.g()) && near(p[2], c.r()));
            }
        }
        count
    };
    assert!(count(super::theme::ACCENT_SOFT) > 1000);
    assert!(count(super::theme::ACCENT) > 100, "the edge of the first");
}

#[test]
fn a_command_that_does_not_fit_the_toolbar_is_in_the_menu() {
    use super::bars::BarRun;
    let tools = [
        "edit.duplicate",
        "edit.delete",
        "edit.rename",
        "object.group",
        "edit.frame",
    ];
    let mut counts = vec![];
    for fraction in [0.1, 0.12, 0.14, 0.16, 0.3] {
        let mut h = Harness::new(lab());
        let hierarchy = serde_json::json!({"tabs": ["hierarchy"], "active": 0});
        let scene = serde_json::json!({"tabs": ["scene"], "active": 0});
        let main =
            serde_json::json!({"split": "h", "fraction": fraction, "a": hierarchy, "b": scene});
        let spec = serde_json::json!({"v": 1, "main": main, "windows": []});
        h.editor.layout.dock = super::layout::from_spec(&spec).unwrap().0;
        h.editor.select(Some("stage/crate".into()));
        h.frame(vec![]);
        h.frame(vec![]);
        let count = h.rect("hierarchy:count");
        let more = h.rect("hierarchy:more").center();
        h.click(more, PointerButton::Primary);
        let menu = h.editor.panel_menu.take().expect("it opened");
        let menu = (menu.items)(&h.editor);
        let mut fit = 0;
        for tool in tools {
            let button = h.editor.rects.get(&format!("hierarchy:{tool}"));
            let listed = menu
                .iter()
                .any(|item| matches!(&item.run, BarRun::Command(id, _) if *id == tool));
            assert_ne!(button.is_some(), listed, "{tool} at {fraction}");
            if let Some(button) = button {
                assert!(button.right() < more.x, "{tool} at {fraction}");
                assert!(button.width() > 15.0, "{tool} at {fraction}");
                fit += 1;
            }
        }
        assert!(more.x < count.right() + 8.0, "{more:?} {count:?}");
        counts.push(fit);
    }
    assert!(
        counts.is_sorted() && counts[0] < 5 && counts[4] == 5,
        "{counts:?}"
    );
}

#[test]
fn a_command_picked_for_one_selection_does_not_run_on_another() {
    use super::bars::BarRun;
    for (id, other, writes) in [
        ("edit.delete", false, 1),
        ("edit.delete", true, 0),
        ("play.start", true, 1),
    ] {
        let mut h = Harness::new(lab());
        h.editor.select(Some("stage/crate".into()));
        h.frame(vec![]);
        h.editor.queue_runs(vec![BarRun::Command(id, None)]);
        if other {
            h.editor.select(Some("stage/beacon".into()));
        }
        assert_eq!(h.frame(vec![]).len(), writes, "{id} {other}");
    }
}

#[test]
fn a_press_counts_only_while_the_picture_is_of_the_same_selection() {
    let left = PointerButton::Primary;
    let mut h = Harness::new(lab());
    h.editor.select(Some("stage/crate".into()));
    h.frame(vec![]);
    let delete = h.rect("hierarchy:edit.delete").center();
    h.frame(vec![Event::PointerMoved(delete), press(delete, left, true)]);
    h.editor.select(Some("stage/beacon".into()));
    h.frame(vec![]);
    h.editor.select(Some("stage/crate".into()));
    assert!(h.frame(vec![press(delete, left, false)]).is_empty());
    // The scene filter is not about the selection.
    let filter = h.rect("hierarchy:filter").center();
    h.frame(vec![Event::PointerMoved(filter), press(filter, left, true)]);
    h.editor.select(Some("stage/beacon".into()));
    h.frame(vec![press(filter, left, false)]);
    assert!(h.editor.panel_menu.is_some());
}

#[test]
fn each_click_of_a_frame_is_where_it_was() {
    let left = PointerButton::Primary;
    let mut h = Harness::new(lab());
    h.frame(vec![]);
    let eye = h.rect("eye:stage/crate").center();
    let name = h.rect("label:stage/beacon").center();
    let click = |at| {
        [
            Event::PointerMoved(at),
            press(at, left, true),
            press(at, left, false),
        ]
    };
    h.frame([click(eye), click(name)].concat());
    assert!(h
        .editor
        .prefs
        .hidden
        .values()
        .any(|s| s.contains("stage/crate")));
    assert_eq!(h.editor.selected.as_deref(), Some("stage/beacon"));
    // Down on the eye and up on the padlock is neither.
    let (eye, lock) = (h.rect("eye:stage/floor"), h.rect("lock:stage/floor"));
    let between = eye.right_center() + (lock.left_center() - eye.right_center()) * 0.5;
    let [on_eye, on_lock] = [-2.0, 2.0].map(|x| between + vec2(x, 0.0));
    h.frame(vec![Event::PointerMoved(on_eye), press(on_eye, left, true)]);
    h.frame(vec![Event::PointerMoved(on_lock)]);
    h.frame(vec![press(on_lock, left, false)]);
    let locked = h.editor.prefs.locked.values();
    assert_eq!(locked.map(|s| s.len()).sum::<usize>(), 0);
    assert!(!h
        .editor
        .prefs
        .hidden
        .values()
        .any(|s| s.contains("stage/floor")));
    assert_eq!(h.editor.selected.as_deref(), Some("stage/beacon"));
}

#[test]
fn a_drop_is_where_the_left_button_came_up() {
    let left = PointerButton::Primary;
    let start = || {
        let mut h = Harness::new(lab());
        h.frame(vec![]);
        let from = h.rect("label:stage/rack/cargo").center();
        h.frame(vec![Event::PointerMoved(from), press(from, left, true)]);
        h.frame(vec![Event::PointerMoved(from + vec2(0.0, 9.0))]);
        h
    };
    let mut h = start();
    let crate_row = h.rect("label:stage/crate").center();
    let beacon = h.rect("label:stage/beacon").center();
    let mut actions = h.frame(vec![
        Event::PointerMoved(crate_row),
        press(crate_row, left, false),
        Event::PointerMoved(beacon),
    ]);
    actions.extend(h.frame(vec![]));
    assert!(matches!(
        edits(&actions).as_slice(),
        [Edit::Core(CoreEdit::Reparent { parent: Some(p), .. })] if p == "stage/crate"
    ));
    // The other button does not finish it.
    let mut h = start();
    let right = PointerButton::Secondary;
    let mut actions = h.frame(vec![
        Event::PointerMoved(beacon),
        press(beacon, right, true),
    ]);
    actions.extend(h.frame(vec![press(beacon, right, false)]));
    assert!(actions.is_empty(), "{} writes", actions.len());
}

#[test]
fn a_shortcut_after_a_click_out_of_a_field_is_the_editors() {
    let left = PointerButton::Primary;
    let mut h = Harness::new(lab());
    h.frame(vec![]);
    let field = h.rect("hierarchy:search").center();
    let row = h.rect("label:stage/crate").center();
    let delete = Event::Key {
        key: Key::Delete,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::NONE,
    };
    h.editor.select(Some("stage/crate".into()));
    h.frame(vec![]);
    let field = [
        Event::PointerMoved(field),
        press(field, left, true),
        press(field, left, false),
    ];
    let row = [
        Event::PointerMoved(row),
        press(row, left, true),
        press(row, left, false),
    ];
    let events = [&field[..], &row[..], std::slice::from_ref(&delete)].concat();
    assert_eq!(edits(&h.frame(events)).len(), 1);
    let mut h = Harness::new(lab());
    h.editor.select(Some("stage/crate".into()));
    h.frame(vec![]);
    let events = [&field[..], std::slice::from_ref(&delete)].concat();
    assert!(h.frame(events).is_empty(), "the field has it");
}

#[test]
fn a_drag_after_a_click_of_the_same_frame_lands_where_it_was_let_go() {
    let left = PointerButton::Primary;
    let mut h = Harness::new(lab());
    h.frame(vec![]);
    let [crate_, beacon] =
        ["stage/rack/cargo", "stage/beacon"].map(|id| h.rect(&format!("label:{id}")).center());
    let count = h.rect("hierarchy:count").center();
    let step = crate_ + ui_shell::vec2(12.0, 0.0);
    let events = vec![
        Event::PointerMoved(beacon),
        press(beacon, left, true),
        press(beacon, left, false),
        Event::PointerMoved(crate_),
        press(crate_, left, true),
        Event::PointerMoved(step),
        Event::PointerMoved(count),
        press(count, left, false),
    ];
    let edits = edits(&h.frame(events));
    assert!(matches!(
        edits.as_slice(),
        [Edit::Core(CoreEdit::Reparent { entity, parent: None, .. })] if entity == "stage/rack/cargo"
    ));
}

#[test]
fn a_press_that_a_held_button_blocks_leaves_the_keyboard_with_the_field() {
    let [left, right] = [PointerButton::Primary, PointerButton::Secondary];
    let mut h = Harness::new(lab());
    h.frame(vec![]);
    let field = h.rect("hierarchy:search").center();
    let row = h.rect("label:stage/crate").center();
    h.editor.clipboard = vec!["stage/crate".into()];
    let mut events = vec![Event::PointerMoved(field), press(field, left, true)];
    events.extend([Event::PointerMoved(row), press(row, right, true)]);
    events.push(Event::Paste("zz".into()));
    assert!(h.frame(events).is_empty());
    assert_eq!(h.editor.search, "zz");
    // Out of the panel nothing blocks it: what comes then is the editor's, and only its.
    let mut h = Harness::new(lab());
    h.frame(vec![]);
    h.editor.clipboard = vec!["stage/crate".into()];
    let outside = ui_shell::pos2(700.0, 300.0);
    let mut events = vec![Event::PointerMoved(field)];
    events.extend([press(field, left, true), press(field, left, false)]);
    events.extend([Event::PointerMoved(outside), press(outside, left, true)]);
    events.push(Event::Paste("zz".into()));
    assert_eq!(h.frame(events).len(), 1);
    assert_eq!(h.editor.search, "");
}

#[test]
fn each_queued_command_goes_by_the_selection_it_was_picked_for() {
    use super::bars::BarRun;
    let mut h = Harness::new(lab());
    h.editor.clipboard = vec!["stage/crate".into()];
    h.editor.select(Some("stage/crate".into()));
    h.frame(vec![]);
    let run = |id| BarRun::Command(id, None);
    h.editor
        .queue_runs(vec![run("edit.delete"), run("edit.paste")]);
    h.editor.select(Some("stage/beacon".into()));
    let mut runs = std::mem::take(&mut h.editor.bar_runs);
    runs.push(run("edit.duplicate"));
    h.editor.queue_runs(runs);
    let actions = h.frame(vec![]);
    assert_eq!(actions.len(), 2, "the paste and the second selection's");
}

#[test]
fn the_commands_that_need_a_selection_are_known() {
    use super::commands::{COMMANDS, SELECTION_COMMANDS};
    let mut h = Harness::new(lab());
    h.editor.select(None);
    h.editor.clipboard = vec!["stage/crate".into()];
    let needs = |id: &str| {
        h.editor
            .command_blocked(id)
            .is_some_and(|why| why == "nothing selected")
    };
    for command in COMMANDS {
        assert!(
            !needs(command.id) || SELECTION_COMMANDS.contains(&command.id),
            "{}",
            command.id
        );
    }
    for id in SELECTION_COMMANDS {
        assert!(COMMANDS.iter().any(|c| c.id == *id), "{id}");
    }
}
