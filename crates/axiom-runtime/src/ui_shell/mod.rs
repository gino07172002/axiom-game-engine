//! What the editor needs under its Axiom UI panels: input state, layers over each other, who is
//! under the pointer and who has the keyboard, and the panels' pictures on the window. It draws
//! no text and has no controls; those are Axiom UI's.
//!
//! The names and the rules (when a press becomes a click or a drag, which of two things near the
//! pointer gets it, how Tab moves) are those of egui 0.31 (MIT OR Apache-2.0), which the editor
//! was built on. They were compared frame by frame on random screens; `tests.rs` has the results.

mod color;
mod context;
mod geom;
mod hits;
mod input;
mod keys;
mod memory;
mod quads;
mod ui;
mod window;

#[cfg(test)]
mod tests;

pub(crate) use color::{
    gamma_u8_from_linear_f32, hsv_from_rgb, linear_f32_from_gamma_u8, Color32, Stroke,
};
pub(crate) use context::{Context, DragAndDrop, Ime, Output};
pub(crate) use geom::{pos2, vec2, Align2, Pos2, Rect, Rot2, Vec2};
pub(crate) use input::{
    CursorIcon, Event, EventFilter, ImeEvent, InputState, Modifiers, MouseWheelUnit, PointerButton,
    RawInput, LINE,
};
pub(crate) use keys::Key;
pub(crate) use memory::Memory;
pub(crate) use quads::{Mark, Quads, TextureId};
pub(crate) use ui::{Response, Sense, Ui};
pub(crate) use window::Bridge;

use std::hash::{Hash, Hasher};

/// The name of a part of the interface, the same in every frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(crate) struct Id(u64);

impl Id {
    pub(crate) const NULL: Self = Self(u64::MAX);

    pub(crate) fn new(of: impl Hash) -> Self {
        let mut hasher = std::hash::DefaultHasher::new();
        of.hash(&mut hasher);
        Self(hasher.finish())
    }

    pub(crate) fn with(self, of: impl Hash) -> Self {
        Self::new((self.0, of))
    }
}

/// What lies over what, from below.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(crate) enum Order {
    Background,
    Middle,
    Foreground,
    Tooltip,
}

/// A surface over others; among those of one order the one used last is on top.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct LayerId {
    pub order: Order,
    pub id: Id,
}

impl LayerId {
    pub(crate) fn new(order: Order, id: Id) -> Self {
        Self { order, id }
    }

    pub(crate) fn background() -> Self {
        Self::new(Order::Background, Id::new("background"))
    }
}
