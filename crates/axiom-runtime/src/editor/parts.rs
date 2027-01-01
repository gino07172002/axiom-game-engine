//! The controls most panels have: their line in the document, and the values it reads.
use super::bars::{hex, BarRun, Values};
use super::canvas::Key;
use super::icons::Icon;
use super::panel::{self, Panel, PanelItem, PanelMenu, Spec};
use super::{theme, Editor};
use crate::ui_shell;
use crate::ui_shell::{Color32, Ui};
use axiom_ui::TypedValue;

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
    ($id:expr) => {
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
             right_icon_tint=@{ink} disabled=@{off} disabled_tooltip=@{why} {more} -> {id}\n"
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

    /// Of a [`Self::button`] that can always be used.
    pub(super) fn ready(&self, v: &mut Values, ink: Color32) {
        v.ink(self.ink, ink);
        v.flag(self.off, false);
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
    panel::right_icon(Icon::ChevronDown, 14.0, scale)
}

/// A text field without its `<->`.
pub(super) const FIELD: &str = "h=24 font=12.5";

/// The items of a `for` of the document, under `name`. They are made only when `key` is not the
/// one of the last time (kept under `name_key`).
pub(super) fn list(
    v: &mut Values,
    [name, name_key]: [&str; 2],
    key: Key,
    items: impl FnOnce() -> Vec<TypedValue>,
) {
    let key = TypedValue::Int(key.finish() as i64);
    if v.session.state(name_key) != Some(&key) {
        v.session.set_state(name, TypedValue::List(items()));
        v.session.set_state(name_key, key);
    }
}

/// An item of a [`list`].
pub(super) fn record<const N: usize>(fields: [(&str, TypedValue); N]) -> TypedValue {
    let field = |(name, value): (&str, TypedValue)| (name.to_owned(), value);
    TypedValue::Record(fields.into_iter().map(field).collect())
}

pub(super) fn text(value: impl std::fmt::Display) -> TypedValue {
    TypedValue::String(value.to_string())
}

pub(super) fn ink(value: Color32) -> TypedValue {
    TypedValue::Color(super::rows::color(value))
}

/// What was typed into the field `name`, if it is not what the panel wrote there (it keeps that
/// under `shown`).
pub(super) fn typed<'a>(panel: &'a mut Panel, [name, shown]: [&str; 2]) -> Option<&'a str> {
    let session = &*panel.session();
    let text = session.state_str(name)?;
    (session.state_str(shown)? != text).then_some(text)
}

/// The entries of the menu `menu`: what each says and gives, and whether it is the one now.
pub(super) fn choices(
    menu: &'static str,
    choices: &[(String, String)],
    now: impl Fn(&str) -> bool,
) -> Vec<PanelItem> {
    if choices.is_empty() {
        return vec![PanelItem {
            disabled: true,
            ..PanelItem::new("(none)", BarRun::Pick(menu, String::new()))
        }];
    }
    let item = |(label, value): &(String, String)| PanelItem {
        checked: now(value),
        ..PanelItem::new(label, BarRun::Pick(menu, value.clone()))
    };
    choices.iter().map(item).collect()
}

impl Editor {
    /// Shows only `text` in a tab: why there is nothing to edit.
    pub(super) fn show_note(&mut self, ui: &mut Ui, says: &str, color: Color32) {
        let spec = |_| Spec {
            document: "use Studio\n\nWindow #root \"\":\n  Text #says @says pad=0 wrap=true \
                       font=12 color=@says_ink\n"
                .into(),
            widgets: vec![],
        };
        self.show_panel(ui, "note", spec, |_, ui, panel| {
            panel.begin(ui)?;
            panel.take();
            panel.end(ui, None, |panel| {
                let v = &mut panel.values();
                v.text("says", says);
                v.ink("says_ink", color);
            })
        });
    }

    /// Opens the menu `menu` under the control `under` of the panel `name`. `choices`: what an
    /// entry says and what it stands for, which comes to [`Editor::take_pick`] when picked;
    /// `now`: whether it is the one now.
    pub(super) fn drop_down(
        &mut self,
        ui: &Ui,
        panel: &Panel,
        [name, under, menu]: [&'static str; 3],
        choices: Vec<(String, String)>,
        now: impl Fn(&Editor, &str) -> bool + 'static,
    ) {
        let Some(place) = panel.rect(under) else {
            return;
        };
        let items =
            move |editor: &Editor| self::choices(menu, &choices, |value| now(editor, value));
        self.panel_menu = Some(PanelMenu {
            panel: name,
            id: menu,
            at: place.left_bottom() + ui_shell::vec2(0.0, 2.0),
            items: Box::new(items),
        });
        ui.ctx().request_repaint();
    }
}
