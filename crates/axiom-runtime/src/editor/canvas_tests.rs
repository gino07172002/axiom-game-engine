//! Pictures of the panels with a canvas, and what they do while nothing happens.
use super::panel::testing::{picture, picture_of};
use super::Editor;
use crate::ui_shell;
use crate::world::WorldRuntime;
use axiom_core::World;

const SIZE: [u32; 2] = [1600, 900];

pub(super) fn package(name: &str) -> World {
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
        let pixels = picture_of(&mut e, &name, [1024, 512], None, |e, ctx| {
            e.play_graph_overlay(ctx, &r);
        });
        assert!(has(&pixels.unwrap(), [120, 220, 140]), "{name}");
    }
}

/// The curve, its keys and particles, and the colours of the gradient.
#[test]
fn the_vfx_curve_and_gradient_are_drawn() {
    let (mut e, r) = editor("effects-tour", ["vfx", "problems"]);
    e.run_command_with("vfx.select", Some("fx/01-cpu")).unwrap();
    let Some(pixels) = picture(&mut e, &r, "vfx", SIZE) else {
        return;
    };
    let accent = super::theme::ACCENT;
    assert!(has(&pixels, [accent.r(), accent.g(), accent.b()]));
    // The two colours of the checkerboard, seen through the end of the gradient.
    let bar = e.rects["vfx:gradient"];
    let at = |x: f32, y: f32| {
        let i = (y as usize * SIZE[0] as usize + x as usize) * 4;
        [pixels[i + 2], pixels[i + 1], pixels[i]]
    };
    let (x, y) = (bar.right() - 30.0, bar.top() + 6.0);
    assert_ne!(at(x, y), at(x, y + 12.0));
    let start = at(bar.left() + 10.0, y);
    assert!(start[2] > 180 && start[0] < 60, "{start:?}");
    // A short tab, and one where the boards are side by side.
    picture(&mut e, &r, "vfx-short", [1408, 220]);
    picture(&mut e, &r, "vfx-wide", [2048, 448]);
}

/// A material and the source of its shader with an error in it.
#[test]
fn the_shader_card_is_drawn() {
    let (mut e, r) = editor("shader-lab", ["inspector", "problems"]);
    e.open_material("scanner");
    let shown = shader_with_an_error(&mut e, &r);
    let Some(pixels) = shown else { return };
    for color in [super::theme::ERROR, super::theme::WARNING] {
        assert!(has(&pixels, [color.r(), color.g(), color.b()]), "{color:?}");
    }
}

fn shader_with_an_error(e: &mut Editor, r: &WorldRuntime) -> Option<Vec<u8>> {
    picture(e, r, "shader_ok", SIZE)?;
    let s = &mut e.tuning.shader;
    s.draft = s.draft.replacen("smoothstep", "smoothstepp", 1);
    let source = s.draft.clone();
    let issues = super::shader_editor::check("scan", &source);
    assert!(!issues.is_empty());
    s.checked = Some(super::shader_editor::Checked {
        source,
        issues,
        elapsed_ms: 0.7,
        state: "finished",
    });
    picture(e, r, "shader", SIZE)
}

/// The controls above the UI canvas, in the picture with it.
#[test]
fn the_ui_editor_bar_is_drawn() {
    let (mut e, r) = editor("axiom-town", ["ui_editor", "problems"]);
    let Some(pixels) = picture(&mut e, &r, "ui_editor", SIZE) else {
        return;
    };
    let soft = super::theme::ACCENT_SOFT;
    assert!(has(&pixels, [soft.r(), soft.g(), soft.b()]), "the locale");
}

/// The keys, the markers and the playhead of both timelines.
#[test]
fn the_timelines_are_drawn() {
    let (mut e, r) = editor("axiom-town", ["animation", "problems"]);
    e.run_command_with("anim.target", Some("hero wave"))
        .unwrap();
    let Some(pixels) = picture(&mut e, &r, "animation", SIZE) else {
        return;
    };
    for color in [super::theme::SUCCESS, super::theme::ERROR] {
        assert!(has(&pixels, [color.r(), color.g(), color.b()]), "{color:?}");
    }
    let mut store = axiom_core::Store::memory_with(
        crate::installed_registry().authoring,
        package("editor-lab"),
    )
    .unwrap();
    store
        .execute(axiom_core::Request::Acl {
            text: "create cube id=door\ntween door clip open\ntween door clip shut".into(),
            preview: false,
            expected_rev: None,
            propose: false,
        })
        .unwrap();
    let (mut e, r) = editor_of(store.current().unwrap().1, ["inspector", "problems"]);
    e.select(Some("door".into()));
    let ctx = ui_shell::Context::default();
    for _ in 0..3 {
        let size = ui_shell::vec2(SIZE[0] as f32, SIZE[1] as f32);
        let input = ui_shell::RawInput {
            screen_rect: Some(ui_shell::Rect::from_min_size(ui_shell::Pos2::ZERO, size)),
            ..Default::default()
        };
        let _ = ctx.run(input, |ctx| _ = e.draw(ctx, &r));
    }
    let record = e.rects["tween:record_key"].center();
    let pixels = picture_of(&mut e, "tween", SIZE, Some(record), |e, ctx| {
        e.draw(ctx, &r);
    })
    .unwrap();
    // The tooltip of "Record key" hangs out below the timeline.
    assert!(e.panels.tooltip("tween").is_some());
    assert!(has(&pixels, [72, 86, 114]));
    for color in [[105, 222, 195], [240, 72, 72]] {
        assert!(has(&pixels, color), "{color:?}");
    }
}
