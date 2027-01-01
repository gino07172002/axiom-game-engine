//! Tuning editors driven by real input: Input Map key capture and conflicts,
//! Localization grid editing / warnings / filter, Animation scrub preview and ability event
//! markers, VFX size curve and gradient, and the material shader source check. Every write is
//! compared with the ACL line an agent would send, and drags write once on release.
use super::bars::drive::Driver;
use super::{Action, Dock, Editor, Tool};
use crate::ui_shell;
use crate::ui_shell::{pos2, vec2, Event, Key, Modifiers, PointerButton, Pos2, Rect};
use crate::world::{RuntimeSystem, WorldRuntime};
use axiom_core::{Request, Store, World};

fn package(name: &str) -> World {
    axiom_core::ContentPackage::load(
        format!("{}/../../content/{name}", env!("CARGO_MANIFEST_DIR")),
        &crate::installed_registry().authoring,
    )
    .unwrap()
    .world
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

fn press(at: Pos2, pressed: bool) -> Event {
    Event::PointerButton {
        pos: at,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    }
}

fn key(k: Key, modifiers: Modifiers) -> Event {
    Event::Key {
        key: k,
        physical_key: Some(k),
        pressed: true,
        repeat: false,
        modifiers,
    }
}

struct Harness {
    ctx: ui_shell::Context,
    editor: Editor,
    runtime: WorldRuntime,
    store: Store,
    time: f64,
    screen: ui_shell::Vec2,
}

impl Harness {
    fn new(world: World, tab: &str) -> Self {
        Self::sized(world, tab, vec2(1700.0, 1100.0))
    }
    /// A taller screen gives the bottom tab strip room for long tables.
    fn sized(world: World, tab: &str, screen: ui_shell::Vec2) -> Self {
        let registry = crate::installed_registry();
        let runtime = WorldRuntime::new(world.clone(), 1, crate::installed_registry()).unwrap();
        let mut editor = Editor::new(world.clone(), 1, None);
        editor.set_component_hints(&registry.authoring);
        editor.run_command(tab).unwrap();
        let mut h = Self {
            ctx: ui_shell::Context::default(),
            editor,
            runtime,
            store: Store::memory_with(registry.authoring, world).unwrap(),
            time: 0.0,
            screen,
        };
        h.frame(vec![]);
        h.frame(vec![]);
        h
    }
    fn frame(&mut self, events: Vec<Event>) -> Vec<Action> {
        let mut actions = vec![];
        let (editor, runtime) = (&mut self.editor, &self.runtime);
        let _ = self.ctx.run(
            ui_shell::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, self.screen)),
                time: Some(self.time),
                events,
                ..Default::default()
            },
            |ctx| actions = editor.draw(ctx, runtime),
        );
        self.editor.poll_jobs();
        self.time += 1.0 / 60.0;
        actions
    }
    #[track_caller]
    fn rect(&self, key: &str) -> Rect {
        *self.editor.rects.get(key).unwrap_or_else(|| {
            let mut keys: Vec<_> = self.editor.rects.keys().collect();
            keys.sort();
            panic!("{key} not drawn; have {keys:?}")
        })
    }
    /// Hover first (a person moves there before pressing), then press and release.
    fn click_at(&mut self, at: Pos2) -> Vec<Action> {
        let mut actions = self.frame(vec![Event::PointerMoved(at)]);
        actions.extend(self.frame(vec![press(at, true)]));
        actions.extend(self.frame(vec![press(at, false)]));
        actions
    }
    #[track_caller]
    fn click(&mut self, key: &str) -> Vec<Action> {
        let at = self.rect(key).center();
        self.click_at(at)
    }
    /// Drags in `steps` frames; nothing may be written before the release.
    #[track_caller]
    fn drag(&mut self, from: Pos2, to: Pos2, steps: usize) -> Vec<Action> {
        assert!(self
            .frame(vec![Event::PointerMoved(from), press(from, true)])
            .is_empty());
        for step in 1..=steps {
            let at = from + (to - from) * (step as f32 / steps as f32);
            assert!(
                self.frame(vec![Event::PointerMoved(at)]).is_empty(),
                "step {step}"
            );
        }
        self.frame(vec![press(to, false)])
    }
    /// Picks `label` in the menu a panel opened.
    fn pick(&mut self, label: &str) -> Vec<Action> {
        let mut bars = Driver::sized(
            &self.editor,
            [self.screen.x as u32, self.screen.y as u32],
            1.0,
        );
        assert!(bars.open_panel_menu(&mut self.editor), "no menu");
        let mut actions = bars.pick_open(&mut self.editor, label);
        actions.extend(self.frame(vec![]));
        actions
    }
    /// Commits exactly one write and syncs the editor; returns the new world.
    #[track_caller]
    fn commit(&mut self, actions: Vec<Action>) -> World {
        let actions = super::coalesce(actions);
        let [Action::Write {
            request: Request::Apply { edits, .. },
            ..
        }] = actions.as_slice()
        else {
            panic!(
                "expected exactly one write, got {}; status {:?}, problems {:?}",
                actions.len(),
                self.editor.status,
                self.editor.problems.first()
            );
        };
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
        self.frame(vec![]);
        self.frame(vec![]);
        self.world()
    }
    fn world(&self) -> World {
        self.store.current().unwrap().1
    }
}

#[test]
fn input_map_captures_keys_flags_conflicts_and_matches_acl() {
    let start = package("axiom-town");
    let mut h = Harness::sized(start.clone(), "window.input_map", vec2(1700.0, 2400.0));
    assert!(h.editor.dock_shows(Dock::InputMap));
    assert!(!h.editor.rects.contains_key("input:conflicts"));
    // Click attack's key, then press W: the key is not the Move tool's shortcut now.
    assert!(h.click("input:key:attack:button").is_empty());
    assert!(h.editor.tuning.input.capture.is_some());
    let tool = h.editor.tool;
    let actions = h.frame(vec![key(Key::W, Modifiers::NONE)]);
    assert!(
        h.editor.tool == tool,
        "W switched the tool during a capture"
    );
    let after = h.commit(actions);
    assert_eq!(after, acl(&start, "input button attack KeyW"));
    // Bind it to E (interact's key): one conflict, shown in the header.
    h.click("input:key:attack:button");
    let actions = h.frame(vec![key(Key::E, Modifiers::NONE)]);
    let conflicted = h.commit(actions);
    assert_eq!(conflicted, acl(&after, "input button attack KeyE"));
    assert!(h.editor.rects.contains_key("input:conflicts"));
    assert_eq!(h.editor.tuning_observation()["input"]["conflicts"], 1);
    // Esc cancels without writing; shortcuts work again.
    h.click("input:key:attack:button");
    assert!(h.frame(vec![key(Key::Escape, Modifiers::NONE)]).is_empty());
    assert!(h.editor.tuning.input.capture.is_none());
    h.frame(vec![key(Key::E, Modifiers::NONE)]);
    assert!(
        h.editor.tool == Tool::Rotate,
        "E is Rotate again after the capture"
    );
    // An axis half: orbit's negative key -> Shift (a modifier-only press).
    h.click("input:key:orbit:negative");
    let shift = Modifiers {
        shift: true,
        ..Modifiers::NONE
    };
    let actions = h.ctx_frame_with_modifiers(shift);
    let shifted = h.commit(actions);
    assert_eq!(shifted, acl(&conflicted, "input axis orbit KeyC ShiftLeft"));
    // New button: type the name, + Button, press T.
    h.click("input:new_action");
    h.frame(vec![Event::Text("taunt".into())]);
    // The shell hit-tests against last frame's widgets: the Add button was still disabled.
    h.frame(vec![]);
    assert!(h.click("input:add_button").is_empty());
    let actions = h.frame(vec![key(Key::T, Modifiers::NONE)]);
    let taunt = h.commit(actions);
    assert_eq!(taunt, acl(&shifted, "input button taunt KeyT"));
    // New axis: + Axis, then the positive and the negative key (one revision).
    h.click("input:new_action");
    h.frame(vec![Event::Text("lean".into())]);
    // The shell hit-tests against last frame's widgets: the Add button was still disabled.
    h.frame(vec![]);
    assert!(h.click("input:add_axis").is_empty());
    assert!(h.frame(vec![key(Key::Q, Modifiers::NONE)]).is_empty());
    let actions = h.frame(vec![key(Key::Num3, Modifiers::NONE)]);
    let lean = h.commit(actions);
    assert_eq!(lean, acl(&taunt, "input axis lean KeyQ Digit3"));
    // Mouse Left for a button; remove an action.
    h.click("input:key:taunt:button");
    h.frame(vec![]);
    let actions = h.click("input:mouse_left");
    let mouse = h.commit(actions);
    assert_eq!(mouse, acl(&lean, "input button taunt MouseLeft"));
    let actions = h.click("input:remove:taunt");
    assert_eq!(h.commit(actions), acl(&mouse, "input remove taunt"));
    // A capture ends when the person starts typing into a text field elsewhere (here the
    // Hierarchy search box, left of its filter icon); the typed text is not a binding.
    h.click("input:key:attack:button");
    assert!(h.editor.tuning.input.capture.is_some());
    let search = h.rect("hierarchy:search").center();
    h.click_at(search);
    assert!(h.frame(vec![Event::Text("x".into())]).is_empty());
    assert!(h.editor.tuning.input.capture.is_none());
    // The table model is rebuilt per revision, not per frame.
    let builds = h.editor.tuning.input.builds;
    for _ in 0..10 {
        h.frame(vec![]);
    }
    assert_eq!(h.editor.tuning.input.builds, builds);
}

#[test]
fn input_map_gamepad_cells_and_deadzone_match_acl() {
    let start = package("axiom-town");
    let mut h = Harness::sized(start.clone(), "window.input_map", vec2(1700.0, 2400.0));
    // A gamepad input from the menu under the cell; the one there already writes nothing.
    h.click("input:pad:attack:button");
    let actions = h.pick("PadRB");
    let pad = h.commit(actions);
    assert_eq!(pad, acl(&start, "input pad attack PadRB"));
    h.click("input:pad:attack:button");
    assert!(h.pick("PadRB").is_empty());
    h.click("input:pad:attack:button");
    let actions = h.pick("— (none)");
    let none = h.commit(actions);
    assert_eq!(none, acl(&pad, "input pad attack off"));
    h.click("input:pad:attack:button");
    assert!(h.pick("— (none)").is_empty());
    assert!(!h.editor.error, "{}", h.editor.status);
    // The negative side of an axis.
    h.click("input:pad:orbit:negative");
    let actions = h.pick("PadLB");
    let orbit = h.commit(actions);
    assert_eq!(
        orbit.resources["input.bindings"]["gamepad"]["axes"]["orbit"]["negative"],
        "PadLB"
    );
    // The deadzone is written once, with the release of a drag.
    let from = h.rect("input:deadzone").center();
    let now = orbit.resources["input.bindings"]["gamepad"]["deadzone"].as_f64();
    let to = now.unwrap_or(0.24) + 0.1;
    let actions = h.drag(from, from + vec2(20.0, 0.0), 2);
    let dragged = h.commit(actions);
    assert_eq!(dragged, acl(&orbit, &format!("input deadzone {to:.2}")));
    // Typed: with Enter, or by clicking elsewhere; Escape keeps the old one.
    h.click("input:deadzone");
    h.frame(vec![Event::Text("0.5".into())]);
    let actions = h.frame(vec![key(Key::Enter, Modifiers::NONE)]);
    let typed = h.commit(actions);
    assert_eq!(typed, acl(&dragged, "input deadzone 0.5"));
    h.click("input:deadzone");
    h.frame(vec![Event::Text("0.6".into())]);
    let actions = h.click("input:new_action");
    let left = h.commit(actions);
    assert_eq!(left, acl(&typed, "input deadzone 0.6"));
    h.click("input:deadzone");
    h.frame(vec![Event::Text("0.7".into())]);
    assert!(h.frame(vec![key(Key::Escape, Modifiers::NONE)]).is_empty());
    assert!(h.click("input:new_action").is_empty());
    // Without a name, or with one that is taken, nothing can be added.
    h.click("input:add_button");
    assert!(h.editor.tuning.input.capture.is_none());
    h.click("input:new_action");
    h.frame(vec![Event::Text("attack".into())]);
    h.click("input:add_button");
    assert!(h.editor.tuning.input.capture.is_none());
    // While a key is awaited the rest of the table is closed.
    h.click("input:key:attack:button");
    let before = h.editor.tuning.input.capture.clone().unwrap().action;
    assert!(h.click("input:remove:orbit").is_empty());
    h.click("input:key:interact:button");
    assert_eq!(
        h.editor.tuning.input.capture.clone().unwrap().action,
        before
    );
    h.click("input:cancel");
    assert!(h.editor.tuning.input.capture.is_none());
    // The name is taken again by the time of the click, in one frame.
    h.click("input:new_action");
    h.frame(vec![Event::Text("z".into())]);
    assert_eq!(h.editor.tuning.input.new_action, "attackz");
    let at = h.rect("input:add_button").center();
    h.frame(vec![
        key(Key::Backspace, Modifiers::NONE),
        Event::PointerMoved(at),
        press(at, true),
        press(at, false),
    ]);
    assert_eq!(h.editor.tuning.input.new_action, "attack");
    assert!(h.editor.tuning.input.capture.is_none());
    // The key may come after a while.
    h.click("input:new_action");
    h.frame(vec![Event::Text("z".into())]);
    h.click("input:add_button");
    for _ in 0..5 {
        assert!(h.frame(vec![]).is_empty());
    }
    let actions = h.frame(vec![key(Key::K, Modifiers::NONE)]);
    assert_eq!(h.commit(actions), acl(&left, "input button attackz KeyK"));
}

impl Harness {
    /// One frame where only the modifiers change (how the shell reports Shift / Ctrl / Alt).
    fn ctx_frame_with_modifiers(&mut self, modifiers: Modifiers) -> Vec<Action> {
        let mut actions = vec![];
        let (editor, runtime) = (&mut self.editor, &self.runtime);
        let _ = self.ctx.run(
            ui_shell::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, self.screen)),
                time: Some(self.time),
                modifiers,
                ..Default::default()
            },
            |ctx| actions = editor.draw(ctx, runtime),
        );
        self.time += 1.0 / 60.0;
        actions
    }
}

#[test]
fn input_map_create_writes_like_acl() {
    let start = package("shader-lab");
    assert!(!start.resources.contains_key("input.bindings"));
    let mut h = Harness::new(start.clone(), "window.input_map");
    let actions = h.click("input:create");
    assert_eq!(h.commit(actions), acl(&start, "asset create input"));
}

#[test]
fn localization_grid_edits_once_and_flags_missing_text() {
    let start = package("axiom-town");
    let mut h = Harness::new(start.clone(), "window.localization");
    let keys = start.resources["ui.document"]["catalogs"]["en"]
        .as_object()
        .unwrap()
        .len();
    assert_eq!(h.editor.tuning_observation()["localization"]["rows"], keys);
    // Edit en/town (filtered to it: the grid is a virtual list): Ctrl+A, type, Enter = one
    // revision (nothing while typing).
    h.editor
        .run_command_with("loc.filter", Some("town"))
        .unwrap();
    h.frame(vec![]);
    h.frame(vec![]);
    assert!(h.click("loc:cell:en:town").is_empty());
    h.frame(vec![]);
    assert!(h.frame(vec![key(Key::A, Modifiers::COMMAND)]).is_empty());
    assert!(h
        .frame(vec![Event::Text("Central Plaza".into())])
        .is_empty());
    let actions = h.frame(vec![key(Key::Enter, Modifiers::NONE)]);
    let plaza = h.commit(actions);
    assert_eq!(plaza, acl(&start, r#"loc set en town "Central Plaza""#));
    // Esc cancels an edit.
    h.click("loc:cell:en:town");
    h.frame(vec![]);
    h.frame(vec![Event::Text("zzz".into())]);
    assert!(h.frame(vec![key(Key::Escape, Modifiers::NONE)]).is_empty());
    assert!(h.editor.tuning.loc.editing.is_none());
    h.editor.run_command("loc.filter").unwrap();
    // + Key: empty everywhere -> missing in every locale (chip with the count).
    h.click("loc:new_key");
    h.frame(vec![Event::Text("greeting".into())]);
    // The shell hit-tests against last frame's widgets: the Add button was still disabled.
    h.frame(vec![]);
    let actions = h.click("loc:add_key");
    let added = h.commit(actions);
    assert_eq!(added, acl(&plaza, "loc key add greeting"));
    let counts = &h.editor.tuning_observation()["localization"]["locales"];
    assert_eq!(counts["en"]["missing"], 1, "{counts}");
    assert_eq!(counts["zh-TW"]["missing"], 1, "{counts}");
    assert!(h.editor.rects.contains_key("loc:missing:en"));
    // Missing only: just the new key; the filter narrows by key or text.
    h.click("loc:missing_only");
    h.frame(vec![]);
    assert_eq!(h.editor.tuning_observation()["localization"]["rows"], 1);
    h.click("loc:missing_only");
    h.click("loc:filter");
    h.frame(vec![Event::Text("lumi".into())]);
    h.frame(vec![]);
    let rows = h.editor.tuning_observation()["localization"]["rows"]
        .as_u64()
        .unwrap();
    assert!(rows > 0 && rows < keys as u64, "{rows} of {keys}");
    // Filtered rows are cached: typing nothing more rebuilds nothing.
    let (builds, filters) = (h.editor.tuning.loc.builds, h.editor.tuning.loc.filters);
    for _ in 0..10 {
        h.frame(vec![]);
    }
    assert_eq!(
        (h.editor.tuning.loc.builds, h.editor.tuning.loc.filters),
        (builds, filters)
    );
    // + Locale (empty) and its removal.
    h.click("loc:new_locale");
    h.frame(vec![Event::Text("ja".into())]);
    // The shell hit-tests against last frame's widgets: the Add button was still disabled.
    h.frame(vec![]);
    let actions = h.click("loc:add_locale");
    let ja = h.commit(actions);
    assert_eq!(ja, acl(&added, "loc locale add ja"));
    let actions = h.click("loc:remove_locale:ja");
    assert_eq!(h.commit(actions), acl(&ja, "loc locale remove ja"));
}

#[test]
fn animation_scrub_previews_without_writing_and_event_markers_match_acl() {
    let start = package("axiom-town");
    let mut h = Harness::new(start.clone(), "window.animation");
    h.editor
        .run_command_with("anim.target", Some("hero wave"))
        .unwrap();
    h.frame(vec![]);
    h.frame(vec![]);
    assert_eq!(h.editor.tuning.anim.clip.as_deref(), Some("wave"));
    // Scrub: a click half way on the clip row moves the playhead and turns preview on.
    let strip = h.rect("anim:strip");
    let at = Pos2::new(
        strip.left() + 112.0 + (strip.width() - 112.0) * 0.5,
        strip.top() + 18.0 + 13.0,
    );
    assert!(h.click_at(at).is_empty());
    let length = h.runtime.state.animation_cues.catalog["hero"]["wave"];
    let t = h.editor.tuning.anim.time;
    assert!((t / length - 0.5).abs() < 0.03, "{t} of {length}");
    assert!(h.editor.anim_scrub_target().is_some());
    // The scene frame shows the scrubbed pose; the simulation keeps its own.
    let before = h
        .runtime
        .system::<crate::animation::AnimationSystem>()
        .unwrap()
        .metrics();
    let screen = Rect::from_min_size(Pos2::ZERO, vec2(1700.0, 1100.0));
    let posed = h.editor.render_frame(&mut h.runtime, screen);
    let after = h
        .runtime
        .system::<crate::animation::AnimationSystem>()
        .unwrap()
        .metrics();
    assert_eq!(before, after, "the scrub leaked into the simulation");
    h.editor.tuning.anim.preview = false;
    let rest = h.editor.render_frame(&mut h.runtime, screen);
    let vertices = |f: &crate::presentation::RenderFrame| {
        f.meshes
            .iter()
            .find(|m| m.id == "hero")
            .map(|m| m.vertices.iter().map(|v| v.position).collect::<Vec<_>>())
            .unwrap()
    };
    assert_ne!(
        vertices(&posed),
        vertices(&rest),
        "the scrub did not pose the model"
    );
    h.editor.tuning.anim.preview = true;
    assert_eq!(h.world(), start, "scrubbing wrote");
    // Drag the existing event marker (wave: tick 10) to the right: one write on release.
    let marker = h.rect("anim:event:wave:0").center();
    let actions = h.drag(marker, marker + vec2(120.0, 0.0), 8);
    let moved = h.commit(actions);
    let tick = moved.resources["action.abilities"]["abilities"]["wave"]["events"][0]["tick"]
        .as_u64()
        .unwrap();
    assert!(tick > 10, "{tick}");
    assert_eq!(
        moved,
        acl(&start, &format!("ability wave event move 0 {tick}"))
    );
    // + Event at the playhead (half way through the ability's 190 ticks).
    let actions = h.click("anim:add_event");
    let added = h.commit(actions);
    let sound = h.editor.tuning.anim.sound.clone();
    assert_eq!(
        added,
        acl(&moved, &format!("ability wave event add 95 {sound}"))
    );
    assert_eq!(h.editor.tuning.anim.selected, Some(("wave".into(), 1)));
    // The selected event's cue, then delete it.
    let other = if sound == "pop" { "chime" } else { "pop" };
    assert!(h.click("anim:event_sound").is_empty());
    let actions = h.pick(other);
    let cued = h.commit(actions);
    assert_eq!(
        cued,
        acl(&added, &format!("ability wave event sound 1 {other}"))
    );
    let actions = h.click("anim:delete_event");
    assert_eq!(h.commit(actions), moved);
    // The ability model is rebuilt per revision only.
    let builds = h.editor.tuning.anim.builds;
    for _ in 0..10 {
        h.frame(vec![]);
    }
    assert_eq!(h.editor.tuning.anim.builds, builds);
}

#[test]
fn the_animation_tab_picks_scrubs_and_lets_go() {
    let start = package("axiom-town");
    let mut h = Harness::new(start.clone(), "window.animation");
    h.editor
        .run_command_with("anim.target", Some("hero wave"))
        .unwrap();
    h.frame(vec![]);
    // The drop-downs, and the eye.
    h.click("anim:clip");
    let clips = &h.runtime.state.animation_cues.catalog["hero"];
    let menu = h.editor.panel_menu.as_ref().unwrap();
    assert_eq!((menu.items)(&h.editor).len(), clips.len());
    let walk = format!("walk  {:.2} s", clips["walk"]);
    h.pick(&walk);
    assert_eq!(h.editor.tuning.anim.clip.as_deref(), Some("walk"));
    assert!(!h.editor.rects.contains_key("anim:add_event"), "no ability");
    let mut others = h.runtime.state.animation_cues.catalog.keys();
    let other = others.find(|k| *k != "hero").unwrap().clone();
    h.click("anim:entity");
    h.pick(&other);
    assert_eq!(h.editor.tuning.anim.entity.as_ref(), Some(&other));
    h.editor
        .run_command_with("anim.target", Some("hero wave"))
        .unwrap();
    h.frame(vec![]);
    let posing = h.editor.tuning.anim.preview;
    for on in [!posing, posing] {
        h.click("anim:preview");
        assert_eq!(h.editor.tuning.anim.preview, on);
        h.frame(vec![]);
    }
    // A scrub goes on past the end of the strip.
    let strip = h.rect("anim:strip");
    let from = strip.min + vec2(300.0, 31.0);
    assert!(h.drag(from, strip.max + vec2(40.0, 60.0), 4).is_empty());
    let length = h.runtime.state.animation_cues.catalog["hero"]["wave"];
    assert_eq!(h.editor.tuning.anim.time, length);
    // The window loses the pointer while a marker is dragged: nothing is written.
    let marker = h.rect("anim:event:wave:0").center();
    h.frame(vec![Event::PointerMoved(marker), press(marker, true)]);
    h.frame(vec![Event::PointerMoved(marker + vec2(90.0, 0.0))]);
    assert_ne!(h.rect("anim:event:wave:0").center(), marker);
    let mut actions = h.frame(vec![Event::WindowFocused(false)]);
    actions.extend(h.frame(vec![press(marker, false)]));
    assert!(actions.is_empty());
    assert_eq!(h.rect("anim:event:wave:0").center(), marker);
    // Nothing happens: nothing is drawn.
    h.frame(vec![Event::PointerMoved(strip.max + vec2(9.0, 90.0))]);
    h.frame(vec![]);
    h.editor.panels.mark_drawn();
    for _ in 0..30 {
        assert!(h.frame(vec![]).is_empty());
    }
    assert!(!h.editor.panels.stale("animation"));
    // Play: the marker does not move, and adding is refused with the reason.
    h.editor.previewing = true;
    h.frame(vec![]);
    let marker = h.rect("anim:event:wave:0").center();
    assert!(h.drag(marker, marker + vec2(90.0, 0.0), 3).is_empty());
    assert!(h.click("anim:add_event").is_empty());
    assert_eq!(h.world(), start);
}

#[test]
fn vfx_curve_and_gradient_drags_write_once_like_acl() {
    let start = package("effects-tour");
    let mut h = Harness::sized(start.clone(), "window.vfx", vec2(1700.0, 2000.0));
    h.editor
        .run_command_with("vfx.select", Some("fx/01-cpu"))
        .unwrap();
    h.frame(vec![]);
    let size = |w: &World| {
        let e = &w.resources["vfx.library"]["emitters"]["fx/01-cpu"];
        (e["size"].as_f64().unwrap(), e["end_size"].as_f64().unwrap())
    };
    let (s0, e0) = size(&start);
    // Drag the start handle up: nothing written while held, one revision on release.
    let handle = h.rect("vfx:size_handle:0").center();
    let actions = h.drag(handle, handle - vec2(0.0, 30.0), 6);
    let grown = h.commit(actions);
    let (s1, e1) = size(&grown);
    assert!(s1 > s0 && e1 == e0, "{s0} -> {s1}");
    assert_eq!(grown, acl(&start, &format!("vfx fx/01-cpu size {s1} {e1}")));
    // Gradient: select the end stop, drag its R down to nothing.
    h.click("vfx:stop:1");
    assert_eq!(h.editor.tuning.vfx.stop, 1);
    let red = h.rect("form:/stop/color/0").center();
    let actions = h.drag(red, red - vec2(600.0, 0.0), 5);
    let red = h.commit(actions);
    let e = &red.resources["vfx.library"]["emitters"]["fx/01-cpu"];
    assert_eq!(e["end_color"][0], 0.0);
    let c = |v: &serde_json::Value| {
        v.as_array()
            .unwrap()
            .iter()
            .map(|x| x.as_f64().unwrap().to_string())
            .collect::<Vec<_>>()
            .join(",")
    };
    assert_eq!(
        red,
        acl(
            &grown,
            &format!(
                "vfx fx/01-cpu color {} {}",
                c(&e["color"]),
                c(&e["end_color"])
            )
        )
    );
    let builds = h.editor.tuning.vfx.builds;
    for _ in 0..10 {
        h.frame(vec![]);
    }
    assert_eq!(h.editor.tuning.vfx.builds, builds);
}

#[test]
fn vfx_keys_and_stops_are_added_dragged_and_removed_one_revision_each_like_acl() {
    let start = package("effects-tour");
    let mut h = Harness::sized(start.clone(), "window.vfx", vec2(1700.0, 2000.0));
    h.editor
        .run_command_with("vfx.select", Some("fx/01-cpu"))
        .unwrap();
    h.frame(vec![]);
    let emitter = |w: &World| w.resources["vfx.library"]["emitters"]["fx/01-cpu"].clone();
    let size_keys = |w: &World| {
        emitter(w)["size_curve"]
            .as_array()
            .unwrap()
            .iter()
            .map(|k| format!("{}:{}", k["t"], k["size"]))
            .collect::<Vec<_>>()
            .join(" ")
    };
    // + Key: a third key in the middle, on the line (two-point -> size_curve), one write.
    assert!(emitter(&start).get("size_curve").is_none());
    let actions = h.click("vfx:key_add");
    let three = h.commit(actions);
    assert_eq!(emitter(&three)["size_curve"].as_array().unwrap().len(), 3);
    assert_eq!(emitter(&three)["size_curve"][1]["t"], 0.5);
    assert_eq!(
        three,
        acl(
            &start,
            &format!("vfx fx/01-cpu size_curve {}", size_keys(&three))
        )
    );
    assert_eq!(h.editor.tuning.vfx.key, 1);
    // Drag the middle key right and up: written once on release, its life moved.
    let handle = h.rect("vfx:size_handle:1").center();
    let actions = h.drag(handle, handle + vec2(40.0, -25.0), 6);
    let moved = h.commit(actions);
    let k = &emitter(&moved)["size_curve"][1];
    assert!(k["t"].as_f64().unwrap() > 0.5, "{k}");
    assert!(
        k["size"].as_f64().unwrap() > emitter(&three)["size_curve"][1]["size"].as_f64().unwrap()
    );
    assert_eq!(
        moved,
        acl(
            &three,
            &format!("vfx fx/01-cpu size_curve {}", size_keys(&moved))
        )
    );
    // Remove it again: two keys left, still a size_curve.
    let actions = h.click("vfx:key_remove");
    let two = h.commit(actions);
    assert_eq!(emitter(&two)["size_curve"].as_array().unwrap().len(), 2);
    // Two-point: the curve is removed (size / end_size as before).
    let actions = h.click("vfx:size_reset");
    let reset = h.commit(actions);
    assert_eq!(reset, acl(&two, "vfx fx/01-cpu size_curve none"));
    assert_eq!(emitter(&reset), emitter(&start));
    // Gradient: + Stop, then drag the new stop along the bar; each one revision.
    let actions = h.click("vfx:stop_add");
    let stops = h.commit(actions);
    let gradient = |w: &World| {
        emitter(w)["color_gradient"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| {
                let c: Vec<String> = s["color"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|x| x.to_string())
                    .collect();
                format!("{}:{}", s["t"], c.join(","))
            })
            .collect::<Vec<_>>()
            .join(" ")
    };
    assert_eq!(
        emitter(&stops)["color_gradient"].as_array().unwrap().len(),
        3
    );
    assert_eq!(
        stops,
        acl(
            &reset,
            &format!("vfx fx/01-cpu gradient {}", gradient(&stops))
        )
    );
    let marker = h.rect("vfx:stop:1").center();
    let actions = h.drag(marker, marker - vec2(60.0, 0.0), 5);
    let slid = h.commit(actions);
    let t = emitter(&slid)["color_gradient"][1]["t"].as_f64().unwrap();
    assert!(t < 0.5 && t > 0.0, "{t}");
    assert_eq!(
        slid,
        acl(
            &stops,
            &format!("vfx fx/01-cpu gradient {}", gradient(&slid))
        )
    );
    // Up to eight keys: the ninth add is disabled.
    for _ in 0..6 {
        let actions = h.click("vfx:key_add");
        h.commit(actions);
    }
    assert_eq!(
        emitter(&h.world())["size_curve"].as_array().unwrap().len(),
        8
    );
    assert!(h.click("vfx:key_add").is_empty());
}

#[test]
fn the_numbers_of_a_vfx_key_and_stop_are_typed_like_acl() {
    let mut start = package("effects-tour");
    // More decimals than the form writes: what is not edited keeps them.
    start.resources.get_mut("vfx.library").unwrap()["emitters"]["fx/01-cpu"]["color"] =
        serde_json::json!([0.123456, 0.5, 0.25, 1.0]);
    let start = start;
    let mut h = Harness::sized(start.clone(), "window.vfx", vec2(1700.0, 2000.0));
    h.editor
        .run_command_with("vfx.select", Some("fx/01-cpu"))
        .unwrap();
    h.frame(vec![]);
    h.frame(vec![]);
    let typed = |h: &mut Harness, at: &str, text: &str| {
        assert!(h.click(at).is_empty());
        assert!(h.frame(vec![Event::Text(text.into())]).is_empty());
        let mut actions = h.frame(vec![key(Key::Enter, Modifiers::NONE)]);
        for _ in 0..3 {
            actions.extend(h.frame(vec![]));
        }
        actions
    };
    // The first key stays at the birth: only its size is there.
    assert!(!h.editor.rects.contains_key("form:/key/life"));
    let actions = typed(&mut h, "form:/key/size", "0.4");
    let world = h.commit(actions);
    let emitter = |w: &World| w.resources["vfx.library"]["emitters"]["fx/01-cpu"].clone();
    let end = emitter(&start)["end_size"].clone();
    assert_eq!(world, acl(&start, &format!("vfx fx/01-cpu size 0.4 {end}")));
    let actions = typed(&mut h, "form:/key/size", "0");
    let world = h.commit(actions);
    assert_eq!(emitter(&world)["size"], 0.005);
    // One in the middle has a place in life, between its neighbours.
    let actions = h.click("vfx:key_add");
    h.commit(actions);
    h.frame(vec![]);
    let actions = typed(&mut h, "form:/key/life", "0.25");
    let world = h.commit(actions);
    assert_eq!(emitter(&world)["size_curve"][1]["t"], 0.25);
    let actions = typed(&mut h, "form:/key/life", "7");
    let world = h.commit(actions);
    assert_eq!(emitter(&world)["size_curve"][1]["t"], 0.99);
    // Typed, then a click on a stop: written, and the stop is chosen.
    h.click("form:/key/size");
    h.frame(vec![Event::Text("0.3".into())]);
    let mut actions = h.click("vfx:stop:1");
    for _ in 0..3 {
        actions.extend(h.frame(vec![]));
    }
    let world = h.commit(actions);
    assert_eq!(emitter(&world)["size_curve"][1]["size"], 0.3);
    assert_eq!(h.editor.tuning.vfx.stop, 1);
    // Typed, then a click on another emitter: written to the one it was typed for.
    h.click("form:/key/size");
    h.frame(vec![Event::Text("0.6".into())]);
    let other = h
        .editor
        .rects
        .keys()
        .filter_map(|k| k.strip_prefix("vfx:emitter:"));
    let other = other
        .filter(|id| *id != "fx/01-cpu")
        .min()
        .unwrap()
        .to_owned();
    let mut actions = h.click(&format!("vfx:emitter:{other}"));
    for _ in 0..3 {
        actions.extend(h.frame(vec![]));
    }
    let world = h.commit(actions);
    assert_eq!(emitter(&world)["size_curve"][1]["size"], 0.6);
    let library = |w: &World| w.resources["vfx.library"]["emitters"][&other].clone();
    assert_eq!(library(&world), library(&start));
    assert_eq!(h.editor.tuning.vfx.selected, Some(other));
    h.frame(vec![]);
    // Play only shows them.
    h.editor.previewing = true;
    h.frame(vec![]);
    h.click("form:/key/size");
    h.frame(vec![Event::Text("1".into())]);
    assert!(h.frame(vec![key(Key::Enter, Modifiers::NONE)]).is_empty());
    assert!(h.editor.tuning.vfx.draft.is_none());
}

#[test]
fn preferences_and_the_snap_window_have_the_same_numbers() {
    let mut h = Harness::new(package("editor-lab"), "window.vfx");
    h.editor.run_command("edit.preferences").unwrap();
    for _ in 0..3 {
        h.frame(vec![]);
    }
    let typed = |h: &mut Harness, at: &str, text: &str| {
        h.click(at);
        h.frame(vec![Event::Text(text.into())]);
        h.frame(vec![key(Key::Enter, Modifiers::NONE)]);
        h.frame(vec![]);
    };
    typed(&mut h, "prefs:move", "0.5");
    assert_eq!(h.editor.prefs.snap_move, 0.5);
    typed(&mut h, "prefs:rotate", "1000");
    assert_eq!(h.editor.prefs.snap_rotate_degrees, 180.0);
    // Changed elsewhere: the field follows, and does not put its own back.
    h.editor.prefs.snap_move = 2.0;
    h.frame(vec![]);
    h.frame(vec![]);
    assert_eq!(h.editor.prefs.snap_move, 2.0);
    let before = h.editor.prefs.clone();
    for id in ["snap", "live", "grid"] {
        h.click(&format!("prefs:{id}"));
        h.frame(vec![]);
    }
    let prefs = &h.editor.prefs;
    assert!(prefs.snap != before.snap && prefs.grid != before.grid);
    assert_ne!(prefs.live_inspector, before.live_inspector);
    h.editor
        .prefs
        .shortcuts
        .insert("edit.duplicate".into(), "Ctrl+J".into());
    h.frame(vec![]);
    h.frame(vec![]);
    h.click("prefs:reset");
    h.frame(vec![]);
    assert!(h.editor.prefs.shortcuts.is_empty());
    h.editor.show_prefs = false;
    h.frame(vec![]);
    // The window under the button, by dragging, and by typing and a click beside it.
    h.click("scene:snap_steps");
    for _ in 0..3 {
        h.frame(vec![]);
    }
    let at = h.rect("snap:move").center();
    h.drag(at, at + vec2(50.0, 0.0), 5);
    h.frame(vec![]);
    let now = h.editor.prefs.snap_move;
    assert!(now > 2.2 && now < 3.0, "{now}");
    assert!(h.editor.snap_open);
    h.click("snap:scale");
    h.frame(vec![Event::Text("0.75".into())]);
    let away = h.rect("snap:scale").left_bottom() + vec2(-300.0, 200.0);
    h.click_at(away);
    h.frame(vec![]);
    assert_eq!(h.editor.prefs.snap_scale, 0.75);
    assert!(!h.editor.snap_open);
}

/// Writes `preferences.png` and `snap.png` to `AXIOM_PANEL_PNG`.
#[test]
fn the_preferences_are_drawn() {
    let mut h = Harness::new(package("editor-lab"), "window.vfx");
    h.editor.snap_open = true;
    super::panel::testing::picture(&mut h.editor, &h.runtime, "snap", [1408, 896]);
    assert!(h.editor.snap_open);
    h.editor.snap_open = false;
    h.editor.run_command("edit.preferences").unwrap();
    super::panel::testing::picture(&mut h.editor, &h.runtime, "preferences", [1408, 896]);
}

#[test]
fn the_vfx_tab_picks_adds_and_lets_go() {
    let start = package("effects-tour");
    let mut h = Harness::sized(start.clone(), "window.vfx", vec2(1700.0, 2000.0));
    let ids = start.resources["vfx.library"]["emitters"]
        .as_object()
        .unwrap();
    let id = ids.keys().nth(3).unwrap();
    assert!(h.click(&format!("vfx:emitter:{id}")).is_empty());
    assert_eq!(h.editor.tuning.vfx.selected.as_ref(), Some(id));
    h.editor
        .run_command_with("vfx.select", Some("fx/01-cpu"))
        .unwrap();
    h.frame(vec![]);
    // A click between two keys does nothing, the second of a double click adds one there.
    let curve = h.rect("vfx:curve");
    let at = curve.center();
    let click = |h: &mut Harness, at: Pos2| {
        let mut actions = h.frame(vec![Event::PointerMoved(at), press(at, true)]);
        actions.extend(h.frame(vec![press(at, false)]));
        actions
    };
    h.editor.tuning.vfx.key = 1;
    assert!(click(&mut h, at).is_empty());
    let actions = click(&mut h, at);
    let three = h.commit(actions);
    let keys = &three.resources["vfx.library"]["emitters"]["fx/01-cpu"]["size_curve"];
    assert_eq!(keys.as_array().unwrap().len(), 3);
    assert!(
        (keys[1]["t"].as_f64().unwrap() - 0.5).abs() < 0.02,
        "{keys}"
    );
    assert_eq!(h.editor.tuning.vfx.key, 1);
    h.frame(vec![]);
    // The same on the gradient, near its start.
    let bar = h.rect("vfx:gradient");
    let at = pos2(bar.left() + bar.width() * 0.25, bar.top() + 6.0);
    assert!(click(&mut h, at).is_empty());
    let actions = click(&mut h, at);
    let world = h.commit(actions);
    let stops = &world.resources["vfx.library"]["emitters"]["fx/01-cpu"]["color_gradient"];
    assert!(
        (stops[1]["t"].as_f64().unwrap() - 0.25).abs() < 0.02,
        "{stops}"
    );
    h.frame(vec![]);
    // A drag that is lost or hidden puts the values back and writes nothing.
    for (key, by) in [
        ("vfx:size_handle:1", vec2(30.0, -20.0)),
        ("vfx:stop:1", vec2(40.0, 0.0)),
    ] {
        for hide in [false, true] {
            let from = h.rect(key).center();
            h.frame(vec![Event::PointerMoved(from), press(from, true)]);
            h.frame(vec![Event::PointerMoved(from + by)]);
            h.frame(vec![]);
            assert_ne!(h.rect(key).center(), from, "{key}");
            let mut actions = if hide {
                h.editor.run_command("window.animation").unwrap();
                h.editor.rects.clear();
                let mut actions = h.frame(vec![]);
                assert!(!h.editor.rects.contains_key("vfx:curve"));
                h.editor.run_command("window.vfx").unwrap();
                actions.extend(h.frame(vec![]));
                actions
            } else {
                h.frame(vec![Event::WindowFocused(false)])
            };
            actions.extend(h.frame(vec![Event::PointerMoved(from + 2.0 * by)]));
            actions.extend(h.frame(vec![press(from + 2.0 * by, false)]));
            actions.extend(h.frame(vec![]));
            assert!(
                actions.is_empty(),
                "{key} hide {hide}: {} actions",
                actions.len()
            );
            assert!(
                h.rect(key).center().distance(from) < 0.5,
                "{key} hide {hide}"
            );
        }
    }
    // Nothing happens: nothing is drawn.
    h.frame(vec![Event::PointerMoved(pos2(5.0, 5.0))]);
    h.frame(vec![]);
    h.editor.panels.mark_drawn();
    for _ in 0..30 {
        assert!(h.frame(vec![]).is_empty());
    }
    assert!(["vfx", "vfx_list"]
        .iter()
        .all(|name| !h.editor.panels.stale(name)));
}

#[test]
fn shader_check_runs_in_the_background_and_marks_the_error_line() {
    let start = package("shader-lab");
    let mut h = Harness::new(start.clone(), "window.inspector");
    h.editor.open_material("scanner");
    h.frame(vec![]);
    h.frame(vec![]);
    assert_eq!(h.editor.shader_under_edit().as_deref(), Some("scan"));
    assert!(h.editor.rects.contains_key("shader:source"));
    // Valid as authored.
    h.click("shader:check");
    for _ in 0..600 {
        if h.editor.tuning.shader.job.is_none() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
        h.frame(vec![]);
    }
    let checked = h
        .editor
        .tuning
        .shader
        .checked
        .clone()
        .expect("check finished");
    assert_eq!(checked.state, "finished");
    assert!(checked.issues.is_empty(), "{:?}", checked.issues);
    assert_eq!(h.editor.last_job.as_ref().unwrap()["kind"], "shader_check");
    // Break line 3 (an undefined name), check again: line 3 is reported and marked.
    let broken = h
        .editor
        .tuning
        .shader
        .draft
        .replacen("smoothstep", "smoothstepp", 1);
    h.editor.tuning.shader.draft = broken.clone();
    h.frame(vec![]);
    h.editor.run_command("shader.check").unwrap();
    assert!(
        h.editor.run_command("shader.check").is_err(),
        "one check at a time"
    );
    for _ in 0..600 {
        if h.editor.tuning.shader.job.is_none() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
        h.frame(vec![]);
    }
    h.frame(vec![]);
    let issue = h.editor.tuning.shader.checked.as_ref().unwrap().issues[0].clone();
    assert_eq!(issue.line, Some(3), "{issue:?}");
    assert!(
        issue.message.starts_with("line 3, column"),
        "{}",
        issue.message
    );
    assert!(h.editor.rects.contains_key("shader:issue"));
    // Apply the broken source: the commit is refused with the same line.
    let actions = h.click("shader:apply");
    let actions = super::coalesce(actions);
    let [Action::Write {
        request: Request::Apply { edits, .. },
        ..
    }] = actions.as_slice()
    else {
        panic!("expected one write");
    };
    let refused = h
        .store
        .execute(Request::Apply {
            expected_rev: None,
            edits: edits.clone(),
        })
        .unwrap_err();
    assert!(format!("{refused:#}").contains("line 3"), "{refused:#}");
    // A valid change applies like the ACL verb.
    let fixed = broken
        .replacen("smoothstepp", "smoothstep", 1)
        .replacen("0.65", "0.6", 1);
    h.editor.tuning.shader.draft = fixed.clone();
    h.frame(vec![]);
    let actions = h.click("shader:apply");
    let applied = h.commit(actions);
    assert_eq!(
        applied,
        acl(
            &start,
            &format!(
                "shader scan source {}",
                serde_json::to_string(&fixed).unwrap()
            )
        )
    );
    // The buttons follow the draft: nothing to apply or revert, then an edit and its way back.
    h.frame(vec![]);
    assert!(h.click("shader:apply").is_empty());
    assert!(h.click("shader:revert").is_empty());
    h.editor.tuning.shader.draft = format!("// mine\n{fixed}");
    h.frame(vec![]);
    h.editor.previewing = true;
    h.frame(vec![]);
    assert!(h.click("shader:apply").is_empty(), "not while playing");
    h.editor.previewing = false;
    h.frame(vec![]);
    assert!(h.click("shader:revert").is_empty());
    assert_eq!(h.editor.tuning.shader.draft, fixed);
    // Cancel: a running check stops (or finishes) and is never left behind.
    h.editor.run_command("shader.check").unwrap();
    h.editor.run_command("shader.cancel_check").unwrap();
    for _ in 0..600 {
        if h.editor.tuning.shader.job.is_none() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
        h.frame(vec![]);
    }
    assert!(h.editor.tuning.shader.job.is_none());
    // R8 F5: source the person typed is never replaced by an agent's shader.draft.
    let typed = format!(
        "{fixed}
// typed"
    );
    h.editor.tuning.shader.draft = typed.clone();
    let agent = serde_json::to_string(&format!(
        "{fixed}
// agent"
    ))
    .unwrap();
    for refused in [
        h.editor.remote_command("shader.draft", Some(&agent)),
        h.editor.run_command_with("shader.draft", Some(&agent)),
    ] {
        let response = axiom_core::error_response(&refused.err().expect("refused"));
        assert_eq!(
            response["diagnostics"][0]["code"], "editor_dirty",
            "{response}"
        );
    }
    assert_eq!(h.editor.tuning.shader.draft, typed);
    // R8 F5 (recheck): an agent may check the typed source, and cancel that check; both
    // read the draft and never replace it.
    h.editor.remote_command("shader.check", None).unwrap();
    for _ in 0..600 {
        if h.editor.tuning.shader.job.is_none() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
        h.frame(vec![]);
    }
    let checked = h.editor.tuning.shader.checked.as_ref().expect("checked");
    assert_eq!(checked.source, typed, "the person's draft was checked");
    h.editor.remote_command("shader.check", None).unwrap();
    if let Err(e) = h.editor.remote_command("shader.cancel_check", None) {
        // Only when the check already finished.
        assert!(
            format!("{e:#}").contains("no shader check is running"),
            "{e:#}"
        );
    }
    for _ in 0..600 {
        if h.editor.tuning.shader.job.is_none() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
        h.frame(vec![]);
    }
    assert_eq!(h.editor.tuning.shader.draft, typed);
    // Nothing typed: the agent sets a draft, and may replace its own draft again.
    h.editor.tuning.shader.draft = h.editor.tuning.shader.base.clone();
    h.editor
        .remote_command("shader.draft", Some(&agent))
        .unwrap();
    let again = serde_json::to_string(&format!(
        "{fixed}
// agent 2"
    ))
    .unwrap();
    h.editor
        .remote_command("shader.draft", Some(&again))
        .unwrap();
    assert!(h.editor.tuning.shader.draft.ends_with("// agent 2"));
}

#[test]
fn a_vfx_click_is_for_the_emitter_it_was_aimed_at() {
    let start = package("effects-tour");
    let ids = start.resources["vfx.library"]["emitters"]
        .as_object()
        .unwrap();
    let ids: Vec<String> = ids.keys().take(4).cloned().collect();
    // An earlier emitter goes before the button is up: the row moved, the emitter is the same.
    let mut h = Harness::sized(start.clone(), "window.vfx", vec2(1700.0, 2000.0));
    h.editor
        .run_command_with("vfx.select", Some(&ids[3]))
        .unwrap();
    h.frame(vec![]);
    let at = h.rect(&format!("vfx:emitter:{}", ids[2])).center();
    h.frame(vec![Event::PointerMoved(at)]);
    h.frame(vec![press(at, true)]);
    let mut world = start.clone();
    let library = world.resources.get_mut("vfx.library").unwrap();
    library["emitters"].as_object_mut().unwrap().remove(&ids[0]);
    h.editor.update(2, world, true);
    h.frame(vec![press(at, false)]);
    assert_eq!(h.editor.tuning.vfx.selected.as_ref(), Some(&ids[2]));
    // Remove key was pressed for the emitter shown then.
    let mut h = Harness::sized(start, "window.vfx", vec2(1700.0, 2000.0));
    for id in ["fx/01-cpu", &ids[3]] {
        h.editor.run_command_with("vfx.select", Some(id)).unwrap();
        h.frame(vec![]);
        for _ in 0..2 {
            let actions = h.click("vfx:key_add");
            h.commit(actions);
            h.frame(vec![]);
        }
    }
    let at = h.rect("vfx:key_remove").center();
    h.frame(vec![Event::PointerMoved(at)]);
    h.frame(vec![press(at, true)]);
    h.editor
        .run_command_with("vfx.select", Some("fx/01-cpu"))
        .unwrap();
    h.frame(vec![]);
    assert_eq!(h.rect("vfx:key_remove").center(), at);
    let mut actions = h.frame(vec![press(at, false)]);
    actions.extend(h.frame(vec![]));
    assert!(actions.is_empty(), "{} writes", actions.len());
    let actions = h.click("vfx:key_remove");
    h.commit(actions);
}

/// Writes `input_map*.png` and `world*.png` to `AXIOM_PANEL_PNG`.
#[test]
fn the_input_map_and_the_world_tab_are_drawn() {
    let town = package("axiom-town");
    let clash = acl(&town, "input button attack KeyE");
    let bright = acl(&town, "post bloom on\npost ssao on");
    for (name, world, tab, size) in [
        ("input_map", &clash, "window.input_map", [1280, 1500]),
        ("input_map_narrow", &clash, "window.input_map", [896, 1500]),
        ("world", &bright, "window.world", [1280, 768]),
        ("world_post", &bright, "window.world", [1280, 768]),
    ] {
        let mut h = Harness::sized(world.clone(), tab, vec2(size[0] as f32, size[1] as f32));
        if name == "input_map" {
            h.editor.input_capture_command(Some("orbit-")).unwrap();
        }
        if name == "world_post" {
            let over = h.editor.panels.rect_of("world", "scroll").center();
            let wheel = Event::MouseWheel {
                unit: ui_shell::MouseWheelUnit::Point,
                delta: vec2(0.0, -9999.0),
                modifiers: Modifiers::NONE,
            };
            for _ in 0..3 {
                h.frame(vec![Event::PointerMoved(over), wheel.clone()]);
            }
            h.frame(vec![]);
            // Down to the last one.
            let place = |id| h.editor.panels.rect_of("world", id);
            assert!(place("scroll").contains_rect(place("ssao_power_n")));
        }
        let picture = super::panel::testing::picture(&mut h.editor, &h.runtime, name, size);
        assert!(!h.editor.error, "{name}: {}", h.editor.status);
        let Some(pixels) = picture else { return };
        assert!(pixels.chunks(4).any(|p| p[..3] != pixels[..3]), "{name}");
    }
}
