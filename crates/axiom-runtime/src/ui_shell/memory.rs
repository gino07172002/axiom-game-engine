//! Who has the keyboard, and the order of the layers.
use super::hits::Widgets;
use super::{vec2, Event, EventFilter, Id, Key, LayerId, Pos2, Rect, Vec2};

#[derive(Clone, Copy, Debug, Default, PartialEq)]
enum Turn {
    #[default]
    None,
    Next,
    Previous,
    /// To the nearest one there.
    Towards(Vec2),
}

#[derive(Debug, Default)]
struct Focus {
    now: Option<(Id, EventFilter)>,
    /// Who had it at the end of the last frame.
    before: Option<Id>,
    /// Who gets it when the next frame begins.
    next: Option<Id>,
    turn: Turn,
    /// Whoever asks next gets it.
    give: bool,
    last: Option<Id>,
    /// Who could have it in this frame, as they came.
    known: Vec<Id>,
}

impl Focus {
    fn id(&self) -> Option<Id> {
        self.now.map(|(id, _)| id)
    }

    fn set(&mut self, id: Option<Id>) {
        self.now = id.map(|id| (id, EventFilter::default()));
    }

    fn begin(&mut self, events: &[Event]) {
        self.before = self.id();
        if let Some(id) = self.next.take() {
            self.set(Some(id));
        }
        let filter = self.now.map(|(_, filter)| filter).unwrap_or_default();
        self.turn = Turn::None;
        self.known.clear();
        for event in events {
            let Event::Key {
                key,
                pressed: true,
                modifiers,
                ..
            } = event
            else {
                continue;
            };
            if filter.keeps(*key) {
                continue;
            }
            self.turn = match key {
                Key::ArrowUp => Turn::Towards(vec2(0.0, -1.0)),
                Key::ArrowRight => Turn::Towards(Vec2::X),
                Key::ArrowDown => Turn::Towards(Vec2::Y),
                Key::ArrowLeft => Turn::Towards(vec2(-1.0, 0.0)),
                Key::Tab if modifiers.shift => Turn::Previous,
                Key::Tab => Turn::Next,
                // The filter lets no other key through than Escape.
                _ => {
                    self.now = None;
                    Turn::None
                }
            };
        }
    }

    /// `id` is there and could have it.
    fn offer(&mut self, id: Id) {
        if !self.known.contains(&id) {
            self.known.push(id);
        }
        if self.give && self.before != Some(id) {
            self.set(Some(id));
            self.give = false;
        } else if self.id() == Some(id) {
            match self.turn {
                Turn::Next => {
                    self.now = None;
                    self.give = true;
                    self.turn = Turn::None;
                }
                Turn::Previous => {
                    // In the next frame, so that it learns that it got it.
                    self.next = self.last;
                    self.turn = Turn::None;
                }
                _ => {}
            }
        } else if self.now.is_none() && !self.give {
            match self.turn {
                Turn::Next => {
                    self.set(Some(id));
                    self.turn = Turn::None;
                }
                Turn::Previous => {
                    self.set(self.last);
                    self.turn = Turn::None;
                }
                _ => {}
            }
        }
        self.last = Some(id);
    }

    fn end(&mut self, widgets: &Widgets) {
        if let Turn::Towards(way) = self.turn {
            if let Some(id) = self.towards(way, widgets) {
                self.set(Some(id));
            }
        }
        // It may have been given to one that is drawn from the next frame on.
        let gone = |id: &Id| self.before == Some(*id) && widgets.focusable(*id).is_none();
        if self.id().as_ref().is_some_and(gone) {
            self.now = None;
        }
    }

    /// The one nearest to the focused one within 45° of `way`.
    fn towards(&self, way: Vec2, widgets: &Widgets) -> Option<Id> {
        let now = self.id()?;
        let from = widgets.focusable(now)?;
        // Side by side if they share half of the shorter one.
        let off = |a: [f32; 2], b: [f32; 2]| {
            let shared = a[1].min(b[1]) - a[0].max(b[0]);
            if shared >= 0.5 * (b[1] - b[0]).min(a[1] - a[0]) {
                0.0
            } else {
                0.5 * (a[0] + a[1]) - 0.5 * (b[0] + b[1])
            }
        };
        let mut best = None;
        let mut score = f32::INFINITY;
        for &id in self.known.iter().filter(|id| **id != now) {
            let Some(to) = widgets.focusable(id) else {
                continue;
            };
            let by = vec2(
                off([to.min.x, to.max.x], [from.min.x, from.max.x]),
                off([to.min.y, to.max.y], [from.min.y, from.max.y]),
            );
            let cos = by.normalized().dot(way);
            let far = by.length() / (cos * cos);
            if cos >= 0.5_f32.sqrt() && far < score {
                (best, score) = (Some(id), far);
            }
        }
        best
    }
}

/// A surface, in the list of them from below.
#[derive(Clone, Copy, Debug)]
struct Area {
    layer: LayerId,
    /// Where it was drawn last, if it was.
    rect: Option<Rect>,
    /// The pointer does not go through it.
    solid: bool,
    /// Drawn in the last frame, in this one.
    was: bool,
    is: bool,
    raise: bool,
}

#[derive(Debug, Default)]
pub(crate) struct Memory {
    focus: Focus,
    areas: Vec<Area>,
}

impl Memory {
    pub(super) fn begin(&mut self, events: &[Event]) {
        self.focus.begin(events);
    }

    pub(super) fn end(&mut self, widgets: &Widgets) {
        self.areas.sort_by_key(|a| (a.layer.order, a.raise));
        for area in &mut self.areas {
            (area.was, area.is, area.raise) = (area.is, false, false);
        }
        self.focus.end(widgets);
    }

    pub(super) fn offer_focus(&mut self, id: Id) {
        self.focus.offer(id);
    }

    pub(crate) fn focused(&self) -> Option<Id> {
        self.focus.id()
    }

    pub(crate) fn has_focus(&self, id: Id) -> bool {
        self.focused() == Some(id)
    }

    pub(super) fn had_focus(&self, id: Id) -> bool {
        self.focus.before == Some(id)
    }

    pub(crate) fn request_focus(&mut self, id: Id) {
        self.focus.set(Some(id));
    }

    pub(crate) fn surrender_focus(&mut self, id: Id) {
        if self.has_focus(id) {
            self.focus.now = None;
        }
    }

    /// Which keys `id` keeps, if it has the keyboard for a frame already.
    pub(crate) fn set_focus_lock_filter(&mut self, id: Id, filter: EventFilter) {
        if self.had_focus(id) && self.has_focus(id) {
            self.focus.now = Some((id, filter));
        }
    }

    fn area(&mut self, layer: LayerId) -> &mut Area {
        let at = self.areas.iter().position(|a| a.layer == layer);
        let at = at.unwrap_or_else(|| {
            self.areas.push(Area {
                layer,
                rect: None,
                solid: false,
                was: false,
                is: false,
                raise: false,
            });
            self.areas.len() - 1
        });
        &mut self.areas[at]
    }

    pub(super) fn place(&mut self, layer: LayerId, rect: Rect, solid: bool) {
        let area = self.area(layer);
        (area.rect, area.solid, area.is) = (Some(rect), solid, true);
    }

    /// Over the others of its order, from the next frame on.
    pub(crate) fn move_to_top(&mut self, layer: LayerId) {
        let area = self.area(layer);
        (area.is, area.raise) = (true, true);
    }

    pub(super) fn was_drawn(&self, layer: LayerId) -> bool {
        self.areas.iter().any(|a| a.layer == layer && a.was)
    }

    /// The layers that have a place, from below.
    pub(crate) fn layer_ids(&self) -> impl DoubleEndedIterator<Item = LayerId> + '_ {
        self.areas.iter().map(|a| a.layer)
    }

    /// Where the surface `id` was drawn last.
    pub(crate) fn area_rect(&self, id: Id) -> Option<Rect> {
        self.areas.iter().find(|a| a.layer.id == id)?.rect
    }

    /// The topmost surface there.
    pub(crate) fn layer_id_at(&self, pos: Pos2) -> Option<LayerId> {
        let there =
            |a: &&Area| (a.was || a.is) && a.solid && a.rect.is_some_and(|rect| rect.contains(pos));
        self.areas.iter().rev().find(there).map(|a| a.layer)
    }
}
