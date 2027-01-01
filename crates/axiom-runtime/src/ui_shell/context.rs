//! One window's interface, frame by frame.
use super::hits::{Hits, Interaction, Widget, Widgets};
use super::{
    CursorIcon, Id, InputState, Key, LayerId, Mark, Memory, Modifiers, Order, Pos2, RawInput, Rect,
    Response, Sense, Ui,
};
use std::any::Any;
use std::cell::{Ref, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Duration;

/// Where the input method shows what it composes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Ime {
    pub rect: Rect,
    pub cursor_rect: Rect,
}

/// What a frame is for the window.
#[derive(Debug, Default)]
pub(crate) struct Output {
    pub cursor_icon: CursorIcon,
    /// For the clipboard.
    pub copied: Option<String>,
    /// Something takes text.
    pub ime: Option<Ime>,
    /// From below.
    pub marks: Vec<Mark>,
    pub pixels_per_point: f32,
}

#[derive(Default)]
struct State {
    input: InputState,
    memory: Memory,
    /// Of the last frame, and of this one.
    before: Widgets,
    now: Widgets,
    hits: Hits,
    interaction: Interaction,
    output: Output,
    marks: Vec<(LayerId, Mark)>,
    kept: HashMap<Id, Box<dyn Any>>,
    /// What is dragged from one place to another.
    payload: Option<Rc<dyn Any>>,
    frame: u64,
    /// How much larger than usual everything is.
    zoom: f32,
    /// Something of the interface lies on the whole window, and did in the last frame.
    covered: bool,
    was_covered: bool,
    /// Who asked for another frame.
    #[cfg(test)]
    asked: Vec<&'static std::panic::Location<'static>>,
    /// The next frame is to follow at once, and the one after it.
    follow: bool,
    follow_twice: bool,
}

impl State {
    fn request_repaint(&mut self) {
        (self.follow, self.follow_twice) = (true, true);
    }
}

/// Clones are the same one.
#[derive(Clone)]
pub(crate) struct Context(Rc<RefCell<State>>);

impl Default for Context {
    fn default() -> Self {
        Self(Rc::new(RefCell::new(State {
            follow_twice: true,
            zoom: 1.0,
            ..State::default()
        })))
    }
}

impl Context {
    pub(crate) fn run(&self, raw: RawInput, draw: impl FnOnce(&Self)) -> Output {
        self.begin(raw);
        draw(self);
        self.end()
    }

    fn begin(&self, raw: RawInput) {
        let state = &mut *self.0.borrow_mut();
        let follows = std::mem::replace(&mut state.follow, state.follow_twice);
        state.follow_twice = false;
        #[cfg(test)]
        state.asked.clear();
        state.memory.begin(&raw.events);
        state.input.begin(raw, follows);
        // What a press means goes by what was there when it was made.
        let layers = || state.memory.layer_ids();
        let rank = |layer: LayerId| {
            let at = layers().position(|l| l == layer).map_or(-1, |at| at as i64);
            (layer.order as i64) << 32 | (at + 1)
        };
        let at = state.input.pointer.interact_pos();
        state.hits.find(&state.before, at, rank);
        let interaction = &mut state.interaction;
        interaction.update(&state.before, &state.hits, &state.input);
        let all = state.input.screen_rect;
        state.memory.place(LayerId::background(), all, true);
        if state.payload.is_some() && state.input.consume_key(Modifiers::NONE, Key::Escape) {
            state.payload = None;
        }
    }

    fn end(&self) -> Output {
        let state = &mut *self.0.borrow_mut();
        if state.payload.is_some() {
            if state.input.pointer.any_released() {
                state.payload = None;
            } else if state.output.cursor_icon == CursorIcon::Default {
                state.output.cursor_icon = CursorIcon::Grabbing;
            }
        }
        state.frame += 1;
        state.was_covered = std::mem::take(&mut state.covered);
        let mut pressed = |key| state.input.consume_key(Modifiers::COMMAND, key);
        let by = if pressed(Key::Num0) {
            None
        } else {
            // + is = with Shift on most keyboards.
            let in_ = pressed(Key::Plus) | pressed(Key::Equals);
            Some(f32::from(u8::from(in_)) - f32::from(u8::from(pressed(Key::Minus))))
        };
        state.zoom = by.map_or(1.0, |by| {
            ((state.zoom * 10.0 + by).round() / 10.0).clamp(0.2, 5.0)
        });
        state.memory.end(&state.now);
        let mut output = std::mem::take(&mut state.output);
        output.pixels_per_point = state.input.pixels_per_point;
        // In the order of the layers; one without a place of its own is over those that have one.
        let layers = || state.memory.layer_ids();
        (state.marks).sort_by_key(|(layer, _)| {
            let at = layers().position(|l| l == *layer);
            (layer.order, at.unwrap_or(usize::MAX))
        });
        output
            .marks
            .extend(state.marks.drain(..).map(|(_, mark)| mark));
        std::mem::swap(&mut state.before, &mut state.now);
        state.now.clear();
        if state.input.goes_on() {
            state.request_repaint();
        }
        output
    }

    pub(crate) fn input<R>(&self, read: impl FnOnce(&InputState) -> R) -> R {
        read(&self.0.borrow().input)
    }

    pub(crate) fn input_mut<R>(&self, change: impl FnOnce(&mut InputState) -> R) -> R {
        change(&mut self.0.borrow_mut().input)
    }

    pub(crate) fn memory<R>(&self, read: impl FnOnce(&Memory) -> R) -> R {
        read(&self.0.borrow().memory)
    }

    pub(crate) fn memory_mut<R>(&self, change: impl FnOnce(&mut Memory) -> R) -> R {
        change(&mut self.0.borrow_mut().memory)
    }

    /// Something for a later frame, under a name.
    pub(crate) fn keep<T: 'static>(&self, id: Id, value: T) {
        self.0.borrow_mut().kept.insert(id, Box::new(value));
    }

    pub(crate) fn kept<T: Clone + 'static>(&self, id: Id) -> Option<T> {
        self.0.borrow().kept.get(&id)?.downcast_ref().cloned()
    }

    pub(crate) fn take_kept<T: 'static>(&self, id: Id) -> Option<T> {
        let value = self.0.borrow_mut().kept.remove(&id)?;
        value.downcast().ok().map(|value| *value)
    }

    pub(crate) fn screen_rect(&self) -> Rect {
        self.input(|i| i.screen_rect)
    }

    pub(crate) fn pixels_per_point(&self) -> f32 {
        self.input(|i| i.pixels_per_point)
    }

    /// How many frames there were.
    pub(crate) fn cumulative_pass_nr(&self) -> u64 {
        self.0.borrow().frame
    }

    /// Another frame is to follow at once.
    #[track_caller]
    pub(crate) fn request_repaint(&self) {
        let state = &mut *self.0.borrow_mut();
        #[cfg(test)]
        state.asked.push(std::panic::Location::caller());
        state.request_repaint();
    }

    pub(crate) fn request_repaint_after(&self, after: Duration) {
        if after.is_zero() {
            self.request_repaint();
        } else if after <= Duration::from_secs_f32(self.input(|i| i.predicted_dt)) {
            self.0.borrow_mut().follow = true;
        }
    }

    /// The files that asked for another frame in the last one.
    #[cfg(test)]
    pub(crate) fn repaint_causes(&self) -> Vec<&'static str> {
        self.0.borrow().asked.iter().map(|c| c.file()).collect()
    }

    pub(crate) fn set_cursor_icon(&self, icon: CursorIcon) {
        self.0.borrow_mut().output.cursor_icon = icon;
    }

    pub(crate) fn copy_text(&self, text: String) {
        self.0.borrow_mut().output.copied = Some(text);
    }

    pub(crate) fn set_ime(&self, ime: Ime) {
        self.0.borrow_mut().output.ime = Some(ime);
    }

    pub(crate) fn pointer_latest_pos(&self) -> Option<Pos2> {
        self.input(|i| i.pointer.latest_pos())
    }

    /// A button went down on something here.
    pub(crate) fn is_using_pointer(&self) -> bool {
        self.0.borrow().interaction.is_using_pointer()
    }

    pub(crate) fn layer_id_at(&self, pos: Pos2) -> Option<LayerId> {
        self.memory(|m| m.layer_id_at(pos))
    }

    pub(crate) fn move_to_top(&self, layer: LayerId) {
        self.memory_mut(|m| m.move_to_top(layer));
    }

    /// How much was drawn in this frame so far.
    pub(crate) fn painted(&self) -> usize {
        self.0.borrow().marks.len()
    }

    /// Draws under what was drawn on the layer since [`Self::painted`] gave `since`.
    pub(crate) fn paint(&self, since: usize, layer: LayerId, mark: Mark) {
        if mark.clip.is_positive() && mark.rect.is_positive() {
            self.0.borrow_mut().marks.insert(since, (layer, mark));
        }
    }

    /// Ctrl with + and - makes everything larger and smaller, with 0 as usual.
    pub(crate) fn zoom(&self) -> f32 {
        self.0.borrow().zoom
    }

    /// The interface lies on the whole window: there is no game to press on beside it.
    pub(crate) fn cover(&self) {
        self.0.borrow_mut().covered = true;
    }

    /// What the pointer does now is not for what is behind the interface.
    pub(crate) fn wants_pointer_input(&self) -> bool {
        let at = self.input(|i| i.pointer.interact_pos().filter(|_| !i.pointer.any_down()));
        let layer = at.and_then(|at| self.layer_id_at(at));
        let covered = self.0.borrow().was_covered;
        self.is_using_pointer() || layer.is_some_and(|l| covered || l.order != Order::Background)
    }

    pub(crate) fn wants_keyboard_input(&self) -> bool {
        self.memory(|m| m.focused().is_some())
    }

    /// A surface of its own over others, at `rect`. A press on it brings it to the top, and if it
    /// is `solid` it does not go through to what is behind.
    pub(crate) fn area<R>(
        &self,
        layer: LayerId,
        rect: Rect,
        solid: bool,
        draw: impl FnOnce(&mut Ui) -> R,
    ) -> R {
        let sense = if solid {
            Sense::click()
        } else {
            Sense::hover()
        };
        let screen = self.screen_rect();
        let under = self.add(Widget {
            id: layer.id.with("move"),
            layer,
            rect,
            seen: rect.intersect(screen),
            sense,
            enabled: true,
        });
        let press = self.input(|i| {
            let at = i.pointer.interact_pos();
            at.filter(|_| i.pointer.any_pressed())
        });
        let on_it = press.is_some_and(|at| self.layer_id_at(at) == Some(layer));
        if under.clicked() || on_it || !self.memory(|m| m.was_drawn(layer)) {
            self.move_to_top(layer);
            self.request_repaint();
        }
        let mut ui = Ui::new(self.clone(), layer.id, layer, rect);
        ui.set_clip_rect(screen);
        let result = draw(&mut ui);
        self.memory_mut(|m| m.place(layer, rect, solid));
        result
    }

    /// What the pointer and the keyboard do with a widget, which is there from now on.
    pub(super) fn add(&self, widget: Widget) -> Response {
        let state = &mut *self.0.borrow_mut();
        let Widget {
            id, sense, enabled, ..
        } = widget;
        state.now.add(widget);
        if enabled && sense.interactive() {
            state.memory.offer_focus(id);
        } else {
            state.memory.surrender_focus(id);
        }
        let (input, act) = (&state.input, &state.interaction);
        let pointer = &input.pointer;
        let released = pointer.any_released();
        let key = input.key_pressed(Key::Space) || input.key_pressed(Key::Enter);
        let meant = act.clicked == Some(id);
        let pressed = act.is_pressed(id) && !released;
        let drag_stopped = enabled && act.drag_stopped == Some(id);
        let busy = pressed || meant || drag_stopped;
        // While something else is held, nothing lights up.
        let hovered = enabled && act.hovered.contains(&id) && (busy || !pointer.any_down());
        let response = Response {
            ctx: self.clone(),
            id,
            layer_id: widget.layer,
            under: act.under.contains(&id),
            hovered,
            clicked: enabled && sense.click && meant && pointer.any_click(),
            by_key: enabled && sense.click && state.memory.has_focus(id) && key,
            #[cfg(test)]
            pressed,
            dragged: enabled && act.dragged == Some(id) && !released,
            drag_started: enabled && act.drag_started == Some(id),
            drag_stopped,
            at: pointer.interact_pos().filter(|_| busy),
        };
        if pointer.any_pressed() && !hovered {
            state.memory.surrender_focus(id);
        }
        response
    }

    pub(super) fn payload(&self) -> Ref<'_, Option<Rc<dyn Any>>> {
        Ref::map(self.0.borrow(), |state| &state.payload)
    }

    fn set_payload(&self, payload: Option<Rc<dyn Any>>) {
        self.0.borrow_mut().payload = payload;
    }
}

/// What is dragged from one place to another: until the button is let go, or Escape.
pub(crate) struct DragAndDrop;

impl DragAndDrop {
    pub(crate) fn set_payload<T: Any>(ctx: &Context, payload: T) {
        ctx.set_payload(Some(Rc::new(payload)));
    }

    pub(crate) fn clear_payload(ctx: &Context) {
        ctx.set_payload(None);
    }

    pub(crate) fn has_any_payload(ctx: &Context) -> bool {
        ctx.payload().is_some()
    }

    pub(crate) fn payload<T: Any>(ctx: &Context) -> Option<Rc<T>> {
        ctx.payload().clone()?.downcast().ok()
    }

    /// And nobody else gets it.
    pub(crate) fn take_payload<T: Any>(ctx: &Context) -> Option<Rc<T>> {
        let payload = Self::payload(ctx)?;
        Self::clear_payload(ctx);
        Some(payload)
    }
}
