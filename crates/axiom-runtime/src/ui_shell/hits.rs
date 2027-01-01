//! Which of the things of the last frame the pointer means, and what a press on it became.
use super::input::Press;
use super::{Id, InputState, Key, LayerId, Pos2, Rect, Sense};
use std::collections::HashMap;

/// A thing this near to the pointer can still be meant.
const REACH: f32 = 5.0;

/// A place that looks at the pointer, or only lies over others.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Widget {
    pub id: Id,
    pub layer: LayerId,
    pub rect: Rect,
    /// The part of it that can be seen.
    pub seen: Rect,
    pub sense: Sense,
    pub enabled: bool,
}

/// The widgets of a frame, those drawn later over those before in the same layer.
#[derive(Debug, Default)]
pub(super) struct Widgets {
    list: Vec<Widget>,
    at: HashMap<Id, usize>,
}

impl Widgets {
    pub(super) fn clear(&mut self) {
        self.list.clear();
        self.at.clear();
    }

    /// The same one again only adds to what it looks at.
    pub(super) fn add(&mut self, widget: Widget) {
        if let Some(&at) = self.at.get(&widget.id) {
            let known = &mut self.list[at];
            debug_assert_eq!(known.layer, widget.layer, "one widget in two layers");
            (known.rect, known.seen) = (widget.rect, widget.seen);
            known.sense = known.sense | widget.sense;
            known.enabled |= widget.enabled;
            return;
        }
        self.at.insert(widget.id, self.list.len());
        self.list.push(widget);
    }

    fn get(&self, id: Id) -> Option<&Widget> {
        self.at.get(&id).map(|&at| &self.list[at])
    }

    /// Where a widget is that can have the keyboard.
    pub(super) fn focusable(&self, id: Id) -> Option<Rect> {
        let widget = self.get(id)?;
        widget.sense.interactive().then_some(widget.rect)
    }
}

/// What is under the pointer.
#[derive(Debug, Default)]
pub(super) struct Hits {
    /// Within reach, from below.
    close: Vec<Widget>,
    /// The one a click is for, and the one a drag is for.
    click: Option<Widget>,
    drag: Option<Widget>,
}

/// The nearest of those within `reach`; the one on top if two are as near.
fn nearest<'a>(of: impl Iterator<Item = &'a Widget>, pos: Pos2, reach: f32) -> Option<Widget> {
    let mut best: Option<Widget> = None;
    let mut off = reach * reach;
    for widget in of {
        let here = widget.seen.distance_sq_to_pos(pos);
        let thin = |b: Widget| here == off && is_thin_beside(b.seen, widget.seen);
        if here <= off && !best.is_some_and(thin) {
            (best, off) = (Some(*widget), here);
        }
    }
    best
}

/// `back` is a narrow thing, such as an edge to pull, that `front` lies over in part: without
/// this it could hardly be hit.
fn is_thin_beside(back: Rect, front: Rect) -> bool {
    let narrow = |r: Rect| r.width().min(r.height());
    !front.contains_rect(back) && narrow(back) <= 0.5 * narrow(front) && narrow(back) <= 16.0
}

impl Hits {
    /// `rank`: how high a layer lies.
    pub(super) fn find(&mut self, all: &Widgets, pos: Option<Pos2>, rank: impl Fn(LayerId) -> i64) {
        self.close.clear();
        (self.click, self.drag) = (None, None);
        let Some(pos) = pos else { return };
        let near = |w: &&Widget| w.seen.distance_sq_to_pos(pos) <= REACH * REACH;
        self.close.extend(all.list.iter().filter(near));
        self.close.sort_by_key(|w| (rank(w.layer), w.layer.id));
        // What lies behind a thing that covers all within reach is not meant.
        let covers = |w: &Widget| w.seen.shrink(REACH).contains(pos);
        if let Some(from) = self.close.iter().rposition(covers) {
            let layer = self.close[from].layer;
            let first = self.close.iter().position(|w| w.layer == layer);
            self.close.drain(..first.unwrap_or(from));
        }
        for widget in &mut self.close {
            if !widget.enabled {
                widget.sense = Sense::hover();
            }
        }
        // Nor one that another layer covers.
        let mut at = 0;
        while at < self.close.len() {
            let this = self.close[at];
            let over = |w: &Widget| w.layer != this.layer && w.seen.contains_rect(this.seen);
            if self.close[at + 1..].iter().any(over) {
                self.close.remove(at);
            } else {
                at += 1;
            }
        }
        (self.click, self.drag) = self.meant(pos);
    }

    fn meant(&self, pos: Pos2) -> (Option<Widget>, Option<Widget>) {
        let clicks = || self.close.iter().filter(|w| w.sense.click);
        let drags = || self.close.iter().filter(|w| w.sense.drag);
        match (nearest(clicks(), pos, 0.0), nearest(drags(), pos, 0.0)) {
            (None, None) => {
                let any = self.close.iter().filter(|w| w.sense.interactive());
                let near = nearest(any, pos, f32::INFINITY);
                (
                    near.filter(|w| w.sense.click),
                    near.filter(|w| w.sense.drag),
                )
            }
            // On something to drag: a small thing on it is meant rather than it.
            (None, Some(drag)) => {
                let on_it = |w: &Widget| drag.seen.contains_rect(w.seen);
                if let Some(click) = nearest(clicks(), pos, f32::INFINITY) {
                    return match (on_it(&click), click.sense.drag) {
                        (true, true) => (Some(click), Some(click)),
                        (true, false) => (Some(click), Some(drag)),
                        (false, _) => (None, Some(drag)),
                    };
                }
                let others = drags().filter(|w| w.id != drag.id);
                let small = nearest(others, pos, f32::INFINITY).filter(on_it);
                (None, small.or(Some(drag)))
            }
            (Some(click), None) => (Some(click), None),
            (Some(click), Some(drag)) => {
                let at = |w: Widget| self.close.iter().position(|c| *c == w);
                if at(drag) < at(click) {
                    let drag = if click.sense.drag { click } else { drag };
                    (Some(click), Some(drag))
                } else {
                    (Some(drag).filter(|w| w.sense.click), Some(drag))
                }
            }
        }
    }
}

/// What the pointer does with the widgets.
#[derive(Debug, Default)]
pub(super) struct Interaction {
    /// A button went down on it, which may become a click, or a drag.
    may_click: Option<Id>,
    may_drag: Option<Id>,
    pub clicked: Option<Id>,
    pub dragged: Option<Id>,
    pub drag_started: Option<Id>,
    pub drag_stopped: Option<Id>,
    /// Those under the pointer that nothing covers.
    pub under: Vec<Id>,
    /// Those to light up.
    pub hovered: Vec<Id>,
}

impl Interaction {
    pub(super) fn is_pressed(&self, id: Id) -> bool {
        self.may_click == Some(id) || self.may_drag == Some(id)
    }

    pub(super) fn is_using_pointer(&self) -> bool {
        self.may_click.is_some() || self.may_drag.is_some()
    }

    pub(super) fn update(&mut self, widgets: &Widgets, hits: &Hits, input: &InputState) {
        let before = self.dragged;
        let pointer = &input.pointer;
        let there = |id: Option<Id>| id.and_then(|id| widgets.get(id));
        self.may_click = there(self.may_click).map(|w| w.id);
        self.clicked = None;
        if input.key_pressed(Key::Escape) {
            (self.dragged, self.may_drag) = (None, None);
        }
        for press in &pointer.presses {
            match press {
                Press::Down(_) => {
                    self.may_click = self.may_click.or(hits.click.map(|w| w.id));
                    self.may_drag = self.may_drag.or(hits.drag.map(|w| w.id));
                }
                Press::Up(_, click) => {
                    if click.is_some() && !pointer.is_decidedly_dragging() {
                        self.clicked = there(self.may_click).map(|w| w.id).or(self.clicked);
                    }
                    (self.may_click, self.may_drag, self.dragged) = (None, None, None);
                }
            }
        }
        if self.dragged.is_none() {
            // What can be clicked too is dragged once it is no click.
            let drags = |w: &&Widget| {
                w.enabled && w.sense.drag && (!w.sense.click || pointer.is_decidedly_dragging())
            };
            self.dragged = there(self.may_drag).filter(drags).map(|w| w.id);
        }
        if !pointer.could_any_button_be_click() {
            self.may_click = None;
        }
        if !pointer.any_down() || pointer.latest_pos().is_none() {
            (self.may_click, self.may_drag) = (None, None);
        }
        let changed = self.dragged != before;
        self.drag_stopped = before.filter(|_| changed);
        self.drag_started = self.dragged.filter(|_| changed);

        self.under.clear();
        self.hovered.clear();
        let meant = || hits.click.iter().chain(&hits.drag);
        self.under.extend(meant().map(|w| w.id));
        let at = pointer.interact_pos();
        let under = |w: &&Widget| at.is_some_and(|at| w.seen.contains(at));
        self.under
            .extend(hits.close.iter().filter(under).map(|w| w.id));
        if self.clicked.is_some() || self.dragged.is_some() {
            self.hovered.extend(self.clicked);
            self.hovered.extend(self.dragged);
            return;
        }
        self.hovered.extend(meant().map(|w| w.id));
        // And what only lies over that.
        let order = |w: &Widget| hits.close.iter().position(|c| c.id == w.id);
        let top = meant().filter_map(order).max().unwrap_or(0);
        let over = hits.close.iter().skip(top).filter(under);
        let plain = over.filter(|w| !w.sense.interactive());
        self.hovered.extend(plain.map(|w| w.id));
    }
}
