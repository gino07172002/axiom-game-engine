//! Graphs tab driven by real input on Axiom Town: states, transitions, node drags,
//! typed condition / action forms, the rule table, validation, Play highlight and the
//! Inspector ▸ Behavior dialogs. Every write is compared with the ACL an agent would send.
use super::bars::drive::Driver;
use super::graph::{Sel, View};
use super::{Action, Editor};
use crate::ui_shell;
use crate::ui_shell::{vec2, Event, Key, Modifiers, PointerButton, Pos2, Rect};
use crate::world::WorldRuntime;
use axiom_core::{ContentPackage, Edit, Request, Store, World};
use serde_json::json;

fn town() -> World {
    ContentPackage::load(
        concat!(env!("CARGO_MANIFEST_DIR"), "/../../content/axiom-town"),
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

struct Harness {
    ctx: ui_shell::Context,
    editor: Editor,
    runtime: WorldRuntime,
    store: Store,
    /// The world the same steps produce through ACL alone.
    expected: World,
}

impl Harness {
    fn new(world: World) -> Self {
        Self::with_runtime(world.clone(), world)
    }
    /// `world` in the editor; the runtime and the store are built from `running` (a world
    /// the runtime and the store refuse, such as an fsm state emitting an undeclared event,
    /// still opens in the editor and shows its graph checks).
    fn with_runtime(world: World, running: World) -> Self {
        let registry = crate::installed_registry();
        let runtime = WorldRuntime::new(running.clone(), 1, crate::installed_registry()).unwrap();
        let mut editor = Editor::new(world.clone(), 1, None);
        editor.set_component_hints(&registry.authoring);
        // Graphs and Inspector side by side, Problems and Hierarchy below: no tiny panes.
        editor.prefs.layouts.insert(
            "graph-test".into(),
            json!({"v":1,"main":{"split":"v","fraction":0.72,
                "a":{"split":"h","fraction":0.7,"a":{"tabs":["graphs"]},"b":{"tabs":["inspector"]}},
                "b":{"tabs":["problems","hierarchy"]}},"windows":[]}),
        );
        editor
            .run_command_with("layout.load", Some("graph-test"))
            .unwrap();
        Self {
            ctx: ui_shell::Context::default(),
            editor,
            runtime,
            store: Store::memory_with(registry.authoring, running).unwrap(),
            expected: world,
        }
    }
    fn frame(&mut self, events: Vec<Event>) -> Vec<Action> {
        let mut actions = vec![];
        let (editor, runtime) = (&mut self.editor, &self.runtime);
        let _ = self.ctx.run(
            ui_shell::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(2000.0, 1300.0))),
                events,
                ..Default::default()
            },
            |ctx| actions = editor.draw(ctx, runtime),
        );
        actions
    }
    fn rect(&self, key: &str) -> Rect {
        *self.editor.rects.get(key).unwrap_or_else(|| {
            let mut keys: Vec<&String> = self
                .editor
                .rects
                .keys()
                .filter(|k| !k.starts_with("graph:edge") && !k.starts_with("row:"))
                .collect();
            keys.sort();
            panic!("{key} not drawn; have {keys:?}")
        })
    }
    fn press(at: Pos2, button: PointerButton, pressed: bool) -> Event {
        Event::PointerButton {
            pos: at,
            button,
            pressed,
            modifiers: Modifiers::NONE,
        }
    }
    fn click_at(&mut self, at: Pos2, button: PointerButton) -> Vec<Action> {
        let mut actions = self.frame(vec![Event::PointerMoved(at), Self::press(at, button, true)]);
        actions.extend(self.frame(vec![Self::press(at, button, false)]));
        // Popups (menus, dropdowns) close and live edits settle on the next frame.
        actions.extend(self.frame(vec![]));
        actions
    }
    fn click(&mut self, key: &str) -> Vec<Action> {
        let at = self.rect(key).center();
        self.click_at(at, PointerButton::Primary)
    }
    /// Clicks `label` in the menu a panel asked for.
    fn pick(&mut self, label: &str) -> Vec<Action> {
        // As large as the window: a menu near its lower end is moved up.
        let mut bars = Driver::sized(&self.editor, [2000, 1300], 1.0);
        assert!(bars.open_panel_menu(&mut self.editor), "no menu");
        bars.pick_open(&mut self.editor, label)
    }
    /// Picks `label` in the menu the field `at` opens, and lets the edit settle.
    fn choose(&mut self, at: &str, label: &str) -> Vec<Action> {
        assert!(self.click(at).is_empty(), "{at}");
        let mut actions = self.pick(label);
        for _ in 0..3 {
            actions.extend(self.frame(vec![]));
        }
        actions
    }
    /// Types `text` over the value of the field `at`.
    fn type_into(&mut self, at: &str, text: &str) -> Vec<Action> {
        let mut actions = self.click(at);
        actions.extend(self.frame(vec![Event::Text(text.into())]));
        actions
    }
    fn enter(&mut self) -> Vec<Action> {
        let mut actions = self.frame(vec![key(Key::Enter, Modifiers::NONE)]);
        for _ in 0..3 {
            actions.extend(self.frame(vec![]));
        }
        actions
    }
    fn lumi_open(world: World) -> Self {
        let mut h = Self::new(world);
        h.editor
            .run_command_with("graph.open", Some("lumi"))
            .unwrap();
        h.frame(vec![]);
        h.frame(vec![]);
        h
    }
    /// Presses at `from`, moves by `delta` over `steps` frames (asserting nothing is written
    /// while held) and returns the release frame's actions.
    fn drag(&mut self, from: Pos2, to: Pos2, steps: usize) -> Vec<Action> {
        assert!(self
            .frame(vec![
                Event::PointerMoved(from),
                Self::press(from, PointerButton::Primary, true)
            ])
            .is_empty());
        for step in 1..=steps {
            let at = from + (to - from) * (step as f32 / steps as f32);
            let held = self.frame(vec![Event::PointerMoved(at)]);
            assert!(
                held.is_empty(),
                "a write while the drag is held (step {step})"
            );
        }
        self.frame(vec![Self::press(to, PointerButton::Primary, false)])
    }
    /// Commits the single write in `actions` like the host and checks the world equals the
    /// expected one after `script` runs through ACL on it.
    fn commit(&mut self, actions: Vec<Action>, script: &str) -> Vec<Edit> {
        let writes: Vec<&Action> = actions
            .iter()
            .filter(|a| matches!(a, Action::Write { .. }))
            .collect();
        let [Action::Write {
            request: Request::Apply { edits, .. },
            ..
        }] = writes.as_slice()
        else {
            panic!(
                "expected exactly one write for `{script}`, got {} (status: {})",
                writes.len(),
                self.editor.status
            );
        };
        let edits = edits.clone();
        self.store
            .execute(Request::Apply {
                expected_rev: None,
                edits: edits.clone(),
            })
            .unwrap_or_else(|e| panic!("editor write for `{script}` failed: {e:#}"));
        let (rev, world) = self.store.current().unwrap();
        self.editor.update(rev, world, true);
        self.expected = acl(&self.expected, script);
        assert_eq!(
            self.store.current().unwrap().1,
            self.expected,
            "editor and `{script}` diverge"
        );
        self.frame(vec![]);
        edits
    }
    fn lumi(&self) -> serde_json::Value {
        self.store.current().unwrap().1.resources["fsm.machines"]["machines"]["lumi"].clone()
    }
}

fn key(key: Key, modifiers: Modifiers) -> Event {
    Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers,
    }
}

#[test]
fn graph_edits_with_the_pointer_match_the_fsm_acl_verbs() {
    let mut h = Harness::new(town());
    h.editor
        .run_command_with("graph.open", Some("lumi"))
        .unwrap();
    h.frame(vec![]);
    h.frame(vec![]);
    assert_eq!(h.editor.graph.machine.as_deref(), Some("lumi"));
    // + State: a stop state named `state`.
    let actions = h.click("graph:graph.add_state");
    h.commit(actions, "fsm lumi state add state");
    // Dragging the node writes nothing while held and one position on release.
    let node = h.rect("graph:node:state");
    let from = node.center();
    let rev = h.editor.rev;
    let released = h.drag(from, from + vec2(60.0, 40.0), 8);
    let edits = h.commit(released, "fsm lumi node state 828,120");
    assert_eq!(edits.len(), 1, "one editor.layout write");
    assert_eq!(h.editor.rev, rev + 1);
    assert!(h.frame(vec![]).is_empty(), "no write after the drag");
    // Drag from stroll's port to the new state: a transition (waits 120 ticks).
    let port = h.rect("graph:port:stroll").center();
    let target = h.rect("graph:node:state").center();
    let linked = h.drag(port, target, 6);
    h.commit(linked, "fsm lumi transition add stroll state");
    assert_eq!(h.editor.graph.selected, Some(Sel::Transition(6)));
    // Condition kind via the typed form: in_state_ticks -> near (template values).
    h.frame(vec![]);
    let actions = h.choose("form:/when", "near");
    h.commit(
        actions,
        r#"fsm lumi transition set 6 {"from":"stroll","to":"state","when":{"kind":"near","tag":"player","within":2.0}}"#,
    );
    // Drag the `within` field: one revision on release.
    let field = h.rect("form:/when/within").center();
    let released = h.drag(field, field + vec2(30.0, 0.0), 6);
    let within = {
        let mut store = Store::memory_with(
            crate::installed_registry().authoring,
            h.store.current().unwrap().1,
        )
        .unwrap();
        let Action::Write {
            request: Request::Apply { edits, .. },
            ..
        } = &released[0]
        else {
            panic!("expected the field write");
        };
        store
            .execute(Request::Apply {
                expected_rev: None,
                edits: edits.clone(),
            })
            .unwrap();
        store.current().unwrap().1.resources["fsm.machines"]["machines"]["lumi"]["transitions"][6]
            ["when"]["within"]
            .clone()
    };
    assert_ne!(within, json!(2.0), "the drag changed the distance");
    h.commit(
        released,
        &format!(
            r#"fsm lumi transition set 6 {{"from":"stroll","to":"state","when":{{"kind":"near","tag":"player","within":{within}}}}}"#
        ),
    );
    // Rename the state from the side panel (initial, transitions and position follow).
    h.click("graph:node:state");
    h.click("element:name");
    h.frame(vec![key(Key::A, Modifiers::COMMAND)]);
    h.frame(vec![Event::Text("rest".into())]);
    let actions = h.enter();
    h.commit(actions, "fsm lumi state rename state rest");
    assert_eq!(h.lumi()["transitions"][6]["to"], "rest");
    // Right-click a node: Set as initial state.
    let stroll = h.rect("graph:node:stroll").center();
    h.click_at(stroll, PointerButton::Secondary);
    assert!(
        h.pick("Set as initial state").is_empty(),
        "written in a frame"
    );
    let actions = h.frame(vec![]);
    h.commit(actions, "fsm lumi initial stroll");
    // Select the transition by its label, Delete.
    h.click("graph:edge:6");
    assert_eq!(h.editor.graph.selected, Some(Sel::Transition(6)));
    let actions = h.click("graph:graph.delete");
    h.commit(actions, "fsm lumi transition remove 6");
    // Delete the state.
    h.click("graph:node:rest");
    let actions = h.click("graph:graph.delete");
    h.commit(actions, "fsm lumi state remove rest");
    // The model was rebuilt per revision, not per frame.
    let builds = h.editor.graph.builds;
    for _ in 0..30 {
        assert!(h.frame(vec![]).is_empty());
    }
    assert_eq!(h.editor.graph.builds, builds);
}

#[test]
fn state_action_form_and_double_click_add_match_acl() {
    let mut h = Harness::new(town());
    h.editor
        .run_command_with("graph.open", Some("lumi"))
        .unwrap();
    h.frame(vec![]);
    h.frame(vec![]);
    // Double-click on empty canvas: state + its position in one revision.
    let canvas = h.rect("graph:canvas");
    let at = canvas.min + vec2(500.0, 300.0);
    h.frame(vec![
        Event::PointerMoved(at),
        Harness::press(at, PointerButton::Primary, true),
    ]);
    h.frame(vec![Harness::press(at, PointerButton::Primary, false)]);
    h.frame(vec![Harness::press(at, PointerButton::Primary, true)]);
    let actions = h.frame(vec![Harness::press(at, PointerButton::Primary, false)]);
    let edits = h.commit(
        actions,
        "fsm lumi state add state; fsm lumi node state 500,300",
    );
    assert_eq!(edits.len(), 2);
    // Its action kind: stop -> wander (template), via the typed form.
    h.click("graph:node:state");
    let actions = h.choose("form:/action", "wander");
    h.commit(
        actions,
        r#"fsm lumi state set state {"action":{"kind":"wander","radius":3.0,"speed":1.0}}"#,
    );
}

#[test]
fn checks_show_on_nodes_and_in_problems_and_open_the_graph() {
    let mut world = town();
    {
        let m = &mut world.resources.get_mut("fsm.machines").unwrap()["machines"]["lumi"];
        m["states"]["lonely"] = json!({"action":{"kind":"stop"},"emit":"ghost"});
    }
    let mut h = Harness::with_runtime(world, town());
    h.frame(vec![]);
    h.frame(vec![]);
    let codes: Vec<&str> = h
        .editor
        .graph_problems_for_test()
        .iter()
        .map(|p| p.code)
        .collect();
    assert_eq!(codes, ["fsm_unreachable", "fsm_undeclared_event"]);
    // Problems lists them with Open graph; it opens lumi with the state selected.
    h.click("problem:graph:0");
    h.frame(vec![]);
    assert_eq!(h.editor.graph.machine.as_deref(), Some("lumi"));
    assert_eq!(h.editor.graph.selected, Some(Sel::State("lonely".into())));
    assert!(h.editor.rects.contains_key("graph:node:lonely"));
    assert_eq!(
        h.editor.observation()["graph"]["problems"],
        json!(2),
        "observe reports the check count"
    );
}

#[test]
fn play_highlights_each_agents_current_state() {
    let mut h = Harness::new(town());
    h.editor
        .run_command_with("graph.open", Some("lumi"))
        .unwrap();
    // Walk the hero to Lumi like town-dance does: she greets.
    let mut walk = crate::world::ActionMap::default();
    walk.0.insert("move_z".into(), 1.0);
    walk.0.insert("move_x".into(), 0.45);
    for _ in 0..250 {
        h.runtime.step(&walk);
    }
    let state = h
        .runtime
        .system::<crate::fsm::FsmSystem>()
        .unwrap()
        .agent_states()
        .find(|(id, _, _)| *id == "npc/lumi")
        .map(|(_, _, s)| s.to_owned())
        .unwrap();
    assert_eq!(state, "greet");
    // Edit mode: no live highlight.
    h.frame(vec![]);
    assert!(h.editor.graph_live_for_test().iter().all(|n| *n == 0));
    h.editor.previewing = true;
    h.frame(vec![]);
    let live = h.editor.graph_live_for_test();
    let greet = h.editor.graph_node_index_for_test("greet").unwrap();
    assert_eq!(live[greet], 1, "{live:?}");
    assert_eq!(live.iter().map(|n| *n as usize).sum::<usize>(), 1);
    // The Play preview overlay draws the same model read-only (no writes).
    let (editor, runtime) = (&mut h.editor, &h.runtime);
    for _ in 0..3 {
        let _ = h.ctx.run(ui_shell::RawInput::default(), |ctx| {
            editor.play_graph_overlay(ctx, runtime)
        });
    }
    let shown = h.editor.panels.rect("graph_overlay", "canvas").unwrap();
    assert!(
        shown.width() >= 260.0 && shown.height() >= 120.0,
        "{shown:?}"
    );
    // Folded only its title is left, at the lower edge; and back.
    let name = "live_graph.window";
    let frame = |h: &Harness| h.editor.panels.rect(name, "frame").unwrap();
    let whole = frame(&h);
    for folded in [true, false] {
        let at = h.editor.window_button(name, false).unwrap().center();
        for events in [
            vec![Event::PointerMoved(at)],
            vec![button(at, true)],
            vec![button(at, false)],
            vec![],
            vec![],
        ] {
            let (editor, runtime) = (&mut h.editor, &h.runtime);
            let input = ui_shell::RawInput {
                events,
                ..Default::default()
            };
            let _ = h
                .ctx
                .run(input, |ctx| editor.play_graph_overlay(ctx, runtime));
        }
        let now = frame(&h);
        assert_eq!(now.max.y, whole.max.y);
        assert_eq!(now.height() < 40.0, folded, "{now:?}");
        assert_eq!(now == whole, !folded);
    }
}

fn button(pos: Pos2, pressed: bool) -> Event {
    Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    }
}

#[test]
fn rule_table_edits_match_array_and_set_acl() {
    let mut h = Harness::new(town());
    h.editor.remote_open("rules:").unwrap();
    h.frame(vec![]);
    h.frame(vec![]);
    assert_eq!(h.editor.graph.view, View::Rules);
    let actions = h.click("graph:rule:add");
    h.commit(
        actions,
        r#"append resources[id=behavior.program] rules {"id":"rule","event":"dance_together","actions":[]}"#,
    );
    assert_eq!(h.editor.graph.rule_index, Some(8));
    // Event dropdown.
    h.frame(vec![]);
    let actions = h.choose("form:/event", "eat");
    h.commit(actions, r#"set rules[id=rule] event "eat""#);
    // + Action ▸ add (variable defaults to the first declared one).
    let actions = h.choose("form:add:/actions", "add");
    h.commit(
        actions,
        r#"set rules[id=rule] actions [{"kind":"add","variable":"affection","value":{"kind":"literal","value":1}}]"#,
    );
    // Condition kind: always -> not (nested condition edited by its own dropdown).
    let actions = h.choose("form:/when", "not");
    h.commit(
        actions,
        r#"set rules[id=rule] when {"kind":"not","condition":{"kind":"always"}}"#,
    );
    // Reorder and remove rows.
    let actions = h.click("graph:rule:up:8");
    h.commit(actions, "reorder resources[id=behavior.program] rules 8 7");
    let actions = h.click("graph:rule:remove:7");
    h.commit(actions, "remove resources[id=behavior.program] rules 7");
}

#[test]
fn a_rule_is_made_of_kinds_in_kinds() {
    let mut h = Harness::new(town());
    h.editor.remote_open("rules:").unwrap();
    h.frame(vec![]);
    h.frame(vec![]);
    let actions = h.click("graph:rule:add");
    let rule = r#"{"id":"rule","event":"dance_together","actions":[]}"#;
    h.commit(
        actions,
        &format!("append resources[id=behavior.program] rules {rule}"),
    );
    h.frame(vec![]);
    // Three actions, picked by kind; the menu of an item copies, moves and removes it.
    let add = |variable: &str| json!({"kind":"add","variable":variable,"value":{"kind":"literal","value":1}});
    let set = |h: &mut Harness, actions: Vec<Action>, all: serde_json::Value| {
        h.commit(actions, &format!("set rules[id=rule] actions {all}"));
        h.frame(vec![]);
    };
    let actions = h.choose("form:add:/actions", "add");
    set(&mut h, actions, json!([add("affection")]));
    let actions = h.choose("form:more:/actions/0", "Insert a Copy Before");
    set(&mut h, actions, json!([add("affection"), add("affection")]));
    // A number in an operand in an item.
    let mut actions = h.type_into("form:/actions/1/value/value", "5");
    actions.extend(h.enter());
    let mut five = add("affection");
    five["value"]["value"] = json!(5);
    set(&mut h, actions, json!([add("affection"), five]));
    let actions = h.choose("form:more:/actions/1", "Move Up");
    set(&mut h, actions, json!([five, add("affection")]));
    let actions = h.choose("form:more:/actions/1", "Remove");
    set(&mut h, actions, json!([five]));
    // The operand of another kind takes the place of the one before.
    h.click("form:/actions/0/value");
    let mut actions = h.pick("event");
    actions.extend(h.frame(vec![]));
    five["value"] = json!({"kind":"event","field":""});
    assert!(h.editor.rects.contains_key("form:/actions/0/value/field"));
    assert!(!h.editor.rects.contains_key("form:/actions/0/value/value"));
    actions.extend(h.frame(vec![]));
    // The world refuses a field no event has: the write is checked here only.
    let Some(Action::Write { request, .. }) = actions.first() else {
        panic!("not written");
    };
    let Request::Apply { edits, .. } = request else {
        panic!("not applied");
    };
    assert_eq!(json!(edits)[0]["value"], json!([five]));
}

#[test]
fn conditions_hold_conditions() {
    let mut h = Harness::new(town());
    let id = h.editor.world.resources["behavior.program"]["rules"][0]["id"].clone();
    let id = id.as_str().unwrap().to_owned();
    h.editor.remote_open(&format!("rules:{id}")).unwrap();
    for _ in 0..3 {
        h.frame(vec![]);
    }
    let set = |h: &mut Harness, actions: Vec<Action>, when: serde_json::Value| {
        h.commit(actions, &format!("set rules[id={id}] when {when}"));
        h.frame(vec![]);
    };
    let actions = h.choose("form:/when", "all");
    set(&mut h, actions, json!({"kind":"all","conditions":[]}));
    let actions = h.choose("form:/when", "not");
    set(
        &mut h,
        actions,
        json!({"kind":"not","condition":{"kind":"always"}}),
    );
    let actions = h.choose("form:/when/condition", "all");
    set(
        &mut h,
        actions,
        json!({"kind":"not","condition":{"kind":"all","conditions":[]}}),
    );
    // The group of what an `all` has is closed below the top.
    h.click("form:/when/condition/conditions");
    let actions = h.choose("form:add:/when/condition/conditions", "always");
    set(
        &mut h,
        actions,
        json!({"kind":"not","condition":{"kind":"all","conditions":[{"kind":"always"}]}}),
    );
    // Picking the kind it has changes nothing.
    assert!(h.choose("form:/when", "not").is_empty());
}

#[test]
fn a_state_writes_only_the_fields_that_say_something() {
    let mut world = town();
    let machines = world.resources.get_mut("fsm.machines").unwrap();
    let state = machines["machines"]["lumi"]["states"]["idle"].as_object_mut();
    state.unwrap().remove("clip");
    let mut h = Harness::lumi_open(world);
    let idle = |h: &Harness| h.lumi()["states"]["idle"].clone();
    let base = idle(&h);
    assert!(
        base.get("clip").is_none() && base.get("clip_loop").is_none(),
        "{base}"
    );
    h.click("graph:node:idle");
    assert!(!h.editor.rects.contains_key("form:/clip_loop"));
    let state = |h: &mut Harness, actions: Vec<Action>, state: &serde_json::Value| {
        h.commit(actions, &format!("fsm lumi state set idle {state}"));
        h.frame(vec![]);
    };
    let mut want = base.clone();
    let mut actions = h.type_into("form:/clip", " wave ");
    actions.extend(h.enter());
    want["clip"] = json!("wave");
    state(&mut h, actions, &want);
    let actions = h.click("form:/clip_loop");
    want["clip_loop"] = json!(false);
    state(&mut h, actions, &want);
    let actions = h.click("form:/clip_loop");
    want.as_object_mut().unwrap().remove("clip_loop");
    state(&mut h, actions, &want);
    let actions = h.click("form:/clip_loop");
    want["clip_loop"] = json!(false);
    state(&mut h, actions, &want);
    // Without the clip there is nothing to say about it.
    h.click("form:/clip");
    let mut actions = h.frame(vec![key(Key::Delete, Modifiers::NONE)]);
    actions.extend(h.enter());
    state(&mut h, actions, &base);
    assert!(!h.editor.rects.contains_key("form:/clip_loop"));
    let actions = h.choose("form:/emit", "left_lumi");
    want = base.clone();
    want["emit"] = json!("left_lumi");
    state(&mut h, actions, &want);
    let actions = h.choose("form:/emit", "(none)");
    state(&mut h, actions, &base);
}

#[test]
fn what_is_typed_in_a_state_is_written_when_something_else_is_selected() {
    let writes = |actions: &[Action]| -> Vec<serde_json::Value> {
        let write = |a: &Action| match a {
            Action::Write { request, .. } => Some(json!(request)["edits"].clone()),
            _ => None,
        };
        actions.iter().filter_map(write).collect()
    };
    for to in [
        "graph:node:stroll",
        "graph:graph.add_state",
        "graph:view:Rules",
    ] {
        let mut h = Harness::lumi_open(town());
        h.click("graph:node:idle");
        let typed = h.type_into("form:/clip", "wave");
        assert!(typed.is_empty(), "still typing");
        // It is the person's: no agent's command writes it.
        assert!(h.editor.graph_unsaved().is_some());
        assert!(h.editor.remote_command("graph.add_state", None).is_err());
        let mut actions = h.click(to);
        for _ in 0..3 {
            actions.extend(h.frame(vec![]));
        }
        let written = writes(&actions);
        // The press writes it, the release adds the state: on top of it.
        let count = if to.ends_with("add_state") { 2 } else { 1 };
        assert_eq!(written.len(), count, "{to}: {written:?}");
        let has = |write: &serde_json::Value| write.to_string().contains(r#""clip":"wave""#);
        assert!(written.iter().all(has), "{to}: {written:?}");
    }
    // Nor is it lost when a command, not a click, goes elsewhere.
    let mut h = Harness::lumi_open(town());
    h.click("graph:node:idle");
    h.type_into("form:/clip", "wave");
    let mut actions = (h.editor.run_command_with("graph.open", Some("stroller"))).unwrap();
    for _ in 0..3 {
        actions.extend(h.frame(vec![]));
    }
    let written = writes(&actions);
    assert_eq!(written.len(), 1, "{written:?}");
    assert!(written[0].to_string().contains(r#""clip":"wave""#));
}

#[test]
fn what_is_typed_in_a_rule_is_written_when_another_is_selected() {
    let mut world = town();
    let rules = &mut world.resources.get_mut("behavior.program").unwrap()["rules"];
    let action = json!({"kind":"add","variable":"affection","value":{"kind":"literal","value":1}});
    rules[0]["actions"] = json!([action]);
    let id = rules[0]["id"].as_str().unwrap().to_owned();
    let mut h = Harness::new(world);
    h.editor.remote_open(&format!("rules:{id}")).unwrap();
    for _ in 0..3 {
        h.frame(vec![]);
    }
    assert!(h.type_into("form:/actions/0/value/value", "7").is_empty());
    assert!(h.editor.graph_unsaved().is_some());
    let mut actions = h.click("graph:rule:1");
    actions.extend(h.frame(vec![]));
    let mut action = action;
    action["value"]["value"] = json!(7);
    h.commit(actions, &format!("set rules[id={id}] actions [{action}]"));
    assert_eq!(h.editor.graph.rule_index, Some(1));
    // One rule alone can be removed, and not moved.
    h.frame(vec![]);
    let len = h.editor.world.resources["behavior.program"]["rules"]
        .as_array()
        .unwrap()
        .len();
    assert!(h.click("graph:rule:up:0").is_empty());
    assert!(h.click(&format!("graph:rule:down:{}", len - 1)).is_empty());
    let actions = h.click("graph:rule:down:0");
    h.commit(actions, "reorder resources[id=behavior.program] rules 0 1");
    assert_eq!(h.editor.graph.rule_index, Some(1));
}

#[test]
fn a_transition_moves_and_its_ends_are_picked() {
    let mut h = Harness::lumi_open(town());
    h.click("graph:edge:1");
    assert_eq!(h.editor.graph.selected, Some(Sel::Transition(1)));
    let actions = h.click("element:up");
    h.commit(actions, "fsm lumi transition move 1 0");
    assert_eq!(h.editor.graph.selected, Some(Sel::Transition(0)));
    h.frame(vec![]);
    assert!(h.click("element:up").is_empty(), "it is the first");
    let mut want = h.lumi()["transitions"][0].clone();
    let actions = h.choose("form:/from", "Any state");
    want["from"] = json!("*");
    h.commit(actions, &format!("fsm lumi transition set 0 {want}"));
    h.frame(vec![]);
    assert!(h
        .editor
        .panels
        .says("element", "TRANSITION  #0  (priority 1)"));
    // Nothing can be edited while playing.
    h.editor.previewing = true;
    h.frame(vec![]);
    h.frame(vec![]);
    h.click("form:/from");
    assert!(h.editor.panel_menu.is_none());
    for id in ["down", "delete"] {
        assert!(h.click(&format!("element:{id}")).is_empty());
    }
    h.editor.previewing = false;
    h.frame(vec![]);
    let actions = h.click("element:delete");
    h.commit(actions, "fsm lumi transition remove 0");
    // A state that is new since it was selected is one to go to.
    let actions = h.editor.run_command_with("graph.add_state", None).unwrap();
    h.commit(actions, "fsm lumi state add state");
    h.editor.graph_select(Some(Sel::Transition(0)));
    h.frame(vec![]);
    h.frame(vec![]);
    let external = acl(&h.store.current().unwrap().1, "fsm lumi state add later");
    h.editor.update(h.editor.rev + 1, external, false);
    h.frame(vec![]);
    h.frame(vec![]);
    h.click("form:/to");
    let menu = h.editor.panel_menu.take().expect("a menu");
    let states = h.lumi()["states"].as_object().unwrap().len();
    assert_eq!((menu.items)(&h.editor).len(), states + 1);
}

#[test]
fn a_problem_of_the_machine_selects_what_it_is_about() {
    let mut world = town();
    let machine = &mut world.resources.get_mut("fsm.machines").unwrap()["machines"]["lumi"];
    machine["states"]["lonely"] = json!({"action":{"kind":"stop"}});
    let mut h = Harness::lumi_open(world);
    let row = h.editor.panels.rect_of("graph_checks", "rows");
    h.click_at(row.min + vec2(40.0, 10.0), PointerButton::Primary);
    assert_eq!(h.editor.graph.selected, Some(Sel::State("lonely".into())));
}

/// Writes `graph_*.png` to `AXIOM_PANEL_PNG`.
#[test]
fn the_forms_of_a_graph_are_drawn() {
    use super::panel::testing::picture;
    let mut h = Harness::lumi_open(town());
    let shoot = |h: &mut Harness, name: &str, size: [u32; 2]| {
        let picture = picture(&mut h.editor, &h.runtime, name, size);
        assert!(!h.editor.error, "{name}: {}", h.editor.status);
        if let Some(pixels) = picture {
            assert!(pixels.chunks(4).any(|p| p[..3] != pixels[..3]), "{name}");
        }
        // Another window: the places are those of this one again.
        h.frame(vec![]);
        h.frame(vec![]);
    };
    shoot(&mut h, "graph_checks", [1280, 768]);
    h.click("graph:node:greet");
    assert!(h.editor.graph.selected.is_some());
    shoot(&mut h, "graph_state", [1280, 768]);
    h.click("graph:edge:1");
    assert_eq!(h.editor.graph.selected, Some(Sel::Transition(1)));
    shoot(&mut h, "graph_transition", [1280, 768]);
    let rules = h.editor.world.resources["behavior.program"]["rules"].clone();
    let rules = rules.as_array().unwrap();
    let most = |rule: &&serde_json::Value| rule.to_string().len();
    let long = rules.iter().max_by_key(most).unwrap()["id"]
        .as_str()
        .unwrap();
    h.editor.remote_open(&format!("rules:{long}")).unwrap();
    for _ in 0..3 {
        h.frame(vec![]);
    }
    shoot(&mut h, "graph_rules", [1280, 768]);
}

#[test]
fn behavior_menu_dialogs_write_what_their_acl_line_says() {
    // Lumi: remove her fsm.agent, then Inspector ▸ Behavior ▸ FSM Agent… ▸ lumi puts it back.
    let mut h = Harness::new(town());
    // The Behavior picker sits under the component list: give the Inspector full height.
    h.editor
        .run_command_with("layout.load", Some("Tall Inspector"))
        .unwrap();
    h.editor.select(Some("npc/lumi".into()));
    h.frame(vec![]);
    let actions = h
        .editor
        .remove_component("npc/lumi", "fsm.agent")
        .into_iter()
        .collect();
    h.commit(actions, "remove npc/lumi fsm.agent");
    h.frame(vec![]);
    h.click("component:add");
    h.pick("FSM Agent…");
    h.frame(vec![]);
    h.frame(vec![]);
    let dialog = h.editor.options.as_ref().expect("FSM Agent dialog");
    assert_eq!(dialog.acl(&h.editor), "fsm npc/lumi agent lumi");
    let actions = h.click("options:create");
    h.commit(actions, "fsm npc/lumi agent lumi");
    assert_eq!(
        h.store.current().unwrap().1,
        town(),
        "back to the shipped town"
    );
    // Edit Graph on the re-added component opens lumi in the Graphs tab.
    h.frame(vec![]);
    h.editor.graph.machine = None;
    let actions = h.click("component:edit_graph");
    assert!(actions.is_empty());
    assert_eq!(h.editor.graph.machine.as_deref(), Some("lumi"));
    // Templates on Pix: each dialog's Create equals its ACL line.
    for (command, line) in [
        ("behavior.patrol", "behavior pc/pix patrol"),
        ("behavior.guard", "behavior pc/pix guard range=4"),
        ("behavior.dialogue", "behavior pc/pix dialogue"),
    ] {
        let mut h = Harness::new(town());
        h.editor.select(Some("pc/pix".into()));
        h.frame(vec![]);
        let mut actions = vec![];
        h.editor
            .invoke(super::commands::command(command).unwrap().id, &mut actions);
        assert!(actions.is_empty(), "the menu opens the dialog");
        if command == "behavior.guard" {
            h.editor
                .options
                .as_mut()
                .unwrap()
                .set("Chase range (m)", "4");
        }
        // A new window lays itself out on its first frame; click where it settled.
        h.frame(vec![]);
        h.frame(vec![]);
        assert_eq!(h.editor.options.as_ref().unwrap().acl(&h.editor), line);
        let actions = h.click("options:create");
        h.commit(actions, line);
        // The agent runs and its machine opened in the Graphs tab.
        assert!(h.editor.graph.machine.is_some());
    }
}

#[test]
fn a_graph_edit_keeps_town_dance_passing() {
    let scenario = || -> crate::scenario::Scenario {
        serde_json::from_str(include_str!(
            "../../../../examples/town-dance.scenario.json"
        ))
        .unwrap()
    };
    let before = crate::scenario::run(town(), 1, crate::installed_registry(), scenario()).unwrap();
    assert_eq!(before["ok"], true, "{before}");
    // Demo step 5: a new state and a transition into it, made in the graph.
    let mut h = Harness::new(town());
    h.editor
        .run_command_with("graph.open", Some("lumi"))
        .unwrap();
    h.frame(vec![]);
    h.frame(vec![]);
    let actions = h.click("graph:graph.add_state");
    h.commit(actions, "fsm lumi state add state");
    let port = h.rect("graph:port:greet").center();
    let target = h.rect("graph:node:state").center();
    let linked = h.drag(port, target, 6);
    h.commit(linked, "fsm lumi transition add greet state");
    let world = h.store.current().unwrap().1;
    let after = crate::scenario::run(world, 1, crate::installed_registry(), scenario()).unwrap();
    assert_eq!(after["ok"], true, "{after}");
}

#[test]
fn a_revision_arriving_mid_drag_keeps_the_dragged_node() {
    let mut h = Harness::new(town());
    h.editor
        .run_command_with("graph.open", Some("lumi"))
        .unwrap();
    h.frame(vec![]);
    h.frame(vec![]);
    let from = h.rect("graph:node:stroll").center();
    let at = h.editor.graph_node_at_for_test("stroll");
    h.frame(vec![
        Event::PointerMoved(from),
        Harness::press(from, PointerButton::Primary, true),
    ]);
    h.frame(vec![Event::PointerMoved(from + vec2(10.0, 0.0))]);
    // An agent adds a state that sorts before `stroll` (its node index shifts).
    let external = acl(&h.store.current().unwrap().1, "fsm lumi state add aaa");
    h.store = Store::memory_with(crate::installed_registry().authoring, external.clone()).unwrap();
    h.expected = external.clone();
    h.editor.update(2, external, false);
    let to = from + vec2(40.0, 20.0);
    h.frame(vec![Event::PointerMoved(to)]);
    let released = h.frame(vec![Harness::press(to, PointerButton::Primary, false)]);
    h.commit(
        released,
        &format!("fsm lumi node stroll {},{}", at.x + 40.0, at.y + 20.0),
    );
}

/// Zoom around the pointer (wheel), drags at 2× and ½× commit one canvas position each (the
/// same as ACL `fsm M node`), `graph.zoom` limits and arguments, Frame fits with zoom.
#[test]
fn zoomed_canvas_hit_tests_and_drags_in_canvas_units() {
    let mut h = Harness::new(town());
    h.editor
        .run_command_with("graph.open", Some("lumi"))
        .unwrap();
    h.frame(vec![]);
    h.frame(vec![]);
    let actions = h.click("graph:graph.add_state");
    h.commit(actions, "fsm lumi state add state");
    assert_eq!(h.editor.graph_observation()["zoom"], 1.0);
    // Wheel over the new node: 2× around the pointer (the node stays under it).
    let node = h.rect("graph:node:state");
    let at = node.center();
    h.frame(vec![Event::PointerMoved(at)]);
    let wheel = |dy: f32| Event::MouseWheel {
        unit: ui_shell::MouseWheelUnit::Point,
        delta: vec2(0.0, dy),
        modifiers: Modifiers::NONE,
    };
    assert!(h.frame(vec![wheel(2.0f32.ln() / 0.003)]).is_empty());
    h.frame(vec![]);
    assert!((h.editor.graph.zoom() - 2.0).abs() < 1e-3);
    let zoomed = h.rect("graph:node:state");
    assert!((zoomed.width() - 2.0 * node.width()).abs() < 0.5);
    assert!(
        zoomed.center().distance(at) < 0.5,
        "zoomed around the pointer"
    );
    // A drag of (60, 40) points at 2× moves the state (30, 20) canvas units, once.
    let released = h.drag(at, at + vec2(60.0, 40.0), 8);
    let edits = h.commit(released, "fsm lumi node state 798,100");
    assert_eq!(edits.len(), 1);
    // ½× (command, around the canvas center): the same drag moves (120, 80).
    h.editor
        .run_command_with("graph.zoom", Some("50%"))
        .unwrap();
    h.frame(vec![]);
    let from = h.rect("graph:node:state").center();
    assert_eq!(h.editor.graph_observation()["zoom"], 0.5);
    let released = h.drag(from, from + vec2(60.0, 40.0), 8);
    h.commit(released, "fsm lumi node state 918,180");
    // Click on the node at ½× selects it (hit test in canvas units).
    h.click("graph:node:stroll");
    assert_eq!(h.editor.graph.selected, Some(Sel::State("stroll".into())));
    // Limits and arguments.
    for _ in 0..12 {
        h.frame(vec![wheel(-400.0)]);
    }
    assert_eq!(h.editor.graph.zoom(), super::graph::ZOOM_MIN);
    for arg in ["in", "in", "in", "in", "in", "in", "in", "in", "in", "in"] {
        h.editor.run_command_with("graph.zoom", Some(arg)).unwrap();
    }
    assert_eq!(h.editor.graph.zoom(), super::graph::ZOOM_MAX);
    assert!(h.editor.run_command_with("graph.zoom", Some("3")).is_err());
    assert!(h
        .editor
        .run_command_with("graph.zoom", Some("big"))
        .is_err());
    h.click("graph:zoom");
    assert_eq!(
        h.editor.graph.zoom(),
        1.0,
        "the zoom button resets to 100 %"
    );
    // Frame: every state inside the canvas, never magnified past 100 %.
    h.editor.run_command("graph.frame").unwrap();
    h.frame(vec![]);
    h.frame(vec![]);
    let canvas = h.rect("graph:canvas");
    assert!(h.editor.graph.zoom() <= 1.0);
    let nodes: Vec<_> = h
        .editor
        .rects
        .iter()
        .filter(|(k, _)| k.starts_with("graph:node:"))
        .map(|(k, r)| (k.clone(), *r))
        .collect();
    assert!(nodes.len() >= 4);
    for (key, r) in nodes {
        assert!(canvas.contains_rect(r), "{key} {r:?} outside {canvas:?}");
    }
}

fn animator_lab() -> World {
    ContentPackage::load(
        concat!(env!("CARGO_MANIFEST_DIR"), "/../../content/animator-lab"),
        &crate::installed_registry().authoring,
    )
    .unwrap()
    .world
}

#[test]
fn animator_graph_edits_with_the_pointer_match_animctl_and_play_highlights_live_state() {
    let mut h = Harness::new(animator_lab());
    h.editor
        .run_command_with("graph.open_controller", Some("locomotion"))
        .unwrap();
    h.frame(vec![]);
    h.frame(vec![]);
    assert_eq!(h.editor.graph.view, View::Animator);
    assert_eq!(h.editor.graph.machine.as_deref(), Some("locomotion"));
    let observed = h.editor.graph_observation();
    assert_eq!(observed["doc"], "animator", "{observed}");
    assert_eq!(observed["problems"], 0, "{observed}");
    // + State: a rest-pose state named `state` (one revision).
    let actions = h.click("graph:graph.add_state");
    h.commit(actions, "animctl locomotion state add state");
    // Drag from the new state's port to idle: a transition after one cycle, 0.2 s fade.
    let port = h.rect("graph:port:state").center();
    let target = h.rect("graph:node:idle").center();
    let linked = h.drag(port, target, 6);
    h.commit(linked, "animctl locomotion transition add state idle");
    assert_eq!(h.editor.graph.selected, Some(Sel::Transition(4)));
    // A parameter through the editor command (the table's Add button runs the same op).
    let actions = h
        .editor
        .run_command_with("graph.param", Some("crouch bool"))
        .unwrap();
    h.commit(
        actions,
        r#"animctl locomotion param set crouch {"kind":"bool"}"#,
    );
    // Removing a parameter a condition uses is refused with the users named.
    let refused = h
        .editor
        .run_command_with("graph.param", Some("speed remove"));
    assert!(refused.is_ok_and(|a| a.is_empty()));
    assert!(h.editor.status.contains("used by"), "{}", h.editor.status);
    // Play: the walker runs; its state is highlighted and the parameters are live.
    h.runtime
        .command(&axiom_core::gameplay::RuntimeCommand::Call {
            capability: "path".into(),
            action: "set_speed".into(),
            args: json!({"id":"walker","speed":2.0}),
        })
        .unwrap();
    for _ in 0..90 {
        h.runtime.step(&Default::default());
    }
    h.frame(vec![]);
    assert!(h.editor.graph_live_for_test().iter().all(|n| *n == 0));
    h.editor.previewing = true;
    h.frame(vec![]);
    let live = h.editor.graph_live_for_test();
    let moving = h.editor.graph_node_index_for_test("move").unwrap();
    assert_eq!(live[moving], 1, "{live:?}");
    let observed = h.editor.graph_observation();
    assert_eq!(observed["live"]["state"], "move", "{observed}");
    assert!(observed["live"]["params"]["speed"].as_f64().unwrap() > 1.5);
    // The Play overlay draws the controller read-only.
    let (editor, runtime) = (&mut h.editor, &h.runtime);
    let _ = h.ctx.run(ui_shell::RawInput::default(), |ctx| {
        editor.play_graph_overlay(ctx, runtime)
    });
}

fn locomotion() -> Harness {
    let mut h = Harness::new(animator_lab());
    let opened = h
        .editor
        .run_command_with("graph.open_controller", Some("locomotion"));
    opened.unwrap();
    for _ in 0..3 {
        h.frame(vec![]);
    }
    h
}

#[test]
fn the_parameters_and_layers_of_a_controller_are_a_form() {
    let mut h = locomotion();
    let write = |h: &mut Harness, actions: Vec<Action>, script: &str| {
        h.commit(actions, &format!("animctl locomotion {script}"));
        h.frame(vec![]);
    };
    // Added by name, then of another kind; what it is without a default is not written.
    let mut actions = h.type_into("controller:add:/parameters", " crouch ");
    assert!(h.editor.graph_unsaved().is_some());
    actions.extend(h.enter());
    write(&mut h, actions, r#"param set crouch {"kind":"float"}"#);
    let mut actions = h.type_into("controller:/parameters/crouch/default", "0.5");
    actions.extend(h.enter());
    write(
        &mut h,
        actions,
        r#"param set crouch {"kind":"float","default":0.5}"#,
    );
    let actions = h.choose("controller:/parameters/crouch/source", "Planar speed");
    let both = r#"param set crouch {"kind":"float","default":0.5,"source":"speed"}"#;
    write(&mut h, actions, both);
    let actions = h.choose("controller:/parameters/crouch", "bool");
    write(&mut h, actions, r#"param set crouch {"kind":"bool"}"#);
    let mut actions = h.click("controller:/parameters/crouch/default");
    actions.extend(h.frame(vec![]));
    let on = r#"param set crouch {"kind":"bool","default":true}"#;
    write(&mut h, actions, on);
    let mut actions = h.click("controller:/parameters/crouch/default");
    actions.extend(h.frame(vec![]));
    write(&mut h, actions, r#"param set crouch {"kind":"bool"}"#);
    // A name it has already, and none: nothing.
    for name in ["speed", " "] {
        let mut actions = h.type_into("controller:add:/parameters", name);
        actions.extend(h.enter());
        assert!(actions.is_empty(), "{name}: {}", actions.len());
        assert!(!h.editor.error, "{name}: {}", h.editor.status);
    }
    // One a condition is about stays.
    let actions = h.choose("controller:more:/parameters/speed", "Remove");
    assert!(actions.is_empty(), "{}", actions.len());
    assert!(h.editor.status.contains("used by"), "{}", h.editor.status);
    let actions = h.choose("controller:more:/parameters/crouch", "Remove");
    write(&mut h, actions, "param remove crouch");

    // What is folded away stays so when something is selected.
    // Layers: each with a name of its own, in an order.
    h.click("controller:/parameters");
    h.click("graph:node:move");
    h.click("graph:node:idle");
    assert!(!h.editor.rects.contains_key("controller:/parameters/speed"));
    let mut actions = h.click("controller:add:/layers");
    actions.extend(h.frame(vec![]));
    write(&mut h, actions, r#"layer set layer {"clip":"bow"}"#);
    let actions = h.choose("controller:/layers/0/mode", "additive");
    let additive = r#"layer set layer {"clip":"bow","mode":"additive"}"#;
    write(&mut h, actions, additive);
    let mut actions = h.click("controller:add:/layers");
    actions.extend(h.frame(vec![]));
    let second = r#"layer set layer_2 {"clip":"bow","mode":"additive"}"#;
    write(&mut h, actions, second);
    let actions = h.choose("controller:more:/layers/1", "Move Up");
    let of = |name: &str| json!({"name":name,"clip":"bow","mode":"additive"});
    let set = |all: serde_json::Value| {
        format!("set resources[id=animation.controllers] /controllers/locomotion/layers {all}")
    };
    h.commit(actions, &set(json!([of("layer_2"), of("layer")])));
    h.frame(vec![]);
    // Another name in the same place.
    let mut actions = h.type_into("controller:/layers/0/name", "arms");
    actions.extend(h.enter());
    h.commit(actions, &set(json!([of("arms"), of("layer")])));
    h.frame(vec![]);
    let actions = h.choose("controller:more:/layers/0", "Remove");
    write(&mut h, actions, "layer remove arms");
    // The bones of its mask are typed.
    h.click("controller:/layers/0/mask");
    h.click("controller:/layers/0/mask/bones");
    let mut actions = h.type_into("controller:add:/layers/0/mask/bones", "Head");
    actions.extend(h.enter());
    let masked = r#"layer set layer {"clip":"bow","mode":"additive","mask":{"bones":["Head"]}}"#;
    write(&mut h, actions, masked);
    let actions = h.choose("controller:more:/layers/0", "Remove");
    write(&mut h, actions, "layer remove layer");
    assert!(h.editor.graph_unsaved().is_none());
}

#[test]
fn a_motion_is_a_clip_or_a_tree_of_them() {
    let mut h = locomotion();
    h.click("graph:node:idle");
    let write = |h: &mut Harness, actions: Vec<Action>, state: serde_json::Value| {
        h.commit(
            actions,
            &format!("animctl locomotion state set idle {state}"),
        );
        h.frame(vec![]);
    };
    let clip = json!({"kind":"clip","clip":"idle"});
    let mut twice = clip.clone();
    twice["speed"] = json!(2.0);
    for (typed, motion) in [("2", &twice), ("1", &clip)] {
        let mut actions = h.type_into("form:/motion/speed", typed);
        actions.extend(h.enter());
        write(&mut h, actions, json!({ "motion": motion }));
    }
    let actions = h.choose("form:/motion", "1D blend tree");
    let mut tree = json!({"kind":"blend1d","parameter":"speed","points":[{"at":0.0,"clip":"bow"}]});
    write(&mut h, actions, json!({ "motion": tree }));
    // It goes by a number: not by the trigger.
    h.click("form:/motion/parameter");
    let menu = h.editor.panel_menu.take().expect("a menu");
    assert_eq!((menu.items)(&h.editor).len(), 1);
    // The last point stays; new ones come after it.
    h.click("form:more:/motion/points/0");
    let menu = h.editor.panel_menu.take().expect("a menu");
    let off = (menu.items)(&h.editor);
    let off: Vec<_> = off.iter().map(|item| item.disabled).collect();
    assert_eq!(off, [true, true, false, true]);
    let mut actions = h.click("form:add:/motion/points");
    actions.extend(h.frame(vec![]));
    tree["points"] = json!([{"at":0.0,"clip":"bow"},{"at":1.0,"clip":"bow"}]);
    write(&mut h, actions, json!({ "motion": tree }));
    let actions = h.choose("form:more:/motion/points/1", "Insert a Copy Before");
    tree["points"] =
        json!([{"at":0.0,"clip":"bow"},{"at":0.5,"clip":"bow"},{"at":1.0,"clip":"bow"}]);
    write(&mut h, actions, json!({ "motion": tree }));
    let actions = h.choose("form:/motion/points/2/clip", "run");
    tree["points"][2]["clip"] = json!("run");
    write(&mut h, actions, json!({ "motion": tree }));
    // How fast it is played by a parameter, and not.
    let actions = h.choose("form:/speed_parameter", "speed");
    write(
        &mut h,
        actions,
        json!({"motion": tree, "speed_parameter": "speed"}),
    );
    let actions = h.choose("form:/speed_parameter", "(none)");
    write(&mut h, actions, json!({ "motion": tree }));
    let actions = h.choose("form:/motion", "Rest pose");
    write(&mut h, actions, json!({}));
    // A 2D tree is about two parameters.
    let mut actions = h.type_into("controller:add:/parameters", "turn");
    actions.extend(h.enter());
    h.commit(
        actions,
        r#"animctl locomotion param set turn {"kind":"float"}"#,
    );
    h.frame(vec![]);
    let actions = h.choose("form:/motion", "2D blend tree");
    let mut tree = json!({"kind":"blend2d","parameters":["speed","turn"],
        "points":[{"at":[0.0,0.0],"clip":"bow"}]});
    write(&mut h, actions, json!({ "motion": tree }));
    assert!(!h.editor.rects.contains_key("form:add:/motion/parameters"));
    let mut actions = h.click("form:add:/motion/points");
    actions.extend(h.frame(vec![]));
    tree["points"] = json!([{"at":[0.0,0.0],"clip":"bow"},{"at":[0.0,1.0],"clip":"bow"}]);
    write(&mut h, actions, json!({ "motion": tree }));
}

#[test]
fn a_condition_asks_what_its_parameter_can_say() {
    let mut h = locomotion();
    h.click("graph:edge:0");
    assert_eq!(h.editor.graph.selected, Some(Sel::Transition(0)));
    let mut t = json!({"from":"idle","to":"move","duration":0.25,
        "conditions":[{"param":"speed","op":"gt","value":0.2}]});
    let write = |h: &mut Harness, actions: Vec<Action>, t: &serde_json::Value| {
        h.commit(actions, &format!("animctl locomotion transition set 0 {t}"));
        h.frame(vec![]);
    };
    // With an exit time and without one.
    let mut actions = h.type_into("form:/exit_time", "0.5");
    actions.extend(h.enter());
    t["exit_time"] = json!(0.5);
    write(&mut h, actions, &t);
    h.click("form:/exit_time");
    let mut actions = h.frame(vec![key(Key::Backspace, Modifiers::NONE)]);
    actions.extend(h.enter());
    t.as_object_mut().unwrap().remove("exit_time");
    write(&mut h, actions, &t);
    // While a write is on its way, what is picked is seen at once, and written after it.
    h.editor.saving = 1;
    assert!(h.choose("form:/conditions/0/param", "wave").is_empty());
    assert!(!h.editor.rects.contains_key("form:/conditions/0/value"));
    assert!(h.choose("form:/conditions/0/param", "speed").is_empty());
    h.editor.saving = 0;
    let mut actions = h.frame(vec![]);
    actions.extend(h.frame(vec![]));
    t["conditions"] = json!([{"param":"speed","op":"gt"}]);
    write(&mut h, actions, &t);
    // Of a parameter of another kind: another question, without a number.
    let actions = h.choose("form:/conditions/0/param", "wave");
    t["conditions"] = json!([{"param":"wave","op":"trigger"}]);
    write(&mut h, actions, &t);
    assert!(!h.editor.rects.contains_key("form:/conditions/0/value"));
    let actions = h.choose("form:/conditions/0/param", "speed");
    t["conditions"] = json!([{"param":"speed","op":"gt"}]);
    write(&mut h, actions, &t);
    let actions = h.choose("form:/conditions/0/op", "<");
    t["conditions"][0]["op"] = json!("lt");
    write(&mut h, actions, &t);
    let mut actions = h.type_into("form:/conditions/0/value", "3");
    actions.extend(h.enter());
    t["conditions"][0]["value"] = json!(3.0);
    write(&mut h, actions, &t);
    let actions = h.choose("form:more:/conditions/0", "Remove");
    t.as_object_mut().unwrap().remove("conditions");
    // A transition with nothing to wait for would be refused; it is written as asked.
    let written = json!(actions
        .iter()
        .find_map(|a| match a {
            Action::Write { request, .. } => Some(request),
            _ => None,
        })
        .expect("written"));
    let of = &written["edits"][0]["value"]["controllers"]["locomotion"]["transitions"][0];
    assert_eq!(*of, t);
}

#[test]
fn in_play_the_parameters_are_those_of_the_entity() {
    let mut h = locomotion();
    h.runtime.step(&Default::default());
    h.editor.previewing = true;
    for _ in 0..3 {
        h.frame(vec![]);
    }
    assert!(!h.editor.rects.contains_key("controller:/parameters/speed"));
    let param = |actions: &[Action]| {
        let args = |a: &Action| match a {
            Action::PlayClip { action, args, .. } if action == "param" => Some(args.clone()),
            _ => None,
        };
        actions.iter().filter_map(args).collect::<Vec<_>>()
    };
    let actions = h.click("controller:/wave");
    assert_eq!(
        param(&actions),
        [json!({"entity":"walker","name":"wave","value":true})]
    );
    assert_eq!(actions.len(), 1);
    let mut actions = h.type_into("controller:/speed", "1.5");
    actions.extend(h.enter());
    assert_eq!(
        param(&actions),
        [json!({"entity":"walker","name":"speed","value":1.5})]
    );
    // What is selected is shown, not edited.
    h.click("graph:node:idle");
    assert!(h.click("form:/motion/looping").is_empty());
    h.click("graph:edge:0");
    assert!(h.click("form:add:/conditions").is_empty());
    assert!(h.frame(vec![]).is_empty() && h.editor.graph_unsaved().is_none());
    h.editor.previewing = false;
    h.frame(vec![]);
    h.frame(vec![]);
    assert!(h.editor.rects.contains_key("controller:/parameters/speed"));
    assert!(h.editor.graph_unsaved().is_none());
}

#[test]
fn the_forms_of_the_animator_are_drawn() {
    use super::panel::testing::picture;
    let mut h = locomotion();
    let shoot = |h: &mut Harness, name: &str| {
        picture(&mut h.editor, &h.runtime, name, [1280, 1024]);
        assert!(!h.editor.error, "{name}: {}", h.editor.status);
        h.frame(vec![]);
        h.frame(vec![]);
    };
    h.click("graph:node:move");
    shoot(&mut h, "animator_state");
    h.click("graph:edge:0");
    shoot(&mut h, "animator_transition");
    h.runtime.step(&Default::default());
    h.editor.previewing = true;
    shoot(&mut h, "animator_play");
}

/// R8 F3: an agent opening another graph (`editor_view {command:"graph.open"}` or
/// `{open:"graph:M"}`) never commits the state the person is typing; the person's own
/// switch (menu, palette) still commits it as before.
#[test]
fn remote_graph_open_refuses_to_commit_the_persons_draft() {
    let mut h = Harness::new(town());
    h.editor
        .run_command_with("graph.open", Some("lumi"))
        .unwrap();
    h.frame(vec![]);
    let mut typed = h.store.current().unwrap().1.resources["fsm.machines"]["machines"]["lumi"]
        ["states"]["idle"]
        .clone();
    typed["clip"] = json!("wave");
    h.editor.graph_type_into_state_for_test("idle", typed);
    for refused in [
        h.editor
            .remote_command("graph.open", Some("shopkeeper"))
            .map(|_| ()),
        h.editor.remote_open("graph:shopkeeper"),
        h.editor.remote_command("graph.add_state", None).map(|_| ()),
    ] {
        let error = refused.expect_err("refused");
        let response = axiom_core::error_response(&error);
        assert_eq!(response["diagnostics"][0]["code"], "editor_dirty");
        assert!(
            format!("{error:#}").contains("Graphs state 'idle' of lumi"),
            "{error:#}"
        );
    }
    assert_eq!(h.editor.graph.machine.as_deref(), Some("lumi"));
    // Reopening the open graph only focuses the Graphs tab: allowed, the draft stays
    // (R8 F3 recheck), through every path and the host's pre-check.
    h.editor.remote_command("graph.open", Some("lumi")).unwrap();
    h.editor.remote_open("graph:lumi").unwrap();
    h.editor
        .check_remote(&[], None, None, Some(("graph.open", Some("lumi"))), None)
        .unwrap();
    assert!(h.editor.graph_unsaved().is_some(), "the draft stays");
    // View-only graph commands still work for the agent.
    h.editor.remote_command("graph.zoom", Some("in")).unwrap();
    // The person's own switch commits the draft (one write, as before).
    let actions = h
        .editor
        .run_command_with("graph.open", Some("shopkeeper"))
        .unwrap();
    assert!(matches!(actions.as_slice(), [Action::Write { .. }]));
}

#[test]
fn the_toolbar_switches_views_opens_and_creates_machines() {
    let mut h = Harness::lumi_open(town());
    h.click("graph:view:Rules");
    assert_eq!(h.editor.graph.view, View::Rules);
    h.frame(vec![]);
    assert!(!h.editor.rects.contains_key("graph:canvas"));
    assert!(!h.editor.rects.contains_key("graph:graph.add_state"));
    h.click("graph:view:State machine");
    h.frame(vec![]);
    // Nothing is selected: Delete and Set initial do nothing and say why.
    assert!(h.click("graph:graph.delete").is_empty());
    let at = h.rect("graph:graph.delete").center();
    // A press hides the tooltip of its control until the pointer comes back.
    h.frame(vec![Event::PointerMoved(Pos2::ZERO)]);
    h.frame(vec![Event::PointerMoved(at)]);
    for _ in 0..60 {
        h.frame(vec![]);
    }
    let why = h.editor.command_blocked("graph.delete").unwrap();
    assert_eq!(h.editor.panels.tooltip("graph_bar").as_deref(), Some(why));
    h.click("graph:machine");
    assert!(h.pick("shopkeeper").is_empty());
    assert_eq!(h.editor.graph.machine.as_deref(), Some("shopkeeper"));
    h.frame(vec![]);
    // A new one: the field takes the keys, Enter creates it.
    h.click("graph:new");
    h.click("graph:new:name");
    h.frame(vec![Event::Text("guard".into())]);
    let actions = h.frame(vec![key(Key::Enter, Modifiers::NONE)]);
    h.commit(actions, "fsm guard create");
    assert_eq!(h.editor.graph.machine.as_deref(), Some("guard"));
    assert!(!h.editor.rects.contains_key("graph:new:name"), "closed");
    // An empty name creates nothing.
    h.click("graph:new");
    assert!(h.click("graph:new:create").is_empty());
}

#[test]
fn context_menus_name_what_is_under_the_pointer() {
    let mut h = Harness::lumi_open(town());
    let right = PointerButton::Secondary;
    // An empty place: a state there.
    let at = h.rect("graph:canvas").min + vec2(500.0, 300.0);
    h.click_at(at, right);
    h.pick("Add state here");
    let actions = h.frame(vec![]);
    h.commit(
        actions,
        "fsm lumi state add state; fsm lumi node state 500,300",
    );
    // A transition: one place up.
    let edge = h.rect("graph:edge:1").center();
    h.click_at(edge, right);
    h.pick("Raise priority");
    let actions = h.frame(vec![]);
    assert_eq!(h.editor.graph.selected, Some(Sel::Transition(0)));
    h.commit(actions, "fsm lumi transition move 1 0");
    // Rename: the state's name field has the keyboard.
    let node = h.rect("graph:node:state").center();
    h.click_at(node, right);
    h.pick("Rename…");
    h.frame(vec![]);
    h.frame(vec![key(Key::A, Modifiers::COMMAND)]);
    h.frame(vec![Event::Text("rest".into())]);
    let actions = h.frame(vec![key(Key::Enter, Modifiers::NONE)]);
    h.commit(actions, "fsm lumi state rename state rest");
    // A revision while a menu is open closes it: no entry is for another element.
    let node = h.rect("graph:node:rest").center();
    h.click_at(node, right);
    let mut bars = Driver::new(&h.editor);
    assert!(bars.open_panel_menu(&mut h.editor));
    assert!(bars.check_panel_menu(&h.editor, &h.ctx));
    let external = acl(&h.store.current().unwrap().1, "fsm lumi state add aaa");
    h.editor.update(h.editor.rev + 1, external, false);
    h.frame(vec![]);
    bars.frame(&h.editor);
    assert!(!bars.check_panel_menu(&h.editor, &h.ctx));
}

#[test]
fn a_lost_drag_writes_nothing_and_an_idle_graph_is_not_drawn_again() {
    let mut h = Harness::lumi_open(town());
    let from = h.rect("graph:node:stroll").center();
    let press = Harness::press(from, PointerButton::Primary, true);
    h.frame(vec![Event::PointerMoved(from), press]);
    h.frame(vec![Event::PointerMoved(from + vec2(90.0, 50.0))]);
    let moved = h.rect("graph:node:stroll").center();
    assert_eq!(moved, from + vec2(90.0, 50.0));
    h.frame(vec![Event::WindowFocused(false)]);
    h.frame(vec![]);
    assert_eq!(h.rect("graph:node:stroll").center(), from, "back");
    let up = Harness::press(from, PointerButton::Primary, false);
    assert!(h.frame(vec![up]).is_empty());
    // Pan with the middle button, also past the edge of the canvas.
    let canvas = h.rect("graph:canvas");
    let (a, b) = (
        canvas.min + vec2(500.0, 300.0),
        canvas.min - vec2(20.0, 0.0),
    );
    let middle = |at, down| Harness::press(at, PointerButton::Middle, down);
    h.frame(vec![Event::PointerMoved(a), middle(a, true)]);
    h.frame(vec![Event::PointerMoved(b)]);
    assert!(h.frame(vec![middle(b, false)]).is_empty());
    assert_eq!(h.rect("graph:canvas"), canvas);
    let panned = h.editor.graph.canvas_view_for_test().pan;
    assert_eq!(panned, b - a);
    h.frame(vec![Event::PointerMoved(canvas.max + vec2(5.0, 5.0))]);
    h.frame(vec![]);
    h.editor.panels.mark_drawn();
    let paints = h.editor.graph.paints_for_test();
    for _ in 0..30 {
        assert!(h.frame(vec![]).is_empty());
    }
    assert!(!h.editor.panels.stale("graph"));
    assert!(!h.editor.panels.stale("graph_bar"));
    assert_eq!(h.editor.graph.paints_for_test(), paints);
}

#[test]
fn a_drag_ends_when_the_graph_is_hidden() {
    let mut h = Harness::lumi_open(town());
    let left = |at, down| Harness::press(at, PointerButton::Primary, down);
    // A node, a link from its port, and the view.
    for (key, right) in [
        ("graph:node:stroll", 0.0),
        ("graph:node:stroll", 0.5),
        ("", 0.0),
    ] {
        let from = if key.is_empty() {
            h.rect("graph:canvas").min + vec2(500.0, 300.0)
        } else {
            h.rect(key).center() + vec2(h.rect(key).width() * right, 0.0)
        };
        let (node, pan) = (
            h.rect("graph:node:stroll"),
            h.editor.graph.canvas_view_for_test().pan,
        );
        h.frame(vec![Event::PointerMoved(from), left(from, true)]);
        h.frame(vec![Event::PointerMoved(from + vec2(9.0, 9.0))]);
        for layout in ["Tall Inspector", "graph-test"] {
            h.editor
                .run_command_with("layout.load", Some(layout))
                .unwrap();
            assert!(h.frame(vec![]).is_empty());
        }
        let to = h.rect("graph:node:idle").center();
        let mut actions = h.frame(vec![Event::PointerMoved(to)]);
        actions.extend(h.frame(vec![left(to, false)]));
        actions.extend(h.frame(vec![]));
        assert!(actions.is_empty(), "{key} {right}");
        let after = (
            h.rect("graph:node:stroll"),
            h.editor.graph.canvas_view_for_test().pan,
        );
        // The view may have moved by the 9 points before it was hidden, no more.
        let moved = (after.0.min - node.min)
            .length()
            .max((after.1 - pan).length());
        assert!(moved < 13.0, "{key} {right}: {moved}");
        assert!(key.is_empty() || moved == 0.0, "{key} {right}: {moved}");
    }
}

#[test]
fn keys_for_the_name_field_are_no_shortcuts() {
    let mut h = Harness::lumi_open(town());
    h.editor.select(Some("npc/lumi".into()));
    h.frame(vec![]);
    h.click("graph:new");
    h.click("graph:new:name");
    let delete = || vec![key(Key::Delete, Modifiers::NONE)];
    h.frame(vec![Event::Text("ab".into())]);
    assert!(h.frame(delete()).is_empty());
    assert!(h.frame(vec![Event::Cut]).is_empty());
    // Without the field the same key is the editor's.
    h.click("graph:new");
    h.frame(vec![]);
    assert!(!h.frame(delete()).is_empty());
}

#[test]
fn a_problem_node_says_what_is_wrong() {
    let mut world = town();
    world.resources.get_mut("fsm.machines").unwrap()["machines"]["lumi"]["states"]["lonely"] =
        json!({"action":{"kind":"stop"}});
    let mut h = Harness::lumi_open(world);
    let mut tip = |key: &str| {
        let at = h.rect(key).center();
        h.frame(vec![Event::PointerMoved(at)]);
        for _ in 0..60 {
            h.frame(vec![]);
        }
        h.editor.panels.tooltip("graph")
    };
    assert!(tip("graph:node:lonely").is_some_and(|t| t.contains("lonely")));
    assert_eq!(tip("graph:node:idle"), None);
}
