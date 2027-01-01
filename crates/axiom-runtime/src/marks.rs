//! What systems draw anew each frame at places that move with the game: name tags, health
//! bars, a crosshair (plan M3). A [`crate::plugin_hud::Hud`] draws them in
//! [`paint`](crate::plugin_hud::Hud::paint) with a [`Painter`], which names no UI backend;
//! Axiom UI draws them below every HUD document. They take no input.
//!
//! Lengths are logical pixels from the window's top left corner, colours straight-alpha sRGB.
//! A mark that cannot be drawn (an empty or non-finite shape) is left out.

use crate::{bound_ui::PreparedImage, content_hud::Gpu, gameplay::Gameplay};
use anyhow::{Context, Result};
use axiom_core::ui_theme::{FrameCenter, UiFrame};
use axiom_ui::{
    wgpu, Color, ColorProfile, DisplayCmd, DisplayList, FontSystem, NineSlice, NineSliceCenter,
    PaintFill, Rect, ResourceHandle, Shape, StrokeStyle, TextAlign, TextMeasurer, UiViewport,
};
use std::sync::Arc;

const DEFAULT_FONT: &str = "sans-serif";

/// How text is drawn.
#[derive(Clone, Copy, Debug)]
pub struct TextStyle<'a> {
    pub size: f32,
    /// 400 is regular, 700 bold.
    pub weight: u16,
    pub color: [u8; 4],
    /// A font of the content's `ui.document` theme, by its ID; the default font without one or
    /// when the content has none of that ID.
    pub font: Option<&'a str>,
    /// Colour of a copy drawn two pixels right and down, below the text.
    pub shadow: Option<[u8; 4]>,
}

impl Default for TextStyle<'_> {
    fn default() -> Self {
        Self {
            size: 14.0,
            weight: 400,
            color: [255; 4],
            font: None,
            shadow: None,
        }
    }
}

/// Draws a system's marks for one frame, later ones over earlier ones.
pub struct Painter<'a> {
    pub(crate) marks: &'a mut Marks,
    pub(crate) fonts: &'a FontSystem,
    pub(crate) gameplay: Option<&'a Gameplay>,
    pub(crate) pointer: Option<[f32; 2]>,
}

impl Painter<'_> {
    /// Where the pointer is, while it is on one of the HUD's own areas
    /// ([`crate::plugin_hud::Hud::areas`]).
    pub fn pointer(&self) -> Option<[f32; 2]> {
        self.pointer
    }

    /// Logical size of the window.
    pub fn size(&self) -> [f32; 2] {
        [
            self.marks.list.viewport_width,
            self.marks.list.viewport_height,
        ]
    }

    /// A filled rectangle `[x, y, w, h]` with rounded corners.
    pub fn rect(&mut self, rect: [f32; 4], radius: f32, color: [u8; 4]) {
        self.geometry(shape(rect, radius), Some(color), None);
    }

    /// The outline of `[x, y, w, h]`, drawn `width` wide inside it.
    pub fn outline(&mut self, [x, y, w, h]: [f32; 4], width: f32, color: [u8; 4]) {
        let half = width * 0.5;
        let inner = [x + half, y + half, w - width, h - width];
        self.geometry(shape(inner, 0.0), None, Some((width, color)));
    }

    pub fn circle(&mut self, [x, y]: [f32; 2], radius: f32, color: [u8; 4]) {
        self.geometry(Shape::circle(x, y, radius), Some(color), None);
    }

    pub fn line(&mut self, [x1, y1]: [f32; 2], [x2, y2]: [f32; 2], width: f32, color: [u8; 4]) {
        let finite = [x1, y1, x2, y2, width].iter().all(|v| v.is_finite());
        if finite && width > 0.0 && color[3] > 0 {
            self.marks.list.push(DisplayCmd::DrawLine {
                x1,
                y1,
                x2,
                y2,
                stroke: stroke(width, color),
            });
        }
    }

    /// The size of a line of text.
    pub fn text_size(&self, text: &str, style: &TextStyle) -> [f32; 2] {
        let (w, h) = self.fonts.measure_text_weighted(
            text,
            self.family(style),
            style.size,
            style.weight,
            None,
        );
        [w, h]
    }

    /// A line of text placed so that the point `align` of it (`[0, 0]` its top left corner,
    /// `[0.5, 0.5]` its centre, `[1, 1]` its bottom right corner) is at `at`. Returns the
    /// rectangle it takes.
    pub fn text(
        &mut self,
        at: [f32; 2],
        align: [f32; 2],
        text: &str,
        style: &TextStyle,
    ) -> [f32; 4] {
        let [w, h] = self.text_size(text, style);
        let (x, y) = (at[0] - w * align[0], at[1] - h * align[1]);
        let finite = x.is_finite() && y.is_finite() && style.size.is_finite();
        if finite && style.size > 0.0 && !text.is_empty() {
            if let Some(shadow) = style.shadow {
                self.glyphs(x + 2.0, y + h * 0.5 + 2.0, text, style, shadow);
            }
            self.glyphs(x, y + h * 0.5, text, style, style.color);
        }
        [x, y, w, h]
    }

    /// The picture `id` of the content's `ui.document.images`, stretched over `[x, y, w, h]` and
    /// multiplied by `tint` (white leaves it as it is). Nothing when the content has no such
    /// image.
    pub fn image(&mut self, rect: [f32; 4], id: &str, tint: [u8; 4]) {
        self.picture(rect, id, tint, None);
    }

    /// A nine-slice frame of the content's `ui.document` theme, stretched over
    /// `[x, y, w, h]`. Nothing when the content has no such image.
    pub fn frame(&mut self, rect: [f32; 4], frame: &UiFrame, opacity: f32) {
        let tint = [255, 255, 255, (opacity.clamp(0.0, 1.0) * 255.0) as u8];
        let nine_slice = NineSlice {
            margins: frame.slice,
            center: match frame.center {
                FrameCenter::Stretch => NineSliceCenter::Stretch,
                FrameCenter::Tile => NineSliceCenter::Tile,
                FrameCenter::Hidden => NineSliceCenter::Hidden,
            },
        };
        self.picture(rect, &frame.image, tint, Some(nine_slice));
    }

    fn picture(&mut self, rect: [f32; 4], id: &str, tint: [u8; 4], nine_slice: Option<NineSlice>) {
        let Some(image) = self.gameplay.and_then(|g| g.images.get(id)) else {
            return;
        };
        if shape(rect, 0.0).validate().is_err() || tint[3] == 0 {
            return;
        }
        let texture = self.marks.image(image);
        let [w, h] = image.size;
        let [x, y, rw, rh] = rect;
        self.marks.list.push(DisplayCmd::DrawImage {
            texture,
            src_rect: Rect::new(0.0, 0.0, w as f32, h as f32),
            dst_rect: Rect::new(x, y, rw, rh),
            tint: rgba(tint),
            nine_slice,
        });
    }

    fn family<'s>(&self, style: &TextStyle<'s>) -> &'s str {
        let loaded = |id: &&str| self.gameplay.is_some_and(|g| g.fonts.contains_key(*id));
        style.font.filter(loaded).unwrap_or(DEFAULT_FONT)
    }

    /// Text whose line is centred on `y`.
    fn glyphs(&mut self, x: f32, y: f32, text: &str, style: &TextStyle, color: [u8; 4]) {
        if color[3] == 0 {
            return;
        }
        let cmd = DisplayCmd::DrawGlyphRun {
            font_family: self.family(style).to_owned(),
            text: text.to_owned(),
            x,
            y,
            size: style.size,
            weight: style.weight,
            color: rgba(color),
            align: TextAlign::Left,
            max_width: None,
            glyphs: Vec::new(),
        };
        self.marks.list.push(cmd);
    }

    fn geometry(&mut self, shape: Shape, fill: Option<[u8; 4]>, line: Option<(f32, [u8; 4])>) {
        let fill = fill.filter(|c| c[3] > 0);
        let line = line.filter(|(w, c)| w.is_finite() && *w > 0.0 && c[3] > 0);
        if shape.validate().is_err() || (fill.is_none() && line.is_none()) {
            return;
        }
        self.marks.list.push(DisplayCmd::DrawGeometry {
            shape,
            fill: fill.map(|c| PaintFill::Solid(rgba(c))),
            stroke: line.map(|(w, c)| stroke(w, c)),
            shadow: None,
            antialias: true,
        });
    }
}

fn shape([x, y, w, h]: [f32; 4], radius: f32) -> Shape {
    Shape::rounded_rect(x, y, w, h, radius)
}

fn rgba([r, g, b, a]: [u8; 4]) -> Color {
    Color::rgba(r, g, b, a)
}

fn stroke(width: f32, color: [u8; 4]) -> StrokeStyle {
    StrokeStyle {
        color: rgba(color),
        width,
    }
}

/// The marks of one frame, of all systems, and what drawing them needs.
pub(crate) struct Marks {
    pub(crate) list: DisplayList,
    /// The content's images drawn so far; a handle never names another image.
    pub(crate) images: Vec<(ResourceHandle, Arc<PreparedImage>)>,
    last_image: u32,
    gpu: Option<Gpu>,
}

impl Default for Marks {
    fn default() -> Self {
        Self {
            list: DisplayList::new(1.0, 1.0, ColorProfile::default()),
            images: Vec::new(),
            last_image: 0,
            gpu: None,
        }
    }
}

impl Marks {
    /// Marks whose images are numbered from `first` on.
    pub(crate) fn numbered(first: u32) -> Self {
        Self {
            last_image: first,
            ..Self::default()
        }
    }

    /// Starts a frame for a window of this logical size.
    pub(crate) fn begin(&mut self, gameplay: Option<&Gameplay>, [w, h]: [f32; 2]) {
        self.list.commands.clear();
        (self.list.viewport_width, self.list.viewport_height) = (w, h);
        self.images.retain(|(_, image)| {
            gameplay.is_some_and(|g| g.images.values().any(|i| Arc::ptr_eq(i, image)))
        });
    }

    fn image(&mut self, image: &Arc<PreparedImage>) -> ResourceHandle {
        if let Some((handle, _)) = self.images.iter().find(|(_, i)| Arc::ptr_eq(i, image)) {
            return *handle;
        }
        self.last_image += 1;
        let handle = ResourceHandle::new(self.last_image, 1);
        self.images.push((handle, image.clone()));
        handle
    }

    /// Where the lines begin (tests).
    #[cfg(test)]
    pub(crate) fn lines(&self) -> Vec<[f32; 2]> {
        let start = |command: &DisplayCmd| match command {
            DisplayCmd::DrawLine { x1, y1, .. } => Some([*x1, *y1]),
            _ => None,
        };
        self.list.commands.iter().filter_map(start).collect()
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.list.commands.is_empty()
    }

    /// Records the drawing of the marks on `view`. Returns the draw calls.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn encode(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        view: &wgpu::TextureView,
        format: wgpu::TextureFormat,
        viewport: UiViewport,
        fonts: &FontSystem,
    ) -> Result<u32> {
        let gpu = Gpu::get(&mut self.gpu, device, queue, format);
        gpu.upload(queue, &self.images, &self.list.commands);
        let stats = gpu
            .renderer
            .encode_to_view(
                device, queue, encoder, view, None, viewport, &self.list, fonts, None, None,
            )
            .map_err(|e| anyhow::anyhow!("{e}"))
            .context("draw the marks of systems")?;
        Ok(stats.draw_calls)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        plugin_hud::{HudView, PluginHuds},
        world::{ActionMap, WorldRuntime},
    };

    fn town() -> WorldRuntime {
        let registry = crate::installed_registry();
        let world = axiom_core::ContentPackage::load(
            concat!(env!("CARGO_MANIFEST_DIR"), "/../../content/axiom-town"),
            &registry.authoring,
        )
        .unwrap()
        .world;
        let mut runtime = WorldRuntime::new(world, 1, registry).unwrap();
        runtime.step(&ActionMap::default());
        crate::bound_ui::prepare_assets(runtime.state.gameplay.as_mut()).unwrap();
        runtime
    }

    fn painted(paint: impl FnOnce(&mut Painter)) -> Vec<DisplayCmd> {
        let (mut marks, fonts) = (Marks::default(), FontSystem::with_system_defaults());
        marks.begin(None, [800.0, 600.0]);
        paint(&mut Painter {
            pointer: None,
            marks: &mut marks,
            fonts: &fonts,
            gameplay: None,
        });
        // One bad command would take every HUD off the screen.
        marks.list.validate().unwrap();
        marks.list.commands
    }

    /// Whatever numbers a system computes, the frame can still be drawn.
    #[test]
    fn marks_that_cannot_be_drawn_are_left_out() {
        let white = [255; 4];
        let commands = painted(|p| {
            for bad in [f32::NAN, f32::INFINITY] {
                p.rect([bad, 0.0, 5.0, 5.0], 0.0, white);
                p.rect([0.0, 0.0, 5.0, 5.0], bad, white);
                p.outline([0.0, 0.0, bad, 5.0], 1.0, white);
                p.outline([0.0, 0.0, 5.0, 5.0], bad, white);
                p.circle([bad, 0.0], 2.0, white);
                p.line([0.0, bad], [1.0, 1.0], 1.0, white);
                p.line([0.0, 0.0], [1.0, 1.0], bad, white);
                p.text([bad, 0.0], [0.0; 2], "a", &TextStyle::default());
                let size = TextStyle {
                    size: bad,
                    ..Default::default()
                };
                p.text([0.0; 2], [0.0; 2], "a", &size);
            }
            p.rect([0.0, 0.0, 5.0, 5.0], 0.0, [255, 255, 255, 0]);
            p.outline([0.0, 0.0, 3.0, 3.0], 4.0, white);
            p.outline([0.0, 0.0, 9.0, 9.0], 0.0, white);
            p.line([0.0, 0.0], [1.0, 1.0], 0.0, white);
            p.text([0.0; 2], [0.0; 2], "", &TextStyle::default());
        });
        assert_eq!(commands, []);
        // What has no extent is no mistake: it covers nothing.
        painted(|p| {
            p.rect([0.0, 0.0, 0.0, 5.0], 0.0, white);
            p.circle([0.0, 0.0], 0.0, white);
        });
    }

    #[test]
    fn an_outline_lies_inside_and_text_is_placed_by_its_align_point() {
        let mut rects = Vec::new();
        let commands = painted(|p| {
            assert_eq!(p.size(), [800.0, 600.0]);
            p.outline([10.0, 20.0, 100.0, 50.0], 4.0, [1, 2, 3, 4]);
            let shadow = TextStyle {
                shadow: Some([0, 0, 0, 9]),
                font: Some("none of the content's"),
                ..Default::default()
            };
            for align in [[0.0, 0.0], [0.5, 0.5], [1.0, 1.0]] {
                rects.push(p.text([400.0, 300.0], align, "Axiom", &shadow));
            }
        });
        let DisplayCmd::DrawGeometry { shape, .. } = &commands[0] else {
            panic!("an outline")
        };
        assert_eq!(shape, &Shape::rect(12.0, 22.0, 96.0, 46.0));
        let [_, _, w, h] = rects[0];
        assert!(w > 20.0 && h > 14.0);
        assert_eq!(rects[0], [400.0, 300.0, w, h]);
        assert_eq!(rects[1], [400.0 - w / 2.0, 300.0 - h / 2.0, w, h]);
        assert_eq!(rects[2], [400.0 - w, 300.0 - h, w, h]);
        let run = |at: usize| match &commands[at] {
            DisplayCmd::DrawGlyphRun {
                x,
                y,
                color,
                font_family,
                ..
            } => (*x, *y, color.a, font_family.clone()),
            other => panic!("{other:?}"),
        };
        // The shadow first, both on the middle of the line.
        let font = DEFAULT_FONT.to_owned();
        assert_eq!(run(1), (402.0, 302.0 + h / 2.0, 9, font.clone()));
        assert_eq!(run(2), (400.0, 300.0 + h / 2.0, 255, font));
    }

    /// The town's name tags: the theme's font, frame and shadow, over the residents' heads, and
    /// they take no press. On a machine with a GPU they are drawn.
    #[test]
    fn name_tags_have_the_look_of_the_theme_and_take_no_press() {
        let mut runtime = town();
        let fonts = std::sync::Arc::new(FontSystem::with_system_defaults());
        let mut content = crate::content_hud::ContentHud::with_fonts(fonts.clone());
        let g = runtime.state().gameplay.as_ref();
        content
            .prepare(g, 1920, 1080, 1.5, Default::default())
            .unwrap();
        let mut huds = PluginHuds::with_fonts(fonts);
        let prepare = |huds: &mut PluginHuds, runtime: &WorldRuntime| {
            huds.prepare(runtime, HudView::default(), 1920, 1080, 1.5)
                .unwrap();
        };
        prepare(&mut huds, &runtime);
        let texts = |huds: &PluginHuds| -> Vec<(String, f32, String, u8)> {
            let runs = huds.marks.list.commands.iter().filter_map(|c| match c {
                DisplayCmd::DrawGlyphRun {
                    text,
                    y,
                    font_family,
                    color,
                    ..
                } => Some((text.clone(), *y, font_family.clone(), color.a)),
                _ => None,
            });
            runs.collect()
        };
        let runs = texts(&huds);
        assert!(!runs.is_empty(), "somebody is in view");
        assert!(runs.iter().all(|(_, _, font, _)| font == "pixel"));
        let frames: Vec<(Rect, [u16; 4])> = (huds.marks.list.commands.iter())
            .filter_map(|c| match c {
                DisplayCmd::DrawImage {
                    dst_rect,
                    nine_slice,
                    ..
                } => Some((*dst_rect, nine_slice.unwrap().margins)),
                _ => None,
            })
            .collect();
        assert_eq!(frames.len() * 2, runs.len(), "a frame, a shadow and a text");
        assert_eq!(huds.marks.images.len(), 1, "one image for all of them");
        assert!(frames.iter().all(|(_, slice)| slice.iter().any(|m| *m > 0)));

        // Each text starts at the padding of its frame; far tags are fainter than near ones.
        let mut frame = Rect::new(0.0, 0.0, 0.0, 0.0);
        let mut alphas = std::collections::BTreeSet::new();
        for c in &huds.marks.list.commands {
            match c {
                DisplayCmd::DrawImage { dst_rect, .. } => frame = *dst_rect,
                DisplayCmd::DrawGlyphRun { x, color, .. } if color.r > 0 => {
                    assert!((x - frame.x - 8.0).abs() < 0.01, "{x} in {frame:?}");
                    alphas.insert(color.a);
                }
                _ => {}
            }
        }
        assert!(alphas.len() > 1 && alphas.contains(&255), "{alphas:?}");

        // Where the head is, in logical pixels.
        let state = runtime.state();
        let (slot, entity) = (state.compiled.entities.iter().enumerate())
            .find(|(_, e)| {
                let text = e.components.get("ui.nameplate").map(|v| &v["text"]);
                text.is_some_and(|t| t.as_str() == Some("Nova  [Lv 42]"))
            })
            .unwrap();
        let height = entity.components["ui.nameplate"]["height"]
            .as_f64()
            .unwrap() as f32;
        let head = glam::Vec3::from_array(state.transforms[slot].as_ref().unwrap().position)
            + glam::Vec3::Y * height;
        let view = crate::nameplate::active_view(state).unwrap();
        let at = view.project(head, [0.0, 0.0, 1280.0, 720.0]);
        let on_it = |[x, y]: [f32; 2]| {
            frames.iter().any(|(r, _)| {
                (r.x + r.w / 2.0 - x).abs() < 0.01 && (r.y + r.h / 2.0 - y).abs() < 0.01
            })
        };
        let shown = texts(&huds).iter().any(|(t, ..)| t.starts_with("Nova"));
        assert_eq!(at.is_some_and(on_it), shown);
        if let Some([x, y]) = at.filter(|_| shown) {
            huds.mark_drawn();
            assert!(!huds.claims(x * 1.5, y * 1.5), "a tag is not a button");
        }

        let gpu = crate::content_hud::test_target([1920, 1080]);
        if let Some((device, queue, target)) = &gpu {
            assert!(huds.render_or_fail(device, queue, target, 1.5, 16.0) > 0);
            assert!(huds.take_failure().is_none());
        }

        // Another world's images do not stay.
        for image in (runtime.state.gameplay.as_mut().unwrap().images).values_mut() {
            *image = Arc::new((**image).clone());
        }
        let old = huds.marks.images[0].0;
        prepare(&mut huds, &runtime);
        assert_eq!(huds.marks.images.len(), 1);
        assert_ne!(huds.marks.images[0].0, old);
        if let Some((device, queue, target)) = &gpu {
            assert!(huds.render_or_fail(device, queue, target, 1.5, 16.0) > 0);
            assert!(huds.take_failure().is_none());
        }
        // A picture that is no frame, by its ID.
        let (mut marks, fonts) = (Marks::default(), FontSystem::with_system_defaults());
        let gameplay = runtime.state.gameplay.as_ref();
        marks.begin(gameplay, [800.0, 600.0]);
        let mut painter = Painter {
            pointer: None,
            marks: &mut marks,
            fonts: &fonts,
            gameplay,
        };
        painter.image([4.0, 5.0, 60.0, 70.0], "tracker", [9, 8, 7, 200]);
        painter.image([4.0, 5.0, 60.0, 70.0], "missing", [255; 4]);
        painter.image([4.0, f32::NAN, 60.0, 70.0], "tracker", [255; 4]);
        painter.image([4.0, 5.0, 60.0, 70.0], "tracker", [255, 255, 255, 0]);
        marks.list.validate().unwrap();
        let [w, h] = gameplay.unwrap().images["tracker"].size;
        assert_eq!(
            marks.list.commands,
            [DisplayCmd::DrawImage {
                texture: marks.images[0].0,
                src_rect: Rect::new(0.0, 0.0, w as f32, h as f32),
                dst_rect: Rect::new(4.0, 5.0, 60.0, 70.0),
                tint: rgba([9, 8, 7, 200]),
                nine_slice: None,
            }]
        );
        runtime.state.gameplay = None;
        prepare(&mut huds, &runtime);
        assert!(huds.marks.images.is_empty());
        assert!(texts(&huds)
            .iter()
            .all(|(_, _, font, _)| font == DEFAULT_FONT));
    }
}
