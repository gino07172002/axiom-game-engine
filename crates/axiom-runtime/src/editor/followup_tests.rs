//! Editor follow-ups driven by real input: readable diff lines (Proposals / History),
//! the Shader source card at 1366×768, the Tags summary row, prefab override markers with
//! Revert / Apply to Prefab (compared with ACL `prefab revert|apply`) and the scale of the Game
//! tab's HUD.
use super::{Action, Dock, Editor};
use crate::ui_shell;
use crate::ui_shell::{vec2, Event, Modifiers, PointerButton, Pos2, Rect};
use crate::world::WorldRuntime;
use axiom_core::{Request, Store, World};
use serde_json::json;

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

fn press(at: Pos2, button: PointerButton, pressed: bool) -> Event {
    Event::PointerButton {
        pos: at,
        button,
        pressed,
        modifiers: Modifiers::NONE,
    }
}

struct Harness {
    ctx: ui_shell::Context,
    editor: Editor,
    runtime: WorldRuntime,
    store: Store,
    screen: ui_shell::Vec2,
    time: f64,
}

impl Harness {
    fn new(world: World, screen: ui_shell::Vec2) -> Self {
        let registry = crate::installed_registry();
        let runtime = WorldRuntime::new(world.clone(), 1, crate::installed_registry()).unwrap();
        let mut editor = Editor::new(world.clone(), 1, None);
        editor.set_component_hints(&registry.authoring);
        let ctx = ui_shell::Context::default();
        Self {
            ctx,
            editor,
            runtime,
            store: Store::memory_with(registry.authoring, world).unwrap(),
            screen,
            time: 0.0,
        }
    }
    fn frame_out(&mut self, events: Vec<Event>) -> (Vec<Action>, ui_shell::Output) {
        self.time += 1.0 / 60.0;
        let mut actions = vec![];
        let (editor, runtime) = (&mut self.editor, &self.runtime);
        let out = self.ctx.run(
            ui_shell::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, self.screen)),
                time: Some(self.time),
                events,
                ..Default::default()
            },
            |ctx| actions = editor.draw(ctx, runtime),
        );
        (actions, out)
    }
    fn frame(&mut self, events: Vec<Event>) -> Vec<Action> {
        self.frame_out(events).0
    }
    #[track_caller]
    fn rect(&self, key: &str) -> Rect {
        *self.editor.rects.get(key).unwrap_or_else(|| {
            let mut keys: Vec<_> = self.editor.rects.keys().collect();
            keys.sort();
            panic!("{key} not drawn; have {keys:?}")
        })
    }
    fn click_with(&mut self, key: &str, button: PointerButton) -> Vec<Action> {
        let at = self.rect(key).center();
        let mut actions = self.frame(vec![Event::PointerMoved(at)]);
        actions.extend(self.frame(vec![press(at, button, true)]));
        actions.extend(self.frame(vec![press(at, button, false)]));
        actions.extend(self.frame(vec![]));
        actions
    }
    fn click(&mut self, key: &str) -> Vec<Action> {
        self.click_with(key, PointerButton::Primary)
    }
    /// Picks `label` in the menu a panel opened.
    fn pick(&mut self, label: &str) -> Vec<Action> {
        let size = [self.screen.x as u32, self.screen.y as u32];
        let mut bars = super::bars::drive::Driver::sized(&self.editor, size, 1.0);
        assert!(bars.open_panel_menu(&mut self.editor), "no menu");
        let mut actions = bars.pick_open(&mut self.editor, label);
        actions.extend(self.frame(vec![]));
        actions
    }
    /// Commits the single write in `actions` like the host; returns the new world.
    #[track_caller]
    fn commit(&mut self, actions: Vec<Action>) -> World {
        let actions = super::coalesce(actions);
        let [Action::Write {
            request: Request::Apply { edits, .. },
            ..
        }] = actions.as_slice()
        else {
            panic!(
                "expected exactly one write, got {}; status {:?}",
                actions.len(),
                self.editor.status
            );
        };
        self.store
            .execute(Request::Apply {
                expected_rev: None,
                edits: edits.clone(),
            })
            .unwrap();
        let (rev, world) = self.store.current().unwrap();
        self.editor.update(rev, world.clone(), true);
        self.frame(vec![]);
        self.frame(vec![]);
        world
    }
}

#[test]
fn proposals_and_history_show_readable_paths_and_order_summaries() {
    let mut h = Harness::new(package("editor-lab"), vec2(1366.0, 768.0));
    let diff = json!({"total_changes":3,"truncated":false,"changes":[
        {"kind":"changed","path":"/entities/@stage~1crate/components/core.transform/position/0","before":4,"after":6},
        {"kind":"order","path":"/entities#order","before":["stage/crate","stage/rack","floor"],"after":["floor","stage/crate"]},
        {"kind":"removed","path":"/entities/@stage~1rack"}
    ]});
    h.editor.set_proposals(
        (1, 1),
        &json!([{"id":1,"base_rev":1,"note":"move the crate","diff":diff.clone()}]),
    );
    h.editor.set_history_diff(2, diff.clone());
    let expected = [
        "~ stage/crate · core.transform/position[0]: 4 → 6",
        "↕ entities order: moved stage/crate (2 items)",
        "- stage/rack",
    ];
    assert_eq!(h.editor.proposal_lines, [expected]);
    assert_eq!(h.editor.history_lines, expected);
    // The panels draw the readable lines; nothing escaped or fingerprinted is shown.
    h.editor.show_dock(Dock::Proposals);
    h.frame(vec![]);
    h.frame(vec![]);
    for line in expected {
        let shown = h.editor.panels.says("proposals", line);
        assert!(shown, "Proposals shows {line:?}");
    }
    h.editor.show_dock(Dock::History);
    h.frame(vec![]);
    h.frame(vec![]);
    let shown = h.editor.panels.says("history", expected[0]);
    assert!(shown, "History shows the readable path");
}

#[test]
fn shader_card_fits_the_inspector_at_1366x768() {
    let mut h = Harness::new(package("shader-lab"), vec2(1366.0, 768.0));
    h.editor.run_command("window.inspector").unwrap();
    h.editor.open_material("scanner");
    h.frame(vec![]);
    h.frame(vec![]);
    // A long source line and a long error (as a failed check reports them).
    let long_line = format!("// {}\n", "wide ".repeat(60));
    let draft = format!("{long_line}{}", h.editor.tuning.shader.draft);
    h.editor.tuning.shader.draft = draft.clone();
    h.editor.tuning.shader.checked = Some(super::shader_editor::Checked {
        source: draft,
        issues: vec![super::shader_editor::Issue {
            line: Some(3),
            column: Some(18),
            message: format!(
                "line 3, column 18: no definition in scope for identifier: `{}`",
                "smoothstepp_".repeat(12)
            ),
        }],
        elapsed_ms: 0.7,
        state: "finished",
    });
    for _ in 0..3 {
        h.frame(vec![]);
    }
    let panel_right = h.rect("panel:more:inspector").right() + 12.0;
    let mut below = 0.0;
    for key in [
        "form:/tint/0",
        "shader:check",
        "shader:issue",
        "shader:source",
    ] {
        let r = h.rect(key);
        assert!(
            r.right() <= panel_right && r.bottom() <= 768.0,
            "{key} {r:?} outside the Inspector ({panel_right})"
        );
        assert!(r.top() >= below, "{key} {r:?} is over what is above it");
        below = r.bottom();
    }
    // The error wraps onto several lines, and there is still room for the code.
    assert!(h.rect("shader:issue").height() > 20.0);
    assert!(h.rect("shader:source").height() > 120.0);
}

#[test]
fn tags_summary_row_opens_the_chip_editor() {
    let start = acl(&package("editor-lab"), "tag stage/crate +cargo +heavy");
    let mut h = Harness::new(start.clone(), vec2(1366.0, 768.0));
    h.editor.select(Some("stage/crate".into()));
    h.frame(vec![]);
    h.frame(vec![]);
    assert!(h.editor.panels.says("inspector", "Tags (2)"));
    assert!(h.editor.panels.says("inspector", "cargo, heavy"));
    let input = "form:/tags/add";
    assert!(!h.editor.rects.contains_key(input), "collapsed");
    h.click("form:own:tags");
    assert!(h.editor.tag_ui.expanded);
    let remove = h.click("tag:remove:heavy");
    let after = h.commit(remove);
    assert_eq!(after, acl(&start, "tag stage/crate -heavy"));
    h.frame(vec![]);
    assert!(h.editor.panels.says("inspector", "Tags (1)"));
    // Collapses again; `object.tag` without a tag opens it.
    h.click("form:own:tags");
    assert!(!h.editor.tag_ui.expanded);
    h.editor.run_command("object.tag").unwrap();
    assert!(h.editor.tag_ui.expanded);
}

#[test]
fn prefab_override_markers_revert_and_apply_like_acl() {
    // lamp-1 overrides its position (authored) and nav.blocker/half (set here).
    let start = acl(
        &package("axiom-town"),
        "set plaza/lamp-1 nav.blocker/half [0.3,0.3]",
    );
    let mut h = Harness::new(start.clone(), vec2(1700.0, 1100.0));
    h.editor.run_command("window.inspector").unwrap();
    h.editor.select(Some("plaza/lamp-1".into()));
    h.frame(vec![]);
    h.frame(vec![]);
    // Transform: position is an override, rotation / scale are inherited.
    assert!(h.editor.rects.contains_key("override:/position"));
    assert!(!h.editor.rects.contains_key("override:/rotation"));
    assert!(!h.editor.rects.contains_key("override:/scale"));
    // The sets are built per revision and selection, not per frame.
    let builds = h.editor.overrides.builds;
    for _ in 0..5 {
        h.frame(vec![]);
    }
    assert_eq!(h.editor.overrides.builds, builds);
    // Open nav.blocker: `half` is marked; render.mesh (inherited) has no marker.
    h.click("component:render.mesh");
    assert!(
        !h.editor
            .rects
            .keys()
            .any(|k| k.starts_with("override:/parts")),
        "inherited fields look normal"
    );
    h.click("component:nav.blocker");
    assert!(h.editor.rects.contains_key("override:/half"));
    // Right-click ▸ Apply to Prefab = ACL prefab apply.
    h.click_with("override:/half", PointerButton::Secondary);
    let actions = h.pick("Apply to Prefab");
    let after = h.commit(actions);
    let expected = acl(&start, "prefab apply plaza/lamp-1 nav.blocker/half");
    assert_eq!(after, expected);
    assert_eq!(
        after.prefabs["lamp"].components["nav.blocker"]["half"],
        json!([0.3, 0.3])
    );
    assert!(
        !h.editor.rects.contains_key("override:/half"),
        "no longer overridden"
    );
    // Transform position ▸ Revert to Prefab = ACL prefab revert.
    h.click_with("override:/position", PointerButton::Secondary);
    let actions = h.pick("Revert to Prefab");
    let after = h.commit(actions);
    assert_eq!(
        after,
        acl(
            &expected,
            "prefab revert plaza/lamp-1 core.transform/position"
        )
    );
    assert!(!after
        .entity("plaza/lamp-1")
        .unwrap()
        .components
        .contains_key("core.transform"));
    assert!(!h.editor.rects.contains_key("override:/position"));
    // Commands: the same ops (bridge path); errors are reported, not ignored.
    h.editor.select(Some("plaza/lamp-2".into()));
    h.frame(vec![]);
    let actions = h
        .editor
        .run_command_with("prefab.revert", Some("core.transform/position"))
        .unwrap();
    let after = h.commit(actions);
    assert_eq!(
        after,
        acl(
            &acl(
                &expected,
                "prefab revert plaza/lamp-1 core.transform/position"
            ),
            "prefab revert plaza/lamp-2 core.transform/position"
        )
    );
    assert!(h
        .editor
        .run_command_with("prefab.apply", Some("core.transform/position"))
        .is_err());
    h.editor.extra.insert("plaza/lamp-3".into());
    assert_eq!(
        h.editor.command_blocked("prefab.apply"),
        Some("Apply to Prefab takes one selected object")
    );
}

#[test]
fn prefab_commands_are_blocked_during_play_and_without_selection() {
    let mut h = Harness::new(package("axiom-town"), vec2(1366.0, 768.0));
    assert_eq!(
        h.editor.command_blocked("prefab.revert"),
        Some("nothing selected")
    );
    h.editor.select(Some("plaza/lamp-1".into()));
    h.frame(vec![]);
    assert_eq!(h.editor.command_blocked("prefab.revert"), None);
    h.editor.previewing = true;
    assert!(h
        .editor
        .command_blocked("prefab.apply")
        .is_some_and(|r| r.contains("stop Play")));
}

#[test]
fn the_scale_of_the_game_tabs_hud_has_bounds() {
    let window = vec2(1280.0, 720.0);
    assert_eq!(super::game::hud_scale(vec2(640.0, 360.0), window), 0.5);
    // Bounds: a full-window game area is 1×; a tiny one stops at the minimum.
    assert_eq!(super::game::hud_scale(window, window), 1.0);
    assert_eq!(
        super::game::hud_scale(vec2(50.0, 30.0), window),
        super::game::HUD_SCALE_MIN
    );
    assert_eq!(
        super::game::hud_scale(vec2(640.0, 360.0), vec2(0.0, 0.0)),
        1.0
    );
}

/// Recorded widgets in the Inspector that end past the right edge of
/// its content (the "…" panel button's right; cards end there too), as (what, right, edge).
fn inspector_overflow(h: &Harness) -> Vec<(String, f32, f32)> {
    let more = h.rect("panel:more:inspector");
    let edge = more.right() + 0.5;
    // Below the tab strip, above the status bar (the Inspector is the rightmost dock).
    let rows = more.bottom()..h.screen.y - 30.0;
    let widgets = h.editor.rects.iter().filter_map(|(key, r)| {
        let inspector = ["form:", "component:", "behavior:", "override:"]
            .iter()
            .any(|p| key.starts_with(p));
        (inspector && rows.contains(&r.top()) && r.right() > edge)
            .then(|| (key.clone(), r.right(), edge))
    });
    widgets.collect()
}

#[test]
fn material_tint_and_form_colour_rows_fit_the_inspector_at_1366x768() {
    let mut h = Harness::new(package("effects-tour"), vec2(1366.0, 768.0));
    h.editor.run_command("window.inspector").unwrap();
    h.editor.select(Some("mat/01-pbr/plinth".into()));
    h.frame(vec![]);
    h.frame(vec![]);
    h.editor.open_material("plinth");
    h.frame(vec![]);
    h.frame(vec![]);
    assert!(h.editor.rects.contains_key("form:/tint/3"));
    assert_eq!(inspector_overflow(&h), vec![]);
    // Component forms: colour rows inside array items, vectors, numbers.
    let mut h = Harness::new(package("axiom-town"), vec2(1366.0, 768.0));
    h.editor.run_command("window.inspector").unwrap();
    for (id, components) in [
        ("plaza/lamp-1", &["render.mesh", "nav.blocker"][..]),
        ("plaza/bench-east", &["render.mesh"][..]),
    ] {
        h.editor.select(Some(id.into()));
        h.frame(vec![]);
        h.frame(vec![]);
        for component in components {
            h.editor.open_component_after = Some((*component).to_owned());
            h.editor.select(Some(id.into()));
            h.frame(vec![]);
            h.frame(vec![]);
            // Scrolled to the open component, as `open component:ID` does.
            h.editor.scroll_component = true;
            // (The scroll animates over a few frames.)
            for _ in 0..30 {
                h.frame(vec![]);
            }
            h.frame(vec![]);
            let shown = h
                .editor
                .rects
                .iter()
                .filter(|(k, r)| k.starts_with("form:/") && (110.0..730.0).contains(&r.top()));
            let shown: Vec<_> = shown.collect();
            assert!(!shown.is_empty(), "{id} {component}: the form is on screen");
            if *component == "render.mesh" {
                assert!(
                    shown.iter().any(|(k, _)| *k == "form:/parts/0/color/0"),
                    "{id}: a colour row inside the parts array is checked"
                );
            }
            assert_eq!(inspector_overflow(&h), vec![], "{id} {component}");
        }
    }
}

/// Axiom Town with lamp-1's render.mesh parts overridden: only item 1's color differs.
fn lamp_with_blue_part() -> World {
    acl(
        &package("axiom-town"),
        r#"set plaza/lamp-1 render.mesh/parts [{"transform":{"position":[0,1.4,0],"scale":[0.12,2.8,0.12]},"color":[0.16,0.17,0.2]},{"transform":{"position":[0,2.9,0],"scale":[0.42,0.32,0.42]},"color":[0.2,0.6,1],"emission":1.6}]"#,
    )
}

fn open_lamp_mesh(start: &World) -> Harness {
    let mut h = Harness::new(start.clone(), vec2(1700.0, 1600.0));
    h.editor.run_command("window.inspector").unwrap();
    h.editor.open_component_after = Some("render.mesh".into());
    h.editor.select(Some("plaza/lamp-1".into()));
    h.frame(vec![]);
    h.frame(vec![]);
    h.frame(vec![]);
    h
}

#[test]
fn override_markers_inside_arrays_revert_and_apply_one_value_like_acl() {
    let start = lamp_with_blue_part();
    let mut h = open_lamp_mesh(&start);
    // The array (whole override), the item holding the difference and the differing value
    // are marked; values equal to the prefab's are not.
    for key in [
        "override:/parts",
        "override:/parts/1",
        "override:/parts/1/color",
    ] {
        assert!(h.editor.rects.contains_key(key), "{key}");
    }
    for key in [
        "override:/parts/0",
        "override:/parts/0/color",
        "override:/parts/1/emission",
    ] {
        assert!(!h.editor.rects.contains_key(key), "{key}");
    }
    // Revert this value: the array equals the prefab's again, so the override goes.
    h.click_with("override:/parts/1/color", PointerButton::Secondary);
    let actions = h.pick("Revert to Prefab");
    let after = h.commit(actions);
    assert_eq!(
        after,
        acl(
            &start,
            "prefab revert plaza/lamp-1 render.mesh/parts/1/color"
        )
    );
    assert!(!after
        .entity("plaza/lamp-1")
        .unwrap()
        .components
        .contains_key("render.mesh"));
    assert!(!h.editor.rects.contains_key("override:/parts/1/color"));
    // Apply this value: the prefab's part 1 turns blue for every lamp.
    let mut h = open_lamp_mesh(&start);
    h.click_with("override:/parts/1/color", PointerButton::Secondary);
    let actions = h.pick("Apply to Prefab");
    let after = h.commit(actions);
    assert_eq!(
        after,
        acl(
            &start,
            "prefab apply plaza/lamp-1 render.mesh/parts/1/color"
        )
    );
    assert_eq!(
        after.prefabs["lamp"].components["render.mesh"]["parts"][1]["color"],
        json!([0.2, 0.6, 1])
    );
    // Whole array from an item's menu = ACL on the array.
    let mut h = open_lamp_mesh(&start);
    h.click_with("override:/parts/1", PointerButton::Secondary);
    let actions = h.pick("Revert Whole Array");
    assert_eq!(
        h.commit(actions),
        acl(&start, "prefab revert plaza/lamp-1 render.mesh/parts")
    );
}

#[test]
fn json_mode_marks_overridden_keys_and_reverts_like_acl() {
    let start = acl(
        &lamp_with_blue_part(),
        "set plaza/lamp-1 nav.blocker/half [0.3,0.3]",
    );
    let mut h = open_lamp_mesh(&start);
    h.editor.draft.as_mut().unwrap().json_mode = true;
    h.frame(vec![]);
    h.frame(vec![]);
    // Each of them is marked beside its line.
    let marked = |h: &mut Harness| -> Vec<(String, axiom_ui::TypedValue)> {
        let json = h.editor.draft.as_ref().unwrap().json.clone();
        let Some(axiom_ui::TypedValue::List(marks)) =
            h.editor.panels.state("inspector", "json_marks")
        else {
            panic!("no marks");
        };
        let of = |mark| match mark {
            axiom_ui::TypedValue::Record(mark) => {
                let line = mark["line"].as_f64().unwrap() as usize;
                let line = json.lines().nth(line).unwrap().trim();
                (line.to_owned(), mark["color"].clone())
            }
            other => panic!("{other:?}"),
        };
        marks.into_iter().map(of).collect()
    };
    let marks = marked(&mut h);
    let keys: Vec<&str> = marks.iter().map(|(line, _)| &**line).collect();
    assert_eq!(keys, ["\"parts\": [", "{", "\"color\": ["]);
    assert_ne!(marks[0].1, marks[1].1, "what only holds one is paler");
    // The overridden keys are listed above the text.
    let text = h.rect("inspector:json");
    let row = h.rect("override:/parts/1/color");
    assert!(row.bottom() <= text.top());
    assert!(h.editor.rects.contains_key("override:/parts"));
    assert!(!h.editor.rects.contains_key("override:/parts/0"));
    // Right-click ▸ Revert to Prefab = the ACL verb.
    h.click_with("override:/parts/1/color", PointerButton::Secondary);
    let actions = h.pick("Revert to Prefab");
    assert_eq!(
        h.commit(actions),
        acl(
            &start,
            "prefab revert plaza/lamp-1 render.mesh/parts/1/color"
        )
    );
    // An edited (unapplied) JSON draft shows no markers: they describe the committed value.
    h.editor.open_component_after = Some("nav.blocker".into());
    h.editor.select(Some("plaza/lamp-1".into()));
    h.editor.draft.as_mut().unwrap().json_mode = true;
    h.frame(vec![]);
    h.frame(vec![]);
    assert!(h.editor.rects.contains_key("override:/half"));
    let marks = marked(&mut h);
    let keys: Vec<&str> = marks.iter().map(|(line, _)| &**line).collect();
    assert_eq!(keys, ["\"half\": [", "0.3,", "0.3"]);
    // A bar beside each of the three: between the numbers of the lines and the text.
    let size = [1728, 1600];
    h.screen = vec2(1728.0, 1600.0);
    h.frame(vec![]);
    h.frame(vec![]);
    let text = h.rect("inspector:json");
    let picture =
        super::panel::testing::picture(&mut h.editor, &h.runtime, "inspector-marks", size);
    if let Some(pixels) = picture {
        let ink = super::theme::PREFAB;
        let bars = (text.top() as usize..text.bottom() as usize).filter(|y| {
            let row = &pixels[y * size[0] as usize * 4..][..size[0] as usize * 4];
            let beside = &row[text.left() as usize * 4..(text.left() as usize + 50) * 4];
            let marked = |p: &&[u8; 4]| [p[2], p[1], p[0]] == [ink.r(), ink.g(), ink.b()];
            beside.as_chunks::<4>().0.iter().filter(marked).count() >= 2
        });
        let high = bars.count();
        assert!((40..75).contains(&high), "{high}");
    }
    let draft = h.editor.draft.as_mut().unwrap();
    draft.json.push(' ');
    draft.component_dirty = true;
    h.frame(vec![]);
    assert!(!h.editor.rects.contains_key("override:/half"));
    assert!(marked(&mut h).is_empty());
}
