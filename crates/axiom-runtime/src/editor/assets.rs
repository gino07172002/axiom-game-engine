//! Asset-level inspectors: shader materials (range sliders from the shader's declared
//! parameters), prefab definitions (schema forms), and read-only behavior/narrative graphs.
use super::bars::{hex, Values};
use super::canvas::Key as Hash;
use super::form_view::{self, About, FormView, FORM};
use super::panel::{Panel, Spec};
use super::parts::{self, control, Control};
use super::{form, theme, Action, Editor};
use axiom_core::{local::Target, CoreEdit, Edit, Request, World};
use axiom_ui::TypedValue;
use egui::{Color32, RichText, ScrollArea, Ui};
use serde_json::{json, Value};
use std::collections::HashSet;
use std::sync::LazyLock;

const MUTED: Color32 = Color32::from_rgb(138, 154, 172);
const WARNING: Color32 = Color32::from_rgb(242, 176, 92);

fn escape(s: &str) -> String {
    s.replace('~', "~0").replace('/', "~1")
}

pub(super) struct MaterialDraft {
    pub rev: i64,
    pub id: String,
    pub(super) base: Value,
    pub(super) value: Value,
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
        })
    }
    pub fn dirty(&self) -> bool {
        self.base != self.value
    }
    pub(super) fn set_parameter(&mut self, name: &str, value: Value) {
        if !self.value["parameters"].is_object() {
            self.value["parameters"] = json!({});
        }
        self.value["parameters"][name] = value;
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

/// A form without a selection: nothing is mixed or overridden.
fn plain<'a>(
    world: &'a World,
    world_version: u64,
    spec: &'a form::Spec,
    base: &'a Value,
    editable: bool,
) -> About<'a> {
    static NONE: LazyLock<HashSet<String>> = LazyLock::new(HashSet::new);
    About {
        world,
        world_version,
        spec,
        base,
        mixed: &NONE,
        filter: "",
        marked: &|_| false,
        editable,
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

fn buttons(
    ui: &mut Ui,
    enabled: bool,
    edits: impl Fn() -> Vec<Edit>,
    rev: i64,
    actions: &mut Vec<Action>,
) -> bool {
    let mut reload = false;
    ui.horizontal(|ui| {
        for (title, preview) in [("Apply", false), ("Preview", true)] {
            if ui.add_enabled(enabled, egui::Button::new(title)).clicked() {
                let edits = edits();
                let expected_rev = Some(rev);
                actions.push(Action::Write {
                    request: if preview {
                        Request::Preview {
                            expected_rev,
                            edits,
                        }
                    } else {
                        Request::Apply {
                            expected_rev,
                            edits,
                        }
                    },
                    select: None,
                });
            }
        }
        reload = ui.button("Reload").clicked();
    });
    reload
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
        let world_rev = self.rev;
        let Some(draft) = self.material.as_mut() else {
            return;
        };
        let stale = draft.rev != world_rev;
        ui.label(
            RichText::new(format!("material · {}", draft.id))
                .monospace()
                .color(Color32::from_rgb(105, 222, 195)),
        );
        if stale {
            ui.label(
                RichText::new("Stale draft · reload to see the latest material").color(WARNING),
            );
        }
        let shader_id = draft.value["shader"].as_str().unwrap_or("").to_owned();
        ui.label(
            RichText::new(format!("shader {shader_id}"))
                .small()
                .color(MUTED),
        );
        let declared = self
            .world
            .resources
            .get("render.shaders")
            .and_then(|r| r.pointer(&format!("/shaders/{}/parameters", escape(&shader_id))))
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        let dirty = draft.dirty();
        let reload = {
            let d = &*draft;
            buttons(ui, dirty && !stale, || d.edits(), d.rev, actions)
        };
        ui.separator();
        ScrollArea::vertical()
            .id_salt("material_scroll")
            .show(ui, |ui| {
                ui.add_enabled_ui(!stale, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("tint").small().color(MUTED));
                        let mut tint = draft
                            .value
                            .get("tint")
                            .cloned()
                            .unwrap_or(json!([1.0, 1.0, 1.0, 1.0]));
                        if form::color(ui, &mut tint).0 {
                            draft.value["tint"] = tint;
                        }
                    });
                    for (name, p) in &declared {
                        if p["kind"].as_str() == Some("color") {
                            let current =
                                draft.value["parameters"].get(name).unwrap_or(&p["default"]);
                            if let Ok(mut rgba) =
                                serde_json::from_value::<[f64; 4]>(current.clone())
                            {
                                let mut changed = false;
                                ui.label(RichText::new(name).small().color(MUTED));
                                ui.horizontal(|ui| {
                                    for (channel, value) in
                                        ["R", "G", "B", "A"].into_iter().zip(&mut rgba)
                                    {
                                        changed |= ui
                                            .add(
                                                egui::DragValue::new(value)
                                                    .range(0.0..=16.0)
                                                    .speed(0.01)
                                                    .prefix(format!("{channel} ")),
                                            )
                                            .changed();
                                    }
                                });
                                if changed {
                                    draft.set_parameter(
                                        name,
                                        json!(rgba.map(|x| (x * 10000.0).round() / 10000.0)),
                                    );
                                }
                            }
                            continue;
                        }
                        let (min, max) = (
                            p["min"].as_f64().unwrap_or(0.0),
                            p["max"].as_f64().unwrap_or(1.0),
                        );
                        let current = draft.value["parameters"]
                            .get(name)
                            .and_then(Value::as_f64)
                            .or_else(|| p["default"].as_f64())
                            .unwrap_or(min);
                        let mut x = current;
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(name).small().color(MUTED));
                            if ui.add(egui::Slider::new(&mut x, min..=max)).changed() {
                                draft.set_parameter(name, json!((x * 10000.0).round() / 10000.0));
                            }
                        });
                    }
                    if declared.is_empty() {
                        ui.label(
                            RichText::new("This shader declares no parameters.")
                                .small()
                                .color(MUTED),
                        );
                    }
                    if let Some(cutoff) = draft.value.get("alpha_cutoff").and_then(Value::as_f64) {
                        let mut c = cutoff;
                        ui.horizontal(|ui| {
                            ui.label(RichText::new("alpha_cutoff").small().color(MUTED));
                            if ui.add(egui::Slider::new(&mut c, 0.0..=1.0)).changed() {
                                draft.value["alpha_cutoff"] = json!(c);
                            }
                        });
                    }
                });
            });
        if reload {
            let id = draft.id.clone();
            self.open_material(&id);
        }
        self.shader_section(ui, actions);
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
            let about = plain(&world, self.world_version, &spec, &draft.base, editable);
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
        let about = plain(&world, version, &spec, &draft.base, editable);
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
        view.mark(panel, value.as_ref(), &world, &mut self.rects);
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
