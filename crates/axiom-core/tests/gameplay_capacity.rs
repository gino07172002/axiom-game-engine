use axiom_core::{gameplay::CompiledGameplay, Diagnostic, Registry, World};
use serde_json::{json, Map, Value};

fn world() -> World {
    let mut w = World::empty("capacity-test");
    w.capabilities
        .extend([("behavior".into(), 1), ("ui".into(), 1)]);
    w.systems.push("behavior.execute".into());
    w.resources.insert("behavior.program".into(), json!({}));
    w
}

fn assert_over_budget(w: &World, registry: &Registry, path: &str, message: &str) {
    let Err(err) = w.compile(registry) else {
        panic!("accepted over-budget world");
    };
    let diag = err
        .downcast_ref::<Diagnostic>()
        .unwrap_or_else(|| panic!("{err:#}"));
    assert_eq!(diag.path, path);
    assert_eq!(diag.message, message);
}

#[test]
fn gameplay_event_and_rule_capacity() {
    let mut w = world();
    let events: Map<_, _> = (0..256)
        .map(|i| (format!("event_{i:03}"), json!({})))
        .collect();
    let rules: Vec<_> = (0..512)
        .map(|i| {
            json!({
                "id": format!("rule_{i:03}"), "event": format!("event_{:03}", i / 2), "actions": [],
            })
        })
        .collect();
    w.resources.insert(
        "behavior.program".into(),
        json!({"events":events, "rules":rules}),
    );
    let registry = Registry::core();
    w.compile(&registry).unwrap();
    let compiled = CompiledGameplay::compile(&w).unwrap();
    assert_eq!(compiled.event_ids[255], "event_255");
    assert_eq!(compiled.rules[255][1].id, "rule_511");

    w.resources.get_mut("behavior.program").unwrap()["events"]["extra"] = json!({});
    assert_over_budget(
        &w,
        &registry,
        "/resources/behavior.program/events",
        "257 events (at most 256)",
    );
    let p = w.resources.get_mut("behavior.program").unwrap();
    p["events"].as_object_mut().unwrap().remove("extra");
    p["rules"]
        .as_array_mut()
        .unwrap()
        .push(json!({"id":"extra","event":"event_255","actions":[]}));
    assert_over_budget(
        &w,
        &registry,
        "/resources/behavior.program/rules",
        "513 rules (at most 512)",
    );
}

fn widget(id: &str) -> Value {
    json!({"kind":"text","id":id,"binding":{"kind":"key","id":"label"}})
}

#[test]
fn authored_and_expanded_widgets_share_capacity() {
    let mut w = world();
    let registry = Registry::core();
    let authored: Vec<_> = (0..96).map(|i| widget(&format!("label_{i}"))).collect();
    w.resources.insert(
        "ui.document".into(),
        json!({
            "locale":"en","catalogs":{"en":{"label":"Label"}}, "widgets":authored,
        }),
    );
    w.compile(&registry).unwrap();
    assert_eq!(CompiledGameplay::compile(&w).unwrap().widgets.len(), 96);
    let doc = w.resources.get_mut("ui.document").unwrap();
    doc["widgets"].as_array_mut().unwrap().push(widget("extra"));
    assert_over_budget(
        &w,
        &registry,
        "/resources/ui.document/widgets",
        "97 widgets (at most 96)",
    );

    let doc = w.resources.get_mut("ui.document").unwrap();
    doc["widgets"].as_array_mut().unwrap().truncate(64);
    doc["templates"] = json!({"entry":{"widgets":[widget("entry_{i}")]}});
    doc["uses"] =
        json!([{"id":"list","template":"entry","into":"panel","instances":vec![json!({});32]}]);
    doc["panels"] = json!([{"id":"panel","anchor":"top_left","children":[]}]);
    w.compile(&registry).unwrap();
    assert_eq!(CompiledGameplay::compile(&w).unwrap().widgets.len(), 96);
    w.resources.get_mut("ui.document").unwrap()["widgets"]
        .as_array_mut()
        .unwrap()
        .push(widget("extra"));
    assert_over_budget(
        &w,
        &registry,
        "/resources/ui.document/uses",
        "97 widgets after expansion (at most 96)",
    );
}
