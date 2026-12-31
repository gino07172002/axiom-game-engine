//! The Assets tab as an Axiom UI panel: its menus over the window, the columns, the tiles, idle
//! frames and the pictures of the thumbnails. What it does to the world is in
//! `asset_browser_tests`.
use super::asset_browser::Filter;
use super::bars::drive::Driver;
use super::panel::testing::{draw_egui, read};
use super::panel_tests::{colored, picture, Harness};
use axiom_core::assets::AssetKind;
use axiom_core::World;
use egui::{pos2, vec2, Event, Key, Modifiers, PointerButton, Pos2};
use std::time::{Duration, Instant};

fn town() -> World {
    let town = concat!(env!("CARGO_MANIFEST_DIR"), "/../../content/axiom-town");
    let registry = crate::installed_registry();
    axiom_core::ContentPackage::load(town, &registry.authoring)
        .unwrap()
        .world
}

fn opened() -> Harness {
    let mut h = Harness::with(town(), "window.assets");
    h.alone("assets");
    h
}

fn right_click(h: &mut Harness, at: Pos2) {
    h.run(vec![Event::PointerMoved(at)]);
    for pressed in [true, false] {
        h.run(vec![Event::PointerButton {
            pos: at,
            button: PointerButton::Secondary,
            pressed,
            modifiers: Modifiers::NONE,
        }]);
    }
}

/// Holds the left button at `from`, moves by `by` and lets go.
fn drag(h: &mut Harness, from: Pos2, by: egui::Vec2) {
    h.run(vec![Event::PointerMoved(from)]);
    h.press(from, true);
    for step in 1..=4 {
        h.run(vec![Event::PointerMoved(from + by * (step as f32 / 4.0))]);
    }
    h.press(from + by, false);
    h.frame();
}

fn shown(h: &Harness, key: &str) -> bool {
    h.editor.rects.contains_key(key)
}

const SHORT: &str = "asset:model:axiom-short";

#[test]
fn the_menus_of_the_assets_open_over_the_window() {
    let mut h = opened();
    let mut d = Driver::new(&h.editor);
    // Filter: a kind, one without assets, and all again.
    for (entry, filter) in [
        ("Prefabs", Filter::Kind(AssetKind::Prefab)),
        ("Audio", Filter::Kind(AssetKind::Audio)),
        ("All kinds", Filter::All),
    ] {
        h.click(h.at("assets:filter"));
        let menu = h.editor.panel_menu.as_ref().unwrap();
        let mut items = (menu.items)(&h.editor).into_iter();
        let label = items.find(|item| item.label.starts_with(entry));
        let label = label.unwrap().label;
        assert!(d.open_panel_menu(&mut h.editor), "{entry}");
        d.pick_open(&mut h.editor, &label);
        h.frame();
        assert_eq!(h.editor.assets.filter, filter);
        assert_eq!(shown(&h, SHORT), filter == Filter::All);
    }
    // A tile's menu is about that tile, selected or not.
    h.click(h.at("asset:prefab:bench"));
    let at = h.at("asset:machine:lumi");
    right_click(&mut h, at);
    assert!(d.open_panel_menu(&mut h.editor));
    d.pick_open(&mut h.editor, "Find Usages");
    h.frame();
    h.frame();
    let usages = h.editor.assets.usages.as_ref().unwrap();
    assert_eq!((usages.kind, &*usages.id), (AssetKind::Machine, "lumi"));
    assert!(shown(&h, "usage:0"));
    h.click(h.at("assets:usages_close"));
    assert!(h.editor.assets.usages.is_none() && !shown(&h, "usage:0"));
    let at = h.at(SHORT);
    right_click(&mut h, at);
    assert!(d.open_panel_menu(&mut h.editor));
    d.pick_open(&mut h.editor, "Copy reference");
    let (_, out) = h.output(vec![]);
    let copied =
        out.platform_output.commands.iter().any(
            |c| matches!(c, egui::OutputCommand::CopyText(text) if text == "model:axiom-short"),
        );
    assert!(copied);
    let at = h.at(SHORT);
    right_click(&mut h, at);
    assert!(d.open_panel_menu(&mut h.editor));
    d.pick_open(&mut h.editor, "Rename…");
    h.frame();
    h.frame();
    assert_eq!(h.editor.assets.rename.as_deref(), Some("axiom-short"));
    // Enter in the field renames, like Apply.
    h.click(h.at("assets:rename_text"));
    h.key(Key::A, Modifiers::COMMAND);
    h.run(vec![Event::Text("shorty".into())]);
    h.frame();
    assert_eq!(h.editor.assets.rename.as_deref(), Some("shorty"));
    let enter = Event::Key {
        key: Key::Enter,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::NONE,
    };
    let actions = h.run(vec![enter]);
    let writes = |a: &super::Action| matches!(a, super::Action::Write { .. });
    assert_eq!(actions.iter().filter(|a| writes(a)).count(), 1);
    // New…: what the world has already is off, the rest opens its dialog.
    let mut h = opened();
    h.click(h.at("assets:new"));
    let menu = h.editor.panel_menu.as_ref().unwrap();
    let off: Vec<String> = ((menu.items)(&h.editor).into_iter())
        .filter(|item| item.disabled)
        .map(|item| item.label)
        .collect();
    assert_eq!(off, ["UI Document…", "Input Map…"]);
    assert!(d.open_panel_menu(&mut h.editor));
    d.pick_open(&mut h.editor, "Material…");
    h.frame();
    assert!(h.editor.options.is_some());
}

#[test]
fn a_double_click_opens_and_an_arrow_folds() {
    let mut h = opened();
    h.click(h.at("asset:prefab:bench"));
    assert_eq!(h.editor.prefab.as_ref().map(|d| &*d.id), None);
    // The details it opened moved the tiles.
    let at = h.at("asset:prefab:bench");
    h.click(at);
    h.press(at, true);
    h.press(at, false);
    let id = h.editor.prefab.as_ref().map(|d| &*d.id);
    assert_eq!(id, Some("bench"));
    let mut h = opened();
    let row = h.editor.rects["assets:kind:model"];
    let folder = h.editor.asset_tree()[1].clone();
    let folder = format!("assets:tree:{folder}");
    assert!(shown(&h, &folder));
    let arrow = pos2(row.left() + 6.0 + 12.0 + 7.0, row.center().y);
    h.click(arrow);
    assert!(!shown(&h, &folder));
    assert_eq!(h.editor.assets.filter, Filter::All, "only folded");
    h.click(arrow);
    assert!(shown(&h, &folder));
    h.click(row.center());
    assert_eq!(h.editor.assets.filter, Filter::Kind(AssetKind::Model));
}

#[test]
fn the_columns_and_the_tiles_change_their_size() {
    let mut h = opened();
    h.click(h.at(SHORT));
    h.click(h.at("assets:usages"));
    h.frame();
    // Each bar moves the edge it is on.
    for (bar, by, key) in [
        ("assets:split:tree", 60.0, "assets:split:tree"),
        ("assets:split:usages", -50.0, "assets:split:usages"),
        ("assets:split:details", 40.0, "assets:split:details"),
    ] {
        let from = h.editor.rects[key].center();
        drag(&mut h, from, vec2(by, 0.0));
        let to = h.editor.rects[key].center();
        assert!((to.x - from.x - by).abs() < 2.0, "{bar}: {from:?} {to:?}");
    }
    let first = "asset:model:axiom-long";
    let before = h.editor.rects[first].size();
    let slider = h.editor.rects["assets:size"];
    drag(
        &mut h,
        pos2(slider.left() + 30.0, slider.center().y),
        vec2(200.0, 0.0),
    );
    assert_eq!(h.editor.assets.thumb, 144.0);
    let after = h.editor.rects[first].size();
    assert!(after.x > before.x + 50.0, "{before:?} {after:?}");
    h.click(h.at("assets:view:List"));
    let row = h.editor.rects[first];
    assert!(row.width() > after.x && row.height() < 24.0);
    assert!(!shown(&h, "assets:size"), "a list has no size");
}

#[test]
fn a_dragged_asset_is_dropped_only_where_it_can_be() {
    let mut h = Harness::with(town(), "window.assets");
    let from = h.at(SHORT);
    // A little move is a click.
    drag(&mut h, from, vec2(3.0, 0.0));
    assert_eq!(h.editor.assets.selected.as_ref().unwrap().1, "axiom-short");
    // Out of the panel the name goes with the pointer; dropped on another tab it is gone.
    h.press(from, true);
    for step in 1..=4 {
        h.run(vec![Event::PointerMoved(
            from + vec2(-60.0, -80.0) * step as f32,
        )]);
    }
    let held = egui::DragAndDrop::payload::<super::asset_browser::AssetDrag>(&h.ctx);
    assert_eq!(held.unwrap().id, "axiom-short");
    assert!(h.editor.panels.says("drag_ghost", "axiom-short"));
    let actions = {
        // The empty Inspector.
        let to = pos2(1150.0, 400.0);
        h.run(vec![Event::PointerMoved(to)]);
        h.run(vec![Event::PointerButton {
            pos: to,
            button: PointerButton::Primary,
            pressed: false,
            modifiers: Modifiers::NONE,
        }])
    };
    assert!(actions.is_empty());
    h.frame();
    assert!(!egui::DragAndDrop::has_any_payload(&h.ctx));
}

#[test]
fn a_press_is_for_the_asset_that_was_under_it() {
    let mut h = opened();
    let bench = h.at("asset:prefab:bench");
    h.run(vec![Event::PointerMoved(bench)]);
    h.press(bench, true);
    // Meanwhile an agent adds a prefab before it: another asset is under the pointer.
    let mut world = town();
    let prefab = world.prefabs["bench"].clone();
    world.prefabs.insert("aaa".into(), prefab);
    h.editor.update(2, world, true);
    h.frame();
    h.frame();
    assert!(h.editor.rects["asset:prefab:aaa"].contains(bench));
    h.press(bench, false);
    h.frame();
    assert_eq!(h.editor.assets.selected, None);
    // A tile's menu closes with its asset.
    let at = h.at("asset:prefab:aaa");
    right_click(&mut h, at);
    let mut d = Driver::new(&h.editor);
    assert!(d.open_panel_menu(&mut h.editor));
    h.editor.update(3, town(), true);
    h.frame();
    d.frame(&h.editor);
    assert!(!d.check_panel_menu(&h.editor, &h.ctx));
}

#[test]
fn a_hidden_panel_holds_nothing() {
    let mut h = Harness::with(town(), "window.assets");
    let at = h.at(SHORT);
    h.run(vec![Event::PointerMoved(at)]);
    h.press(at, true);
    h.editor.run_command("window.console").unwrap();
    h.frame();
    h.frame();
    h.editor.run_command("window.assets").unwrap();
    h.frame();
    h.run(vec![Event::PointerMoved(at + vec2(20.0, 0.0))]);
    h.run(vec![Event::PointerMoved(at + vec2(40.0, 0.0))]);
    assert!(!egui::DragAndDrop::has_any_payload(&h.ctx));
    h.press(at, false);
    h.frame();
    assert_eq!(h.editor.assets.selected, None);
}

#[test]
fn delete_in_the_fields_is_no_shortcut() {
    let mut h = opened();
    h.delete_in_a_field_is_no_shortcut("assets:search", "npc/rin");
    assert_eq!(h.editor.assets.query, "xb");
    let mut h = opened();
    h.click(h.at(SHORT));
    h.click(h.at("assets:rename"));
    h.delete_in_a_field_is_no_shortcut("assets:rename_text", "npc/rin");
    assert_eq!(h.editor.assets.rename.as_deref(), Some("xb"));
}

#[test]
fn nothing_is_drawn_while_nothing_changes() {
    let mut h = opened();
    let deadline = Instant::now() + Duration::from_secs(60);
    while h.editor.assets.thumbs.running().is_some() || h.editor.assets.thumbs.last.is_none() {
        assert!(Instant::now() < deadline);
        h.editor.poll_jobs();
        h.frame();
    }
    h.run(vec![Event::PointerMoved(pos2(5.0, 5.0))]);
    h.frame();
    h.editor.panels.mark_drawn();
    for _ in 0..30 {
        h.editor.poll_jobs();
        h.frame();
    }
    assert!(!h.editor.panels.stale("assets"));
}

/// The thumbnails are in the pictures, and a frame without changes draws nothing. Writes the
/// pictures to `AXIOM_PANEL_PNG`.
#[test]
fn the_thumbnails_are_drawn() {
    for (name, alone, list) in [
        ("assets", false, false),
        ("assets-tall", true, false),
        ("assets-list", true, true),
    ] {
        let mut h = Harness::with(town(), "window.assets");
        if alone {
            h.alone("assets");
        }
        h.editor.assets.list = list;
        let Some((device, queue, _)) = crate::content_hud::test_target([64, 64]) else {
            return;
        };
        h.editor.set_gpu(device, queue);
        h.editor.run_command("asset.thumbnails").unwrap();
        let deadline = Instant::now() + Duration::from_secs(120);
        while h.editor.assets.thumbs.running().is_some() {
            assert!(Instant::now() < deadline);
            h.editor.poll_jobs();
            h.frame();
        }
        if alone {
            h.editor
                .run_command_with("asset.find_usages", Some("model:axiom-short"))
                .unwrap();
            h.editor.assets.rename = Some("axiom-short".into());
        }
        for _ in 0..30 {
            h.frame();
        }
        let (pixels, draws) = picture(&mut h, name).unwrap();
        assert_eq!(draws[3], 0, "{name}: {draws:?}");
        let tile = h.editor.rects["asset:model:axiom-short"];
        let accent = colored(&h, &pixels, tile, super::theme::ACCENT_SOFT);
        assert_eq!(accent > 100, alone, "{name}: the selected tile, {accent}");
        if !list {
            // A model's picture is no plain card with an icon.
            let edge = tile.width() - 12.0;
            let face = egui::Rect::from_min_size(tile.min + vec2(6.0, 4.0), vec2(edge, edge));
            let card = colored(&h, &pixels, face, super::theme::CARD);
            assert!((card as f32) < face.area() * 0.5, "{name}: {card}");
        }
    }
}

fn without_the_prefabs() -> World {
    let mut world = town();
    world.prefabs.clear();
    world
}

#[test]
fn a_click_on_an_asset_that_is_gone_does_nothing() {
    let mut h = opened();
    // The prefabs alone, so that the list made for them ends past the new one's.
    h.editor.assets.filter = Filter::Kind(AssetKind::Prefab);
    h.frame();
    h.frame();
    let bench = h.at("asset:prefab:bench");
    h.run(vec![Event::PointerMoved(bench)]);
    h.press(bench, true);
    let lab = include_str!("../../../../content/editor-lab/world.json");
    h.editor
        .update(2, serde_json::from_str::<World>(lab).unwrap(), true);
    h.press(bench, false);
    h.frame();
    assert_eq!(h.editor.assets.selected, None);
}

#[test]
fn a_menu_entry_is_for_the_panel_and_the_asset_it_was_opened_on() {
    let copies = |h: &mut Harness| {
        let (_, out) = h.output(vec![]);
        let copy = |c: &egui::OutputCommand| matches!(c, egui::OutputCommand::CopyText(_));
        out.platform_output.commands.iter().any(copy)
    };
    for gone in [false, true] {
        let mut h = opened();
        let mut d = Driver::new(&h.editor);
        let at = h.at("asset:prefab:bench");
        right_click(&mut h, at);
        assert!(d.open_panel_menu(&mut h.editor));
        d.pick_open(&mut h.editor, "Copy reference");
        if gone {
            h.editor.update(2, without_the_prefabs(), true);
        } else {
            // Hidden before it was taken, and shown again.
            let dock = h.editor.layout.dock.clone();
            h.alone("console");
            h.editor.layout.dock = dock;
        }
        assert!(!copies(&mut h), "gone {gone}");
        assert!(!copies(&mut h), "gone {gone}");
    }
}

#[test]
fn apply_renames_only_the_asset_it_was_shown_for() {
    let mut h = opened();
    h.click(h.at(SHORT));
    h.click(h.at("assets:rename"));
    h.click(h.at("assets:rename_text"));
    h.key(Key::A, Modifiers::COMMAND);
    h.run(vec![Event::Text("shorty".into())]);
    h.frame();
    let apply = h.at("assets:rename_apply");
    h.run(vec![Event::PointerMoved(apply)]);
    h.press(apply, true);
    let reveal = Some("prefab:bench");
    h.editor.run_command_with("asset.reveal", reveal).unwrap();
    let up = Event::PointerButton {
        pos: apply,
        button: PointerButton::Primary,
        pressed: false,
        modifiers: Modifiers::NONE,
    };
    let actions = h.run(vec![up]);
    assert!(actions.is_empty(), "{} actions", actions.len());
}

#[test]
fn a_press_cancelled_off_the_list_starts_no_drag() {
    for resized in [false, true] {
        let mut h = Harness::with(town(), "window.assets");
        h.alone("assets");
        // The first tile begins where the grid does.
        let tile = h.editor.rects["asset:model:axiom-long"];
        let at = pos2(tile.left() + 1.0, tile.center().y);
        let out = at - vec2(3.0, 0.0);
        h.press(at, true);
        h.run(vec![Event::PointerMoved(out)]);
        if resized {
            h.screen.y -= 40.0;
        }
        h.run(vec![Event::PointerMoved(at + vec2(40.0, 0.0))]);
        assert_eq!(egui::DragAndDrop::has_any_payload(&h.ctx), !resized);
    }
}

#[test]
fn a_drag_that_begins_as_the_panel_loses_its_room_is_none() {
    for low in [false, true] {
        let mut h = Harness::with(town(), "window.assets");
        h.alone("assets");
        let at = h.at(SHORT);
        h.press(at, true);
        if low {
            h.screen.y = 74.0;
        }
        h.run(vec![Event::PointerMoved(at - vec2(60.0, 80.0))]);
        assert_eq!(egui::DragAndDrop::has_any_payload(&h.ctx), !low);
        h.run(vec![Event::PointerMoved(at - vec2(80.0, 90.0))]);
        assert_eq!(egui::DragAndDrop::has_any_payload(&h.ctx), !low);
    }
}

#[test]
fn a_press_that_leaves_the_panel_in_the_same_frame_drags() {
    let mut h = Harness::with(town(), "window.assets");
    let at = h.at(SHORT);
    let press = Event::PointerButton {
        pos: at,
        button: PointerButton::Primary,
        pressed: true,
        modifiers: Modifiers::NONE,
    };
    let scene = pos2(620.0, 300.0);
    h.run(vec![
        Event::PointerMoved(at),
        press.clone(),
        Event::PointerMoved(scene),
    ]);
    assert!(egui::DragAndDrop::has_any_payload(&h.ctx));
    // Not when a window is over the tile.
    let mut h = Harness::with(town(), "window.assets");
    h.window = Some(egui::Rect::from_center_size(at, vec2(200.0, 80.0)));
    h.frame();
    h.frame();
    h.run(vec![
        Event::PointerMoved(at),
        press,
        Event::PointerMoved(scene),
    ]);
    assert!(!egui::DragAndDrop::has_any_payload(&h.ctx));
}

#[test]
fn another_button_leaves_a_held_tile_and_scroll_bar_alone() {
    let mut h = opened();
    let send = |h: &mut Harness, at, button, pressed| {
        h.run(vec![Event::PointerButton {
            pos: at,
            button,
            pressed,
            modifiers: Modifiers::NONE,
        }]);
    };
    let (left, right) = (PointerButton::Primary, PointerButton::Secondary);
    let at = h.at(SHORT);
    h.run(vec![Event::PointerMoved(at)]);
    for (button, pressed) in [(left, true), (right, true), (right, false), (left, false)] {
        send(&mut h, at, button, pressed);
    }
    h.frame();
    let selected = h.editor.assets.selected.clone();
    assert_eq!(selected, Some((AssetKind::Model, "axiom-short".into())));
    // The scroll bar, in the tab as high as it is.
    let mut h = Harness::with(town(), "window.assets");
    let grid = h.editor.panels.rect("assets", "grid").unwrap();
    let bar = |y: f32| pos2(grid.right() - 4.0, y);
    h.run(vec![Event::PointerMoved(bar(grid.top() + 4.0))]);
    send(&mut h, bar(grid.top() + 4.0), left, true);
    send(&mut h, bar(grid.top() + 4.0), right, true);
    send(&mut h, bar(grid.top() + 4.0), right, false);
    assert!(shown(&h, SHORT));
    h.run(vec![Event::PointerMoved(bar(grid.bottom()))]);
    h.frame();
    assert!(!shown(&h, SHORT), "still dragged");
}

#[test]
fn the_thumbnails_come_back_on_another_device() {
    let mut h = opened();
    let Some((device, queue, _)) = crate::content_hud::test_target([64, 64]) else {
        return;
    };
    h.editor.set_gpu(device, queue);
    h.editor.run_command("asset.thumbnails").unwrap();
    let deadline = Instant::now() + Duration::from_secs(120);
    while h.editor.assets.thumbs.running().is_some() {
        assert!(Instant::now() < deadline);
        h.editor.poll_jobs();
        h.frame();
    }
    let first = picture(&mut h, "assets-device-1").unwrap().0;
    let size = [1280, 768];
    let (device, queue, target) = crate::content_hud::other_target(size).unwrap();
    let mut egui = egui_wgpu::Renderer::new(&device, target.format(), None, 1, false);
    let deadline = Instant::now() + Duration::from_secs(60);
    let mut frames = 0;
    // They are read from the disk cache again, a few in a frame.
    while frames < 40 || h.editor.assets.thumbs.running().is_some() {
        assert!(Instant::now() < deadline);
        h.editor.poll_jobs();
        let (_, mut out) = h.output(vec![]);
        out.textures_delta = std::mem::take(&mut h.textures);
        h.editor.panels.render(&device, &queue, &mut egui);
        assert!(h.editor.panels.take_failure().is_none(), "frame {frames}");
        draw_egui((&device, &queue), &mut egui, &h.ctx, out, &target);
        frames += 1;
    }
    let second = read(&device, &queue, &target);
    let tile = h.editor.rects[SHORT];
    let edge = tile.width() - 12.0;
    let face = egui::Rect::from_min_size(tile.min + vec2(6.0, 4.0), vec2(edge, edge));
    for pixels in [&first, &second] {
        let card = colored(&h, pixels, face, super::theme::CARD);
        assert!((card as f32) < face.area() * 0.5, "{card}");
    }
}

#[test]
fn a_button_of_the_details_is_for_the_asset_it_was_pressed_on() {
    let mut h = opened();
    h.click(h.at("asset:prefab:bench"));
    let place = h.at("assets:place");
    h.run(vec![Event::PointerMoved(place)]);
    h.press(place, true);
    let other = Some("model:axiom-short");
    h.editor.run_command_with("asset.reveal", other).unwrap();
    h.frame();
    h.frame();
    assert!(h.editor.rects.contains_key("assets:place"));
    let up = Event::PointerButton {
        pos: h.at("assets:place"),
        button: PointerButton::Primary,
        pressed: false,
        modifiers: Modifiers::NONE,
    };
    let mut actions = h.run(vec![Event::PointerMoved(place), up]);
    actions.extend(h.run(vec![]));
    assert!(actions.is_empty(), "{} actions", actions.len());
}

#[test]
fn an_entry_picked_as_the_panel_is_hidden_is_not_kept_for_later() {
    for hidden in [false, true] {
        let mut h = opened();
        let mut d = Driver::new(&h.editor);
        let at = h.at(SHORT);
        right_click(&mut h, at);
        assert!(d.open_panel_menu(&mut h.editor));
        // As the window does: what was clicked runs at the end of the next frame.
        let menu = "assets_tile";
        let run = super::bars::BarRun::Pick(menu, "3".into());
        h.editor.bar_runs.push(run);
        let dock = h.editor.layout.dock.clone();
        if hidden {
            let spec =
                serde_json::json!({"v":1,"main":{"tabs":["console"],"active":0},"windows":[]});
            h.editor.layout.dock = super::layout::from_spec(&spec).unwrap().0;
        }
        h.frame();
        h.editor.layout.dock = dock;
        h.frame();
        assert_eq!(h.editor.assets.rename.is_none(), hidden);
    }
}
