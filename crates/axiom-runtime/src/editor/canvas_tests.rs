//! Pictures of the panels with a canvas, and what they do while nothing happens.
use super::panel::testing::{picture, picture_of};
use super::Editor;
use crate::world::WorldRuntime;
use axiom_core::World;

const SIZE: [u32; 2] = [1600, 900];

fn package(name: &str) -> World {
    axiom_core::ContentPackage::load(
        format!("{}/../../content/{name}", env!("CARGO_MANIFEST_DIR")),
        &crate::installed_registry().authoring,
    )
    .unwrap()
    .world
}

/// An editor on the content `name` that shows only the tabs `tabs`, side by side.
fn editor(name: &str, tabs: [&str; 2]) -> (Editor, WorldRuntime) {
    editor_of(package(name), tabs)
}

fn editor_of(world: World, tabs: [&str; 2]) -> (Editor, WorldRuntime) {
    let runtime = WorldRuntime::new(world.clone(), 1, crate::installed_registry()).unwrap();
    let mut editor = Editor::new(world, 1, None);
    editor.set_component_hints(&crate::installed_registry().authoring);
    editor.prefs.layouts.insert(
        "canvas-test".into(),
        serde_json::json!({"v":1,"main":{"split":"h","fraction":0.7,
            "a":{"tabs":[tabs[0]]},"b":{"tabs":[tabs[1]]}},"windows":[]}),
    );
    editor
        .run_command_with("layout.load", Some("canvas-test"))
        .unwrap();
    (editor, runtime)
}

/// A colour is somewhere in the picture (up to what the way there and back rounds off).
fn has(pixels: &[u8], [r, g, b]: [u8; 3]) -> bool {
    let near = |p: &[u8; 4]| (p.iter().zip([b, g, r])).all(|(a, b)| a.abs_diff(b) <= 2);
    pixels.as_chunks::<4>().0.iter().any(near)
}

/// The states, the initial one's green bar and the arrows of both kinds of graph, and the
/// graph over the game during Play.
#[test]
fn the_graphs_are_drawn() {
    let kinds = [
        ("axiom-town", "graph.open", "lumi", "graph"),
        (
            "animator-lab",
            "graph.open_controller",
            "locomotion",
            "animator",
        ),
    ];
    for (content, command, id, name) in kinds {
        let (mut e, r) = editor(content, ["graphs", "problems"]);
        e.run_command_with(command, Some(id)).unwrap();
        let Some(pixels) = picture(&mut e, &r, name, SIZE) else {
            return;
        };
        for color in [[38, 47, 61], [120, 220, 140], [130, 150, 172]] {
            assert!(has(&pixels, color), "{name}: {color:?}");
        }
        // Another window has another renderer.
        let (mut e, r) = editor(content, ["graphs", "problems"]);
        e.run_command_with(command, Some(id)).unwrap();
        e.previewing = true;
        let name = format!("{name}_overlay");
        let pixels = picture_of(&mut e, &name, [1024, 512], |e, ctx| {
            e.play_graph_overlay(ctx, &r);
        });
        assert!(has(&pixels.unwrap(), [120, 220, 140]), "{name}");
    }
}
