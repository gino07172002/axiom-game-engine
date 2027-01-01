//! The HUD of a world in a window that is not there: where things are, what is drawn, and clicks.
#![allow(dead_code)]
use axiom_runtime::content_hud::{ContentHud, HudInput, Nav};
use axiom_runtime::ui_host::Pointer;
use axiom_runtime::{ui::Action, WorldRuntime};
use axiom_ui::{Affine2D, Color, DisplayCmd, PaintFill, ResourceHandle, Shape};
use serde_json::Value;

pub type Rect = [f32; 4];

pub struct Text {
    pub text: String,
    pub font: String,
    pub at: [f32; 2],
    pub color: Color,
}

pub struct Hud {
    pub hud: ContentHud,
    size: [u32; 2],
    /// The game runs: the controls can be used.
    pub live: bool,
    pub cursor: Option<[f32; 2]>,
}

impl Hud {
    pub fn new(r: &WorldRuntime, size: [u32; 2], live: bool) -> Self {
        let mut hud = Self {
            hud: ContentHud::new(),
            size,
            live,
            cursor: None,
        };
        hud.frame(r);
        hud
    }

    pub fn frame(&mut self, r: &WorldRuntime) {
        let effects = r.system::<axiom_runtime::ui_effects::UiEffects>();
        let input = HudInput {
            live: self.live,
            paused: !self.live,
            cursor: self.cursor,
            fx: effects.map(|fx| fx as &dyn axiom_runtime::ui_effects::EffectVisuals),
            ..Default::default()
        };
        let [w, h] = self.size;
        let gameplay = r.state().gameplay.as_ref();
        self.hud.prepare(gameplay, w, h, 1.0, input).unwrap();
        self.hud.mark_drawn();
    }

    pub fn layout(&self) -> Value {
        self.hud.ui_layout().expect("ui_layout")
    }

    pub fn panel(&self, id: &str) -> Rect {
        let layout = self.layout();
        let panels = layout["panels"].as_array().unwrap();
        let panel = panels.iter().find(|p| p["id"] == id);
        let panel = panel.unwrap_or_else(|| panic!("{id} in {layout}"));
        serde_json::from_value(panel["rect"].clone()).unwrap()
    }

    pub fn control(&self, key: &str) -> Option<Rect> {
        let found = self.hud.controls().find(|(k, _)| *k == key);
        found.map(|(_, rect)| rect)
    }

    pub fn middle(&self, key: &str) -> [f32; 2] {
        let [x, y, w, h] = self.control(key).unwrap_or_else(|| panic!("no {key}"));
        [x + w / 2.0, y + h / 2.0]
    }

    /// Presses and releases the mouse on a control.
    pub fn click(&mut self, key: &str) -> Option<Action> {
        let [x, y] = self.middle(key);
        assert!(self.hud.pointer(Pointer::Down, x, y).0, "{key}: pressed");
        let (taken, action) = self.hud.pointer(Pointer::Up, x, y);
        assert!(taken, "{key}: released");
        action
    }

    pub fn key(&mut self, nav: Nav) -> Option<Action> {
        self.hud.key(nav, |_| None)
    }

    /// Calls `see` with each thing drawn and what moves it to its place in the window.
    fn walk(&self, see: &mut dyn FnMut(&DisplayCmd, Affine2D)) {
        fn all(list: &[DisplayCmd], at: Affine2D, see: &mut dyn FnMut(&DisplayCmd, Affine2D)) {
            for command in list {
                match command {
                    DisplayCmd::Group { matrix, children } => {
                        all(children, at.compose(*matrix), see)
                    }
                    DisplayCmd::Clip { children, .. } | DisplayCmd::Layer { children, .. } => {
                        all(children, at, see)
                    }
                    command => see(command, at),
                }
            }
        }
        all(self.hud.commands(), Affine2D::IDENTITY, see);
    }

    pub fn texts(&self) -> Vec<Text> {
        let mut out = vec![];
        self.walk(&mut |command, at| {
            if let DisplayCmd::DrawGlyphRun {
                text,
                font_family,
                x,
                y,
                color,
                ..
            } = command
            {
                out.push(Text {
                    text: text.clone(),
                    font: font_family.clone(),
                    at: at.transform_point([*x, *y]),
                    color: *color,
                });
            }
        });
        out
    }

    pub fn says(&self, text: &str) -> bool {
        self.texts().iter().any(|t| t.text == text)
    }

    /// The pictures drawn, and whether as a frame (nine-slice).
    pub fn images(&self) -> Vec<(Rect, ResourceHandle, bool)> {
        let mut out = vec![];
        self.walk(&mut |command, at| {
            if let DisplayCmd::DrawImage {
                texture,
                dst_rect: r,
                nine_slice,
                ..
            } = command
            {
                out.push((
                    moved(at, [r.x, r.y, r.w, r.h]),
                    *texture,
                    nine_slice.is_some(),
                ));
            }
        });
        out
    }

    /// The filled boxes.
    pub fn boxes(&self) -> Vec<(Rect, Color)> {
        let mut out = vec![];
        self.walk(&mut |command, at| {
            if let DisplayCmd::DrawGeometry {
                shape: Shape::Rect { x, y, w, h, .. },
                fill: Some(PaintFill::Solid(color)),
                ..
            } = command
            {
                out.push((moved(at, [*x, *y, *w, *h]), *color));
            }
        });
        out
    }
}

fn moved(at: Affine2D, [x, y, w, h]: Rect) -> Rect {
    let [ax, ay] = at.transform_point([x, y]);
    let [bx, by] = at.transform_point([x + w, y + h]);
    [ax, ay, bx - ax, by - ay]
}

/// `b` lies in `a` (to a pixel).
pub fn holds(a: Rect, b: Rect) -> bool {
    let near = |v: f32, w: f32| v <= w + 1.0;
    near(a[0], b[0])
        && near(a[1], b[1])
        && near(b[0] + b[2], a[0] + a[2])
        && near(b[1] + b[3], a[1] + a[3])
}
