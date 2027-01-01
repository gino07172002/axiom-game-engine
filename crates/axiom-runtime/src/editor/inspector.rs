//! The Inspector of an object: one list with everything there is about it. Its fields (name,
//! transform, the open component, parent, scenes, clip) are forms in one value
//! ([`super::form_view`]); the rows around them are `inspector_rows.rs`. A picture of a camera
//! and the timeline of a tween are shown in the room that rows of the list leave for them.
use super::bars::{hex, BarRun, Values};
use super::canvas::Key as Hash;
use super::form::{self, Spec as Form};
use super::form_view::{About, Around, FormView, Names, FORM, HEIGHT};
use super::inspector_rows::{self as rows, List, Part, Tool};
use super::panel::{Panel, PanelItem, PanelItems, PanelMenu, Spec};
use super::parts::{self, control, Control, FIELD};
use super::prefab_overrides::{OverrideSet, PrefabAction};
use super::rows::{color, Click};
use super::timeline::{Bindings, TweenRequest};
use super::world_panel::TagRequest;
use super::{theme, Action, Draft, Editor};
use crate::ui_shell::{vec2, Key, Pos2, Rect, Ui};
use crate::world::WorldRuntime;
use anyhow::Result;
use axiom_core::ops::{ArrayEdit, GraphDoc};
use axiom_core::{CoreEdit, Edit, Entity, Request, Transform, World};
use axiom_ui::{PointerButton, TypedValue};
use serde_json::{json, Value};
use std::cell::Cell;
use std::collections::BTreeSet;
use std::sync::Arc;

const LIVE: Control = control!("live");
const APPLY: Control = control!("apply");
const PREVIEW: Control = control!("preview");
const RELOAD: Control = control!("reload");
const COPY: Control = control!("copy");
const MERGE: Control = control!("merge");
const AS_FORM: Control = control!("form_mode");
const AS_JSON: Control = control!("json_mode");

const CARD_MENU: &str = "inspector_card";
const ADD_MENU: &str = "inspector_add";
const PREFAB_MENU: &str = "inspector_prefab";
const DELETE_MENU: &str = "inspector_delete";

/// The Behavior templates, by the command that asks for their options.
const BEHAVIORS: [(&str, &str); 4] = [
    ("behavior.fsm_agent", "FSM Agent…"),
    ("behavior.patrol", "Patrol…"),
    ("behavior.guard", "Guard…"),
    ("behavior.dialogue", "NPC Dialogue…"),
];

/// What the Inspector keeps of the object it shows.
#[derive(Default)]
pub(super) struct View {
    form: FormView,
    /// Everything that is edited, and what is committed of it: the draft's component is in it
    /// only during a frame.
    value: Value,
    pub(super) base: Value,
    /// Of all of `value`, with the schema of the component it was made for.
    spec: Option<(Option<Arc<Form>>, Form)>,
    /// The draft and the world `value` was made of.
    of: Option<(u64, u64)>,
    /// The object and the component shown.
    subject: (String, String),
    pose: [Option<Transform>; 2],
    /// The sections that are folded.
    pub(super) closed: BTreeSet<String>,
    /// The object is in no scene.
    pub(super) loose: bool,
    clips: Vec<Names>,
    /// The draft the JSON shown is of.
    json: u64,
    /// What the marks beside the JSON are of.
    marked: Cell<Option<(u64, u64)>>,
    /// Of the component that is written as JSON.
    pub(super) schema: Option<String>,
    /// Where the timeline of a tween is in the window, what of it is seen, and whether it can be
    /// edited and used.
    timeline: Option<([Rect; 2], [bool; 2])>,
}

/// The clips there are, and the one of the object.
type AudioClips = (Vec<String>, String);

/// What else is shown in a frame.
#[derive(Clone, Copy)]
struct At<'a> {
    runtime: &'a WorldRuntime,
    floating: bool,
    tween: bool,
    /// The game plays the tween.
    tween_live: bool,
}

/// What a frame of the panel asks of the editor once the draft is back in it.
enum Ask {
    /// Write the draft; `true`: only show what that would change.
    Write(bool),
    Copy,
    Reload,
    Merge,
    /// What a component's menu or its header says, of the component.
    Card(Do, String),
    Array(String, ArrayEdit),
    Prefab(PrefabAction, String, String),
    Scene(String, bool),
    Clip(String),
    NewClip,
    Tags(TagRequest),
    Add(String),
    CameraPreview,
    Path(&'static str),
    Blocker(bool),
    Duplicate,
    Delete,
}

/// What can be done with a component.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Do {
    Reset,
    Play,
    Copy,
    Paste,
    MainCamera,
    Remove,
    Graph,
}

impl Do {
    const ALL: [Self; 7] = [
        Self::Reset,
        Self::Play,
        Self::Copy,
        Self::Paste,
        Self::MainCamera,
        Self::Remove,
        Self::Graph,
    ];

    fn label(self) -> &'static str {
        match self {
            Self::Reset => "Reset",
            Self::Play => "Play",
            Self::Copy => "Copy values",
            Self::Paste => "Paste values",
            Self::MainCamera => "Make Main Camera",
            Self::Remove => "Remove component",
            Self::Graph => "Edit Graph",
        }
    }
}

fn spec() -> Spec {
    let (muted, warning) = (hex(theme::MUTED), hex(theme::WARNING));
    let locked = "disabled=@modes_off disabled_tooltip=\"Apply or reload the changes first\"";
    let document = format!(
        r#"use Studio

Window #root "" tooltip_max_width=360:
  Column fill gap=5:
    Text @nothing pad=0 wrap=true font=11.5 color={muted} visible=@is_nothing
    WrapRow gap=6 align=center visible=@is_stale:
      Text @stale pad=0 h=24 font=12.5 color={warning}
      {merge}    Text @notice pad=0 wrap=true font=11 color={warning} visible=@noticed
    WrapRow gap=6 align=center visible=@object:
      {live}      Text #as_you_go "edits commit as you go" pad=0 h=24 font=11 color={muted} visible=@as_you_go
      {apply}      {preview}      {reload}      {copy}    Text @changes pad=0 wrap=true font=11 color={muted} visible=@has_changes
    Row gap=6 align=center visible=@component:
      {as_form}      {as_json}      Input #filter placeholder="Filter fields" fill {FIELD} visible=@by_form <-> filter
{FORM}    TextArea #json h=@json_h visible=@by_json font=12 font_family=monospace disabled=@json_off line_marks=@json_marks <-> json
"#,
        merge = MERGE.button(
            "\"Merge…\"",
            "visible=@can_merge tooltip=\"Pick, field by field, your draft's or the newer revision's value where both changed; commit as one revision\""
        ),
        live = LIVE.toggle(
            "\"Live\"",
            "tooltip=\"On: edits commit on release / Enter / focus loss (one revision each); Esc cancels. Off: edit a draft, then Apply.\""
        ),
        apply = APPLY.button("\"Apply\"", "visible=@pending"),
        preview = PREVIEW.button("\"Preview\"", "visible=@pending"),
        reload = RELOAD.button("\"Reload\"", "visible=@pending"),
        copy = COPY.button("\"Copy JSON\"", "visible=@pending"),
        as_form = AS_FORM.toggle(
            "\"Form\"",
            &format!("{locked} tooltip=\"Typed fields of the effective value; only changed fields are written\"")
        ),
        as_json = AS_JSON.toggle(
            "\"JSON\"",
            &format!("{locked} tooltip=\"Edit the authored override as raw JSON (Apply writes it)\"")
        ),
    );
    Spec {
        document,
        widgets: vec![],
    }
}

/// Default of a component's `enabled` flag from its registry schema hint (`"bool, default
/// true"`); `None` when the component has no such flag.
pub(super) fn flag_default(editor: &Editor, component: &str) -> Option<bool> {
    let hint = editor.component_hints.get(component)?.get("enabled")?;
    let hint = hint.as_str()?;
    hint.starts_with("bool")
        .then(|| !hint.contains("default false"))
}

/// The schema of what is edited besides the component.
fn schema() -> Value {
    let vector = |step: f64| json!({"type":"array","x-widget":"vec3","x-step":step});
    let mut scale = vector(0.025);
    scale["minimum"] = json!(0.0001);
    json!({"type":"object","properties":{
        "object":{"type":"object","x-titles":{"name":"Name"},"properties":{
            "name":{"type":"string","description":"Uses the stable ID if blank"}}},
        "tags":{"type":"object","x-titles":{"add":"Add tag"},"properties":{
            "add":{"type":"string","description":"Enter adds the tag to every selected object"}}},
        "transform":{"type":"object","x-order":["position","rotation","scale"],
            "x-titles":{"position":"Position","rotation":"Rotation","scale":"Scale"},
            "properties":{"position":vector(0.05),"scale":scale,
                "rotation":{"type":"array","x-widget":"euler"}}},
        "parent":{"type":"object","x-order":["parent","keep_world"],
            "x-titles":{"parent":"Parent","keep_world":"Keep world pose"},"properties":{
            "parent":{"type":"string","x-ref":"entity","description":"The object this one moves with; none: a root"},
            "keep_world":{"type":"boolean","description":"It stays where it is when its parent changes"}}},
        "scenes":{"type":"object","additionalProperties":
            {"type":"boolean","description":"The object belongs to this scene"}},
        "audio":{"type":"object","x-titles":{"clip":"Clip"},"properties":{
            "clip":{"type":"string","x-ref":"list:clips"}}},
        "load":{"type":"object","x-titles":{"component":"Component"},"properties":{
            "component":{"type":"string","description":"The ID of any component; Enter opens it"}}}
    }})
}

fn pose(transform: Option<&Transform>) -> Value {
    transform.map_or(
        Value::Null,
        |t| json!({"position":t.position,"rotation":t.rotation,"scale":t.scale}),
    )
}

/// The transform `pose` is of.
fn posed(value: &Value) -> Option<Transform> {
    serde_json::from_value(value.clone()).ok()
}

fn parent_of<'a>(world: &'a World, id: &str) -> &'a str {
    let mut relations = world.relations.iter();
    let parent = relations.find(|r| r.kind == "parent" && r.source == id);
    parent.map_or("", |r| &r.target)
}

impl View {
    /// Folds a section of the list, or unfolds it.
    fn turn(&mut self, section: &str) {
        if !self.closed.remove(section) {
            self.closed.insert(section.to_owned());
        }
    }

    /// Something is typed that the draft does not have yet.
    pub(super) fn typing(&self) -> bool {
        self.form.typing()
    }

    /// Takes the component of `draft` in, or gives it back.
    fn lend(&mut self, draft: &mut Draft) {
        if let (Some(form), Value::Object(value)) = (&mut draft.form, &mut self.value) {
            std::mem::swap(value.entry("component").or_insert(Value::Null), form);
            if let Value::Object(base) = &mut self.base {
                let base = base.entry("component").or_insert(Value::Null);
                std::mem::swap(base, &mut draft.form_base);
            }
        }
    }

    /// The typed text a row of the list adds is taken.
    fn clear(&mut self, at: [&str; 2]) {
        self.value[at[0]][at[1]] = json!("");
        self.form.renew();
    }

    /// Brings the transform up to the draft's: it is dragged in the Scene too.
    fn follow_pose(&mut self, draft: &Draft) {
        let now = [&draft.transform, &draft.base_transform];
        if self.pose.iter().zip(now).all(|(old, now)| old == now) {
            return;
        }
        self.value["transform"] = pose(now[0].as_ref());
        self.base["transform"] = pose(now[1].as_ref());
        self.pose = now.map(Clone::clone);
        self.form.renew();
    }
}

impl Editor {
    /// Whether anything says what the component is.
    pub(super) fn knows_component(&self, component: &str) -> bool {
        self.component_hints.contains_key(component)
            || self.world.component_schemas.contains_key(component)
    }

    /// Reset has something to go back to: the prefab's values, or a default of the type.
    pub(super) fn resettable(&self, view: &View, entity: &Entity, component: &str) -> bool {
        let prefab = entity.prefab.as_ref();
        let prefab = prefab.and_then(|id| self.world.prefabs.get(id));
        let inherits = prefab.is_some_and(|p| p.components.contains_key(component));
        // The operation says why one without a default cannot be reset.
        let open = view.spec.as_ref().and_then(|(of, _)| of.as_ref());
        let open = open.filter(|_| view.subject.1 == component);
        entity.components.contains_key(component)
            && (inherits || open.is_none_or(|spec| spec.resettable))
    }

    /// The overrides that the field at `pointer` of the Inspector is of, and its place in them.
    pub(super) fn marks<'a>(
        &self,
        draft: &Draft,
        entity: &Entity,
        pointer: &'a str,
    ) -> Option<(&OverrideSet, &'a str)> {
        let pointer = pointer.strip_prefix('/')?;
        let (root, at) = pointer.split_at(pointer.find('/')?);
        let component = match root {
            "transform" => "core.transform",
            "component" => &draft.component,
            _ => return None,
        };
        // They describe the committed instance.
        let own = entity.components.contains_key(component);
        Some((self.overrides.get(component).filter(|_| own)?, at))
    }

    /// Makes what the list shows of `draft`, if that or the world is another one.
    fn follow_draft(&mut self, view: &mut View, draft: &mut Draft, audio: Option<&AudioClips>) {
        let of = Some((draft.stamp, self.world_version));
        if view.of == of {
            return view.follow_pose(draft);
        }
        view.of = of;
        let same = view.subject.0 == draft.id;
        if same && view.subject.1 == draft.component {
            view.form.renew();
        } else {
            view.form = FormView::default();
            view.subject = (draft.id.clone(), draft.component.clone());
        }
        // A flag its value leaves out shows its default, and is no edit until it is turned.
        let flag = flag_default(self, &draft.component);
        if let (Some(flag), Some(Value::Object(form))) = (flag, &mut draft.form) {
            if !form.contains_key("enabled") {
                form.insert("enabled".into(), json!(flag));
                if let Value::Object(base) = &mut draft.form_base {
                    base.insert("enabled".into(), json!(flag));
                }
            }
        }
        let member = |scene: &axiom_core::Scene| scene.entities.contains(&draft.id);
        let scenes = self.world.scenes.iter();
        let scenes: serde_json::Map<String, Value> = scenes
            .map(|scene| (scene.id.clone(), json!(member(scene))))
            .collect();
        view.loose = !self.world.scenes.iter().any(member);
        let kept = |at: &str| {
            let kept = view.value.pointer(at).filter(|_| same);
            kept.cloned().unwrap_or_else(|| json!(""))
        };
        let clip = audio.map_or("", |(_, now)| now);
        view.value = json!({
            "object":{"name":draft.label},
            "tags":{"add":kept("/tags/add")},
            "parent":{"parent":draft.parent,"keep_world":draft.keep_world},
            "scenes":scenes,
            "audio":{"clip":clip},
            "load":{"component":kept("/load/component")},
            "transform":pose(draft.transform.as_ref()),
        });
        view.base = json!({"transform":pose(draft.base_transform.as_ref())});
        view.pose = [draft.transform.clone(), draft.base_transform.clone()];
        view.clips = vec![Names {
            id: "clips",
            all: audio.map_or(vec![], |(clips, _)| clips.clone()),
            more: false,
        }];
        let open = !draft.component.is_empty();
        let hints = (open && draft.form.is_none())
            .then(|| form::hints_for(&self.component_hints, &self.world, &draft.component));
        view.schema = hints.flatten().map(|schema| schema.to_string());
        let component = open.then(|| {
            let world = self.world.clone();
            self.specs.get(&self.registry, &world, &draft.component)
        });
        let made = view
            .spec
            .as_ref()
            .is_some_and(|(of, _)| match (of, &component) {
                (Some(of), Some(now)) => Arc::ptr_eq(of, now),
                (of, now) => of.is_none() && now.is_none(),
            });
        if !made {
            let mut all = Form::compile(&schema());
            if let Some(component) = &component {
                let mut own = Form::clone(component);
                if flag.is_some() {
                    // It is in the header.
                    own.hidden.push("enabled".into());
                }
                all.fields.insert("component".into(), own);
            }
            view.spec = Some((component, all));
        }
    }

    /// Takes what was edited in the list into the draft; what is not of the draft is asked for.
    fn take_edits(&self, view: &mut View, draft: &mut Draft, editable: bool, asked: &mut Vec<Ask>) {
        let text = |value: &Value| value.as_str().unwrap_or_default().to_owned();
        let label = text(&view.value["object"]["name"]);
        if label != draft.label {
            let committed = self.world.entity(&draft.id);
            let committed = committed.and_then(|entity| entity.label.as_deref());
            draft.label_dirty = label.trim() != committed.unwrap_or_default();
            draft.label = label;
        }
        let parent = text(&view.value["parent"]["parent"]);
        if parent != draft.parent {
            draft.parent_dirty = parent != parent_of(&self.world, &draft.id);
            draft.parent = parent;
        }
        draft.keep_world = view.value["parent"]["keep_world"] == true;
        if let Some(now) = posed(&view.value["transform"]) {
            if draft.transform.as_ref() != Some(&now) {
                let rotation = &view.value["transform"]["rotation"];
                draft.angles = view.form.angles("/transform/rotation", rotation);
                draft.transform_dirty = draft.base_transform.as_ref() != Some(&now);
                draft.transform = Some(now);
                view.pose[0].clone_from(&draft.transform);
            }
        }
        if draft.form.is_some() {
            draft.form_dirty = view.value["component"] != view.base["component"];
        }
        let free = editable && !draft.dirty();
        for scene in &self.world.scenes {
            let on = view.value["scenes"][&scene.id] == true;
            if on != scene.entities.contains(&draft.id) {
                // As it is, until that is written.
                view.of = None;
                asked.extend(free.then(|| Ask::Scene(scene.id.clone(), on)));
            }
        }
        if let Some((_, clip)) = self.audio_clips(&draft.id) {
            let now = &view.value["audio"]["clip"];
            if *now != clip.as_str() {
                view.of = None;
                asked.extend(
                    now.as_str()
                        .filter(|_| free)
                        .map(|c| Ask::Clip(c.to_owned())),
                );
            }
        }
    }

    /// What was typed at `pointer` and ended with Enter is added or opened.
    fn entered(
        &self,
        view: &mut View,
        draft: &mut Draft,
        entity: &Entity,
        pointer: &str,
        asked: &mut Vec<Ask>,
    ) {
        let typed = view.value.pointer(pointer).and_then(Value::as_str);
        let typed = typed.unwrap_or_default().trim().to_owned();
        match pointer {
            _ if typed.is_empty() => {}
            "/tags/add" => asked.push(Ask::Tags(TagRequest {
                add: vec![typed],
                remove: vec![],
            })),
            "/load/component" => {
                view.clear(["load", "component"]);
                draft.open_component(&self.world, entity, &typed);
            }
            _ => {}
        }
    }

    /// The Inspector's tab: the object, or the asset or resource that is open instead.
    pub(super) fn inspector(
        &mut self,
        ui: &mut Ui,
        runtime: &WorldRuntime,
        actions: &mut Vec<Action>,
        floating: bool,
    ) {
        if self.resource.is_some() {
            self.resource_inspector(ui, actions);
            return;
        }
        if self.material.is_some() {
            self.material_inspector(ui, actions);
            return;
        }
        if self.prefab.is_some() {
            self.prefab_inspector(ui, actions);
            return;
        }
        self.tween_ui.switch();
        self.refresh_tag_cache();
        self.refresh_mixed();
        self.refresh_overrides();
        let tween = self.selected.as_deref().and_then(|id| self.tween_clips(id));
        // Play on rows, rebuilt only when the world or the timeline clip changes (moved out
        // for the frame and put back at the end, so drawing them allocates nothing).
        let mut bindings = self.bindings_cache.take();
        if let Some((id, clip, _)) = self.tween_target().filter(|_| tween.is_some()) {
            let key = (self.world_version, id, clip);
            if bindings.as_ref().map(|c| &c.0) != Some(&key) {
                let rows = Bindings::of(&self.world, &key.1, &key.2);
                bindings = Some((key, rows));
            }
        } else {
            bindings = None;
        }
        let at = At {
            runtime,
            floating,
            tween: tween.is_some(),
            tween_live: self.tween_ui.live.is_some(),
        };
        let mut asked = vec![];
        let mut draft = self.draft.take();
        let mut view = std::mem::take(&mut self.inspector);
        self.show_panel(
            ui,
            "inspector",
            |_| spec(),
            |e, ui, panel| {
                // The camera is seen through it.
                panel.clear = true;
                if let Some(draft) = &mut draft {
                    return e.inspector_frame(ui, panel, &mut view, draft, at, &mut asked);
                }
                panel.about(0);
                panel.apart.clear();
                panel.begin(ui)?;
                panel.take();
                panel.rows().clicks();
                view = View {
                    closed: std::mem::take(&mut view.closed),
                    ..Default::default()
                };
                let result = panel.end(ui, None, |panel| {
                    let nothing = "Select an object in the hierarchy or viewport.";
                    write_nothing(&mut panel.values(), nothing);
                });
                panel.drew(0);
                result
            },
        );
        self.draft = draft;
        self.inspector = view;
        self.commit_draft(ui, &asked, actions);
        for ask in asked {
            self.answer(ask, actions);
        }
        let timeline = self.inspector.timeline;
        if let (Some(clips), Some((room, [editable, used]))) = (&tween, timeline) {
            self.tween_strip.get().inert = !used;
            let none = Bindings::default();
            let bindings = bindings.as_ref().map_or(&none, |c| &c.1);
            if let Some(request) = self.tween_timeline(ui, room, clips, bindings, editable) {
                self.tween_request(request, actions);
            }
        }
        self.bindings_cache = bindings;
    }

    /// What the forms of the list are about.
    fn about<'a>(
        &'a self,
        world: &'a World,
        view: &'a View,
        filter: &'a str,
        marked: &'a dyn Fn(&str) -> bool,
        [editable, arrays]: [bool; 2],
        around: Option<&'a dyn Around>,
    ) -> About<'a> {
        About {
            world,
            world_version: self.world_version,
            spec: &view.spec.as_ref().expect("made with the value").1,
            base: &view.base,
            mixed: &self.mixed.all,
            filter,
            marked,
            editable,
            arrays: Some(arrays),
            lists: &view.clips,
            around,
        }
    }

    fn inspector_frame(
        &mut self,
        ui: &mut Ui,
        panel: &mut Panel,
        view: &mut View,
        draft: &mut Draft,
        at: At,
        asked: &mut Vec<Ask>,
    ) -> Result<()> {
        let world = self.world.clone();
        let subject = |draft: &Draft| {
            let mut key = Hash::default();
            key.add((&draft.id, &draft.component)).finish()
        };
        panel.about(subject(draft));
        let new = view.subject.0 != draft.id;
        let other = new || view.subject.1 != draft.component;
        if other {
            // What is held or was clicked is of what was shown before.
            panel.rows().release();
        }
        if new {
            for menu in [CARD_MENU, ADD_MENU, PREFAB_MENU, DELETE_MENU] {
                self.take_pick(menu);
            }
        }
        let high = ui.available_height();
        let timeline = view.timeline.take();
        panel.apart.clear();
        (panel.apart).extend(timeline.map(|([place, seen], _)| place.intersect(seen)));
        panel.begin(ui)?;
        if other {
            let mut rows = panel.rows();
            rows.clicks();
            rows.slides();
        }
        let wheel = ui.input(|i| {
            let over = i.pointer.hover_pos().filter(|at| panel.is_apart(*at));
            over.map_or(0.0, |_| i.raw_scroll_delta.y)
        });
        if wheel != 0.0 && panel.rows().wheel(wheel) {
            panel.redraw();
        }
        let Some(entity) = world.entity(&draft.id) else {
            return self.inspector_of_nothing(ui, panel, draft, asked);
        };
        let audio = self.audio_clips(&draft.id);
        self.follow_draft(view, draft, audio.as_ref());
        let stale = draft.rev != self.rev;
        // Play runs a pinned revision: the authored values are only to be read until Stop.
        let playing = self.previewing;
        let editable = !stale && !playing && self.drag.is_none();
        if let Some(typed) = parts::typed(panel, ["filter", "filter_shown"]) {
            typed.clone_into(&mut self.field_filter);
        }
        if editable && draft.json_mode {
            if let Some(typed) = parts::typed(panel, ["json", "json_shown"]) {
                typed.clone_into(&mut draft.json);
                draft.component_dirty = true;
            }
        }
        let given = panel.take();
        let filter = self.field_filter.trim().to_lowercase();
        let picked = self.take_pick("inspector");
        let own = entity.components.contains_key(&draft.component);
        // What is in the list, first: a click on Apply ends what is typed.
        view.lend(draft);
        let mut form = std::mem::take(&mut view.form);
        let mut value = std::mem::take(&mut view.value);
        let arrays = editable && own && !draft.dirty();
        let about = self.about(&world, view, &filter, &|_| false, [editable, arrays], None);
        let heard = form.input(ui, panel, &about, &mut value, picked);
        (view.form, view.value) = (form, value);
        if heard.changed {
            self.take_edits(view, draft, editable, asked);
        }
        view.lend(draft);
        let typed = view.form.typed_at("/tags/add");
        let typed = typed.or(view.value["tags"]["add"].as_str()).unwrap_or("");
        if typed != self.tag_ui.input {
            typed.clone_into(&mut self.tag_ui.input);
        }
        if let Some(at) = heard.entered.filter(|_| editable && !draft.dirty()) {
            self.entered(view, draft, entity, &at, asked);
        }
        if let Some((at, edit)) = heard.array.filter(|_| arrays && !draft.dirty()) {
            let at = at.strip_prefix("/component").unwrap_or(&at).to_owned();
            asked.push(Ask::Array(at, edit));
        }
        if let Some((pointer, at)) = heard.right {
            self.prefab_menu(ui, draft, entity, &pointer, at);
        }
        if let Some(menu) = heard.menu {
            self.open_form_menu(ui, "inspector", menu);
        }
        for (name, click) in heard.own {
            let what = (&*name, &click, editable);
            self.row_clicked(ui, panel, view, (draft, entity), what, asked);
        }
        self.menus_picked(editable && !draft.dirty(), asked);
        for action in given {
            let dirty = draft.dirty();
            match action.name.as_str() {
                "live" if !playing => {
                    self.prefs.live_inspector = !self.prefs.live_inspector;
                }
                name @ ("apply" | "preview") if dirty && editable => {
                    asked.push(Ask::Write(name == "preview"));
                }
                "reload" => asked.push(Ask::Reload),
                "copy" if dirty => asked.push(Ask::Copy),
                "merge" if dirty && stale => asked.push(Ask::Merge),
                "form_mode" if !dirty && draft.form.is_some() => draft.json_mode = false,
                "json_mode" if !dirty => {
                    view.form.close();
                    draft.json_mode = true;
                }
                _ => {}
            }
        }
        // It can be another component now, or have other values.
        self.follow_draft(view, draft, audio.as_ref());
        view.lend(draft);
        let mut form = std::mem::take(&mut view.form);
        let mut value = std::mem::take(&mut view.value);
        let reveal = std::mem::take(&mut self.scroll_component);
        self.live.shown |= playing;
        if std::mem::replace(&mut view.json, draft.stamp) != draft.stamp {
            // What was typed for the one before cannot be brought back in it.
            panel.start_anew("json");
        }
        #[cfg(test)]
        let mut rects = std::mem::take(&mut self.rects);
        if new {
            panel.rows().begin_at(0);
        }
        let own = entity.components.contains_key(&draft.component);
        let clean = !draft.dirty();
        let state = [editable, editable && own && clean];
        let mut changes = vec![];
        if draft.form_dirty && !self.prefs.live_inspector {
            form::changes(
                &view.base["component"],
                &value["component"],
                "",
                &mut changes,
            );
        }
        let changes: Vec<String> = changes.into_iter().map(|(at, _)| at).collect();
        let mut list = self.list(
            (view, draft, entity),
            &value["component"],
            at,
            editable,
            audio,
        );
        let marked = |at: &str| {
            let marks = self.marks(draft, entity, at);
            marks.is_some_and(|(set, at)| set.marked(at).is_some())
        };
        let json_h = (high * 0.45).max(90.0).round();
        let marks_of = Some((list.of, self.overrides.builds as u64));
        if draft.json_mode && view.marked.replace(marks_of) != marks_of {
            let marks = list.json_marks(&draft.component);
            let marks = marks.map(|(set, line, at)| {
                let ink = set.marked(at).map_or(theme::PREFAB, OverrideSet::ink);
                TypedValue::Record(
                    [
                        ("line".to_owned(), TypedValue::Int(line as i64)),
                        ("color".to_owned(), TypedValue::Color(color(ink))),
                    ]
                    .into_iter()
                    .collect(),
                )
            });
            let marks = TypedValue::List(marks.collect());
            panel.session().set_state("json_marks", marks);
        }
        let head = [form.typing(), stale, editable];
        let result = panel.end(ui, Some("rows"), |panel| {
            list.fit(panel.size("rows").x - 12.0);
            let v = &mut panel.values();
            self.write_head(v, draft, &changes, head);
            v.length("json_h", json_h);
            let about = self.about(&world, view, &filter, &marked, state, Some(&list));
            form.write(panel, &about, &value);
        });
        let about = self.about(&world, view, &filter, &marked, state, Some(&list));
        let left = form.after(ui, panel, &about, &mut value);
        #[cfg(test)]
        {
            form.mark(panel, Some(&value), &about, &mut rects);
            list.mark(panel, &form, &mut rects);
        }
        let shown = panel.rect("rows").filter(|_| result.is_ok());
        let place = |name: &str, high: f32| {
            let (rows, at) = (shown?, form.own(name)?);
            let min = rows.min + vec2(6.0, panel.rows().top(at));
            Some(Rect::from_min_size(min, vec2(rows.width() - 18.0, high)))
        };
        let camera = matches!(list.preview, Some(Ok(1..)));
        let preview = list.preview.and_then(Result::ok);
        let preview = place("room:preview:0", preview.unwrap_or(0) as f32 * HEIGHT - 4.0);
        let strip = place("room:tween:0", self.panels.bar_height("tween"));
        let card = reveal.then(|| form.own(&format!("card:{}", draft.component)));
        (view.form, view.value) = (form, value);
        #[cfg(test)]
        {
            self.rects = rects;
        }
        if left {
            self.take_edits(view, draft, editable, asked);
            ui.ctx().request_repaint();
        }
        view.lend(draft);
        if let Some(at) = card.flatten() {
            panel.rows().begin_at(at);
            panel.redraw();
            ui.ctx().request_repaint();
        }
        if camera {
            // Only while wholly visible: the renderer takes the aspect of the projection from
            // the rectangle, so a part of it would squash the image, not crop it.
            let seen = shown.map(|rows| rows.expand(0.5));
            let whole = preview.filter(|at| seen.is_some_and(|seen| seen.contains_rect(*at)));
            self.camera_preview.rect = whole.unwrap_or(Rect::NOTHING);
            self.camera_preview.camera = Some(draft.id.clone());
            #[cfg(test)]
            if let Some(rect) = preview {
                self.rects.insert("camera.preview".into(), rect);
            }
        }
        view.timeline = strip.zip(shown).map(|(place, rows)| {
            let usable = [editable && clean && !at.tween_live, editable];
            ([place, rows.intersect(ui.clip_rect())], usable)
        });
        panel.drew(subject(draft));
        result
    }

    /// The object of the draft is gone.
    fn inspector_of_nothing(
        &self,
        ui: &Ui,
        panel: &mut Panel,
        draft: &Draft,
        asked: &mut Vec<Ask>,
    ) -> Result<()> {
        panel.rows().clicks();
        let dirty = draft.dirty();
        for action in panel.take() {
            match action.name.as_str() {
                "copy" if dirty => asked.push(Ask::Copy),
                "reload" if dirty => asked.push(Ask::Reload),
                _ => {}
            }
        }
        let why = "Object was deleted in another revision. Copy or reload the draft.";
        panel.end(ui, None, |panel| {
            let v = &mut panel.values();
            write_nothing(v, why);
            v.flag("object", dirty);
            v.flag("pending", dirty);
            LIVE.on(v, self.prefs.live_inspector);
            for control in [APPLY, PREVIEW] {
                control.blocked(v, Some("The object is gone"));
            }
            for control in [RELOAD, COPY] {
                control.blocked(v, None);
            }
        })
    }

    fn list<'a>(
        &'a self,
        (view, draft, entity): (&'a View, &'a Draft, &'a Entity),
        form: &Value,
        at: At,
        editable: bool,
        audio: Option<AudioClips>,
    ) -> List<'a> {
        let prefab = entity.prefab.as_ref();
        let live = self
            .previewing
            .then(|| self.live_lines(at.runtime, &draft.id));
        let file = |(_, clip): AudioClips| self.audio_file_caption(&clip, at.runtime);
        let flag = form.get("enabled").and_then(Value::as_bool);
        let flag = flag.map(|on| {
            let mixed = self.mixed.fields.contains("/enabled");
            let same = view.base["component"]["enabled"] == on;
            (!(mixed && same)).then_some(on)
        });
        let graph = rows::graph_field(&draft.component).and_then(|field| form.get(field));
        let tween = at.tween.then(|| self.panels.bar_height("tween"));
        let mut list = List {
            editor: self,
            view,
            draft,
            entity,
            inherited: prefab.and_then(|id| self.world.prefabs.get(id)),
            flag,
            graph: graph.is_some_and(Value::is_string),
            live: live.unwrap_or_default(),
            audio: audio.map(file),
            path: self.path_spline(&draft.id),
            camera: self.is_camera(&draft.id).then_some(at.floating),
            preview: None,
            tween: tween.map(rows::rows_for),
            clean: !draft.dirty(),
            editable,
            names: 0.0,
            of: 0,
            key: 0,
        };
        let mut key = Hash::default();
        key.add((&draft.id, &draft.component, draft.json_mode, draft.stamp));
        key.add((editable, list.clean, draft.component_dirty));
        key.add((
            &view.closed,
            view.loose,
            &list.live,
            &list.audio,
            list.tween,
        ));
        key.add((self.tag_ui.expanded, &self.tag_ui.input, &self.extra));
        key.add((self.rev, self.scene_input.path_point));
        key.add((list.camera, self.prefs.camera_preview));
        list.of = key.finish();
        list
    }

    /// What is above the list, and the text of the JSON.
    fn write_head(
        &self,
        v: &mut Values,
        draft: &Draft,
        changes: &[String],
        [typing, stale, editable]: [bool; 3],
    ) {
        let (dirty, playing) = (draft.dirty(), self.previewing);
        let live = self.prefs.live_inspector;
        v.flag("is_nothing", false);
        v.flag("is_stale", stale && !playing);
        v.text(
            "stale",
            format_args!("Stale draft · revision {}", draft.rev),
        );
        v.flag("can_merge", dirty);
        MERGE.ready(v, theme::TEXT);
        let notice = if playing {
            "Playing · read-only (stop Play to edit)"
        } else if !self.extra.is_empty() {
            "Several objects selected · Transform and component field edits apply to each one that has the field"
        } else {
            ""
        };
        v.flag("noticed", !notice.is_empty());
        v.text("notice", notice);
        v.flag("object", true);
        LIVE.on(v, live);
        // With Live on, the draft buttons only matter for what is not written by itself. They
        // are not there for what is typed or dragged: the list would move under the pointer.
        let any = dirty || typing;
        let pending = !live || draft.component_dirty || (dirty && stale);
        v.flag("pending", pending);
        v.flag("as_you_go", !pending);
        let nothing = (!any).then_some("Nothing was changed");
        let not_now = "Not while the draft is stale, or something plays or is dragged";
        let why = nothing.or((!editable).then_some(not_now));
        for control in [APPLY, PREVIEW] {
            control.blocked(v, why);
        }
        for control in [RELOAD, COPY] {
            control.blocked(v, nothing);
        }
        v.flag("has_changes", !changes.is_empty());
        let all = changes.join(", ");
        v.text(
            "changes",
            format_args!("{} changed field(s): {all}", changes.len()),
        );
        let open = !draft.component.is_empty();
        v.flag("component", open);
        v.flag("modes_off", dirty);
        AS_FORM.on(v, !draft.json_mode);
        AS_JSON.on(v, draft.json_mode);
        v.flag("by_form", open && !draft.json_mode);
        v.flag("by_json", open && draft.json_mode);
        for name in ["filter", "filter_shown"] {
            v.text(name, &self.field_filter);
        }
        for name in ["json", "json_shown"] {
            v.text(name, &draft.json);
        }
        v.flag("json_off", !editable);
    }

    /// A click on one of the Inspector's own rows.
    fn row_clicked(
        &mut self,
        ui: &Ui,
        panel: &Panel,
        view: &mut View,
        (draft, entity): (&mut Draft, &Entity),
        (name, click, editable): (&str, &Click, bool),
        asked: &mut Vec<Ask>,
    ) {
        let (kind, of) = name.split_once(':').unwrap_or((name, ""));
        let below = |x: f32| view.form.below(panel, name, x);
        if click.button == PointerButton::Right {
            match kind {
                "pose" => self.card_menu(ui, below(6.0), "core.transform"),
                "card" => self.card_menu(ui, below(6.0), of),
                "override" => {
                    if let Some(at) = below(6.0) {
                        self.prefab_menu(ui, draft, entity, &format!("/component{of}"), at);
                    }
                }
                _ => {}
            }
            return;
        }
        if click.button != PointerButton::Left {
            return;
        }
        let clean = !draft.dirty();
        let free = clean && editable;
        let tag = |add: Option<&str>, remove: Option<&str>| {
            let all = |tag: Option<&str>| tag.map(str::to_owned).into_iter().collect();
            Ask::Tags(TagRequest {
                add: all(add),
                remove: all(remove),
            })
        };
        match kind {
            "preview" => asked.push(Ask::CameraPreview),
            "live" if !of.is_empty() => {}
            "live" | "object" | "tween" | "relations" | "audio" | "path" | "load" => {
                view.turn(kind);
            }
            "id" => ui.ctx().copy_text(draft.id.clone()),
            "tags" => {
                self.tag_ui.expanded = !self.tag_ui.expanded;
                view.form.renew();
            }
            "tag" => {
                let remove = click.part(|_, right| right < 6.0 + super::rows::TOOL + 4.0);
                asked.extend((free && remove == Some(true)).then(|| tag(None, Some(of))));
            }
            "tag_add" if free => {
                let typed = self.tag_ui.input.trim();
                asked.extend((!typed.is_empty()).then(|| tag(Some(typed), None)));
            }
            "suggest" => asked.extend(free.then(|| tag(Some(of), None))),
            "components" if free && click.on_button() == Some(true) => {
                if let Some(at) = below(6.0) {
                    self.add_menu(ui, at);
                }
            }
            "pose" => self.card_clicked(
                ui,
                view,
                (draft, entity),
                ("core.transform", click, editable),
                below(150.0),
                asked,
            ),
            "card" => self.card_clicked(
                ui,
                view,
                (draft, entity),
                (of, click, editable),
                below(150.0),
                asked,
            ),
            "add_pose" if editable => {
                draft.transform = Some(Transform::default());
                draft.transform_dirty = true;
            }
            "blocker" if free => asked.push(Ask::Blocker(!rows::blocks(&self.world, entity))),
            "override" => {
                if let Some(at) = below(6.0) {
                    self.prefab_menu(ui, draft, entity, &format!("/component{of}"), at);
                }
            }
            "stage" => {
                let own = entity.components.contains_key(&draft.component);
                match rows::key(click) {
                    Some(0) if !own && editable => draft.component_dirty = true,
                    Some(1) if own && free => {
                        asked.push(Ask::Card(Do::Remove, draft.component.clone()));
                    }
                    _ => {}
                }
            }
            "new_clip" if free => asked.push(Ask::NewClip),
            "point" => self.scene_input.path_point = of.parse().ok(),
            "path_keys" if free => match rows::key(click) {
                Some(0) => asked.push(Ask::Path("path.add_point")),
                Some(1) => asked.push(Ask::Path("path.remove_point")),
                _ => {}
            },
            "object_keys" if free => match rows::key(click) {
                Some(0) => asked.push(Ask::Duplicate),
                Some(1) => {
                    if let Some(at) = below(6.0) {
                        self.delete_menu(ui, at);
                    }
                }
                _ => {}
            },
            "load_key" if free => self.entered(view, draft, entity, "/load/component", asked),
            _ => {}
        }
    }

    /// A click on the header of a component.
    fn card_clicked(
        &mut self,
        ui: &Ui,
        view: &mut View,
        (draft, entity): (&mut Draft, &Entity),
        (component, click, editable): (&str, &Click, bool),
        below: Option<Pos2>,
        asked: &mut Vec<Ask>,
    ) {
        let world = self.world.clone();
        let pose = component == "core.transform";
        let open = draft.component == component;
        let there = pose || super::ui::component_value(&world, entity, component).is_some();
        let flag = self.flag(draft, entity, component).filter(|_| !pose);
        let tools = rows::tools(component, there, open);
        let clean = !draft.dirty();
        let free = clean && editable;
        match click.part(rows::part(flag.is_some(), tools.len())) {
            Some(Part::Fold | Part::Title) if pose => view.turn("pose"),
            Some(Part::Fold) if open && clean => {
                view.form.close();
                draft.open_component(&world, entity, "");
            }
            Some(Part::Fold | Part::Title) if !open && clean => {
                draft.open_component(&world, entity, component);
            }
            Some(Part::Check) if editable && (open || clean) => {
                if !open {
                    // The live Inspector commits it as one revision
                    // (ACL: set SEL COMPONENT/enabled B).
                    draft.open_component(&world, entity, component);
                }
                let mixed = open && self.mixed.fields.contains("/enabled");
                let mixed =
                    mixed && draft.form_base.get("enabled") == flag.map(Value::Bool).as_ref();
                let on = mixed || flag != Some(true);
                if let Some(Value::Object(form)) = &mut draft.form {
                    form.insert("enabled".into(), json!(on));
                    if let Value::Object(base) = &mut draft.form_base {
                        if mixed {
                            // A change also where the first of them has it already.
                            base.insert("enabled".into(), json!(!on));
                        }
                    }
                    // What the value leaves out is the default it had.
                    draft.form_dirty = draft.form != Some(draft.form_base.clone());
                    view.form.renew();
                }
            }
            Some(Part::Tool(at)) if free => match tools.get(at) {
                Some(Tool::More) => self.card_menu(ui, below, component),
                Some(Tool::Reset) if self.resettable(view, entity, component) => {
                    asked.push(Ask::Card(Do::Reset, component.to_owned()));
                }
                Some(Tool::Graph) => asked.push(Ask::Card(Do::Graph, component.to_owned())),
                Some(Tool::Play) => asked.push(Ask::Card(Do::Play, component.to_owned())),
                _ => {}
            },
            _ => {}
        }
    }

    /// The flag of a component as it is now, with its default.
    fn flag(&self, draft: &Draft, entity: &Entity, component: &str) -> Option<bool> {
        let open = draft.form.as_ref().filter(|_| draft.component == component);
        let value = match open {
            Some(form) => Some(form.clone()),
            None => super::ui::component_value(&self.world, entity, component),
        };
        let flag = value.and_then(|value| value.get("enabled")?.as_bool());
        flag.or_else(|| flag_default(self, component))
    }

    /// Opens a menu about the object that is selected now; another one closes it.
    fn open_menu(&mut self, ui: &Ui, id: &'static str, at: Pos2, items: Box<PanelItems>) {
        let of = self.selected.clone();
        let items: Box<PanelItems> = Box::new(move |e| match e.selected == of {
            true => items(e),
            false => vec![],
        });
        self.panel_menu = Some(PanelMenu {
            panel: "inspector",
            id,
            at,
            items,
        });
        ui.ctx().request_repaint();
    }

    /// The menu of a component (the draft is back when it asks for its entries).
    fn card_menu(&mut self, ui: &Ui, at: Option<Pos2>, component: &str) {
        let Some(at) = at else {
            return;
        };
        let component = component.to_owned();
        let items = move |e: &Editor| {
            let draft = e.draft.as_ref();
            let entity = draft.and_then(|draft| e.world.entity(&draft.id));
            let (Some(draft), Some(entity)) = (draft, entity) else {
                return vec![];
            };
            let of = &*component;
            let own = entity.components.contains_key(of);
            let value = super::ui::component_value(&e.world, entity, of);
            if value.is_none() && of != "core.transform" {
                return vec![];
            }
            let free = !draft.dirty() && draft.rev == e.rev && !e.previewing;
            let open = draft.component == of;
            let item = |what: Do, on: bool, why: &'static str| {
                let place = Do::ALL.iter().position(|w| *w == what).unwrap_or(0);
                PanelItem {
                    disabled: !(on && free),
                    why,
                    line: what == Do::Remove,
                    ..PanelItem::new(
                        what.label(),
                        BarRun::Pick(CARD_MENU, format!("{place}:{of}")),
                    )
                }
            };
            let mut items = vec![item(
                Do::Reset,
                e.resettable(&e.inspector, entity, of),
                "Back to the default values, or the prefab's (ACL: reset SEL COMPONENT)",
            )];
            if open && rows::playable(of) {
                let why = "Start Play preview and play this clip / source";
                items.push(item(Do::Play, true, why));
            }
            let why = "Copy the values (Paste on the same component of other objects)";
            items.push(item(Do::Copy, true, why));
            let copied = e.component_clipboard.as_ref().is_some_and(|c| c.0 == of);
            let why = "Paste the copied values on every selected object with this component";
            items.push(item(Do::Paste, copied, why));
            if open && of == "render.camera" {
                let main = value.is_some_and(|value| value["active"] == true);
                let why = "active=true here, false on every other camera (ACL: camera main ID)";
                items.push(item(Do::MainCamera, !main, why));
            }
            if of != "core.transform" {
                let why = "Remove the authored component (ACL: remove SEL COMPONENT)";
                items.push(item(Do::Remove, own, why));
            }
            items
        };
        self.open_menu(ui, CARD_MENU, at, Box::new(items));
    }

    /// Every component the object lacks, after the templates of behaviors.
    fn add_menu(&mut self, ui: &Ui, at: Pos2) {
        let behaviors = BEHAVIORS.iter().map(|(id, title)| {
            let pick = BarRun::Pick(ADD_MENU, format!("command:{id}"));
            (title.to_string(), pick, false)
        });
        let world = &self.world;
        let entity = self.selected.as_deref().and_then(|id| world.entity(id));
        let has = entity.map(|entity| world.resolved_components(entity));
        let registered = self.registry.components.keys();
        let mut all: Vec<&String> = registered
            .chain(world.component_schemas.keys())
            .filter(|id| *id != "core.transform")
            .filter(|id| !has.as_ref().is_some_and(|has| has.contains_key(*id)))
            .collect();
        all.sort();
        all.dedup();
        let components = all.into_iter().map(|id| {
            let needs = axiom_core::ops::requirements(&self.registry, id);
            let capabilities = needs.capabilities.iter();
            let capabilities = capabilities.filter(|c| !world.capabilities.contains_key(*c));
            let systems = needs.systems.iter().filter(|s| !world.systems.contains(s));
            let missing: Vec<&str> = capabilities.chain(systems).map(|n| &**n).collect();
            let says = match &*missing {
                [] => id.clone(),
                missing => format!("{id}   + {}", missing.join(", ")),
            };
            let pick = BarRun::Pick(ADD_MENU, id.clone());
            (says, pick, !missing.is_empty())
        });
        let all: Vec<_> = behaviors.chain(components).collect();
        let items = move |e: &Editor| {
            let free = e.draft.as_ref().is_some_and(|draft| !draft.dirty());
            let item = |(at, (says, pick, brings)): (usize, &(String, BarRun, bool))| PanelItem {
                disabled: !free || e.previewing,
                why: if *brings {
                    "Adds what it needs to the world in the same revision"
                } else {
                    ""
                },
                line: at == BEHAVIORS.len(),
                ..PanelItem::new(says, pick.clone())
            };
            all.iter().enumerate().map(item).collect()
        };
        self.open_menu(ui, ADD_MENU, at, Box::new(items));
    }

    fn delete_menu(&mut self, ui: &Ui, at: Pos2) {
        let items = |_: &Editor| {
            let run = BarRun::Pick(DELETE_MENU, String::new());
            vec![PanelItem {
                why: "Children become roots and keep local transforms",
                ..PanelItem::new("Delete object", run)
            }]
        };
        self.open_menu(ui, DELETE_MENU, at, Box::new(items));
    }

    /// The menu of a field that overrides the prefab; none of any other.
    fn prefab_menu(&mut self, ui: &Ui, draft: &Draft, entity: &Entity, pointer: &str, at: Pos2) {
        let Some((set, field)) = self.marks(draft, entity, pointer) else {
            return;
        };
        if set.marked(field).is_none() {
            return;
        }
        let component = match pointer.starts_with("/transform/") {
            true => "core.transform".to_owned(),
            false => draft.component.clone(),
        };
        let field = field.to_owned();
        let items = move |e: &Editor| {
            let set = e.overrides.get(&component);
            let all = set.map_or(vec![], |set| set.menu(&field, e.prefab_apply_allowed()));
            let item = |entry: super::prefab_overrides::Entry| {
                let what = match entry.action {
                    PrefabAction::Revert => "revert",
                    PrefabAction::Apply => "apply",
                };
                let pick = format!("{what}:{component}:{}", entry.pointer);
                PanelItem {
                    disabled: !entry.why.is_empty() || e.previewing,
                    why: entry.why,
                    ..PanelItem::new(entry.label, BarRun::Pick(PREFAB_MENU, pick))
                }
            };
            all.into_iter().map(item).collect()
        };
        self.open_menu(ui, PREFAB_MENU, at, Box::new(items));
    }

    fn menus_picked(&mut self, free: bool, asked: &mut Vec<Ask>) {
        let card = self.take_pick(CARD_MENU).filter(|_| free);
        asked.extend(card.and_then(|pick| {
            let (at, component) = pick.split_once(':')?;
            let what = *Do::ALL.get(at.parse::<usize>().ok()?)?;
            Some(Ask::Card(what, component.to_owned()))
        }));
        asked.extend(self.take_pick(ADD_MENU).filter(|_| free).map(Ask::Add));
        let prefab = self.take_pick(PREFAB_MENU).filter(|_| free);
        asked.extend(prefab.and_then(|pick| {
            let mut parts = pick.splitn(3, ':').map(str::to_owned);
            let action = match parts.next()?.as_str() {
                "apply" => PrefabAction::Apply,
                _ => PrefabAction::Revert,
            };
            Some(Ask::Prefab(action, parts.next()?, parts.next()?))
        }));
        let delete = self.take_pick(DELETE_MENU).filter(|_| free);
        asked.extend(delete.map(|_| Ask::Delete));
    }

    /// Live Inspector: Escape goes back to the committed values; otherwise an edited draft
    /// commits once nothing is held or typed any more (drag released, Enter, another field):
    /// one revision per interaction. Apply, Preview and Copy JSON do the same when asked.
    fn commit_draft(&mut self, ui: &Ui, asked: &[Ask], actions: &mut Vec<Action>) {
        let Some(mut draft) = self.draft.take() else {
            return;
        };
        let write = asked.iter().find_map(|ask| match ask {
            Ask::Write(preview) => Some(*preview),
            _ => None,
        });
        let copy = asked.iter().any(|ask| matches!(ask, Ask::Copy));
        let reload = asked.iter().any(|ask| matches!(ask, Ask::Reload));
        let live = self.prefs.live_inspector && !draft.component_dirty;
        let ready = draft.dirty() && draft.rev == self.rev && self.drag.is_none();
        let ready = ready && live && write.is_none() && !copy && !reload && !self.previewing;
        let taken = self.options.is_some() || self.renaming.is_some();
        let taken = taken || self.panel_menu.is_some();
        let cancel = ready && !taken && ui.input(|i| i.key_pressed(Key::Escape));
        // While an earlier edit is saving the draft waits (kept by `apply_staged`), so the
        // writer never refuses it as "still being prepared".
        let auto = ready && !cancel && self.saving == 0 && !self.inspector.form.busy(ui);
        let write = write.or(auto.then_some(false));
        let mut submitted = None;
        if copy || write.is_some() {
            match super::inspector_edits(&self.world, &self.registry, &draft, &self.extra) {
                Ok(edits) if edits.is_empty() => {
                    if auto {
                        draft.mark_committed();
                    }
                }
                Ok(edits) => {
                    let expected_rev = Some(draft.rev);
                    let apply = |edits| Request::Apply {
                        expected_rev,
                        edits,
                    };
                    if copy {
                        let text = serde_json::to_string_pretty(&apply(edits.clone()));
                        ui.ctx().copy_text(text.unwrap_or_default());
                    }
                    if let Some(preview) = write {
                        let request = if preview {
                            Request::Preview {
                                expected_rev,
                                edits,
                            }
                        } else {
                            // Kept until the write commits: a refused write brings it back.
                            submitted = Some((draft.clone(), edits.clone()));
                            apply(edits)
                        };
                        actions.push(Action::Write {
                            request,
                            select: None,
                        });
                        if auto {
                            draft.mark_committed();
                        }
                    }
                }
                Err(error) => self.set_error(format!("Invalid component JSON · {error}")),
            }
        }
        self.draft = Some(draft);
        if let Some((draft, edits)) = submitted {
            self.track_submitted(draft, self.world.clone(), &edits);
        }
        if reload || cancel {
            self.inspector.form.close();
            self.select(self.selected.clone());
            self.notice(if cancel {
                "Edit cancelled (Esc)"
            } else {
                "Reloaded the committed object"
            });
        }
    }

    fn answer(&mut self, ask: Ask, actions: &mut Vec<Action>) {
        let Some((id, component)) = self
            .draft
            .as_ref()
            .map(|draft| (draft.id.clone(), draft.component.clone()))
        else {
            return;
        };
        match ask {
            Ask::Write(_) | Ask::Copy | Ask::Reload => {}
            Ask::Merge => self.run_and_report("merge.open", Some("draft"), actions),
            Ask::Card(what, of) => match what {
                Do::Reset => actions.extend(self.reset_component(&of)),
                Do::Copy => self.copy_component(&of),
                Do::Paste => actions.extend(self.paste_component(&of)),
                Do::MainCamera => actions.extend(self.make_main_camera()),
                Do::Remove => actions.extend(self.remove_component(&id, &of)),
                Do::Play => match self.play_clip(&of) {
                    Some(action) => actions.push(action),
                    None => self.set_error("Nothing to play: pick a clip on the timeline"),
                },
                Do::Graph => self.edit_graph(&id, &of),
            },
            Ask::Array(at, edit) => {
                actions.extend(self.edit_component_array(&component, &at, &edit));
            }
            Ask::Prefab(action, of, at) => actions.extend(self.prefab_field(action, &of, &at)),
            Ask::Scene(scene, member) => {
                let edit = CoreEdit::SetSceneMembership {
                    scene,
                    entity: id,
                    member,
                };
                actions.push(self.write(vec![Edit::Core(edit)], None));
            }
            Ask::Clip(clip) => actions.extend(self.set_audio_clip(&clip)),
            Ask::NewClip => {
                self.options = super::options::OptionsDialog::for_command(self, "audio.new_clip");
            }
            Ask::Tags(request) => {
                let before = actions.len();
                actions.extend(self.edit_tags(&request.add, &request.remove));
                // The typed tag is kept when it was refused (e.g. invalid_tag), so it can be fixed.
                if !request.add.is_empty() && (actions.len() > before || !self.error) {
                    self.tag_ui.input.clear();
                    self.inspector.clear(["tags", "add"]);
                }
            }
            Ask::Add(what) => match what.strip_prefix("command:") {
                Some(command) => {
                    if let Some(command) = super::commands::command(command) {
                        self.invoke(command.id, actions);
                    }
                }
                None => actions.extend(self.add_component(&what)),
            },
            Ask::CameraPreview => self.run_into("view.camera_preview", actions),
            Ask::Path(command) => self.run_and_report(command, None, actions),
            Ask::Blocker(on) => actions.extend(self.camera_blocker(&[id], on)),
            Ask::Duplicate => actions.extend(self.duplicate_ids(&[id])),
            Ask::Delete => actions.extend(self.delete_ids(&[id])),
        }
    }

    fn run_and_report(&mut self, id: &str, arg: Option<&str>, actions: &mut Vec<Action>) {
        match self.run_command_with(id, arg) {
            Ok(more) => actions.extend(more),
            Err(error) => self.set_error(format!("{error:#}")),
        }
    }

    /// Opens what the component of the object `id` runs in the Graphs tab.
    fn edit_graph(&mut self, id: &str, component: &str) {
        let field = rows::graph_field(component).unwrap_or_default();
        let entity = self.world.entity(id);
        let value = entity.and_then(|e| super::ui::component_value(&self.world, e, component));
        let Some(name) = value.as_ref().and_then(|value| value[field].as_str()) else {
            return;
        };
        let result = match component {
            "fsm.agent" => self.graph_open(name),
            _ => self.graph_open_doc(GraphDoc::Animator, name),
        };
        if let Err(error) = result {
            self.problem(&error);
        }
    }

    fn tween_request(&mut self, request: TweenRequest, actions: &mut Vec<Action>) {
        match request {
            TweenRequest::Command(command) => self.run_and_report(command, None, actions),
            TweenRequest::MoveKey {
                clip,
                track,
                index,
                time,
            } => {
                actions.extend(self.move_tween_key(&clip, track, index, time));
                self.tween_ui.key = None;
            }
            TweenRequest::Options { clip, options } => {
                actions.extend(self.set_tween_options(&clip, &options));
            }
            TweenRequest::AddTrack { clip, property } => {
                actions.extend(self.add_tween_track(&clip, &property));
            }
            TweenRequest::RemoveClip(clip) => actions.extend(self.remove_tween_clip(&clip)),
            // ACL: remove resources[id=runtime.bindings] events/B/calls C (events B when it
            // is the binding's only call).
            TweenRequest::Unbind(play) => {
                let (field, index) = if play.calls > 1 {
                    (format!("/events/{}/calls", play.binding), play.call)
                } else {
                    ("/events".to_owned(), play.binding)
                };
                let edit = ArrayEdit::Remove(index);
                actions.extend(self.edit_resource_array("runtime.bindings", &field, &edit));
            }
        }
    }
}

/// Only `why` is shown.
fn write_nothing(v: &mut Values, why: &str) {
    v.flag("is_nothing", true);
    v.text("nothing", why);
    for name in [
        "is_stale",
        "noticed",
        "object",
        "as_you_go",
        "has_changes",
        "component",
        "by_json",
        "form",
        "editing",
        "colouring",
    ] {
        v.flag(name, false);
    }
}
