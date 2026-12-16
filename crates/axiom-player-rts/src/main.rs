//! A single-genre player (engine separation M5, PKG-03): the generic engine modules plus
//! only what an RTS game needs (health, shared combat, RTS). `game.json` plugins outside this
//! composition are refused at launch; its dependency closure holds no other genre (engine
//! separation M6, EXT-03). Used by `scripts/player-composition-smoke.ps1`.
#![windows_subsystem = "windows"]

fn main() {
    let mut registry = axiom_runtime::standard_registry();
    for added in [
        registry.try_add(axiom_plugin_stats::StatsPlugin),
        registry.try_add(axiom_plugin_combat::CombatPlugin),
        registry.try_add(axiom_plugin_rts::RtsPlugin),
    ] {
        added.expect("RTS composition");
    }
    axiom_player::main_with(registry);
}
