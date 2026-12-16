//! The stock player: `axiom-player.exe` with the engine and every official plugin
//! (`axiom_official::official_registry`).
#![windows_subsystem = "windows"]

fn main() {
    axiom_player::main_with(axiom_official::official_registry());
}
