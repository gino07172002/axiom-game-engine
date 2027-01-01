//! A rectangle that is filled from the top down.
use super::hits::Widget;
use super::{
    vec2, Context, CursorIcon, DragAndDrop, Id, InputState, LayerId, Mark, Memory, PointerButton,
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

    /// It is dragged as soon as the button goes down.
    pub(crate) const fn drag() -> Self {
        Self {
            click: false,
            drag: true,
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
    pub layer: LayerId,
    pub rect: Rect,
    pub sense: Sense,
    pub enabled: bool,
    pub(super) under: bool,
    pub(super) hovered: bool,
    pub(super) clicked: bool,
    pub(super) by_key: bool,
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

    pub(crate) fn secondary_clicked(&self) -> bool {
        self.clicked_by(PointerButton::Secondary)
    }

    pub(crate) fn double_clicked(&self) -> bool {
        let twice = |i: &InputState| i.pointer.button_double_clicked(PointerButton::Primary);
        self.clicked && self.ctx.input(twice)
    }

    /// It would get a click, and nothing else is held.
    pub(crate) fn hovered(&self) -> bool {
        self.hovered
    }

    /// Nothing covers it there, whatever is held.
    pub(crate) fn contains_pointer(&self) -> bool {
        self.under
    }

    pub(crate) fn is_pointer_button_down_on(&self) -> bool {
        self.pressed
    }

    pub(crate) fn dragged(&self) -> bool {
        self.dragged
    }

    pub(crate) fn dragged_by(&self, button: PointerButton) -> bool {
        self.dragged && self.ctx.input(|i| i.pointer.button_down(button))
    }

    pub(crate) fn drag_started(&self) -> bool {
        self.drag_started
    }

    pub(crate) fn drag_started_by(&self, button: PointerButton) -> bool {
        self.drag_started && self.ctx.input(|i| i.pointer.button_down(button))
    }

    pub(crate) fn drag_stopped(&self) -> bool {
        self.drag_stopped
    }

    pub(crate) fn drag_stopped_by(&self, button: PointerButton) -> bool {
        self.drag_stopped && self.ctx.input(|i| i.pointer.button_released(button))
    }

    pub(crate) fn drag_delta(&self) -> Vec2 {
        if self.dragged {
            self.ctx.input(|i| i.pointer.delta())
        } else {
            Vec2::ZERO
        }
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

    pub(crate) fn gained_focus(&self) -> bool {
        (self.ctx).memory(|m| m.has_focus(self.id) && !m.had_focus(self.id))
    }

    pub(crate) fn lost_focus(&self) -> bool {
        (self.ctx).memory(|m| m.had_focus(self.id) && !m.has_focus(self.id))
    }

    pub(crate) fn request_focus(&self) {
        self.ctx.memory_mut(|m| m.request_focus(self.id));
    }

    pub(crate) fn surrender_focus(&self) {
        self.ctx.memory_mut(|m| m.surrender_focus(self.id));
    }

    /// Dragging this one is dragging `payload`.
    pub(crate) fn dnd_set_drag_payload<T: Any>(&self, payload: T) {
        if self.drag_started {
            DragAndDrop::set_payload(&self.ctx, payload);
        }
        if self.hovered && !self.sense.click {
            self.ctx.set_cursor_icon(CursorIcon::Grab);
        }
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

    pub(crate) fn memory<R>(&self, read: impl FnOnce(&Memory) -> R) -> R {
        self.ctx.memory(read)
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

    /// Takes the room down to the end of `rect`.
    pub(crate) fn advance_cursor_after_rect(&mut self, rect: Rect) -> Id {
        let rect = rect.round_ui();
        self.max = self.max.union(rect);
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

    /// Draws on this one's layer, where it can be seen.
    pub(crate) fn paint(&self, mark: Mark) {
        let clip = mark.clip.intersect(self.clip);
        self.ctx.paint(self.layer, Mark { clip, ..mark });
    }
}
