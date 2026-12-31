//! The list tabs driven by real input: Problems, History, Proposals, Scenarios, Changes, Agent.
use super::panel_tests::Harness;
use super::Action;
use axiom_core::World;
use egui::{Event, Pos2};
use serde_json::{json, Value};

fn lab() -> World {
    let lab = include_str!("../../../../content/editor-lab/world.json");
    serde_json::from_str(lab).unwrap()
}

fn open(tab: &str) -> Harness {
    let mut h = Harness::with(lab(), &format!("window.{tab}"));
    h.alone(tab);
    h
}

fn click(h: &mut Harness, key: &str) -> Vec<Action> {
    let at = h.at(key);
    click_at(h, at)
}

fn click_at(h: &mut Harness, at: Pos2) -> Vec<Action> {
    let button = |pressed| Event::PointerButton {
        pos: at,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: Default::default(),
    };
    let mut actions = h.run(vec![Event::PointerMoved(at)]);
    for pressed in [true, false] {
        actions.extend(h.run(vec![button(pressed)]));
    }
    actions.extend(h.run(vec![]));
    actions
}

fn idle(h: &mut Harness, tab: &str) {
    for _ in 0..3 {
        h.frame();
    }
    h.editor.panels.mark_drawn();
    let builds = h.editor.lists.builds;
    for _ in 0..20 {
        h.frame();
    }
    assert_eq!(h.editor.lists.builds, builds, "{tab}: lines made anew");
    assert!(!h.editor.panels.stale(tab), "{tab}: drawn anew");
}

fn revisions(count: i64) -> Value {
    let row = |rev: i64| {
        json!({"rev": rev, "reason": format!("edit {rev}\nmore"), "author": "human",
            "proposal": null, "created_at": "2026-12-24 10:11:12"})
    };
    Value::Array((1..=count).rev().map(row).collect())
}

fn proposal(id: i64, base: i64) -> Value {
    json!({"id": id, "base_rev": base, "note": "move it", "diff": {"total_changes": 1,
        "truncated": false, "changes": [{"kind": "changed", "path": "/entities/@stage~1crate/label",
            "before": "a", "after": "b"}]}})
}

/// Machines and the story are open at first, the rules are not; a click on a heading folds it.
#[test]
fn the_overview_of_the_graphs_folds() {
    let mut world = lab();
    let mut put = |name: &str, value: Value| world.resources.insert(name.into(), value);
    put(
        "fsm.machines",
        json!({"machines": {"guard": {"initial": "idle",
            "states": {"idle": {}, "run": {"action": {"kind": "patrol"}}},
            "transitions": [{"from": "*", "to": "run", "when": {"kind": "chance", "per_tick": 0.5}}]}}}),
    );
    put(
        "narrative.graph",
        json!({"start": "a", "nodes": [{"id": "a", "speaker": "Ann", "text": "Hi", "ending": "good",
            "choices": [{"id": "go", "next": "b"}]}]}),
    );
    put(
        "behavior.program",
        json!({"rules": [{"id": "r1", "event": "hit"}]}),
    );
    let mut h = open("graphs");
    h.editor.world = std::sync::Arc::new(world);
    h.editor.world_version += 1;
    h.frame();
    click(&mut h, "graph:view:Overview");
    h.frame();
    h.frame();
    let says = |h: &Harness| h.editor.lists.lines("overview").join("\n");
    let all = says(&h);
    for part in [
        "fsm · guard",
        "▶ idle  [stop]",
        "──chance 0.5──▶ run",
        "  run  [patrol]",
        "▶ a  Ann: Hi  end: good",
        "── go ──▶ b",
        "behavior.program rules",
    ] {
        assert!(all.contains(part), "{part} in {all}");
    }
    // The state a transition from anywhere leads to has none to itself.
    assert_eq!(all.matches("chance").count(), 1);
    assert!(!all.contains("r1"));
    click(&mut h, "overview:behavior.program rules");
    assert!(says(&h).contains("r1  on hit"));
    click(&mut h, "overview:fsm · guard");
    assert!(says(&h).contains("fsm · guard") && !says(&h).contains("idle"));
    click(&mut h, "overview:fsm · guard");
    assert!(says(&h).contains("idle"));
    idle(&mut h, "graph_overview");
    super::panel::testing::picture(&mut h.editor, &h.runtime, "graph_overview", [1408, 896]);
}

/// A world without any says so, there and in the UI Editor.
#[test]
fn a_tab_with_nothing_to_show_says_why() {
    let mut h = open("graphs");
    let world = std::sync::Arc::make_mut(&mut h.editor.world);
    for name in [
        "fsm.machines",
        "narrative.graph",
        "behavior.program",
        "ui.document",
    ] {
        world.resources.remove(name);
    }
    h.editor.world_version += 1;
    h.frame();
    click(&mut h, "graph:view:Overview");
    h.frame();
    h.frame();
    assert!(h.editor.lists.lines("overview").is_empty());
    let none = "No fsm.machines, narrative.graph or behavior.program in this world.";
    assert!(h.editor.panels.says("graph_overview", none));
    h.editor.run_command("window.ui_editor").unwrap();
    h.alone("ui_editor");
    h.frame();
    h.frame();
    let none = "This world has no ui.document. World › Create Resource… ui.document (it needs behavior.program).";
    assert!(h.editor.panels.says("note", none));
}

#[test]
fn a_problem_selects_its_object_and_declares_its_event() {
    let mut h = open("problems");
    let message = "stage/gate emits door_bump, which behavior.program does not declare";
    h.editor.problems = vec![
        json!({"code": "bad", "path": "/entities/@stage~1crate/label", "message": "too long"}),
        json!({"code": "worse", "path": "/resources/x", "message": message}),
    ];
    h.frame();
    h.frame();
    idle(&mut h, "problems");
    assert!(click(&mut h, "line:stage/crate").is_empty());
    assert_eq!(h.editor.selected.as_deref(), Some("stage/crate"));
    assert_eq!(click(&mut h, "problem:declare:door_bump").len(), 1);
    click(&mut h, "list:clear");
    assert!(h.editor.problems.is_empty());
    assert!(!h.editor.rects.contains_key("line:stage/crate"));
    click(&mut h, "list:verify");
    assert!(h.editor.verify_job.is_some());
}

#[test]
fn a_revision_is_looked_at_and_restored_by_its_own_row() {
    let mut h = open("history");
    h.editor.rev = 40;
    h.editor.set_history(&revisions(40));
    h.frame();
    h.frame();
    idle(&mut h, "history");
    assert!(
        !h.editor.rects.contains_key("history:restore:40"),
        "it is the current one"
    );
    let actions = click(&mut h, "history:39");
    assert!(actions
        .iter()
        .any(|a| matches!(a, Action::LoadDiff { rev: 39 })));
    let actions = click(&mut h, "history:restore:38");
    assert!(matches!(
        actions.as_slice(),
        [Action::RestoreTo { rev: 38 }]
    ));
    // Pressed on the row and let go on its button is neither.
    let row = h.at("history:38");
    let button = h.at("history:restore:38");
    h.press(row, true);
    assert!(click_up(&mut h, button).is_empty());
    // A new revision moved the rows while the button was held: it is the row under it that
    // would be clicked, and that is another one.
    h.press(button, true);
    h.editor.rev = 41;
    h.editor.set_history(&revisions(41));
    h.frame();
    assert!(click_up(&mut h, button).is_empty());
    // The first one has nothing before it, and can be restored.
    h.editor.rev = 3;
    h.editor.set_history(&revisions(3));
    h.frame();
    h.frame();
    assert!(!h.editor.rects.contains_key("history:1"));
    let actions = click(&mut h, "history:restore:1");
    assert!(matches!(actions.as_slice(), [Action::RestoreTo { rev: 1 }]));
    // What changed selects the object it is about.
    let diff = proposal(1, 1)["diff"].clone();
    h.editor.set_history_diff(2, diff);
    h.alone("history");
    click(&mut h, "line:stage/crate");
    assert_eq!(h.editor.selected.as_deref(), Some("stage/crate"));
}

fn click_up(h: &mut Harness, at: Pos2) -> Vec<Action> {
    let up = Event::PointerButton {
        pos: at,
        button: egui::PointerButton::Primary,
        pressed: false,
        modifiers: Default::default(),
    };
    let mut actions = h.run(vec![Event::PointerMoved(at), up]);
    actions.extend(h.run(vec![]));
    actions
}

#[test]
fn a_proposal_is_resolved_only_by_a_click_on_its_own_buttons() {
    let mut h = open("proposals");
    let rows = json!([proposal(1, 1), proposal(2, 0)]);
    h.editor.set_proposals((1, 2), &rows);
    h.frame();
    h.frame();
    idle(&mut h, "proposals");
    let resolved = |actions: &[Action]| match actions {
        [Action::ResolveProposal {
            id,
            approve,
            rebase,
            ..
        }] => Some((*id, *approve, *rebase)),
        _ => None,
    };
    assert_eq!(
        resolved(&click(&mut h, "list:approve")),
        Some((1, true, false))
    );
    assert_eq!(
        resolved(&click(&mut h, "list:reject")),
        Some((1, false, false))
    );
    assert!(!h.editor.rects.contains_key("proposal:merge:1"));
    // Another one is looked at while the button is held.
    let approve = h.at("list:rebase");
    h.press(approve, true);
    h.editor.proposal_focus = Some(2);
    h.frame();
    assert!(click_up(&mut h, approve).is_empty());
    // On an old revision it can only be rebased or merged.
    assert!(click(&mut h, "list:approve").is_empty());
    assert_eq!(
        resolved(&click(&mut h, "list:rebase")),
        Some((2, true, true))
    );
    assert!(h.editor.rects.contains_key("proposal:merge:2"));
    click(&mut h, "proposal:1");
    assert_eq!(h.editor.proposal_focus, Some(1));
    click(&mut h, "line:stage/crate");
    assert_eq!(h.editor.selected.as_deref(), Some("stage/crate"));
}

#[test]
fn a_scenario_runs_and_shows_what_came_of_it() {
    let mut h = open("scenarios");
    let path = "examples/a.scenario.json".to_owned();
    h.editor.scenarios = vec![path.clone()];
    h.frame();
    h.frame();
    let run = format!("scenario:{path}");
    let actions = click(&mut h, &run);
    assert!(matches!(actions.as_slice(), [Action::RunScenario { path: p }] if *p == path));
    let result = json!({"ok": true, "ticks": 60, "state_hash": "abc", "assertions": [
        {"assertion": {"kind": "entity_exists", "entity": "stage/crate"}, "actual": true}]});
    h.editor.scenario_results.insert(path, result);
    h.frame();
    h.frame();
    assert_eq!(
        h.editor.lists.lines("scenarios"),
        [
            "PASS|examples/a.scenario.json|ticks 60 · hash abc|Run",
            "|✓ entity_exists stage/crate = true",
        ]
    );
    idle(&mut h, "scenarios");
}

#[test]
fn changes_and_the_agent_tab_say_what_they_are_about() {
    let mut h = open("changes");
    h.editor.changes = vec!["changed  /entities/@stage~1crate/label".into()];
    h.frame();
    h.frame();
    assert_eq!(
        h.editor.lists.lines("changes"),
        ["changed  /entities/@stage~1crate/label"]
    );
    idle(&mut h, "changes");
    // Clicks on lines that do nothing are not kept.
    let rows = h.editor.panels.rect_of("changes", "rows");
    click_at(&mut h, rows.min + egui::vec2(40.0, 10.0));
    assert_eq!(h.editor.panels.clicks("changes"), 0);
    let mut h = open("agent");
    h.editor.select(Some("stage/crate".into()));
    h.frame();
    h.frame();
    let text = h.editor.context_text();
    assert_eq!(
        h.editor.lists.lines("agent"),
        text.lines().collect::<Vec<_>>()
    );
    idle(&mut h, "agent");
    let rows = h.editor.panels.rect_of("agent", "rows");
    click_at(&mut h, rows.min + egui::vec2(40.0, 10.0));
    assert_eq!(h.editor.panels.clicks("agent"), 0);
    let at = h.at("agent:context");
    h.run(vec![Event::PointerMoved(at)]);
    h.press(at, true);
    let up = Event::PointerButton {
        pos: at,
        button: egui::PointerButton::Primary,
        pressed: false,
        modifiers: Default::default(),
    };
    let (_, out) = h.output(vec![up]);
    let copied = out
        .platform_output
        .commands
        .iter()
        .any(|c| matches!(c, egui::OutputCommand::CopyText(t) if *t == text));
    assert!(copied);
}

/// Writes `history.png` and the others to `AXIOM_PANEL_PNG`.
#[test]
fn the_list_tabs_are_drawn() {
    for tab in ["history", "proposals", "problems", "scenarios", "agent"] {
        let mut h = open(tab);
        h.editor.select(Some("stage/crate".into()));
        h.editor.rev = 40;
        h.editor.set_history(&revisions(40));
        h.editor.history_diff = Some((39, proposal(1, 1)["diff"].clone()));
        h.editor.history_lines = vec!["changed crate label: a → b".into()];
        let rows = json!([proposal(1, 39), proposal(2, 40)]);
        h.editor.set_proposals((1, 2), &rows);
        let path = "/entities/@stage~1crate/components/render.mesh";
        let message = "the mesh of this object has no material and the value it names is not one of the library";
        h.editor.problems = vec![json!({"code": "bad", "path": path, "message": message})];
        h.editor.scenarios = vec!["examples/a.scenario.json".into()];
        let failed = json!({"ok": false, "error": "assertion 2 failed\nexpected 3"});
        let results = &mut h.editor.scenario_results;
        results.insert("examples/a.scenario.json".into(), failed);
        h.frame();
        h.frame();
        let size = [1280, 768];
        let picture = super::panel::testing::picture(&mut h.editor, &h.runtime, tab, size);
        assert!(!h.editor.error, "{tab}: {}", h.editor.status);
        let Some(pixels) = picture else { return };
        assert!(pixels.chunks(4).any(|p| p[..3] != pixels[..3]), "{tab}");
    }
}

#[test]
fn a_button_that_is_blocked_by_the_time_it_is_let_go_does_nothing() {
    let mut h = open("history");
    h.editor.rev = 40;
    h.editor.set_history(&revisions(40));
    h.alone("history");
    let button = h.at("history:restore:38");
    h.press(button, true);
    // What a write that failed does: the draft is back, and no frame has shown it yet.
    h.editor.select(Some("stage/crate".into()));
    h.editor.draft.as_mut().unwrap().form_dirty = true;
    assert!(h.editor.dirty());
    assert!(click_up(&mut h, button).is_empty());
    h.editor.draft.as_mut().unwrap().form_dirty = false;
    h.frame();
    h.frame();
    assert_eq!(click(&mut h, "history:restore:38").len(), 1);
}

#[test]
fn a_press_on_the_text_is_not_one_on_the_button_that_moved_under_it() {
    let mut h = open("history");
    h.editor.rev = 40;
    h.editor.set_history(&revisions(40));
    h.alone("history");
    let button = h.rects("history:restore:38");
    h.screen.x -= button.width() + 12.0;
    h.frame();
    h.frame();
    let moved = h.rects("history:restore:38").center();
    h.screen.x += button.width() + 12.0;
    h.frame();
    h.frame();
    assert!(!h.rects("history:restore:38").contains(moved));
    h.press(moved, true);
    h.screen.x -= button.width() + 12.0;
    h.frame();
    h.frame();
    assert!(h.rects("history:restore:38").contains(moved));
    assert!(click_up(&mut h, moved).is_empty());
}

#[test]
fn a_long_name_leaves_room_for_the_button_of_its_line() {
    let mut h = open("scenarios");
    let path = format!("examples/{}.scenario.json", "long".repeat(60));
    h.editor.scenarios = vec![path.clone()];
    for width in [900.0, 360.0, 200.0, 130.0] {
        h.screen.x = width;
        h.frame();
        h.frame();
        let place = h.rects(&format!("scenario:{path}"));
        assert!(place.right() <= width, "{width}: {place}");
        let actions = click(&mut h, &format!("scenario:{path}"));
        assert!(
            matches!(actions.as_slice(), [Action::RunScenario { .. }]),
            "{width}"
        );
    }
}
