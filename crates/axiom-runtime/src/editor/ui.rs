use super::icons::Icon;
use super::{theme, Action, Dock, Editor};
use crate::world::WorldRuntime;
use axiom_core::{merge_json, Entity, World};
use egui::{Color32, Frame, Margin, Ui};
use serde_json::Value;

use super::theme::BACKDROP;
pub(super) use super::theme::{ACCENT, MUTED, SURFACE};

pub(super) fn component_value(world: &World, entity: &Entity, component: &str) -> Option<Value> {
    let mut inherited = entity
        .prefab
        .as_ref()
        .and_then(|p| world.prefabs.get(p))
        .and_then(|p| p.components.get(component))
        .cloned();
    if let Some(value) = entity.components.get(component) {
        merge_json(inherited.get_or_insert(Value::Null), value);
    }
    inherited
}

impl Editor {
    pub fn draw(&mut self, ctx: &egui::Context, runtime: &WorldRuntime) -> Vec<Action> {
        let mut actions = Vec::new();
        // The UI Editor preview reuses the runtime's decoded UI images (Arc clones, refreshed
        // only when its set changes): the editor never decodes on the main thread (plan M7).
        if let Some(g) = &runtime.state.gameplay {
            let same = g.images.len() == self.ui_editor.images.len()
                && g.images
                    .iter()
                    .zip(&self.ui_editor.images)
                    .all(|((a, x), (b, y))| a == b && x.key == y.key);
            if !same {
                self.ui_editor.images = g.images.clone();
            }
            if g.fonts.len() != self.ui_editor.fonts.len()
                || g.fonts
                    .iter()
                    .zip(&self.ui_editor.fonts)
                    .any(|((a, x), (b, y))| a != b || x.family != y.family)
            {
                self.ui_editor.fonts = g.fonts.clone();
            }
        }
        self.poll_look();
        let text_focused = super::panel::typing_in_egui(ctx);
        // These events are for the field of a panel.
        let typed = self.panels.typed_after_a_press(ctx);
        // While RMB is held in the scene view, WASD/QE fly the camera instead of switching
        // tools; a box selection in progress keeps Escape for itself.
        let scene_owns_keys = self.scene_input.marquee.is_some()
            || ctx.input(|i| super::viewport::rmb_held_in(i, self.viewport));
        // While the game has the keyboard only the Play commands stay bound; Esc gives the
        // keyboard back to the editor (the game never sees it then).
        if self.game.input {
            if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
                self.game.release_request = true;
            }
            let pressed = ctx.input(|i| self.shortcut_commands(i));
            for id in pressed.into_iter().filter(|id| id.starts_with("play.")) {
                if self.command_blocked(id).is_none() {
                    self.run_into(id, &mut actions);
                }
            }
        } else if !text_focused
            && self.renaming.is_none()
            && !scene_owns_keys
            && self.options.is_none()
            && !self.keys_captured(ctx)
        {
            // Every shortcut comes from the command registry (user overrides included).
            let ours = |events: &mut Vec<egui::Event>| {
                let mut at = 0..;
                events.retain(|_| {
                    let at = at.next().unwrap_or_default();
                    !typed.iter().any(|range| range.contains(&at))
                });
            };
            let pressed = ctx.input(|i| {
                if typed.is_empty() {
                    return self.shortcut_commands(i);
                }
                let mut rest = i.clone();
                ours(&mut rest.events);
                self.shortcut_commands(&rest)
            });
            for id in pressed {
                if self.command_blocked(id).is_none() {
                    self.run_into(id, &mut actions);
                }
            }
            // egui-winit turns Ctrl+C / Ctrl+V into Copy / Paste events, not key presses.
            let mut events = ctx.input(|i| i.events.clone());
            ours(&mut events);
            for event in events {
                match event {
                    egui::Event::Copy if self.selected.is_some() => {
                        self.run_into("edit.copy", &mut actions);
                    }
                    egui::Event::Paste(text) if !self.dirty() && self.drag.is_none() => {
                        // Pasted text may be an ID list from another window or an agent.
                        let ids: Vec<String> = text
                            .lines()
                            .map(str::trim)
                            .filter(|id| self.world.entity(id).is_some())
                            .map(str::to_owned)
                            .collect();
                        if !ids.is_empty() {
                            self.clipboard = ids;
                        }
                        if !self.clipboard.is_empty() {
                            self.run_into("edit.paste", &mut actions);
                        }
                    }
                    _ => {}
                }
            }
        }
        if let Some(text) = self.pending_copy.take() {
            ctx.copy_text(text);
        }
        // Filled again by whichever tabs are drawn this frame.
        self.rects.clear();
        self.tuning.begin_frame();
        self.chrome_setup(ctx);
        // Play preview: the timeline playhead follows the runtime.
        self.tween_ui.live = if self.previewing {
            self.selected
                .as_deref()
                .and_then(|id| runtime.system::<crate::tween::TweenSystem>()?.playback(id))
                .map(|(clip, time, _)| (clip.to_owned(), time))
        } else {
            None
        };
        // Every panel is a dock tab (Window menu / `window.*` reopen closed ones). The state is
        // lent to the dock area for the frame; `show_dock` calls made meanwhile wait in
        // `layout.pending`.
        let mut dock = self
            .layout
            .dock
            .take()
            .unwrap_or_else(super::layout::default_state);
        let style = self
            .layout
            .style
            .get_or_insert_with(|| dock_style(&ctx.style()))
            .clone();
        // Filled again by the Game tab and the Inspector camera preview if they are drawn.
        self.game.rect = egui::Rect::NOTHING;
        self.game.hovered = false;
        self.camera_preview.rect = egui::Rect::NOTHING;
        self.camera_preview.camera = None;
        self.live.shown = false;
        self.debug.profiler.visible = false;
        // A floating Inspector has a window frame over the preview hole: no preview there.
        let inspector_floating = dock
            .find_tab(&Dock::Inspector)
            .is_some_and(|(surface, _, _)| !surface.is_main());
        let mut host = TabHost {
            editor: self,
            runtime,
            actions: &mut actions,
            scene: false,
            game: false,
            inspector_floating,
            alone: dock
                .main_surface()
                .iter()
                .filter_map(|n| match n {
                    egui_dock::Node::Leaf { tabs, .. } if tabs.len() == 1 => Some(tabs[0]),
                    _ => None,
                })
                .fold(0, |bits, tab| bits | tab_bit(tab)),
            bars: {
                // Each leaf's tab strip (last frame's rectangles), keyed by its active tab.
                let mut bars = [None; 16];
                // Every surface (floating windows too: their tabs close from this menu).
                let leaves = dock.iter_all_nodes().filter_map(|(_, n)| match n {
                    egui_dock::Node::Leaf {
                        rect,
                        viewport,
                        tabs,
                        active,
                        collapsed,
                        ..
                    } if !*collapsed && rect.is_positive() && viewport.min.y > rect.min.y => {
                        let bar = egui::Rect::from_min_max(
                            rect.min,
                            egui::pos2(rect.max.x, viewport.min.y),
                        );
                        tabs.get(active.0).map(|t| (*t, bar))
                    }
                    _ => None,
                });
                for (slot, leaf) in bars.iter_mut().zip(leaves) {
                    *slot = Some(leaf);
                }
                bars
            },
            panel_command: None,
        };
        egui_dock::DockArea::new(&mut dock)
            .id(egui::Id::new("editor_dock_area"))
            .style(style)
            .show_leaf_collapse_buttons(false)
            // One click must not close a whole group (e.g. all eight bottom tabs).
            .show_leaf_close_all_buttons(false)
            // Tabs close from the panel "…" menu (window.close), not an X on every tab.
            .show_close_buttons(false)
            .show(ctx, &mut host);
        let (scene, game) = (host.scene, host.game);
        let panel_command = host.panel_command.take();
        self.panel_icons(ctx, &dock);
        self.layout.dock = Some(dock);
        self.layout.apply_pending();
        if let Some((id, arg)) = panel_command {
            if let Err(e) = self.run_command_with(id, arg.as_deref()) {
                self.set_error(format!("{e:#}"));
            }
        }
        self.scene_visible = scene;
        if !scene {
            self.scene_hidden();
        }
        self.game.visible = game && self.game.rect.is_positive();
        // A click anywhere else in the editor takes the input back from the game.
        if self.game.input && !self.game.hovered && ctx.input(|i| i.pointer.primary_pressed()) {
            self.game.release_request = true;
        }
        if !self.game.visible {
            self.game.rect = egui::Rect::NOTHING;
            // Hidden Game tab: the game cannot keep the keyboard.
            self.game.capture_request = false;
            if self.game.input {
                self.game.release_request = true;
            }
        }
        self.merge_window(ctx, &mut actions);
        actions.extend(self.ghost_request());
        self.take_reveal(ctx, &mut actions);
        self.command_windows(ctx, &mut actions);
        // One that no panel took: it was hidden meanwhile.
        self.panel_pick = None;
        let about = std::mem::take(&mut self.runs_about);
        for (at, run) in std::mem::take(&mut self.bar_runs).into_iter().enumerate() {
            // One about the selection was picked for the one there was then.
            let of = about.get(at);
            if run.about_selection() && of.is_some_and(|(of, _)| *of != self.selection_key()) {
                continue;
            }
            // Nor one of a panel that this frame hid: it can be back in the next one.
            let shown = |panel| self.panels.shown_now(panel, ctx);
            let of_panel =
                matches!(run, super::bars::BarRun::Pick(..)) || of.is_some_and(|(_, panel)| *panel);
            if of_panel && !self.menu_of.is_some_and(shown) {
                continue;
            }
            self.run_bar(run, &mut actions);
        }
        if let Some(menu) = &self.panel_menu {
            self.menu_of = Some(menu.panel);
        }
        // Not while a button is held (dragging a separator or a window would write the
        // preferences file every frame); the change is saved on release.
        if !ctx.input(|i| i.pointer.any_down()) {
            self.save_prefs();
        }
        actions
    }

    /// The Scene tab is not drawn (closed, behind another tab, collapsed): nothing may keep
    /// acting on its last rectangle.
    fn scene_hidden(&mut self) {
        self.viewport = egui::Rect::NOTHING;
        self.scene_input.marquee = None;
        self.scene_input.flying = false;
        self.scene_input.point_drag = None;
        if self.drag.is_some() {
            // Same as Escape during a gizmo drag: back to the committed transform.
            self.select(self.selected.clone());
        }
    }

    /// Scene tab: tool strip and the viewport (composited by the renderer under the UI).
    fn scene_tab(&mut self, ui: &mut Ui, runtime: &WorldRuntime, actions: &mut Vec<Action>) {
        ui.spacing_mut().item_spacing.y = 0.0;
        Frame::new()
            .fill(SURFACE)
            .inner_margin(Margin::symmetric(8, 6))
            .show(ui, |ui| self.scene_bar(ui, actions));
        self.scene_view(ui, runtime, actions);
        self.viewport_overlay(ui, actions);
    }

    /// Over the scene view: FPS chip (top left; the hint line is bottom left), Frame and
    /// Fullscreen (bottom right).
    fn viewport_overlay(&mut self, ui: &mut Ui, actions: &mut Vec<Action>) {
        let rect = self.viewport;
        if !rect.is_positive() || rect.height() < 80.0 {
            return;
        }
        let painter = ui.painter_at(rect);
        // Rounded frame: the view is composited as a rectangle; the panel colour masks its
        // corners and a 1 px border outlines it.
        theme::round_corners(&painter, rect, 10.0, SURFACE);
        painter.rect_stroke(
            rect,
            10.0,
            egui::Stroke::new(1.0_f32, theme::BORDER),
            egui::StrokeKind::Inside,
        );
        let ms = if self.fps > 0.0 {
            1000.0 / self.fps
        } else {
            0.0
        };
        let galley = painter.layout_no_wrap(
            format!("FPS {:.0}  |  {ms:.1} ms", self.fps),
            egui::FontId::proportional(12.0),
            theme::TEXT,
        );
        let size = galley.size() + egui::vec2(20.0, 12.0);
        let chip = egui::Rect::from_min_size(
            egui::pos2(rect.left() + 12.0, rect.bottom() - 12.0 - size.y),
            size,
        );
        painter.rect_filled(chip, 8.0, Color32::from_black_alpha(170));
        painter.galley(chip.min + egui::vec2(10.0, 6.0), galley, theme::TEXT);
        let icons = self.icons;
        let mut run = None;
        for (i, (icon, cmd)) in [
            (Icon::Fullscreen, "view.fullscreen"),
            (Icon::Frame, "edit.frame"),
        ]
        .into_iter()
        .enumerate()
        {
            let at = egui::Rect::from_min_size(
                egui::pos2(rect.right() - 40.0 - i as f32 * 36.0, rect.bottom() - 40.0),
                egui::vec2(30.0, 30.0),
            );
            painter.rect_filled(at, 6.0, Color32::from_black_alpha(150));
            let blocked = self.command_blocked(cmd);
            let title = super::commands::command(cmd).map_or(cmd, |c| c.title);
            let tip = format!("{title}  {}", self.shortcut_text(cmd));
            let r = ui.put(at, |ui: &mut Ui| {
                ui.add_enabled_ui(blocked.is_none(), |ui| {
                    theme::icon_button_sized(ui, icons, icon, &tip, false, 30.0)
                })
                .inner
            });
            self.rects.insert(format!("scene:{cmd}"), r.rect);
            if r.clicked() {
                run = Some(cmd);
            }
        }
        if let Some(cmd) = run {
            self.run_into(cmd, actions);
        }
    }

    /// Undo / redo. While writes are saving, the step they will push may not exist yet; the
    /// host's write queue then resolves the target revision when the restore is sent.
    pub(super) fn restore_action(&self, redo: bool) -> Option<Action> {
        let stack = if redo { &self.redo } else { &self.undo };
        let rev = match stack.last() {
            Some(rev) => *rev,
            None if self.saving > 0 => 0,
            None => return None,
        };
        Some(Action::Restore { rev, redo })
    }
}

/// Draws the editor's panels as dock tabs for one frame.
struct TabHost<'a> {
    editor: &'a mut Editor,
    runtime: &'a WorldRuntime,
    actions: &'a mut Vec<Action>,
    /// The Scene tab body was drawn.
    scene: bool,
    /// The Game tab body was drawn.
    game: bool,
    /// The Inspector is in a floating window (no camera preview hole there).
    inspector_floating: bool,
    /// Tabs alone in their leaf (bits by `Dock::ALL` index): their tab is the panel's title,
    /// not a pill.
    alone: u32,
    /// Active tab -> its leaf's tab strip, for the "…" panel menu.
    bars: [Option<(Dock, egui::Rect)>; 16],
    /// A layout command picked in a panel menu (runs once the dock state is back).
    panel_command: Option<(&'static str, Option<String>)>,
}

impl egui_dock::TabViewer for TabHost<'_> {
    type Tab = Dock;
    fn title(&mut self, tab: &mut Dock) -> egui::WidgetText {
        // Room for the tab icon, painted over the leading spaces (panels.rs).
        self.editor.tab_label(*tab).into()
    }
    /// Stable per tab (the default uses the title, which changes with the counts).
    fn id(&mut self, tab: &mut Dock) -> egui::Id {
        egui::Id::new(("editor_tab", tab.name()))
    }
    fn ui(&mut self, ui: &mut Ui, tab: &mut Dock) {
        let bar = self
            .bars
            .iter()
            .flatten()
            .find(|(t, _)| t == tab)
            .map(|(_, r)| *r);
        if let Some(command) = self.editor.panel_menu(ui, *tab, bar) {
            self.panel_command = Some(command);
        }
        let (editor, actions) = (&mut *self.editor, &mut *self.actions);
        match *tab {
            Dock::Hierarchy => {
                editor.hierarchy(ui, actions);
            }
            Dock::Inspector => {
                ui.spacing_mut().item_spacing = egui::vec2(8.0, 5.0);
                // The docked Inspector paints its own background, leaving the camera
                // preview hole (if any) transparent for the view drawn underneath.
                let background = (!self.inspector_floating)
                    .then(|| (ui.painter().add(egui::Shape::Noop), ui.clip_rect()));
                editor.inspector(ui, self.runtime, actions, self.inspector_floating);
                if let Some((index, body)) = background {
                    let hole = editor.camera_preview.rect.intersect(body);
                    let shapes = if hole.is_positive() {
                        [
                            egui::Rect::from_min_max(body.min, egui::pos2(body.max.x, hole.min.y)),
                            egui::Rect::from_min_max(egui::pos2(body.min.x, hole.max.y), body.max),
                            egui::Rect::from_min_max(
                                egui::pos2(body.min.x, hole.min.y),
                                egui::pos2(hole.min.x, hole.max.y),
                            ),
                            egui::Rect::from_min_max(
                                egui::pos2(hole.max.x, hole.min.y),
                                egui::pos2(body.max.x, hole.max.y),
                            ),
                        ]
                        .into_iter()
                        .filter(|r| r.is_positive())
                        .map(|r| egui::Shape::rect_filled(r, 0.0, SURFACE))
                        .collect()
                    } else {
                        vec![egui::Shape::rect_filled(body, 0.0, SURFACE)]
                    };
                    ui.painter().set(index, egui::Shape::Vec(shapes));
                }
            }
            Dock::Scene => {
                self.scene = true;
                editor.scene_tab(ui, self.runtime, actions);
            }
            Dock::Game => {
                self.game = true;
                editor.game_tab(ui, self.runtime, actions);
            }
            Dock::World => editor.world_tab(ui, actions),
            Dock::UiEditor => editor.ui_editor_tab(ui, actions),
            Dock::Graphs => editor.graph_tab(ui, self.runtime, actions),
            Dock::Assets => editor.asset_browser(ui, actions),
            Dock::Console => editor.console_tab(ui),
            Dock::Profiler => editor.profiler_tab(ui),
            Dock::Trace => editor.trace_tab(ui),
            Dock::InputMap => editor.input_map_tab(ui, actions),
            Dock::Localization => editor.localization_tab(ui, actions),
            Dock::Animation => editor.animation_tab(ui, self.runtime, actions),
            Dock::Vfx => editor.vfx_tab(ui, actions),
            other => editor.list_tab(ui, other, actions),
        }
    }
    /// Scene and Game are composited by the renderer at the tab's rectangle on the main
    /// surface (a floating window would draw its frame over them).
    fn allowed_in_windows(&self, tab: &mut Dock) -> bool {
        // The UI Editor canvas is drawn in its own egui areas, which would sit under a window.
        !matches!(tab, Dock::Scene | Dock::Game | Dock::UiEditor)
    }
    /// Scene and Game bodies stay transparent so the world drawn underneath shows; the docked
    /// Inspector paints its own background around the camera preview.
    fn clear_background(&self, tab: &Dock) -> bool {
        match tab {
            Dock::Scene | Dock::Game => false,
            Dock::Inspector => self.inspector_floating,
            _ => true,
        }
    }
    /// Every panel scrolls its own content (the hierarchy is a virtual list).
    fn scroll_bars(&self, _tab: &Dock) -> [bool; 2] {
        [false, false]
    }
    fn tab_style_override(
        &self,
        tab: &Dock,
        global: &egui_dock::TabStyle,
    ) -> Option<egui_dock::TabStyle> {
        let alone = self.alone & tab_bit(*tab) != 0;
        let canvas = matches!(tab, Dock::Scene | Dock::Game);
        (alone || canvas).then(|| {
            let mut style = if alone {
                header_tab_style(global)
            } else {
                global.clone()
            };
            if canvas {
                style.tab_body.inner_margin = Margin::ZERO;
            }
            style
        })
    }
}

/// The dock look: the editor's panel colors on the egui-derived defaults.
fn dock_style(style: &egui::Style) -> egui_dock::Style {
    let mut dock = egui_dock::Style::from_egui(style);
    // Each leaf is a rounded, bordered panel; the strip on top is its header (pill tabs).
    dock.tab_bar.bg_fill = SURFACE;
    dock.tab_bar.height = 36.0;
    dock.tab_bar.hline_color = theme::BORDER;
    dock.tab_bar.corner_radius = egui::CornerRadius {
        nw: 8,
        ne: 8,
        sw: 0,
        se: 0,
    };
    dock.tab.tab_body.bg_fill = SURFACE;
    dock.tab.tab_body.inner_margin = Margin::same(10);
    dock.tab.tab_body.stroke = egui::Stroke::new(1.0_f32, theme::BORDER);
    dock.tab.tab_body.corner_radius = egui::CornerRadius {
        nw: 0,
        ne: 0,
        sw: 8,
        se: 8,
    };
    for (tab, fill, outline, text) in [
        (
            &mut dock.tab.active,
            theme::ACCENT_SOFT,
            theme::ACCENT_EDGE,
            Color32::WHITE,
        ),
        (
            &mut dock.tab.focused,
            theme::ACCENT_SOFT,
            theme::ACCENT_EDGE,
            Color32::WHITE,
        ),
        (
            &mut dock.tab.active_with_kb_focus,
            theme::ACCENT_SOFT,
            ACCENT,
            Color32::WHITE,
        ),
        (
            &mut dock.tab.focused_with_kb_focus,
            theme::ACCENT_SOFT,
            ACCENT,
            Color32::WHITE,
        ),
        (&mut dock.tab.inactive, SURFACE, SURFACE, MUTED),
        (
            &mut dock.tab.inactive_with_kb_focus,
            SURFACE,
            theme::BORDER,
            MUTED,
        ),
        (
            &mut dock.tab.hovered,
            theme::CONTROL,
            theme::CONTROL,
            theme::TEXT,
        ),
    ] {
        tab.bg_fill = fill;
        tab.text_color = text;
        tab.outline_color = outline;
        tab.corner_radius = egui::CornerRadius::same(7);
    }
    // Gaps between panels show the window backdrop.
    dock.separator.width = 6.0;
    dock.separator.color_idle = BACKDROP;
    dock.separator.color_hovered = theme::BORDER;
    dock.separator.color_dragged = ACCENT;
    dock.main_surface_border_stroke = egui::Stroke::NONE;
    dock
}

fn tab_bit(tab: Dock) -> u32 {
    1 << Dock::ALL.iter().position(|d| *d == tab).unwrap_or(31)
}

/// The tab of a single-tab leaf is drawn as a plain panel title (no pill).
fn header_tab_style(global: &egui_dock::TabStyle) -> egui_dock::TabStyle {
    let mut style = global.clone();
    for tab in [
        &mut style.active,
        &mut style.focused,
        &mut style.active_with_kb_focus,
        &mut style.focused_with_kb_focus,
        &mut style.hovered,
        &mut style.inactive,
    ] {
        tab.bg_fill = SURFACE;
        tab.outline_color = SURFACE;
        tab.text_color = theme::TEXT;
    }
    style
}

/// Hierarchy row height (also the virtualization step of `show_rows`).
fn has_component(world: &World, e: &Entity, component: &str) -> bool {
    e.components.contains_key(component)
        || e.prefab
            .as_ref()
            .and_then(|p| world.prefabs.get(p))
            .is_some_and(|p| p.components.contains_key(component))
}

/// Small type badges for a hierarchy row. Plain ASCII: the bundled fonts lack most symbols.
pub(super) fn badges(world: &World, e: &Entity) -> Vec<(&'static str, Color32)> {
    let mut out = vec![];
    for (component, text, color) in [
        ("render.camera", "CAM", Color32::from_rgb(120, 180, 255)),
        ("render.light", "LIGHT", Color32::from_rgb(255, 222, 120)),
        ("render.mesh", "MESH", Color32::from_rgb(105, 205, 190)),
        ("render.geometry", "GEO", Color32::from_rgb(140, 210, 120)),
        ("animation.player", "SKIN", Color32::from_rgb(200, 150, 255)),
        ("fsm.agent", "FSM", Color32::from_rgb(255, 170, 100)),
        ("trigger.zone", "TRIG", Color32::from_rgb(120, 230, 210)),
        ("path.spline", "PATH", Color32::from_rgb(255, 176, 72)),
        ("path.follow", "FOLLOW", Color32::from_rgb(255, 214, 150)),
        ("nav.agent", "NAV", Color32::from_rgb(110, 200, 255)),
        ("interact.target", "USE", Color32::from_rgb(255, 205, 90)),
        ("tween.clips", "TWEEN", Color32::from_rgb(240, 150, 200)),
        ("audio.source", "SND", Color32::from_rgb(150, 230, 140)),
        ("audio.listener", "EAR", Color32::from_rgb(190, 170, 255)),
        ("camera.follow", "RIG", Color32::from_rgb(255, 214, 92)),
    ] {
        if has_component(world, e, component) {
            out.push((text, color));
        }
    }
    if e.prefab.is_some() {
        out.push(("PFB", Color32::from_rgb(235, 205, 110)));
    }
    out
}

pub(super) fn badge_meaning(text: &str) -> &'static str {
    match text {
        "CAM" => "render.camera",
        "LIGHT" => "render.light (directional, point, spot or area)",
        "MESH" => "render.mesh (primitive parts)",
        "GEO" => "render.geometry (procedural)",
        "SKIN" => "animation.player (glTF skinned model)",
        "FSM" => "fsm.agent (state machine behaviour)",
        "TRIG" => "trigger.zone (enter/exit events)",
        "PATH" => "path.spline (route for path followers)",
        "FOLLOW" => "path.follow (moves along a path)",
        "NAV" => "nav.agent (walks to targets around obstacles)",
        "USE" => "interact.target (talk / open with a button near it)",
        "TWEEN" => "tween.clips (keyframed property animation)",
        "SND" => "audio.source (positional sound)",
        "EAR" => "audio.listener (where sounds are heard from)",
        "RIG" => "camera.follow (follows a target, stops in front of walls)",
        _ => "prefab instance",
    }
}

/// The type icon of a Hierarchy row (most telling component first) and its tooltip.
pub(super) fn entity_icon(world: &World, e: &Entity, branch: bool) -> (Icon, &'static str) {
    let prefab = e.prefab.as_ref().and_then(|p| world.prefabs.get(p));
    let has = |c: &str| {
        e.components.contains_key(c) || prefab.is_some_and(|p| p.components.contains_key(c))
    };
    let light_kind = || {
        [
            e.components.get("render.light"),
            prefab.and_then(|p| p.components.get("render.light")),
        ]
        .into_iter()
        .flatten()
        .find_map(|v| v.get("kind")?.as_str())
    };
    if has("camera.follow") {
        (Icon::CameraFollow, "Follow camera")
    } else if has("render.camera") {
        (Icon::Camera, "Camera")
    } else if has("render.light") {
        match light_kind() {
            Some("directional") => (Icon::LightDirectional, "Directional light"),
            Some("spot") => (Icon::LightSpot, "Spot light"),
            Some("area") => (Icon::LightArea, "Area light"),
            _ => (Icon::LightPoint, "Point light"),
        }
    } else if has("trigger.zone") {
        (Icon::Trigger, "Trigger zone")
    } else if has("path.spline") {
        (Icon::Path, "Path")
    } else if has("audio.source") {
        (Icon::Audio, "Audio source")
    } else if has("audio.listener") {
        (Icon::AudioListener, "Audio listener")
    } else if has("animation.player") {
        (Icon::Skeleton, "Animated model")
    } else if has("render.mesh") || has("render.geometry") {
        (Icon::Mesh, "Mesh")
    } else if has("nav.agent") {
        (Icon::Nav, "Navigation agent")
    } else if has("fsm.agent") {
        (Icon::Fsm, "State machine agent")
    } else if has("interact.target") {
        (Icon::Interact, "Interactable")
    } else if has("tween.clips") {
        (Icon::Tween, "Tweened object")
    } else if e.prefab.is_some() {
        (Icon::Prefab, "Prefab instance")
    } else if branch {
        (Icon::Folder, "Group (parent of other objects)")
    } else {
        (Icon::Entity, "Object")
    }
}

/// Hierarchy search: whitespace-separated tokens that must all match. `tag:x` (exact tag),
/// `has:component` (authored or prefab-inherited), `prefab:id`; any other token matches a
/// substring of the ID or label. `term` is already lowercase.
pub(crate) fn search_matches(world: &World, e: &Entity, term: &str) -> bool {
    term.split_whitespace().all(|token| {
        if let Some(tag) = token.strip_prefix("tag:") {
            e.tags.iter().any(|t| t.to_lowercase() == tag)
        } else if let Some(c) = token.strip_prefix("has:") {
            e.components.keys().any(|k| k.to_lowercase() == c)
                || e.prefab
                    .as_ref()
                    .and_then(|p| world.prefabs.get(p))
                    .is_some_and(|p| p.components.keys().any(|k| k.to_lowercase() == c))
        } else if let Some(p) = token.strip_prefix("prefab:") {
            e.prefab.as_ref().is_some_and(|x| x.to_lowercase() == p)
        } else {
            e.id.to_lowercase().contains(token)
                || e.label
                    .as_ref()
                    .is_some_and(|n| n.to_lowercase().contains(token))
        }
    })
}

pub(super) fn truncate(text: &str, limit: usize) -> String {
    let mut chars = text.chars();
    let mut display: String = chars.by_ref().take(limit).collect();
    if chars.next().is_some() {
        display.push('…');
    }
    display
}
