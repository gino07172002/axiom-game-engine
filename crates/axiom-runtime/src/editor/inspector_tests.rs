//! Inspector 2.0 driven by real input: typed fields commit once per interaction, Esc
//! cancels, arrays, mixed multi-object values, the entity picker and Hierarchy drops, the
//! component header and the create-command options dialogs. Every write is compared with
//! the ACL line an agent would send.
use super::bars::drive::Driver;
use super::{Action, Editor};
use crate::ui_shell;
use crate::ui_shell::{pos2, vec2, Event, Key, Modifiers, PointerButton, Pos2, Rect};
use crate::world::WorldRuntime;
use axiom_core::{Edit, Request, Store, World};
use serde_json::{json, Value};

fn lab() -> World {
    serde_json::from_str(include_str!("../../../../content/editor-lab/world.json")).unwrap()
}

fn acl(world: &World, script: &str) -> World {
    let mut store =
        Store::memory_with(crate::installed_registry().authoring, world.clone()).unwrap();
    store
        .execute(Request::Acl {
            text: script.into(),
            preview: false,
            expected_rev: None,
            propose: false,
        })
        .unwrap_or_else(|e| panic!("acl {script:?}: {e:#}"));
    store.current().unwrap().1
}

struct Harness {
    ctx: ui_shell::Context,
    editor: Editor,
    runtime: WorldRuntime,
    store: Store,
    screen: ui_shell::Vec2,
}

impl Harness {
    fn new(world: World) -> Self {
        let registry = crate::installed_registry();
        let runtime = WorldRuntime::new(world.clone(), 1, crate::installed_registry()).unwrap();
        let mut editor = Editor::new(world.clone(), 1, None);
        editor.set_component_hints(&registry.authoring);
        // Inspector at full height: the fields under test are on screen without scrolling.
        editor
            .run_command_with("layout.load", Some("Tall Inspector"))
            .unwrap();
        Self {
            ctx: ui_shell::Context::default(),
            editor,
            runtime,
            store: Store::memory_with(registry.authoring, world).unwrap(),
            screen: vec2(1400.0, 1300.0),
        }
    }
    fn frame(&mut self, events: Vec<Event>) -> Vec<Action> {
        let mut actions = vec![];
        let screen = self.screen;
        let (editor, runtime) = (&mut self.editor, &self.runtime);
        let _ = self.ctx.run(
            ui_shell::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, screen)),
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
            .unwrap_or_else(|| panic!("{key} not drawn; have {:?}", self.keys("form:")))
    }
    fn keys(&self, prefix: &str) -> Vec<&String> {
        let mut keys: Vec<&String> = self
            .editor
            .rects
            .keys()
            .filter(|k| k.starts_with(prefix))
            .collect();
        keys.sort();
        keys
    }
    fn click(&mut self, key: &str) -> Vec<Action> {
        let at = self.rect(key).center();
        let mut actions = self.frame(vec![Event::PointerMoved(at), press(at, true)]);
        actions.extend(self.frame(vec![press(at, false)]));
        actions
    }
    /// Picks `item` in the menu of the component that is open.
    fn menu(&mut self, item: &str) -> Vec<Action> {
        self.click("component:menu");
        self.pick(item)
    }
    fn key(&mut self, key: Key) -> Vec<Action> {
        self.frame(vec![Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        }])
    }
    /// Presses on `key`, moves `dx` px over `steps` frames (no write may appear while held)
    /// and returns the actions of the release frame.
    fn drag(&mut self, key: &str, dx: f32, steps: usize) -> Vec<Action> {
        let from = self.rect(key).center();
        assert!(self
            .frame(vec![Event::PointerMoved(from), press(from, true)])
            .is_empty());
        let mut at = from;
        for step in 1..=steps {
            at = from + vec2(dx * step as f32 / steps as f32, 0.0);
            let held = self.frame(vec![Event::PointerMoved(at)]);
            assert!(
                held.is_empty(),
                "a write while the drag is held (step {step})"
            );
        }
        self.frame(vec![press(at, false)])
    }
    /// Picks `label` in the menu a panel opened.
    fn pick(&mut self, label: &str) -> Vec<Action> {
        let mut bars = Driver::sized(&self.editor, [1400, 1300], 1.0);
        assert!(bars.open_panel_menu(&mut self.editor), "no menu");
        let mut actions = bars.pick_open(&mut self.editor, label);
        actions.extend(self.frame(vec![]));
        actions
    }
    /// Commits the single write in `actions` like the host and shows the new revision.
    fn commit(&mut self, actions: Vec<Action>) -> Vec<Edit> {
        let [Action::Write {
            request: Request::Apply { edits, .. },
            ..
        }] = actions.as_slice()
        else {
            panic!("expected exactly one write, got {}", actions.len());
        };
        let edits = edits.clone();
        let previous = self.editor.rev;
        self.store
            .execute(Request::Apply {
                expected_rev: None,
                edits: edits.clone(),
            })
            .unwrap();
        let (rev, world) = self.store.current().unwrap();
        self.editor.update(rev, world, true);
        self.editor.record_apply(previous);
        edits
    }
    fn world(&self) -> World {
        self.store.current().unwrap().1
    }
    fn value(&self, id: &str, component: &str, pointer: &str) -> Value {
        let world = self.world();
        let e = world.entity(id).unwrap();
        world.resolved_components(e)[component]
            .pointer(pointer)
            .cloned()
            .unwrap_or(Value::Null)
    }
    fn open(&mut self, id: &str, component: &str) {
        self.editor.select(Some(id.into()));
        self.frame(vec![]);
        self.frame(vec![]);
        if self.editor.draft.as_ref().unwrap().component != component {
            self.click(&format!("component:{component}"));
            self.frame(vec![]);
        }
        assert_eq!(self.editor.draft.as_ref().unwrap().component, component);
    }
}

fn press(pos: Pos2, pressed: bool) -> Event {
    Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    }
}

/// The world the editor's writes produced equals the ACL script's.
fn assert_same(h: &Harness, start: &World, script: &str) {
    assert_eq!(
        h.world(),
        acl(start, script),
        "editor and `{script}` diverge"
    );
}

#[test]
fn dragging_a_field_commits_once_on_release_and_undo_restores_it() {
    let start = acl(&lab(), "create light point id=lamp");
    let mut h = Harness::new(start.clone());
    h.open("lamp", "render.light");
    let before = h.value("lamp", "render.light", "/intensity");
    let rev = h.editor.rev;
    // 12 frames of dragging: nothing is written while held, one revision on release.
    let released = h.drag("form:/intensity", 60.0, 12);
    let edits = h.commit(released);
    assert_eq!(h.editor.rev, rev + 1);
    assert_eq!(edits.len(), 1);
    let after = h.value("lamp", "render.light", "/intensity");
    assert!(
        after.as_f64().unwrap() > before.as_f64().unwrap(),
        "{before} -> {after}"
    );
    assert_same(
        &h,
        &start,
        &format!("set lamp render.light/intensity {after}"),
    );
    // The component stays open after the commit and the next frames write nothing.
    for _ in 0..3 {
        assert!(h.frame(vec![]).is_empty());
    }
    assert_eq!(h.editor.draft.as_ref().unwrap().component, "render.light");
    // Undo appends a revision restoring the value.
    let [Action::Restore {
        rev: target,
        redo: false,
    }] = h.editor.run_command("edit.undo").unwrap()[..]
    else {
        panic!("expected an undo");
    };
    let current = h.editor.rev;
    h.store
        .execute(Request::Undo {
            rev: target,
            expected_rev: Some(current),
        })
        .unwrap();
    assert_eq!(h.value("lamp", "render.light", "/intensity"), before);
}

#[test]
fn an_edit_made_while_an_earlier_one_is_saving_waits_and_is_kept() {
    let start = acl(&lab(), "create light point id=lamp");
    let mut h = Harness::new(start.clone());
    h.open("lamp", "render.light");
    // The host is still saving an earlier write: the released drag waits, nothing is sent.
    h.editor.saving = 1;
    let released = h.drag("form:/intensity", 40.0, 4);
    assert!(released.is_empty());
    assert!(h.editor.dirty());
    let value = h.editor.draft.as_ref().unwrap().form.as_ref().unwrap()["intensity"].clone();
    // The earlier write's staged world arrives: the edit in progress is not reset.
    let staged = std::sync::Arc::new(h.editor.world.as_ref().clone());
    h.editor.apply_staged(staged, None);
    assert!(h.editor.dirty());
    // Saved: the waiting edit commits once.
    h.editor.saving = 0;
    let actions = h.frame(vec![]);
    h.commit(actions);
    assert_same(
        &h,
        &start,
        &format!("set lamp render.light/intensity {value}"),
    );
}

#[test]
fn escape_without_live_mode_keeps_the_draft() {
    let start = acl(&lab(), "create light point id=lamp");
    let mut h = Harness::new(start);
    h.editor.prefs.live_inspector = false;
    h.open("lamp", "render.light");
    assert!(
        h.drag("form:/intensity", 40.0, 4).is_empty(),
        "batch mode never commits"
    );
    assert!(h.key(Key::Escape).is_empty());
    assert!(
        h.editor.dirty(),
        "Esc must not discard an unapplied batch draft"
    );
}

#[test]
fn escape_cancels_a_drag_or_a_typed_value_without_a_revision() {
    let start = acl(&lab(), "create light point id=lamp");
    let mut h = Harness::new(start.clone());
    h.open("lamp", "render.light");
    let field = h.rect("form:/intensity").center();
    // Drag, Esc while still holding, keep moving, release: nothing written.
    h.frame(vec![Event::PointerMoved(field), press(field, true)]);
    h.frame(vec![Event::PointerMoved(field + vec2(30.0, 0.0))]);
    assert!(h.editor.dirty());
    let mut actions = h.key(Key::Escape);
    actions.extend(h.frame(vec![Event::PointerMoved(field + vec2(60.0, 0.0))]));
    actions.extend(h.frame(vec![press(field + vec2(60.0, 0.0), false)]));
    actions.extend(h.frame(vec![]));
    assert!(actions.is_empty(), "Esc must cancel the drag");
    assert!(!h.editor.dirty());
    assert_eq!(h.world(), start);
    // Click to type a value, then Esc: nothing written either.
    h.click("form:/intensity");
    let mut actions = h.frame(vec![Event::Text("7".into())]);
    actions.extend(h.key(Key::Escape));
    actions.extend(h.frame(vec![]));
    assert!(actions.is_empty(), "Esc must cancel the typed value");
    assert_eq!(h.world(), start);
    // The light preview showed the draft only while it was being dragged.
    assert!(h.editor.draft.as_ref().is_some_and(|d| !d.form_dirty));
}

#[test]
fn array_items_add_insert_reorder_and_remove_like_acl() {
    let start = lab();
    let mut h = Harness::new(start.clone());
    h.open("stage/rack", "render.mesh");
    let parts = h.value("stage/rack", "render.mesh", "/parts");
    let n = parts.as_array().unwrap().len();
    // + Add item: a copy of the last item at the end.
    let clicked = h.click("form:add:/parts");
    h.commit(clicked);
    let last = parts[n - 1].to_string();
    assert_same(
        &h,
        &start,
        &format!("append stage/rack render.mesh/parts {last}"),
    );
    // A copy of item 0 inserted before it.
    h.frame(vec![]);
    h.click("form:more:/parts/0");
    let clicked = h.pick("Insert a Copy Before");
    h.commit(clicked);
    let script = format!(
        "append stage/rack render.mesh/parts {last}\ninsert stage/rack render.mesh/parts 0 {}",
        parts[0]
    );
    assert_same(&h, &start, &script);
    // Item 0 down, then item 1 away.
    h.frame(vec![]);
    h.click("form:more:/parts/0");
    let clicked = h.pick("Move Down");
    h.commit(clicked);
    h.frame(vec![]);
    h.click("form:more:/parts/1");
    let clicked = h.pick("Remove");
    h.commit(clicked);
    assert_same(
        &h,
        &start,
        &format!("{script}\nreorder stage/rack render.mesh/parts 0 1\nremove stage/rack render.mesh/parts 1"),
    );
}

#[test]
fn long_arrays_page_instead_of_drawing_every_item() {
    let parts: Vec<Value> = (0..300)
        .map(|i| json!({"transform":{"position":[i as f32 * 0.01,0.0,0.0]},"color":[0.5,0.5,0.5]}))
        .collect();
    let start = acl(
        &lab(),
        &format!(
            "create cube id=big\nset big render.mesh/parts {}",
            Value::Array(parts)
        ),
    );
    let mut h = Harness::new(start);
    h.open("big", "render.mesh");
    assert!(h.editor.rects.contains_key("form:page:/parts"));
    assert!(h.editor.panels.says("inspector", "0–31 of 300"));
}

#[test]
fn mixed_values_show_a_dash_and_one_edit_sets_every_selected_object() {
    let start = acl(
        &lab(),
        "create light point id=lamp at=0,1,0\ncreate light point id=lamp2 at=2,1,0\nset lamp2 render.light/intensity 3",
    );
    let mut h = Harness::new(start.clone());
    h.editor.select(Some("lamp".into()));
    h.editor.extra.insert("lamp2".into());
    h.frame(vec![]);
    h.click("component:render.light");
    h.frame(vec![]);
    assert!(h.editor.mixed.fields.contains("/intensity"));
    assert!(!h.editor.mixed.fields.contains("/kind"));
    assert_eq!(h.editor.mixed.transform[0], [true, false, false]);
    // Cached per world / selection / component, not rebuilt per frame.
    let builds = h.editor.mixed.builds;
    for _ in 0..4 {
        h.frame(vec![]);
    }
    assert_eq!(h.editor.mixed.builds, builds);
    let released = h.drag("form:/intensity", 40.0, 6);
    h.commit(released);
    let value = h.value("lamp", "render.light", "/intensity");
    assert_eq!(h.value("lamp2", "render.light", "/intensity"), value);
    assert_same(
        &h,
        &start,
        &format!("set entities[id=lamp,id=lamp2] render.light/intensity {value}"),
    );
    // Same value everywhere now: no longer mixed.
    h.frame(vec![]);
    assert!(!h.editor.mixed.fields.contains("/intensity"));
}

#[test]
fn entity_picker_search_and_hierarchy_drop_set_a_reference() {
    let start = acl(
        &lab(),
        "create path id=route\ncreate path id=loop at=0,0,12\ncreate cube id=walker\nfollow walker route",
    );
    let mut h = Harness::new(start.clone());
    h.open("walker", "path.follow");
    // Click the field: the picker lists objects with path.spline; type to filter, pick.
    h.click("form:/path");
    h.frame(vec![Event::Text("loo".into())]);
    h.frame(vec![]);
    assert!(h.editor.rects.contains_key("form:pick:loop"));
    assert!(!h.editor.rects.contains_key("form:pick:route"));
    assert!(!h.editor.rects.contains_key("form:pick:walker"));
    let picked = h.click("form:pick:loop");
    h.commit(picked);
    assert_same(&h, &start, "set walker path.follow/path \"loop\"");
    // Drag the Hierarchy row of `route` onto the field.
    h.frame(vec![]);
    let row = h.rect("row:route");
    let grab = pos2(row.left() + 80.0, row.center().y);
    let drop = h.rect("form:/path").center();
    let mut actions = h.frame(vec![Event::PointerMoved(grab), press(grab, true)]);
    for step in 1..=8 {
        let p = grab + (drop - grab) * (step as f32 / 8.0);
        actions.extend(h.frame(vec![Event::PointerMoved(p)]));
    }
    actions.extend(h.frame(vec![press(drop, false)]));
    actions.extend(h.frame(vec![]));
    h.commit(actions);
    assert_same(
        &h,
        &start,
        "set walker path.follow/path \"loop\"\nset walker path.follow/path \"route\"",
    );
}

#[test]
fn component_header_reset_copy_paste_enable_and_main_camera_match_acl() {
    let start = acl(
        &lab(),
        "create light point id=lamp\ncreate light point id=lamp2 at=3,1,0\nset lamp render.light/intensity 9",
    );
    let mut h = Harness::new(start.clone());
    h.open("lamp", "render.light");
    // Copy lamp's values, paste them on lamp2.
    h.menu("Copy values");
    assert!(h.editor.component_clipboard.is_some());
    let copied = h.value("lamp", "render.light", "");
    h.open("lamp2", "render.light");
    let pasted = h.menu("Paste values");
    h.commit(pasted);
    assert_same(
        &h,
        &start,
        &format!("set lamp2 /components/render.light {copied}"),
    );
    // Enabled toggle: a live form edit.
    h.frame(vec![]);
    let toggled = h.click("component:enabled:render.light");
    h.commit(toggled);
    let script = format!(
        "set lamp2 /components/render.light {copied}\nset lamp2 render.light/enabled false"
    );
    assert_same(&h, &start, &script);
    // Reset lamp back to the default light.
    h.open("lamp", "render.light");
    let reset = h.click("component:reset");
    h.commit(reset);
    assert_same(&h, &start, &format!("{script}\nreset lamp render.light"));
    // Make Main Camera on a second camera.
    let cams = acl(&lab(), "create camera id=cam2");
    let mut h = Harness::new(cams.clone());
    h.open("cam2", "render.camera");
    let main = h.menu("Make Main Camera");
    h.commit(main);
    assert_same(&h, &cams, "camera main cam2");
}

#[test]
fn render_mesh_blocks_follow_cameras_checkbox_matches_acl() {
    let start = acl(&lab(), "create cube id=wall");
    let mut h = Harness::new(start.clone());
    h.open("wall", "render.mesh");
    let on = h.click("form:own:blocker");
    h.commit(on);
    assert_same(&h, &start, "camera wall blocker on");
    h.open("wall", "render.mesh");
    let off = h.click("form:own:blocker");
    h.commit(off);
    assert_same(
        &h,
        &start,
        "camera wall blocker on\ncamera wall blocker off",
    );
}

#[test]
fn play_on_field_binds_and_unbinds_a_clip_like_acl() {
    let start = acl(&lab(), "create cube id=door\ntween door clip open");
    let mut h = Harness::new(start.clone());
    h.editor.select(Some("door".into()));
    h.frame(vec![]);
    h.frame(vec![]);
    h.click("tween:play_on");
    h.frame(vec![Event::Text("door_open".into())]);
    assert!(h.key(Key::Delete).is_empty(), "the field has the key");
    assert_eq!(h.editor.selected.as_deref(), Some("door"));
    let bound = h.click("tween:bind");
    h.commit(bound);
    assert_same(&h, &start, "tween door clip open set play_on=door_open");
    h.frame(vec![]);
    let unbound = h.click("tween:unbind:door_open");
    h.commit(unbound);
    assert_same(
        &h,
        &start,
        "tween door clip open set play_on=door_open\nremove resources[id=runtime.bindings] events 0",
    );
}

#[test]
fn the_tween_timeline_scrubs_moves_keys_and_has_its_controls() {
    let start = acl(&lab(), "create cube id=door\ntween door clip open");
    let mut h = Harness::new(start.clone());
    h.editor.select(Some("door".into()));
    h.frame(vec![]);
    h.frame(vec![]);
    let mut script = String::new();
    let mut check = |h: &mut Harness, actions: Vec<Action>, line: &str| {
        h.commit(actions);
        script += &format!("{line}\n");
        assert_same(h, &start, &script);
        h.frame(vec![]);
        h.frame(vec![]);
    };
    // A click between the keys: the playhead moves there and the scene previews it.
    let strip = h.rect("tween:strip");
    let (first, last) = (h.rect("tween:key:0:0"), h.rect("tween:key:0:1"));
    let (first, last) = (first.center(), last.center());
    let x = |t: f32| first.x + (last.x - first.x) * t;
    let click = |h: &mut Harness, at: Pos2| {
        let mut actions = h.frame(vec![Event::PointerMoved(at), press(at, true)]);
        actions.extend(h.frame(vec![press(at, false)]));
        actions
    };
    assert!(click(&mut h, pos2(x(0.5), first.y)).is_empty());
    let length = h.editor.tween_clips("door").unwrap().clips["open"].length();
    let time = h.editor.tween_ui.time;
    assert!((time / length - 0.5).abs() < 0.01, "{time}");
    assert!(h.editor.tween_ui.preview && h.editor.tween_ui.key.is_none());
    // Record there, then drag the new key: one write on release, snapped to 0.01 s.
    let actions = h.click("tween:record_key");
    let line = format!("tween door key open 0 add {time}");
    check(&mut h, actions, &line);
    let actions = h.drag("tween:key:0:1", (last.x - first.x) * 0.25, 4);
    let to = (length * 0.75 * 100.0).round() / 100.0;
    check(
        &mut h,
        actions,
        &format!("tween door key open 0 move 1 {to}"),
    );
    // Select it and delete it.
    assert!(h.click("tween:remove_key").is_empty(), "none is selected");
    assert!(h.click("tween:key:0:1").is_empty());
    assert_eq!(h.editor.tween_ui.key, Some(1));
    h.frame(vec![]);
    let actions = h.click("tween:remove_key");
    check(&mut h, actions, "tween door key open 0 remove 1");
    // Options and tracks.
    let actions = h.click("tween:autoplay");
    check(&mut h, actions, "tween door clip open set autoplay=true");
    h.click("tween:mode");
    let actions = h.pick("ping_pong");
    check(&mut h, actions, "tween door clip open set mode=ping_pong");
    h.click("tween:add_track");
    let actions = h.pick("core.transform/scale");
    let line = "tween door track open add core.transform/scale";
    check(&mut h, actions, line);
    assert!(
        h.rect("tween:strip").height() > strip.height(),
        "a row more"
    );
    // Events to pick from, and none.
    h.click("tween:events");
    let menu = h.editor.panel_menu.take().unwrap();
    let items = (menu.items)(&h.editor);
    assert!(items.len() == 1 && items[0].disabled);
    assert!(h.click("tween:stop").is_empty());
    assert!(!h.editor.tween_ui.preview);
    // Nothing happens: nothing is drawn.
    h.frame(vec![Event::PointerMoved(pos2(5.0, 5.0))]);
    h.frame(vec![]);
    h.editor.panels.mark_drawn();
    for _ in 0..30 {
        assert!(h.frame(vec![]).is_empty());
    }
    assert!(!h.editor.panels.stale("tween"));
    // A draft in the form waits for its edit: the keys stay where they are.
    h.editor.prefs.live_inspector = false;
    h.editor.draft.as_mut().unwrap().label_dirty = true;
    h.frame(vec![]);
    let key = h.rect("tween:key:0:1").center();
    let actions = h.drag("tween:key:0:1", -40.0, 3);
    assert!(actions.is_empty());
    h.frame(vec![]);
    assert_eq!(h.rect("tween:key:0:1").center(), key);
    h.editor.draft.as_mut().unwrap().label_dirty = false;
    h.frame(vec![]);
    let actions = h.click("tween:remove_clip");
    check(&mut h, actions, "tween door clip open remove");
    assert!(!h.editor.rects.contains_key("tween:strip"));
}

#[test]
fn options_dialogs_create_what_their_acl_line_creates() {
    // Make Interactable: menu opens the dialog, fields typed, Create clicked.
    let start = acl(&lab(), "create cube id=npc");
    let mut h = Harness::new(start.clone());
    h.editor.select(Some("npc".into()));
    h.frame(vec![]);
    let mut actions = vec![];
    h.editor.invoke("object.interactable", &mut actions);
    assert!(actions.is_empty(), "the menu opens the dialog first");
    h.frame(vec![]);
    // The window lays itself out in an invisible first pass.
    h.frame(vec![]);
    h.click("options:Event");
    h.frame(vec![Event::Key {
        key: Key::A,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::COMMAND,
    }]);
    h.frame(vec![Event::Text("talk".into())]);
    h.click("options:Prompt");
    h.frame(vec![Event::Text("和阿明說話".into())]);
    let line = h.editor.options.as_ref().unwrap().acl(&h.editor);
    assert_eq!(line, "interact npc event=talk prompt=和阿明說話");
    let created = h.click("options:create");
    h.commit(created);
    assert!(h.editor.options.is_none());
    assert_same(&h, &start, &line);
    // The other dialogs, options set on the dialog, Create = dialog.run.
    let base = acl(
        &lab(),
        "create cube id=a\ncreate cube id=b\ncreate path id=route\ncreate camera id=cam2\naudio clip engine engine",
    );
    type Case<'a> = (&'a str, Vec<&'a str>, Vec<(&'a str, &'a str)>);
    let cases: Vec<Case> = vec![
        (
            "object.tween_clip",
            vec!["a"],
            vec![
                ("Clip name", "spin"),
                ("Duration (s)", "2"),
                ("Mode", "once"),
                ("On finish event", "spun"),
                ("Play on event", "go"),
            ],
        ),
        (
            "object.audio_source",
            vec!["a", "b"],
            vec![("Clip", "engine"), ("Volume", "0.5"), ("Loop", "on")],
        ),
        (
            "object.nav_agent",
            vec!["a"],
            vec![("Speed (m/s)", "2.5"), ("Radius (m)", "0.4")],
        ),
        (
            "object.rigid_body",
            vec!["a", "b"],
            vec![
                ("Kind", "kinematic"),
                ("Mass (kg)", "2.5"),
                ("Collider (fit to mesh when missing)", "sphere"),
            ],
        ),
        (
            "object.follow_path",
            vec!["a", "route"],
            vec![("Speed (m/s)", "3"), ("At the end", "ping_pong")],
        ),
        (
            "object.camera_follow",
            vec!["cam2", "a"],
            vec![("Distance (m)", "7"), ("Pitch (°)", "30")],
        ),
    ];
    for (command, selection, fields) in cases {
        let mut e = Editor::new(base.clone(), 1, None);
        e.set_component_hints(&crate::installed_registry().authoring);
        e.select(Some(selection[0].into()));
        for id in &selection[1..] {
            e.extra.insert((*id).into());
        }
        let mut dialog = super::options::OptionsDialog::for_command(&e, command).unwrap();
        for (label, value) in fields {
            dialog.set(label, value);
        }
        let line = dialog.acl(&e);
        let Some(Action::Write {
            request: Request::Apply { edits, .. },
            ..
        }) = dialog.run(&mut e).unwrap()
        else {
            panic!("{command}: no write ({})", e.status);
        };
        let mut store =
            Store::memory_with(crate::installed_registry().authoring, base.clone()).unwrap();
        store
            .execute(Request::Apply {
                expected_rev: None,
                edits,
            })
            .unwrap();
        assert_eq!(
            store.current().unwrap().1,
            acl(&base, &line),
            "{command}: `{line}`"
        );
    }
}

/// Inspector cost on a 4096-object world: an open entity picker filters once per keystroke
/// and the form is built from the cached spec (prints timings; debug build under
/// `cargo test`, the bound is the 16 ms frame budget times a debug factor).
#[test]
fn inspector_on_a_4096_object_world_stays_within_budget() {
    let mut world = lab();
    world.capabilities.insert("path".into(), 1);
    // 6 lab objects + 4087 + route, walker = 4096 (the entity budget).
    for i in 0..4087 {
        world.entities.push(
            serde_json::from_value(json!({"id":format!("obj/{i}"),"components":{
                "core.transform":{"position":[i as f32 % 64.0,0.0,(i / 64) as f32]},
                "render.mesh":{"parts":[{"color":[0.5,0.5,0.5]}]}}}))
            .unwrap(),
        );
    }
    let start = acl(
        &world,
        "create path id=route\ncreate cube id=walker\nfollow walker route",
    );
    let mut h = Harness::new(start);
    h.open("walker", "path.follow");
    let builds = h.editor.specs.builds;
    let time = |h: &mut Harness, events: Vec<Event>| {
        let t = std::time::Instant::now();
        h.frame(events);
        t.elapsed().as_secs_f64() * 1000.0
    };
    let idle: Vec<f64> = (0..10).map(|_| time(&mut h, vec![])).collect();
    h.click("form:/path");
    let open = time(&mut h, vec![]);
    let typed = time(&mut h, vec![Event::Text("obj/40".into())]);
    let filtered: Vec<f64> = (0..10).map(|_| time(&mut h, vec![])).collect();
    let max = |v: &[f64]| v.iter().cloned().fold(0.0, f64::max);
    println!(
        "4096 world inspector frame ms: idle max {:.2}, picker open {open:.2}, typed {typed:.2}, filtered max {:.2}",
        max(&idle),
        max(&filtered)
    );
    assert_eq!(
        h.editor.specs.builds, builds,
        "specs are cached, not rebuilt per frame"
    );
    assert!(max(&filtered) < 16.0 * 6.0 && typed < 16.0 * 6.0);
}

#[test]
fn closed_cards_toggle_enabled_and_the_transform_card_reverts_like_acl() {
    // Workstream E: a closed card's enable checkbox and the Transform card's Revert.
    let start = acl(
        &lab(),
        "create light point id=lamp\ncreate cube id=box at=1,2,3 rot=0,45,0",
    );
    let mut h = Harness::new(start.clone());
    h.editor.select(Some("lamp".into()));
    h.frame(vec![]);
    assert_eq!(h.editor.draft.as_ref().unwrap().component, "");
    // Revert / "…" on a closed card act on the component by name.
    assert!(h.editor.rects.contains_key("component:menu@render.light"));
    assert!(h.editor.rects.contains_key("component:reset@render.light"));
    // Closed render.light card: one click = one revision.
    let toggled = h.click("component:enabled:render.light");
    h.frame(vec![]);
    let toggled = if toggled.is_empty() {
        h.frame(vec![])
    } else {
        toggled
    };
    h.commit(toggled);
    assert_same(&h, &start, "set lamp render.light/enabled false");
    // Transform card: Revert = reset SEL core.transform.
    h.editor.select(Some("box".into()));
    h.frame(vec![]);
    let reverted = h.click("component:reset@core.transform");
    h.commit(reverted);
    assert_same(
        &h,
        &start,
        "set lamp render.light/enabled false\nreset box core.transform",
    );
    let t = h.value("box", "core.transform", "/position");
    assert_eq!(t, json!([0.0, 0.0, 0.0]));
}

#[test]
fn add_component_lives_in_the_components_header_and_writes_like_acl() {
    let start = acl(&lab(), "create cube id=box");
    let mut h = Harness::new(start.clone());
    h.editor.select(Some("box".into()));
    h.frame(vec![]);
    let add = h.rect("component:add");
    // On the Components header row, right of the title, above the Transform card.
    assert!(add.top() < h.rect("component:core.transform").top());
    h.click("component:add");
    let added = h.pick("Patrol…");
    h.frame(vec![]);
    assert!(added.is_empty(), "the template opens its options dialog");
    assert!(h.editor.options.is_some());
}

#[test]
fn fields_still_at_their_default_fold_under_an_advanced_row() {
    // The registry default light with one field changed: the rest folds away.
    let start = acl(
        &lab(),
        "create empty id=spot\nadd spot render.light\nset spot render.light/intensity 4",
    );
    let mut h = Harness::new(start.clone());
    h.open("spot", "render.light");
    let spec = h
        .editor
        .specs
        .get(&h.editor.registry, &h.editor.world, "render.light");
    let default = spec
        .value_default
        .clone()
        .expect("render.light has a default");
    let draft = h.editor.draft.as_ref().unwrap();
    let base = draft.form_base.as_object().unwrap().clone();
    let hidden: Vec<&String> = base
        .keys()
        .filter(|k| k.as_str() != "enabled" && default.get(k.as_str()) == base.get(k.as_str()))
        .collect();
    assert!(
        hidden.len() >= 2 && base.len() - hidden.len() >= 2,
        "{hidden:?} of {base:?}"
    );
    {
        let row = h.rect("form:advanced");
        // The hidden fields are not drawn until the row is opened.
        let first = format!("form:line:/{}", hidden[0]);
        h.editor.rects.clear();
        h.frame(vec![]);
        assert!(h.editor.rects.contains_key("form:advanced"));
        assert!(
            !h.editor.rects.contains_key(&first),
            "{first} drawn while the Advanced row is closed"
        );
        h.click("form:advanced");
        h.frame(vec![]);
        h.frame(vec![]);
        assert!(h.rect(&first).top() > row.top());
    }
    // A filter shows every field again (no row).
    h.editor.field_filter = "a".into();
    h.editor.rects.clear();
    h.frame(vec![]);
    assert!(!h.editor.rects.contains_key("form:advanced"));
    h.editor.field_filter.clear();
    // Editing never writes by itself.
    assert!(h.frame(vec![]).is_empty());
}

/// A door with the clips `close` and `open`, the timeline of it shown.
fn two_clips() -> (World, Harness) {
    let script = "create cube id=door\ntween door clip open\ntween door clip close\n\
                  create cube id=gate\ntween gate clip open";
    let start = acl(&lab(), script);
    let mut h = Harness::new(start.clone());
    h.editor.select(Some("door".into()));
    h.frame(vec![]);
    h.frame(vec![]);
    (start, h)
}

#[test]
fn a_tween_button_is_only_for_the_clip_it_was_pressed_on() {
    let (start, mut h) = two_clips();
    let remove = h.rect("tween:remove_clip").center();
    // The clip goes while the button is held: the other one stays.
    h.frame(vec![Event::PointerMoved(remove), press(remove, true)]);
    let gone = acl(&start, "tween door clip close remove");
    h.editor.update(2, gone, true);
    let mut actions = h.frame(vec![press(remove, false)]);
    actions.extend(h.frame(vec![]));
    assert!(actions.is_empty(), "{} writes", actions.len());
    // In the frame of the press too.
    let (start, mut h) = two_clips();
    h.editor
        .update(2, acl(&start, "tween door clip close remove"), true);
    let actions = h.frame(vec![
        Event::PointerMoved(remove),
        press(remove, true),
        press(remove, false),
    ]);
    assert!(actions.is_empty(), "{} writes", actions.len());
    // A tab clicked right after it does not turn it to the other clip.
    let (start, mut h) = two_clips();
    let tab = h.rect("tween:clip:open").center();
    let actions = h.frame(vec![
        Event::PointerMoved(remove),
        press(remove, true),
        press(remove, false),
        Event::PointerMoved(tab),
        press(tab, true),
        press(tab, false),
    ]);
    h.commit(actions);
    assert_same(&h, &start, "tween door clip close remove");
}

#[test]
fn a_revision_of_the_clip_ends_a_key_drag_and_any_other_does_not() {
    for (other, writes) in [
        ("tween door key close 0 add 0.01", 0),
        ("create cube id=elsewhere", 1),
    ] {
        let (start, mut h) = two_clips();
        let from = h.rect("tween:key:0:1").center();
        h.frame(vec![Event::PointerMoved(from), press(from, true)]);
        h.frame(vec![Event::PointerMoved(from - vec2(40.0, 0.0))]);
        h.editor.update(2, acl(&start, other), true);
        let to = from - vec2(60.0, 0.0);
        let mut actions = h.frame(vec![Event::PointerMoved(to)]);
        actions.extend(h.frame(vec![press(to, false)]));
        assert_eq!(actions.len(), writes, "{other}");
    }
}

#[test]
fn a_tween_menu_is_for_the_object_and_the_clip_it_was_opened_on() {
    for (open, entry) in [
        ("tween:mode", "loop"),
        ("tween:add_track", "core.transform/scale"),
    ] {
        for clip in [false, true] {
            let (_, mut h) = two_clips();
            h.click(open);
            let mut bars = Driver::sized(&h.editor, [1400, 1300], 1.0);
            assert!(bars.open_panel_menu(&mut h.editor));
            if clip {
                h.click("tween:clip:open");
            } else {
                h.editor.select(Some("gate".into()));
            }
            h.frame(vec![]);
            let mut actions = bars.pick_open(&mut h.editor, entry);
            actions.extend(h.frame(vec![]));
            assert!(actions.is_empty(), "{open}, clip {clip}");
        }
    }
}

#[test]
fn a_key_is_recorded_into_the_clip_its_button_was_clicked_for() {
    let (start, mut h) = two_clips();
    h.editor.tween_ui.time = 0.3;
    h.frame(vec![]);
    let record = h.rect("tween:record_key").center();
    let tab = h.rect("tween:clip:open").center();
    let mut actions = h.frame(vec![
        Event::PointerMoved(record),
        press(record, true),
        press(record, false),
        Event::PointerMoved(tab),
        press(tab, true),
        press(tab, false),
    ]);
    actions.extend(h.frame(vec![]));
    assert_eq!(h.editor.tween_ui.clip.as_deref(), Some("open"));
    h.commit(actions);
    assert_same(&h, &start, "tween door key close 0 add 0.3");
}

#[test]
fn a_key_pressed_before_a_revision_of_its_clip_is_not_dragged() {
    let (start, mut h) = two_clips();
    let from = h.rect("tween:key:0:1").center();
    h.frame(vec![Event::PointerMoved(from), press(from, true)]);
    let world = acl(&start, "tween door key close 0 add 0.01");
    h.editor.update(2, world, true);
    h.frame(vec![]);
    h.frame(vec![Event::PointerMoved(from - vec2(40.0, 0.0))]);
    let to = from - vec2(60.0, 0.0);
    let mut actions = h.frame(vec![Event::PointerMoved(to)]);
    actions.extend(h.frame(vec![press(to, false)]));
    assert!(actions.is_empty(), "{} writes", actions.len());
}

#[test]
fn a_tab_clicked_while_the_one_before_is_still_drawn_counts() {
    let script = "create cube id=door\ntween door clip open\ntween door clip close\n\
                  tween door clip shut";
    let mut h = Harness::new(acl(&lab(), script));
    h.editor.select(Some("door".into()));
    h.frame(vec![]);
    h.frame(vec![]);
    let tabs = ["open", "shut"].map(|clip| h.rect(&format!("tween:clip:{clip}")).center());
    for at in tabs {
        h.frame(vec![
            Event::PointerMoved(at),
            press(at, true),
            press(at, false),
        ]);
    }
    h.frame(vec![]);
    h.frame(vec![]);
    assert_eq!(h.editor.tween_ui.clip.as_deref(), Some("shut"));
    // One the revision of the frame took is not gone to: the other one stays.
    let world = acl(&lab(), script);
    let mut h = Harness::new(world.clone());
    h.editor.select(Some("door".into()));
    h.frame(vec![]);
    h.frame(vec![]);
    let [open, shut] = tabs;
    let click = |at| vec![Event::PointerMoved(at), press(at, true), press(at, false)];
    h.frame(click(open));
    h.frame(vec![]);
    let gone = acl(&world, "tween door clip shut remove");
    h.editor.update(2, gone, true);
    h.frame(click(shut));
    h.frame(vec![]);
    h.frame(vec![]);
    assert_eq!(h.editor.tween_ui.clip.as_deref(), Some("open"));
}

#[test]
fn the_events_beside_a_clip_are_its_own_right_after_it_is_shown() {
    let (start, _) = two_clips();
    let script = "event declare door_a\nevent declare door_b\n\
                  tween door clip close set play_on=door_a\ntween door clip open set play_on=door_b";
    let start = acl(&start, script);
    let mut h = Harness::new(start.clone());
    h.editor.select(Some("door".into()));
    h.frame(vec![]);
    h.frame(vec![]);
    // With a click on another control before it in the frame, and without one.
    for stop in [false, true] {
        for (clip, event, other) in [("open", "door_b", "door_a"), ("close", "door_a", "door_b")] {
            h.editor.tween_ui.preview = true;
            h.frame(vec![]);
            h.frame(vec![]);
            let [stop_at, tab] =
                ["tween:stop", &format!("tween:clip:{clip}")].map(|key| h.rect(key).center());
            let click = |at| [Event::PointerMoved(at), press(at, true), press(at, false)];
            let mut events = vec![];
            if stop {
                events.extend(click(stop_at));
            }
            events.extend(click(tab));
            h.frame(events);
            h.frame(vec![]);
            h.frame(vec![]);
            assert_eq!(h.editor.tween_ui.clip.as_deref(), Some(clip));
            assert!(h.editor.panels.says("tween", event), "{stop} {clip}");
            assert!(!h.editor.panels.says("tween", other), "{stop} {clip}");
        }
    }
}

/// `box` at 1, 2, 3, selected.
fn a_box(more: &str) -> (World, Harness) {
    let start = acl(&lab(), &format!("create cube id=box at=1,2,3\n{more}"));
    let mut h = Harness::new(start.clone());
    h.editor.select(Some("box".into()));
    h.frame(vec![]);
    h.frame(vec![]);
    (start, h)
}

#[test]
fn numbers_typed_one_after_another_are_one_revision_and_escape_brings_them_back() {
    let (start, mut h) = a_box("");
    // X, Tab, Y, Enter.
    assert!(h.click("form:/transform/position/0").is_empty());
    assert!(h.frame(vec![Event::Text("4".into())]).is_empty());
    let mut actions = h.key(Key::Tab);
    actions.extend(h.frame(vec![Event::Text("5".into())]));
    assert!(actions.is_empty(), "written while something is typed");
    let actions = h.key(Key::Enter);
    h.commit(actions);
    assert_same(&h, &start, "set box core.transform/position [4.0,5.0,3.0]");
    // Escape: what was typed is gone, nothing is written.
    h.frame(vec![]);
    let now = h.world();
    h.click("form:/transform/position/2");
    h.frame(vec![Event::Text("9".into())]);
    let mut actions = h.key(Key::Escape);
    actions.extend(h.frame(vec![]));
    assert!(actions.is_empty() && !h.editor.dirty());
    assert_eq!(h.world(), now);
    // An angle, by the degrees it is shown in.
    h.click("form:/transform/rotation/1");
    h.frame(vec![Event::Text("90".into())]);
    let actions = h.key(Key::Enter);
    h.commit(actions);
    assert_same(
        &h,
        &start,
        "set box core.transform/position [4.0,5.0,3.0]\nrotate box 0,90,0",
    );
}

#[test]
fn a_click_elsewhere_writes_what_was_typed_and_still_counts() {
    let (start, mut h) = a_box("");
    let place = h.rect("component:render.mesh");
    h.click("form:/transform/position/0");
    h.frame(vec![Event::Text("4".into())]);
    // What is written by itself brings no buttons, which would push the list down.
    assert!(!h.editor.panels.says("inspector", "Preview"));
    h.frame(vec![]);
    assert_eq!(h.rect("component:render.mesh"), place, "the list moved");
    // On the card of a component: it opens.
    let actions = h.click("component:render.mesh");
    h.commit(actions);
    assert_same(&h, &start, "set box core.transform/position [4.0,2.0,3.0]");
    let draft = h.editor.draft.as_ref().unwrap();
    assert_eq!(draft.component, "render.mesh");
    // On Apply, without Live.
    h.editor.prefs.live_inspector = false;
    h.frame(vec![]);
    h.click("form:/transform/position/0");
    h.frame(vec![Event::Text("6".into())]);
    h.frame(vec![]);
    let actions = h.click("inspector:apply");
    h.commit(actions);
    assert_same(&h, &start, "set box core.transform/position [6.0,2.0,3.0]");
}

#[test]
fn what_is_typed_is_not_replaced_from_outside() {
    let (start, mut h) = a_box("");
    assert!(h.editor.remote_draft_guard().is_ok());
    h.click("form:/transform/position/0");
    h.frame(vec![Event::Text("4".into())]);
    assert!(h.editor.remote_draft_guard().is_err());
    assert!(h.editor.remote_open("entity:stage/crate").is_err());
    // Another revision: what is typed stays, and is of the new one.
    let other = acl(&start, "set box core.transform/position [1.0,7.0,3.0]");
    h.editor.update(2, other.clone(), false);
    h.store = Store::memory_with(crate::installed_registry().authoring, other.clone()).unwrap();
    h.frame(vec![]);
    let actions = h.key(Key::Enter);
    h.commit(actions);
    assert_same(&h, &other, "set box core.transform/position [4.0,7.0,3.0]");
}

#[test]
fn the_name_the_parent_and_the_scenes_write_like_acl() {
    let (start, mut h) = a_box("");
    h.click("form:/object/name");
    h.frame(vec![Event::Text("木箱".into())]);
    let actions = h.key(Key::Enter);
    h.commit(actions);
    let mut script = "rename box 木箱".to_owned();
    assert_same(&h, &start, &script);
    // Kept in its place in the world, and among the ones of the new parent.
    for (keep, line) in [(true, "world"), (false, "local")] {
        h.frame(vec![]);
        let draft = h.editor.draft.as_ref().unwrap();
        if draft.keep_world != keep {
            assert!(h.click("form:/parent/keep_world").is_empty());
        }
        let parent = if keep { "stage/rack" } else { "stage/crate" };
        h.click("form:/parent/parent");
        h.frame(vec![Event::Text(parent.into())]);
        h.frame(vec![]);
        let actions = h.click(&format!("form:pick:{parent}"));
        h.commit(actions);
        script += &format!("\nreparent box {parent} keep={line}");
        assert_same(&h, &start, &script);
    }
    h.frame(vec![]);
    let actions = h.click("form:/scenes/staging");
    h.commit(actions);
    script += "\nscene member staging box on";
    assert_same(&h, &start, &script);
    h.frame(vec![]);
    let actions = h.click("form:/scenes/staging");
    h.commit(actions);
    script += "\nscene member staging box off";
    assert_same(&h, &start, &script);
}

#[test]
fn the_rows_around_the_forms_do_what_they_say() {
    let (start, mut h) = a_box("create path id=route\ncreate empty id=plain");
    // A section folds, and unfolds.
    assert!(h.editor.rects.contains_key("form:/parent/parent"));
    h.click("form:own:relations");
    h.frame(vec![]);
    assert!(!h.editor.rects.contains_key("form:/parent/parent"));
    // It stays folded for another object.
    h.editor.select(Some("route".into()));
    h.frame(vec![]);
    h.frame(vec![]);
    assert!(!h.editor.rects.contains_key("form:/parent/parent"));
    // A point of the path is selected, and one is added after it.
    h.click("form:own:point:0");
    assert_eq!(h.editor.scene_input.path_point, Some(0));
    let actions = h.click("inspector:path_add");
    h.commit(actions);
    let points = |h: &Harness| h.value("route", "path.spline", "/points");
    let before = start.entity("route").unwrap().components["path.spline"]["points"].clone();
    let count = before.as_array().unwrap().len();
    assert_eq!(points(&h).as_array().unwrap().len(), count + 1);
    // Delete asks first.
    h.frame(vec![]);
    assert!(h.click("inspector:delete").is_empty());
    let actions = h.pick("Delete object");
    h.commit(actions);
    assert!(h.world().entity("route").is_none());
    // One without a transform is given one; a second copy of it.
    let bare = acl(&start, "remove plain core.transform");
    let mut h = Harness::new(bare.clone());
    h.editor.select(Some("plain".into()));
    h.frame(vec![]);
    h.frame(vec![]);
    let row = h.rect("form:own:add_pose");
    let at = pos2(row.left() + 20.0, row.center().y);
    let mut actions = h.frame(vec![Event::PointerMoved(at), press(at, true)]);
    actions.extend(h.frame(vec![press(at, false)]));
    h.commit(actions);
    assert_eq!(
        h.value("plain", "core.transform", "/scale"),
        json!([1.0, 1.0, 1.0])
    );
    h.frame(vec![]);
    let count = h.world().entities.len();
    let actions = h.click("inspector:duplicate");
    h.commit(actions);
    assert_eq!(h.world().entities.len(), count + 1);
}

#[test]
fn a_component_by_its_id_is_staged_as_json() {
    let (start, mut h) = a_box("");
    h.click("form:own:load");
    h.frame(vec![]);
    h.click("form:/load/component");
    h.frame(vec![Event::Text("render.light".into())]);
    assert!(h.key(Key::Enter).is_empty());
    h.frame(vec![]);
    let draft = h.editor.draft.as_mut().unwrap();
    assert!(draft.component == "render.light" && draft.json_mode);
    // Typed over all of the text there is.
    h.editor.prefs.live_inspector = false;
    h.click("inspector:json");
    h.frame(vec![Event::Key {
        key: Key::A,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::COMMAND,
    }]);
    let json = r#"{"kind":"point","color":[1,1,1],"intensity":2,"range":5}"#;
    h.frame(vec![Event::Paste(json.into())]);
    h.frame(vec![]);
    assert_eq!(h.editor.draft.as_ref().unwrap().json, json);
    let actions = h.click("inspector:apply");
    h.commit(actions);
    assert_same(
        &h,
        &start,
        &format!("set box /components/render.light {json}"),
    );
}

#[test]
fn the_menu_of_a_component_is_for_the_one_it_was_opened_on() {
    let (_, mut h) = a_box("create cube id=other");
    h.click("component:menu@render.mesh");
    let mut bars = Driver::sized(&h.editor, [1400, 1300], 1.0);
    assert!(bars.open_panel_menu(&mut h.editor));
    let mut actions = bars.pick_open(&mut h.editor, "Copy values");
    actions.extend(h.frame(vec![]));
    assert!(actions.is_empty());
    let copied = h.editor.component_clipboard.as_ref().unwrap();
    assert_eq!(copied.0, "render.mesh");
    // Of a prefab's field there is one only where it is overridden.
    let at = h.rect("form:/transform/position/0").center();
    for pressed in [true, false] {
        h.frame(vec![
            Event::PointerMoved(at),
            Event::PointerButton {
                pos: at,
                button: PointerButton::Secondary,
                pressed,
                modifiers: Modifiers::NONE,
            },
        ]);
    }
    assert!(h.editor.panel_menu.is_none());
}

#[test]
fn the_wheel_over_the_timeline_scrolls_the_list_under_it() {
    let start = acl(&lab(), "create cube id=door\ntween door clip open");
    let mut h = Harness::new(start);
    h.editor.select(Some("door".into()));
    // Everything the object has, open, is more than fits.
    h.editor.open_component_after = Some("render.mesh".into());
    h.editor.select(Some("door".into()));
    for _ in 0..3 {
        h.frame(vec![]);
    }
    h.screen = vec2(1400.0, 700.0);
    for _ in 0..3 {
        h.frame(vec![]);
    }
    let strip = h.rect("tween:strip");
    let name = h.rect("form:/object/name").top();
    h.frame(vec![Event::PointerMoved(strip.center())]);
    h.frame(vec![Event::MouseWheel {
        unit: ui_shell::MouseWheelUnit::Point,
        delta: vec2(0.0, -30.0),
        modifiers: Modifiers::NONE,
    }]);
    h.frame(vec![]);
    let moved = strip.top() - h.rect("tween:strip").top();
    assert!((moved - 30.0).abs() < 2.0, "{moved}");
    let row = h.editor.rects.get("form:/object/name");
    assert!(row.is_none_or(|row| row.top() < name));
}

#[test]
fn an_idle_inspector_is_not_drawn_again() {
    let start = acl(
        &lab(),
        "create cube id=door\ntween door clip open\ncreate light point id=lamp",
    );
    let mut h = Harness::new(start);
    for (id, component) in [
        ("door", "render.mesh"),
        ("lamp", "render.light"),
        ("stage/camera", "render.camera"),
    ] {
        h.open(id, component);
        h.frame(vec![Event::PointerMoved(pos2(5.0, 5.0))]);
        for _ in 0..3 {
            h.frame(vec![]);
        }
        h.editor.panels.mark_drawn();
        for _ in 0..20 {
            assert!(h.frame(vec![]).is_empty());
        }
        assert!(!h.editor.panels.stale("inspector"), "{id}");
    }
}

#[test]
fn escape_drops_an_edit_that_waits_for_an_earlier_one() {
    let start = acl(&lab(), "create light point id=lamp");
    let mut h = Harness::new(start.clone());
    h.open("lamp", "render.light");
    h.editor.saving = 1;
    assert!(h.drag("form:/intensity", 40.0, 4).is_empty());
    assert!(h.editor.dirty());
    h.key(Key::Escape);
    assert!(!h.editor.dirty());
    h.editor.saving = 0;
    assert!(h.frame(vec![]).is_empty());
}

#[test]
fn a_flag_two_objects_differ_in_is_turned_on_and_play_only_reads() {
    let script =
        "create light point id=a\ncreate light point id=b\nset a render.light/enabled true\n\
                  set b render.light/enabled false";
    let start = acl(&lab(), script);
    let mut h = Harness::new(start.clone());
    h.open("a", "render.light");
    // It is in the header, not among the fields.
    assert!(!h.editor.rects.contains_key("form:/component/enabled"));
    h.editor.extra.insert("b".into());
    h.frame(vec![]);
    h.frame(vec![]);
    h.editor.previewing = true;
    h.frame(vec![]);
    assert!(h.click("component:enabled:render.light").is_empty());
    assert!(!h.editor.dirty());
    h.editor.previewing = false;
    h.frame(vec![]);
    let actions = h.click("component:enabled:render.light");
    h.commit(actions);
    assert_same(&h, &start, "set b render.light/enabled true");
}

#[test]
fn the_list_follows_the_scene_the_filter_and_the_selection() {
    let (_, mut h) = a_box("create cube id=other at=0,0,0");
    // Moved in the Scene.
    let draft = h.editor.draft.as_mut().unwrap();
    draft.transform.as_mut().unwrap().position[0] = 42.0;
    h.editor.saving = 1;
    h.frame(vec![]);
    assert!(h.editor.panels.says("inspector", "X 42"));
    h.key(Key::Escape);
    h.editor.saving = 0;
    h.frame(vec![]);
    // The filter is for the component, by the names of its own fields.
    h.open("box", "render.mesh");
    h.editor.field_filter = "component".into();
    h.frame(vec![]);
    assert!(h.editor.rects.contains_key("form:/transform/position/0"));
    assert!(!h.editor.rects.contains_key("form:line:/parts"));
    h.editor.field_filter = "parts".into();
    h.frame(vec![]);
    assert!(h.editor.rects.contains_key("form:line:/parts"));
    h.editor.field_filter.clear();
    h.frame(vec![]);
    // What was folded stays so for the next object, also after none was selected.
    h.click("form:own:relations");
    h.frame(vec![]);
    assert!(!h.editor.rects.contains_key("form:/parent/parent"));
    h.editor.select(None);
    h.frame(vec![]);
    h.editor.select(Some("other".into()));
    h.frame(vec![]);
    h.frame(vec![]);
    assert!(!h.editor.rects.contains_key("form:/parent/parent"));
    // Another object is shown from its top.
    h.screen = vec2(1400.0, 320.0);
    h.frame(vec![]);
    h.frame(vec![]);
    let name = h.rect("form:/object/name");
    h.frame(vec![Event::PointerMoved(name.center())]);
    h.frame(vec![Event::MouseWheel {
        unit: ui_shell::MouseWheelUnit::Point,
        delta: vec2(0.0, -60.0),
        modifiers: Modifiers::NONE,
    }]);
    for _ in 0..10 {
        h.frame(vec![]);
    }
    assert!(
        !h.editor.rects.contains_key("form:/object/name"),
        "scrolled"
    );
    h.editor.select(Some("box".into()));
    h.frame(vec![]);
    h.frame(vec![]);
    assert_eq!(h.rect("form:/object/name").top(), name.top());
}

/// Writes `inspector-*.png` to `AXIOM_PANEL_PNG`.
#[test]
fn the_inspector_is_drawn() {
    let script = "create cube id=door at=1,2,3\ntween door clip open\ntag door +wood +heavy\n\
                  create light point id=lamp\ncreate light point id=lamp2 at=2,0,0";
    let mut h = Harness::new(acl(&lab(), script));
    for (id, component, json) in [
        ("door", "render.mesh", false),
        ("door", "render.mesh", true),
        ("stage/camera", "render.camera", false),
        ("lamp", "render.light", false),
    ] {
        h.open(id, component);
        h.editor.draft.as_mut().unwrap().json_mode = json;
        h.editor.tag_ui.expanded = id == "door";
        if id == "lamp" {
            h.editor.extra.insert("lamp2".into());
        }
        h.frame(vec![]);
        let name = format!(
            "inspector-{}{}",
            id.replace('/', "-"),
            ["", "-json"][usize::from(json)]
        );
        super::panel::testing::picture(&mut h.editor, &h.runtime, &name, [1408, 1280]);
    }
}
