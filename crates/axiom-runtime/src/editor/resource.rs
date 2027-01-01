use super::bars::{hex, Values};
use super::canvas::Key;
use super::form_view::{self, About, FormView, FORM};
use super::panel::{Panel, Spec};
use super::parts::{self, control, Control, FIELD};
use super::{form, theme, Action, Editor};
use crate::ui_shell::Ui;
use anyhow::{Context, Result};
use axiom_core::{local::Target, ops::ArrayEdit, CoreEdit, Edit, Request, World};
use serde_json::Value;

const APPLY: Control = control!("apply");
const PREVIEW: Control = control!("preview");
const RELOAD: Control = control!("reload");
const COPY: Control = control!("copy");
const LOAD: Control = control!("load");
const AS_FORM: Control = control!("form_mode");
const AS_JSON: Control = control!("json_mode");

fn spec(_scale: f32) -> Spec {
    let (muted, warning) = (hex(theme::MUTED), hex(theme::WARNING));
    let locked = "disabled=@modes_off disabled_tooltip=\"Apply or reload the changes first\"";
    let document = format!(
        r#"use Studio

Window #root "":
  Column fill gap=6:
    Text @title pad=0 h=20 font=12.5 weight=600 font_family=monospace color={text}
    Text @trouble pad=0 visible=@in_trouble wrap=true font=11.5 color={warning}
    WrapRow gap=6 align=center:
      {apply}      {preview}      {reload}      {copy}    Row gap=6 align=center:
      Input #pointer placeholder="JSON pointer, e.g. /abilities/slash2" fill {FIELD} disabled=@pointer_off <-> pointer -> load
      {load}    Text #caption @caption pad=0 font=11 color={muted}
    Row gap=6 align=center visible=@has_form:
      {as_form}      {as_json}      Input #filter placeholder="Filter fields" fill {FIELD} visible=@form <-> filter
{FORM}    TextArea #json fill visible=@as_json font=12 font_family=monospace disabled=@json_off <-> json
"#,
        text = hex(theme::TEXT),
        apply = APPLY.button("\"Apply\"", ""),
        preview = PREVIEW.button("\"Preview\"", ""),
        reload = RELOAD.button("\"Reload\"", ""),
        copy = COPY.button(
            "\"Copy JSON\"",
            "tooltip=\"The request that writes the changes\""
        ),
        load = LOAD.button("\"Load fields\"", ""),
        as_form = AS_FORM.toggle("\"Form\"", locked),
        as_json = AS_JSON.toggle("\"JSON\"", locked),
    );
    Spec {
        document,
        widgets: vec![],
    }
}

/// What a frame of the panel asks of the editor.
#[derive(Default)]
struct Asked {
    write: Option<Result<Request>>,
    reload: bool,
    array: Option<(String, ArrayEdit)>,
}

/// A form of the part of a resource at `field`; what else there is to say about it is the
/// caller's.
fn about<'a>(
    world: &'a World,
    world_version: u64,
    spec: &'a form::Spec,
    field: &str,
    base: &'a Value,
) -> About<'a> {
    static AUTO: std::sync::LazyLock<form::Spec> = std::sync::LazyLock::new(form::Spec::auto);
    let spec = spec.at(field).unwrap_or(&AUTO);
    form_view::plain(world, world_version, spec, base, false)
}

pub(super) struct ResourceDraft {
    pub rev: i64,
    pub id: String,
    pub field: String,
    pub field_input: String,
    text: String,
    pub dirty: bool,
    /// True only after a projection loaded successfully. A failed root load must never
    /// allow an empty editor to be written back as a whole-resource replacement.
    pub loaded: bool,
    /// Schema-guided form over the loaded projection (objects only) and its baseline; only
    /// changed leaves are written, as `set_field` edits.
    pub form: Option<Value>,
    form_base: Value,
    pub form_mode: bool,
    view: FormView,
}
impl ResourceDraft {
    pub fn load(&mut self, world: &World) -> Result<()> {
        let source = world
            .resources
            .get(&self.id)
            .context("resource was removed")?;
        let field = self.field_input.trim();
        let value = if field.is_empty() {
            source
        } else {
            source
                .pointer(field)
                .context("JSON pointer does not exist")?
        };
        let text = serde_json::to_string_pretty(value)?;
        anyhow::ensure!(
            text.len() <= 65536,
            "resource projection exceeds 64 KiB; choose a narrower JSON pointer"
        );
        self.field = field.into();
        self.form = value.is_object().then(|| value.clone());
        self.form_base = value.clone();
        self.form_mode = self.form.is_some();
        self.text = text;
        self.dirty = false;
        self.loaded = true;
        self.view = FormView::default();
        Ok(())
    }

    /// The same projection of `world`, which came in place of this one's: what is open and
    /// typed stays.
    pub(super) fn reload(&mut self, world: &World, before: Option<Self>) {
        if self.load(world).is_err() {
            return;
        }
        let Some(before) = before.filter(|b| b.id == self.id && b.field == self.field) else {
            return;
        };
        self.view = before.view;
    }

    /// What the controls of the panel are about.
    fn subject(&self) -> u64 {
        Key::default().add((&self.id, &self.field)).finish()
    }

    fn write(&self, v: &mut Values, has_form: bool, stale: bool, typing: bool) {
        v.text("title", &self.id);
        let trouble = if stale {
            "Stale draft. Copy your edits or reload the committed resource."
        } else if !self.loaded {
            "Nothing loaded. Enter a JSON pointer and press Load fields."
        } else {
            ""
        };
        v.text("trouble", trouble);
        v.flag("in_trouble", !trouble.is_empty());
        let same = (!self.dirty && !typing).then_some("Nothing was changed");
        let why = Some(trouble).filter(|t| !t.is_empty()).or(same);
        APPLY.blocked(v, why);
        PREVIEW.blocked(v, why);
        RELOAD.ready(v, theme::TEXT);
        COPY.blocked(v, (!self.loaded).then_some("Nothing is loaded"));
        let locked = (self.dirty || stale).then_some("Apply or reload the changes first");
        LOAD.blocked(v, locked);
        v.flag("pointer_off", locked.is_some());
        for name in ["pointer", "pointer_shown"] {
            v.text(name, &self.field_input);
        }
        match (self.loaded, &*self.field) {
            (false, _) => v.text("caption", "Read-only until a projection loads"),
            (true, "") => v.text("caption", "Editing resource"),
            (true, field) => v.text("caption", format_args!("Editing {field}")),
        }
        v.flag("has_form", has_form);
        v.flag("modes_off", self.dirty);
        AS_FORM.on(v, self.form_mode);
        AS_JSON.on(v, !self.form_mode);
        v.flag("as_json", !self.form_mode);
        v.flag("json_off", stale || !self.loaded);
        if !self.form_mode {
            for name in ["json", "json_shown"] {
                v.text(name, &self.text);
            }
        }
    }
    /// Live Inspector: the form values were just sent as a write and become the baseline.
    pub(super) fn mark_committed(&mut self) {
        if let Some(form) = &self.form {
            self.form_base = form.clone();
        }
        self.dirty = false;
    }

    pub(super) fn request(&self, preview: bool) -> Result<Request> {
        anyhow::ensure!(
            self.loaded,
            "no resource projection is loaded; choose a narrower JSON pointer and load it first"
        );
        let target = Target::Resource {
            id: self.id.clone(),
        };
        let edits = match self.form.as_ref().filter(|_| self.form_mode) {
            Some(form) => {
                let mut leaves = vec![];
                super::form::changes(&self.form_base, form, "", &mut leaves);
                anyhow::ensure!(!leaves.is_empty(), "no field changed");
                leaves
                    .into_iter()
                    .map(|(pointer, value)| {
                        Edit::Core(CoreEdit::SetField {
                            target: target.clone(),
                            field: format!("{}{pointer}", self.field),
                            value,
                        })
                    })
                    .collect()
            }
            None => {
                let value: Value = serde_json::from_str(&self.text)?;
                vec![Edit::Core(if self.field.is_empty() {
                    CoreEdit::PutObject { target, value }
                } else {
                    CoreEdit::SetField {
                        target,
                        field: self.field.clone(),
                        value,
                    }
                })]
            }
        };
        let expected_rev = Some(self.rev);
        Ok(if preview {
            Request::Preview {
                expected_rev,
                edits,
            }
        } else {
            Request::Apply {
                expected_rev,
                edits,
            }
        })
    }
}
impl Editor {
    pub(super) fn open_resource(&mut self, id: &str) {
        self.select(None);
        if !self.world.resources.contains_key(id) {
            return;
        }
        let mut draft = ResourceDraft {
            rev: self.rev,
            id: id.into(),
            field: String::new(),
            field_input: String::new(),
            text: String::new(),
            dirty: false,
            loaded: false,
            form: None,
            form_base: Value::Null,
            form_mode: false,
            view: FormView::default(),
        };
        if let Err(error) = draft.load(&self.world) {
            self.set_error(format!("{error:#}"));
        }
        self.resource = Some(draft);
    }
    /// Resource form array buttons (`ACL: append|insert|remove|reorder resources[id=R] F ..`).
    pub(super) fn edit_resource_array(
        &mut self,
        id: &str,
        field: &str,
        edit: &axiom_core::ops::ArrayEdit,
    ) -> Option<Action> {
        let mut select =
            axiom_core::local::Selection::all(axiom_core::local::Collection::Resources);
        select.ids = vec![id.to_owned()];
        let result = axiom_core::ops::edit_array(&self.world, &self.registry, &select, field, edit);
        self.op_write(result, None)
    }

    pub(super) fn resource_inspector(&mut self, ui: &mut Ui, actions: &mut Vec<Action>) {
        self.show_panel(ui, "resource", spec, |e, ui, panel| {
            let Some(mut draft) = e.resource.take() else {
                return Ok(());
            };
            let mut asked = Asked::default();
            let result = e.resource_frame(ui, panel, &mut draft, &mut asked);
            e.resource = Some(draft);
            e.resource_asked(ui, asked, actions);
            result
        });
    }

    fn resource_frame(
        &mut self,
        ui: &mut Ui,
        panel: &mut Panel,
        draft: &mut ResourceDraft,
        asked: &mut Asked,
    ) -> Result<()> {
        panel.about(draft.subject());
        panel.begin(ui)?;
        let world = self.world.clone();
        let spec = self.specs.get(&self.registry, &world, &draft.id);
        let editable = draft.rev == self.rev && draft.loaded;
        let picked = self.take_pick("resource");
        for (names, field) in [
            (["pointer", "pointer_shown"], &mut draft.field_input),
            (["filter", "filter_shown"], &mut self.field_filter),
        ] {
            if let Some(typed) = parts::typed(panel, names) {
                typed.clone_into(field);
            }
        }
        if editable && !draft.form_mode {
            if let Some(typed) = parts::typed(panel, ["json", "json_shown"]) {
                typed.clone_into(&mut draft.text);
                draft.dirty = true;
            }
        }
        let given = panel.take();
        let mut menu = None;
        let filter = self.field_filter.trim().to_lowercase();
        let version = self.world_version;
        if let Some(form) = draft.form.as_mut().filter(|_| draft.form_mode) {
            let arrays = editable && !draft.dirty;
            let about = about(&world, version, &spec, &draft.field, &draft.form_base);
            let about = About {
                filter: &filter,
                editable,
                arrays: Some(arrays),
                ..about
            };
            let heard = draft.view.input(ui, panel, &about, form, picked);
            draft.dirty |= heard.changed;
            menu = heard.menu;
            let field = &draft.field;
            // Not on top of an edit that is not written: its pointer is of the array as it is.
            let array = heard.array.filter(|_| !draft.dirty);
            asked.array = array.map(|(at, edit)| (format!("{field}{at}"), edit));
        }
        for action in given {
            match action.name.as_str() {
                name @ ("apply" | "preview") if editable && draft.dirty => {
                    asked.write = Some(draft.request(name == "preview"));
                }
                "copy" if draft.loaded => match draft.request(false) {
                    Ok(request) => ui.ctx().copy_text(serde_json::to_string_pretty(&request)?),
                    Err(error) => asked.write = Some(Err(error)),
                },
                "reload" => {
                    draft.view.close();
                    asked.reload = true;
                }
                "load" if !draft.dirty && draft.rev == self.rev => {
                    if let Err(error) = draft.load(&world) {
                        asked.write = Some(Err(error));
                    }
                }
                name @ ("form_mode" | "json_mode") if !draft.dirty && draft.form.is_some() => {
                    draft.form_mode = name == "form_mode";
                    draft.view.close();
                }
                _ => {}
            }
        }
        // It can be another projection now.
        let editable = draft.rev == self.rev && draft.loaded;
        let stale = draft.rev != self.rev;
        let mut form = draft.form.take();
        let mut view = std::mem::take(&mut draft.view);
        let about = About {
            filter: &filter,
            editable,
            arrays: Some(editable && !draft.dirty),
            ..about(&world, version, &spec, &draft.field, &draft.form_base)
        };
        let typing = view.typing();
        let list = draft.form_mode.then_some("rows");
        let result = panel.end(ui, list, |panel| {
            let v = &mut panel.values();
            draft.write(v, form.is_some(), stale, typing);
            for name in ["filter", "filter_shown"] {
                v.text(name, &self.field_filter);
            }
            match form.as_ref().filter(|_| draft.form_mode) {
                Some(form) => view.write(panel, &about, form),
                None => panel.values().flag("form", false),
            }
        });
        if let Some(form) = form.as_mut().filter(|_| draft.form_mode) {
            if view.after(ui, panel, &about, form) {
                draft.dirty = true;
                ui.ctx().request_repaint();
            }
        }
        #[cfg(test)]
        view.mark(
            panel,
            form.as_ref().filter(|_| draft.form_mode),
            &about,
            &mut self.rects,
        );
        (draft.form, draft.view) = (form, view);
        if let Some(menu) = menu {
            self.open_form_menu(ui, "resource", menu);
        }
        panel.drew(draft.subject());
        result
    }

    fn resource_asked(&mut self, ui: &Ui, asked: Asked, actions: &mut Vec<Action>) {
        let live = self.prefs.live_inspector && self.saving == 0;
        let Some(draft) = &mut self.resource else {
            return;
        };
        let id = draft.id.clone();
        match asked.write {
            Some(Ok(request)) => actions.push(Action::Write {
                request,
                select: None,
            }),
            Some(Err(error)) => self.set_error(format!("{error:#}")),
            // Live: an edited form commits once nothing is held or typed any more, one
            // revision per interaction.
            None if live && draft.dirty && draft.form_mode && !asked.reload => {
                let held = ui.input(|i| i.pointer.any_down());
                let current = draft.loaded && draft.rev == self.rev;
                if current && !held && !super::panel::typing(ui.ctx()) {
                    // An error: it was changed back.
                    if let Ok(request) = draft.request(false) {
                        actions.push(Action::Write {
                            request,
                            select: None,
                        });
                    }
                    draft.mark_committed();
                } else if current && !held {
                    // The field that was typed in still has the keyboard for a frame.
                    let soon = std::time::Duration::from_millis(50);
                    ui.ctx().request_repaint_after(soon);
                }
            }
            None => {}
        }
        if asked.reload {
            self.reset_draft();
        }
        if let Some((field, edit)) = asked.array {
            actions.extend(self.edit_resource_array(&id, &field, &edit));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::panel_tests::Harness;
    use super::*;
    use crate::ui_shell;
    use serde_json::json;
    #[test]
    fn resource_inspector_edits_one_projection_and_retains_a_conflicted_draft() {
        let registry = crate::installed_registry();
        let world = axiom_core::ContentPackage::load(
            concat!(env!("CARGO_MANIFEST_DIR"), "/../../content/action"),
            &registry.authoring,
        )
        .unwrap()
        .world;
        let mut store = axiom_core::Store::memory_with(registry.authoring, world.clone()).unwrap();
        let mut editor = Editor::new(world, 1, Some("action.abilities".into()));
        let draft = editor.resource.as_mut().unwrap();
        draft.field_input = "/abilities/slash2/dodge_window".into();
        draft.load(&editor.world).unwrap();
        // The projection is an object, so it opens as a form; this test edits raw JSON.
        assert!(draft.form_mode);
        draft.form_mode = false;
        draft.text = json!({"start":25,"end":70}).to_string();
        draft.dirty = true;
        let preview = store.execute(draft.request(true).unwrap()).unwrap();
        assert_eq!(preview["diff"]["changes"].as_array().unwrap().len(), 1);
        let apply = draft.request(false).unwrap();
        assert_eq!(store.execute(apply).unwrap()["rev"], 2);
        let (rev, world) = store.current().unwrap();
        editor.update(rev, world, false);
        assert!(editor.dirty());
        assert_eq!(editor.resource.as_ref().unwrap().rev, 1);
        assert!(store
            .execute(editor.resource.as_ref().unwrap().request(false).unwrap())
            .is_err());
        editor.reset_draft();
        assert!(!editor.dirty());
        assert_eq!(
            editor.resource.as_ref().unwrap().field,
            "/abilities/slash2/dodge_window"
        );
        assert_eq!(editor.resource.as_ref().unwrap().rev, 2);
    }

    /// The registry with a resource that can be anything.
    fn registry() -> axiom_core::Registry {
        let mut registry = crate::installed_registry().authoring;
        let any = serde_json::Value::Null;
        registry.resource("test.parts", "core", any, |_| Ok(()));
        registry
    }

    /// The Resource panel over `value`, a resource nothing has a schema for.
    fn opened(value: serde_json::Value) -> Harness {
        let mut h = Harness::with(World::empty("parts"), "window.inspector");
        let mut world = World::empty("parts");
        world.resources.insert("test.parts".into(), value);
        h.editor.set_component_hints(&registry());
        h.editor.update(2, world, true);
        h.screen = ui_shell::vec2(1280.0, 1100.0);
        h.editor.open_resource("test.parts");
        h.alone("inspector");
        h
    }

    fn edits(actions: &[Action]) -> Vec<serde_json::Value> {
        let edits = actions.iter().filter_map(|a| match a {
            Action::Write {
                request: Request::Apply { edits, .. },
                ..
            } => Some(json!(edits)),
            _ => None,
        });
        edits.collect()
    }

    /// A click on the item `label` of the menu of the array item `at`.
    fn item(h: &mut Harness, at: &str, label: &str) -> Vec<Action> {
        h.click(h.at(&format!("form:more:{at}")));
        let mut bars = super::super::bars::drive::Driver::sized(&h.editor, [1280, 1100], 1.0);
        assert!(bars.open_panel_menu(&mut h.editor), "no menu");
        let mut actions = bars.pick_open(&mut h.editor, label);
        actions.extend(h.run(vec![]));
        actions
    }

    #[test]
    fn a_field_is_written_when_it_is_left_and_tab_keeps_it_one_write() {
        let mut h = opened(json!({"a": 1.0, "b": 2.0, "c": {"d": 3.0}}));
        let key = |key, pressed| super::super::panel_tests::key(key, pressed);
        h.click(h.at("form:/a"));
        h.run(vec![ui_shell::Event::Text("5".into())]);
        let mut actions = h.run(vec![key(ui_shell::Key::Tab, true)]);
        actions.extend(h.run(vec![]));
        actions.extend(h.run(vec![ui_shell::Event::Text("6".into())]));
        assert!(edits(&actions).is_empty(), "still typing");
        for _ in 0..4 {
            actions.extend(h.run(vec![]));
        }
        assert!(edits(&actions).is_empty(), "still typing");
        actions.extend(h.run(vec![key(ui_shell::Key::Enter, true)]));
        for _ in 0..4 {
            actions.extend(h.run(vec![]));
        }
        let written = edits(&actions);
        assert_eq!(written.len(), 1, "{written:?}");
        let fields: Vec<_> = written[0].as_array().unwrap().iter().collect();
        assert_eq!(fields.len(), 2);
        assert_eq!(
            (&fields[0]["field"], &fields[0]["value"]),
            (&json!("/a"), &json!(5.0))
        );
        assert_eq!(
            (&fields[1]["field"], &fields[1]["value"]),
            (&json!("/b"), &json!(6.0))
        );
        // A drag: one write, with the release.
        let from = h.at("form:/c/d");
        h.press(from, true);
        let mut actions = vec![];
        for by in [10.0, 20.0, 30.0] {
            let at = from + ui_shell::vec2(by, 0.0);
            actions.extend(h.run(vec![ui_shell::Event::PointerMoved(at)]));
        }
        assert!(edits(&actions).is_empty(), "still held");
        assert!(h.editor.dirty());
        let release = ui_shell::Event::PointerButton {
            pos: from + ui_shell::vec2(30.0, 0.0),
            button: ui_shell::PointerButton::Primary,
            pressed: false,
            modifiers: Default::default(),
        };
        actions.extend(h.run(vec![release]));
        for _ in 0..3 {
            actions.extend(h.run(vec![]));
        }
        assert_eq!(edits(&actions).len(), 1);
        // Without live writes it waits for Apply.
        h.editor.prefs.live_inspector = false;
        h.click(h.at("form:/a"));
        h.run(vec![ui_shell::Event::Text("7".into())]);
        let mut actions = h.run(vec![key(ui_shell::Key::Enter, true)]);
        for _ in 0..4 {
            actions.extend(h.run(vec![]));
        }
        assert!(actions.is_empty() && h.editor.dirty());
    }

    #[test]
    fn array_items_are_changed_as_the_command_line_does() {
        let parts =
            json!({"parts": [{"k": 1}, {"k": 2}, {"k": 3}], "names": ["a", "b"], "none": []});
        let after = |edit: &dyn Fn(&mut Harness) -> Vec<Action>, acl: &str| {
            let mut h = opened(parts.clone());
            let start = (*h.editor.world).clone();
            let actions = edit(&mut h);
            let store = || axiom_core::Store::memory_with(registry(), start.clone()).unwrap();
            let mut by_hand = store();
            let [Action::Write { request, .. }] = &actions[..] else {
                panic!("{acl}: {} actions", actions.len());
            };
            let Request::Apply { edits, .. } = request.clone() else {
                panic!("{acl}: no write");
            };
            let request = Request::Apply {
                expected_rev: None,
                edits,
            };
            by_hand.execute(request).unwrap();
            let mut typed = store();
            let request = Request::Acl {
                text: acl.into(),
                preview: false,
                expected_rev: None,
                propose: false,
            };
            typed.execute(request).unwrap();
            let (by_hand, typed) = (by_hand.current().unwrap().1, typed.current().unwrap().1);
            assert_eq!(by_hand.resources, typed.resources, "{acl}");
        };
        after(
            &|h| item(h, "/parts/0", "Move Down"),
            "reorder resources[id=test.parts] parts 0 1",
        );
        after(
            &|h| item(h, "/parts/2", "Move Up"),
            "reorder resources[id=test.parts] parts 2 1",
        );
        after(
            &|h| item(h, "/names/1", "Remove"),
            "remove resources[id=test.parts] names 1",
        );
        after(
            &|h| item(h, "/parts/1", "Insert a Copy Before"),
            "insert resources[id=test.parts] parts 1 {\"k\":2}",
        );
        after(
            &|h| h.click_all("form:add:/names"),
            "append resources[id=test.parts] names \"b\"",
        );
        // Nothing says what is in an empty one, and what is typed is written first.
        let mut h = opened(parts.clone());
        assert!(h.click_all("form:add:/none").is_empty());
        let off = |h: &mut Harness, at: &str| -> Vec<String> {
            h.click(h.at(&format!("form:more:{at}")));
            let menu = h.editor.panel_menu.take().unwrap();
            let items = (menu.items)(&h.editor).into_iter();
            items.filter(|i| i.disabled).map(|i| i.label).collect()
        };
        assert_eq!(off(&mut h, "/parts/0"), ["Move Up"]);
        assert_eq!(off(&mut h, "/parts/2"), ["Move Down"]);
        h.editor.prefs.live_inspector = false;
        let draft = h.editor.resource.as_mut().unwrap();
        draft.form.as_mut().unwrap()["names"][0] = json!("z");
        draft.dirty = true;
        h.frame();
        assert_eq!(off(&mut h, "/parts/1").len(), 4);
        assert!(h.click_all("form:add:/names").is_empty());
    }

    #[test]
    fn a_reload_keeps_what_is_open_and_typed() {
        let start = json!({"box": {"in": {"x": 1.0}}, "speed": 1.0});
        let mut h = opened(start.clone());
        let shown = |h: &Harness| h.editor.rects.contains_key("form:/box/in/x");
        assert!(!shown(&h));
        h.click(h.at("form:/box/in"));
        assert!(shown(&h));
        h.click(h.at("form:/speed"));
        h.run(vec![ui_shell::Event::Text("4".into())]);
        let mut world = (*h.editor.world).clone();
        let resource = world.resources.get_mut("test.parts").unwrap();
        resource["box"]["in"]["x"] = json!(9.0);
        h.editor.update(3, world, false);
        h.frame();
        h.frame();
        assert!(shown(&h));
        let mut actions = h.run(vec![super::super::panel_tests::key(
            ui_shell::Key::Enter,
            true,
        )]);
        for _ in 0..4 {
            actions.extend(h.run(vec![]));
        }
        let form = h.editor.resource.as_ref().unwrap().form.clone().unwrap();
        assert_eq!(form, json!({"box": {"in": {"x": 9.0}}, "speed": 4.0}));
        let written = edits(&actions);
        assert_eq!(written.len(), 1);
        assert_eq!(
            written[0].as_array().unwrap().len(),
            1,
            "only what was typed"
        );
    }

    #[test]
    fn json_and_the_filter_and_a_narrower_part() {
        let mut h = opened(json!({"a": {"needle": 1, "other": 2}, "b": 3}));
        let place = |h: &Harness, id: &str| h.editor.panels.rect_of("resource", id).center();
        h.click(place(&h, "filter"));
        h.run(vec![ui_shell::Event::Text("Needle".into())]);
        h.frame();
        assert!(h.editor.rects.contains_key("form:/a/needle"));
        assert!(!h.editor.rects.contains_key("form:/b"));
        h.key(ui_shell::Key::A, ui_shell::Modifiers::COMMAND);
        h.key(ui_shell::Key::Delete, ui_shell::Modifiers::NONE);
        h.frame();
        assert!(h.editor.rects.contains_key("form:/b"));
        // A narrower part, by Enter.
        h.click(place(&h, "pointer"));
        h.run(vec![ui_shell::Event::Text("/a".into())]);
        h.key(ui_shell::Key::Enter, ui_shell::Modifiers::NONE);
        h.frame();
        assert_eq!(h.editor.resource.as_ref().unwrap().field, "/a");
        assert!(h.editor.rects.contains_key("form:/other"));
        // As JSON it waits for Apply, also with live writes.
        h.click(place(&h, "json_mode"));
        assert!(!h.editor.rects.contains_key("form:/other"));
        h.click(place(&h, "json"));
        h.key(ui_shell::Key::A, ui_shell::Modifiers::COMMAND);
        h.run(vec![ui_shell::Event::Text("{\"needle\":5}".into())]);
        for _ in 0..3 {
            assert!(h.run(vec![]).is_empty());
        }
        // Also when the field is left.
        let title = place(&h, "caption");
        let mut actions = vec![];
        h.run(vec![ui_shell::Event::PointerMoved(title)]);
        for pressed in [true, false] {
            actions.extend(h.run(vec![ui_shell::Event::PointerButton {
                pos: title,
                button: ui_shell::PointerButton::Primary,
                pressed,
                modifiers: Default::default(),
            }]));
        }
        for _ in 0..4 {
            actions.extend(h.run(vec![]));
        }
        assert!(!super::super::panel::typing(&h.ctx));
        assert!(actions.is_empty(), "{} writes", actions.len());
        let draft = h.editor.resource.as_ref().unwrap();
        let Request::Apply { edits, .. } = draft.request(false).unwrap() else {
            panic!();
        };
        assert_eq!(json!(edits)[0]["value"], json!({"needle": 5}));
        // The way back to the form is closed until then.
        h.click(place(&h, "form_mode"));
        assert!(!h.editor.resource.as_ref().unwrap().form_mode);
        h.click(place(&h, "reload"));
        let draft = h.editor.resource.as_ref().unwrap();
        assert!(!draft.dirty && draft.form_mode);
    }

    /// `cargo test -p axiom-runtime --lib resource_panel_cost -- --ignored --nocapture`
    #[test]
    #[ignore = "measures"]
    fn resource_panel_cost() {
        let group = |at: usize| json!({"x": at, "at": [1.0, 2.0], "name": format!("n{at}"), "on": true, "k": 1.5, "j": 2});
        let groups = (0..100).map(|at| (format!("g{at:03}"), group(at)));
        let mut h = opened(serde_json::Value::Object(groups.collect()));
        h.editor.prefs.live_inspector = false;
        let time = |h: &mut Harness, name: &str, event: &dyn Fn(usize) -> Vec<ui_shell::Event>| {
            let mut ms: Vec<f64> = (0..60)
                .map(|at| {
                    let start = std::time::Instant::now();
                    h.run(event(at));
                    start.elapsed().as_secs_f64() * 1000.0
                })
                .collect();
            ms.sort_by(f64::total_cmp);
            println!("{name}: p50 {:.2} ms, p95 {:.2} ms", ms[30], ms[57]);
        };
        let from = h.at("form:/g000/k");
        h.run(vec![ui_shell::Event::PointerMoved(from)]);
        time(&mut h, "idle", &|_| vec![]);
        time(&mut h, "scroll", &|_| {
            vec![ui_shell::Event::MouseWheel {
                unit: ui_shell::MouseWheelUnit::Line,
                delta: ui_shell::vec2(0.0, -3.0),
                modifiers: Default::default(),
            }]
        });
        h.wheel(from, 9999.0);
        for _ in 0..30 {
            h.frame();
        }
        h.press(h.at("form:/g000/k"), true);
        time(&mut h, "drag", &|at| {
            vec![ui_shell::Event::PointerMoved(
                from + ui_shell::vec2(5.0 + at as f32, 0.0),
            )]
        });
        assert!(h.editor.dirty(), "it was dragged");
    }

    /// Writes `resource*.png` to `AXIOM_PANEL_PNG`.
    #[test]
    fn the_resource_panel_is_drawn() {
        let parts = json!({"parts": [{"k": 1, "color": [1.0, 0.5, 0.2]}, {"k": 2}], "names": ["a", "b"], "none": []});
        for name in ["resource", "resource_json"] {
            let mut h = opened(parts.clone());
            if name == "resource_json" {
                h.click(h.editor.panels.rect_of("resource", "json_mode").center());
            }
            let size = [448, 640];
            let picture =
                super::super::panel::testing::picture(&mut h.editor, &h.runtime, name, size);
            assert!(!h.editor.error, "{name}: {}", h.editor.status);
            let Some(pixels) = picture else { return };
            assert!(pixels.chunks(4).any(|p| p[..3] != pixels[..3]), "{name}");
        }
    }

    #[test]
    fn failed_root_load_cannot_replace_the_whole_resource() {
        let mut world = World::empty("huge");
        let big = "x".repeat(70_000);
        world
            .resources
            .insert("huge.blob".into(), json!({"keep":1,"payload":big}));
        let mut editor = Editor::new(world, 1, Some("huge.blob".into()));
        let draft = editor.resource.as_mut().unwrap();
        assert!(
            !draft.loaded,
            "root projection exceeds 64 KiB and must not load"
        );
        // Simulate a user typing into the (disabled) editor anyway.
        draft.text = json!({"keep":2}).to_string();
        draft.dirty = true;
        let error = draft.request(false).unwrap_err().to_string();
        assert!(
            error.contains("no resource projection is loaded"),
            "{error}"
        );
        // Loading a narrow pointer re-enables writes, scoped to that field only.
        draft.field_input = "/keep".into();
        draft.load(&editor.world).unwrap();
        assert!(draft.loaded);
        match draft.request(false).unwrap() {
            Request::Apply { edits, .. } => assert!(matches!(
                &edits[0],
                Edit::Core(CoreEdit::SetField { field, .. }) if field == "/keep"
            )),
            other => panic!("unexpected request {other:?}"),
        }
    }
}
