//! A part of the world that is edited as a form beside something else: the draft's form keeps
//! what the panel shows of it, and gives back only what was edited (`form_absent.rs`).
use super::bars::{hex, Values};
use super::form_view::{self, About, FormView, Menu, Names};
use super::panel::{self, Panel};
use super::{form, theme};
use anyhow::Result;
use axiom_core::World;
use egui::Ui;
use serde_json::Value;

/// A part of the world as its form shows it: also the fields it leaves out.
struct Sheet {
    /// The world it was made in.
    of: u64,
    /// The value was edited since: it can have other fields.
    stale: bool,
    spec: form::Spec,
    base: Value,
    value: Value,
}

/// The form of a draft.
#[derive(Default)]
pub(super) struct Shown {
    sheet: Option<Sheet>,
    view: FormView,
    /// The value was changed since [`Shown::edited`] was asked.
    edited: bool,
}

/// Where a form is shown.
pub(super) struct Place<'a> {
    pub world: &'a World,
    pub version: u64,
    pub editable: bool,
    pub lists: &'a [Names],
}

impl Shown {
    pub(super) fn typing(&self) -> bool {
        self.view.typing()
    }

    /// The form of a draft that is loaded anew: what is open and typed stays.
    pub(super) fn again(self) -> Self {
        Self {
            sheet: None,
            ..self
        }
    }

    /// Makes the sheet if there is none of this world, with the schema `value` has.
    pub(super) fn sheet(
        &mut self,
        of: u64,
        schema: impl FnOnce(&Value) -> Value,
        base: &Value,
        value: &Value,
    ) {
        let made = self.sheet.as_ref();
        if made.is_none_or(|sheet| sheet.of != of || sheet.stale) {
            let spec = form::Spec::compile(&schema(value));
            self.sheet = Some(Sheet {
                of,
                stale: false,
                base: spec.filled(base),
                value: spec.filled(value),
                spec,
            });
            self.view.renew();
        }
    }

    /// It shows `value` now, which nobody edited.
    pub(super) fn follow(&mut self, value: &Value) {
        if let Some(sheet) = self.sheet.as_mut().filter(|sheet| sheet.value != *value) {
            sheet.base.clone_from(value);
            sheet.value.clone_from(value);
            self.view.renew();
        }
    }

    /// The value was changed by something else than the form.
    pub(super) fn renew(&mut self) {
        if let Some(sheet) = &mut self.sheet {
            sheet.stale = true;
        }
    }

    /// The value was changed since this was asked last.
    pub(super) fn edited(&mut self) -> bool {
        std::mem::take(&mut self.edited)
    }

    /// Nothing is typed, dragged or picked from any more.
    pub(super) fn close(&mut self) {
        self.view.close();
    }

    /// How high the lines are.
    pub(super) fn height(&self) -> f32 {
        self.view.height()
    }

    /// What was edited goes into `value`. `true`: that changed.
    pub(super) fn take(&mut self, base: &Value, value: &mut Value) -> bool {
        let Some(sheet) = &mut self.sheet else {
            return false;
        };
        let next = sheet.spec.sparse(&sheet.value, &sheet.base, base);
        let changed = next != *value;
        self.edited |= changed;
        *value = next;
        sheet.value = sheet.spec.filled(value);
        sheet.stale = true;
        self.view.renew();
        changed
    }

    /// Writes what is still typed into `value`, outside the panel. `true`: that changed.
    pub(super) fn finish(&mut self, world: &World, base: &Value, value: &mut Value) -> bool {
        let Some(sheet) = &mut self.sheet else {
            return false;
        };
        let about = form_view::plain(world, 0, &sheet.spec, &sheet.base, true);
        self.view.finish(&about, &mut sheet.value) && self.take(base, value)
    }

    /// Runs the input of the frame on `value`; after `Panel::begin`.
    pub(super) fn input(
        &mut self,
        ui: &Ui,
        panel: &mut Panel,
        place: &Place,
        picked: Option<String>,
        base: &Value,
        value: &mut Value,
    ) -> Option<Menu> {
        let sheet = self.sheet.as_mut()?;
        let about = about(place, &sheet.spec, &sheet.base);
        let mut heard = (self.view).input(ui, panel, &about, &mut sheet.value, picked);
        if let Some((at, edit)) = heard.array.take() {
            let items = sheet.value.pointer_mut(&at).and_then(Value::as_array_mut);
            heard.changed |= items.is_some_and(|items| edit.apply(items));
        }
        if heard.changed {
            self.take(base, value);
        }
        heard.menu
    }

    /// Lays the panel out, with `head` for what is not the form. `true`: what was typed is to be
    /// taken, because its field went out of sight.
    pub(super) fn end(
        &mut self,
        ui: &mut Ui,
        panel: &mut Panel,
        place: &Place,
        mut head: impl FnMut(&mut Values),
    ) -> (Result<()>, bool) {
        let Some(sheet) = &mut self.sheet else {
            return (
                panel.end(ui, None, |panel| head(&mut panel.values())),
                false,
            );
        };
        let about = about(place, &sheet.spec, &sheet.base);
        let view = &mut self.view;
        let value = &sheet.value;
        let result = panel.end(ui, Some("rows"), |panel| {
            head(&mut panel.values());
            view.write(panel, &about, value);
        });
        let left = view.after(ui, panel, &about, &mut sheet.value);
        if left {
            ui.ctx().request_repaint();
        }
        (result, left)
    }

    #[cfg(test)]
    pub(super) fn mark(
        &self,
        panel: &Panel,
        place: &Place,
        rects: &mut std::collections::HashMap<String, egui::Rect>,
    ) {
        if let Some(sheet) = &self.sheet {
            let about = about(place, &sheet.spec, &sheet.base);
            self.view.mark(panel, Some(&sheet.value), &about, rects);
        }
    }
}

fn about<'a>(place: &Place<'a>, spec: &'a form::Spec, base: &'a Value) -> About<'a> {
    let Place {
        world,
        version,
        editable,
        lists,
    } = *place;
    About {
        arrays: Some(editable),
        lists,
        ..form_view::plain(world, version, spec, base, editable)
    }
}

pub(super) fn title(id: &str) -> String {
    format!(
        "Text @{id} pad=0 h=20 font=12.5 weight=600 font_family=monospace color={}",
        hex(theme::ACCENT)
    )
}

/// Live commit point: nothing held, nothing being typed, no write in flight.
pub(super) fn settled(ui: &Ui, saving: usize) -> bool {
    let held = ui.input(|i| i.pointer.any_down());
    let typing = panel::typing(ui.ctx());
    !held && !typing && saving == 0 && !ui.ctx().memory(|m| m.any_popup_open())
}

/// An edit that is not over: the field that was typed in still has the keyboard for a frame.
pub(super) fn wait(ui: &Ui) {
    let soon = std::time::Duration::from_millis(50);
    ui.ctx().request_repaint_after(soon);
}
