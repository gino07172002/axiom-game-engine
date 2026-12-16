//! The neutral player: `axiom-player-neutral.exe` with the generic engine modules
//! (`axiom_runtime::standard_registry`) and no gameplay plugin. It runs data-only games
//! (narrative, behavior, FSM, physics, UI…); a `game.json` naming a plugin it was not built
//! with is refused before anything is loaded (engine separation M5, PKG-03).
#![windows_subsystem = "windows"]

fn main() {
    axiom_player::main_with(axiom_runtime::standard_registry());
}
