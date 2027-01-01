//! Localization tab: the `ui.document` catalogs as a keys × locales grid. A cell commits once
//! on Enter or when it loses focus (`ACL: loc set LOCALE KEY TEXT`); Esc cancels. Empty texts
//! (or the key itself) are flagged missing and texts equal to the default locale's in another
//! locale untranslated, with per-locale counts; a filter (key or text) and "missing only" cut
//! the rows. Rows are a virtual list over a model cached per revision.
use super::bars::hex;
use super::canvas::Key;
use super::icons::Icon;
use super::panel::{Panel, Spec};
use super::parts::{self, control, Control, FIELD};
use super::rows::{Cell, Click, Row, Text, GAP, TOOL};
use super::{theme, Action, Editor};
use crate::ui_shell;
use crate::ui_shell::Ui;
use axiom_core::ops::{self, LocEdit, LocIssue};
use axiom_ui::{PointerButton, TypedValue};
use serde_json::{json, Value};

const ROW: f32 = 24.0;
const KEY_COLUMN: f32 = 190.0;
/// The least of it, where the tab is narrow.
const LEAST_KEY: f32 = 60.0;
/// The least width of the column of a locale; the ones that do not fit are paged through.
const COLUMN: f32 = 170.0;

#[derive(Default)]
pub(crate) struct LocUi {
    pub filter: String,
    pub missing_only: bool,
    /// Cell being edited: (key, locale, text, focus requested yet).
    pub editing: Option<(String, String, String, bool)>,
    pub new_key: String,
    pub new_locale: String,
    /// The first locale on screen.
    pub first: usize,
    pub model: Option<Model>,
    rows: Option<Rows>,
    /// Times the model / the filtered rows were rebuilt (tests: not per frame).
    pub builds: usize,
    pub filters: usize,
}

pub(crate) struct Model {
    key: (i64, u64),
    /// Default locale first.
    pub locales: Vec<String>,
    pub keys: Vec<String>,
    /// `texts[key][locale]`.
    pub texts: Vec<Vec<String>>,
    pub issues: Vec<Vec<Option<LocIssue>>>,
    /// Per locale: (missing, untranslated).
    pub counts: Vec<(usize, usize)>,
}

struct Rows {
    key: (i64, u64),
    filter: String,
    missing_only: bool,
    rows: Vec<u32>,
}

impl LocUi {
    pub fn observation(&self) -> Value {
        let counts = self.model.as_ref().map(|m| {
            m.locales
                .iter()
                .zip(&m.counts)
                .map(|(l, (missing, untranslated))| {
                    (
                        l.clone(),
                        json!({"missing":missing,"untranslated":untranslated}),
                    )
                })
                .collect::<serde_json::Map<_, _>>()
        });
        json!({
            "filter":self.filter,
            "missing_only":self.missing_only,
            "rows":self.rows.as_ref().map(|r| r.rows.len()),
            "locales":counts,
            "editing":self.editing.as_ref().map(|(k, l, ..)| format!("{l}/{k}")),
        })
    }
}

impl Model {
    fn build(key: (i64, u64), world: &axiom_core::World) -> Option<Self> {
        let doc: axiom_core::gameplay::UiDocument =
            serde_json::from_value(world.resources.get(ops::UI_DOCUMENT)?.clone()).ok()?;
        let mut locales: Vec<String> = vec![doc.locale.clone()];
        locales.extend(doc.catalogs.keys().filter(|l| **l != doc.locale).cloned());
        let default = doc.catalogs.get(&doc.locale)?;
        let keys: Vec<String> = default.keys().cloned().collect();
        let mut texts = Vec::with_capacity(keys.len());
        let mut issues = Vec::with_capacity(keys.len());
        let mut counts = vec![(0, 0); locales.len()];
        for k in &keys {
            let base = default.get(k).map(String::as_str);
            let mut row = Vec::with_capacity(locales.len());
            let mut row_issues = Vec::with_capacity(locales.len());
            for (i, l) in locales.iter().enumerate() {
                let text = doc
                    .catalogs
                    .get(l)
                    .and_then(|c| c.get(k))
                    .cloned()
                    .unwrap_or_default();
                let issue = ops::loc_issue(k, &text, base, i == 0);
                match issue {
                    Some(LocIssue::Missing) => counts[i].0 += 1,
                    Some(LocIssue::Untranslated) => counts[i].1 += 1,
                    None => {}
                }
                row.push(text);
                row_issues.push(issue);
            }
            texts.push(row);
            issues.push(row_issues);
        }
        Some(Self {
            key,
            locales,
            keys,
            texts,
            issues,
            counts,
        })
    }
}

const FILTER: Control = control!("missing_only");
const ADD_KEY: Control = control!("add_key");
const ADD_LOCALE: Control = control!("add_locale");
const BEFORE: Control = control!("before");
const AFTER: Control = control!("after");
const CREATE: Control = control!("create");

fn spec(scale: f32) -> Spec {
    let (text, muted) = (hex(theme::TEXT), hex(theme::MUTED));
    let mut bar = String::new();
    for line in [
        format!("Text #counts @counts h=24 font=12.5 color={text}\n"),
        format!("Input #filter placeholder=\"Filter keys or text…\" w=170 {FIELD} <-> query\n"),
        FILTER.toggle("\"Missing only\"", ""),
        format!("Text #shown @shown h=24 font=11 color={muted}\n"),
        BEFORE.button("\"<\"", "visible=@paged tooltip=\"Locales before\""),
        AFTER.button("\">\"", "visible=@paged tooltip=\"More locales\""),
        format!("Box w=1 h=18 bg={}\n", hex(theme::BORDER)),
        format!("Input #new_key placeholder=\"new key…\" w=120 {FIELD} <-> key_text -> add_key\n"),
        ADD_KEY.button("\"+ Key\"", ""),
        format!(
            "Input #new_locale placeholder=\"ja\" w=56 {FIELD} <-> locale_text -> add_locale\n"
        ),
        ADD_LOCALE.button("\"+ Locale\"", ""),
    ] {
        bar += "      ";
        bar += &line;
    }
    let document = format!(
        r#"use Studio

Window #root "":
  Column fill gap=6:
    Text #none "This world has no ui.document, so there is nothing to translate." visible=@none h=20 font=12.5 color={muted}
    Row visible=@none:
      {create}    WrapRow #bar gap=6 align=center visible=@some:
{bar}    Row #head gap=0 h=22 align=center visible=@some:
      Text "KEY" w=@key_w font=11 color={muted}
      for l in @locales key=l.id:
        Row w=@l.w h=22 gap=6 align=center:
          Text @l.name font=12.5 weight=600 color={text}
          Text "default" visible=@l.first font=11 color={muted}
          Text @l.missing visible=@l.has_missing font=11 color={error}
          Text @l.same visible=@l.has_same hit fill truncate=true tooltip=@l.same font=11 color={warning}
          Button "x" w=20 h=20 radius=5 font=11 weight=400 bg={control} border={control} color={text} visible=@l.removable tooltip="Remove this locale" -> remove_locale(@l.id)
    Overlay #grid fill clip=true visible=@some:
      Rows #rows fill
      Input #cell x=@cell_x y=@cell_y w=@cell_w {FIELD} visible=@editing <-> cell -> set
"#,
        create = CREATE.button("\"Create UI Document\"", ""),
        control = hex(theme::CONTROL),
        error = hex(theme::ERROR),
        warning = hex(theme::WARNING),
    );
    let _ = scale;
    Spec {
        document,
        widgets: vec![],
    }
}

/// What of a row a click is on.
#[derive(PartialEq)]
enum Part {
    Key,
    Delete,
    /// Of the locales on screen.
    Locale(usize),
}

fn id_of(key: &str) -> u64 {
    Key::default().add(key).finish()
}

/// The locales on screen and how wide each column is.
#[derive(Clone, Copy)]
struct Columns {
    first: usize,
    count: usize,
    width: f32,
    /// Of the column of the keys.
    key: f32,
}

impl Columns {
    fn of(width: f32, locales: usize, first: usize) -> Self {
        // The scroll bar has its place too.
        let width = width - 12.0;
        let key = (width - COLUMN).clamp(LEAST_KEY, KEY_COLUMN);
        let room = (width - key).max(TOOL);
        let count = ((room / COLUMN) as usize).clamp(1, locales.max(1));
        Self {
            first: first.min(locales.saturating_sub(count)),
            count,
            width: room / count as f32,
            key,
        }
    }

    fn locales<'a>(&self, m: &'a Model) -> impl Iterator<Item = (usize, &'a String)> {
        let all = m.locales.iter().enumerate();
        all.skip(self.first).take(self.count)
    }
}

impl Editor {
    /// One catalog edit (`ACL: loc set|key|locale ..`).
    pub(super) fn loc_edit(&mut self, edit: &LocEdit) -> Option<Action> {
        let result = ops::edit_localization(&self.world, edit);
        self.tuning_write(result)
    }

    /// The edits of one frame, each on what the one before made, as one write: every edit
    /// replaces the document.
    fn loc_edits(&mut self, edits: &[LocEdit]) -> Option<Action> {
        if let [edit] = edits {
            return self.loc_edit(edit);
        }
        // The document alone: a world can be large.
        let mut world = axiom_core::World::empty("localization");
        let document = self.world.resources.get(ops::UI_DOCUMENT)?;
        let name = ops::UI_DOCUMENT.to_owned();
        world.resources.insert(name, document.clone());
        let mut all = vec![];
        for edit in edits {
            let made = ops::edit_localization(&world, edit).and_then(|made| {
                let mut next = world.clone();
                for edit in &made {
                    edit.clone().apply(&mut next, &self.registry)?;
                }
                world = next;
                Ok(made)
            });
            match made {
                Ok(made) => all.extend(made),
                Err(error) => self.problem(&error),
            }
        }
        self.tuning_write(Ok(all))
    }

    /// Brings the model and the filtered rows up to the world and the filter.
    fn loc_refresh(&mut self) {
        let key = (self.rev, self.world_version);
        let st = &mut self.tuning.loc;
        if st.model.as_ref().is_none_or(|m| m.key != key) {
            st.model = Model::build(key, &self.world);
            st.builds += 1;
            // A cell being edited stays open across revisions (its key/locale are names).
        }
        let stale = st.rows.as_ref().is_none_or(|r| {
            r.key != key || r.filter != st.filter || r.missing_only != st.missing_only
        });
        let Some(m) = st.model.as_ref().filter(|_| stale) else {
            return;
        };
        let needle = st.filter.trim().to_lowercase();
        let found = |text: &String| text.to_lowercase().contains(&needle);
        let shown = |&i: &usize| {
            (!st.missing_only || m.issues[i].iter().any(Option::is_some))
                && (needle.is_empty() || found(&m.keys[i]) || m.texts[i].iter().any(found))
        };
        st.rows = Some(Rows {
            key,
            filter: st.filter.clone(),
            missing_only: st.missing_only,
            rows: (0..m.keys.len()).filter(shown).map(|i| i as u32).collect(),
        });
        st.filters += 1;
    }

    /// The Localization tab body.
    pub(super) fn localization_tab(&mut self, ui: &mut Ui, actions: &mut Vec<Action>) {
        self.show_panel(ui, "localization", spec, |e, ui, panel| {
            e.localization_frame(ui, panel, actions)
        });
    }

    fn localization_frame(
        &mut self,
        ui: &mut Ui,
        panel: &mut Panel,
        actions: &mut Vec<Action>,
    ) -> anyhow::Result<()> {
        panel.begin(ui)?;
        let editable = !self.previewing;
        // An open cell first: a click on another one opens that after it.
        let mut edits = vec![];
        self.loc_cell(ui, panel, &mut edits);
        // Then the rows, as they were drawn: a control can turn the page.
        self.loc_clicks(panel, editable, &mut edits);
        for (name, shown) in [
            ("query", "query_shown"),
            ("key_text", "key_shown"),
            ("locale_text", "locale_shown"),
        ] {
            if let Some(typed) = parts::typed(panel, [name, shown]) {
                let st = &mut self.tuning.loc;
                let field = match name {
                    "query" => &mut st.filter,
                    "key_text" => &mut st.new_key,
                    _ => &mut st.new_locale,
                };
                typed.clone_into(field);
            }
        }
        for action in panel.take() {
            let st = &mut self.tuning.loc;
            match action.name.as_str() {
                "missing_only" => st.missing_only = !st.missing_only,
                "before" => st.first = st.first.saturating_sub(1),
                "after" => st.first += 1,
                "add_key" if editable && !st.new_key.trim().is_empty() => {
                    let key = std::mem::take(&mut st.new_key).trim().to_owned();
                    let text = String::new();
                    edits.push(LocEdit::AddKey { key, text });
                }
                "add_locale" if editable && !st.new_locale.trim().is_empty() => {
                    let locale = std::mem::take(&mut st.new_locale).trim().to_owned();
                    edits.push(LocEdit::AddLocale { locale, from: None });
                }
                "remove_locale" if editable => {
                    let locale = action.args.into_iter().next();
                    edits.extend(locale.map(|locale| LocEdit::RemoveLocale { locale }));
                }
                "create" if editable => match self.run_command("asset.new_ui_document") {
                    Ok(more) => actions.extend(more),
                    Err(e) => self.set_error(format!("{e:#}")),
                },
                _ => {}
            }
        }
        self.loc_refresh();
        let mut st = std::mem::take(&mut self.tuning.loc);
        let mut open = false;
        let mut columns = None;
        let result = panel.end(ui, Some("rows"), |panel| {
            let mut v = panel.values();
            v.flag("none", st.model.is_none());
            v.flag("some", st.model.is_some());
            CREATE.blocked(&mut v, (!editable).then_some("Stop Play first"));
            let Some(m) = &st.model else { return };
            let size = panel.size("rows");
            let c = Columns::of(size.x, m.locales.len(), st.first);
            columns = Some(c);
            st.write(m, &c, panel, editable);
            open = st.write_cell(m, &c, panel);
        });
        if let Some(c) = &columns {
            st.first = c.first;
        }
        #[cfg(test)]
        {
            let create = panel.rect("create").filter(|_| st.model.is_none());
            (self.rects).extend(create.map(|r| ("loc:create".to_owned(), r)));
        }
        #[cfg(test)]
        if let (Some(m), Some(c)) = (&st.model, &columns) {
            st.mark(m, c, panel, &mut self.rects);
        }
        if let Some((key, locale, text, focused)) = &mut st.editing {
            if !*focused && open {
                panel.focus(ui.ctx(), "cell");
                *focused = true;
                ui.ctx().request_repaint();
            } else if !open {
                // Scrolled or filtered away: as clicking elsewhere.
                edits.push(LocEdit::Set {
                    locale: std::mem::take(locale),
                    key: std::mem::take(key),
                    text: std::mem::take(text),
                });
            }
        }
        if !open && st.editing.as_ref().is_some_and(|(key, ..)| key.is_empty()) {
            st.editing = None;
        }
        self.tuning.loc = st;
        if !edits.is_empty() {
            actions.extend(self.loc_edits(&edits));
        }
        result
    }

    /// The cell that is edited: Enter, Tab and a click elsewhere commit it, Escape does not.
    fn loc_cell(&mut self, ui: &Ui, panel: &mut Panel, edits: &mut Vec<LocEdit>) {
        let st = &mut self.tuning.loc;
        let Some((.., text, true)) = &mut st.editing else {
            return;
        };
        if let Some(typed) = panel.session().state_str("cell") {
            if typed != text {
                typed.clone_into(text);
            }
        }
        if panel.pressed(ui, ui_shell::Key::Escape) || self.previewing {
            st.editing = None;
        } else if !panel.has_focus("cell") || panel.pressed(ui, ui_shell::Key::Enter) {
            // One revision, none if it is unchanged.
            let (key, locale, text, _) = st.editing.take().expect("matched above");
            edits.push(LocEdit::Set { locale, key, text });
        }
    }

    fn loc_clicks(&mut self, panel: &mut Panel, editable: bool, edits: &mut Vec<LocEdit>) {
        let width = panel.size("rows").x;
        let mut rows = panel.rows();
        if !panel.holds() {
            // Also when the panel was hidden with a button down.
            rows.release();
        }
        let clicks: Vec<Click> = rows.clicks().collect();
        drop(rows);
        for click in clicks {
            let st = &mut self.tuning.loc;
            let Some(m) = st.model.as_ref().filter(|_| editable) else {
                continue;
            };
            let c = Columns::of(width, m.locales.len(), st.first);
            let part = click.part(|x, _| {
                if x >= c.key - GAP * 0.5 {
                    Part::Locale(((x - c.key).max(0.0) / c.width) as usize)
                } else if x >= c.key - TOOL - GAP * 1.5 {
                    Part::Delete
                } else {
                    Part::Key
                }
            });
            let row = m.keys.iter().position(|key| id_of(key) == click.id);
            let (Some(part), Some(row)) = (part, row) else {
                continue;
            };
            let key = m.keys[row].clone();
            match part {
                _ if click.button != PointerButton::Left => {}
                Part::Delete => {
                    edits.push(LocEdit::RemoveKey { key });
                }
                Part::Locale(at) => {
                    let at = c.first + at.min(c.count - 1);
                    let text = m.texts[row][at].clone();
                    st.editing = Some((key, m.locales[at].clone(), text, false));
                }
                Part::Key => {}
            }
        }
    }
}

impl LocUi {
    fn write(&self, m: &Model, c: &Columns, panel: &mut Panel, editable: bool) {
        let shown = self.rows.as_ref().map_or(&[][..], |r| &r.rows);
        let size = panel.size("rows");
        let mut key = Key::default();
        key.add((m.key, &self.filter, self.missing_only, c.first, c.count));
        key.nums([c.width, c.key]);
        let open = self.editing.as_ref().map(|(key, locale, ..)| (key, locale));
        key.add(open);
        let mut rows = panel.rows();
        rows.height = ROW;
        rows.fields = true;
        let mut shape = Key::default();
        shape.nums([c.width, c.key]);
        c.locales(m).for_each(|(_, locale)| {
            shape.add(locale);
        });
        rows.shape = shape.finish();
        let changed = rows.fill(size.y, shown.len(), key.finish(), |at, row| {
            m.write(row, shown[at] as usize, c, open);
        });
        drop(rows);
        if changed {
            panel.redraw();
        }
        let v = &mut panel.values();
        v.length("key_w", c.key);
        let (keys, locales) = (m.keys.len(), m.locales.len());
        v.text("counts", format_args!("{keys} keys · {locales} locales"));
        v.text("shown", format_args!("{} shown", shown.len()));
        for name in ["query", "query_shown"] {
            v.text(name, &self.filter);
        }
        for name in ["key_text", "key_shown"] {
            v.text(name, &self.new_key);
        }
        for name in ["locale_text", "locale_shown"] {
            v.text(name, &self.new_locale);
        }
        FILTER.on(v, self.missing_only);
        let play = (!editable).then_some("Stop Play first");
        let empty = |text: &str| text.trim().is_empty().then_some("Type its name first");
        ADD_KEY.blocked(v, play.or(empty(&self.new_key)));
        ADD_LOCALE.blocked(v, play.or(empty(&self.new_locale)));
        v.flag("paged", locales > c.count);
        BEFORE.blocked(v, (c.first == 0).then_some("The first ones are shown"));
        let last = c.first + c.count >= locales;
        AFTER.blocked(v, last.then_some("The last ones are shown"));
        let mut key = Key::default();
        key.add((m.key, c.first, c.count, editable));
        key.nums([c.width]);
        parts::list(v, ["locales", "locales_key"], key, || {
            let item = |(at, name): (usize, &String)| {
                let (missing, same) = m.counts[at];
                let width = TypedValue::Length(axiom_ui::Length::Px(c.width));
                parts::record([
                    ("id", parts::text(name)),
                    ("name", parts::text(name)),
                    ("w", width),
                    ("first", TypedValue::Bool(at == 0)),
                    ("missing", parts::text(format_args!("{missing} missing"))),
                    ("has_missing", TypedValue::Bool(missing > 0)),
                    ("same", parts::text(format_args!("{same} untranslated"))),
                    ("has_same", TypedValue::Bool(same > 0)),
                    ("removable", TypedValue::Bool(at > 0 && editable)),
                ])
            };
            c.locales(m).map(item).collect()
        });
    }

    /// Puts the field over the cell that is edited. `false`: that is not on screen.
    fn write_cell(&self, m: &Model, c: &Columns, panel: &mut Panel) -> bool {
        let place = self.editing.as_ref().and_then(|(key, locale, ..)| {
            let row = m.keys.iter().position(|k| k == key)?;
            let shown = &self.rows.as_ref()?.rows;
            let row = shown.iter().position(|&i| i as usize == row)?;
            let (at, _) = c.locales(m).find(|(_, l)| *l == locale)?;
            let size = panel.size("rows");
            let all = axiom_ui::Rect::new(0.0, 0.0, size.x, size.y);
            let place = panel.rows().place(all, row)?;
            // A row that is partly out keeps its field as long as its middle is in.
            let middle = place.y + place.h * 0.5;
            let x = c.key + (at - c.first) as f32 * c.width;
            (0.0..size.y).contains(&middle).then_some([x, place.y])
        });
        let mut v = panel.values();
        v.flag("editing", place.is_some());
        if let (Some([x, y]), Some((.., text, _))) = (place, &self.editing) {
            v.length("cell_x", x);
            v.length("cell_y", y);
            v.length("cell_w", c.width - GAP);
            v.text("cell", text);
        }
        place.is_some()
    }

    #[cfg(test)]
    fn mark(
        &self,
        m: &Model,
        c: &Columns,
        panel: &mut Panel,
        rects: &mut std::collections::HashMap<String, ui_shell::Rect>,
    ) {
        rects.retain(|key, _| !key.starts_with("loc:"));
        for id in [
            "filter",
            "missing_only",
            "new_key",
            "add_key",
            "new_locale",
            "add_locale",
            "before",
            "after",
        ] {
            rects.extend(panel.rect(id).map(|r| (format!("loc:{id}"), r)));
        }
        let shown = self.rows.as_ref().map_or(&[][..], |r| &r.rows);
        for (n, &row) in shown.iter().enumerate() {
            let Some(place) = panel.row_rect("rows", n) else {
                continue;
            };
            let key = &m.keys[row as usize];
            let part = |x: f32, w: f32| {
                let min = place.min + ui_shell::vec2(x, 0.0);
                ui_shell::Rect::from_min_size(min, ui_shell::vec2(w, place.height()))
            };
            for (at, l) in c.locales(m) {
                let x = c.key + (at - c.first) as f32 * c.width;
                rects.insert(format!("loc:cell:{l}:{key}"), part(x, c.width - GAP));
            }
            let x = c.key - TOOL - GAP;
            rects.insert(format!("loc:remove_key:{key}"), part(x, TOOL));
        }
        // The items of a loop have no name of their own: found by what they say.
        let mut removes = panel.text_places("x").unwrap().into_iter();
        let mut said = std::collections::HashMap::<String, usize>::new();
        for (at, l) in c.locales(m) {
            if at > 0 {
                let place = removes.next();
                rects.extend(place.map(|r| (format!("loc:remove_locale:{l}"), r)));
            }
            let (missing, _) = m.counts[at];
            if missing > 0 {
                let says = format!("{missing} missing");
                let nth = said.entry(says.clone()).or_default();
                let place = panel.text_places(&says).unwrap().into_iter().nth(*nth);
                *nth += 1;
                rects.extend(place.map(|r| (format!("loc:missing:{l}"), r)));
            }
        }
    }
}

impl Model {
    fn write(&self, row: &mut Row, at: usize, c: &Columns, open: Option<(&String, &String)>) {
        let key = &self.keys[at];
        row.id(id_of(key)).tip(key);
        row.add(Cell::Text(Text {
            text: key.clone(),
            color: theme::TEXT,
            size: 12.0,
            mono: true,
            width: c.key - TOOL - GAP * 2.0 - 6.0,
            cut: false,
        }));
        row.add(Cell::Tool(Icon::Delete, None));
        for (l, locale) in c.locales(self) {
            let text = &self.texts[at][l];
            let (back, ink) = match self.issues[at][l] {
                Some(LocIssue::Missing) => (theme::ERROR.gamma_multiply(0.18), theme::MUTED),
                Some(LocIssue::Untranslated) => (theme::WARNING.gamma_multiply(0.14), theme::TEXT),
                None => (theme::FIELD, theme::TEXT),
            };
            let shown = if text.is_empty() { "(missing)" } else { text };
            // The field is over it.
            let edited = open == Some((key, locale));
            row.add(Cell::Field {
                text: if edited { String::new() } else { shown.into() },
                ink,
                back,
                width: c.width - GAP,
            });
            let says = match self.issues[at][l] {
                Some(LocIssue::Missing) => "missing: empty or still the key".into(),
                Some(LocIssue::Untranslated) => format!("same text as {}", self.locales[0]),
                None => super::ui::truncate(text, 80),
            };
            row.tip("\n").tip(locale).tip(": ").tip(&says);
        }
        row.tip("\nThe bin removes the key from every locale");
    }
}
