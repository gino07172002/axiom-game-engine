//! Asset-level inspectors: shader materials (range sliders from the shader's declared
//! parameters), prefab definitions (schema forms), and read-only behavior/narrative graphs.
use super::bars::{hex, Values};
use super::canvas::Key as Hash;
use super::form_view::{self, FormView, FORM};
use super::panel::{Panel, Spec};
use super::parts::{self, control, Control};
use super::{form, shader_editor, theme, Action, Editor};
use axiom_core::{local::Target, CoreEdit, Edit, Request, World};
use axiom_ui::TypedValue;
use egui::{Color32, RichText, Ui};
use serde_json::{json, Map, Value};

const MUTED: Color32 = Color32::from_rgb(138, 154, 172);

fn escape(s: &str) -> String {
    s.replace('~', "~0").replace('/', "~1")
}

pub(super) struct MaterialDraft {
    pub rev: i64,
    pub id: String,
    pub(super) base: Value,
    pub(super) value: Value,
    view: FormView,
    sheet: Option<Sheet>,
}

/// What the form of a material is of: also the parameters it leaves as the shader has them.
struct Sheet {
    /// Of the world with the shader.
    version: u64,
    spec: form::Spec,
    base: Value,
    value: Value,
}

type Declared<'a> = Option<&'a Map<String, Value>>;

/// The parameters the shader of `material` declares.
fn declared<'a>(world: &'a World, material: &Value) -> Declared<'a> {
    let shader = material["shader"].as_str()?;
    let library = world.resources.get("render.shaders")?;
    let at = format!("/shaders/{}/parameters", escape(shader));
    library.pointer(&at)?.as_object()
}

/// `material` as its form shows it.
fn shown(material: &Value, declared: Declared) -> Value {
    let mut out = Map::new();
    let tint = material.get("tint").cloned();
    out.insert("tint".into(), tint.unwrap_or(json!([1.0, 1.0, 1.0, 1.0])));
    if let Some(cutoff) = material.get("alpha_cutoff") {
        out.insert("alpha_cutoff".into(), cutoff.clone());
    }
    let now = |(name, p): (&String, &Value)| {
        let now = material["parameters"].get(name).unwrap_or(&p["default"]);
        (name.clone(), now.clone())
    };
    if let Some(declared) = declared.filter(|d| !d.is_empty()) {
        let all = declared.iter().map(now).collect();
        out.insert("parameters".into(), Value::Object(all));
    }
    Value::Object(out)
}

fn material_spec(declared: Declared) -> form::Spec {
    let parameter = |(name, p): (&String, &Value)| {
        let node = if p["kind"].as_str() == Some("color") {
            json!({"type": "array", "x-widget": "color", "maximum": 16})
        } else {
            json!({"type": "number", "minimum": p["min"], "maximum": p["max"]})
        };
        (name.clone(), node)
    };
    let parameters: Map<_, _> = declared.into_iter().flatten().map(parameter).collect();
    form::Spec::compile(&json!({"type": "object", "properties": {
        "tint": {"type": "array", "x-widget": "color"},
        "alpha_cutoff": {"type": "number", "minimum": 0, "maximum": 1},
        "parameters": {"type": "object", "properties": parameters},
    }}))
}

/// `key` of `to` is `now` from here on; one that is `was` again is as in `from`, also not there.
fn put(to: &mut Map<String, Value>, from: &Value, key: &str, now: &Value, was: &Value) {
    match from.get(key) {
        None if now == was => to.remove(key),
        Some(from) if now == was => to.insert(key.to_owned(), from.clone()),
        _ => to.insert(key.to_owned(), now.clone()),
    };
}

impl MaterialDraft {
    pub fn open(world: &World, rev: i64, id: &str) -> Option<Self> {
        let value = world
            .resources
            .get("render.shaders")?
            .pointer(&format!("/materials/{}", escape(id)))?;
        Some(Self {
            rev,
            id: id.into(),
            base: value.clone(),
            value: value.clone(),
            view: FormView::default(),
            sheet: None,
        })
    }
    pub fn dirty(&self) -> bool {
        self.base != self.value
    }
    #[cfg(test)]
    pub(super) fn set_parameter(&mut self, name: &str, value: Value) {
        if !self.value["parameters"].is_object() {
            self.value["parameters"] = json!({});
        }
        self.value["parameters"][name] = value;
        self.sheet = None;
    }

    /// The same material of the `world` that came in place of this one's: what is open stays.
    pub(super) fn again(self, world: &World, rev: i64) -> Option<Self> {
        let next = Self::open(world, rev, &self.id)?;
        Some(Self {
            view: self.view,
            ..next
        })
    }

    fn sheet(&mut self, world: &World, version: u64) -> Sheet {
        let kept = self.sheet.take().filter(|s| s.version == version);
        kept.unwrap_or_else(|| {
            let declared = declared(world, &self.value);
            Sheet {
                version,
                spec: material_spec(declared),
                base: shown(&self.base, declared),
                value: shown(&self.value, declared),
            }
        })
    }

    /// Takes what was edited in the form.
    fn take(&mut self, sheet: &Sheet) {
        let (now, was) = (&sheet.value, &sheet.base);
        let Some(value) = self.value.as_object_mut() else {
            return;
        };
        for key in ["tint", "alpha_cutoff"] {
            if let Some(now) = now.get(key) {
                put(value, &self.base, key, now, &was[key]);
            }
        }
        let from = &self.base["parameters"];
        let all = value.remove("parameters");
        let mut all = match all {
            Some(Value::Object(all)) => all,
            _ => Map::new(),
        };
        for (name, now) in now["parameters"].as_object().into_iter().flatten() {
            put(&mut all, from, name, now, &was["parameters"][name]);
        }
        if !all.is_empty() || from.is_object() {
            value.insert("parameters".into(), Value::Object(all));
        }
    }

    fn write(&self, v: &mut Values, [stale, playing]: [bool; 2], typing: bool) {
        v.text("title", format_args!("material · {}", self.id));
        let trouble = if stale {
            "Stale draft · reload to see the latest material"
        } else if playing {
            "Stop Play to edit"
        } else {
            ""
        };
        v.text("trouble", trouble);
        v.flag("in_trouble", !trouble.is_empty());
        let shader = self.value["shader"].as_str().unwrap_or_default();
        v.text("shader", format_args!("shader {shader}"));
        // Its press on Apply is what writes what is typed.
        let clean = !self.dirty() && !typing;
        let why = match (trouble, clean) {
            ("", true) => Some("Nothing was changed"),
            ("", false) => None,
            _ => Some(trouble),
        };
        APPLY.blocked(v, why);
        PREVIEW.blocked(v, why);
        RELOAD.ready(v, theme::TEXT);
    }

    pub(super) fn edits(&self) -> Vec<Edit> {
        let mut out = vec![];
        for key in ["tint", "alpha", "alpha_cutoff", "double_sided"] {
            if self.base.get(key) != self.value.get(key) {
                if let Some(v) = self.value.get(key) {
                    out.push(Edit::Core(CoreEdit::SetField {
                        target: Target::Resource {
                            id: "render.shaders".into(),
                        },
                        field: format!("/materials/{}/{key}", escape(&self.id)),
                        value: v.clone(),
                    }));
                }
            }
        }
        if let Some(parameters) = self.value["parameters"].as_object() {
            for (name, value) in parameters {
                if self.base["parameters"].get(name) != Some(value) {
                    out.push(Edit::Core(CoreEdit::SetField {
                        target: Target::Resource {
                            id: "render.shaders".into(),
                        },
                        field: format!(
                            "/materials/{}/parameters/{}",
                            escape(&self.id),
                            escape(name)
                        ),
                        value: value.clone(),
                    }));
                }
            }
        }
        out
    }
}

pub(super) struct PrefabDraft {
    pub rev: i64,
    pub id: String,
    pub(super) component: String,
    pub(super) base: Value,
    pub(super) value: Option<Value>,
    view: FormView,
    /// How many objects are made of it, in the world of that version.
    instances: Option<(u64, usize)>,
}

const APPLY: Control = control!("apply");
const PREVIEW: Control = control!("preview");
const RELOAD: Control = control!("reload");

/// The code below the form of a material is at least so high, if there is room.
const CODE: f32 = 150.0;

fn material_document(_scale: f32) -> Spec {
    let (muted, warning) = (hex(theme::MUTED), hex(theme::WARNING));
    let document = format!(
        r#"use Studio

Window #root "":
  Column #all fill gap=6:
    Column #top gap=6:
      Text @title pad=0 h=20 font=12.5 weight=600 font_family=monospace color={material}
      Text @trouble pad=0 visible=@in_trouble wrap=true font=11.5 color={warning}
      Text @shader pad=0 h=16 font=11 color={muted}
      Row gap=6 align=center:
        {apply}        {preview}        {reload}      Text pad=0 visible=@plain h=16 font=11 color={muted} "This shader declares no parameters."
      Text @built_in pad=0 visible=@no_source wrap=true font=11 color={muted}
{form}{source}"#,
        material = "#69DEC3",
        apply = APPLY.button("\"Apply\"", ""),
        preview = PREVIEW.button("\"Preview\"", ""),
        reload = RELOAD.button("\"Reload\"", ""),
        form = form_view::form_of_a_height(),
        source = shader_editor::document(),
    );
    Spec {
        document,
        widgets: vec![],
    }
}

/// What is asked of the editor when the frame of a material is over.
#[derive(Default)]
struct Asked {
    reload: bool,
    shader: Vec<String>,
}

fn prefab_spec(_scale: f32) -> Spec {
    let (muted, warning) = (hex(theme::MUTED), hex(theme::WARNING));
    let document = format!(
        r#"use Studio

Window #root "":
  Column fill gap=6:
    Text @title pad=0 h=20 font=12.5 weight=600 color={prefab}
    Text @instances pad=0 wrap=true font=11 color={muted}
    Text @trouble pad=0 visible=@in_trouble h=20 font=11.5 color={warning}
    Row gap=6 align=center:
      {apply}      {preview}      {reload}    WrapRow gap=4 align=center:
      for c in @components key=c.id:
        Button @c.id h=22 radius=5 font=11.5 weight=400 bg=@c.back border=@c.back color=@c.ink disabled=@locked disabled_tooltip="Apply or reload the changes first" -> component(@c.id)
    Text @hint pad=0 visible=@hinted wrap=true font=11 color={muted}
{FORM}"#,
        prefab = hex(theme::PREFAB),
        apply = APPLY.button("\"Apply\"", ""),
        preview = PREVIEW.button("\"Preview\"", ""),
        reload = RELOAD.button("\"Reload\"", ""),
    );
    Spec {
        document,
        widgets: vec![],
    }
}

impl PrefabDraft {
    pub fn open(id: &str, rev: i64) -> Self {
        Self {
            rev,
            id: id.into(),
            component: String::new(),
            base: Value::Null,
            value: None,
            view: FormView::default(),
            instances: None,
        }
    }

    /// What the controls of the panel are about.
    fn subject(&self) -> u64 {
        Hash::default().add((&self.id, &self.component)).finish()
    }

    fn write(
        &self,
        v: &mut Values,
        world: &World,
        [rev, version]: [i64; 2],
        [clean, playing]: [bool; 2],
    ) {
        let prefab = world.prefabs.get(&self.id);
        v.text("title", format_args!("prefab · {}", self.id));
        let count = self.instances.map_or(0, |(_, count)| count);
        v.text(
            "instances",
            format_args!("{count} instance(s) inherit these values unless they override them"),
        );
        let trouble = if prefab.is_none() {
            "Prefab was removed in another revision."
        } else if self.rev != rev {
            "Stale draft · reload"
        } else if playing {
            "Stop Play to edit"
        } else {
            ""
        };
        v.text("trouble", trouble);
        v.flag("in_trouble", !trouble.is_empty());
        let why = match (trouble, clean) {
            ("", true) => Some("Nothing was changed"),
            ("", false) => None,
            _ => Some(trouble),
        };
        APPLY.blocked(v, why);
        PREVIEW.blocked(v, why);
        RELOAD.ready(v, theme::TEXT);
        v.flag("locked", !clean);
        let hint = match (&*self.component, &self.base) {
            ("", _) => "Pick a component to edit its prefab default.",
            (_, Value::Object(_)) => "",
            _ => "Non-object component; edit it as JSON from an instance or the resource view.",
        };
        v.text("hint", hint);
        v.flag("hinted", !hint.is_empty());
        let mut key = Hash::default();
        key.add((version, &self.id, &self.component));
        parts::list(v, ["components", "components_key"], key, || {
            let item = |id: &String| {
                let [ink, back] = if *id == self.component {
                    [theme::ACCENT, theme::ACCENT_SOFT]
                } else {
                    [theme::TEXT, theme::CONTROL]
                };
                parts::record::<3>([
                    ("id", TypedValue::String(id.clone())),
                    ("ink", parts::ink(ink)),
                    ("back", parts::ink(back)),
                ])
            };
            let all = prefab.into_iter().flat_map(|p| p.components.keys());
            all.map(item).collect()
        });
    }

    pub fn dirty(&self) -> bool {
        self.value.as_ref().is_some_and(|v| *v != self.base)
    }
    pub(super) fn edits(&self) -> Vec<Edit> {
        let Some(value) = self.value.as_ref() else {
            return vec![];
        };
        let mut leaves = vec![];
        form::changes(&self.base, value, "", &mut leaves);
        leaves
            .into_iter()
            .map(|(pointer, value)| {
                Edit::Core(CoreEdit::SetField {
                    target: Target::Prefab {
                        id: self.id.clone(),
                    },
                    field: format!("/components/{}{pointer}", escape(&self.component)),
                    value,
                })
            })
            .collect()
    }
}

impl Editor {
    pub(super) fn open_material(&mut self, id: &str) {
        self.select(None);
        self.material = MaterialDraft::open(&self.world, self.rev, id);
    }
    pub(super) fn open_prefab(&mut self, id: &str) {
        self.select(None);
        if self.world.prefabs.contains_key(id) {
            self.prefab = Some(PrefabDraft::open(id, self.rev));
        }
    }

    pub(super) fn material_inspector(&mut self, ui: &mut Ui, actions: &mut Vec<Action>) {
        let source = self.shader_under_edit();
        self.show_panel(ui, "material", material_document, |e, ui, panel| {
            let Some(mut draft) = e.material.take() else {
                return Ok(());
            };
            let mut asked = Asked::default();
            let source = source.as_deref();
            let result = e.material_frame(ui, panel, &mut draft, source, &mut asked, actions);
            let id = draft.id.clone();
            e.material = Some(draft);
            if let Some(source) = source {
                for name in &asked.shader {
                    e.shader_action(name, source, actions);
                }
            }
            if asked.reload {
                e.open_material(&id);
            }
            if asked.reload || !asked.shader.is_empty() {
                ui.ctx().request_repaint();
            }
            result
        });
    }

    /// `source`: the shader whose code is below the form.
    fn material_frame(
        &mut self,
        ui: &mut Ui,
        panel: &mut Panel,
        draft: &mut MaterialDraft,
        source: Option<&str>,
        asked: &mut Asked,
        actions: &mut Vec<Action>,
    ) -> anyhow::Result<()> {
        let subject = Hash::default().add((&draft.id, source)).finish();
        panel.about(subject);
        panel.begin(ui)?;
        let world = self.world.clone();
        let version = self.world_version;
        let stale = draft.rev != self.rev;
        let editable = !stale && !self.previewing;
        let picked = self.take_pick(form_view::MENU);
        let given = panel.take();
        // What is typed first: a click on a button ends it.
        if let Some(id) = source {
            self.shader_typed(panel, id);
        }
        let mut sheet = draft.sheet(&world, version);
        let about = form_view::plain(&world, version, &sheet.spec, &sheet.base, editable);
        let value = &mut sheet.value;
        let heard = draft.view.input(ui, panel, &about, value, picked);
        if heard.changed {
            draft.take(&sheet);
        }
        for action in given {
            match action.name.as_str() {
                name @ ("apply" | "preview") if editable && draft.dirty() => {
                    let (expected_rev, edits) = (Some(draft.rev), draft.edits());
                    let request = if name == "apply" {
                        Request::Apply {
                            expected_rev,
                            edits,
                        }
                    } else {
                        Request::Preview {
                            expected_rev,
                            edits,
                        }
                    };
                    actions.push(Action::Write {
                        request,
                        select: None,
                    });
                }
                "reload" => asked.reload = true,
                name => asked.shader.push(name.to_owned()),
            }
        }
        let mut view = std::mem::take(&mut draft.view);
        // Its rows are written below, with what is typed in them.
        let about = form_view::plain(&world, version, &sheet.spec, &sheet.base, editable);
        let playing = self.previewing;
        let mut height = 0.0;
        let room = |panel: &Panel, view: &FormView| {
            let below = match source {
                Some(_) => panel.height("head") + CODE + 12.0,
                None => 0.0,
            };
            let room = panel.height("all") - panel.height("top") - 6.0 - below;
            view.height().min(room.max(75.0))
        };
        let typing = view.typing();
        let result = panel.end(ui, Some("rows"), |panel| {
            let v = &mut panel.values();
            draft.write(v, [stale, playing], typing);
            v.flag("plain", sheet.value.get("parameters").is_none());
            self.write_shader(v, source, draft.value["shader"].as_str());
            view.write(panel, &about, &sheet.value);
            height = room(panel, &view);
            panel.values().length("form_h", height);
        });
        if height > 0.0 && room(panel, &view) != height {
            // The head of the code is higher or lower than it was.
            ui.ctx().request_repaint();
        }
        let left = view.after(ui, panel, &about, &mut sheet.value);
        #[cfg(test)]
        {
            view.mark(panel, Some(&sheet.value), &about, &mut self.rects);
            self.mark_shader(panel, source.is_some());
        }
        draft.view = view;
        if left {
            draft.take(&sheet);
            ui.ctx().request_repaint();
        }
        draft.sheet = Some(sheet);
        if let Some(menu) = heard.menu {
            self.open_form_menu(ui, "material", menu);
        }
        panel.drew(subject);
        result
    }

    pub(super) fn prefab_inspector(&mut self, ui: &mut Ui, actions: &mut Vec<Action>) {
        self.show_panel(ui, "prefab", prefab_spec, |e, ui, panel| {
            let Some(mut draft) = e.prefab.take() else {
                return Ok(());
            };
            let result = e.prefab_frame(ui, panel, &mut draft, actions);
            e.prefab = Some(draft);
            result
        });
    }

    fn prefab_frame(
        &mut self,
        ui: &mut Ui,
        panel: &mut Panel,
        draft: &mut PrefabDraft,
        actions: &mut Vec<Action>,
    ) -> anyhow::Result<()> {
        panel.about(draft.subject());
        panel.begin(ui)?;
        let world = self.world.clone();
        let editable =
            draft.rev == self.rev && world.prefabs.contains_key(&draft.id) && !self.previewing;
        let picked = self.take_pick(form_view::MENU);
        let given = panel.take();
        let mut menu = None;
        // What is typed first: a click on Apply ends it.
        if let Some(value) = &mut draft.value {
            let spec = self.specs.get(&self.registry, &world, &draft.component);
            let about = form_view::plain(&world, self.world_version, &spec, &draft.base, editable);
            menu = draft.view.input(ui, panel, &about, value, picked).menu;
        }
        for action in given {
            match (action.name.as_str(), action.args.first()) {
                (name @ ("apply" | "preview"), _) if editable && draft.dirty() => {
                    let (expected_rev, edits) = (Some(draft.rev), draft.edits());
                    let request = if name == "apply" {
                        Request::Apply {
                            expected_rev,
                            edits,
                        }
                    } else {
                        Request::Preview {
                            expected_rev,
                            edits,
                        }
                    };
                    actions.push(Action::Write {
                        request,
                        select: None,
                    });
                }
                ("reload", _) => *draft = PrefabDraft::open(&draft.id, self.rev),
                ("component", Some(id)) if !draft.dirty() => {
                    let prefab = world.prefabs.get(&draft.id);
                    if let Some(base) = prefab.and_then(|p| p.components.get(id)) {
                        draft.component.clone_from(id);
                        draft.base = base.clone();
                        draft.value = Some(base.clone()).filter(Value::is_object);
                        draft.view = FormView::default();
                    }
                }
                _ => {}
            }
        }
        if draft
            .instances
            .is_none_or(|(of, _)| of != self.world_version)
        {
            let mine = |e: &&axiom_core::Entity| e.prefab.as_deref() == Some(&draft.id);
            let count = world.entities.iter().filter(mine).count();
            draft.instances = Some((self.world_version, count));
        }
        let spec = self.specs.get(&self.registry, &world, &draft.component);
        let (rev, version, playing) = (self.rev, self.world_version, self.previewing);
        let mut value = draft.value.take();
        let clean = value.as_ref().is_none_or(|value| *value == draft.base);
        let mut view = std::mem::take(&mut draft.view);
        // Its press on Apply is what writes what is typed.
        let clean = clean && !view.typing();
        let about = form_view::plain(&world, version, &spec, &draft.base, editable);
        let result = panel.end(ui, Some("rows"), |panel| {
            draft.write(
                &mut panel.values(),
                &world,
                [rev, version as i64],
                [clean, playing],
            );
            match &value {
                Some(value) => view.write(panel, &about, value),
                None => panel.values().flag("form", false),
            }
        });
        if let Some(value) = &mut value {
            if view.after(ui, panel, &about, value) {
                ui.ctx().request_repaint();
            }
        }
        #[cfg(test)]
        view.mark(panel, value.as_ref(), &about, &mut self.rects);
        (draft.value, draft.view) = (value, view);
        if let Some(menu) = menu {
            self.open_form_menu(ui, "prefab", menu);
        }
        panel.drew(draft.subject());
        result
    }

    /// Read-only overview of behavior and narrative graphs authored in this world.
    pub(super) fn graphs(&self, ui: &mut Ui) {
        let r = &self.world.resources;
        let mut any = false;
        if let Some(machines) = r
            .get("fsm.machines")
            .and_then(|m| m["machines"].as_object())
        {
            any = true;
            for (id, m) in machines {
                egui::CollapsingHeader::new(RichText::new(format!("fsm · {id}")).monospace())
                    .default_open(true)
                    .show(ui, |ui| {
                        for (state, def) in m["states"].as_object().into_iter().flatten() {
                            let initial = m["initial"] == state.as_str();
                            ui.label(
                                RichText::new(format!(
                                    "{}{state}  [{}]",
                                    if initial { "▶ " } else { "  " },
                                    def["action"]["kind"].as_str().unwrap_or("stop")
                                ))
                                .monospace()
                                .small(),
                            );
                            for t in m["transitions"].as_array().into_iter().flatten() {
                                if t["from"] == state.as_str()
                                    || (t["from"] == "*" && t["to"] != state.as_str())
                                {
                                    let when = &t["when"];
                                    ui.label(
                                        RichText::new(format!(
                                            "      ──{}──▶ {}",
                                            compact_condition(when),
                                            t["to"].as_str().unwrap_or("?")
                                        ))
                                        .monospace()
                                        .small()
                                        .color(MUTED),
                                    );
                                }
                            }
                        }
                    });
            }
        }
        if let Some(graph) = r.get("narrative.graph") {
            any = true;
            egui::CollapsingHeader::new(RichText::new("narrative.graph").monospace())
                .default_open(true)
                .show(ui, |ui| {
                    let start = graph["start"].as_str().unwrap_or("");
                    for node in graph["nodes"].as_array().into_iter().flatten() {
                        let id = node["id"].as_str().unwrap_or("?");
                        let text: String = node["text"]
                            .as_str()
                            .unwrap_or("")
                            .chars()
                            .take(48)
                            .collect();
                        let ending = node["ending"]
                            .as_str()
                            .map(|e| format!("  end: {e}"))
                            .unwrap_or_default();
                        ui.label(
                            RichText::new(format!(
                                "{}{id}  {}: {text}{ending}",
                                if id == start { "▶ " } else { "  " },
                                node["speaker"].as_str().unwrap_or("")
                            ))
                            .monospace()
                            .small(),
                        );
                        for c in node["choices"].as_array().into_iter().flatten() {
                            ui.label(
                                RichText::new(format!(
                                    "      ── {} ──▶ {}",
                                    c["id"].as_str().unwrap_or("?"),
                                    c["next"].as_str().unwrap_or("?")
                                ))
                                .monospace()
                                .small()
                                .color(MUTED),
                            );
                        }
                    }
                });
        }
        if let Some(rules) = r
            .get("behavior.program")
            .and_then(|p| p["rules"].as_array())
        {
            any = true;
            egui::CollapsingHeader::new(RichText::new("behavior.program rules").monospace()).show(
                ui,
                |ui| {
                    for rule in rules {
                        ui.label(
                            RichText::new(format!(
                                "{}  on {}",
                                rule["id"].as_str().unwrap_or("?"),
                                rule["event"].as_str().unwrap_or("tick")
                            ))
                            .monospace()
                            .small(),
                        );
                    }
                },
            );
        }
        if !any {
            ui.label(
                RichText::new(
                    "No fsm.machines, narrative.graph or behavior.program in this world.",
                )
                .small()
                .color(MUTED),
            );
        }
    }
}

fn compact_condition(when: &Value) -> String {
    let kind = when["kind"].as_str().unwrap_or("?");
    match kind {
        "near" => format!(
            "near({})<={}",
            when["tag"].as_str().unwrap_or("?"),
            when["within"]
        ),
        "far" => format!(
            "far({})>{}",
            when["tag"].as_str().unwrap_or("?"),
            when["beyond"]
        ),
        "health_below" => format!("health<{}", when["value"]),
        "in_state_ticks" => format!("ticks>={}", when["ticks"]),
        "chance" => format!("chance {}", when["per_tick"]),
        other => other.to_owned(),
    }
}
