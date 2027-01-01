//! A canvas for Axiom UI panels: what the graph, the timelines and the curves are drawn on. The
//! panel's document names it `Board`; [`Canvas`] is what the panel and the widget share.
//!
//! The panel asks for the [`Gesture`]s after `Panel::begin`, and draws in `Panel::end` with
//! [`Canvas::paint`], which runs only when its key changed. All places are canvas points: logical
//! pixels from the canvas' top left corner. [`View`] maps them to a content that pans and zooms.
use super::rows::{color, family, wide};
use super::ui_canvas::Scene;
use crate::ui_shell;
use crate::ui_shell::{pos2, vec2, Align2, Color32, Pos2, Stroke, Vec2};
use axiom_ui::{
    indexmap::IndexMap, Affine2D, DisplayCmd, FillRule, MeshVertex, PaintFill, PointerButton, Rect,
    ResourceHandle, Shape, StrokeStyle, TextAlign, TextMeasurer, TypedValue, WidgetEventCtx,
    WidgetPaintCtx, WidgetPaintProvider,
};
use std::cell::RefCell;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::ops::RangeInclusive;
use std::sync::{Arc, Mutex, MutexGuard};

/// A press that stays this close to where it began is a click (egui's `max_click_dist`).
const CLICK_REACH: f32 = 6.0;
/// Seconds between the two clicks of a double click (egui's `max_double_click_delay`).
const DOUBLE_CLICK: f64 = 0.3;
/// A button held longer (seconds) makes no click: egui's limit.
const LONGEST_CLICK: f64 = 0.8;

/// What the pointer did on a canvas. A drag keeps coming while its button is held, also outside.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Gesture {
    Click {
        button: PointerButton,
        at: Pos2,
        double: bool,
    },
    /// The pointer left the reach of a click; a [`Gesture::Drag`] follows.
    DragStart {
        button: PointerButton,
        from: Pos2,
    },
    Drag {
        button: PointerButton,
        at: Pos2,
        by: Vec2,
    },
    DragEnd {
        button: PointerButton,
        at: Pos2,
    },
    /// The drag is over without a release: nothing of it may be written.
    Cancel,
    Wheel {
        at: Pos2,
        by: Vec2,
        ctrl: bool,
    },
}

struct Press {
    button: PointerButton,
    from: Pos2,
    /// Where the pointer was last, once this is a drag.
    dragged: Option<Pos2>,
    /// When it was first seen held.
    since: Option<f64>,
}

/// The part of a content a canvas shows: `canvas point = pan + content point * zoom`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct View {
    pub pan: Vec2,
    pub zoom: f32,
}

impl Default for View {
    fn default() -> Self {
        Self {
            pan: Vec2::ZERO,
            zoom: 1.0,
        }
    }
}

impl View {
    pub(crate) fn to_canvas(self, content: Pos2) -> Pos2 {
        (self.pan + content.to_vec2() * self.zoom).to_pos2()
    }
    pub(crate) fn to_content(self, canvas: Pos2) -> Pos2 {
        ((canvas.to_vec2() - self.pan) / self.zoom).to_pos2()
    }
    /// Zooms, and keeps what is under the canvas point `anchor` there.
    pub(crate) fn zoom_around(&mut self, anchor: Pos2, zoom: f32, limits: RangeInclusive<f32>) {
        let content = self.to_content(anchor);
        self.zoom = zoom.clamp(*limits.start(), *limits.end());
        self.pan = anchor.to_vec2() - content.to_vec2() * self.zoom;
    }
}

/// How much a wheel step zooms: with Ctrl as egui's `zoom_delta`, else a little slower.
pub(crate) fn wheel_zoom(by: Vec2, ctrl: bool) -> f32 {
    if ctrl {
        (by.y / 200.0).exp()
    } else {
        (by.y * 0.003).exp()
    }
}

/// What a picture depends on.
#[derive(Default)]
pub(crate) struct Key(DefaultHasher);

impl Key {
    pub(crate) fn add(&mut self, value: impl Hash) -> &mut Self {
        value.hash(&mut self.0);
        self
    }
    pub(crate) fn nums(&mut self, values: impl IntoIterator<Item = f32>) -> &mut Self {
        for value in values {
            value.to_bits().hash(&mut self.0);
        }
        self
    }
    pub(crate) fn view(&mut self, view: View) -> &mut Self {
        self.nums([view.pan.x, view.pan.y, view.zoom])
    }
    pub(crate) fn finish(&self) -> u64 {
        self.0.finish()
    }
}

#[derive(Default)]
pub(crate) struct Canvas {
    /// Takes no input: what is drawn can only be looked at.
    pub inert: bool,
    gestures: Vec<Gesture>,
    press: Option<Press>,
    last_click: Option<(f64, Pos2)>,
    /// Of a click not taken yet whose button was held when the gestures were last taken: which
    /// of them it is, and when the button was first seen held.
    since: Option<(usize, f64)>,
    /// Where the pointer was last seen.
    pub pointer: Pos2,
    key: Option<u64>,
    marks: Vec<Mark>,
    /// `marks` with its texts measured, until they change.
    laid: Vec<DisplayCmd>,
    fresh: bool,
    /// The marks before the last ones, for their memory ([`CanvasCell::sketch`]).
    spare: Vec<Mark>,
    /// Times it was drawn (tests: not per frame).
    #[cfg(test)]
    pub paints: usize,
    /// Named places of the last drawing.
    #[cfg(test)]
    pub places: Vec<(String, ui_shell::Rect)>,
}

#[derive(Clone, Debug, PartialEq)]
enum Mark {
    Draw(DisplayCmd),
    Label(Label),
    Clip(ui_shell::Rect, Vec<Mark>),
    /// Drawn elsewhere: its corner, how much larger it is shown, and the part that shows.
    Scene(Scene, Pos2, f32, ui_shell::Rect),
}

/// A text on a background of its own size.
#[derive(Clone, Debug, PartialEq)]
struct Label {
    at: Pos2,
    /// Which point of the background is at `at`.
    align: Align2,
    text: String,
    size: f32,
    mono: bool,
    /// Beside the text, above and below it.
    pad: Vec2,
    radius: f32,
    ink: Color32,
    back: Color32,
}

impl Canvas {
    /// What the pointer did since this was last asked (`now`: seconds). `held`: the panel holds
    /// a button; one it lost outside the canvas is not told to the widget.
    pub(crate) fn take(&mut self, now: f64, held: bool) -> Vec<Gesture> {
        if !held {
            self.cancel();
        }
        let mut gestures = std::mem::take(&mut self.gestures);
        if let Some(press) = &mut self.press {
            press.since.get_or_insert(now);
        }
        let long = self.since.take();
        if let Some((at, _)) = long.filter(|(_, since)| now - since > LONGEST_CLICK) {
            // As in egui: held that long it is no click.
            gestures.remove(at);
        }
        for gesture in &mut gestures {
            if let Gesture::Click { button, at, double } = gesture {
                let before = self.last_click.take();
                if *button != PointerButton::Left {
                    continue;
                }
                *double = before.is_some_and(|(then, place)| {
                    now - then < DOUBLE_CLICK && place.distance(*at) <= CLICK_REACH
                });
                if !*double {
                    self.last_click = Some((now, *at));
                }
            }
        }
        gestures
    }

    /// The held button goes on without effect.
    pub(crate) fn cancel(&mut self) {
        if self.press.take().is_some_and(|p| p.dragged.is_some()) {
            self.gestures.push(Gesture::Cancel);
        }
    }

    /// Adds the named places to `rects`; `canvas` is its place in the window.
    #[cfg(test)]
    pub(crate) fn mark(
        &self,
        canvas: Option<ui_shell::Rect>,
        rects: &mut std::collections::HashMap<String, ui_shell::Rect>,
    ) {
        if let Some(canvas) = canvas {
            let places = self.places.iter();
            rects.extend(places.map(|(k, r)| (k.clone(), r.translate(canvas.min.to_vec2()))));
        }
    }

    /// A button is held on it.
    pub(crate) fn held(&self) -> bool {
        self.press.is_some()
    }

    /// Draws it anew if `key` is not the one of the last drawing. `true`: it did.
    pub(crate) fn paint(&mut self, key: Key, draw: impl FnOnce(&mut Painter)) -> bool {
        let key = Some(key.finish());
        if key == self.key {
            return false;
        }
        self.key = key;
        self.fresh = true;
        self.marks.clear();
        #[cfg(test)]
        {
            self.paints += 1;
            self.places.clear();
        }
        draw(&mut Painter {
            marks: &mut self.marks,
            #[cfg(test)]
            places: &mut self.places,
        });
        true
    }

    /// The pointer without the state of the widget: where, and whether it is over the canvas.
    fn pointer(&mut self, kind: &str, button: PointerButton, at: Pos2, over: bool) -> Option<bool> {
        self.pointer = at;
        match kind {
            // One of the same button never came up here: its panel was hidden or covered.
            "pointerdown"
                if !self.inert && self.press.as_ref().is_none_or(|p| p.button == button) =>
            {
                self.cancel();
                self.press = Some(Press {
                    button,
                    from: at,
                    dragged: None,
                    since: None,
                });
                return Some(true);
            }
            "pointermove" => {
                if let Some(press) = &mut self.press {
                    let button = press.button;
                    if press.dragged.is_none() && press.from.distance(at) > CLICK_REACH {
                        press.dragged = Some(press.from);
                        let from = press.from;
                        self.gestures.push(Gesture::DragStart { button, from });
                    }
                    if let Some(last) = &mut press.dragged {
                        let by = at - std::mem::replace(last, at);
                        self.gestures.push(Gesture::Drag { button, at, by });
                    }
                }
            }
            "pointerup" if self.press.as_ref().is_some_and(|p| p.button == button) => {
                // The release can be the first news of a move.
                self.pointer("pointermove", button, at, over);
                let press = self.press.take()?;
                if press.dragged.is_some() {
                    self.gestures.push(Gesture::DragEnd { button, at });
                } else if over {
                    let double = false;
                    let at_index = self.gestures.len();
                    self.since = press.since.map(|since| (at_index, since)).or(self.since);
                    self.gestures.push(Gesture::Click { button, at, double });
                }
                return Some(false);
            }
            "pointercancel" => self.cancel(),
            _ => {}
        }
        None
    }
}

/// Draws on a [`Canvas`].
pub(crate) struct Painter<'a> {
    marks: &'a mut Vec<Mark>,
    #[cfg(test)]
    places: &'a mut Vec<(String, ui_shell::Rect)>,
}

fn line_style((width, ink): (f32, Color32)) -> StrokeStyle {
    StrokeStyle {
        color: color(ink),
        width,
    }
}

impl Painter<'_> {
    fn shape(&mut self, shape: Shape, fill: Color32, edge: Option<(f32, Color32)>) {
        let clear = |c: Color32| c == Color32::TRANSPARENT;
        // An empty shape is refused with the whole display list.
        if shape.validate().is_ok() {
            self.marks.push(Mark::Draw(DisplayCmd::DrawGeometry {
                shape,
                fill: (!clear(fill)).then(|| PaintFill::Solid(color(fill))),
                stroke: edge.map(line_style),
                shadow: None,
                antialias: true,
            }));
        }
    }

    /// `edge` (width, colour) is drawn inside the rectangle.
    pub(crate) fn rect(
        &mut self,
        rect: ui_shell::Rect,
        radius: f32,
        fill: Color32,
        edge: Option<(f32, Color32)>,
    ) {
        let r = rect.shrink(edge.map_or(0.0, |(width, _)| width * 0.5));
        let shape = Shape::rounded_rect(r.left(), r.top(), r.width(), r.height(), radius);
        self.shape(shape, fill, edge);
    }

    /// A picture of `size` texels.
    pub(crate) fn picture(
        &mut self,
        rect: ui_shell::Rect,
        texture: ResourceHandle,
        size: [f32; 2],
    ) {
        self.marks.push(Mark::Draw(DisplayCmd::DrawImage {
            texture,
            src_rect: Rect::new(0.0, 0.0, size[0], size[1]),
            dst_rect: Rect::new(rect.left(), rect.top(), rect.width(), rect.height()),
            tint: color(Color32::WHITE),
            nine_slice: None,
        }));
    }

    pub(crate) fn line(&mut self, a: Pos2, b: Pos2, width: f32, ink: Color32) {
        self.marks.push(Mark::Draw(DisplayCmd::DrawLine {
            x1: a.x,
            y1: a.y,
            x2: b.x,
            y2: b.y,
            stroke: line_style((width, ink)),
        }));
    }

    pub(crate) fn circle(
        &mut self,
        at: Pos2,
        radius: f32,
        fill: Color32,
        edge: Option<(f32, Color32)>,
    ) {
        self.shape(Shape::circle(at.x, at.y, radius), fill, edge);
    }

    /// A key on a timeline.
    pub(crate) fn diamond(&mut self, at: Pos2, radius: f32, fill: Color32, edge: Color32) {
        let corners = [(0.0, -radius), (radius, 0.0), (0.0, radius), (-radius, 0.0)];
        self.polygon(&corners.map(|c| at + c.into()), fill, Some((1.0, edge)));
    }

    /// `edge` (width, colour) is drawn half outside.
    pub(crate) fn polygon(&mut self, points: &[Pos2], fill: Color32, edge: Option<(f32, Color32)>) {
        let points = points.iter().map(|p| [p.x, p.y]).collect();
        self.shape(Shape::polygon(points), fill, edge);
    }

    /// Rectangles whose left and right side have a colour each.
    pub(crate) fn blends(&mut self, parts: impl Iterator<Item = (ui_shell::Rect, [Color32; 2])>) {
        let (mut vertices, mut indices) = (vec![], vec![]);
        for (r, [a, b]) in parts {
            let base = vertices.len() as u32;
            for (p, c) in [
                (r.left_top(), a),
                (r.right_top(), b),
                (r.right_bottom(), b),
                (r.left_bottom(), a),
            ] {
                vertices.push(MeshVertex {
                    pos: [p.x, p.y],
                    uv: [0.0; 2],
                    color: color(c),
                });
            }
            indices.extend([0, 1, 2, 0, 2, 3].map(|i| base + i));
        }
        if !vertices.is_empty() {
            self.marks.push(Mark::Draw(DisplayCmd::DrawMesh {
                vertices,
                indices,
                texture: None,
            }));
        }
    }

    pub(crate) fn text(&mut self, at: Pos2, align: Align2, text: &str, size: f32, ink: Color32) {
        self.run(at, align, text, size, ink, false);
    }

    /// A text in the fixed-width font.
    pub(crate) fn mono(&mut self, at: Pos2, align: Align2, text: &str, size: f32, ink: Color32) {
        self.run(at, align, text, size, ink, true);
    }

    fn run(&mut self, at: Pos2, align: Align2, text: &str, size: f32, ink: Color32, mono: bool) {
        // Axiom UI places a line by its middle.
        let half = size * (0.6 - 1.2 * align.0.y);
        self.marks.push(Mark::Draw(DisplayCmd::DrawGlyphRun {
            font_family: family(mono).into(),
            text: text.to_owned(),
            x: at.x,
            y: at.y + half,
            size,
            weight: 400,
            color: color(ink),
            align: match align.0.x {
                0.0 => TextAlign::Left,
                0.5 => TextAlign::Center,
                _ => TextAlign::Right,
            },
            max_width: None,
            glyphs: vec![],
        }));
    }

    /// A text with its middle at `at`, on a background that fits it.
    pub(crate) fn label(&mut self, at: Pos2, text: &str, size: f32, [ink, back]: [Color32; 2]) {
        self.marks.push(Mark::Label(Label {
            at,
            align: Align2::CENTER_CENTER,
            text: text.to_owned(),
            size,
            mono: false,
            pad: vec2(4.0, 0.0),
            radius: 3.0,
            ink,
            back,
        }));
    }

    /// What `draw` draws shows only inside `rect`.
    pub(crate) fn clip(&mut self, rect: ui_shell::Rect, draw: impl FnOnce(&mut Painter)) {
        let mut marks = vec![];
        draw(&mut Painter {
            marks: &mut marks,
            #[cfg(test)]
            places: self.places,
        });
        if rect.is_positive() {
            self.marks.push(Mark::Clip(rect, marks));
        }
    }

    /// Names a place, for the tests.
    #[cfg(test)]
    pub(crate) fn place(&mut self, name: String, rect: ui_shell::Rect) {
        self.places.push((name, rect));
    }
}

fn lay_out(m: &dyn TextMeasurer, marks: &[Mark], out: &mut Vec<DisplayCmd>) {
    for mark in marks {
        match mark {
            Mark::Draw(command) => out.push(command.clone()),
            Mark::Label(label) => {
                let (text, size) = (&label.text, label.size);
                let width = wide(m, text, size, label.mono);
                let room = vec2(width, size * 1.35) + label.pad * 2.0;
                let by = vec2(room.x * label.align.0.x, room.y * label.align.0.y);
                let place = ui_shell::Rect::from_min_size(label.at - by, room);
                let mut both = vec![];
                let mut painter = Painter {
                    marks: &mut both,
                    #[cfg(test)]
                    places: &mut vec![],
                };
                painter.rect(place, label.radius, label.back, None);
                let middle = Align2::CENTER_CENTER;
                painter.run(place.center(), middle, text, size, label.ink, label.mono);
                lay_out(m, &both, out);
            }
            Mark::Clip(rect, marks) => {
                let mut children = vec![];
                lay_out(m, marks, &mut children);
                out.push(clip(*rect, children));
            }
            Mark::Scene(scene, at, scale, shown) => {
                let place =
                    Affine2D::translate(at.x, at.y).compose(Affine2D::scale(*scale, *scale));
                let all = DisplayCmd::Group {
                    matrix: place,
                    children: scene.0.to_vec(),
                };
                out.push(clip(*shown, vec![all]));
            }
        }
    }
}

fn clip(r: ui_shell::Rect, children: Vec<DisplayCmd>) -> DisplayCmd {
    DisplayCmd::Clip {
        shape: Shape::rect(r.left(), r.top(), r.width(), r.height()),
        rule: FillRule::EvenOdd,
        children,
    }
}

/// A canvas as its panel holds it.
#[derive(Clone, Default)]
pub(crate) struct CanvasCell(Arc<Mutex<Canvas>>);

impl CanvasCell {
    pub(crate) fn get(&self) -> MutexGuard<'_, Canvas> {
        // Only this thread uses it; a panic while it was held left at worst half a drawing.
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }
    /// A drawing for this canvas at `area` of the window, made anew each frame.
    pub(crate) fn sketch(&self, ctx: &ui_shell::Context, area: ui_shell::Rect) -> Sketch {
        let mut marks = std::mem::take(&mut self.get().spare);
        marks.clear();
        Sketch {
            marks: RefCell::new(marks),
            area,
            ctx: ctx.clone(),
        }
    }

    /// Shows `sketch` from now on. `true`: it is another picture.
    pub(crate) fn show(&self, sketch: Sketch) -> bool {
        let mut canvas = self.get();
        canvas.spare = sketch.marks.into_inner();
        let changed = canvas.spare != canvas.marks;
        if changed {
            let canvas = &mut *canvas;
            std::mem::swap(&mut canvas.spare, &mut canvas.marks);
            canvas.fresh = true;
        }
        changed
    }

    /// How many things are shown.
    #[cfg(test)]
    pub(crate) fn count(&self) -> usize {
        self.get().marks.len()
    }

    /// The texts shown, for the tests.
    #[cfg(test)]
    pub(crate) fn texts(&self) -> Vec<String> {
        fn of(commands: &[DisplayCmd], out: &mut Vec<String>) {
            for command in commands {
                match command {
                    DisplayCmd::DrawGlyphRun { text, .. } => out.push(text.clone()),
                    DisplayCmd::Group { children, .. }
                    | DisplayCmd::Clip { children, .. }
                    | DisplayCmd::Layer { children, .. } => of(children, out),
                    _ => {}
                }
            }
        }
        let mut out = vec![];
        for mark in &self.get().marks {
            match mark {
                Mark::Draw(command) => of(std::slice::from_ref(command), &mut out),
                Mark::Label(label) => out.push(label.text.clone()),
                Mark::Scene(scene, ..) => of(&scene.0, &mut out),
                Mark::Clip(..) => {}
            }
        }
        out
    }

    /// For [`super::panel::Spec::widgets`], under the kind the document names.
    pub(crate) fn widget(&self) -> Arc<dyn WidgetPaintProvider> {
        Arc::new(CanvasWidget(self.clone()))
    }
}

/// Draws over a view that changes each frame: all places are window points, and what is made is
/// compared with the last picture instead of a key. It takes no input.
pub(crate) struct Sketch {
    marks: RefCell<Vec<Mark>>,
    area: ui_shell::Rect,
    ctx: ui_shell::Context,
}

impl Sketch {
    pub(crate) fn area(&self) -> ui_shell::Rect {
        self.area
    }

    pub(crate) fn ctx(&self) -> &ui_shell::Context {
        &self.ctx
    }

    fn on(&self, draw: impl FnOnce(&mut Painter)) {
        draw(&mut Painter {
            marks: &mut self.marks.borrow_mut(),
            #[cfg(test)]
            places: &mut vec![],
        });
    }

    fn to(&self, at: Pos2) -> Pos2 {
        at - self.area.min.to_vec2()
    }

    pub(crate) fn line(&self, [a, b]: [Pos2; 2], stroke: Stroke) {
        // Of a scene most lines can be beside the view.
        let near = self.area.expand(stroke.width + 1.0);
        let beside = ui_shell::Rect::from_two_pos(a, b)
            .intersect(near)
            .is_negative();
        if a.is_finite() && b.is_finite() && !beside {
            let (a, b) = (self.to(a), self.to(b));
            self.on(|p| p.line(a, b, stroke.width, stroke.color));
        }
    }

    pub(crate) fn arrow(&self, from: Pos2, by: Vec2, stroke: Stroke) {
        let tip = from + by;
        self.line([from, tip], stroke);
        for turn in [-0.1, 0.1] {
            let back = ui_shell::Rot2::from_angle(turn * std::f32::consts::TAU) * by * 0.25;
            self.line([tip, tip - back], stroke);
        }
    }

    /// `edge` is drawn inside the rectangle.
    pub(crate) fn rect(
        &self,
        rect: ui_shell::Rect,
        radius: f32,
        fill: Color32,
        edge: Option<Stroke>,
    ) {
        if rect.is_finite() && rect.is_positive() {
            let rect = rect.translate(-self.area.min.to_vec2());
            self.on(|p| p.rect(rect, radius, fill, edge.map(|e| (e.width, e.color))));
        }
    }

    pub(crate) fn circle(&self, at: Pos2, radius: f32, fill: Color32, edge: Option<Stroke>) {
        if at.is_finite() {
            let at = self.to(at);
            self.on(|p| p.circle(at, radius, fill, edge.map(|e| (e.width, e.color))));
        }
    }

    pub(crate) fn text(&self, at: Pos2, align: Align2, text: &str, size: f32, ink: Color32) {
        if at.is_finite() {
            let at = self.to(at);
            self.on(|p| p.text(at, align, text, size, ink));
        }
    }

    /// A text in the fixed-width font.
    pub(crate) fn mono(&self, at: Pos2, align: Align2, text: &str, size: f32, ink: Color32) {
        if at.is_finite() {
            let at = self.to(at);
            self.on(|p| p.mono(at, align, text, size, ink));
        }
    }

    /// `scene` with its corner at `at`, `scale` times as large; what is outside `shown` is not.
    pub(super) fn scene(&self, scene: &Scene, at: Pos2, scale: f32, shown: ui_shell::Rect) {
        let shown = shown.intersect(self.area);
        if shown.is_positive() && !scene.0.is_empty() {
            let shown = shown.translate(-self.area.min.to_vec2());
            let mark = Mark::Scene(scene.clone(), self.to(at), scale, shown);
            self.marks.borrow_mut().push(mark);
        }
    }

    /// A text on a dark ground of its own size, whose point `align` is at `at`.
    pub(crate) fn chip(
        &self,
        at: Pos2,
        align: Align2,
        text: String,
        size: f32,
        (pad, radius): (Vec2, f32),
        ink: Color32,
    ) {
        let label = Label {
            at: self.to(at),
            align,
            text,
            size,
            mono: false,
            pad,
            radius,
            ink,
            back: Color32::from_black_alpha(170),
        };
        self.marks.borrow_mut().push(Mark::Label(label));
    }

    /// Covers the corners of `rect` outside a rounded rectangle.
    pub(crate) fn round_corners(&self, rect: ui_shell::Rect, radius: f32, color: Color32) {
        const STEPS: usize = 6;
        for (corner, side, start) in [
            (rect.left_top(), vec2(1.0, 1.0), 2.0),
            (rect.right_top(), vec2(-1.0, 1.0), 3.0),
            (rect.right_bottom(), vec2(-1.0, -1.0), 0.0),
            (rect.left_bottom(), vec2(1.0, -1.0), 1.0),
        ] {
            let middle = corner + side * radius;
            let mut points = vec![self.to(corner)];
            points.extend((0..=STEPS).map(|k| {
                let turn = std::f32::consts::FRAC_PI_2 * (start + k as f32 / STEPS as f32);
                self.to(middle + radius * vec2(turn.cos(), turn.sin()))
            }));
            self.on(|p| p.polygon(&points, color, None));
        }
    }
}

struct CanvasWidget(CanvasCell);

impl WidgetPaintProvider for CanvasWidget {
    fn preferred_size(
        &self,
        _props: &IndexMap<String, TypedValue>,
        _state: &IndexMap<String, TypedValue>,
    ) -> Option<(f32, f32)> {
        Some((80.0, 40.0))
    }

    fn emit_display_cmds(
        &self,
        _rect: Rect,
        _props: &IndexMap<String, TypedValue>,
        _state: &IndexMap<String, TypedValue>,
        _out: &mut Vec<DisplayCmd>,
    ) {
    }

    fn emit_display_cmds_ctx(&self, ctx: &WidgetPaintCtx<'_>, out: &mut Vec<DisplayCmd>) {
        let mut canvas = self.0.get();
        let canvas = &mut *canvas;
        if std::mem::take(&mut canvas.fresh) {
            canvas.laid.clear();
            lay_out(ctx.text_measurer, &canvas.marks, &mut canvas.laid);
        }
        let r = ctx.rect;
        // One that is out of room draws nothing: an empty clip is refused with the whole list.
        if r.w > 0.0 && r.h > 0.0 {
            let all = ui_shell::Rect::from_min_size(Pos2::ZERO, vec2(r.w, r.h));
            out.push(DisplayCmd::Group {
                matrix: Affine2D::translate(r.x, r.y),
                children: vec![clip(all, canvas.laid.clone())],
            });
        }
    }

    fn on_pointer_event(
        &self,
        ctx: &mut WidgetEventCtx<'_>,
        kind: &str,
        button: PointerButton,
        x: f32,
        y: f32,
    ) -> bool {
        let at = pos2(x - ctx.rect.x, y - ctx.rect.y);
        let over = ctx.rect.contains(x, y);
        let capture = self.0.get().pointer(kind, button, at, over);
        if capture.is_some() {
            ctx.request_capture = capture;
        }
        true
    }

    fn on_wheel(&self, ctx: &mut WidgetEventCtx<'_>, dx: f32, dy: f32) -> bool {
        let mut canvas = self.0.get();
        // Not while something is dragged: its place is in this zoom's points.
        if !canvas.inert && !canvas.held() {
            let at = canvas.pointer;
            canvas.gestures.push(Gesture::Wheel {
                at,
                by: vec2(dx, dy),
                ctrl: ctx.modifiers.ctrl,
            });
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const LEFT: PointerButton = PointerButton::Left;

    fn send(canvas: &mut Canvas, kind: &str, x: f32) {
        canvas.pointer(kind, LEFT, pos2(x, 10.0), (0.0..100.0).contains(&x));
    }

    #[test]
    fn a_sketch_is_another_picture_only_when_something_in_it_changed() {
        let cell = CanvasCell::default();
        let area = ui_shell::Rect::from_min_size(pos2(100.0, 50.0), vec2(200.0, 100.0));
        let ctx = ui_shell::Context::default();
        let stroke = Stroke::new(1.0_f32, Color32::WHITE);
        let show = |x: f32, text: &str| {
            let sketch = cell.sketch(&ctx, area);
            sketch.line([pos2(x, 60.0), pos2(x, 90.0)], stroke);
            sketch.text(
                pos2(110.0, 60.0),
                Align2::LEFT_TOP,
                text,
                12.0,
                Color32::WHITE,
            );
            cell.show(sketch)
        };
        assert!(show(120.0, "a"));
        assert!(!show(120.0, "a"));
        // Another picture is laid out anew after the last one was drawn; the same one is not.
        cell.get().fresh = false;
        assert!(!show(120.0, "a") && !cell.get().fresh);
        assert!(show(121.0, "a") && cell.get().fresh);
        assert!(show(121.0, "b"));
        assert!(!show(121.0, "b"));
        assert_eq!(cell.texts(), ["b"]);
        // From the corner of the area.
        let first = cell.get().marks[0].clone();
        assert!(
            matches!(first, Mark::Draw(DisplayCmd::DrawLine { x1, y1, .. }) if [x1, y1] == [21.0, 10.0])
        );
        // One beside it, or that is nowhere, is left out: it would refuse the whole picture.
        let sketch = cell.sketch(&ctx, area);
        sketch.line([pos2(10.0, 60.0), pos2(90.0, 60.0)], stroke);
        sketch.line([pos2(f32::NAN, 60.0), pos2(120.0, 60.0)], stroke);
        sketch.circle(pos2(f32::INFINITY, 60.0), 2.0, Color32::WHITE, None);
        sketch.line([pos2(10.0, 60.0), pos2(900.0, 60.0)], stroke);
        assert!(cell.show(sketch));
        assert_eq!(cell.get().marks.len(), 1);
    }

    #[test]
    fn a_press_is_a_click_until_it_moves_away() {
        let mut c = Canvas::default();
        send(&mut c, "pointerdown", 10.0);
        send(&mut c, "pointermove", 15.0);
        send(&mut c, "pointerup", 14.0);
        let click = |x: f32, double| Gesture::Click {
            button: LEFT,
            at: pos2(x, 10.0),
            double,
        };
        assert_eq!(c.take(1.0, false), [click(14.0, false)]);
        // The second one soon after is a double click, the third starts anew.
        for (now, x, double) in [
            (1.2, 14.0, true),
            (1.3, 14.0, false),
            (1.4, 40.0, false),
            (2.0, 40.0, false),
        ] {
            send(&mut c, "pointerdown", x);
            send(&mut c, "pointerup", x);
            assert_eq!(c.take(now, false), [click(x, double)], "{now}");
        }
    }

    #[test]
    fn a_long_hold_that_ends_outside_does_not_take_the_next_click() {
        let mut c = Canvas::default();
        let left = PointerButton::Left;
        c.pointer("pointerdown", left, pos2(1.0, 1.0), true);
        assert_eq!(c.take(1.0, true), []);
        c.pointer("pointerup", left, pos2(-1.0, 1.0), false);
        c.pointer("pointerdown", left, pos2(1.0, 1.0), true);
        c.pointer("pointerup", left, pos2(1.0, 1.0), true);
        assert_eq!(c.take(3.0, false).len(), 1);
    }

    #[test]
    fn a_long_hold_is_neither_a_click_nor_half_of_a_double_one() {
        let mut c = Canvas::default();
        send(&mut c, "pointerdown", 10.0);
        assert_eq!(c.take(1.0, true), []);
        send(&mut c, "pointerup", 10.0);
        assert_eq!(c.take(3.0, false), []);
        send(&mut c, "pointerdown", 10.0);
        send(&mut c, "pointerup", 10.0);
        let click = Gesture::Click {
            button: LEFT,
            at: pos2(10.0, 10.0),
            double: false,
        };
        assert_eq!(c.take(3.1, false), [click]);
        // Also when the next click is over before anyone asked.
        for (held, clicks) in [(2.0, 1), (0.2, 2)] {
            let mut c = Canvas::default();
            send(&mut c, "pointerdown", 10.0);
            assert_eq!(c.take(1.0, true), []);
            for kind in ["pointerup", "pointerdown", "pointerup"] {
                send(&mut c, kind, 10.0);
            }
            let got = c.take(1.0 + held, false);
            assert_eq!(got.len(), clicks);
            let double = matches!(got.last(), Some(Gesture::Click { double: true, .. }));
            assert_eq!(double, clicks == 2);
        }
    }

    #[test]
    fn a_drag_goes_on_outside_and_ends_once() {
        let mut c = Canvas::default();
        send(&mut c, "pointerdown", 10.0);
        send(&mut c, "pointermove", 30.0);
        send(&mut c, "pointermove", 400.0);
        // The other button neither ends it nor starts another.
        c.pointer("pointerdown", PointerButton::Right, pos2(9.0, 9.0), true);
        c.pointer("pointerup", PointerButton::Right, pos2(400.0, 10.0), false);
        send(&mut c, "pointerup", 410.0);
        let drag = |x: f32, by: f32| Gesture::Drag {
            button: LEFT,
            at: pos2(x, 10.0),
            by: vec2(by, 0.0),
        };
        let (button, from, at) = (LEFT, pos2(10.0, 10.0), pos2(410.0, 10.0));
        let got = c.take(0.0, false);
        assert_eq!(got[0], Gesture::DragStart { button, from });
        assert_eq!(got[1..3], [drag(30.0, 20.0), drag(400.0, 370.0)]);
        assert_eq!(got.last(), Some(&Gesture::DragEnd { button, at }));
        assert!(!c.held());
        // Taken away: no end, so nothing is written.
        send(&mut c, "pointerdown", 10.0);
        send(&mut c, "pointermove", 30.0);
        send(&mut c, "pointercancel", 30.0);
        send(&mut c, "pointerup", 30.0);
        assert_eq!(c.take(0.0, false).last(), Some(&Gesture::Cancel));
        // Its end was never heard of: the next press of the button is a new one.
        send(&mut c, "pointerdown", 10.0);
        send(&mut c, "pointermove", 30.0);
        send(&mut c, "pointerdown", 50.0);
        send(&mut c, "pointermove", 52.0);
        send(&mut c, "pointerup", 52.0);
        let got = c.take(9.0, false);
        assert_eq!(got[2], Gesture::Cancel);
        assert!(matches!(got[3..], [Gesture::Click { .. }]));
        c.inert = true;
        send(&mut c, "pointerdown", 10.0);
        send(&mut c, "pointerup", 10.0);
        assert_eq!(c.take(0.0, false), []);
    }

    #[test]
    fn a_view_zooms_around_the_pointer_and_back() {
        let mut view = View::default();
        let at = pos2(120.0, 80.0);
        let content = view.to_content(at);
        view.zoom_around(at, 2.0, 0.25..=2.0);
        assert_eq!(view.to_canvas(content), at);
        assert_eq!(view.to_content(pos2(130.0, 80.0)), content + vec2(5.0, 0.0));
        view.zoom_around(at, 9.0, 0.25..=2.0);
        assert_eq!(view.zoom, 2.0);
    }

    #[test]
    fn a_scene_is_drawn_scaled_at_its_place_and_cut_to_what_shows() {
        let line = DisplayCmd::DrawLine {
            x1: 10.0,
            y1: 20.0,
            x2: 30.0,
            y2: 20.0,
            stroke: line_style((1.0, Color32::WHITE)),
        };
        let scene = Scene(std::sync::Arc::new(vec![line]));
        let cell = CanvasCell::default();
        let area = ui_shell::Rect::from_min_size(pos2(100.0, 50.0), vec2(200.0, 100.0));
        let sketch = cell.sketch(&ui_shell::Context::default(), area);
        let shown = ui_shell::Rect::from_min_max(pos2(90.0, 60.0), pos2(180.0, 400.0));
        sketch.scene(&scene, pos2(110.0, 40.0), 2.0, shown);
        assert!(cell.show(sketch));
        let canvas = cell.get();
        let fonts = super::super::panel::Panels::default().fonts();
        let mut out = vec![];
        lay_out(&*fonts, &canvas.marks, &mut out);
        let [DisplayCmd::Clip {
            shape, children, ..
        }] = out.as_slice()
        else {
            panic!("{out:?}");
        };
        assert_eq!(*shape, Shape::rect(0.0, 10.0, 80.0, 90.0));
        let [DisplayCmd::Group { matrix, children }] = children.as_slice() else {
            panic!("{children:?}");
        };
        assert_eq!(matrix.transform_point([10.0, 20.0]), [30.0, 30.0]);
        assert_eq!(children.len(), 1);
    }

    #[test]
    fn it_is_drawn_only_when_its_key_changes() {
        let mut c = Canvas::default();
        let key = |n: f32| {
            let mut key = Key::default();
            key.nums([n]);
            key
        };
        for (n, drawn) in [(1.0, true), (1.0, false), (2.0, true)] {
            let draw = |p: &mut Painter| p.line(Pos2::ZERO, pos2(9.0, 9.0), 1.0, Color32::WHITE);
            assert_eq!(c.paint(key(n), draw), drawn, "{n}");
            assert_eq!(c.marks.len(), 1);
        }
    }

    #[test]
    fn a_label_hangs_on_its_point() {
        let middle = |align| {
            let label = Label {
                at: pos2(100.0, 50.0),
                align,
                text: "label".into(),
                size: 10.0,
                mono: false,
                pad: vec2(4.0, 1.0),
                radius: 3.0,
                ink: Color32::WHITE,
                back: Color32::BLACK,
            };
            let measurer = axiom_ui::HeuristicTextMeasurer;
            let width = wide(&measurer, &label.text, label.size, false) + 8.0;
            let mut out = vec![];
            lay_out(&measurer, &[Mark::Label(label)], &mut out);
            let at = out.iter().find_map(|c| match c {
                DisplayCmd::DrawGlyphRun { x, y, .. } => Some(pos2(*x, *y)),
                _ => None,
            });
            let by = at.expect("its text") - pos2(100.0, 50.0);
            [by.x / width, by.y / 15.5].map(|v| (v * 100.0).round())
        };
        assert_eq!(middle(Align2::CENTER_CENTER), [0.0, 0.0]);
        assert_eq!(middle(Align2::LEFT_TOP), [50.0, 50.0]);
        assert_eq!(middle(Align2::RIGHT_TOP), [-50.0, 50.0]);
        assert_eq!(middle(Align2::LEFT_BOTTOM), [50.0, -50.0]);
    }
}
