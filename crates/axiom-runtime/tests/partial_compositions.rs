//! Games on partial compositions (engine separation M6, EXT-03): an RTS game on a host with
//! only the RTS stack, and the mixed RTS/Action pack (`content/m4`) on a host with only RTS,
//! Action and what they share. Each ends exactly as on the all-official host, and a pack that
//! needs a genre the host lacks is refused instead of running without it.
use axiom_core::ContentPackage;
use axiom_runtime::{
    scenario::{self, Scenario},
    world::RuntimeRegistry,
};
use serde_json::Value;
use std::path::Path;

fn root() -> &'static Path {
    Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../.."))
}

/// The same composition as `axiom-player-rts`.
fn rts_host() -> RuntimeRegistry {
    let mut registry = axiom_runtime::standard_registry();
    registry.try_add(axiom_plugin_stats::StatsPlugin).unwrap();
    registry.try_add(axiom_plugin_combat::CombatPlugin).unwrap();
    registry.try_add(axiom_plugin_rts::RtsPlugin).unwrap();
    registry
}

fn mixed_host() -> RuntimeRegistry {
    let mut registry = rts_host();
    registry.try_add(axiom_plugin_action::ActionPlugin).unwrap();
    registry
}

fn run(registry: RuntimeRegistry, pack: &str, case: &str) -> anyhow::Result<Value> {
    let world = ContentPackage::load(root().join("content").join(pack), &registry.authoring)?.world;
    let text = std::fs::read_to_string(root().join(format!("examples/{case}.scenario.json")))?;
    let s: Scenario = serde_json::from_str(&text)?;
    scenario::run(world, 1, registry, s)
}

fn same_ending(host: fn() -> RuntimeRegistry, pack: &str, case: &str) {
    let partial = run(host(), pack, case).unwrap_or_else(|e| panic!("{case}: {e:#}"));
    let official = run(axiom_official::official_registry(), pack, case).unwrap();
    assert_eq!(partial["ok"], true, "{case}: {partial}");
    assert_eq!(partial["state_hash"], official["state_hash"], "{case}");
    assert_eq!(partial["assertions"], official["assertions"], "{case}");
}

#[test]
fn hosts_hold_only_the_genres_they_compose() {
    let rts = rts_host().plugins;
    let mixed = mixed_host().plugins;
    for absent in ["axiom.fps", "axiom.rhythm", "axiom.showcase"] {
        assert!(!rts.iter().chain(&mixed).any(|id| id == absent), "{absent}");
    }
    assert!(!rts.iter().any(|id| id == "axiom.action"), "{rts:?}");
    assert!(mixed.iter().any(|id| id == "axiom.action"), "{mixed:?}");
}

#[test]
fn an_rts_game_runs_on_the_single_genre_host() {
    same_ending(rts_host, "rts-bench", "rts-functional");
}

#[test]
fn the_mixed_rts_action_pack_runs_on_its_own_composition() {
    same_ending(mixed_host, "m4", "m4-joint");
    same_ending(mixed_host, "m4", "m4-support");
}

#[test]
fn a_pack_needing_a_missing_genre_is_refused() {
    let refused = run(rts_host(), "m4", "m4-joint");
    let error = format!("{:#}", refused.expect_err("m4 needs the Action plugin"));
    assert!(error.contains("action"), "{error}");
}
