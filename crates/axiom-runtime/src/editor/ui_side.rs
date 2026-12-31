//! The column beside the canvas of the UI Editor: the selected panel with the look of its style,
//! the widgets or the selected one as a form, and its effects.
use super::super::bars::{hex, Values};
use super::super::canvas::{CanvasCell, Gesture, Key};
use super::super::form_sheet::{settled, title, wait, Place, Shown};
use super::super::form_view::{Names, FORM};
use super::super::panel::{Image, Panel, Spec};
use super::super::parts::{control, ink, list, opens, record, text, Control, BUTTON};
use super::super::rows::{Cell, Text};
use super::super::{commands::PLAY_BLOCKED, form, theme, ui_forms, Action, Editor};
use super::{kind_of, UiEditorState, GRID, SNAP};
use crate::gameplay::Gameplay;
use anyhow::Result;
use axiom_core::gameplay::{EffectTrigger, TextStyle, UiDocument, UiEffect, UiEffectKind, Widget};
use axiom_core::ui_theme::{UiFrame, UiPanel};
use axiom_core::{ops, Request};
use axiom_ui::PointerButton;
use egui::{pos2, vec2, Color32, Pos2, Rect, Ui, Vec2};
use serde_json::Value;
use std::sync::Arc;

const DESELECT: Control = control!("deselect");
const PADDING: [Control; 2] = [control!("padding_less"), control!("padding_more")];
const CORNER: [Control; 2] = [control!("corner_less"), control!("corner_more")];
const FRAMED: Control = control!("frame_shown");
const REGION: Control = control!("region");
const STYLE: Control = control!("style");
const NEW_KIND: Control = control!("new_kind");
const ADD: Control = control!("add");
const PREVIEW: Control = control!("preview");

const ROW: f32 = 24.0;
const HINT: &str =
    "Click a widget on the canvas to edit it; drag it to another screen region to move it.";
/// The frame of a panel style is drawn as large as fits in this.
const FRAME: f32 = 200.0;
/// How near the pointer has to be to a guide.
const NEAR: f32 = 5.0;
/// What is above the lines of the form of a widget, and around them.
const HEAD: f32 = 84.0;

/// A widget or an effect being edited.
pub(super) struct Draft {
    pub(super) id: String,
    pub(super) base: Value,
    pub(super) value: Value,
    pub(super) dirty: bool,
    /// Why it was not written: it is once it was edited again.
    refused: Option<String>,
    form: Shown,
}

impl Draft {
    /// The draft of `id`, which is `committed`: `kept` if that is one of it with an edit, or
    /// its form.
    fn of(kept: Option<Self>, id: &str, committed: &Value) -> Self {
        match kept.filter(|draft| draft.id == id) {
            Some(draft) if draft.dirty || draft.value == *committed => draft,
            kept => Self {
                id: id.to_owned(),
                base: committed.clone(),
                value: committed.clone(),
                dirty: false,
                refused: None,
                form: kept.map_or_else(Shown::default, |draft| draft.form.again()),
            },
        }
    }

    pub(super) fn unsaved(&self) -> bool {
        self.dirty || self.form.typing()
    }

    /// The value is another one now.
    fn edited(&mut self) {
        self.dirty = self.value != self.base;
        self.refused = None;
    }

    fn written(&mut self) {
        self.base.clone_from(&self.value);
        self.dirty = false;
    }
}

/// The two drafts of the UI Editor.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Of {
    Widget,
    Effect,
}

/// What of the frame of a panel style is dragged.
struct Guide {
    frame: String,
    edge: usize,
    slice: [u16; 4],
}

/// What the column keeps.
#[derive(Default)]
pub(super) struct Side {
    names: Option<(u64, Arc<[Names]>)>,
    guide: Option<Guide>,
    /// The picture of the frame is shown, or not: by itself only while no widget is selected,
    /// whose form needs the room.
    framed: Option<bool>,
    board: CanvasCell,
    /// The picture of the frame, by the key of what was decoded.
    picture: Option<(String, Image)>,
}

fn cell(text: impl Into<String>, color: Color32, width: f32) -> Cell {
    Cell::Text(Text {
        text: text.into(),
        color,
        size: 11.5,
        mono: false,
        width,
        cut: width == 0.0,
    })
}

fn widgets_spec(_: f32) -> Spec {
    Spec {
        document: format!(
            "use Studio\n\nWindow #root \"\":\n  Column fill gap=6:\n    \
             Text \"{HINT}\" pad=0 wrap=true font=11 color={}\n    \
             Text \"Widgets\" pad=0 h=18 font=12.5 weight=600\n    Rows #rows fill\n",
            hex(theme::MUTED)
        ),
        widgets: vec![],
    }
}

fn widget_spec(scale: f32) -> Spec {
    let opens = opens(scale);
    let label = |says: &str, more: &str| {
        format!(
            "Text \"{says}\" h=24 pad=0 font=12.5 color={} {more}\n",
            hex(theme::MUTED)
        )
    };
    let document = format!(
        r#"use Studio

Window #root "" tooltip_max_width=360:
  Column fill gap=4:
    Row gap=8 align=center:
      {title}
      Text @kind pad=0 font=11 color={muted}
      {deselect}    WrapRow gap=6 align=center:
      {in_region}      {region}      {in_style}      {style}    Text #refused @refused pad=0 wrap=true font=11 color={warning} visible=@is_refused
{FORM}"#,
        title = title("title"),
        muted = hex(theme::MUTED),
        warning = hex(theme::WARNING),
        deselect = DESELECT.button("\"Deselect\"", ""),
        in_region = label("Region", ""),
        region = REGION.button("@region", &opens),
        in_style = label("Style", "visible=@styled"),
        style = STYLE.button("@style", &format!("{opens} visible=@styled")),
    );
    Spec {
        document,
        widgets: vec![],
    }
}

fn effects_spec(scale: f32) -> Spec {
    let document = format!(
        r#"use Studio

Window #root "" tooltip_max_width=360:
  Column fill gap=4:
    Text "Effects" pad=0 h=18 font=12.5 weight=600
    Text "No effects on this widget." pad=0 font=11 color={muted} visible=@none
    for e in @effects key=e.id:
      Row gap=4 align=center:
        Button "x" w=22 {BUTTON} bg={control} disabled=@locked tooltip="Remove effect" -> remove(e.id)
        Button @e.says fill {BUTTON} bg=@e.back border=@e.back color=@e.ink text_align=left tooltip=@e.id -> open(e.id)
    WrapRow gap=6 align=center:
      {new_kind}      {add}      {preview}    Text @summary pad=0 wrap=true font=11 color={muted} visible=@open
{FORM}"#,
        muted = hex(theme::MUTED),
        control = hex(theme::CONTROL),
        new_kind = NEW_KIND.button("@new_kind", &opens(scale)),
        add = ADD.button("\"Add effect\"", ""),
        preview = PREVIEW.button("\"Preview\"", "tooltip=\"Plays them on the canvas\""),
    );
    Spec {
        document,
        widgets: vec![],
    }
}

fn panel_spec(board: &CanvasCell) -> Spec {
    let muted = hex(theme::MUTED);
    let step = |name: &str, [less, more]: &[Control; 2]| {
        format!(
            "    Row gap=4 align=center visible=@styled:\n      \
             Text @{name} w=80 h=24 pad=0 font=12.5\n      {}      {}",
            less.button("\"-\"", "w=24"),
            more.button("\"+\"", "w=24")
        )
    };
    let document = format!(
        r#"use Studio

Window #root "":
  Column #bar gap=4:
    WrapRow gap=8 align=center:
      {title}
      Text @place pad=0 font=11 color={muted}
      {deselect}    Text "Drag on the canvas to move, the edge handle to resize ({SNAP:.0} px snap)." pad=0 wrap=true font=11 color={muted}
    Text @says pad=0 wrap=true font=11 color={muted} visible=@has_says
    Text @class pad=0 h=18 font=12.5 weight=600 visible=@styled
{padding}{corner}    {frame_shown}    Text "Drag the guides: left, top, right, bottom." pad=0 wrap=true font=11 color={muted} visible=@framed
    Board #board w=@board_w h=@board_h visible=@framed
    Text @slice pad=0 font=11 color={muted} visible=@framed
"#,
        title = title("title"),
        deselect = DESELECT.button("\"Deselect\"", ""),
        padding = step("padding", &PADDING),
        corner = step("corner", &CORNER),
        frame_shown = FRAMED.button("@frame", "visible=@has_frame"),
    );
    Spec {
        document,
        widgets: vec![("Board", board.widget())],
    }
}

/// How the compiled effect runs, in words (defaults resolved).
fn summary(g: &Gameplay, id: &str) -> Option<String> {
    let e = g.compiled.effects.iter().find(|e| e.id == id)?;
    Some(format!(
        "runs {} steps ({:.2} s), {}",
        e.ticks,
        e.ticks as f32 / 120.0,
        match e.trigger {
            EffectTrigger::Show => "when the widget appears (and at session start)".to_owned(),
            EffectTrigger::Hide => "when the widget disappears".to_owned(),
            EffectTrigger::Change => "when its variable changes".to_owned(),
            EffectTrigger::Event(i) => format!("when event {} fires", g.compiled.event_ids[i]),
            EffectTrigger::When => "when its condition turns true".to_owned(),
        }
    ))
}

/// The place of the guide `edge` (left, top, right, bottom) of a picture drawn over `size`.
fn guide(edge: usize, slice: [u16; 4], size: Vec2, zoom: f32) -> [Pos2; 2] {
    let at = f32::from(slice[edge]) * zoom;
    let at = [at, at, size.x - at, size.y - at][edge];
    if edge.is_multiple_of(2) {
        [pos2(at, 0.0), pos2(at, size.y)]
    } else {
        [pos2(0.0, at), pos2(size.x, at)]
    }
}

/// The guide the pointer at `at` takes hold of.
fn near(at: Pos2, slice: [u16; 4], size: Vec2, zoom: f32) -> Option<usize> {
    let away = |edge: usize| {
        let [a, _] = guide(edge, slice, size, zoom);
        let away = if edge.is_multiple_of(2) {
            at.x - a.x
        } else {
            at.y - a.y
        };
        away.abs()
    };
    let near = (0..4).filter(|&edge| away(edge) <= NEAR);
    near.min_by(|&a, &b| away(a).total_cmp(&away(b)))
}

impl UiEditorState {
    fn draft(&mut self, of: Of) -> &mut Option<Draft> {
        match of {
            Of::Widget => &mut self.widget_draft,
            Of::Effect => &mut self.effect_draft,
        }
    }

    fn unselect(&mut self) {
        (self.selected, self.effect) = (None, None);
    }
}

impl Editor {
    /// The column at `room`: what is selected on the canvas.
    pub(super) fn ui_side(
        &mut self,
        ui: &mut Ui,
        st: &mut UiEditorState,
        (doc, g): (&UiDocument, &Gameplay),
        actions: &mut Vec<Action>,
    ) {
        if st.selected_panel.is_some() {
            self.ui_panel_view(ui, st, (doc, g), actions);
            ui.add_space(6.0);
        }
        let room = ui.available_size();
        if room.x < 1.0 || room.y < ROW {
            return;
        }
        let selected = st.selected.clone();
        let at = selected.and_then(|id| doc.widgets.iter().position(|w| w.id() == id));
        let Some(at) = at else {
            return self.ui_widgets_view(ui, st, doc, actions);
        };
        let committed = &self.world.resources[ops::UI_DOCUMENT]["widgets"][at];
        let id = doc.widgets[at].id();
        st.widget_draft = Some(Draft::of(st.widget_draft.take(), id, committed));
        let height = |st: &UiEditorState| {
            let draft = st.widget_draft.as_ref();
            let refused = draft.is_some_and(|draft| draft.refused.is_some());
            let lines = draft.map_or(0.0, |draft| draft.form.height());
            HEAD + lines + if refused { 34.0 } else { 0.0 }
        };
        let want = height(st);
        let size = vec2(room.x, want.max(120.0).min(room.y * 0.5));
        let (place, _) = ui.allocate_exact_size(size, egui::Sense::hover());
        let mut inside = ui.new_child(egui::UiBuilder::new().max_rect(place));
        let mut asked = vec![];
        self.show_panel(&mut inside, "ui_widget", widget_spec, |e, ui, panel| {
            e.ui_widget_frame(ui, panel, st, (doc, &doc.widgets[at]), &mut asked)
        });
        if height(st) != want {
            ui.ctx().request_repaint();
        }
        self.ui_effects_view(ui, st, (doc, g), &doc.widgets[at], actions);
        let id = doc.widgets[at].id();
        if let Some(name) = self.take_pick("ui_region") {
            let region = GRID.into_iter().find(|r| ops::region_name(*r) == name);
            if region != doc.regions.get(id).copied() {
                actions.extend(self.ui_place(id, region));
            }
        }
        if let Some(name) = self.take_pick("ui_style") {
            let style: Option<TextStyle> = serde_json::from_value(Value::from(name)).ok();
            if style != doc.styles.get(id).copied() {
                actions.extend(self.ui_style(id, style));
            }
        }
        self.ui_settle(ui, st, actions);
        if asked.iter().any(|name| name == "deselect") {
            self.ui_flush(st, actions);
            st.unselect();
        }
    }

    /// Writes an edit that is over: one at a time, as each is made on the world as it is.
    fn ui_settle(&mut self, ui: &Ui, st: &mut UiEditorState, actions: &mut Vec<Action>) {
        for of in [Of::Widget, Of::Effect] {
            let waits = |draft: &mut Draft| draft.dirty && draft.refused.is_none();
            let Some(mut draft) = st.draft(of).take_if(waits) else {
                continue;
            };
            if !settled(ui, self.saving) || !actions.is_empty() {
                wait(ui);
            } else if let Some(why) = self.ui_refuses(of, &draft) {
                draft.refused = Some(format!("Not written yet: {why}"));
                ui.ctx().request_repaint();
            } else {
                actions.extend(self.ui_draft_write(of, &draft));
                draft.written();
            }
            *st.draft(of) = Some(draft);
        }
    }

    /// What is still wrong with the command of a button: a new one is filled in field by field.
    fn ui_refuses(&self, of: Of, draft: &Draft) -> Option<String> {
        let command = &draft.value["command"];
        let button = draft.value["kind"] == "button";
        if of == Of::Effect || !button || *command == draft.base["command"] {
            return None;
        }
        let command = serde_json::from_value(command.clone());
        let result = command
            .map_err(anyhow::Error::from)
            .and_then(|command| ops::set_ui_button_command(&self.world, &draft.id, &command));
        result
            .err()
            .map(|error| match error.downcast::<axiom_core::Diagnostic>() {
                Ok(problem) => problem.message,
                Err(error) => error.to_string(),
            })
    }

    fn ui_draft_write(&mut self, of: Of, draft: &Draft) -> Option<Action> {
        let Draft {
            id, base, value, ..
        } = draft;
        if of == Of::Effect {
            return match serde_json::from_value::<UiEffect>(value.clone()) {
                Ok(effect) => self.ui_set_effect(&effect),
                Err(error) => {
                    self.set_error(format!("UI Editor effect {id}: {error}"));
                    None
                }
            };
        }
        let only_command = || {
            let mut rest = value.clone();
            rest["command"] = base["command"].clone();
            rest == *base
        };
        if value["kind"] == "button" && only_command() {
            return match serde_json::from_value(value["command"].clone()) {
                Ok(command) => self.ui_button_command(id, &command),
                Err(error) => {
                    self.set_error(format!("UI Editor widget {id}: {error}"));
                    None
                }
            };
        }
        if form::loses(base, value) {
            let result = ops::put_ui_widget(&self.world, id, value);
            return self.op_write(result, None);
        }
        let mut changed = vec![];
        form::changes(base, value, "", &mut changed);
        if changed.is_empty() {
            return None;
        }
        self.ui_widget_fields(id, &changed)
    }

    /// Writes the open drafts, with what is still typed (before the selection moves on).
    pub(super) fn ui_flush(&mut self, st: &mut UiEditorState, actions: &mut Vec<Action>) {
        let world = self.world.clone();
        for of in [Of::Widget, Of::Effect] {
            let Some(mut draft) = st.draft(of).take() else {
                continue;
            };
            if (draft.form).finish(&self.world, &draft.base, &mut draft.value) {
                draft.edited();
            }
            if !draft.dirty {
                continue;
            }
            if let Some(why) = self.ui_refuses(of, &draft) {
                let value = &draft.value["command"];
                let id = &draft.id;
                self.set_error(format!(
                    "UI Editor widget {id}: the edit was not finished and is dropped: {why} ({value})"
                ));
                continue;
            }
            let action = self.ui_draft_write(of, &draft);
            if let (Some(Action::Write { request, .. }), Some(_)) = (&action, &st.effect_draft) {
                // The next edit is made on this one: each can write the whole document.
                self.ui_ahead(request);
            }
            actions.extend(action);
        }
        self.world = world;
    }

    fn ui_ahead(&mut self, request: &Request) {
        let Request::Apply { edits, .. } = request else {
            return;
        };
        let mut next = (*self.world).clone();
        let mut edits = edits.iter().cloned();
        match edits.try_for_each(|edit| edit.apply(&mut next, &self.registry)) {
            Ok(()) => self.world = Arc::new(next),
            Err(error) => self.problem(&error),
        }
    }

    fn ui_names(&self, st: &mut UiEditorState, doc: &UiDocument) -> Arc<[Names]> {
        let of = Key::default().add((self.rev, self.world_version)).finish();
        if let Some((_, names)) = st.side.names.as_ref().filter(|(at, _)| *at == of) {
            return names.clone();
        }
        let program = self.world.resources.get("behavior.program");
        let variables = program.and_then(|program| program["variables"].as_object());
        let names: Arc<[Names]> = ui_forms::names(doc, variables).into();
        st.side.names = Some((of, names.clone()));
        names
    }

    fn ui_widgets_view(
        &mut self,
        ui: &mut Ui,
        st: &mut UiEditorState,
        doc: &UiDocument,
        actions: &mut Vec<Action>,
    ) {
        let mut open = None;
        let version = (self.rev, self.world_version);
        self.show_panel(ui, "ui_widgets", widgets_spec, |e, ui, panel| {
            panel.begin(ui)?;
            for click in panel.rows().clicks() {
                if click.button == PointerButton::Left {
                    open = doc.widgets.get(click.id as usize);
                }
            }
            let key = Key::default().add(version).finish();
            let result = panel.end(ui, Some("rows"), |panel| {
                let height = panel.height("rows");
                let mut rows = panel.rows();
                rows.height = ROW;
                let changed = rows.fill(height, doc.widgets.len(), key, |at, row| {
                    let w = &doc.widgets[at];
                    let place = match doc.regions.get(w.id()) {
                        Some(region) => ops::region_name(*region),
                        None => (doc.panels.iter())
                            .find(|p| p.children.iter().any(|c| c == w.id()))
                            .map_or("(bottom panel)".into(), |p| format!("panel {}", p.id)),
                    };
                    row.add(cell(w.id(), theme::TEXT, 110.0))
                        .add(cell(kind_of(w), theme::MUTED, 56.0))
                        .add(cell(place, theme::MUTED, 0.0));
                });
                drop(rows);
                if changed {
                    panel.redraw();
                }
            });
            #[cfg(test)]
            {
                e.rects.retain(|key, _| !key.starts_with("ui_widget:"));
                for (at, w) in doc.widgets.iter().enumerate() {
                    let rect = panel.row_rect("rows", at);
                    e.rects
                        .extend(rect.map(|r| (format!("ui_widget:{}", w.id()), r)));
                }
            }
            #[cfg(not(test))]
            let _ = e;
            result
        });
        if let Some(widget) = open {
            self.ui_flush(st, actions);
            st.unselect();
            st.selected = Some(widget.id().to_owned());
        }
    }

    fn ui_widget_frame(
        &mut self,
        ui: &mut Ui,
        panel: &mut Panel,
        st: &mut UiEditorState,
        (doc, widget): (&UiDocument, &Widget),
        asked: &mut Vec<String>,
    ) -> Result<()> {
        let id = widget.id();
        let subject = Key::default().add(id).finish();
        panel.about(subject);
        panel.begin(ui)?;
        let names = self.ui_names(st, doc);
        let Some(mut draft) = st.widget_draft.take() else {
            return Ok(());
        };
        for action in panel.take() {
            match action.name.as_str() {
                "region" => {
                    let regions = GRID.map(ops::region_name).into_iter();
                    let regions = regions.map(|name| (name.clone(), name));
                    let none = ("(bottom panel)".to_owned(), String::new());
                    let choices = std::iter::once(none).chain(regions).collect();
                    let now = doc
                        .regions
                        .get(id)
                        .copied()
                        .map_or(String::new(), ops::region_name);
                    let place = ["ui_widget", "region", "ui_region"];
                    self.drop_down(ui, panel, place, choices, move |_, name| name == now);
                }
                "style" => {
                    let styles = ops::STYLE_NAMES.into_iter();
                    let styles = styles.map(|name| (name.to_string(), name.to_string()));
                    let none = ("(default)".to_owned(), String::new());
                    let choices = std::iter::once(none).chain(styles).collect();
                    let now = doc
                        .styles
                        .get(id)
                        .copied()
                        .map_or(String::new(), ops::style_name);
                    let place = ["ui_widget", "style", "ui_style"];
                    self.drop_down(ui, panel, place, choices, move |_, name| name == now);
                }
                _ => asked.push(action.name),
            }
        }
        let world = self.world.clone();
        let place = Place {
            world: &world,
            version: Key::default().add((self.rev, self.world_version)).finish(),
            editable: !self.previewing,
            lists: &names,
        };
        let picked = self.take_pick("ui_widget");
        let Draft {
            form,
            base,
            value,
            refused,
            ..
        } = &mut draft;
        form.sheet(place.version, ui_forms::widget_schema, base, value);
        let menu = form.input(ui, panel, &place, picked, base, value);
        let fit = |form: &mut Shown, value: &mut Value| {
            let edited = form.edited();
            if edited && ui_forms::fit_widget(value) {
                form.renew();
            }
            edited
        };
        let mut edited = fit(form, value);
        form.sheet(place.version, ui_forms::widget_schema, base, value);
        let refused = refused.as_ref().filter(|_| !edited);
        let playing = self.previewing.then_some(PLAY_BLOCKED);
        let head = |v: &mut Values| {
            v.text("title", id);
            v.text("kind", kind_of(widget));
            DESELECT.blocked(v, None);
            let region = doc.regions.get(id).copied();
            v.text(
                "region",
                region.map_or("(bottom panel)".into(), ops::region_name),
            );
            REGION.blocked(v, playing);
            let styled = matches!(widget, Widget::Text { .. } | Widget::Progress { .. });
            v.flag("styled", styled);
            let style = doc.styles.get(id).copied();
            v.text("style", style.map_or("(default)".into(), ops::style_name));
            STYLE.blocked(v, playing);
            v.flag("is_refused", refused.is_some());
            v.text("refused", refused.map_or("", String::as_str));
        };
        let (result, left) = form.end(ui, panel, &place, head);
        if left {
            form.take(base, value);
            edited |= fit(form, value);
        }
        if edited {
            draft.edited();
        }
        #[cfg(test)]
        {
            self.rects.retain(|key, _| !key.starts_with("form:"));
            draft.form.mark(panel, &place, &mut self.rects);
            for (id, name) in [
                ("region", "ui_editor:region"),
                ("style", "ui_editor:style"),
                ("deselect", "ui_editor:deselect"),
                ("refused", "ui_editor:refused"),
            ] {
                self.rects.remove(name);
                self.rects.extend(panel.rect(id).map(|r| (name.into(), r)));
            }
        }
        st.widget_draft = Some(draft);
        if let Some(menu) = menu {
            self.open_form_menu(ui, "ui_widget", menu);
        }
        panel.drew(subject);
        result
    }

    fn ui_effects_view(
        &mut self,
        ui: &mut Ui,
        st: &mut UiEditorState,
        (doc, g): (&UiDocument, &Gameplay),
        widget: &Widget,
        actions: &mut Vec<Action>,
    ) {
        if ui.available_height() < ROW {
            return;
        }
        let at = st.effect.as_ref();
        let at = at.and_then(|id| doc.effects.iter().position(|e| e.id == *id));
        match at {
            Some(at) => {
                let committed = &self.world.resources[ops::UI_DOCUMENT]["effects"][at];
                let id = &doc.effects[at].id;
                st.effect_draft = Some(Draft::of(st.effect_draft.take(), id, committed));
            }
            None => st.effect_draft = None,
        }
        let mut asked = vec![];
        self.show_panel(ui, "ui_effects", effects_spec, |e, ui, panel| {
            e.ui_effects_frame(ui, panel, st, (doc, g, widget.id()), &mut asked)
        });
        for (name, id) in asked {
            match (name.as_str(), id) {
                ("open", Some(id)) if st.effect.as_ref() != Some(&id) => {
                    self.ui_flush(st, actions);
                    st.effect = Some(id);
                }
                ("remove", Some(id)) => {
                    let action = self.ui_remove_effect(&id);
                    if action.is_some() && st.effect.as_ref() == Some(&id) {
                        (st.effect, st.effect_draft) = (None, None);
                    }
                    actions.extend(action);
                }
                ("add", _) => {
                    let kind = st.new_kind.unwrap_or(UiEffectKind::FadeIn);
                    let id = ops::free_ui_effect_id(&self.world, widget.id(), kind);
                    let action = self.ui_add_effect(&UiEffect::new(&id, widget.id(), kind));
                    if action.is_some() {
                        (st.effect, st.effect_draft) = (Some(id), None);
                    }
                    actions.extend(action);
                }
                ("preview", _) => st.playing = Some(f64::NAN),
                _ => {}
            }
        }
    }

    fn ui_effects_frame(
        &mut self,
        ui: &mut Ui,
        panel: &mut Panel,
        st: &mut UiEditorState,
        (doc, g, widget): (&UiDocument, &Gameplay, &str),
        asked: &mut Vec<(String, Option<String>)>,
    ) -> Result<()> {
        let subject = Key::default().add((widget, &st.effect)).finish();
        panel.about(subject);
        panel.begin(ui)?;
        for action in panel.take() {
            if action.name == "new_kind" {
                let kinds = UiEffectKind::ALL.into_iter().map(UiEffectKind::name);
                let choices = kinds.map(|name| (name.to_owned(), name.to_owned()));
                let now = |e: &Editor, name: &str| {
                    let kind = e.ui_editor.new_kind.unwrap_or(UiEffectKind::FadeIn);
                    kind.name() == name
                };
                let place = ["ui_effects", "new_kind", "ui_new_kind"];
                self.drop_down(ui, panel, place, choices.collect(), now);
            } else {
                asked.push((action.name, action.args.first().cloned()));
            }
        }
        if let Some(name) = self.take_pick("ui_new_kind") {
            st.new_kind = UiEffectKind::ALL.into_iter().find(|k| k.name() == name);
        }
        let mine = || doc.effects.iter().filter(|e| e.widget == widget);
        let (some, playing) = (mine().next().is_some(), self.previewing);
        let version = Key::default().add((self.rev, self.world_version)).finish();
        let new_kind = st.new_kind.unwrap_or(UiEffectKind::FadeIn);
        let open = st.effect.clone();
        let runs = open.as_ref().and_then(|id| summary(g, id));
        let head = |v: &mut Values| {
            let mut key = Key::default();
            key.add((version, widget, &open));
            list(v, ["effects", "effects_key"], key, || {
                let item = |e: &UiEffect| {
                    let [front, back] = if open.as_ref() == Some(&e.id) {
                        [theme::ACCENT, theme::ACCENT_SOFT]
                    } else {
                        [theme::TEXT, theme::SURFACE]
                    };
                    record([
                        ("id", text(&e.id)),
                        ("says", text(says(e))),
                        ("ink", ink(front)),
                        ("back", ink(back)),
                    ])
                };
                mine().map(item).collect()
            });
            v.flag("none", !some);
            v.flag("locked", playing);
            v.text("new_kind", new_kind.name());
            let why = playing.then_some(PLAY_BLOCKED);
            NEW_KIND.blocked(v, why);
            ADD.blocked(v, why);
            PREVIEW.blocked(v, (!some).then_some("Add an effect first"));
            v.flag("open", runs.is_some());
            v.text("summary", runs.as_deref().unwrap_or_default());
        };
        let picked = self.take_pick("ui_effects");
        let (result, menu);
        if let Some(mut draft) = st.effect_draft.take() {
            let world = self.world.clone();
            let place = Place {
                world: &world,
                version,
                editable: !playing,
                lists: &[],
            };
            let events = world.resources.get("behavior.program");
            let events = events.and_then(|program| program["events"].as_object());
            let first = events.and_then(|events| events.keys().next());
            let Draft {
                form, base, value, ..
            } = &mut draft;
            let was = ui_forms::kind_of(value);
            let fit = |form: &mut Shown, value: &mut Value| {
                let edited = form.edited();
                if edited && ui_forms::fit_effect(value, was, first.map(String::as_str)) {
                    form.renew();
                }
                edited
            };
            form.sheet(version, ui_forms::effect_schema, base, value);
            menu = form.input(ui, panel, &place, picked, base, value);
            let mut edited = fit(form, value);
            form.sheet(version, ui_forms::effect_schema, base, value);
            let left;
            (result, left) = form.end(ui, panel, &place, head);
            if left {
                form.take(base, value);
                edited |= fit(form, value);
            }
            if edited {
                draft.edited();
            }
            #[cfg(test)]
            {
                let mut rects = Default::default();
                draft.form.mark(panel, &place, &mut rects);
                self.rects.retain(|key, _| !key.starts_with("effect:"));
                let named = |(key, rect): (String, Rect)| (key.replacen("form", "effect", 1), rect);
                self.rects.extend(rects.into_iter().map(named));
            }
            st.effect_draft = Some(draft);
        } else {
            menu = None;
            result = panel.end(ui, None, |panel| {
                let v = &mut panel.values();
                head(v);
                v.flag("form", false);
            });
            #[cfg(test)]
            self.rects.retain(|key, _| !key.starts_with("effect:"));
        }
        #[cfg(test)]
        {
            let old = ["ui_effect:", "ui_effect_remove:"];
            self.rects
                .retain(|key, _| !old.iter().any(|old| key.starts_with(old)));
            for (id, name) in [
                ("new_kind", "ui_editor:new_kind"),
                ("add", "ui_editor:add_effect"),
                ("preview", "ui_editor:preview"),
            ] {
                self.rects.extend(panel.rect(id).map(|r| (name.into(), r)));
            }
            // The items of a loop have no name of their own: found by what they say.
            for (at, r) in panel.text_places("x")?.into_iter().enumerate() {
                if let Some(e) = mine().nth(at) {
                    self.rects.insert(format!("ui_effect_remove:{}", e.id), r);
                }
            }
            for e in mine() {
                let places = panel.text_places(&says(e))?;
                let rect = places.first().copied();
                self.rects
                    .extend(rect.map(|r| (format!("ui_effect:{}", e.id), r)));
            }
        }
        if let Some(menu) = menu {
            self.open_form_menu(ui, "ui_effects", menu);
        }
        panel.drew(subject);
        result
    }

    /// The selected panel: where it is, the padding and corner of its style (one revision a
    /// click), and the nine-slice margins of the style's frame, dragged on its picture (one
    /// revision a drag).
    fn ui_panel_view(
        &mut self,
        ui: &mut Ui,
        st: &mut UiEditorState,
        (doc, g): (&UiDocument, &Gameplay),
        actions: &mut Vec<Action>,
    ) {
        let id = st.selected_panel.as_ref();
        let Some(of) = id.and_then(|id| doc.panels.iter().find(|p| p.id == *id)) else {
            st.selected_panel = None;
            return;
        };
        let board = st.side.board.clone();
        self.show_bar(
            ui,
            "ui_panel",
            |_| panel_spec(&board),
            |e, ui, panel| e.ui_panel_frame(ui, panel, st, (doc, g, of), actions),
        );
    }

    fn ui_panel_frame(
        &mut self,
        ui: &mut Ui,
        panel: &mut Panel,
        st: &mut UiEditorState,
        (doc, g, of): (&UiDocument, &Gameplay, &UiPanel),
        actions: &mut Vec<Action>,
    ) -> Result<()> {
        let subject = Key::default().add(&of.id).finish();
        panel.about(subject);
        panel.begin(ui)?;
        let playing = self.previewing.then_some(PLAY_BLOCKED);
        let theme = doc.theme.as_ref();
        let style = (of.style.as_ref()).and_then(|class| Some((class, theme?.panel.get(class)?)));
        let frame = style.and_then(|(_, style)| {
            let id = style.frame.as_ref()?;
            Some((id, theme?.frames.get(id)?))
        });
        let image = frame.and_then(|(_, frame)| g.images.get(&frame.image));
        let size = image.map_or([1.0, 1.0], |i| i.image.size.map(|side| side.max(1) as f32));
        let [w, h] = size;
        let zoom = (FRAME / w).min(FRAME / h).max(0.25);
        let drawn = vec2(w, h) * zoom;
        let [padding, corner] = style.map_or([0.0; 2], |(_, style)| {
            [style.padding.unwrap_or(10.0), style.corner.unwrap_or(0.0)]
        });
        let shown = |st: &UiEditorState| st.side.framed.unwrap_or(st.selected.is_none());
        for action in panel.take() {
            let mut next = match style {
                _ if action.name == "deselect" => {
                    st.selected_panel = None;
                    continue;
                }
                _ if action.name == "frame_shown" => {
                    st.side.framed = Some(!shown(st));
                    continue;
                }
                Some((class, style)) if playing.is_none() => (class, style.clone()),
                _ => continue,
            };
            let step = if action.name.ends_with("_more") {
                1.0
            } else {
                -1.0
            };
            if action.name.starts_with("padding") {
                next.1.padding = Some((padding + step * 2.0).clamp(0.0, 128.0));
            } else {
                next.1.corner = Some((corner + step).clamp(0.0, 64.0));
            }
            let result = ops::set_ui_panel_style(&self.world, next.0, Some(next.1));
            actions.extend(self.op_write(result, None));
        }
        let cell = st.side.board.clone();
        let gestures = {
            let mut canvas = cell.get();
            canvas.inert = playing.is_some();
            canvas.take(ui.input(|i| i.time), panel.holds())
        };
        let held = &mut st.side.guide;
        *held = held
            .take()
            .filter(|g| frame.is_some_and(|(id, _)| *id == g.frame));
        for gesture in gestures {
            let Some((id, frame)) = frame else {
                continue;
            };
            match gesture {
                Gesture::DragStart {
                    button: PointerButton::Left,
                    from,
                } => {
                    let edge = near(from, frame.slice, drawn, zoom);
                    *held = edge.map(|edge| Guide {
                        frame: id.clone(),
                        edge,
                        slice: frame.slice,
                    });
                }
                Gesture::Drag {
                    button: PointerButton::Left,
                    at,
                    ..
                } => {
                    if let Some(Guide { edge, slice, .. }) = held {
                        let at = [at.x, at.y, drawn.x - at.x, drawn.y - at.y][*edge] / zoom;
                        let most = size[*edge % 2];
                        slice[*edge] = at.round().clamp(0.0, most) as u16;
                    }
                }
                Gesture::DragEnd {
                    button: PointerButton::Left,
                    ..
                } => {
                    let slice = held.take().map(|guide| guide.slice);
                    if let Some(slice) = slice.filter(|slice| *slice != frame.slice) {
                        let next = UiFrame {
                            slice,
                            ..frame.clone()
                        };
                        let result = ops::set_ui_frame(&self.world, id, Some(next));
                        actions.extend(self.op_write(result, None));
                    }
                }
                Gesture::Cancel => *held = None,
                _ => {}
            }
        }
        let slice = held.as_ref().map(|guide| guide.slice);
        let slice = slice
            .or(frame.map(|(_, frame)| frame.slice))
            .unwrap_or_default();
        let images = self.panels.images();
        let kept = st.side.picture.take();
        st.side.picture = image.map(|image| match kept {
            Some((key, picture)) if key == image.key && images.has(&picture) => (key, picture),
            _ => {
                let pixels = image.image.pixels.iter();
                let pixels = pixels.flat_map(Color32::to_srgba_unmultiplied).collect();
                let size = image.image.size.map(|side| side as u32);
                (image.key.clone(), images.add(size, pixels))
            }
        });
        let picture = st
            .side
            .picture
            .as_ref()
            .map(|(_, picture)| picture.handle());
        let framed = shown(st);
        let result = panel.end(ui, None, |panel| {
            let v = &mut panel.values();
            v.text("title", format_args!("Panel {}", of.id));
            let width = of.width.as_ref();
            let width = width.map_or(String::new(), |w| {
                format!(" width={}", serde_json::json!(w))
            });
            let region = ops::region_name(of.anchor);
            let [x, y] = of.offset;
            v.text("place", format_args!("{region} at={x:.0},{y:.0}{width}"));
            DESELECT.blocked(v, None);
            let says = match (style, frame, picture) {
                (None, ..) => {
                    "No panel style (ACL ui panelstyle, then ui panel .. style=CLASS).".to_owned()
                }
                (_, Some((id, frame)), None) => {
                    format!("Frame {id}: image {} is not loaded", frame.image)
                }
                _ => String::new(),
            };
            v.flag("has_says", !says.is_empty());
            v.text("says", says);
            v.flag("styled", style.is_some());
            v.text(
                "class",
                format_args!("Style {}", style.map_or("", |(c, _)| c)),
            );
            v.text("padding", format_args!("padding {padding:.0}"));
            v.text("corner", format_args!("corner {corner:.0}"));
            for control in PADDING.iter().chain(&CORNER) {
                control.blocked(v, playing);
            }
            v.flag("has_frame", picture.is_some());
            v.flag("framed", picture.is_some() && framed);
            FRAMED.blocked(v, None);
            let id = frame.map_or("", |(id, _)| id);
            let what = if framed { "Hide" } else { "Show" };
            v.text("frame", format_args!("{what} frame {id}"));
            v.number("board_w", f64::from(drawn.x));
            v.number("board_h", f64::from(drawn.y));
            let [l, t, r, b] = slice;
            v.text("slice", format_args!("slice {l} {t} {r} {b} px"));
            let mut key = Key::default();
            key.add((slice, picture.map(|p| p.id)))
                .nums([drawn.x, drawn.y]);
            let changed = cell.get().paint(key, |p| {
                let whole = Rect::from_min_size(Pos2::ZERO, drawn);
                if let Some(picture) = picture {
                    p.picture(whole, picture, [w, h]);
                }
                for edge in 0..4 {
                    let [a, b] = guide(edge, slice, drawn, zoom);
                    p.line(a, b, 1.5, super::ACCENT);
                    #[cfg(test)]
                    p.place(
                        format!("ui_slice:{}", ["left", "top", "right", "bottom"][edge]),
                        Rect::from_two_pos(a, b),
                    );
                }
                #[cfg(test)]
                p.place("ui_slice:box".into(), whole);
            });
            if changed {
                panel.redraw();
            }
        });
        #[cfg(test)]
        {
            self.rects.retain(|key, _| !key.starts_with("ui_slice:"));
            cell.get().mark(panel.rect("board"), &mut self.rects);
            for (name, [less, more]) in [("padding", PADDING), ("corner", CORNER)] {
                for (control, sign) in [(less, "-"), (more, "+")] {
                    let rect = panel.rect(control.id);
                    let name = format!("ui_style:{name}:{sign}");
                    self.rects.extend(rect.map(|r| (name, r)));
                }
            }
            let rect = panel.rect(FRAMED.id);
            self.rects
                .extend(rect.map(|r| ("ui_slice:shown".into(), r)));
        }
        panel.drew(subject);
        result
    }
}

fn says(e: &UiEffect) -> String {
    let ticks = e.ticks.map_or(String::new(), |ticks| format!(" · {ticks}"));
    format!("{} · on {}{ticks}", e.kind.name(), e.trigger().name())
}
