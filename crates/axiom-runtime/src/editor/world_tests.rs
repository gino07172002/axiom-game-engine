//! Inspector tag chips and Window ▸ World driven by real egui input (pointer, keys, text).
use super::{Action, Editor};
use crate::world::WorldRuntime;
use axiom_core::{ops, Edit, Request, Store, World};
use egui::{vec2, Event, Key, Modifiers, PointerButton, Pos2, Rect};

fn lab() -> World {
    serde_json::from_str(include_str!("../../../../content/editor-lab/world.json")).unwrap()
}

struct Harness {
    ctx: egui::Context,
    editor: Editor,
    runtime: WorldRuntime,
    store: Store,
}

impl Harness {
    fn new(world: World) -> Self {
        let registry = crate::installed_registry();
        let runtime = WorldRuntime::new(world.clone(), 1, crate::installed_registry()).unwrap();
        let mut editor = Editor::new(world.clone(), 1, None);
        editor.set_component_hints(&registry.authoring);
        Self {
            ctx: egui::Context::default(),
            editor,
            runtime,
            store: Store::memory_with(registry.authoring, world).unwrap(),
        }
    }
    fn frame(&mut self, events: Vec<Event>) -> Vec<Action> {
        let mut actions = vec![];
        let (editor, runtime) = (&mut self.editor, &self.runtime);
        let _ = self.ctx.run(
            egui::RawInput {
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
    fn click(&mut self, key: &str) -> Vec<Action> {
        let at = self.rect(key).center();
        let press = |pressed| Event::PointerButton {
            pos: at,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        let mut actions = self.frame(vec![Event::PointerMoved(at), press(true)]);
        actions.extend(self.frame(vec![press(false)]));
        actions
    }
    /// Picks `label` in the menu a panel opened.
    fn pick(&mut self, label: &str) -> Vec<Action> {
        let mut bars = super::bars::drive::Driver::sized(&self.editor, [1280, 760], 1.0);
        assert!(bars.open_panel_menu(&mut self.editor), "no menu");
        let mut actions = bars.pick_open(&mut self.editor, label);
        actions.extend(self.frame(vec![]));
        actions
    }
    /// Commits the single write in `actions` and shows the new revision, like the host.
    fn commit(&mut self, actions: Vec<Action>) -> Vec<Edit> {
        let [Action::Write {
            request: Request::Apply { edits, .. },
            ..
        }] = actions.as_slice()
        else {
            panic!("expected exactly one write, got {}", actions.len());
        };
        let edits = edits.clone();
        self.store
            .execute(Request::Apply {
                expected_rev: None,
                edits: edits.clone(),
            })
            .unwrap();
        let (rev, world) = self.store.current().unwrap();
        self.editor.update(rev, world, true);
        edits
    }
}

fn json(edits: &[Edit]) -> serde_json::Value {
    serde_json::to_value(edits).unwrap()
}

#[test]
fn tag_chips_add_suggest_and_remove_on_every_selected_object() {
    let start = {
        let mut store = Store::memory_with(crate::installed_registry().authoring, lab()).unwrap();
        // A trigger zone filters on tag `player`: the chips suggest it before anything has it.
        store
            .execute(Request::Acl {
                text: "create trigger box id=gate".into(),
                preview: false,
                expected_rev: None,
                propose: false,
            })
            .unwrap();
        store.current().unwrap().1
    };
    let mut h = Harness::new(start.clone());
    h.editor.select(Some("stage/crate".into()));
    h.editor.extra.insert("stage/rack".into());
    let both = ["stage/crate".to_owned(), "stage/rack".to_owned()];
    h.frame(vec![]);
    // The summary row opens the chip editor.
    h.click("tag:summary");
    assert!(h.editor.tag_ui.expanded);
    h.frame(vec![]);
    // Type a new tag (CJK works) and press Enter: one write for both objects.
    h.click("tag:input");
    h.frame(vec![Event::Text("貨物".into())]);
    assert_eq!(h.editor.tag_ui.input, "貨物");
    let actions = h.frame(vec![Event::Key {
        key: Key::Enter,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::NONE,
    }]);
    let edits = h.commit(actions);
    assert_eq!(
        json(&edits),
        json(&ops::edit_tags(&start, &both, &["貨物".into()], &[]).unwrap())
    );
    assert!(h.editor.tag_ui.input.is_empty());
    // The world-wide suggestion `player` (from the trigger filter) adds with one click.
    h.frame(vec![]);
    let after_first = h.editor.world.clone();
    let clicked = h.click("tag:suggest:player");
    let edits = h.commit(clicked);
    assert_eq!(
        json(&edits),
        json(&ops::edit_tags(&after_first, &both, &["player".into()], &[]).unwrap())
    );
    for id in &both {
        assert_eq!(h.editor.world.entity(id).unwrap().tags, ["貨物", "player"]);
    }
    // x on a chip removes the tag from every selected object.
    h.frame(vec![]);
    let before = h.editor.world.clone();
    let clicked = h.click("tag:remove:貨物");
    let edits = h.commit(clicked);
    assert_eq!(
        json(&edits),
        json(&ops::edit_tags(&before, &both, &[], &["貨物".into()]).unwrap())
    );
    assert_eq!(
        h.editor.world.entity("stage/rack").unwrap().tags,
        ["player"]
    );
    // The chips are rebuilt per revision/selection, not per frame.
    h.frame(vec![]);
    let builds = h.editor.tag_ui.builds;
    for _ in 0..5 {
        h.frame(vec![]);
    }
    assert_eq!(h.editor.tag_ui.builds, builds);
    h.editor.extra.clear();
    h.frame(vec![]);
    assert_eq!(h.editor.tag_ui.builds, builds + 1);
}

#[test]
fn world_window_adds_a_capability_and_caches_rows_per_revision() {
    let start = World::empty("blank");
    let mut h = Harness::new(start.clone());
    h.editor.run_command("window.world").unwrap();
    assert!(h.editor.dock_shows(super::Dock::World));
    h.frame(vec![]);
    h.frame(vec![]);
    assert_eq!(
        h.editor.world_panel.builds, 1,
        "rows built once, not per frame"
    );
    // Pick "audio" in the menu of the capabilities, then press Add capability.
    h.click("world:capability");
    h.pick("audio");
    assert_eq!(h.editor.world_panel.capability, "audio");
    let clicked = h.click("world:capability_add");
    let edits = h.commit(clicked);
    let registry = crate::installed_registry().authoring;
    assert_eq!(
        json(&edits),
        json(&ops::add_capability(&start, &registry, "audio").unwrap())
    );
    assert_eq!(h.editor.world.capabilities.get("audio"), Some(&1));
    h.frame(vec![]);
    assert_eq!(
        h.editor.world_panel.builds, 2,
        "a new revision rebuilds the rows once"
    );
    for _ in 0..5 {
        h.frame(vec![]);
    }
    assert_eq!(h.editor.world_panel.builds, 2);
    // The command toggles the window.
    h.editor.run_command("window.world").unwrap();
    assert!(!h.editor.dock_shows(super::Dock::World));
}

/// Measures the editor frame with the World window open vs closed on the street world
/// (debug build when run with `cargo test`; prints, asserts only the 16 ms budget on the
/// window's share).
#[test]
fn world_window_cost_on_the_street_world() {
    let world = axiom_core::ContentPackage::load(
        concat!(env!("CARGO_MANIFEST_DIR"), "/../../content/street"),
        &crate::installed_registry().authoring,
    )
    .unwrap()
    .world;
    let mut h = Harness::new(world);
    h.editor.select(Some("hero".into()));
    let time = |h: &mut Harness, open: bool| {
        if open != h.editor.dock_shows(super::Dock::World) {
            h.editor.run_command("window.world").unwrap();
        }
        for _ in 0..3 {
            h.frame(vec![]);
        }
        let mut samples: Vec<f64> = (0..20)
            .map(|_| {
                let t = std::time::Instant::now();
                h.frame(vec![]);
                t.elapsed().as_secs_f64() * 1000.0
            })
            .collect();
        samples.sort_by(f64::total_cmp);
        (samples[10], samples[19])
    };
    let closed = time(&mut h, false);
    let open = time(&mut h, true);
    let closed2 = time(&mut h, false);
    let open2 = time(&mut h, true);
    println!(
        "editor frame ms (p50, max) street: closed {closed:?} {closed2:?} / World open {open:?} {open2:?}; row builds {}",
        h.editor.world_panel.builds
    );
    assert_eq!(h.editor.world_panel.builds, 1);
    assert!(open.0.min(open2.0) - closed.0.max(closed2.0) < 16.0);
}

#[test]
fn world_window_post_row_toggles_and_slider_write_through_the_shared_op() {
    let start = World::empty("blank");
    let registry = crate::installed_registry().authoring;
    let mut h = Harness::new(start.clone());
    h.editor.run_command("window.world").unwrap();
    h.frame(vec![]);
    // FXAA: one click = `post antialiasing fxaa`.
    let clicked = h.click("world:post:aa:fxaa");
    let edits = h.commit(clicked);
    assert_eq!(
        json(&edits),
        json(&ops::set_post(&start, &registry, "antialiasing", "fxaa").unwrap())
    );
    h.frame(vec![]);
    // Bloom (also turns HDR on) = `post bloom on`; the sliders appear.
    let before = h.editor.world.clone();
    let clicked = h.click("world:post:bloom");
    let edits = h.commit(clicked);
    assert_eq!(
        json(&edits),
        json(&ops::set_post(&before, &registry, "bloom", "on").unwrap())
    );
    h.frame(vec![]);
    // Dragging the exposure slider writes once, on release, the same edit as the ACL verb.
    let before = h.editor.world.clone();
    let rect = h.rect("world:post:exposure");
    let from = rect.left_center() + vec2(rect.height() * 0.5, 0.0);
    let to = from + vec2(40.0, 0.0);
    let button = |pos, pressed| Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    };
    assert!(h
        .frame(vec![Event::PointerMoved(from), button(from, true)])
        .is_empty());
    assert!(h.frame(vec![Event::PointerMoved(to)]).is_empty());
    let draft = h.editor.world_panel.draft[0];
    assert!(draft > 1.0, "dragged right: {draft}");
    let actions = h.frame(vec![button(to, false)]);
    let edits = h.commit(actions);
    let value = format!("{draft:.2}");
    assert_eq!(
        json(&edits),
        json(&ops::set_post(&before, &registry, "exposure", &value).unwrap())
    );
    let post = &h.editor.world.resources["render.environment"]["post"];
    assert_eq!(post["antialiasing"], "fxaa");
    assert_eq!(
        post["hdr"]["exposure"].as_f64().unwrap(),
        value.parse::<f64>().unwrap()
    );
    // SSAO toggle and slider also write through the shared `ops::set_post`.
    h.frame(vec![]);
    let before = h.editor.world.clone();
    let clicked = h.click("world:post:ssao");
    let edits = h.commit(clicked);
    assert_eq!(
        json(&edits),
        json(&ops::set_post(&before, &registry, "ssao", "on").unwrap())
    );
    h.frame(vec![]);
    // Scroll the World panel down so the SSAO sliders below the HDR/Bloom sliders are inside the
    // ScrollArea clip rect before dragging.
    let anchor = h.rect("world:post:ssao").center();
    for _ in 0..8 {
        if h.editor.rects.contains_key("world:post:ssao_intensity") {
            break;
        }
        h.frame(vec![
            Event::PointerMoved(anchor),
            Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: vec2(0.0, -120.0),
                modifiers: Modifiers::NONE,
            },
        ]);
        h.frame(vec![]);
    }
    // Nothing is cut off beside: the window is as narrow as it opens.
    let edge = h.rect("world:scroll").right() - 12.0;
    for id in ["apply_id", "system_add", "resource_create", "exposure_n"] {
        let place = h.editor.panels.rect_of("world", id);
        assert!(place.right() <= edge, "{id}: {place:?} {edge}");
        assert!(place.width() > 40.0, "{id}: {place:?}");
    }
    let before = h.editor.world.clone();
    let rect = h.rect("world:post:ssao_intensity");
    let from = rect.left_center() + vec2(rect.height() * 0.5, 0.0);
    let to = from + vec2(40.0, 0.0);
    assert!(h
        .frame(vec![Event::PointerMoved(from), button(from, true)])
        .is_empty());
    assert!(h.frame(vec![Event::PointerMoved(to)]).is_empty());
    let ssao_draft = h.editor.world_panel.draft[4];
    assert!(ssao_draft > 1.0, "dragged right: {ssao_draft}");
    let actions = h.frame(vec![button(to, false)]);
    let edits = h.commit(actions);
    let ssao_value = format!("{ssao_draft:.2}");
    assert_eq!(
        json(&edits),
        json(&ops::set_post(&before, &registry, "ssao_intensity", &ssao_value).unwrap())
    );
    let post = &h.editor.world.resources["render.environment"]["post"];
    assert_eq!(
        post["ssao"]["intensity"].as_f64().unwrap(),
        ssao_value.parse::<f64>().unwrap()
    );
    // Set to what it is: nothing to write.
    h.frame(vec![]);
    assert!(h.frame(vec![button(to, true)]).is_empty());
    assert!(h.frame(vec![button(to, false)]).is_empty());
}

#[test]
fn world_fields_are_typed_and_numbers_follow_the_world() {
    let start = World::empty("blank");
    let registry = crate::installed_registry().authoring;
    let mut h = Harness::new(start.clone());
    h.editor.run_command("window.world").unwrap();
    h.frame(vec![]);
    h.frame(vec![]);
    let enter = || Event::Key {
        key: Key::Enter,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::NONE,
    };
    h.click("world:id");
    h.frame(vec![Event::Text("x".into())]);
    let id = h.editor.world_panel.id.clone();
    assert!(id.len() == 6 && id.contains('x'), "{id}");
    let actions = h.frame(vec![enter()]);
    let edits = h.commit(actions);
    assert_eq!(json(&edits), json(&ops::set_world_id(&start, &id).unwrap()));
    h.frame(vec![]);
    // The same again: nothing to apply.
    assert!(h.click("world:apply_id").is_empty());
    h.click("world:id");
    assert!(h.frame(vec![enter()]).is_empty());
    // Typed and not applied: it outlives other revisions.
    h.frame(vec![Event::Text("z".into())]);
    assert!(h.editor.world_panel.id.contains('z'));
    h.click("world:title");
    h.frame(vec![Event::Text("kept".into())]);
    let clicked = h.click("world:post:hdr");
    h.commit(clicked);
    h.frame(vec![]);
    let before = h.editor.world.clone();
    h.click("world:number:exposure");
    h.frame(vec![Event::Text("2.5".into())]);
    let actions = h.frame(vec![enter()]);
    // The new value stays until its write arrives.
    assert!(h.frame(vec![]).is_empty());
    assert_eq!(h.editor.world_panel.draft[0], 2.5);
    let edits = h.commit(actions);
    assert_eq!(
        json(&edits),
        json(&ops::set_post(&before, &registry, "exposure", "2.5").unwrap())
    );
    h.frame(vec![]);
    assert_eq!(h.editor.world_panel.draft[0], 2.5);
    assert!(h.editor.world_panel.title.contains("kept"));
    assert!(h.editor.world_panel.id.contains('z'));
    // Someone else's change shows.
    let elsewhere = |h: &mut Harness, value: &str| {
        let edits = ops::set_post(&h.editor.world, &registry, "exposure", value).unwrap();
        let request = Request::Apply {
            expected_rev: None,
            edits,
        };
        h.store.execute(request).unwrap();
        let (rev, world) = h.store.current().unwrap();
        h.editor.update(rev, world, true);
        h.frame(vec![]);
        assert_eq!(h.editor.world_panel.draft[0], value.parse::<f32>().unwrap());
    };
    // One with more digits than are shown stays as it is.
    elsewhere(&mut h, "1.234");
    h.click("world:number:exposure");
    assert!(h.frame(vec![enter()]).is_empty());
    h.click("world:number:exposure");
    h.frame(vec![Event::Text("1.23".into())]);
    let before = h.editor.world.clone();
    let actions = h.frame(vec![enter()]);
    let edits = h.commit(actions);
    assert_eq!(
        json(&edits),
        json(&ops::set_post(&before, &registry, "exposure", "1.23").unwrap())
    );
    elsewhere(&mut h, "1.5");
    // A drag that is broken off leaves the world's value and writes nothing.
    let from = h.rect("world:post:exposure").left_center() + vec2(12.0, 0.0);
    let press = Event::PointerButton {
        pos: from,
        button: PointerButton::Primary,
        pressed: true,
        modifiers: Modifiers::NONE,
    };
    h.frame(vec![Event::PointerMoved(from), press]);
    h.frame(vec![Event::PointerMoved(from + vec2(60.0, 0.0))]);
    assert_ne!(h.editor.world_panel.draft[0], 1.5);
    assert!(h.frame(vec![Event::PointerGone]).is_empty());
    assert!(h.frame(vec![]).is_empty());
    assert_eq!(h.editor.world_panel.draft[0], 1.5);
}
