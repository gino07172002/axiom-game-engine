//! The built-in player: `axiom-player.exe` with the engine's installed systems only.
#![windows_subsystem = "windows"]

fn main() {
    axiom_player::main_with(axiom_runtime::installed_registry());
}
