//! The controls most panels have: their line in the document, and the values it reads.
use super::bars::{hex, Values};
use super::icons::Icon;
use super::{panel, theme};

/// A control of a panel, by its ID. Its action has the same name, its values start with it.
pub(super) struct Control {
    pub id: &'static str,
    ink: &'static str,
    back: &'static str,
    off: &'static str,
    why: &'static str,
}

/// [`Control`] of a literal ID.
macro_rules! control {
    ($id:literal) => {
        $crate::editor::parts::Control::new(
            $id,
            [
                concat!($id, "_ink"),
                concat!($id, "_back"),
                concat!($id, "_off"),
                concat!($id, "_why"),
            ],
        )
    };
}
pub(super) use control;

/// What every button of a panel looks like.
pub(super) const BUTTON: &str = "h=24 radius=5 font=12.5 weight=400";

impl Control {
    pub(super) const fn new(id: &'static str, [ink, back, off, why]: [&'static str; 4]) -> Self {
        Self {
            id,
            ink,
            back,
            off,
            why,
        }
    }

    /// A button. `text`: `"in quotes"`, or `@value`; `more`: other properties.
    pub(super) fn button(&self, text: &str, more: &str) -> String {
        let Self {
            id, ink, off, why, ..
        } = self;
        let (back, edge) = (hex(theme::CONTROL), hex(theme::BORDER));
        format!(
            "Button #{id} {text} {BUTTON} bg={back} border={edge} color=@{ink} icon_tint=@{ink} \
             disabled=@{off} disabled_tooltip=@{why} {more} -> {id}\n"
        )
    }

    /// A button that is on or off.
    pub(super) fn toggle(&self, text: &str, more: &str) -> String {
        let Self { id, ink, back, .. } = self;
        format!(
            "Button #{id} {text} {BUTTON} bg=@{back} border=@{back} color=@{ink} {more} -> {id}\n"
        )
    }

    /// Of a [`Self::button`]: why it cannot be used, if so.
    pub(super) fn blocked(&self, v: &mut Values, why: Option<&str>) {
        let ink = if why.is_some() {
            theme::MUTED.gamma_multiply(0.6)
        } else {
            theme::TEXT
        };
        v.ink(self.ink, ink);
        v.flag(self.off, why.is_some());
        v.text(self.why, why.unwrap_or_default());
    }

    /// Of a [`Self::toggle`].
    pub(super) fn on(&self, v: &mut Values, on: bool) {
        let [ink, back] = if on {
            [theme::ACCENT, theme::ACCENT_SOFT]
        } else {
            [theme::TEXT, theme::SURFACE]
        };
        v.ink(self.ink, ink);
        v.ink(self.back, back);
    }
}

/// The properties of a button that opens a menu.
pub(super) fn opens(scale: f32) -> String {
    panel::icon(Icon::ChevronDown, 14.0, scale)
}

/// A text field without its `<->`.
pub(super) const FIELD: &str = "h=24 font=12.5";
