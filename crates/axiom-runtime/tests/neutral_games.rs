//! Games without gameplay plugins (engine separation M6, EXT-02): the physics sandbox and
//! the joint puzzle run their committed scenarios on the neutral `standard_registry()`,
//! which installs no plugin, no health and no combat, and end exactly as on the official
//! composition.
use axiom_core::ContentPackage;
use axiom_runtime::{
    scenario::{self, Scenario},
    world::RuntimeRegistry,
};
use std::path::Path;

fn root() -> &'static Path {
    Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../.."))
}

#[test]
fn the_neutral_registry_carries_no_gameplay() {
    let neutral = axiom_runtime::standard_registry();
    assert!(neutral.plugins.is_empty(), "{:?}", neutral.plugins);
    assert!(!neutral.authoring.components.contains_key("core.health"));
    assert!(
        neutral.extensions.is_empty(),
        "no health, no combat session"
    );
    for capability in ["rts", "fps", "action", "combat", "rhythm", "showcase"] {
        assert!(
            !neutral.authoring.capabilities.contains_key(capability),
            "{capability}"
        );
    }
}

#[test]
fn sandbox_and_puzzle_scenarios_pass_on_the_neutral_registry() {
    for (pack, case) in [("physics-lab", "physics-lab"), ("joint-lab", "joint-lab")] {
        let text =
            std::fs::read_to_string(root().join(format!("examples/{case}.scenario.json"))).unwrap();
        let run = |registry: RuntimeRegistry| {
            let world =
                ContentPackage::load(root().join("content").join(pack), &registry.authoring)
                    .unwrap_or_else(|e| panic!("{pack}: {e:#}"))
                    .world;
            let s: Scenario = serde_json::from_str(&text).unwrap();
            scenario::run(world, 1, registry, s).unwrap_or_else(|e| panic!("{case}: {e:#}"))
        };
        let neutral = run(axiom_runtime::standard_registry());
        let official = run(axiom_official::official_registry());
        assert_eq!(neutral["ok"], true, "{case}: {neutral}");
        assert_eq!(neutral["state_hash"], official["state_hash"], "{case}");
        assert_eq!(neutral["assertions"], official["assertions"], "{case}");
    }
}
