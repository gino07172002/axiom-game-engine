//! A virtual list for Axiom UI panels (plan M4b): the host writes only the rows on screen, so a
//! list costs the same with ten rows or ten thousand (GAPS.md G-9 to G-12). `Rows` in a document
//! is this widget; [`Rows`] is what the panel and the widget share.
use super::icons::{texels, Icon};
use crate::ui_shell::Color32;
use axiom_ui::{
    indexmap::IndexMap, Color, DisplayCmd, FillRule, PaintFill, PointerButton, Rect,
    ResourceHandle, Shape, StrokeStyle, TextAlign, TextMeasurer, TypedValue, WidgetEventCtx,
    WidgetPaintCtx, WidgetPaintProvider,
};
use std::ops::Range;
use std::sync::{Arc, Mutex, MutexGuard};

pub(crate) mod grid;

/// Width of the scroll bar's track.
const BAR: f32 = 10.0;
pub(super) const GAP: f32 = 8.0;

/// One thing in a row, laid out from the left.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Cell {
    Icon {
        icon: Icon,
        size: f32,
        tint: Color32,
    },
    Text(Text),
    /// A text on a rounded background.
    Chip(String, Color32),
    /// A patch of a colour.
    Swatch(Color32),
    /// A box that is on or off, or both ways across what it is about.
    Check(Option<bool>),
    /// The room left: what comes after it stands at the right end.
    Space,
    /// An icon of [`TOOL`] to click; without a tint it shows while the pointer is on the row.
    Tool(Icon, Option<Color32>),
    /// A text to click; one to a row ([`Click::on_button`]).
    Button(String, Color32),
    /// A text on a background of a given width.
    Field {
        text: String,
        ink: Color32,
        back: Color32,
        width: f32,
    },
}

/// Edge of the icon of a [`Cell::Tool`].
pub(crate) const TOOL: f32 = 15.0;

/// How far the pointer moves with a row or a tile held before it drags it.
const DRAG: f32 = 6.0;

/// How far it moves before a press is a [`Slide`]: as a number field of Axiom UI.
const SLIDE: f32 = 3.0;

/// Where on a row something dragged would land.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Drop {
    Before,
    Into,
    After,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Text {
    pub text: String,
    pub color: Color32,
    pub size: f32,
    pub mono: bool,
    /// Keeps to this width; 0 is the text's own.
    pub width: f32,
    /// Is cut short where the cells after it would not fit.
    pub cut: bool,
}

/// A press and a release on the same row.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Click {
    pub id: u64,
    pub button: PointerButton,
    /// Where it went down and up, from the left end of the row.
    x: [f32; 2],
    /// Where the row ended then.
    width: [f32; 2],
    /// Down and up on the [`Cell::Button`], or neither.
    on_button: Option<bool>,
    /// The parts of the row are still the ones it went down on ([`Rows::shape`]).
    same: bool,
}

impl Click {
    /// What `part` says is at a distance from the left and from the right end; `None` if it went
    /// down on another part than up.
    pub(crate) fn part<T: PartialEq>(&self, part: impl Fn(f32, f32) -> T) -> Option<T> {
        let [down, up] = [0, 1].map(|at| part(self.x[at], self.width[at] - self.x[at]));
        (down == up && self.same).then_some(up)
    }

    pub(crate) fn on_button(&self) -> Option<bool> {
        self.on_button
    }
}

/// A row that was taken along.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Drag {
    pub id: u64,
    /// Where in the panel it was let go, if it was.
    pub to: Option<[f32; 2]>,
}

/// The left button held on a row and moved to the side, as on a number.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Slide {
    pub id: u64,
    /// Where it went down, from the left end of the row.
    pub from: f32,
    /// How far it is to the right of that now.
    pub by: f32,
    /// It was let go.
    pub done: bool,
}

/// The rows of a list and where it is scrolled to.
#[derive(Default)]
pub(crate) struct Rows {
    pub height: f32,
    /// Physical pixels to a logical one: icons are picked for it.
    pub scale: f32,
    /// Stays at the end while rows arrive, until the user scrolls up.
    pub follow: bool,
    count: usize,
    scroll: f32,
    /// The user left the end.
    away: bool,
    view: f32,
    /// The rows written, from the row `first` on.
    lines: Vec<Row>,
    /// The rows written before, until the next ones are.
    spare: Vec<Row>,
    first: usize,
    key: (Range<usize>, u64),
    /// Where on the thumb the pointer holds it.
    drag: Option<f32>,
    hovered: Option<usize>,
    /// The IDs of the rows the held buttons (left, right, middle) went down on.
    pressed: [Option<u64>; 3],
    clicks: Vec<Click>,
    /// Where each held button went down, from the left end of its row, how wide that was, and
    /// whether it was on its [`Cell::Button`]: the list can change before the release.
    pressed_at: [(f32, f32, bool, u64); 3],
    /// Rows can be dragged, also out of the list.
    pub draggable: bool,
    /// A row reports [`Slide`]s; not together with `draggable`.
    pub slidable: bool,
    /// The one going on, and whether the pointer left the reach of a click.
    slide: Option<(Slide, bool)>,
    /// The last of each one since they were asked for.
    slides: Vec<Slide>,
    /// What the parts of a row are, where that can change: a press counts only on the same ones.
    pub shape: u64,
    /// So does what each row has in it: a change of the others leaves a press as it is.
    pub by_row: bool,
    /// A click can open a text field over a row: what is typed after it is not for shortcuts.
    pub fields: bool,
    /// The row the left button holds and where it went down, until it is dragged.
    grab: Option<(u64, [f32; 2])>,
    drags: Vec<Drag>,
    /// Where what is dragged over the list would land.
    mark: Option<(u64, Drop)>,
    /// Where the list was scrolled to when it was last painted: what a click is aimed at.
    painted: f32,
    /// Times rows were written (tests: not per frame).
    #[cfg(test)]
    pub fills: usize,
}

#[derive(Default)]
pub(crate) struct Row {
    id: u64,
    cells: Vec<Cell>,
    selected: bool,
    /// The one of the selected rows that commands are about first.
    current: bool,
    /// Its own background.
    back: Option<Color32>,
    /// A mark at its left edge.
    edge: Option<Color32>,
    /// Something else is seen in its place: nothing shows that the pointer is on it.
    still: bool,
    tip: String,
    /// Of `laid`, what shows only under the pointer.
    over: Vec<DisplayCmd>,
    /// The cells laid out at the top of the window, for a left edge and a width. Measuring text
    /// is most of what a row costs, and a scrolled row keeps its texts.
    laid: Vec<DisplayCmd>,
    laid_for: [f32; 2],
    /// Where its button begins and ends.
    button: Option<[f32; 2]>,
}

impl Row {
    pub(crate) fn add(&mut self, cell: Cell) -> &mut Self {
        self.cells.push(cell);
        self
    }
    /// What a click reports; without one the row's number. Rows that can move need it: a click
    /// is a press and a release on the same row.
    pub(crate) fn id(&mut self, id: u64) -> &mut Self {
        self.id = id;
        self
    }
    /// Shown while the pointer rests on the row.
    pub(crate) fn tip(&mut self, tip: &str) -> &mut Self {
        self.tip.push_str(tip);
        self
    }
    pub(crate) fn select(&mut self, on: bool) -> &mut Self {
        self.selected = on;
        self
    }
    pub(crate) fn current(&mut self, on: bool) -> &mut Self {
        self.current = on;
        self
    }
    pub(crate) fn back(&mut self, fill: Color32) -> &mut Self {
        self.back = Some(fill);
        self
    }
    pub(crate) fn edge(&mut self, ink: Color32) -> &mut Self {
        self.edge = Some(ink);
        self
    }
    pub(crate) fn still(&mut self) -> &mut Self {
        self.still = true;
        self
    }
}

/// The state Axiom UI takes the tooltip of a part of a widget from.
pub(super) const TIP: &str = "__hover_tooltip";

impl Rows {
    pub(crate) fn new(scale: f32) -> Self {
        Self {
            scale,
            ..Default::default()
        }
    }

    fn end(&self) -> f32 {
        (self.count as f32 * self.height - self.view).max(0.0)
    }

    /// The rows that are at least partly on screen.
    fn visible(&self) -> Range<usize> {
        if self.height <= 0.0 || self.view <= 0.0 {
            return 0..0;
        }
        let first = (self.scroll / self.height) as usize;
        let last = ((self.scroll + self.view) / self.height).ceil() as usize;
        first.min(self.count)..last.min(self.count)
    }

    /// Brings the list to `count` rows in `view` logical pixels and has the rows on screen
    /// written where they or the content (`key`) changed. `true`: it has to be drawn anew.
    pub(crate) fn fill(
        &mut self,
        view: f32,
        count: usize,
        key: u64,
        mut write: impl FnMut(usize, &mut Row),
    ) -> bool {
        let old = (self.view, self.count, self.scroll);
        (self.view, self.count) = (view, count);
        if self.follow && !self.away {
            self.scroll = self.end();
        }
        self.scroll = self.scroll.clamp(0.0, self.end());
        let key = (self.visible(), key);
        let moved = old != (self.view, self.count, self.scroll);
        if key == self.key {
            return moved;
        }
        let first = std::mem::replace(&mut self.first, key.0.start);
        let same = key.1 == self.key.1;
        self.key = key;
        std::mem::swap(&mut self.lines, &mut self.spare);
        // Rows are written over: their lists keep what they allocated.
        self.lines.resize_with(self.key.0.len(), Default::default);
        for (at, row) in self.key.0.clone().zip(&mut self.lines) {
            // Only scrolled: a row that was on screen moves over as it is.
            let old = at.checked_sub(first).filter(|_| same);
            if let Some(old) = old.and_then(|old| self.spare.get_mut(old)) {
                std::mem::swap(row, old);
                continue;
            }
            row.cells.clear();
            row.tip.clear();
            (row.selected, row.current, row.still) = (false, false, false);
            (row.back, row.edge) = (None, None);
            row.laid_for = [0.0; 2];
            row.id = at as u64;
            write(at, row);
        }
        #[cfg(test)]
        {
            self.fills += 1;
        }
        true
    }

    /// Whether there are some that nobody asked for.
    pub(crate) fn clicked(&self) -> bool {
        !self.clicks.is_empty()
    }

    /// The clicks since this was last asked.
    pub(crate) fn clicks(&mut self) -> std::vec::Drain<'_, Click> {
        self.clicks.drain(..)
    }

    /// The rows that were taken along since this was last asked.
    pub(crate) fn drags(&mut self) -> std::vec::Drain<'_, Drag> {
        self.drags.drain(..)
    }

    /// How far the presses since this was last asked slid. One that is over without a release
    /// ([`Rows::release`]) says no more.
    pub(crate) fn slides(&mut self) -> std::vec::Drain<'_, Slide> {
        self.slides.drain(..)
    }

    /// The left button is held and slid.
    pub(crate) fn sliding(&self) -> bool {
        self.slide.is_some_and(|(_, moved)| moved)
    }

    /// The row at `y` below the top of the list as it was last painted, and how far down in the
    /// row that is (0 to 1).
    pub(crate) fn under(&self, y: f32) -> Option<(u64, f32)> {
        let at = (y + self.painted) / self.height.max(1.0);
        let row = self
            .line(at as usize)
            .filter(|_| y >= 0.0 && y < self.view)?;
        Some((row.id, at.fract()))
    }

    /// Shows where what is dragged would land. `true`: that changed.
    pub(crate) fn mark(&mut self, mark: Option<(u64, Drop)>) -> bool {
        std::mem::replace(&mut self.mark, mark) != mark
    }

    /// Lets go of whatever the pointer holds.
    pub(crate) fn release(&mut self) {
        self.grab = None;
        self.drag = None;
        self.pressed = [None; 3];
        self.drags.retain(|drag| drag.to.is_some());
        self.slide = None;
        self.slides.retain(|slide| slide.done);
    }

    /// As the wheel does. `true`: it has to be drawn anew.
    pub(crate) fn wheel(&mut self, dy: f32) -> bool {
        self.scroll_to(self.scroll - dy)
    }

    /// Scrolls so that `row` is on screen.
    pub(crate) fn reveal(&mut self, row: usize) {
        let top = row as f32 * self.height;
        // One higher than the list shows its top.
        let least = (top + self.height - self.view).min(top);
        self.scroll_to(self.scroll.clamp(least, top));
    }

    /// Scrolls so that `row` is the first on screen, as far as there are rows below it.
    pub(crate) fn begin_at(&mut self, row: usize) {
        self.scroll_to(row as f32 * self.height);
    }

    /// How far below the top of the list `row` begins, also off screen.
    pub(crate) fn top(&self, row: usize) -> f32 {
        row as f32 * self.height - self.scroll
    }

    fn scroll_to(&mut self, to: f32) -> bool {
        let to = to.clamp(0.0, self.end());
        self.away = to < self.end() - 1.0;
        std::mem::replace(&mut self.scroll, to) != to
    }

    /// The place of `row` in a list at `rect`, if it is on screen.
    pub(crate) fn place(&self, rect: Rect, row: usize) -> Option<Rect> {
        let y = rect.y + row as f32 * self.height - self.scroll;
        self.key
            .0
            .contains(&row)
            .then(|| Rect::new(rect.x, y, self.width(rect), self.height))
    }

    fn width(&self, rect: Rect) -> f32 {
        rect.w - if self.end() > 0.0 { BAR } else { 0.0 }
    }

    /// The thumb of the scroll bar, while there is one.
    fn thumb(&self, rect: Rect) -> Option<Rect> {
        let end = self.end();
        (end > 0.0).then(|| {
            let h = (rect.h * self.view / (end + self.view)).clamp(24.0_f32.min(rect.h), rect.h);
            let y = rect.y + (rect.h - h) * self.scroll / end;
            Rect::new(rect.right() - BAR + 2.0, y, BAR - 4.0, h)
        })
    }

    /// The scroll bar.
    fn bar(&self, rect: Rect) -> Option<DisplayCmd> {
        let fill = if self.drag.is_some() {
            super::theme::MUTED
        } else {
            super::theme::BORDER
        };
        self.thumb(rect).map(|thumb| block(thumb, 3.0, fill))
    }

    fn at(&self, rect: Rect, x: f32, y: f32) -> Option<usize> {
        let inside = rect.contains(x, y) && x < rect.x + self.width(rect);
        let row = ((y - rect.y + self.painted) / self.height.max(1.0)) as usize;
        (inside && row < self.count).then_some(row)
    }

    /// What the parts of the row `over` are.
    fn parts(&self, over: Option<usize>) -> u64 {
        let mut key = super::canvas::Key::default();
        key.add(self.shape);
        let row = over.and_then(|row| self.line(row));
        for cell in row
            .filter(|_| self.by_row)
            .iter()
            .flat_map(|row| &row.cells)
        {
            key.add(std::mem::discriminant(cell));
            match cell {
                Cell::Tool(icon, _) => key.add(*icon as usize),
                Cell::Field { width, .. } => key.nums([*width]),
                Cell::Text(text) => key.nums([text.width]),
                _ => &mut key,
            };
        }
        key.finish()
    }

    /// Whether `x` is on the button of the row `over`.
    fn on_button(&self, over: Option<usize>, x: f32) -> bool {
        let button = over.and_then(|row| self.line(row)?.button);
        button.is_some_and(|[from, to]| (from..to).contains(&x))
    }

    /// The place of the button of `row` in a list at `rect`, if it is on screen.
    #[cfg(test)]
    pub(crate) fn button(&self, rect: Rect, row: usize) -> Option<Rect> {
        let place = self.place(rect, row)?;
        let [from, to] = self.line(row)?.button?;
        Some(Rect::new(from, place.y, to - from, place.h))
    }

    fn line(&self, row: usize) -> Option<&Row> {
        self.lines.get(row.checked_sub(self.first)?)
    }
}

/// The widget that draws [`Rows`].
pub(crate) struct RowsWidget(pub Arc<Mutex<Rows>>);

impl RowsWidget {
    fn rows(&self) -> MutexGuard<'_, Rows> {
        // Only this thread uses it; a panic while it was held left at worst half a list.
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }
}

pub(super) fn color(c: Color32) -> Color {
    let [r, g, b, a] = c.to_srgba_unmultiplied();
    Color::rgba(r, g, b, a)
}

pub(super) fn picture(
    icon: Icon,
    size: f32,
    tint: Color32,
    at: [f32; 2],
    scale: f32,
) -> DisplayCmd {
    let [x, y, w, h] = texels(icon, size * scale);
    DisplayCmd::DrawImage {
        texture: ResourceHandle::new(super::panel::ICONS, 1),
        src_rect: Rect::new(x, y, w, h),
        dst_rect: Rect::new(at[0], at[1], size, size),
        tint: color(tint),
        nine_slice: None,
    }
}

/// The edge of a rounded rectangle.
fn outline(rect: Rect, radius: f32, width: f32) -> DisplayCmd {
    edge(rect, radius, width, super::theme::ACCENT)
}

pub(super) fn edge(rect: Rect, radius: f32, width: f32, ink: Color32) -> DisplayCmd {
    let inset = width * 0.5;
    let (w, h) = (rect.w - width, rect.h - width);
    DisplayCmd::DrawGeometry {
        shape: Shape::rounded_rect(rect.x + inset, rect.y + inset, w, h, radius),
        fill: None,
        stroke: Some(StrokeStyle {
            color: color(ink),
            width,
        }),
        shadow: None,
        antialias: true,
    }
}

pub(super) fn block(rect: Rect, radius: f32, fill: Color32) -> DisplayCmd {
    DisplayCmd::DrawGeometry {
        shape: Shape::Rect {
            x: rect.x,
            y: rect.y,
            w: rect.w,
            h: rect.h,
            radius,
        },
        fill: Some(PaintFill::Solid(color(fill))),
        stroke: None,
        shadow: None,
        antialias: radius > 0.0,
    }
}

pub(super) fn family(mono: bool) -> &'static str {
    if mono {
        "monospace"
    } else {
        "sans"
    }
}

pub(super) fn wide(m: &dyn TextMeasurer, text: &str, size: f32, mono: bool) -> f32 {
    m.cursor_x_for_byte(text, text.len(), family(mono), size, 400)
}

/// The longest start of `text` that fits `width` with an ellipsis (all of it if it fits).
pub(super) fn cut(
    m: &dyn TextMeasurer,
    text: &str,
    size: f32,
    mono: bool,
    width: f32,
) -> (String, f32) {
    // A line that long is cut anyway, and measuring takes time by its length.
    let start = text
        .char_indices()
        .nth(1000)
        .map_or(text, |(at, _)| &text[..at]);
    let line = start.lines().next().unwrap_or("");
    let all = wide(m, line, size, mono);
    if all <= width && line.len() == text.len() {
        return (line.to_owned(), all);
    }
    let room = width - wide(m, "…", size, mono);
    let ends: Vec<usize> = line
        .char_indices()
        .map(|(at, _)| at)
        .chain([line.len()])
        .collect();
    let fits = ends.partition_point(|&end| wide(m, &line[..end], size, mono) <= room);
    let mut short = line[..ends[fits.saturating_sub(1)]].to_owned();
    short.push('…');
    let w = wide(m, &short, size, mono);
    (short, w)
}

fn cell_width(m: &dyn TextMeasurer, cell: &Cell) -> f32 {
    match cell {
        Cell::Icon { size, .. } => *size,
        Cell::Text(t) if t.width > 0.0 => t.width,
        Cell::Text(t) => wide(m, &t.text, t.size, t.mono),
        Cell::Chip(text, _) => wide(m, text, 11.0, false) + 12.0,
        Cell::Swatch(_) | Cell::Check(_) => 14.0,
        Cell::Tool(..) => TOOL,
        Cell::Field { width, .. } => *width,
        Cell::Button(text, _) => wide(m, text, 11.5, false) + 14.0,
        Cell::Space => 0.0,
    }
}

/// Lays the cells of a row out in `row`; `over` gets what shows only under the pointer.
fn lay_out(
    m: &dyn TextMeasurer,
    scale: f32,
    row: Rect,
    cells: &[Cell],
    [out, over]: [&mut Vec<DisplayCmd>; 2],
) -> Option<[f32; 2]> {
    let mut button = None;
    let mut x = row.x + 6.0;
    let middle = row.y + row.h * 0.5;
    for (at, cell) in cells.iter().enumerate() {
        // What the button at the end needs is not for the cells before it.
        let mut left = row.right() - 6.0 - x;
        let rest = &cells[at + 1..];
        if rest.iter().any(|c| matches!(c, Cell::Button(..))) {
            let last = |c: &&Cell| matches!(c, Cell::Button(..) | Cell::Space);
            let kept = rest.iter().filter(last).map(|c| cell_width(m, c) + GAP);
            let room = left - kept.sum::<f32>();
            let fits = match cell {
                Cell::Text(_) => room > 0.0,
                Cell::Space => true,
                _ => room >= cell_width(m, cell),
            };
            if !fits {
                continue;
            }
            if !matches!(cell, Cell::Space) {
                left = room;
            }
        }
        if left <= 0.0 {
            break;
        }
        let mut run = |text: String, x: f32, size: f32, mono: bool, tint: Color32| {
            out.push(DisplayCmd::DrawGlyphRun {
                font_family: family(mono).into(),
                text,
                x,
                y: middle,
                size,
                weight: 400,
                color: color(tint),
                align: TextAlign::Left,
                max_width: None,
                glyphs: vec![],
            });
        };
        let mut width = cell_width(m, cell);
        let after = |hidden: bool| -> f32 {
            let counts = |c: &&Cell| hidden || !matches!(c, Cell::Tool(_, None));
            let rest = |c: &Cell| cell_width(m, c) + GAP;
            cells[at + 1..].iter().filter(counts).map(rest).sum()
        };
        match cell {
            Cell::Icon { icon, size, tint } => {
                let at = [x, middle - size * 0.5];
                out.push(picture(*icon, *size, *tint, at, scale));
            }
            Cell::Tool(icon, tint) => {
                let to = if tint.is_some() {
                    &mut *out
                } else {
                    // A long text goes on under it.
                    let back = Rect::new(x - GAP, row.y + 1.0, TOOL + GAP * 2.0, row.h - 2.0);
                    over.push(block(back, 0.0, super::theme::CONTROL));
                    &mut *over
                };
                let tint = tint.unwrap_or(super::theme::MUTED);
                to.push(picture(*icon, TOOL, tint, [x, middle - TOOL * 0.5], scale));
            }
            // Back over the end of a long text for what shows only under the pointer.
            Cell::Space => width = (left - after(true)).max((after(false) - after(true)).min(0.0)),
            Cell::Text(t) => {
                let limit = if t.width > 0.0 {
                    t.width
                } else if t.cut {
                    row.right() - 6.0 - x - after(false)
                } else {
                    left
                };
                let (text, w) = cut(m, &t.text, t.size, t.mono, limit.max(24.0).min(left));
                width = if t.width == 0.0 { w } else { t.width.min(left) };
                run(text, x, t.size, t.mono, t.color);
            }
            Cell::Chip(text, tint) => {
                let back = Rect::new(x, middle - 8.0, width, 16.0);
                run(text.clone(), x + 6.0, 11.0, false, *tint);
                let text = out.pop();
                out.push(block(back, 8.0, super::theme::CONTROL));
                out.extend(text);
            }
            Cell::Field {
                text, ink, back, ..
            } => {
                let pad = if width < 48.0 { 3.0 } else { 7.0 };
                let (text, _) = cut(m, text, 12.5, false, width - 2.0 * pad);
                run(text, x + pad, 12.5, false, *ink);
                let text = out.pop();
                let place = Rect::new(x, row.y + 1.0, width, row.h - 2.0);
                out.push(block(place, 4.0, *back));
                out.extend(text);
            }
            Cell::Button(text, tint) => {
                let back = Rect::new(x, row.y + 2.0, width, row.h - 4.0);
                run(text.clone(), x + 7.0, 11.5, false, *tint);
                let text = out.pop();
                out.push(block(back, 5.0, super::theme::CONTROL_HOVER));
                out.extend(text);
                button = Some([x, x + width]);
            }
            Cell::Check(on) => {
                use super::theme::{ACCENT, BORDER, FIELD, TEXT};
                let place = Rect::new(x, middle - 7.0, 14.0, 14.0);
                let [edge, fill] = match on {
                    Some(true) => [ACCENT, ACCENT],
                    _ => [BORDER, FIELD],
                };
                out.push(block(place, 3.0, edge));
                let inside = Rect::new(x + 1.0, middle - 6.0, 12.0, 12.0);
                out.push(block(inside, 2.0, fill));
                match on {
                    Some(true) => {
                        let at = [x + 1.0, middle - 6.0];
                        out.push(picture(Icon::Check, 12.0, TEXT, at, scale));
                    }
                    Some(false) => {}
                    None => {
                        let dash = Rect::new(x + 4.0, middle - 1.0, 6.0, 2.0);
                        out.push(block(dash, 0.0, TEXT));
                    }
                }
            }
            Cell::Swatch(fill) => {
                out.push(block(Rect::new(x, middle - 7.0, 14.0, 14.0), 3.0, *fill));
            }
        }
        x += width + GAP;
    }
    button
}

/// `command` (of [`lay_out`]) `dy` lower.
fn lowered(command: &DisplayCmd, dy: f32) -> DisplayCmd {
    let mut command = command.clone();
    match &mut command {
        DisplayCmd::DrawGlyphRun { y, .. } => *y += dy,
        DisplayCmd::DrawImage { dst_rect, .. } => dst_rect.y += dy,
        DisplayCmd::DrawGeometry {
            shape: Shape::Rect { y, .. },
            ..
        } => *y += dy,
        _ => {}
    }
    command
}

impl WidgetPaintProvider for RowsWidget {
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
        let mut rows = self.rows();
        let rows = &mut *rows;
        let (width, scale) = (rows.width(ctx.rect), rows.scale);
        rows.painted = rows.scroll;
        let mut children = Vec::with_capacity(rows.lines.len() * 4 + 2);
        for (at, row) in (rows.first..).zip(&mut rows.lines) {
            let y = ctx.rect.y + at as f32 * rows.height - rows.scroll;
            let place = Rect::new(ctx.rect.x, y, width, rows.height);
            let hovered = ctx.hovered && rows.hovered == Some(at) && !row.still;
            if row.selected {
                children.push(block(place, 4.0, super::theme::ACCENT_SOFT));
                if row.current {
                    children.push(outline(place, 4.0, 1.0));
                }
            } else if hovered {
                children.push(block(place, 4.0, super::theme::CONTROL));
            } else if let Some(back) = row.back {
                children.push(block(place, 4.0, back));
            }
            if let Some(ink) = row.edge {
                let edge = Rect::new(place.x + 1.0, y + 3.0, 3.0, place.h - 6.0);
                children.push(block(edge, 1.0, ink));
            }
            if row.laid_for != [place.x, width] {
                row.laid_for = [place.x, width];
                row.laid.clear();
                row.over.clear();
                let top = Rect::new(place.x, 0.0, width, place.h);
                let out = [&mut row.laid, &mut row.over];
                row.button = lay_out(ctx.text_measurer, scale, top, &row.cells, out);
            }
            children.extend(row.laid.iter().map(|command| lowered(command, y)));
            if hovered {
                children.extend(row.over.iter().map(|command| lowered(command, y)));
            }
            let mark = rows.mark.filter(|(id, _)| *id == row.id);
            let edge = |y: f32| Rect::new(place.x, y - 1.0, width, 2.0);
            children.extend(mark.map(|(_, mark)| match mark {
                Drop::Before => block(edge(y.max(ctx.rect.y + 1.0)), 0.0, super::theme::ACCENT),
                Drop::After => block(edge(place.bottom()), 0.0, super::theme::ACCENT),
                Drop::Into => outline(place, 2.0, 1.5),
            }));
        }
        children.extend(rows.bar(ctx.rect));
        let r = ctx.rect;
        // One that is out of room draws nothing: an empty clip is refused with the whole list.
        if r.w > 0.0 && r.h > 0.0 {
            out.push(DisplayCmd::Clip {
                shape: Shape::rect(r.x, r.y, r.w, r.h),
                rule: FillRule::EvenOdd,
                children,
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
        let mut rows = self.rows();
        let left = button == PointerButton::Left;
        let over = rows.at(ctx.rect, x, y);
        let id = over.and_then(|row| rows.line(row)).map(|row| row.id);
        let slot = match button {
            PointerButton::Left => 0,
            PointerButton::Right => 1,
            _ => 2,
        };
        match kind {
            "pointerdown" => {
                rows.pressed[slot] = id;
                let on = rows.on_button(over, x);
                rows.pressed_at[slot] =
                    (x - ctx.rect.x, rows.width(ctx.rect), on, rows.parts(over));
                if let Some(thumb) = rows.thumb(ctx.rect).filter(|t| left && x >= t.x - 2.0) {
                    // Beside the thumb, its middle comes to the pointer.
                    let inside = (thumb.y..thumb.bottom()).contains(&y);
                    rows.drag = Some(if inside { y - thumb.y } else { thumb.h * 0.5 });
                    ctx.request_capture = Some(true);
                    drop(rows);
                    self.on_pointer_event(ctx, "pointermove", button, x, y);
                    ctx.dirty_paint = true;
                } else if let Some(id) = id.filter(|_| left && rows.draggable) {
                    rows.grab = Some((id, [x, y]));
                    // It may be dragged out of the panel.
                    ctx.request_capture = Some(true);
                } else if let Some(id) = id.filter(|_| left && rows.slidable) {
                    let from = x - ctx.rect.x;
                    let slide = Slide {
                        id,
                        from,
                        by: 0.0,
                        done: false,
                    };
                    rows.slide = Some((slide, false));
                    ctx.request_capture = Some(true);
                }
                true
            }
            "pointermove" => {
                let far = |(_, [px, py]): &mut (u64, [f32; 2])| (x - *px).hypot(y - *py) > DRAG;
                if let Some((id, _)) = rows.grab.take_if(far) {
                    rows.drags.push(Drag { id, to: None });
                    rows.pressed[0] = None;
                }
                if let Some((mut slide, moved)) = rows.slide {
                    slide.by = x - ctx.rect.x - slide.from;
                    if moved || slide.by.abs() > SLIDE {
                        rows.slide = Some((slide, true));
                        rows.pressed[0] = None;
                        rows.slides.retain(|s| s.done);
                        rows.slides.push(slide);
                    }
                    return true;
                }
                if let (Some(on), Some(thumb)) = (rows.drag, rows.thumb(ctx.rect)) {
                    let room = (ctx.rect.h - thumb.h).max(1.0);
                    let to = (y - on - ctx.rect.y) / room * rows.end();
                    ctx.dirty_paint |= rows.scroll_to(to);
                    return true;
                }
                if std::mem::replace(&mut rows.hovered, over) != over {
                    ctx.dirty_paint = true;
                    let row = over.and_then(|row| rows.line(row));
                    let tip = row.map_or(String::new(), |row| row.tip.clone());
                    ctx.state.insert(TIP.into(), TypedValue::String(tip));
                }
                false
            }
            "pointerup" => {
                if left && rows.draggable {
                    if let Some(Drag { to: to @ None, .. }) = rows.drags.last_mut() {
                        *to = Some([x, y]);
                    }
                    rows.grab = None;
                    ctx.request_capture = Some(false);
                }
                if let Some((slide, moved)) = rows.slide.take_if(|_| left) {
                    ctx.request_capture = Some(false);
                    if moved {
                        rows.slides.retain(|s| s.done);
                        rows.slides.push(Slide {
                            by: x - ctx.rect.x - slide.from,
                            done: true,
                            ..slide
                        });
                        return true;
                    }
                }
                if left && rows.drag.take().is_some() {
                    ctx.request_capture = Some(false);
                    ctx.dirty_paint = true;
                } else if let Some(row) = rows.pressed[slot].take().filter(|_| ctx.press_matched) {
                    // Released on another row, or on none: no click.
                    if id == Some(row) {
                        let (from, width, down, shape) = rows.pressed_at[slot];
                        let up = rows.on_button(over, x);
                        let click = Click {
                            id: row,
                            button,
                            x: [from, x - ctx.rect.x],
                            width: [width, rows.width(ctx.rect)],
                            on_button: (down == up).then_some(up),
                            same: shape == rows.parts(over),
                        };
                        rows.clicks.push(click);
                    }
                }
                true
            }
            "pointercancel" => {
                rows.release();
                ctx.dirty_paint = true;
                true
            }
            _ => false,
        }
    }

    fn on_wheel(&self, ctx: &mut WidgetEventCtx<'_>, _dx: f32, dy: f32) -> bool {
        let mut rows = self.rows();
        ctx.dirty_paint |= rows.wheel(dy);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A list of three rows of 20 points in a session of its own.
    fn session() -> (axiom_ui::UiSession, Arc<Mutex<Rows>>) {
        let shared = Arc::new(Mutex::new(Rows::new(1.0)));
        let mut session = axiom_ui::App::new()
            .register_widget("Rows", Arc::new(RowsWidget(shared.clone())))
            .load_aul("use Studio\nWindow #root \"\":\n  Rows #rows fill\n")
            .into_session()
            .unwrap();
        session.resolve_display_list_ref(200.0, 100.0, 0.0).unwrap();
        let mut rows = shared.lock().unwrap();
        (rows.height, rows.slidable) = (20.0, true);
        rows.fill(100.0, 3, 1, |at, row| {
            row.id(at as u64 + 10);
        });
        drop(rows);
        (session, shared)
    }

    #[test]
    fn a_press_that_moves_to_the_side_slides_and_does_not_click() {
        let (mut session, rows) = session();
        let mut point = |kind: &str, x: f32, y: f32| {
            session
                .pointer_event(1, kind, PointerButton::Left, x, y)
                .unwrap();
            let mut rows = rows.lock().unwrap();
            let slides: Vec<_> = rows
                .slides()
                .map(|s| (s.id, s.from, s.by, s.done))
                .collect();
            (slides, rows.clicks().count())
        };
        // Within the reach of a click it is one.
        assert_eq!(point("pointerdown", 50.0, 30.0), (vec![], 0));
        assert_eq!(point("pointermove", 52.0, 30.0), (vec![], 0));
        assert_eq!(point("pointerup", 52.0, 30.0), (vec![], 1));
        // Beyond it, it slides: also over other rows, outside the list and back at the start.
        point("pointerdown", 50.0, 30.0);
        for (x, y) in [(60.0, 30.0), (90.0, 55.0), (-40.0, 300.0), (50.0, 30.0)] {
            let slid = vec![(11, 50.0, x - 50.0, false)];
            assert_eq!(point("pointermove", x, y), (slid, 0));
        }
        assert_eq!(
            point("pointerup", 70.0, 30.0),
            (vec![(11, 50.0, 20.0, true)], 0)
        );
        assert_eq!(point("pointermove", 90.0, 30.0), (vec![], 0));
        // Broken off, it says nothing more.
        point("pointerdown", 50.0, 30.0);
        point("pointermove", 60.0, 30.0);
        rows.lock().unwrap().release();
        assert_eq!(point("pointermove", 80.0, 30.0), (vec![], 0));
        assert_eq!(point("pointerup", 80.0, 30.0), (vec![], 0));
    }

    #[test]
    fn a_scrolled_list_writes_only_the_rows_that_come_in() {
        let mut rows = Rows::new(1.0);
        rows.height = 20.0;
        let mut written = vec![];
        let mut fill = |rows: &mut Rows, key| {
            written.clear();
            let drawn = rows.fill(100.0, 4000, key, |at, row| {
                written.push(at);
                row.add(Cell::Chip(at.to_string(), Color32::WHITE));
            });
            let shown = |(at, row): (usize, &Row)| {
                assert_eq!(row.cells, [Cell::Chip(at.to_string(), Color32::WHITE)]);
            };
            (rows.first..).zip(&rows.lines).for_each(shown);
            assert_eq!(rows.lines.len(), rows.visible().len());
            (drawn, written.clone())
        };
        assert_eq!(fill(&mut rows, 1), (true, (0..5).collect()));
        assert_eq!(fill(&mut rows, 1), (false, vec![]));
        for (to, new) in [
            (10.0, vec![5]),
            (15.0, vec![]),
            (60.0, vec![6, 7]),
            (0.0, vec![0, 1, 2]),
            (2000.0, (100..105).collect()),
        ] {
            rows.scroll_to(to);
            assert_eq!(fill(&mut rows, 1).1, new, "{to}");
        }
        assert_eq!(fill(&mut rows, 2), (true, (100..105).collect()));
    }
}
