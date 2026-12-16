//! UI boundary audit (engine separation M5, UI-01): the generic simulation SDK names no UI
//! backend. egui appears only in the explicit legacy HUD adapter and the hosts, and the
//! authoring core does not depend on it at all.
use std::path::Path;

fn source(path: &str) -> String {
    std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join(path)).unwrap()
}

/// The text of `pub trait NAME` up to its closing brace at column 0.
fn trait_block<'a>(text: &'a str, name: &str) -> &'a str {
    let start = text
        .find(&format!("pub trait {name}"))
        .unwrap_or_else(|| panic!("pub trait {name} not found"));
    let end = text[start..].find("\n}\n").expect("trait end") + start;
    &text[start..end]
}

#[test]
fn the_simulation_traits_name_no_ui_backend() {
    let world = source("src/world.rs");
    for name in ["RuntimeSystem", "Plugin"] {
        // Code only: the documentation may point at the adapter.
        let code = trait_block(&world, name)
            .lines()
            .filter(|l| !l.trim_start().starts_with("//"))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(!code.contains("egui"), "{name} mentions egui");
    }
    // The extension SDK (shared plugin state and hooks) is backend-free too.
    assert!(!source("src/extension.rs").contains("egui"));
    // The adapter is where the HUD meets egui.
    let adapter = source("src/legacy_hud.rs");
    assert!(adapter.contains("pub trait LegacyHud") && adapter.contains("egui::Context"));
}

#[test]
fn the_authoring_core_and_bound_ui_model_do_not_depend_on_egui() {
    let core = std::fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../axiom-core/Cargo.toml"),
    )
    .unwrap();
    assert!(!core.contains("egui"), "axiom-core depends on egui");
    // UI documents, bindings and locale are authored in core (gameplay.rs), not in egui types.
    let gameplay = std::fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../axiom-core/src/gameplay.rs"),
    )
    .unwrap();
    assert!(!gameplay.contains("egui"));
}
