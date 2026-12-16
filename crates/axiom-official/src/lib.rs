//! The all-official composition root (engine separation ADR-SEP-02).
//!
//! `axiom-runtime` is the neutral engine and depends on no gameplay. This crate is the one
//! place that composes the official gameplay plugins for hosts that want all of them: the
//! `axiom` CLI and editor, the stock `axiom-player`, the examples and the legacy test suites.
//! A game that needs only some gameplay starts from [`axiom_runtime::standard_registry`] and
//! adds its plugins itself; nothing in the engine depends on this crate.
use axiom_runtime::world::RuntimeRegistry;

/// Every official plugin, in a fixed order.
pub fn add_official_plugins(registry: &mut RuntimeRegistry) -> anyhow::Result<()> {
    registry.try_add(axiom_plugin_stats::StatsPlugin)?;
    registry.try_add(axiom_plugin_fps::FpsPlugin)?;
    registry.try_add(axiom_plugin_rts::RtsPlugin)?;
    registry.try_add(axiom_plugin_action::ActionPlugin)?;
    registry.try_add(axiom_plugin_combat::CombatPlugin)?;
    registry.try_add(axiom_plugin_rhythm::RhythmPlugin)?;
    registry.try_add(axiom_plugin_showcase::ShowcasePlugin)?;
    Ok(())
}

/// The standard engine plus every official gameplay plugin.
pub fn official_registry() -> RuntimeRegistry {
    let mut registry = axiom_runtime::standard_registry();
    add_official_plugins(&mut registry).expect("official plugins compose without conflicts");
    registry
}

/// The name hosts used before the separation (`axiom_runtime::installed_registry`), kept
/// so existing game crates only change the import.
pub fn installed_registry() -> RuntimeRegistry {
    official_registry()
}
