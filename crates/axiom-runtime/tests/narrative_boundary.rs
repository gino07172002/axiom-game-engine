//! Narrative boundary (engine separation M5, UI-02): ADV games are generic narrative, events,
//! behavior, UI documents and locale; they need no gameplay plugin. Every committed ADV
//! scenario ends the same way (same ending, assertions, state hash) on the neutral
//! `standard_registry()` as on the all-official composition.
use axiom_core::{ContentPackage, World};
use axiom_runtime::{
    scenario::{self, Scenario},
    world::RuntimeRegistry,
};
use std::path::Path;

fn root() -> &'static Path {
    Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../.."))
}
fn adv(registry: &RuntimeRegistry) -> World {
    ContentPackage::load(root().join("content/adv"), &registry.authoring)
        .unwrap()
        .world
}

#[test]
fn adv_scenarios_run_on_the_neutral_composition_like_on_the_official_one() {
    let cases = ["adv-departure", "adv-english", "adv-rescue", "adv-stranded"];
    for case in cases {
        let text =
            std::fs::read_to_string(root().join(format!("examples/{case}.scenario.json"))).unwrap();
        let run = |registry: RuntimeRegistry| {
            let s: Scenario = serde_json::from_str(&text).unwrap();
            scenario::run(adv(&registry), 1, registry, s)
                .unwrap_or_else(|e| panic!("{case}: {e:#}"))
        };
        let neutral = run(axiom_runtime::standard_registry());
        let official = run(axiom_official::official_registry());
        assert_eq!(neutral["state_hash"], official["state_hash"], "{case}");
        assert_eq!(neutral["assertions"], official["assertions"], "{case}");
        assert!(neutral["state_hash"]
            .as_str()
            .is_some_and(|h| h.len() == 16));
    }
}
