//! In-world name tags: `ui.nameplate {text | key, height?, color?, class?, style?}` draws a
//! label above an entity, projected through the active game camera. Generic (players, NPCs,
//! signs), data-only. `key` reads the label from the `ui.document` catalogs; `class` /
//! `style` (or `theme.nameplate`'s defaults) take a theme text class and panel style; plates
//! fade and hide by `theme.nameplate` distances (plan N1).
use crate::{
    marks::{Painter, TextStyle},
    plugin_hud::{Hud, HudView},
    presentation::RenderView,
    ui::{Action, UiState},
    world::*,
};
use anyhow::{ensure, Result};
use axiom_core::{
    ui_theme::{NameplateTheme, PanelStyle, TextClass},
    *,
};
use glam::Vec3;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::any::Any;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Nameplate {
    /// Fixed label; with `key` it is only the fallback when no catalog has the key.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub text: String,
    /// Catalog key of the label (follows the locale).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    /// Theme text class (`ui.document.theme.text`); default `theme.nameplate.class`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub class: Option<String>,
    /// Theme panel style (`ui.document.theme.panel`); default `theme.nameplate.style`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub style: Option<String>,
    /// Height above the entity origin in meters.
    #[serde(default = "default_height")]
    pub height: f32,
    #[serde(default = "default_color")]
    pub color: [f32; 3],
}
fn default_height() -> f32 {
    1.6
}
fn default_color() -> [f32; 3] {
    [1.0, 1.0, 1.0]
}
impl Nameplate {
    fn validate(&self) -> Result<()> {
        ensure!(
            self.text.chars().count() <= 48,
            "nameplate text must be at most 48 characters"
        );
        ensure!(
            !self.text.is_empty() || self.key.is_some(),
            "nameplate needs text or key"
        );
        for (field, v) in [
            ("key", &self.key),
            ("class", &self.class),
            ("style", &self.style),
        ] {
            if let Some(v) = v {
                ensure!(
                    !v.is_empty() && v.len() <= 64,
                    "nameplate {field} must be 1..64 characters"
                );
            }
        }
        ensure!(
            self.height.is_finite()
                && (-10.0..=50.0).contains(&self.height)
                && self
                    .color
                    .iter()
                    .all(|c| c.is_finite() && (0.0..=1.0).contains(c)),
            "nameplate height -10..50, color 0..1"
        );
        Ok(())
    }
}

struct NameplateSystem {
    plates: Vec<(usize, Nameplate)>,
}

impl NameplateSystem {
    /// Calls `draw` with each plate that shows in `screen` (x, y, width, height), its centre
    /// there and its opacity. Far plates fade and are skipped so crowds stay readable.
    fn each(
        &self,
        state: &RuntimeState,
        screen: [f32; 4],
        mut draw: impl FnMut(&Nameplate, [f32; 2], f32),
    ) {
        let Some(view) = active_view(state) else {
            return;
        };
        let document = state.gameplay.as_ref().and_then(|g| g.compiled.ui.as_ref());
        let theme = document.and_then(|d| d.theme.as_ref()?.nameplate.as_ref());
        for (slot, plate) in &self.plates {
            if !state.compiled.enabled[*slot] {
                continue;
            }
            let Some(t) = state.transforms[*slot].as_ref() else {
                continue;
            };
            let p = Vec3::from_array(t.position) + Vec3::Y * plate.height;
            let distance = (p - view.eye).length();
            let opacity = match theme {
                Some(theme) => theme.opacity(distance),
                None => NameplateTheme::default().opacity(distance),
            };
            if opacity <= 0.0 {
                continue;
            }
            if let Some(at) = view.project(p, screen) {
                draw(plate, at, opacity);
            }
        }
    }
}

impl Hud for NameplateSystem {
    fn paint(&self, state: &RuntimeState, _view: &HudView, painter: &mut Painter) {
        let g = state.gameplay.as_ref();
        let [w, h] = painter.size();
        self.each(state, [0.0, 0.0, w, h], |plate, [x, y], opacity| {
            let fade = |[r, g, b, a]: [u8; 4]| [r, g, b, (f32::from(a) * opacity).round() as u8];
            let [r, gr, b] = plate.color.map(|c| (c * 255.0) as u8);
            let (class, style) = themed(g, plate);
            let text = TextStyle {
                size: class.and_then(|c| c.size).unwrap_or(14.0),
                color: fade(class.and_then(|c| c.color).unwrap_or([r, gr, b, 255])),
                font: class.and_then(|c| c.font.as_deref()),
                shadow: class.and_then(|c| c.shadow).map(fade),
                ..Default::default()
            };
            // Without a style: a dark rounded box.
            let (fill, corner, pad) = match style {
                Some(s) => (
                    s.fill,
                    s.corner.unwrap_or(0.0),
                    s.padding.map_or([5.0, 2.0], |p| [p, p]),
                ),
                None => (Some([0, 0, 0, 140]), 4.0, [5.0, 2.0]),
            };
            let label = label(g, plate);
            let [w, h] = painter.text_size(&label, &text);
            let (w, h) = (w + pad[0] * 2.0, h + pad[1] * 2.0);
            let back = [x - w * 0.5, y - h * 0.5, w, h];
            if let Some(fill) = fill {
                painter.rect(back, corner, fade(fill));
            }
            let frames = g.and_then(|g| Some(&g.compiled.ui.as_ref()?.theme.as_ref()?.frames));
            let frame = style.and_then(|s| frames?.get(s.frame.as_ref()?));
            if let Some(frame) = frame {
                painter.frame(back, frame, opacity);
            }
            painter.text([x, y], [0.5, 0.5], &label, &text);
        });
    }
}
/// The first active camera, reconstructed from its live transform (for screen-space overlays:
/// nameplates here, and plugins that draw their own HUD over world positions).
pub fn active_view(state: &RuntimeState) -> Option<RenderView> {
    {
        let matrices = state.matrices();
        state
            .compiled
            .entities
            .iter()
            .enumerate()
            .find(|(i, e)| {
                state.compiled.enabled[*i] && e.camera.as_ref().is_some_and(|c| c.active)
            })
            .map(|(i, e)| {
                let m = matrices[i];
                RenderView {
                    id: e.id.clone(),
                    eye: m.transform_point3(Vec3::ZERO),
                    forward: m.transform_vector3(-Vec3::Z).normalize_or_zero(),
                    up: m.transform_vector3(Vec3::Y).normalize_or_zero(),
                    camera: e.camera.clone().unwrap(),
                    instances: vec![],
                }
            })
    }
}

impl RuntimeSystem for NameplateSystem {
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn checkpoint_supported(&self) -> bool {
        true
    }
    fn step(&mut self, _state: &mut RuntimeState, _input: &ActionMap) {}
    fn legacy_hud(&self) -> Option<&dyn crate::legacy_hud::LegacyHud> {
        Some(self)
    }
    fn hud(&self) -> Option<&dyn crate::plugin_hud::Hud> {
        Some(self)
    }
}

/// The label: the catalog text of `key` in the current locale, else `text` (else the key).
pub fn label<'a>(
    g: Option<&crate::gameplay::Gameplay>,
    plate: &'a Nameplate,
) -> std::borrow::Cow<'a, str> {
    use std::borrow::Cow;
    match (&plate.key, g) {
        (Some(key), Some(g)) => {
            let text = g.text(key);
            if &text == key && !plate.text.is_empty() {
                Cow::Borrowed(&plate.text)
            } else {
                Cow::Owned(text)
            }
        }
        (Some(key), None) if plate.text.is_empty() => Cow::Borrowed(key),
        _ => Cow::Borrowed(&plate.text),
    }
}

/// The theme text class and panel style of `plate`: its own, else `theme.nameplate`'s.
fn themed<'a>(
    g: Option<&'a crate::gameplay::Gameplay>,
    plate: &Nameplate,
) -> (Option<&'a TextClass>, Option<&'a PanelStyle>) {
    let theme = g.and_then(|g| g.compiled.ui.as_ref()?.theme.as_ref());
    let Some(theme) = theme else {
        return (None, None);
    };
    let defaults = theme.nameplate.as_ref();
    let class = (plate.class.as_ref()).or_else(|| defaults?.class.as_ref());
    let style = (plate.style.as_ref()).or_else(|| defaults?.style.as_ref());
    (
        class.and_then(|c| theme.text.get(c)),
        style.and_then(|s| theme.panel.get(s)),
    )
}

/// How one plate is drawn. Without a class or style: the original 14 px label on a dark
/// rounded box.
pub struct Look {
    size: f32,
    family: egui::FontFamily,
    color: egui::Color32,
    shadow: Option<egui::Color32>,
    fill: Option<egui::Color32>,
    corner: f32,
    pad: egui::Vec2,
    frame: Option<(
        egui::TextureId,
        [usize; 2],
        [u16; 4],
        axiom_core::ui_theme::FrameCenter,
    )>,
}

/// The look of `plate`: its class / style, else `theme.nameplate`'s, else the default.
pub fn look(
    ctx: &egui::Context,
    g: Option<&crate::gameplay::Gameplay>,
    state: &mut UiState,
    fonts_ready: bool,
    plate: &Nameplate,
) -> Look {
    let rgba = |[r, g, b, a]: [u8; 4]| egui::Color32::from_rgba_unmultiplied(r, g, b, a);
    let [r, gr, b] = plate.color.map(|c| (c * 255.0) as u8);
    let mut look = Look {
        size: 14.0,
        family: egui::FontFamily::Proportional,
        color: egui::Color32::from_rgb(r, gr, b),
        shadow: None,
        fill: Some(egui::Color32::from_black_alpha(140)),
        corner: 4.0,
        pad: egui::vec2(5.0, 2.0),
        frame: None,
    };
    let Some(g) = g else {
        return look;
    };
    let (class, style) = themed(Some(g), plate);
    if let Some(class) = class {
        look.size = class.size.unwrap_or(look.size);
        look.family = crate::bound_ui::font_family(g, fonts_ready, &class.font);
        if let Some(c) = class.color {
            look.color = rgba(c);
        }
        look.shadow = class.shadow.map(rgba);
    }
    if let Some(style) = style {
        look.fill = style.fill.map(rgba);
        look.corner = style.corner.unwrap_or(0.0);
        if let Some(p) = style.padding {
            look.pad = egui::vec2(p, p);
        }
        look.frame = style
            .frame
            .as_ref()
            .and_then(|f| crate::bound_ui::frame_texture(ctx, g, state, f))
            .map(|(f, tex, size)| (tex, size, f.slice, f.center));
    }
    look
}

/// The size of a plate (label plus padding) without painting it.
pub fn measure(painter: &egui::Painter, text: &str, look: &Look) -> egui::Vec2 {
    painter
        .layout_no_wrap(
            text.to_owned(),
            egui::FontId::new(look.size, look.family.clone()),
            egui::Color32::PLACEHOLDER,
        )
        .size()
        + look.pad * 2.0
}

/// One name tag centered at `at` with `opacity` 0..1 (the game overlay and the editor's UI
/// canvas preview). Returns its rectangle.
pub fn paint(
    painter: &egui::Painter,
    at: egui::Pos2,
    text: &str,
    look: &Look,
    opacity: f32,
) -> egui::Rect {
    let fade = |c: egui::Color32| {
        if opacity >= 1.0 {
            c
        } else {
            c.gamma_multiply(opacity)
        }
    };
    let galley = painter.layout_no_wrap(
        text.to_owned(),
        egui::FontId::new(look.size, look.family.clone()),
        egui::Color32::PLACEHOLDER,
    );
    let rect = egui::Rect::from_center_size(at, galley.size() + look.pad * 2.0);
    if let Some(fill) = look.fill {
        painter.rect_filled(rect, look.corner, fade(fill));
    }
    if let Some((tex, size, slice, center)) = look.frame {
        let mut mesh = crate::bound_ui::nine_slice(rect, tex, size, slice, center);
        if opacity < 1.0 {
            for v in &mut mesh.vertices {
                v.color = fade(v.color);
            }
        }
        painter.add(egui::Shape::mesh(mesh));
    }
    let at = rect.min + look.pad;
    if let Some(shadow) = look.shadow {
        painter.galley(at + egui::vec2(2.0, 2.0), galley.clone(), fade(shadow));
    }
    painter.galley(at, galley, fade(look.color));
    rect
}

pub fn register(r: &mut RuntimeRegistry) {
    r.authoring.component(
        "ui.nameplate",
        "ui",
        json!({"text":"0..48 chars (the fallback with key)","key":"catalog key of the label (follows the locale)","height":"meters above origin, default 1.6","color":"[r,g,b] 0..1 (a class colour wins)","class":"ui.document theme.text class (default theme.nameplate.class)","style":"ui.document theme.panel style: fill, corner, padding, frame (default theme.nameplate.style)"}),
        |v| serde_json::from_value::<Nameplate>(v.clone())?.validate(),
    );
    r.authoring.systems.insert(
        "ui.nameplates".into(),
        SystemDescriptor {
            id: "ui.nameplates".into(),
            capability: "ui".into(),
            phase: 97,
            reads: vec!["ui.nameplate".into(), "core.transform".into()],
            writes: vec![],
            after: vec![],
        },
    );
    r.factories.insert("ui.nameplates".into(), |state| {
        let mut plates = vec![];
        for (slot, e) in state.compiled.entities.iter().enumerate() {
            if let Some(v) = e.components.get("ui.nameplate") {
                ensure!(
                    state.transforms[slot].is_some(),
                    "{} has a nameplate but no core.transform",
                    e.id
                );
                let plate: Nameplate = serde_json::from_value(v.clone())?;
                plate
                    .validate()
                    .map_err(|err| err.context(format!("{} ui.nameplate", e.id)))?;
                plates.push((slot, plate));
            }
        }
        Ok(Box::new(NameplateSystem { plates }) as Box<dyn RuntimeSystem>)
    });
}

impl crate::legacy_hud::LegacyHud for NameplateSystem {
    fn draw_ui(
        &self,
        ctx: &egui::Context,
        state: &RuntimeState,
        ui: &mut UiState,
    ) -> Option<Vec<Action>> {
        let screen = ctx.screen_rect();
        let bounds = [screen.min.x, screen.min.y, screen.width(), screen.height()];
        let painter = ctx.layer_painter(egui::LayerId::new(
            egui::Order::Background,
            egui::Id::new("nameplates"),
        ));
        let g = state.gameplay.as_ref();
        let fonts_ready = g.is_none_or(|g| crate::bound_ui::ensure_fonts(ctx, g));
        self.each(state, bounds, |plate, [x, y], opacity| {
            let look = look(ctx, g, ui, fonts_ready, plate);
            paint(&painter, egui::pos2(x, y), &label(g, plate), &look, opacity);
        });
        // Painting only: the generic bar and bound ui.document still draw.
        None
    }
}
