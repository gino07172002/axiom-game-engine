//! A virtual grid of tiles, or a list of them, for the Assets panel: a picture or an icon with a
//! name. Like [`Rows`], which scrolls it, it holds only the tiles on screen.
use super::*;
use axiom_ui::Affine2D;

/// Between two tiles, and between their lines.
const TILE_GAP: f32 = 8.0;
const LINE_GAP: f32 = 6.0;
/// Edge of the pictures.
const PICTURE: f32 = crate::editor::thumbs::SIZE as f32;

/// What stands for the thing of a tile.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) enum Face {
    /// Its icon: there is no picture of it.
    #[default]
    Icon,
    /// Its icon, while the picture is made.
    Pending,
    Failed,
    Picture(ResourceHandle),
}

#[derive(Default)]
pub(crate) struct Tile {
    /// What the pointer's hits report: the thing, wherever its tile is.
    pub id: u64,
    pub label: String,
    /// At the right end of a row of the list.
    pub detail: String,
    pub icon: Option<Icon>,
    /// Said in the corner of an icon.
    pub badge: &'static str,
    pub ink: Color32,
    pub face: Face,
    pub selected: bool,
    pub tip: String,
    /// It from its own top left corner, until it is written again.
    laid: Vec<DisplayCmd>,
}

/// Size of the tiles; the rows of a list are as wide as it is.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Look {
    pub list: bool,
    pub tile: [f32; 2],
}

/// What the pointer did to a tile.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Hit {
    Click(u64, PointerButton),
    /// The left button took it along.
    Drag(u64),
}

#[derive(Default)]
pub(crate) struct Grid {
    lines: Arc<Mutex<Rows>>,
    look: Look,
    columns: usize,
    count: usize,
    width: f32,
    key: u64,
    tiles: Vec<Tile>,
    first: usize,
    hovered: Option<usize>,
    /// The tile a button went down on, the button and where.
    pressed: Option<(u64, PointerButton, [f32; 2])>,
    /// The pointer holds the scroll bar.
    bar: bool,
    hits: Vec<Hit>,
}

impl Grid {
    /// Brings the grid to `count` tiles in `view` logical pixels. `write` is called for each tile
    /// on screen, with whether it is new there (or all are: `key`), and says whether it changed
    /// it. `true`: it has to be drawn anew.
    pub(crate) fn fill(
        &mut self,
        view: [f32; 2],
        look: Look,
        count: usize,
        key: u64,
        mut write: impl FnMut(usize, &mut Tile, bool) -> bool,
    ) -> bool {
        let columns = if look.list {
            1
        } else {
            let fit = (view[0] - BAR + TILE_GAP) / (look.tile[0] + TILE_GAP);
            (fit as usize).max(1)
        };
        let lines = self.lines.clone();
        let mut lines = lines.lock().unwrap_or_else(|e| e.into_inner());
        lines.height = look.tile[1] + LINE_GAP;
        let mut changed = lines.fill(view[1], count.div_ceil(columns), 0, |_, _| {});
        let on_screen = lines.visible();
        let first = (on_screen.start * columns).min(count);
        let last = (on_screen.end * columns).min(count);
        let old = (
            self.first,
            self.tiles.len(),
            self.columns,
            self.look,
            self.width,
            self.key,
        );
        let fresh = old != (first, last - first, columns, look, view[0], key);
        (self.first, self.columns, self.count) = (first, columns, count);
        (self.look, self.width, self.key) = (look, view[0], key);
        // Written over: the tiles keep what they allocated.
        self.tiles.resize_with(last - first, Default::default);
        for (at, tile) in (first..).zip(&mut self.tiles) {
            if write(at, tile, fresh) || fresh {
                tile.laid.clear();
                changed = true;
            }
        }
        changed
    }

    pub(crate) fn hits(&mut self) -> std::vec::Drain<'_, Hit> {
        self.hits.drain(..)
    }

    /// Lets go of whatever the pointer holds.
    pub(crate) fn release(&mut self) {
        (self.pressed, self.bar) = (None, false);
        self.lines
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .release();
    }

    fn id(&self, at: usize) -> Option<u64> {
        let tile = self.tiles.get(at.checked_sub(self.first)?)?;
        Some(tile.id)
    }

    /// The place of the tile `at` in a grid at `rect`, when it was last painted.
    fn place(&self, lines: &Rows, rect: Rect, at: usize) -> Rect {
        let [w, h] = self.look.tile;
        let y = rect.y + (at / self.columns.max(1)) as f32 * lines.height - lines.painted;
        if self.look.list {
            return Rect::new(rect.x, y, lines.width(rect), h);
        }
        let x = rect.x + (at % self.columns.max(1)) as f32 * (w + TILE_GAP);
        Rect::new(x, y, w, h)
    }

    fn over(&self, lines: &Rows, rect: Rect, x: f32, y: f32) -> Option<usize> {
        let mut shown = self.first..self.first + self.tiles.len();
        let on = |at: &usize| self.place(lines, rect, *at).contains(x, y);
        rect.contains(x, y).then(|| shown.find(on)).flatten()
    }

    /// The places of the tiles on screen, by their number.
    #[cfg(test)]
    pub(crate) fn places(&self, rect: Rect) -> Vec<(usize, Rect)> {
        let lines = self.lines.lock().unwrap();
        (self.first..self.first + self.tiles.len())
            .map(|at| (at, self.place(&lines, rect, at)))
            .collect()
    }
}

/// The widget that draws a [`Grid`].
pub(crate) struct GridWidget {
    grid: Arc<Mutex<Grid>>,
    lines: RowsWidget,
}

impl GridWidget {
    pub(crate) fn new(grid: Arc<Mutex<Grid>>, scale: f32) -> Self {
        let lines = {
            let grid = grid.lock().unwrap_or_else(|e| e.into_inner());
            grid.lines.clone()
        };
        lines.lock().unwrap_or_else(|e| e.into_inner()).scale = scale;
        Self {
            grid,
            lines: RowsWidget(lines),
        }
    }

    fn grid(&self) -> MutexGuard<'_, Grid> {
        // As for the rows: only this thread uses it.
        self.grid.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// Writes a tile's commands.
struct Pen<'a> {
    measure: &'a dyn TextMeasurer,
    out: &'a mut Vec<DisplayCmd>,
}

impl Pen<'_> {
    /// `text` with its middle at `y`, cut to `room`, from `x` on; `right`: up to `x`. Returns its
    /// width.
    fn text(
        &mut self,
        text: &str,
        (x, y): (f32, f32),
        room: f32,
        (size, mono, right): (f32, bool, bool),
        ink: Color32,
    ) -> f32 {
        let (text, wide) = cut(self.measure, text, size, mono, room);
        self.out.push(DisplayCmd::DrawGlyphRun {
            font_family: family(mono).into(),
            text,
            x: if right { x - wide } else { x },
            y,
            size,
            weight: 400,
            color: color(ink),
            align: TextAlign::Left,
            max_width: None,
            glyphs: vec![],
        });
        wide
    }
}

impl Tile {
    fn lay_out(&mut self, measure: &dyn TextMeasurer, scale: f32, list: bool, [w, h]: [f32; 2]) {
        use crate::editor::theme::{CARD, MUTED, TEXT, WARNING};
        let mut out = std::mem::take(&mut self.laid);
        let square = if list {
            Rect::new(2.0, 2.0, h - 4.0, h - 4.0)
        } else {
            Rect::new(6.0, 4.0, w - 12.0, w - 12.0)
        };
        let image = |texture, src_rect, dst_rect, tint| DisplayCmd::DrawImage {
            texture,
            src_rect,
            dst_rect,
            tint: color(tint),
            nine_slice: None,
        };
        let mut pen = Pen {
            measure,
            out: &mut out,
        };
        if let Face::Picture(picture) = self.face {
            let all = Rect::new(0.0, 0.0, PICTURE, PICTURE);
            pen.out.push(image(picture, all, square, Color32::WHITE));
        } else {
            pen.out.push(block(square, 6.0, CARD));
            if let Some(icon) = self.icon {
                let edge = (square.w * 0.46).max(10.0);
                let [x, y, w, h] = texels(icon, edge * scale);
                let inset = (square.w - edge) * 0.5;
                let place = Rect::new(square.x + inset, square.y + inset, edge, edge);
                let atlas = ResourceHandle::new(crate::editor::panel::ICONS, 1);
                (pen.out).push(image(atlas, Rect::new(x, y, w, h), place, self.ink));
            }
            if !list {
                let corner = (square.right() - 5.0, square.bottom() - 10.0);
                let ink = self.ink.gamma_multiply(0.8);
                pen.text(self.badge, corner, square.w, (9.0, true, true), ink);
                let mark = match self.face {
                    Face::Pending => Some(MUTED),
                    Face::Failed => Some(WARNING),
                    _ => None,
                };
                if let Some(mark) = mark {
                    let dot = Rect::new(square.right() - 11.5, square.y + 4.5, 7.0, 7.0);
                    pen.out.push(block(dot, 3.5, mark));
                }
            }
        }
        if list {
            let (left, right) = (square.right() + 8.0, w - 6.0);
            let style = (11.0, false, true);
            let detail = pen.text(&self.detail, (right, h * 0.5), right - left, style, MUTED);
            let room = right - detail - GAP - left;
            if room > 24.0 {
                let style = (12.0, true, false);
                pen.text(
                    &self.label,
                    (left, h * 0.5),
                    room,
                    style,
                    Color32::LIGHT_GRAY,
                );
            }
        } else {
            // One line in the middle, cut to the tile.
            let (text, wide) = cut(measure, &self.label, 11.5, false, w - 6.0);
            let at = ((w - wide) * 0.5, square.bottom() + 11.0);
            pen.text(&text, at, w, (11.5, false, false), TEXT);
        }
        self.laid = out;
    }
}

impl WidgetPaintProvider for GridWidget {
    fn emit_display_cmds(
        &self,
        _rect: Rect,
        _props: &IndexMap<String, TypedValue>,
        _state: &IndexMap<String, TypedValue>,
        _out: &mut Vec<DisplayCmd>,
    ) {
    }

    fn emit_display_cmds_ctx(&self, ctx: &WidgetPaintCtx<'_>, out: &mut Vec<DisplayCmd>) {
        let mut grid = self.grid();
        let grid = &mut *grid;
        let mut lines = self.lines.rows();
        lines.painted = lines.scroll;
        let mut children = Vec::with_capacity(grid.tiles.len() * 2 + 1);
        let mut tiles = std::mem::take(&mut grid.tiles);
        for (at, tile) in (grid.first..).zip(&mut tiles) {
            let place = grid.place(&lines, ctx.rect, at);
            if tile.selected {
                children.push(DisplayCmd::DrawGeometry {
                    shape: Shape::rounded_rect(
                        place.x + 0.5,
                        place.y + 0.5,
                        place.w - 1.0,
                        place.h - 1.0,
                        5.0,
                    ),
                    fill: Some(PaintFill::Solid(color(crate::editor::theme::ACCENT_SOFT))),
                    stroke: Some(StrokeStyle {
                        color: color(crate::editor::theme::ACCENT),
                        width: 1.0,
                    }),
                    shadow: None,
                    antialias: true,
                });
            } else if ctx.hovered && grid.hovered == Some(at) {
                children.push(block(place, 4.0, crate::editor::theme::CONTROL));
            }
            if tile.laid.is_empty() {
                let size = [place.w, place.h];
                tile.lay_out(ctx.text_measurer, lines.scale, grid.look.list, size);
            }
            children.push(DisplayCmd::Group {
                matrix: Affine2D::translate(place.x, place.y),
                children: tile.laid.clone(),
            });
        }
        grid.tiles = tiles;
        children.extend(lines.bar(ctx.rect));
        let r = ctx.rect;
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
        let mut grid = self.grid();
        let lines = self.lines.rows();
        let over = grid.over(&lines, ctx.rect, x, y);
        let on_bar = kind == "pointerdown"
            && button == PointerButton::Left
            && lines.thumb(ctx.rect).is_some_and(|t| x >= t.x - 2.0);
        drop(lines);
        if on_bar || grid.bar {
            grid.bar = !matches!(kind, "pointerup" | "pointercancel");
            drop(grid);
            return self.lines.on_pointer_event(ctx, kind, button, x, y);
        }
        match kind {
            "pointerdown" => {
                let id = over.and_then(|at| grid.id(at));
                grid.pressed = id.map(|id| (id, button, [x, y]));
                if button == PointerButton::Left && id.is_some() {
                    // It may be dragged out of the panel.
                    ctx.request_capture = Some(true);
                }
                true
            }
            "pointermove" => {
                let far = |[px, py]: [f32; 2]| (x - px).hypot(y - py) > DRAG;
                // A press can be cancelled while the pointer is not on the widget: it is not told.
                let held = ctx.pressed;
                let left = |(_, b, from): &mut (u64, PointerButton, [f32; 2])| {
                    held && *b == PointerButton::Left && far(*from)
                };
                if let Some((id, ..)) = grid.pressed.take_if(left) {
                    grid.hits.push(Hit::Drag(id));
                    ctx.state
                        .insert(TIP.into(), TypedValue::String(String::new()));
                }
                if std::mem::replace(&mut grid.hovered, over) != over {
                    ctx.dirty_paint = true;
                    let tile = over.and_then(|at| grid.tiles.get(at.checked_sub(grid.first)?));
                    let tip = tile.map_or(String::new(), |tile| tile.tip.clone());
                    ctx.state.insert(TIP.into(), TypedValue::String(tip));
                }
                false
            }
            "pointerup" => {
                if button == PointerButton::Left {
                    ctx.request_capture = Some(false);
                }
                if let Some((id, pressed, _)) = grid.pressed.take() {
                    // Released on another tile, or on none: no click.
                    let same = over.and_then(|at| grid.id(at)) == Some(id);
                    if ctx.press_matched && pressed == button && same {
                        grid.hits.push(Hit::Click(id, button));
                    }
                }
                true
            }
            "pointercancel" => {
                grid.pressed = None;
                true
            }
            _ => false,
        }
    }

    fn on_wheel(&self, ctx: &mut WidgetEventCtx<'_>, dx: f32, dy: f32) -> bool {
        self.lines.on_wheel(ctx, dx, dy)
    }
}
