//! UI boundary audit (engine separation M5, UI-01): the generic simulation SDK names no UI
//! backend. egui appears only in the hosts; the plugins that draw HUDs and the authoring core do not
//! depend on it at all.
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
        // Code only: the documentation may name the backend.
        let code = trait_block(&world, name)
            .lines()
            .filter(|l| !l.trim_start().starts_with("//"))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(!code.contains("egui"), "{name} mentions egui");
    }
    // The extension SDK (shared plugin state and hooks) is backend-free too.
    assert!(!source("src/extension.rs").contains("egui"));
}

/// The game's interface is drawn by Axiom UI alone: nothing in its modules is egui's.
#[test]
fn the_games_interface_names_no_egui() {
    for file in [
        "bound_ui",
        "content_hud",
        "marks",
        "play_bars",
        "plugin_hud",
        "ui",
        "ui_effects",
    ] {
        let text = source(&format!("src/{file}.rs"));
        let code = text.lines().filter(|l| !l.trim_start().starts_with("//"));
        let named: Vec<_> = { code }.filter(|l| l.contains("egui")).collect();
        assert!(named.is_empty(), "{file}: {named:?}");
    }
}

#[test]
fn the_plugins_name_no_ui_backend() {
    let plugins = Path::new(env!("CARGO_MANIFEST_DIR")).join("../plugins");
    let mut checked = 0;
    for plugin in std::fs::read_dir(plugins).unwrap() {
        let manifest = plugin.unwrap().path().join("Cargo.toml");
        let Ok(text) = std::fs::read_to_string(&manifest) else {
            continue;
        };
        for backend in ["egui", "axiom-ui"] {
            let named = |l: &str| l.trim_start().starts_with(backend);
            assert!(!text.lines().any(named), "{manifest:?} names {backend}");
        }
        checked += 1;
    }
    assert!(checked >= 6, "{checked} plugins found");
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
