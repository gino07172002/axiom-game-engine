//! Observation of plugin state (engine separation M5, AI-04): what a plugin contributes is
//! projectable with `observe_delta` fields under a byte budget, and a world without the
//! gameplay installed or used reports no gameplay fields at all (no fake zeros).
use axiom_core::{observe::ObservationHistory, ContentPackage, World};
use axiom_runtime::world::{ActionMap, RuntimeRegistry, WorldRuntime};
use serde_json::Value;

/// Top-level keys gameplay plugins add (FPS flattens its summary; `fps` itself is the frame
/// rate every runtime reports).
const GAMEPLAY_KEYS: [&str; 11] = [
    "rts",
    "fps_revision",
    "player_health",
    "enemies_alive",
    "action",
    "combat",
    "rhythm",
    "showcase",
    "health",
    "stats",
    "kills",
];

fn pack(name: &str, registry: &RuntimeRegistry) -> World {
    ContentPackage::load(
        concat!(env!("CARGO_MANIFEST_DIR"), "/../../content/").to_owned() + name,
        &registry.authoring,
    )
    .unwrap()
    .world
}
fn raw(r: &WorldRuntime) -> Value {
    serde_json::to_value(r.observation()).unwrap()
}
fn gameplay_keys(observation: &Value) -> Vec<String> {
    observation
        .as_object()
        .unwrap()
        .keys()
        .filter(|k| GAMEPLAY_KEYS.contains(&k.as_str()))
        .cloned()
        .collect()
}

#[test]
fn worlds_without_gameplay_report_no_gameplay_fields() {
    for (name, registry) in [
        ("base", axiom_runtime::base_registry()),
        ("standard", axiom_runtime::standard_registry()),
        ("official", axiom_official::official_registry()),
    ] {
        let mut r = WorldRuntime::new(pack("empty", &registry), 1, registry).unwrap();
        r.step(&ActionMap::default());
        let observation = raw(&r);
        assert!(
            gameplay_keys(&observation).is_empty(),
            "{name}: {:?}",
            gameplay_keys(&observation)
        );
    }
}

#[test]
fn plugin_metrics_are_projected_within_a_byte_budget() {
    let registry = axiom_official::official_registry();
    let mut r = WorldRuntime::new(pack("rts", &registry), 1, registry).unwrap();
    for _ in 0..30 {
        r.step(&ActionMap::default());
    }
    let observation = raw(&r);
    assert_eq!(
        gameplay_keys(&observation),
        ["rts"],
        "only what the content uses"
    );
    let mut history = ObservationHistory::default();
    let fields = vec!["/rts".to_owned()];
    // Projected: the response holds the plugin's metrics and nothing unrequested.
    let first = history
        .observe(&observation, None, &fields, 0, Some(65536))
        .unwrap();
    let snapshot = &first["snapshot"];
    assert!(snapshot["rts"].is_object(), "{first}");
    assert!(snapshot.get("systems").is_none(), "{first}");
    // Budgeted: a response over max_bytes is refused explicitly, not cut silently.
    let error = format!(
        "{:#}",
        history
            .observe(&observation, None, &fields, 0, Some(256))
            .unwrap_err()
    );
    assert!(error.contains("max_bytes"), "{error}");
    // Deltas: after more ticks only changes under the projection are reported.
    let cursor = first["cursor"].as_str().unwrap().to_owned();
    for _ in 0..30 {
        r.step(&ActionMap::default());
    }
    let next = history
        .observe(&raw(&r), Some(&cursor), &fields, 0, Some(65536))
        .unwrap();
    assert_eq!(next["reset"], false, "{next}");
    for change in next["changes"].as_array().into_iter().flatten() {
        assert!(
            change["path"].as_str().unwrap().starts_with("/rts"),
            "{change}"
        );
    }
}
