//! The RTS HUD: health bars, the selection rectangle and the minimap, all painted. The document
//! holds only the minimap's area: the left button moves the camera there, the right one the
//! selected units.
use super::{RtsSystem, ENEMY_BAR, PLAYER_BAR};
use axiom_core::gameplay::RuntimeCommand;
use axiom_runtime::{
    marks::{Painter, TextStyle},
    plugin_hud::{AreaButton, AreaEvent, AreaInput, Hud, HudView},
    ui::Action,
    world::RuntimeState,
};
use serde_json::{json, Value};
use std::borrow::Cow;

/// Between the minimap's frame and the window's edges, and between the frame and the map.
const MARGIN: f32 = 12.0;
const PAD: f32 = 6.0;

impl RtsSystem {
    /// The minimap's area for the size of the battlefield. Empty without a minimap.
    pub(crate) fn write_document(&self) -> String {
        if !self.sim.session.minimap {
            return String::new();
        }
        let [w, h] = self.map_size();
        let edge = MARGIN + PAD;
        format!(
            r#"use Studio

Window #root "" pointer_events=none:
  Stack fill:
    Box #minimap anchor=bottom-left offset={edge},-{edge} w={w} h={h} hit pointer_events=auto
"#
        )
    }

    /// Logical pixels per metre on the minimap.
    fn map_scale(&self) -> f32 {
        let grid = &self.sim.session.grid;
        let size = [grid.width, grid.height].map(|cells| cells as f32 * grid.cell_size);
        (240.0 / size[0]).min(170.0 / size[1])
    }

    fn map_size(&self) -> [f32; 2] {
        let (grid, scale) = (&self.sim.session.grid, self.map_scale());
        [grid.width, grid.height].map(|cells| cells as f32 * grid.cell_size * scale)
    }

    /// Terrain, structures, crystals, units and the camera footprint.
    fn paint_minimap(&self, state: &RuntimeState, painter: &mut Painter) {
        let (grid, scale) = (&self.sim.session.grid, self.map_scale());
        let ([sw, sh], [w, h]) = (painter.size(), self.map_size());
        let (left, top) = (MARGIN + PAD, sh - MARGIN - PAD - h);
        let at = |p: [f32; 2]| {
            [
                left + (p[0] - grid.origin[0]) * scale,
                top + (p[1] - grid.origin[1]) * scale,
            ]
        };
        let frame = [left - PAD, top - PAD, w + 2.0 * PAD, h + 2.0 * PAD];
        painter.rect(frame, 8.0, [10, 14, 20, 225]);
        painter.rect([left, top, w, h], 3.0, [50, 72, 46, 255]);
        let cell = grid.cell_size * scale;
        for c in &grid.blocked {
            let [x, y] = [c[0] as f32 * cell + left, c[1] as f32 * cell + top];
            painter.rect([x, y, cell, cell], 0.0, [104, 100, 92, 255]);
        }
        for r in self.sim.resources.iter().filter(|r| r.remaining > 0) {
            painter.circle(at(r.position), 3.2, [90, 235, 255, 255]);
        }
        let player = self.sim.session.player_faction;
        for b in &self.sim.buildings {
            let color = if b.health <= 0.0 {
                [60, 58, 56, 255]
            } else if b.def.faction == player {
                [70, 160, 255, 255]
            } else {
                [240, 80, 60, 255]
            };
            let s = if b.def.depot { 9.0 } else { 6.0 };
            let [x, y] = at(b.position);
            painter.rect([x - s * 0.5, y - s * 0.5, s, s], 1.0, color);
        }
        for (i, u) in self.sim.units.iter().enumerate() {
            if u.health <= 0.0 {
                continue;
            }
            let color = if self.sim.selected.contains(&i) {
                [255; 4]
            } else if u.def.faction == player {
                [120, 200, 255, 255]
            } else {
                [255, 110, 90, 255]
            };
            painter.circle(at(u.position), 1.8, color);
        }
        let aspect = sw / sh.max(1.0);
        let footprint = Self::camera_footprint(state, &self.sim.session.camera, aspect);
        if let Some((center, half)) = footprint {
            let [x0, y0] = at([center[0] - half[0], center[1] - half[1]]);
            let [x1, y1] = at([center[0] + half[0], center[1] + half[1]]);
            let (x0, y0) = (x0.max(left), y0.max(top));
            let (x1, y1) = (x1.min(left + w), y1.min(top + h));
            if x1 > x0 && y1 > y0 {
                painter.outline([x0, y0, x1 - x0, y1 - y0], 1.2, [255, 255, 255, 200]);
            }
        }
    }
}

impl Hud for RtsSystem {
    fn document(&self) -> Cow<'_, str> {
        Cow::Borrowed(&self.document)
    }

    fn paint(&self, state: &RuntimeState, _view: &HudView, painter: &mut Painter) {
        let [w, h] = painter.size();
        self.each_bar(state, [0.0, 0.0, w, h], |bar| {
            let ([x, y], width, height) = (bar.center, bar.width, bar.height);
            let back = [
                x - width * 0.5 - 1.0,
                y - height * 0.5 - 1.0,
                width + 2.0,
                height + 2.0,
            ];
            painter.rect(back, 1.5, [0, 0, 0, 175]);
            let fill = width * bar.fraction.clamp(0.0, 1.0);
            let inner = [x - width * 0.5, y - height * 0.5, fill, height];
            painter.rect(inner, 1.0, [bar.color[0], bar.color[1], bar.color[2], 255]);
            if let Some(queued) = bar.queued {
                let style = TextStyle {
                    size: 13.0,
                    color: [255, 214, 120, 255],
                    ..Default::default()
                };
                let at = [x + width * 0.5 + 6.0, y - 5.0];
                painter.text(at, [0.0, 0.5], &format!("×{queued}"), &style);
            }
        });
        if self.sim.session.minimap {
            self.paint_minimap(state, painter);
        }
        if let Some((a, _, b, _)) = self.drag {
            let x = [a[0].min(b[0]) * w, a[0].max(b[0]) * w];
            let y = [a[1].min(b[1]) * h, a[1].max(b[1]) * h];
            let rect = [x[0], y[0], x[1] - x[0], y[1] - y[0]];
            painter.rect(rect, 0.0, [90, 230, 130, 28]);
            painter.outline(rect, 1.5, [144, 238, 144, 255]);
        }
    }

    fn areas(&self) -> &[&str] {
        &["minimap"]
    }

    fn area(&self, _state: &RuntimeState, event: &AreaEvent) -> Option<Action> {
        let grid = &self.sim.session.grid;
        let scale = self.map_scale();
        let world = [
            grid.origin[0] + (event.at[0] - event.rect[0]) / scale,
            grid.origin[1] + (event.at[1] - event.rect[1]) / scale,
        ];
        let call = |action: &str, args: Value| {
            Some(Action::Gameplay(RuntimeCommand::Call {
                capability: "rts".into(),
                action: action.into(),
                args,
            }))
        };
        match event.input {
            AreaInput::Click(AreaButton::Primary) | AreaInput::Drag(AreaButton::Primary, _) => {
                call("camera", json!({"center": world}))
            }
            AreaInput::Click(AreaButton::Secondary) if !self.sim.selected.is_empty() => {
                call("move", json!({"destination": world}))
            }
            _ => None,
        }
    }
}

/// A bar over a unit or building, in logical pixels.
pub(crate) struct Bar {
    pub center: [f32; 2],
    pub width: f32,
    pub height: f32,
    pub fraction: f32,
    pub color: [u8; 3],
    /// On a production bar: the jobs waiting, written beside it.
    pub queued: Option<usize>,
}

impl RtsSystem {
    /// Health bars over damaged or selected units and every structure, plus the progress of
    /// production, in a window of `bounds` (`[x, y, w, h]`).
    pub(crate) fn each_bar(
        &self,
        state: &RuntimeState,
        bounds: [f32; 4],
        mut draw: impl FnMut(Bar),
    ) {
        let Some(view) = axiom_runtime::nameplate::active_view(state) else {
            return;
        };
        let player = self.sim.session.player_faction;
        let tint = |faction: u8| {
            if faction == player {
                PLAYER_BAR
            } else {
                ENEMY_BAR
            }
        };
        for (i, u) in self.sim.units.iter().enumerate() {
            let selected = self.sim.selected.contains(&i);
            if u.health <= 0.0 || (u.health >= u.max_health && !selected) {
                continue;
            }
            let over = [u.position[0], 1.3, u.position[1]];
            if let Some(center) = view.project(over.into(), bounds) {
                draw(Bar {
                    center,
                    width: 26.0,
                    height: 4.0,
                    fraction: u.health / u.max_health,
                    color: tint(u.def.faction),
                    queued: None,
                });
            }
        }
        for b in self.sim.buildings.iter().filter(|b| b.health > 0.0) {
            let height = if b.def.depot { 4.2 } else { 4.4 };
            let over = [b.position[0], height, b.position[1]];
            let Some([x, y]) = view.project(over.into(), bounds) else {
                continue;
            };
            let width = if b.def.depot { 76.0 } else { 52.0 };
            draw(Bar {
                center: [x, y],
                width,
                height: 7.0,
                fraction: b.health / b.max_health.max(1.0),
                color: tint(b.def.faction),
                queued: None,
            });
            let Some(job) = b.queue.front().filter(|_| b.def.faction == player) else {
                continue;
            };
            let recipe = self.sim.session.recipes.get(&job.recipe);
            let total = recipe.map_or(1, |r| r.build_ticks).max(1);
            draw(Bar {
                center: [x, y + 9.0],
                width,
                height: 4.0,
                fraction: 1.0 - job.remaining as f32 / total as f32,
                color: [255, 196, 64],
                queued: Some(b.queue.len()),
            });
        }
    }
}
