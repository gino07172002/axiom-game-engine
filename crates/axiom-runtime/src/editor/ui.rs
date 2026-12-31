use super::canvas::Sketch;
use super::icons::Icon;
use super::{theme, Action, Dock, Editor};
use crate::world::WorldRuntime;
use axiom_core::{merge_json, Entity, World};
use egui::{Color32, Frame, Margin, Ui};
use serde_json::Value;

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
        // Every panel is a dock tab (Window menu / `window.*` reopen closed ones).
        // Filled again by the Game tab and the Inspector camera preview if they are drawn.
        self.game.rect = egui::Rect::NOTHING;
        self.game.hovered = false;
        self.camera_preview.rect = egui::Rect::NOTHING;
        self.camera_preview.camera = None;
        self.live.shown = false;
        self.debug.profiler.visible = false;
        let [scene, game] = self.dock_area(ctx, runtime, &mut actions);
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

    /// What the tab `tab` shows. `drawn`: whether the Scene and the Game were.
    pub(super) fn dock_tab(
        &mut self,
        ui: &mut Ui,
        tab: Dock,
        floating: bool,
        runtime: &WorldRuntime,
        actions: &mut Vec<Action>,
        drawn: &mut [bool; 2],
    ) {
        match tab {
            Dock::Hierarchy => {
                self.hierarchy(ui, actions);
            }
            Dock::Inspector => {
                ui.spacing_mut().item_spacing = egui::vec2(8.0, 5.0);
                // The docked Inspector paints its own background, leaving the camera
                // preview hole (if any) transparent for the view drawn underneath.
                let background =
                    (!floating).then(|| (ui.painter().add(egui::Shape::Noop), ui.clip_rect()));
                self.inspector(ui, runtime, actions, floating);
                if let Some((index, body)) = background {
                    let hole = self.camera_preview.rect.intersect(body);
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
                drawn[0] = true;
                self.scene_tab(ui, runtime, actions);
            }
            Dock::Game => {
                drawn[1] = true;
                self.game_tab(ui, runtime, actions);
            }
            Dock::World => self.world_tab(ui, actions),
            Dock::UiEditor => self.ui_editor_tab(ui, actions),
            Dock::Graphs => self.graph_tab(ui, runtime, actions),
            Dock::Assets => self.asset_browser(ui, actions),
            Dock::Console => self.console_tab(ui),
            Dock::Profiler => self.profiler_tab(ui),
            Dock::Trace => self.trace_tab(ui),
            Dock::InputMap => self.input_map_tab(ui, actions),
            Dock::Localization => self.localization_tab(ui, actions),
            Dock::Animation => self.animation_tab(ui, runtime, actions),
            Dock::Vfx => self.vfx_tab(ui, actions),
            other => self.list_tab(ui, other, actions),
        }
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
    }

    /// The rounded frame of the scene view: the view is composited as a rectangle, the panel
    /// colour covers its corners.
    pub(super) fn scene_frame(&self, painter: &Sketch) {
        let rect = self.viewport;
        if rect.is_positive() && rect.height() >= 80.0 {
            painter.round_corners(rect, 10.0, SURFACE);
            let edge = egui::Stroke::new(1.0_f32, theme::BORDER);
            painter.rect(rect, 10.0, Color32::TRANSPARENT, Some(edge));
        }
    }

    /// The frame rate, left of the hint line of the scene view. It changes all the time: a small
    /// panel of its own, so that the other marks need not be drawn again.
    pub(super) fn scene_fps(&mut self, ui: &mut Ui) {
        let rect = self.viewport;
        if !rect.is_positive() || rect.height() < 80.0 {
            return;
        }
        let ms = if self.fps > 0.0 {
            1000.0 / self.fps
        } else {
            0.0
        };
        let at = rect.left_bottom() + egui::vec2(12.0, -12.0);
        let area =
            egui::Rect::from_min_max(at - egui::vec2(0.0, 32.0), at + egui::vec2(160.0, 0.0));
        let marks = self.fps_mark.clone();
        let painter = marks.sketch(ui.ctx(), area.intersect(rect));
        painter.chip(
            at,
            egui::Align2::LEFT_BOTTOM,
            format!("FPS {:.0}  |  {ms:.1} ms", self.fps),
            12.0,
            (egui::vec2(10.0, 6.0), 8.0),
            theme::TEXT,
        );
        self.show_sketch(ui, "scene_fps", &marks, painter);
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
