//! The windows over the editor: dialogs, the palette, the live state machine in Play. The frame
//! (title, buttons, border) is an Axiom UI panel of its own; what is in it is another one.
use super::icons::Icon;
use super::panel::{show_panel, Host, Panel, Spec};
use super::rows::{block, color, cut, edge, picture};
use super::{theme, Editor};
use axiom_ui::{
    indexmap::IndexMap, DisplayCmd, PointerButton, TextAlign, TypedValue, WidgetEventCtx,
    WidgetPaintCtx, WidgetPaintProvider,
};
use egui::{pos2, vec2, Id, LayerId, Order, Pos2, Rect, Ui, Vec2};
use std::sync::{Arc, Mutex, MutexGuard};

const TITLE: f32 = 34.0;
const PAD: f32 = 12.0;
const ROUND: f32 = 8.0;
const LABEL: f32 = 13.5;
const ICON: f32 = 14.0;
/// The side of a button in the title.
const BUTTON: f32 = 22.0;

/// Where a window is.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum At {
    /// In the middle, this far below the upper edge.
    Top(f32),
    Centre,
    LowerLeft,
    /// With its corner there, if it fits.
    Place(Pos2),
    /// Where its title was dragged to; before that like `Top(90.0)`.
    Free,
}

/// A window of the editor.
pub(super) struct Window<'a> {
    /// The panel of its frame.
    pub name: &'static str,
    /// Without one there is only a border.
    pub title: &'a str,
    /// The room for what is in it.
    pub size: Vec2,
    pub at: At,
    /// It has an X.
    pub close: bool,
    /// A button folds it to its title.
    pub fold: bool,
    pub order: Order,
    /// So much at the upper edge of the screen is not for windows.
    pub top: f32,
}

impl Default for Window<'_> {
    fn default() -> Self {
        Self {
            name: "",
            title: "",
            size: Vec2::ZERO,
            at: At::Top(90.0),
            close: false,
            fold: false,
            order: Order::Middle,
            top: 0.0,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Part {
    Close,
    Fold,
    Title,
}

/// What the frame shows.
#[derive(Clone, Debug, Default, PartialEq)]
struct Look {
    title: String,
    size: Vec2,
    close: bool,
    /// It can be folded, and whether it is.
    fold: Option<bool>,
    over: Option<Part>,
}

/// What the widget and the window share.
#[derive(Default)]
struct Shared {
    look: Look,
    stale: bool,
    /// Where the left button went down, from the corner of the window.
    press: Option<Vec2>,
}

/// A window that was open once.
struct Known {
    name: &'static str,
    shared: Arc<Mutex<Shared>>,
    /// Its corner, once it was dragged.
    moved: Option<Pos2>,
    folded: bool,
    /// What the button is held on, and where from the corner that is.
    hold: Option<(Part, Vec2)>,
}

/// The windows that were open once.
#[derive(Default)]
pub(crate) struct Windows(Vec<Known>);

fn lock(shared: &Mutex<Shared>) -> MutexGuard<'_, Shared> {
    // Only this thread uses it; the look is compared again in the next frame.
    shared.lock().unwrap_or_else(|e| e.into_inner())
}

impl Windows {
    /// The number of `name` in the list.
    fn known(&mut self, name: &'static str) -> usize {
        if let Some(at) = self.0.iter().position(|known| known.name == name) {
            return at;
        }
        self.0.push(Known {
            name,
            shared: Arc::default(),
            moved: None,
            folded: false,
            hold: None,
        });
        self.0.len() - 1
    }
}

impl Look {
    fn title_height(&self) -> f32 {
        if self.title.is_empty() {
            0.0
        } else {
            TITLE
        }
    }

    /// The place of a button, from the corner of the window.
    fn button(&self, part: Part) -> Option<Rect> {
        let there = match part {
            Part::Close => self.close,
            Part::Fold => self.fold.is_some(),
            Part::Title => false,
        };
        let x = if part == Part::Fold {
            6.0
        } else {
            self.size.x - 6.0 - BUTTON
        };
        let at = pos2(x, (TITLE - BUTTON) * 0.5);
        (there && !self.title.is_empty()).then(|| Rect::from_min_size(at, Vec2::splat(BUTTON)))
    }

    fn part_at(&self, at: Vec2) -> Option<Part> {
        let at = at.to_pos2();
        let on = |part: &Part| self.button(*part).is_some_and(|r| r.contains(at));
        let button = [Part::Close, Part::Fold].into_iter().find(on);
        let title = Rect::from_min_size(Pos2::ZERO, vec2(self.size.x, self.title_height()));
        button.or_else(|| title.contains(at).then_some(Part::Title))
    }
}

/// The corner of a window of `size` on `screen`, on a whole pixel. Of one that is too large the
/// upper left part is seen.
fn corner(at: At, moved: Option<Pos2>, size: Vec2, screen: Rect, scale: f32) -> Pos2 {
    let middle = screen.center().x - size.x * 0.5;
    let top = |y: f32| pos2(middle, screen.min.y + y);
    let min = match at {
        At::Top(y) => top(y),
        At::Centre => screen.center() - size * 0.5,
        At::LowerLeft => screen.left_bottom() + vec2(12.0, -12.0 - size.y),
        At::Place(at) => at,
        At::Free => moved.unwrap_or(top(90.0)),
    };
    let min = min.clamp(screen.min, (screen.max - size).max(screen.min));
    (min.to_vec2() * scale).round().to_pos2() / scale
}

/// Shows a window with `content` in it. False: its X was clicked.
pub(super) fn show_window<H: Host>(
    host: &mut H,
    ctx: &egui::Context,
    window: Window,
    content: impl FnOnce(&mut H, &mut Ui),
) -> bool {
    let scale = ctx.pixels_per_point();
    let at = host.windows().known(window.name);
    let known = &mut host.windows().0[at];
    let folded = window.fold && known.folded;
    let shared = known.shared.clone();
    let rect = {
        let mut shared = lock(&shared);
        let title = if window.title.is_empty() { 0.0 } else { TITLE };
        let room = if folded {
            vec2(window.size.x, 0.0)
        } else {
            // Below the title there is less space.
            let above = if title > 0.0 { 2.0 } else { PAD };
            window.size + vec2(0.0, above + PAD)
        };
        let size = (room + vec2(2.0 * PAD, title)).ceil();
        let look = &mut shared.look;
        let fold = window.fold.then_some(folded);
        if (look.size, look.close, look.fold) != (size, window.close, fold)
            || look.title != window.title
        {
            (look.size, look.close, look.fold) = (size, window.close, fold);
            window.title.clone_into(&mut look.title);
            shared.stale = true;
        }
        let mut screen = ctx.screen_rect();
        screen.min.y += window.top;
        let min = corner(window.at, known.moved, size, screen, scale);
        Rect::from_min_size(min, size)
    };
    let id = Id::new(("window", window.name));
    let area = egui::Area::new(id).order(window.order);
    let area = area.fixed_pos(rect.min).constrain(false).fade_in(false);
    let inside = Rect::from_min_size(
        pos2(rect.min.x + PAD, rect.max.y - PAD - window.size.y),
        window.size,
    );
    let mut press = None;
    area.show(ctx, |ui| {
        ui.set_min_size(rect.size());
        let place = egui::UiBuilder::new().max_rect(rect);
        let mut around = ui.new_child(place);
        let frame = |_: &mut H, ui: &mut Ui, panel: &mut Panel| {
            panel.clear = true;
            panel.apart.clear();
            if !folded {
                panel.apart.push(inside);
            }
            panel.begin(ui)?;
            panel.take();
            let (stale, down) = {
                let mut shared = lock(&shared);
                (std::mem::take(&mut shared.stale), shared.press.take())
            };
            if stale {
                panel.redraw();
            }
            press = down;
            panel.end(ui, None, |_| {})
        };
        show_panel(
            host,
            &mut around,
            window.name,
            |scale| spec(&shared, scale),
            frame,
        );
        if !folded {
            let mut ui = ui.new_child(egui::UiBuilder::new().max_rect(inside));
            content(host, &mut ui);
        }
    });
    host.windows()
        .input(ctx, at, rect, LayerId::new(window.order, id), press)
}

/// Where the window `name` was in the last frame.
pub(super) fn place(ctx: &egui::Context, name: &str) -> Option<Rect> {
    ctx.memory(|m| m.area_rect(Id::new(("window", name))))
}

impl Editor {
    pub(super) fn show_window(
        &mut self,
        ctx: &egui::Context,
        window: Window,
        content: impl FnOnce(&mut Self, &mut Ui),
    ) -> bool {
        show_window(self, ctx, window, content)
    }
}

impl Windows {
    /// What the pointer did with the frame of a window. False: close it.
    fn input(
        &mut self,
        ctx: &egui::Context,
        at: usize,
        rect: Rect,
        layer: LayerId,
        press: Option<Vec2>,
    ) -> bool {
        let known = &mut self.0[at];
        let (pointer, down, up) = ctx.input(|i| {
            let p = &i.pointer;
            (p.latest_pos(), p.primary_down(), p.primary_released())
        });
        let mut shared = lock(&known.shared);
        if let Some(by) = press.filter(|_| known.hold.is_none()) {
            known.hold = shared.look.part_at(by).map(|part| (part, by));
        }
        let on = |at: Pos2| {
            let top = ctx.layer_id_at(at) == Some(layer) && rect.contains(at);
            top.then(|| shared.look.part_at(at - rect.min)).flatten()
        };
        let over = pointer.and_then(on);
        let mut open = true;
        let mut moved = false;
        match (known.hold, pointer) {
            (Some((Part::Title, by)), Some(at)) if down || up => {
                let to = at - by;
                if to != rect.min {
                    known.moved = Some(to);
                    moved = true;
                }
            }
            (Some((part, _)), _) if up && over == Some(part) => match part {
                Part::Close => open = false,
                Part::Fold => {
                    known.folded = !known.folded;
                    moved = true;
                }
                Part::Title => {}
            },
            _ => {}
        }
        if up || !down {
            known.hold = None;
        }
        // Only a button is marked, and not while another one is held.
        let held = known.hold.map(|(part, _)| part);
        let over = over.filter(|over| *over != Part::Title && held.is_none_or(|h| h == *over));
        if shared.look.over != over {
            shared.look.over = over;
            shared.stale = true;
            moved = true;
        }
        if moved {
            // It shows in the next frame.
            ctx.request_repaint();
        }
        open
    }
}

impl Editor {
    /// The place of a button in the title of the window `name`.
    #[cfg(test)]
    pub(super) fn window_button(&self, name: &str, close: bool) -> Option<Rect> {
        let known = self.windows.0.iter().find(|known| known.name == name)?;
        let part = if close { Part::Close } else { Part::Fold };
        let at = self.panels.rect(name, "frame")?.min.to_vec2();
        lock(&known.shared)
            .look
            .button(part)
            .map(|r| r.translate(at))
    }
}

fn spec(shared: &Arc<Mutex<Shared>>, scale: f32) -> Spec {
    // A new panel has no picture yet.
    lock(shared).stale = true;
    let widget = WindowFrame {
        shared: shared.clone(),
        scale,
    };
    Spec {
        document:
            "use Studio\n\nWindow #root \"\":\n  Column fill gap=0:\n    WindowFrame #frame fill\n"
                .into(),
        widgets: vec![("WindowFrame", Arc::new(widget))],
    }
}

/// Draws the frame of a window, and says where the button goes down on it.
struct WindowFrame {
    shared: Arc<Mutex<Shared>>,
    scale: f32,
}

impl WidgetPaintProvider for WindowFrame {
    fn preferred_size(
        &self,
        _props: &IndexMap<String, TypedValue>,
        _state: &IndexMap<String, TypedValue>,
    ) -> Option<(f32, f32)> {
        Some((40.0, 40.0))
    }

    fn emit_display_cmds(
        &self,
        _rect: axiom_ui::Rect,
        _props: &IndexMap<String, TypedValue>,
        _state: &IndexMap<String, TypedValue>,
        _out: &mut Vec<DisplayCmd>,
    ) {
    }

    fn emit_display_cmds_ctx(&self, ctx: &WidgetPaintCtx<'_>, out: &mut Vec<DisplayCmd>) {
        let shared = lock(&self.shared);
        let look = &shared.look;
        let from = ctx.rect;
        let place = |r: Rect| {
            axiom_ui::Rect::new(from.x + r.min.x, from.y + r.min.y, r.width(), r.height())
        };
        let all = place(Rect::from_min_size(Pos2::ZERO, look.size));
        out.push(block(all, ROUND, theme::CARD));
        out.push(edge(all, ROUND, 1.0, theme::CONTROL_HOVER));
        if look.title.is_empty() {
            return;
        }
        for part in [Part::Fold, Part::Close] {
            let Some(at) = look.button(part) else {
                continue;
            };
            if look.over == Some(part) {
                out.push(block(place(at), 5.0, theme::CONTROL_HOVER));
            }
            let icon = match (part, look.fold) {
                (Part::Close, _) => Icon::Close,
                (_, Some(true)) => Icon::ChevronRight,
                _ => Icon::ChevronDown,
            };
            let at = place(Rect::from_center_size(at.center(), Vec2::splat(ICON)));
            out.push(picture(icon, ICON, theme::TEXT, [at.x, at.y], self.scale));
        }
        let left = look.button(Part::Fold).map_or(PAD, |r| r.max.x + 6.0);
        let right = look.button(Part::Close).map_or(PAD, |_| BUTTON + 12.0);
        let room = (look.size.x - left - right).max(0.0);
        let (text, _) = cut(ctx.text_measurer, &look.title, LABEL, false, room);
        out.push(DisplayCmd::DrawGlyphRun {
            font_family: "sans".into(),
            text,
            x: from.x + left,
            y: from.y + TITLE * 0.5,
            size: LABEL,
            weight: 400,
            color: color(theme::TEXT),
            align: TextAlign::Left,
            max_width: None,
            glyphs: vec![],
        });
    }

    fn on_pointer_event(
        &self,
        ctx: &mut WidgetEventCtx<'_>,
        kind: &str,
        button: PointerButton,
        x: f32,
        y: f32,
    ) -> bool {
        let down = kind == "pointerdown" && button == PointerButton::Left;
        if down {
            lock(&self.shared).press = Some(vec2(x - ctx.rect.x, y - ctx.rect.y));
        }
        down
    }
}
