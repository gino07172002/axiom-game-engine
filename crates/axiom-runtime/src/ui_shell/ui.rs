//! A rectangle that is filled from the top down.
use super::hits::Widget;
use super::{
    vec2, Color32, Context, DragAndDrop, Id, InputState, LayerId, Mark, Memory, PointerButton,
    Pos2, Rect, Vec2,
};
use std::any::Any;
use std::rc::Rc;

/// What a place looks at. One that can be clicked or dragged can have the keyboard too.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Sense {
    pub click: bool,
    pub drag: bool,
}

impl Sense {
    pub(crate) const fn hover() -> Self {
        Self {
            click: false,
            drag: false,
        }
    }

    pub(crate) const fn click() -> Self {
        Self {
            click: true,
            drag: false,
        }
    }

    /// It is dragged once that is no click any more.
    pub(crate) const fn click_and_drag() -> Self {
        Self {
            click: true,
            drag: true,
        }
    }

    pub(crate) const fn interactive(self) -> bool {
        self.click || self.drag
    }
}

impl std::ops::BitOr for Sense {
    type Output = Self;
    fn bitor(self, other: Self) -> Self {
        Self {
            click: self.click | other.click,
            drag: self.drag | other.drag,
        }
    }
}

/// What happened to a place in this frame.
#[derive(Clone)]
pub(crate) struct Response {
    pub ctx: Context,
    pub id: Id,
    pub layer_id: LayerId,
    pub(super) under: bool,
    pub(super) hovered: bool,
    pub(super) clicked: bool,
    pub(super) by_key: bool,
    #[cfg(test)]
    pub(super) pressed: bool,
    pub(super) dragged: bool,
    pub(super) drag_started: bool,
    pub(super) drag_stopped: bool,
    pub(super) at: Option<Pos2>,
}

impl Response {
    /// By the left button, or the space or Enter key.
    pub(crate) fn clicked(&self) -> bool {
        self.by_key || self.clicked_by(PointerButton::Primary)
    }

    pub(crate) fn clicked_by(&self, button: PointerButton) -> bool {
        self.clicked && self.ctx.input(|i| i.pointer.button_clicked(button))
    }

    /// It would get a click, and nothing else is held.
    pub(crate) fn hovered(&self) -> bool {
        self.hovered
    }

    /// Nothing covers it there, whatever is held.
    pub(crate) fn contains_pointer(&self) -> bool {
        self.under
    }

    pub(crate) fn dragged_by(&self, button: PointerButton) -> bool {
        self.dragged && self.ctx.input(|i| i.pointer.button_down(button))
    }

    pub(crate) fn drag_started_by(&self, button: PointerButton) -> bool {
        self.drag_started && self.ctx.input(|i| i.pointer.button_down(button))
    }

    pub(crate) fn drag_stopped_by(&self, button: PointerButton) -> bool {
        self.drag_stopped && self.ctx.input(|i| i.pointer.button_released(button))
    }

    /// Where the pointer is that holds it, clicked it or let it go.
    pub(crate) fn interact_pointer_pos(&self) -> Option<Pos2> {
        self.at
    }

    pub(crate) fn hover_pos(&self) -> Option<Pos2> {
        self.ctx.pointer_latest_pos().filter(|_| self.hovered)
    }

    /// And the window has the keyboard.
    pub(crate) fn has_focus(&self) -> bool {
        self.ctx.input(|i| i.focused) && self.ctx.memory(|m| m.has_focus(self.id))
    }

    pub(crate) fn request_focus(&self) {
        self.ctx.memory_mut(|m| m.request_focus(self.id));
    }

    pub(crate) fn surrender_focus(&self) {
        self.ctx.memory_mut(|m| m.surrender_focus(self.id));
    }

    /// What is held over this one.
    pub(crate) fn dnd_hover_payload<T: Any>(&self) -> Option<Rc<T>> {
        let over = self.under.then_some(&self.ctx);
        over.and_then(DragAndDrop::payload)
    }

    /// What was let go over this one.
    pub(crate) fn dnd_release_payload<T: Any>(&self) -> Option<Rc<T>> {
        let here = self.under && self.ctx.input(|i| i.pointer.any_released());
        here.then_some(&self.ctx)
            .and_then(DragAndDrop::take_payload)
    }
}

pub(crate) struct Ui {
    ctx: Context,
    id: Id,
    /// Of this one alone; what it holds is counted from it.
    own: Id,
    count: u64,
    layer: LayerId,
    clip: Rect,
    max: Rect,
    /// What was taken of it.
    pub(super) used: Rect,
    /// Where the next thing goes.
    y: f32,
    pub item_spacing: Vec2,
}

impl Ui {
    pub(crate) fn new(ctx: Context, id: Id, layer: LayerId, max: Rect) -> Self {
        Self {
            ctx,
            id,
            own: id,
            count: 0,
            layer,
            clip: max,
            max,
            used: Rect::NOTHING,
            y: max.min.y,
            item_spacing: vec2(8.0, 6.0),
        }
    }

    /// One for a part of this one; it takes no room here.
    pub(crate) fn new_child(&mut self, max: Rect) -> Self {
        let id = self.id.with("child");
        Self {
            ctx: self.ctx.clone(),
            id,
            own: self.next_id().with(id),
            count: 0,
            layer: self.layer,
            clip: self.clip,
            max,
            used: Rect::NOTHING,
            y: max.min.y,
            item_spacing: self.item_spacing,
        }
    }

    /// The same in every frame as long as what comes before is.
    fn next_id(&mut self) -> Id {
        self.count += 1;
        self.own.with(self.count)
    }

    pub(crate) fn ctx(&self) -> &Context {
        &self.ctx
    }

    pub(crate) fn id(&self) -> Id {
        self.id
    }

    pub(crate) fn layer_id(&self) -> LayerId {
        self.layer
    }

    pub(crate) fn max_rect(&self) -> Rect {
        self.max
    }

    /// What is drawn outside of it is not seen.
    pub(crate) fn clip_rect(&self) -> Rect {
        self.clip
    }

    pub(crate) fn set_clip_rect(&mut self, clip: Rect) {
        self.clip = clip;
    }

    pub(crate) fn input<R>(&self, read: impl FnOnce(&InputState) -> R) -> R {
        self.ctx.input(read)
    }

    pub(crate) fn input_mut<R>(&self, change: impl FnOnce(&mut InputState) -> R) -> R {
        self.ctx.input_mut(change)
    }

    pub(crate) fn memory_mut<R>(&self, change: impl FnOnce(&mut Memory) -> R) -> R {
        self.ctx.memory_mut(change)
    }

    /// What is free: nothing in height once it is full.
    pub(crate) fn available_rect_before_wrap(&self) -> Rect {
        let Rect { min, max } = self.max;
        let max = max.max(super::pos2(min.x, self.y));
        Rect::from_min_max(super::pos2(min.x, self.y), max)
    }

    pub(crate) fn available_size(&self) -> Vec2 {
        self.available_rect_before_wrap().size()
    }

    pub(crate) fn available_width(&self) -> f32 {
        self.available_size().x
    }

    pub(crate) fn available_height(&self) -> f32 {
        self.available_size().y
    }

    pub(crate) fn add_space(&mut self, height: f32) {
        self.y += height;
    }

    /// Takes the room down to the end of `rect`.
    pub(crate) fn advance_cursor_after_rect(&mut self, rect: Rect) -> Id {
        let rect = rect.round_ui();
        self.max = self.max.union(rect);
        self.used = self.used.union(rect);
        self.y = rect.max.y + self.item_spacing.y;
        self.next_id()
    }

    pub(crate) fn allocate_space(&mut self, size: Vec2) -> (Id, Rect) {
        let rect = Rect::from_min_size(self.available_rect_before_wrap().min, size).round_ui();
        (self.advance_cursor_after_rect(rect), rect)
    }

    pub(crate) fn allocate_exact_size(&mut self, size: Vec2, sense: Sense) -> (Rect, Response) {
        let (id, rect) = self.allocate_space(size);
        (rect, self.interact(rect, id, sense))
    }

    pub(crate) fn allocate_rect(&mut self, rect: Rect, sense: Sense) -> Response {
        let rect = rect.round_ui();
        let id = self.advance_cursor_after_rect(rect);
        self.interact(rect, id, sense)
    }

    /// Looks at a place, which takes no room.
    pub(crate) fn interact(&self, rect: Rect, id: Id, sense: Sense) -> Response {
        self.interact_if(true, rect, id, sense)
    }

    /// The same; not `enabled`, it only covers what is behind it.
    pub(crate) fn interact_if(&self, enabled: bool, rect: Rect, id: Id, sense: Sense) -> Response {
        self.ctx.add(Widget {
            id,
            layer: self.layer,
            rect,
            seen: self.clip.intersect(rect),
            sense,
            enabled,
        })
    }

    /// What `draw` takes, with `margin` and `fill` around it.
    pub(crate) fn framed(&mut self, fill: Color32, margin: Vec2, draw: impl FnOnce(&mut Self)) {
        let since = self.ctx.painted();
        let room = self.available_rect_before_wrap().shrink2(margin);
        let mut inside = self.new_child(room);
        draw(&mut inside);
        let taken = inside.used.union(Rect::from_min_size(room.min, Vec2::ZERO));
        let all = taken.expand2(margin);
        self.paint_under(since, Mark::plain(all, fill));
        self.allocate_rect(all, Sense::hover());
    }

    /// Draws on this one's layer, where it can be seen.
    pub(crate) fn paint(&self, mark: Mark) {
        self.paint_under(self.ctx.painted(), mark);
    }

    /// The same under what was drawn since [`Context::painted`] gave `since`.
    pub(crate) fn paint_under(&self, since: usize, mark: Mark) {
        let clip = mark.clip.intersect(self.clip);
        self.ctx.paint(since, self.layer, Mark { clip, ..mark });
    }
}
