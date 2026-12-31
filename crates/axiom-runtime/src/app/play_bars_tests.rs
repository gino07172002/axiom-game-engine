//! The host's bars over a running game (`play_bars`): what a click on them does, and what is over
//! and under them.
use super::{tests::command, *};
use crate::play_bars::{BarCommand, PlayBars};
use axiom_core::gameplay::RuntimeCommand;

const SIZE: [u32; 2] = [1280, 720];

/// `content/<pack>` as a development Play window, or in the editor.
fn app(pack: &str, editor: bool) -> App {
    let registry = crate::installed_registry();
    let path = format!("{}/../../content/{pack}", env!("CARGO_MANIFEST_DIR"));
    let world = axiom_core::ContentPackage::load(path, &registry.authoring);
    let store = Store::memory_with(registry.authoring.clone(), world.unwrap().world).unwrap();
    let mut options = RunOptions::default();
    if editor {
        options.mode = RunMode::Editor {
            selected: None,
            pack: None,
        };
    }
    let mut app = App::new(options, registry, store).unwrap();
    app.focused = true;
    let hud = crate::content_hud::ContentHud::new();
    app.plugin_huds = Some(crate::plugin_hud::PluginHuds::with_fonts(hud.fonts()));
    app.play_bars = Some(PlayBars::new(hud.fonts()));
    app.content_hud = Some(hud);
    (app.ui.content_hud, app.ui.plugin_hud, app.ui.bars) = (true, true, true);
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1280.0, 720.0));
    app.screen = screen;
    let input = egui::RawInput {
        screen_rect: Some(screen),
        ..Default::default()
    };
    let _ = app.ctx.run(input, |_| {});
    if !editor {
        app.ui.playing = true;
        app.runtime.step(&ActionMap::default());
        lay_out(&mut app);
    }
    app
}

/// As a frame does, taking what is laid out for drawn.
fn lay_out(app: &mut App) {
    app.prepare_play_bars(SIZE[0], SIZE[1], 1.0).unwrap();
    app.prepare_content_hud(SIZE[0], SIZE[1], 1.0).unwrap();
    app.prepare_plugin_huds(SIZE[0], SIZE[1], 1.0).unwrap();
    app.play_bars.as_mut().unwrap().huds.mark_drawn();
    app.content_hud.as_mut().unwrap().mark_drawn();
    app.plugin_huds.as_mut().unwrap().mark_drawn();
}

fn rect(app: &App, id: &str) -> Option<[f32; 4]> {
    app.play_bars.as_ref().unwrap().rect(id)
}

/// The middle of a part of the bars, in window pixels.
fn middle(app: &App, id: &str) -> [f32; 2] {
    let [x, y, w, h] = rect(app, id).unwrap_or_else(|| panic!("no {id}"));
    let [left, top, ..] = app.hud_place.unwrap().area.unwrap_or_default();
    [left as f32 + x + w / 2.0, top as f32 + y + h / 2.0]
}

fn button(app: &mut App, on: [f32; 2], state: ElementState) -> bool {
    app.ui_host_cursor = on;
    app.ui_host_pointer(&WindowEvent::MouseInput {
        device_id: winit::event::DeviceId::dummy(),
        state,
        button: MouseButton::Left,
    })
}

/// Clicks a part of the bars. What it asked.
fn click(app: &mut App, id: &str) -> Vec<BarCommand> {
    let on = middle(app, id);
    assert!(button(app, on, ElementState::Pressed), "{id}: pressed");
    assert!(button(app, on, ElementState::Released), "{id}: released");
    std::mem::take(&mut app.bar_commands)
}

fn act(asked: &[BarCommand]) -> &Action {
    match asked {
        [BarCommand::Act(action)] => action,
        _ => panic!("{} commands", asked.len()),
    }
}

#[test]
fn the_developer_bar_runs_pauses_restarts_and_ends_the_game() {
    let mut app = app("two-cameras", false);
    // It takes the top of the window from the HUDs, and nothing beside itself.
    assert_eq!(app.ui.hud_top, 34.0);
    assert!(rect(&app, "compact").is_none() && rect(&app, "editor").is_none());
    assert!(!button(&mut app, [640.0, 400.0], ElementState::Pressed));
    assert!(!button(&mut app, [640.0, 400.0], ElementState::Released));

    assert!(matches!(act(&click(&mut app, "run")), Action::Pause));
    app.ui.playing = false;
    lay_out(&mut app);
    assert!(matches!(act(&click(&mut app, "run")), Action::Start));
    assert!(matches!(act(&click(&mut app, "restart")), Action::Restart));
    assert!(matches!(act(&click(&mut app, "exit")), Action::Quit));

    let on = middle(&app, "console");
    for open in [true, false] {
        button(&mut app, on, ElementState::Pressed);
        button(&mut app, on, ElementState::Released);
        let mut actions = vec![];
        app.take_bar_commands(&mut actions);
        assert!(app.ui.console == open && actions.is_empty());
    }

    // Let go beside it: nothing. A press the window lost: nothing either.
    let on = middle(&app, "exit");
    assert!(button(&mut app, on, ElementState::Pressed));
    assert!(button(&mut app, [640.0, 400.0], ElementState::Released));
    assert!(button(&mut app, on, ElementState::Pressed));
    app.ui_host_window(&WindowEvent::Focused(false));
    assert!(button(&mut app, on, ElementState::Released));
    // The game holds the pointer: a press is the game's.
    app.captured = true;
    assert!(!button(&mut app, on, ElementState::Pressed));
    assert!(!button(&mut app, on, ElementState::Released));
    app.captured = false;
    assert!(app.bar_commands.is_empty());

    // Not in a shipped game, which says when it is paused, nor without chrome.
    app.ui.player = true;
    lay_out(&mut app);
    assert!(rect(&app, "dev").is_none() && app.ui.hud_top == 0.0);
    assert!(matches!(act(&click(&mut app, "resume")), Action::Start));
    app.ui.playing = true;
    lay_out(&mut app);
    assert!(rect(&app, "paused").is_none());
    (app.ui.player, app.ui.no_chrome, app.ui.playing) = (false, true, false);
    lay_out(&mut app);
    assert!(rect(&app, "dev").is_none() && rect(&app, "paused").is_none());

    // The bars that cannot be drawn give the window back to egui, with the release they own.
    app.ui.no_chrome = false;
    lay_out(&mut app);
    let on = middle(&app, "exit");
    assert!(button(&mut app, on, ElementState::Pressed));
    app.drop_play_bars(&anyhow::anyhow!("no GPU"));
    assert!(!app.ui.bars && button(&mut app, on, ElementState::Released));
    assert!(!button(&mut app, on, ElementState::Released));
}

/// While the game runs the bar says a tick now and then: each text lays it out anew.
#[test]
fn the_tick_of_the_bar_is_exact_while_the_game_waits() {
    let mut app = app("two-cameras", false);
    let shown = |app: &App| app.play_bars.as_ref().unwrap().text("facts");
    let first = shown(&app);
    assert!(first.contains("2 cameras | tick 1"), "{first}");
    app.runtime.step(&ActionMap::default());
    lay_out(&mut app);
    assert_eq!(shown(&app), first);
    app.ui.playing = false;
    lay_out(&mut app);
    assert!(shown(&app).ends_with("tick 2"));
    app.ui.playing = true;
    for _ in 0..30 {
        app.runtime.step(&ActionMap::default());
    }
    lay_out(&mut app);
    assert!(shown(&app).ends_with("tick 32"));
}

#[test]
fn a_click_on_an_input_context_activates_it() {
    let mut app = app("m4", false);
    let ids: Vec<String> = {
        let contexts = app.runtime.state().contexts.as_ref().unwrap();
        contexts.choices().map(|(id, ..)| id.to_owned()).collect()
    };
    assert!(ids.len() > 1);
    let [_, y, _, h] = rect(&app, "contexts").unwrap();
    assert_eq!(app.ui.hud_top, y + h);
    for (i, id) in ids.iter().enumerate() {
        let asked = click(&mut app, &format!("context{i}"));
        let Action::Gameplay(command) = act(&asked) else {
            panic!("a command")
        };
        app.runtime.command(command).unwrap();
        let contexts = app.runtime.state().contexts.as_ref().unwrap();
        assert!(contexts.choices().any(|(on, _, active)| active && on == id));
        lay_out(&mut app);
        for k in 0..ids.len() {
            let back = app.play_bars.as_ref().unwrap().text(&format!("back{k}"));
            assert_eq!(back == "#205f52", k == i, "{k}: {back}");
        }
    }
}

/// The scrim of a modal page covers the bars, not the editor's controls.
#[test]
fn a_modal_page_covers_the_bars_but_not_the_controls_of_the_editor() {
    let mut app = app("axiom-town", true);
    command(&mut app, "play.maximize", None).unwrap();
    lay_out(&mut app);
    assert!(rect(&app, "editor").is_none(), "nothing plays");
    command(&mut app, "play.start", None).unwrap();
    app.runtime.step(&ActionMap::default());
    lay_out(&mut app);
    let stop = middle(&app, "stop");
    let restart = ["restart", "small_restart"].map(|id| rect(&app, id).is_some());
    let restart = if restart[0] {
        "restart"
    } else {
        "small_restart"
    };
    let restart = middle(&app, restart);
    assert!(button(&mut app, restart, ElementState::Pressed));

    let page = "pause".to_owned();
    app.runtime.command(&RuntimeCommand::Open { page }).unwrap();
    lay_out(&mut app);
    assert!(app.content_hud.as_ref().unwrap().modal());
    app.ui_host_cursor = restart;
    assert!(!app.over_play_bars(), "the page is there");
    app.ui_host_cursor = stop;
    assert!(app.over_play_bars());
    // The press came before the page: it does not click under it.
    assert!(button(&mut app, restart, ElementState::Released));
    assert!(app.bar_commands.is_empty());
    button(&mut app, restart, ElementState::Pressed);
    button(&mut app, restart, ElementState::Released);
    assert!(app.bar_commands.is_empty(), "the page's");

    assert!(button(&mut app, stop, ElementState::Pressed));
    assert!(button(&mut app, stop, ElementState::Released));
    assert!(app.take_bar_commands(&mut vec![]).stop);
    let overlay = app.editor.as_ref().unwrap().overlay;
    assert!(matches!(
        click(&mut app, "toggle")[..],
        [BarCommand::Toggle]
    ));
    let on = middle(&app, "overlay");
    button(&mut app, on, ElementState::Pressed);
    button(&mut app, on, ElementState::Released);
    app.take_bar_commands(&mut vec![]);
    assert_eq!(app.editor.as_ref().unwrap().overlay, !overlay);
    // One tick at a time only while the game waits.
    let step = middle(&app, "step");
    button(&mut app, step, ElementState::Pressed);
    button(&mut app, step, ElementState::Released);
    assert!(!app.take_bar_commands(&mut vec![]).step);
    app.ui.playing = false;
    lay_out(&mut app);
    assert!(matches!(click(&mut app, "step")[..], [BarCommand::Step]));
}

#[test]
fn in_the_game_tab_the_bars_are_under_the_editors_windows() {
    let mut app = app("two-cameras", true);
    command(&mut app, "play.start", None).unwrap();
    let editor = app.editor.as_mut().unwrap();
    editor.game.visible = true;
    editor.game.rect =
        egui::Rect::from_min_size(egui::pos2(200.0, 100.0), egui::vec2(640.0, 360.0));
    assert!(app.play_in_tab());
    lay_out(&mut app);
    assert!(rect(&app, "editor").is_none(), "the editor's bar has them");
    // Half the size, from the corner of the game.
    assert_eq!(app.ui.hud_top, 17.0);
    let on = middle(&app, "run");
    assert!(on[0] > 200.0 && (100.0..117.0).contains(&on[1]), "{on:?}");
    assert!(matches!(act(&click(&mut app, "run")), Action::Pause));

    let window = |app: &mut App| {
        for _ in 0..2 {
            let ctx = app.ctx.clone();
            let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1280.0, 720.0));
            let input = egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            };
            let _ = ctx.run(input, |ctx| {
                let area = egui::Area::new("over".into()).fixed_pos(egui::pos2(200.0, 100.0));
                area.show(ctx, |ui| ui.allocate_space(egui::vec2(640.0, 60.0)));
            });
        }
    };
    // One that comes up over a press ends it.
    assert!(button(&mut app, on, ElementState::Pressed));
    window(&mut app);
    assert!(button(&mut app, on, ElementState::Released));
    assert!(app.bar_commands.is_empty());
    assert!(!button(&mut app, on, ElementState::Pressed));
    assert!(!app.over_play_bars());
}

/// Zones, routes and states are drawn where the game's camera has them, also in the Game tab,
/// except while that shows one of the editor's own cameras.
#[test]
fn the_behavior_overlay_is_drawn_under_the_bars() {
    let mut app = app("axiom-town", true);
    command(&mut app, "play.maximize", None).unwrap();
    command(&mut app, "play.start", None).unwrap();
    for _ in 0..60 {
        app.runtime.step(&ActionMap::default());
    }
    app.editor.as_mut().unwrap().overlay = true;
    let marks = |app: &mut App| {
        lay_out(app);
        app.play_bars.as_ref().unwrap().huds.marks.lines()
    };
    let full = marks(&mut app);
    let seen = app.behavior_overlay([0.0, 0.0, 1280.0, 720.0]);
    let expected = seen.zones.len() + seen.routes.len() + seen.focus.len();
    assert!(expected > 0 && !seen.labels.is_empty());
    assert_eq!(full.len(), expected);
    assert_eq!(full[0], seen.zones[0].0);
    // The camera picked for the tab is not the one that fills the window.
    app.editor.as_mut().unwrap().game.camera = Some("any".into());
    assert_eq!(marks(&mut app).len(), expected);
    app.editor.as_mut().unwrap().game.camera = None;
    app.editor.as_mut().unwrap().overlay = false;
    assert!(marks(&mut app).is_empty());

    command(&mut app, "play.stop", None).unwrap();
    command(&mut app, "play.maximize", None).unwrap();
    command(&mut app, "play.start", None).unwrap();
    app.runtime.step(&ActionMap::default());
    let editor = app.editor.as_mut().unwrap();
    (editor.overlay, editor.game.visible) = (true, true);
    editor.game.rect =
        egui::Rect::from_min_size(egui::pos2(200.0, 100.0), egui::vec2(640.0, 360.0));
    assert!(app.play_in_tab());
    // In the layout of the whole window, which is drawn at half the size.
    let tab = marks(&mut app);
    let seen = app.behavior_overlay([0.0, 0.0, 1280.0, 720.0]);
    assert_eq!(tab[0], seen.zones[0].0);
    app.editor.as_mut().unwrap().game.camera = Some("any".into());
    assert!(marks(&mut app).is_empty());
}

/// egui's console stays clear of the bars, which are drawn over it.
#[test]
fn the_console_opens_below_the_bars() {
    let mut app = app("two-cameras", false);
    app.ui.console = true;
    let ctx = egui::Context::default();
    for _ in 0..3 {
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1280.0, 720.0));
        let input = egui::RawInput {
            screen_rect: Some(screen),
            ..Default::default()
        };
        let _ = ctx.run(input, |ctx| {
            app.runtime.draw_ui(ctx, &mut app.ui);
        });
    }
    let window = egui::Id::new("WORLD CONSOLE / v2");
    let at = ctx.memory(|m| m.area_rect(window)).unwrap();
    assert!(at.top() >= 34.0, "{at:?}");
    assert_eq!(app.ui.hud_top, 34.0, "egui does not measure it");
}

/// The bars as they are drawn. Written to `AXIOM_PANEL_PNG` + name + `.png`.
#[test]
fn the_bars_are_drawn() {
    let Some((device, queue, target)) = crate::content_hud::test_target(SIZE) else {
        return;
    };
    let picture = |app: &mut App, name: &str| {
        lay_out(app);
        let mut encoder = device.create_command_encoder(&Default::default());
        let view = target.create_view(&Default::default());
        encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &view,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color {
                        r: 0.05,
                        g: 0.1,
                        b: 0.2,
                        a: 1.0,
                    }),
                    store: wgpu::StoreOp::Store,
                },
            })],
            ..Default::default()
        });
        queue.submit([encoder.finish()]);
        let huds = &mut app.play_bars.as_mut().unwrap().huds;
        assert!(huds.render_or_fail(&device, &queue, &target, 1.0, 16.0) > 0);
        assert!(huds.take_failure().is_none());
        let pixels = editor::panel::testing::read(&device, &queue, &target);
        if let Ok(path) = std::env::var("AXIOM_PANEL_PNG") {
            editor::panel::testing::write_png(&format!("{path}{name}.png"), SIZE, &pixels);
        }
        // The middle of the top row is the bar's, the lower left corner is what was there.
        let at = |x: usize, y: usize| pixels[(y * SIZE[0] as usize + x) * 4..][..3].to_vec();
        (at(1200, 17), at(4, 700))
    };
    let mut dev = app("two-cameras", false);
    dev.ui_host = Some(crate::ui_host::UiHost::fps_hud().unwrap());
    let (bar, below) = picture(&mut dev, "play_dev");
    assert_ne!(bar, below);
    let mut compact = app("rts", false);
    compact.ui.playing = false;
    picture(&mut compact, "play_compact");
    picture(&mut app("m4", false), "play_contexts");
    let mut paused = app("two-cameras", false);
    (paused.ui.player, paused.ui.playing) = (true, false);
    let (bar, below) = picture(&mut paused, "play_paused");
    assert_eq!(bar, below);
    picture(&mut app("empty", false), "play_empty");
    let mut editor = app("rts", true);
    command(&mut editor, "play.maximize", None).unwrap();
    command(&mut editor, "play.start", None).unwrap();
    picture(&mut editor, "play_editor");
    let mut lab = app("axiom-town", true);
    command(&mut lab, "play.maximize", None).unwrap();
    command(&mut lab, "play.start", None).unwrap();
    for _ in 0..60 {
        lab.runtime.step(&ActionMap::default());
    }
    lab.editor.as_mut().unwrap().overlay = true;
    picture(&mut lab, "play_overlay");
}

/// `cargo test --release -p axiom-runtime --lib measure_the_bars -- --ignored --nocapture`
#[test]
#[ignore = "prints timings"]
fn measure_the_bars() {
    let mut app = app("two-cameras", false);
    let mut old = crate::ui::UiState {
        playing: true,
        ..Default::default()
    };
    let ctx = egui::Context::default();
    let mut times = [vec![], vec![]];
    for _ in 0..600 {
        app.runtime.step(&ActionMap::default());
        let start = Instant::now();
        app.prepare_play_bars(SIZE[0], SIZE[1], 1.0).unwrap();
        times[0].push(start.elapsed().as_secs_f64() * 1000.0);
        let input = egui::RawInput {
            screen_rect: Some(app.screen),
            ..Default::default()
        };
        let start = Instant::now();
        let out = ctx.run(input, |ctx| {
            crate::ui::draw_generic(ctx, app.runtime.state(), &mut old);
        });
        std::hint::black_box(ctx.tessellate(out.shapes, 1.0));
        times[1].push(start.elapsed().as_secs_f64() * 1000.0);
    }
    for (name, mut times) in ["bars", "egui"].into_iter().zip(times) {
        times.drain(..60);
        times.sort_by(f64::total_cmp);
        let at = |k: f64| times[(times.len() as f64 * k) as usize];
        eprintln!(
            "{name}: median {:.4} ms, p95 {:.4} ms, worst {:.4} ms",
            at(0.5),
            at(0.95),
            times[times.len() - 1]
        );
    }
}
