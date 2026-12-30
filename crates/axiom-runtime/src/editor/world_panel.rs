//! Window ▸ World (world id/title, capabilities, systems by phase, resources) and the
//! Inspector's tag chips. Every write goes through `axiom_core::ops`, like the ACL verbs
//! `world`, `capability`, `system`, `resource`, `tag`, `add` and `event declare`. The rows
//! both draw are rebuilt only when the revision (or the staged world) changes, never per frame.
use super::bars::{hex, Values};
use super::canvas::Key;
use super::panel::{Panel, Spec};
use super::parts::{self, control, Control, FIELD};
use super::{theme, Action, Editor};
use axiom_core::post;
use axiom_core::{ops, World};
use axiom_ui::TypedValue;
use egui::{RichText, Ui};
use serde_json::Value;

const MUTED: egui::Color32 = egui::Color32::from_rgb(155, 174, 194);
const ACCENT: egui::Color32 = egui::Color32::from_rgb(105, 222, 195);

/// Identity of the world a cache was built from: the revision and the editor's world version
/// (a staged write shows a new world at the same revision).
type WorldKey = (i64, u64);

struct Row {
    id: String,
    /// Display text built with the cache (no formatting while drawing).
    text: String,
    /// Why the row cannot be removed, if it cannot.
    locked: Option<String>,
}

/// Rows of the World window for one world.
struct WorldRows {
    key: WorldKey,
    capabilities: Vec<Row>,
    missing_capabilities: Vec<String>,
    /// Scheduled systems sorted by (phase, id).
    systems: Vec<Row>,
    /// Registered systems the world does not schedule, as (id, "phase · capability").
    missing_systems: Vec<(String, String)>,
    resources: Vec<Row>,
    missing_resources: Vec<String>,
    heading: [String; 3],
    /// `render.environment` post settings (default = off; invalid authored values read as off).
    post: axiom_core::post::PostProcess,
    /// `render.environment` sky mode: none | gradient | procedural.
    sky: &'static str,
}

impl WorldRows {
    fn build(key: WorldKey, world: &World, registry: &axiom_core::Registry) -> Self {
        let capabilities: Vec<Row> = world
            .capabilities
            .iter()
            .map(|(id, version)| {
                let users = ops::capability_users(world, registry, id).len();
                Row {
                    id: id.clone(),
                    text: format!("{id}  v{version} · {users} use(s)"),
                    locked: if id == "core" {
                        Some("the core capability is required".into())
                    } else if users > 0 {
                        Some(format!(
                            "used by {users} component(s)/resource(s)/system(s); remove those first"
                        ))
                    } else {
                        None
                    },
                }
            })
            .collect();
        let missing_capabilities = registry
            .capabilities
            .keys()
            .filter(|c| !world.capabilities.contains_key(*c))
            .cloned()
            .collect();
        let mut scheduled: Vec<(u32, &String)> = world
            .systems
            .iter()
            .map(|s| (registry.systems.get(s).map_or(u32::MAX, |d| d.phase), s))
            .collect();
        scheduled.sort();
        let systems = scheduled
            .into_iter()
            .map(|(phase, id)| {
                let d = registry.systems.get(id);
                let dependents: Vec<&str> = world
                    .systems
                    .iter()
                    .filter(|s| {
                        registry
                            .systems
                            .get(s.as_str())
                            .is_some_and(|d| d.after.iter().any(|a| a == id))
                    })
                    .map(String::as_str)
                    .collect();
                Row {
                    id: id.clone(),
                    text: match d {
                        Some(d) => format!("{phase:>3}  {id}  ({})", d.capability),
                        None => format!("  ?  {id}  (not registered)"),
                    },
                    locked: (!dependents.is_empty())
                        .then(|| format!("{} must run after it", dependents.join(", "))),
                }
            })
            .collect();
        let mut missing: Vec<&axiom_core::SystemDescriptor> = registry
            .systems
            .values()
            .filter(|d| !world.systems.contains(&d.id))
            .collect();
        missing.sort_by(|a, b| (a.phase, &a.id).cmp(&(b.phase, &b.id)));
        let missing_systems = missing
            .into_iter()
            .map(|d| (d.id.clone(), format!("{} · {}", d.phase, d.capability)))
            .collect();
        let resources = world
            .resources
            .iter()
            .map(|(id, value)| {
                let capability = registry
                    .resources
                    .get(id)
                    .map_or("world schema", |d| d.capability.as_str());
                let bytes = serde_json::to_vec(value).map_or(0, |v| v.len());
                Row {
                    id: id.clone(),
                    text: format!("{capability} · {bytes} B"),
                    locked: None,
                }
            })
            .collect();
        let missing_resources = registry
            .resources
            .keys()
            .chain(world.resource_schemas.keys())
            .filter(|r| !world.resources.contains_key(*r))
            .cloned()
            .collect();
        Self {
            key,
            heading: [
                format!("CAPABILITIES · {}", world.capabilities.len()),
                format!("SYSTEMS · {} · by phase", world.systems.len()),
                format!("RESOURCES · {}", world.resources.len()),
            ],
            capabilities,
            missing_capabilities,
            systems,
            missing_systems,
            resources,
            missing_resources,
            post: world
                .resources
                .get("render.environment")
                .and_then(|e| e.get("post"))
                .and_then(|p| serde_json::from_value(p.clone()).ok())
                .unwrap_or_default(),
            sky: match world
                .resources
                .get("render.environment")
                .and_then(|e| e.get("sky"))
                .and_then(|s| s.get("mode"))
                .and_then(Value::as_str)
            {
                Some("gradient") => "gradient",
                Some("procedural") => "procedural",
                _ => "none",
            },
        }
    }
}

/// Window ▸ World state (the World tab; whether it is open lives in the dock layout).
#[derive(Default)]
pub(crate) struct WorldPanel {
    rows: Option<WorldRows>,
    /// Chosen in the "add" combo boxes.
    pub(super) capability: String,
    pub(super) system: String,
    pub(super) resource: String,
    /// JSON for the resource being created (prefilled with its default).
    resource_json: String,
    pub(super) id: String,
    pub(super) title: String,
    /// The world the id/title fields were loaded from (reloaded when it changes).
    meta_key: Option<WorldKey>,
    /// The world id/title last loaded into the fields.
    loaded: (String, String),
    /// The values of [`SETTINGS`] on screen: the world's, or those of a drag until its write
    /// arrives.
    pub(super) draft: [f32; SETTINGS.len()],
    /// A write of one of them was sent for the world the panel shows.
    sent: bool,
    /// The world the draft is about.
    draft_key: Option<WorldKey>,
    /// Row rebuilds so far (tests: the rows are not rebuilt per frame).
    #[cfg(test)]
    pub builds: usize,
}

impl WorldPanel {
    /// Drops the cached rows (e.g. after the registry changed).
    pub fn invalidate(&mut self) {
        self.rows = None;
    }
}

/// A number of the `post` settings. Its slider, its field and their value have its ID.
struct Setting {
    id: &'static str,
    label: &'static str,
    range: (f32, f32),
    decimals: usize,
    /// The flag it is shown with.
    with: &'static str,
}

const fn setting(
    id: &'static str,
    label: &'static str,
    range: (f32, f32),
    decimals: usize,
    with: &'static str,
) -> Setting {
    Setting {
        id,
        label,
        range,
        decimals,
        with,
    }
}

const SETTINGS: [Setting; 8] = [
    setting("exposure", "Exposure", post::EXPOSURE_RANGE, 2, "hdr"),
    setting(
        "threshold",
        "Bloom threshold",
        post::THRESHOLD_RANGE,
        2,
        "bloom",
    ),
    setting(
        "intensity",
        "Bloom intensity",
        post::INTENSITY_RANGE,
        2,
        "bloom",
    ),
    setting("radius", "Bloom radius", post::RADIUS_RANGE, 2, "bloom"),
    setting(
        "ssao_intensity",
        "SSAO intensity",
        post::SSAO_INTENSITY_RANGE,
        2,
        "ssao",
    ),
    setting(
        "ssao_radius",
        "SSAO radius",
        post::SSAO_RADIUS_RANGE,
        2,
        "ssao",
    ),
    setting("ssao_bias", "SSAO bias", post::SSAO_BIAS_RANGE, 3, "ssao"),
    setting(
        "ssao_power",
        "SSAO power",
        post::SSAO_POWER_RANGE,
        2,
        "ssao",
    ),
];

/// The world's values of [`SETTINGS`].
fn authored(post: &post::PostProcess) -> [f32; SETTINGS.len()] {
    let hdr = post.hdr.unwrap_or_default();
    let bloom = hdr.bloom.unwrap_or_default();
    let ssao = post.ssao.unwrap_or_default();
    [
        hdr.exposure,
        bloom.threshold,
        bloom.intensity,
        bloom.radius,
        ssao.intensity,
        ssao.radius,
        ssao.bias,
        ssao.power,
    ]
}

const APPLY_ID: Control = control!("apply_id");
const APPLY_TITLE: Control = control!("apply_title");
const CAPABILITY: Control = control!("capability");
const CAPABILITY_ADD: Control = control!("capability_add");
const SYSTEM: Control = control!("system");
const SYSTEM_ADD: Control = control!("system_add");
const RESOURCE: Control = control!("resource");
const RESOURCE_CREATE: Control = control!("resource_create");
/// The sky modes and the anti-aliasing: the control, what it stands for, what it says.
const SKY: [(Control, &str, &str, &str); 3] = [
    (
        control!("sky_gradient"),
        "gradient",
        "Gradient",
        "Zenith / horizon / ground colours; adds the sky light (ambient mode sky) when no ambient is authored",
    ),
    (
        control!("sky_procedural"),
        "procedural",
        "Procedural",
        "Daylight sky following the first directional light; adds the sky light when no ambient is authored",
    ),
    (
        control!("sky_none"),
        "none",
        "None",
        "Legacy background; removes the sky and a sky-mode ambient",
    ),
];
const ANTIALIASING: [(Control, &str, &str, &str); 2] = [
    (
        control!("aa_none"),
        "none",
        "None",
        "No anti-aliasing (the legacy output)",
    ),
    (
        control!("aa_fxaa"),
        "fxaa",
        "FXAA",
        "Post-process edge filter on the final colours (not MSAA); can soften fine texture detail",
    ),
];
const EFFECTS: [(Control, &str, &str, &str); 3] = [
    (
        control!("post_hdr"),
        "hdr",
        "HDR + ACES",
        "16-bit float scene colour, exposure and ACES (Hill fitted) tone mapping",
    ),
    (
        control!("post_bloom"),
        "bloom",
        "Bloom",
        "Glow around bright (HDR) pixels; turns HDR on",
    ),
    (
        control!("post_ssao"),
        "ssao",
        "SSAO",
        "Screen-space ambient occlusion contact shadows on opaque geometry",
    ),
];
/// The menus of what can be added.
const MENUS: [&str; 3] = ["world_capability", "world_system", "world_resource"];

fn spec(scale: f32) -> Spec {
    let (text, muted, accent) = (hex(theme::TEXT), hex(MUTED), hex(ACCENT));
    let mut doc = String::from(
        "use Studio\n\nWindow #root \"\":\n  Column fill gap=4:\n    \
         ScrollView #scroll fill pad=0:\n      Column #all w=@in gap=4 pad=4:\n",
    );
    let mut add = |depth: usize, line: &str| {
        for _ in 0..depth + 4 {
            doc += "  ";
        }
        doc += line.trim_end();
        doc.push('\n');
    };
    let heading = |says: &str| format!("Text {says} h=20 pad=0 font=11 color={muted}");
    let row = "Row gap=6 align=center:";
    let line = format!("Box h=1 bg={}", hex(theme::BORDER));
    let remove = |action: &str| {
        format!(
            "Button \"Remove\" h=20 radius=5 font=11 weight=400 bg={back} border={back} \
             color=@r.ink disabled=@r.off disabled_tooltip=@r.why -> {action}(@r.id)",
            back = hex(theme::CONTROL)
        )
    };
    let mono = format!("Text @r.text hit fill truncate=true tooltip=@r.text h=20 pad=0 font=11.5 font_family=monospace color={text}");
    add(0, &heading("\"WORLD\""));
    for (id, label, apply) in [("id", "ID", APPLY_ID), ("title", "Title", APPLY_TITLE)] {
        add(0, row);
        add(
            1,
            &format!("Text \"{label}\" w=40 h=24 pad=0 font=12.5 color={text}"),
        );
        let action = apply.id;
        add(
            1,
            &format!("Input #{id} fill {FIELD} disabled=@off <-> {id} -> {action}"),
        );
        add(1, &apply.button("\"Apply\"", ""));
    }
    let more = parts::opens(scale);
    let choose = |c: &Control, value: &str| c.button(value, &format!("fill {more}"));
    for (title, list, what, choice, button) in [
        (
            "@capabilities_title",
            "capabilities",
            "capability_remove",
            choose(&CAPABILITY, "@capability_now"),
            CAPABILITY_ADD.button("\"Add capability\"", ""),
        ),
        (
            "@systems_title",
            "systems",
            "system_remove",
            choose(&SYSTEM, "@system_now"),
            SYSTEM_ADD.button(
                "\"Add system\"",
                "tooltip=\"Also adds its capability and the systems it runs after\"",
            ),
        ),
        (
            "@resources_title",
            "resources",
            "resource_remove",
            choose(&RESOURCE, "@resource_now"),
            RESOURCE_CREATE.button(
                "\"Create resource\"",
                "tooltip=\"With the JSON below (its default when one exists); adds its capability\"",
            ),
        ),
    ] {
        add(0, &line);
        add(0, &heading(title));
        add(0, &format!("for r in @{list} key=r.id:"));
        add(1, "Row h=22 gap=6 align=center:");
        add(2, &remove(what));
        if list == "resources" {
            add(2, &format!("Button @r.id h=20 pad=4 font=11.5 weight=400 bg=#00000000 border=#00000000 color={accent} disabled=@off tooltip=\"Open in the Inspector\" -> resource_open(@r.id)"));
            add(2, &format!("Text @r.text hit fill truncate=true tooltip=@r.text h=20 pad=0 font=11 color={muted}"));
        } else {
            add(2, &mono);
        }
        add(0, row);
        add(1, &choice);
        add(1, &button);
    }
    add(0, "TextArea #json visible=@has_json h=110 font=12 font_family=monospace disabled=@off <-> json");
    let toggles = |list: &[(Control, &str, &str, &str)]| -> Vec<String> {
        list.iter()
            .map(|(c, _, label, hint)| {
                c.toggle(
                    &format!("\"{label}\""),
                    &format!("disabled=@off tooltip=\"{hint}\""),
                )
            })
            .collect()
    };
    add(0, &line);
    add(0, &heading("\"SKY · render.environment\""));
    add(0, row);
    toggles(&SKY).iter().for_each(|toggle| add(1, toggle));
    add(
        0,
        &heading("\"Tune it in the Inspector: open render.environment above.\""),
    );
    add(0, &line);
    add(0, &heading("\"POST · render.environment\""));
    add(0, row);
    add(
        1,
        &format!("Text \"Anti-aliasing\" h=24 pad=0 font=12.5 color={text}"),
    );
    toggles(&ANTIALIASING)
        .iter()
        .for_each(|toggle| add(1, toggle));
    add(0, row);
    toggles(&EFFECTS).iter().for_each(|toggle| add(1, toggle));
    for s in &SETTINGS {
        let Setting {
            id,
            label,
            range: (min, max),
            decimals,
            with,
        } = s;
        // As it is written: 0.01 as a 32-bit number is not a hundredth.
        let step = format!("{:.decimals$}", 0.1_f32.powi(*decimals as i32));
        let speed = (max - min) / 300.0;
        add(0, &format!("Row gap=6 align=center visible=@{with}:"));
        add(
            1,
            &format!("Text \"{label}\" w=110 h=24 pad=0 font=12.5 color={text}"),
        );
        add(1, &format!("Slider #{id} fill h=24 min={min} max={max} step={step} show_value=false disabled=@off <-> {id} -> post_{id}"));
        add(1, &format!("NumberInput #{id}_n w=70 {FIELD} min={min} max={max} step={step} speed={speed} precision={decimals} disabled=@off <-> {id} -> post_{id}"));
    }
    doc += &format!(
        "    Text \"Apply or reload the Inspector draft (and stop Play) to change the world.\" visible=@off \
         pad=0 wrap=true font=11 color={}\n",
        hex(theme::WARNING)
    );
    Spec {
        document: doc,
        widgets: vec![],
    }
}

enum WorldRequest {
    SetId(String),
    SetTitle(String),
    CapabilityAdd(String),
    CapabilityRemove(String),
    SystemAdd(String),
    SystemRemove(String),
    ResourceCreate(String, String),
    ResourceRemove(String),
    ResourceOpen(String),
    Sky(String),
    /// `ops::set_setting_default` (key, value token).
    SettingDefault(String, String),
    /// `ops::set_post` (setting, value).
    Post(String, String),
}

/// Inspector tag chips: the tag being typed and the chips of the current selection.
#[derive(Default)]
pub(crate) struct TagUi {
    pub input: String,
    /// The chip editor is open under the "Tags (N)" summary row (kept across selections).
    pub expanded: bool,
    cache: Option<TagCache>,
    /// Cache rebuilds so far (tests).
    #[cfg(test)]
    pub builds: usize,
}

struct TagCache {
    key: WorldKey,
    primary: String,
    extra: Vec<String>,
    /// Union of the selection's tags (primary's first): (tag, chip text, on every object).
    chips: Vec<(String, String, bool)>,
    objects: usize,
    caption: String,
    /// Summary row: "Tags (N)" and the tags joined with ", " (cut to the row by the label).
    count: String,
    summary: String,
    /// Every tag the world uses, for suggestions.
    known: Vec<String>,
}

/// What the tag chips asked for this frame.
pub(super) struct TagRequest {
    pub add: Vec<String>,
    pub remove: Vec<String>,
}

impl Editor {
    /// Brings the tag-chip cache up to date with the revision and selection (cheap check).
    pub(super) fn refresh_tag_cache(&mut self) {
        let Some(primary) = self.selected.as_deref() else {
            self.tag_ui.cache = None;
            return;
        };
        let key: WorldKey = (self.rev, self.world_version);
        let fresh = self.tag_ui.cache.as_ref().is_some_and(|c| {
            c.key == key
                && c.primary == primary
                && c.extra.len() == self.extra.len()
                && c.extra.iter().zip(&self.extra).all(|(a, b)| a == b)
        });
        if fresh {
            return;
        }
        let ids = self.selection();
        let mut chips: Vec<(String, String, bool)> = vec![];
        let mut counts: Vec<usize> = vec![];
        for id in &ids {
            for tag in self.world.entity(id).iter().flat_map(|e| &e.tags) {
                match chips.iter().position(|(t, _, _)| t == tag) {
                    Some(i) => counts[i] += 1,
                    None => {
                        chips.push((tag.clone(), String::new(), false));
                        counts.push(1);
                    }
                }
            }
        }
        for ((tag, text, all), n) in chips.iter_mut().zip(counts) {
            *all = n == ids.len();
            *text = if *all {
                tag.clone()
            } else {
                format!("{tag} {n}/{}", ids.len())
            };
        }
        #[cfg(test)]
        {
            self.tag_ui.builds += 1;
        }
        let count = format!("Tags ({})", chips.len());
        let summary = if chips.is_empty() {
            "none".to_owned()
        } else {
            chips
                .iter()
                .map(|(_, text, _)| text.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        };
        self.tag_ui.cache = Some(TagCache {
            key,
            primary: primary.to_owned(),
            extra: self.extra.iter().cloned().collect(),
            count,
            summary,
            chips,
            objects: ids.len(),
            caption: if ids.len() > 1 {
                format!("TAGS · {} OBJECTS", ids.len())
            } else {
                "TAGS".into()
            },
            known: ops::known_tags(&self.world).into_iter().collect(),
        });
    }

    /// Inspector tag chips / `object.tag "+a -b"` (`ACL: tag SEL +a -b`) on the selection.
    pub(super) fn edit_tags(&mut self, add: &[String], remove: &[String]) -> Option<Action> {
        let result = ops::edit_tags(&self.world, &self.selection(), add, remove);
        match result {
            Ok(edits) if edits.is_empty() => {
                self.notice("Tags already as requested");
                None
            }
            result => self.op_write(result, None),
        }
    }

    /// Inspector ▸ Add component / `object.add_component` (`ACL: add SEL COMPONENT`): the
    /// component's default plus the capability and systems it needs, then opened in the
    /// Inspector. A component without a default opens as JSON to type (Stage component).
    pub(super) fn add_component(&mut self, component: &str) -> Option<Action> {
        let ids = self.selection();
        match ops::add_component(&self.world, &self.registry, &ids, component, None) {
            Ok(edits) => {
                self.open_component_after = Some(component.to_owned());
                Some(self.write(edits, None))
            }
            Err(error)
                if error
                    .downcast_ref::<axiom_core::Diagnostic>()
                    .is_some_and(|d| d.code == "no_default") =>
            {
                let world = self.world.clone();
                let entity = self.selected.as_deref().and_then(|id| world.entity(id));
                if let (Some(draft), Some(entity)) = (self.draft.as_mut(), entity) {
                    draft.open_component(&world, entity, component);
                    draft.json_mode = true;
                }
                self.notice(format!(
                    "{component} has no default: type its JSON, press Stage component, then Apply (its capability and systems are added with it)"
                ));
                None
            }
            Err(error) => {
                self.problem(&error);
                None
            }
        }
    }

    /// Problems ▸ Declare event / `event.declare` (`ACL: event declare NAME`). An Inspector
    /// draft waiting for the event (its Apply was refused) is written in the same revision,
    /// after the declaration, so it is not lost when the write is shown.
    pub(super) fn declare_event(&mut self, name: &str) -> Option<Action> {
        let mut edits = match ops::declare_event(&self.world, name, &[]) {
            Ok(edits) if edits.is_empty() => {
                self.notice(format!("Event {name} is already declared"));
                return None;
            }
            Ok(edits) => edits,
            Err(error) => {
                self.problem(&error);
                return None;
            }
        };
        let waiting = self
            .draft
            .as_ref()
            .filter(|d| d.dirty() && d.rev == self.rev);
        let applied = waiting.is_some();
        if let Some(draft) = waiting {
            let mut declared = (*self.world).clone();
            let more = edits
                .iter()
                .try_for_each(|e| e.clone().apply(&mut declared, &self.registry))
                .and_then(|_| {
                    super::inspector_edits(&declared, &self.registry, draft, &self.extra)
                });
            match more {
                Ok(more) => edits.extend(more),
                Err(error) => {
                    self.problem(&error);
                    return None;
                }
            }
        }
        self.notice(if applied {
            format!("Declared event {name} and applied the Inspector draft")
        } else {
            format!("Declared event {name}")
        });
        Some(self.write(edits, None))
    }
    fn world_write(&mut self, result: anyhow::Result<Vec<axiom_core::Edit>>) -> Option<Action> {
        match result {
            Ok(edits) if edits.is_empty() => {
                self.notice("World already as requested");
                None
            }
            result => self.op_write(result, None),
        }
    }

    fn world_request(&mut self, request: WorldRequest) -> Option<Action> {
        let registry = self.registry.clone();
        let world = self.world.clone();
        let result = match request {
            WorldRequest::SetId(id) => ops::set_world_id(&world, id.trim()),
            WorldRequest::SetTitle(title) => ops::set_world_title(&world, &title),
            WorldRequest::CapabilityAdd(id) => ops::add_capability(&world, &registry, &id),
            WorldRequest::CapabilityRemove(id) => ops::remove_capability(&world, &registry, &id),
            WorldRequest::SystemAdd(id) => ops::add_system(&world, &registry, &id),
            WorldRequest::SystemRemove(id) => ops::remove_system(&world, &registry, &id),
            WorldRequest::ResourceCreate(id, json) => {
                let value = if json.trim().is_empty() {
                    None
                } else {
                    match serde_json::from_str::<Value>(&json) {
                        Ok(v) => Some(v),
                        Err(e) => {
                            self.set_error(format!("Resource JSON is invalid: {e}"));
                            return None;
                        }
                    }
                };
                ops::create_resource(&world, &registry, &id, value)
            }
            WorldRequest::ResourceRemove(id) => ops::remove_resource(&world, &id),
            WorldRequest::Sky(mode) => ops::set_sky(&world, &registry, &mode),
            WorldRequest::SettingDefault(key, value) => ops::set_setting_default(
                &world,
                &registry,
                &key,
                axiom_core::settings::parse_token(&value),
            ),
            WorldRequest::Post(setting, value) => {
                ops::set_post(&world, &registry, &setting, &value)
            }
            WorldRequest::ResourceOpen(id) => {
                if self.dirty() {
                    self.set_error("Apply or reload the inspector draft first");
                } else {
                    self.open_resource(&id);
                }
                return None;
            }
        };
        self.world_write(result)
    }

    /// A command that takes an argument: with it, the operation; without it (menu, palette),
    /// the UI where a person picks it.
    pub(super) fn run_with_arg(&mut self, id: &str, arg: Option<&str>) -> Vec<Action> {
        let Some(arg) = arg.map(str::trim) else {
            match id {
                "object.tag" => {
                    self.tag_ui.expanded = true;
                    self.notice("Type a tag under Inspector › Tags (Enter adds it)")
                }
                "object.add_component" => {
                    self.notice("Pick it under Inspector › Components › Add component")
                }
                "object.mesh_part" => self.notice(
                    "Pass hide|show PART (a material ID or glTF mesh / material / node name; animation.inspect lists parts)",
                ),
                "object.material_slot" => self.notice(
                    "Pass name|index KEY [MATERIAL|native] (a glTF material name, or an unnamed primitive's index; omit MATERIAL to clear)",
                ),
                "object.camera_blocker" => self.notice(
                    "Use the Inspector render.mesh checkbox 'Blocks follow cameras', or on|off",
                ),
                "object.parts" => self.notice(
                    "object.parts auto RADIUS [event=E] | add ID BONE radius=R .. on the selected characters",
                ),
                "object.joint" => self.notice(
                    "object.joint fixed|revolute|prismatic|spherical [to=ENTITY|world] [anchor=x,y,z] [axis=x,y,z] [limits=MIN,MAX] .. on the selected rigid bodies",
                ),
                "event.declare" => {
                    self.show_dock(super::Dock::Problems);
                    self.notice("Undeclared events show a Declare button in Problems");
                }
                _ => {
                    self.show_dock(super::Dock::World);
                    self.notice("World settings: pick the item in the World window");
                }
            }
            return vec![];
        };
        let split = |arg: &str| -> (String, String) {
            match arg.split_once(char::is_whitespace) {
                Some((a, b)) => (a.to_owned(), b.trim().to_owned()),
                None => (arg.to_owned(), String::new()),
            }
        };
        let action = match id {
            "object.tag" => {
                let (mut add, mut remove) = (vec![], vec![]);
                for token in arg.split_whitespace() {
                    match (token.strip_prefix('+'), token.strip_prefix('-')) {
                        (Some(t), _) => add.push(t.to_owned()),
                        (_, Some(t)) => remove.push(t.to_owned()),
                        _ => add.push(token.to_owned()),
                    }
                }
                self.edit_tags(&add, &remove)
            }
            "object.add_component" => self.add_component(arg),
            "object.mesh_part" => {
                let (verb, part) = split(arg);
                match verb.as_str() {
                    "hide" | "show" if !part.is_empty() => {
                        // A quoted name (spaces) is unquoted like ACL `meshpart`.
                        let part = serde_json::from_str::<String>(&part).unwrap_or(part);
                        self.mesh_part_selection(&part, verb == "show")
                    }
                    _ => {
                        self.set_error("object.mesh_part takes hide|show PART");
                        None
                    }
                }
            }
            "object.material_slot" => match axiom_core::acl::material_slot_text(arg) {
                Ok((key, assign)) => self.material_slot_selection(&key, &assign),
                Err(e) => {
                    self.set_error(format!("{e:#}"));
                    None
                }
            },
            "object.camera_blocker" => match arg {
                "on" => self.camera_blocker_selection(true),
                "off" => self.camera_blocker_selection(false),
                other => {
                    self.set_error(format!("object.camera_blocker takes on|off, not '{other}'"));
                    None
                }
            },
            "object.parts" => self.parts_selection(arg),
            "object.joint" => self.joint_selection(arg),
            "event.declare" => self.declare_event(arg),
            "world.set_id" => self.world_request(WorldRequest::SetId(arg.into())),
            "world.set_title" => self.world_request(WorldRequest::SetTitle(arg.into())),
            "world.capability_add" => self.world_request(WorldRequest::CapabilityAdd(arg.into())),
            "world.capability_remove" => {
                self.world_request(WorldRequest::CapabilityRemove(arg.into()))
            }
            "world.system_add" => self.world_request(WorldRequest::SystemAdd(arg.into())),
            "world.system_remove" => self.world_request(WorldRequest::SystemRemove(arg.into())),
            "world.resource_create" => {
                let (id, json) = split(arg);
                self.world_request(WorldRequest::ResourceCreate(id, json))
            }
            "world.resource_remove" => self.world_request(WorldRequest::ResourceRemove(arg.into())),
            "world.sky" => self.world_request(WorldRequest::Sky(arg.into())),
            "world.setting_default" => {
                let (key, value) = split(arg);
                self.world_request(WorldRequest::SettingDefault(key, value))
            }
            "world.post" => {
                let (setting, value) = split(arg);
                self.world_request(WorldRequest::Post(setting, value))
            }
            other => {
                self.set_error(format!("{other} takes no argument"));
                None
            }
        };
        action.into_iter().collect()
    }

    /// Window ▸ World (a dock tab, floating by default). Drawn only while shown; its rows come
    /// from the per-revision cache.
    pub(super) fn world_tab(&mut self, ui: &mut Ui, actions: &mut Vec<Action>) {
        self.show_panel(ui, "world", spec, |e, ui, panel| {
            e.world_frame(ui, panel, actions)
        });
    }

    fn world_frame(
        &mut self,
        ui: &mut Ui,
        panel: &mut Panel,
        actions: &mut Vec<Action>,
    ) -> anyhow::Result<()> {
        panel.begin(ui)?;
        self.world_refresh();
        let enabled = !self.dirty() && !self.previewing;
        let picks = MENUS.map(|menu| self.take_pick(menu));
        let [capability, system, resource] = picks;
        let st = &mut self.world_panel;
        st.capability = capability.unwrap_or_else(|| std::mem::take(&mut st.capability));
        st.system = system.unwrap_or_else(|| std::mem::take(&mut st.system));
        if let Some(id) = resource {
            st.resource_json = ops::default_value(&self.world, &self.registry, &id)
                .and_then(|v| serde_json::to_string_pretty(&v).ok())
                .unwrap_or_default();
            st.resource = id;
        }
        for (names, field) in [
            (["id", "id_shown"], &mut st.id),
            (["title", "title_shown"], &mut st.title),
            (["json", "json_shown"], &mut st.resource_json),
        ] {
            if let Some(typed) = parts::typed(panel, names) {
                typed.clone_into(field);
            }
        }
        for (value, setting) in st.draft.iter_mut().zip(&SETTINGS) {
            // Also while it is dragged: the write comes with the release.
            if let Some(moved) = panel.session().state_f64(setting.id) {
                *value = moved as f32;
            }
        }
        let mut requests = vec![];
        for action in panel.take() {
            let name = action.name.as_str();
            if let Some(at) = [CAPABILITY.id, SYSTEM.id, RESOURCE.id]
                .iter()
                .position(|id| *id == name)
            {
                self.world_menu(ui, panel, at);
            } else if enabled {
                let id = action.args.into_iter().next().unwrap_or_default();
                requests.extend(self.world_panel.request(name, id, &self.world));
            }
        }
        for request in requests {
            let post = matches!(request, WorldRequest::Post(..));
            let made = self.world_request(request);
            // One that was refused leaves the world's value.
            self.world_panel.sent |= post && made.is_some();
            actions.extend(made);
        }
        let st = &mut self.world_panel;
        if let Some(rows) = st.rows.as_ref().filter(|_| !st.sent && !panel.holds()) {
            st.draft = authored(&rows.post);
        }
        let st = &self.world_panel;
        let result = panel.end(ui, Some("scroll"), |panel| {
            let width = panel.size("scroll").x;
            let v = &mut panel.values();
            // Beside the scroll bar.
            v.length("in", (width - 12.0).max(1.0));
            st.write(v, &self.world, enabled);
        });
        #[cfg(test)]
        mark(st, panel, &mut self.rects);
        result
    }

    /// Brings the rows and the fields up to the world.
    fn world_refresh(&mut self) {
        let key: WorldKey = (self.rev, self.world_version);
        let panel = &mut self.world_panel;
        if panel.rows.as_ref().is_none_or(|r| r.key != key) {
            panel.rows = Some(WorldRows::build(key, &self.world, &self.registry));
            #[cfg(test)]
            {
                panel.builds += 1;
            }
        }
        // A new world refreshes the fields, except text being typed (it differs from what
        // was loaded) which is kept until applied or reverted by hand.
        if panel.meta_key != Some(key) {
            if panel.meta_key.is_none() || panel.id == panel.loaded.0 {
                panel.id.clone_from(&self.world.id);
            }
            if panel.meta_key.is_none() || panel.title == panel.loaded.1 {
                panel.title.clone_from(&self.world.title);
            }
            panel.loaded = (self.world.id.clone(), self.world.title.clone());
            panel.meta_key = Some(key);
        }
        if panel.draft_key != Some(key) {
            (panel.draft_key, panel.sent) = (Some(key), false);
        }
    }

    /// The menu of what can be added, under its control.
    fn world_menu(&mut self, ui: &Ui, panel: &Panel, at: usize) {
        let Some(rows) = &self.world_panel.rows else {
            return;
        };
        let same = |id: &String| (id.clone(), id.clone());
        let choices = match at {
            0 => rows.missing_capabilities.iter().map(same).collect(),
            1 => (rows.missing_systems.iter())
                .map(|(id, info)| (format!("{id}  ({info})"), id.clone()))
                .collect(),
            _ => rows.missing_resources.iter().map(same).collect(),
        };
        let under = [CAPABILITY.id, SYSTEM.id, RESOURCE.id][at];
        self.drop_down(
            ui,
            panel,
            ["world", under, MENUS[at]],
            choices,
            move |e, id| {
                let st = &e.world_panel;
                [&st.capability, &st.system, &st.resource][at] == id
            },
        );
    }
}

impl WorldPanel {
    /// What a control asks for. `id`: of the row it is in.
    fn request(&self, name: &str, id: String, world: &World) -> Option<WorldRequest> {
        let rows = self.rows.as_ref()?;
        let chosen = |id: &String| (!id.is_empty()).then(|| id.clone());
        let of = |list: &[(Control, &str, &str, &str)]| {
            let hit = list.iter().find(|(control, ..)| control.id == name);
            hit.map(|(_, value, ..)| (*value).to_owned())
        };
        Some(match name {
            "apply_id" if self.id != world.id => WorldRequest::SetId(self.id.clone()),
            "apply_title" if self.title != world.title => {
                WorldRequest::SetTitle(self.title.clone())
            }
            "capability_add" => WorldRequest::CapabilityAdd(chosen(&self.capability)?),
            "system_add" => WorldRequest::SystemAdd(chosen(&self.system)?),
            "resource_create" => {
                WorldRequest::ResourceCreate(chosen(&self.resource)?, self.resource_json.clone())
            }
            "capability_remove" => WorldRequest::CapabilityRemove(id),
            "system_remove" => WorldRequest::SystemRemove(id),
            "resource_remove" => WorldRequest::ResourceRemove(id),
            "resource_open" => WorldRequest::ResourceOpen(id),
            _ => {
                if let Some(mode) = of(&SKY) {
                    return (mode != rows.sky).then_some(WorldRequest::Sky(mode));
                }
                if let Some(value) = of(&ANTIALIASING) {
                    let now = if rows.post.fxaa() { "fxaa" } else { "none" };
                    return (value != now)
                        .then(|| WorldRequest::Post("antialiasing".into(), value));
                }
                if let Some(effect) = of(&EFFECTS) {
                    let value = if rows.effect(&effect) { "off" } else { "on" };
                    return Some(WorldRequest::Post(effect, value.into()));
                }
                let id = name.strip_prefix("post_")?;
                let at = SETTINGS.iter().position(|s| s.id == id)?;
                let digits = SETTINGS[at].decimals;
                let [now, new] = [authored(&rows.post)[at], self.draft[at]]
                    .map(|value| format!("{value:.digits$}"));
                return (now != new).then(|| WorldRequest::Post(id.into(), new));
            }
        })
    }

    fn write(&self, v: &mut Values, world: &World, enabled: bool) {
        let Some(rows) = &self.rows else { return };
        let closed = (!enabled).then_some("Apply or reload the Inspector draft (and stop Play)");
        v.flag("off", !enabled);
        for (names, value) in [
            (["id", "id_shown"], &self.id),
            (["title", "title_shown"], &self.title),
            (["json", "json_shown"], &self.resource_json),
        ] {
            names.into_iter().for_each(|name| v.text(name, value));
        }
        let same = |same: bool| same.then_some("The world has this one");
        APPLY_ID.blocked(v, closed.or(same(self.id == world.id)));
        APPLY_TITLE.blocked(v, closed.or(same(self.title == world.title)));
        let titles = ["capabilities_title", "systems_title", "resources_title"];
        for (name, title) in titles.into_iter().zip(&rows.heading) {
            v.text(name, title);
        }
        for (names, list) in [
            (["capabilities", "capabilities_key"], &rows.capabilities),
            (["systems", "systems_key"], &rows.systems),
            (["resources", "resources_key"], &rows.resources),
        ] {
            let mut key = Key::default();
            key.add((rows.key, enabled));
            parts::list(v, names, key, || {
                let item = |row: &Row| {
                    let why = closed.or(row.locked.as_deref());
                    let ink = if why.is_some() { MUTED } else { theme::TEXT };
                    parts::record([
                        ("id", parts::text(&row.id)),
                        ("text", parts::text(&row.text)),
                        ("off", TypedValue::Bool(why.is_some())),
                        ("why", parts::text(why.unwrap_or_default())),
                        ("ink", parts::ink(ink)),
                    ])
                };
                list.iter().map(item).collect()
            });
        }
        for (choose, add, name, now, none) in [
            (
                CAPABILITY,
                CAPABILITY_ADD,
                "capability_now",
                &self.capability,
                "capability…",
            ),
            (SYSTEM, SYSTEM_ADD, "system_now", &self.system, "system…"),
            (
                RESOURCE,
                RESOURCE_CREATE,
                "resource_now",
                &self.resource,
                "resource…",
            ),
        ] {
            let empty = now.is_empty();
            v.text(name, if empty { none } else { now });
            choose.blocked(v, closed);
            add.blocked(v, closed.or(empty.then_some("Choose one first")));
        }
        v.flag("has_json", !self.resource.is_empty());
        for (control, mode, ..) in &SKY {
            control.on(v, *mode == rows.sky);
        }
        for (control, value, ..) in &ANTIALIASING {
            control.on(v, (*value == "fxaa") == rows.post.fxaa());
        }
        for (control, effect, ..) in &EFFECTS {
            let on = rows.effect(effect);
            control.on(v, on);
            v.flag(effect, on);
        }
        for (setting, value) in SETTINGS.iter().zip(self.draft) {
            v.number(setting.id, f64::from(value));
        }
    }
}

impl WorldRows {
    /// Whether one of [`EFFECTS`] is on.
    fn effect(&self, name: &str) -> bool {
        match name {
            "hdr" => self.post.hdr.is_some(),
            "bloom" => self.post.hdr.is_some_and(|h| h.bloom.is_some()),
            _ => self.post.ssao.is_some(),
        }
    }
}

#[cfg(test)]
fn mark(st: &WorldPanel, panel: &Panel, rects: &mut std::collections::HashMap<String, egui::Rect>) {
    rects.retain(|key, _| !key.starts_with("world:"));
    let seen = panel.rect("scroll");
    let mut mark = |key: String, id: &str| {
        // What is scrolled away cannot be clicked.
        let place = panel.rect(id).zip(seen).map(|(r, seen)| r.intersect(seen));
        rects.extend(place.filter(|r| r.is_positive()).map(|r| (key, r)));
    };
    for id in [
        "scroll",
        "id",
        "apply_id",
        "title",
        "apply_title",
        "capability",
        "capability_add",
        "system",
        "system_add",
        "resource",
        "resource_create",
    ] {
        mark(format!("world:{id}"), id);
    }
    if !st.resource.is_empty() {
        mark("world:json".into(), "json");
    }
    for (control, value, ..) in &SKY {
        mark(format!("world:sky:{value}"), control.id);
    }
    for (control, value, ..) in &ANTIALIASING {
        mark(format!("world:post:aa:{value}"), control.id);
    }
    for (control, value, ..) in &EFFECTS {
        mark(format!("world:post:{value}"), control.id);
    }
    let Some(rows) = &st.rows else { return };
    for setting in SETTINGS.iter().filter(|s| rows.effect(s.with)) {
        mark(format!("world:post:{}", setting.id), setting.id);
        mark(
            format!("world:number:{}", setting.id),
            &format!("{}_n", setting.id),
        );
    }
}

/// The Inspector's "Tags (N)  a, b, … ›" row; a click opens / closes the chip editor below
/// it. Returns whether the editor is open.
pub(super) fn tag_summary(
    ui: &mut Ui,
    tags: &mut TagUi,
    icons: super::icons::Icons,
    rects: &mut std::collections::HashMap<String, egui::Rect>,
) -> bool {
    let Some(cache) = tags.cache.as_ref() else {
        return false;
    };
    let expanded = tags.expanded;
    let row = ui
        .scope(|ui| {
            // The row takes the click, not its labels.
            ui.style_mut().interaction.selectable_labels = false;
            ui.horizontal(|ui| {
                ui.add_sized(
                    [62.0, 20.0],
                    egui::Label::new(RichText::new(&cache.count).color(MUTED)),
                );
                let chevron = if expanded {
                    super::icons::Icon::ChevronDown
                } else {
                    super::icons::Icon::ChevronRight
                };
                // Tags left-aligned and cut with "…" before the chevron at the right edge.
                let width = (ui.available_width() - 22.0).max(0.0);
                ui.allocate_ui_with_layout(
                    egui::vec2(width, 20.0),
                    egui::Layout::left_to_right(egui::Align::Center),
                    |ui| {
                        ui.set_min_width(width);
                        let color = if cache.chips.is_empty() {
                            MUTED
                        } else {
                            super::theme::TEXT
                        };
                        ui.add(
                            egui::Label::new(RichText::new(&cache.summary).color(color)).truncate(),
                        );
                    },
                );
                icons.show(ui, chevron, 14.0, MUTED);
            })
            .response
        })
        .inner
        .interact(egui::Sense::click())
        .on_hover_text(if expanded {
            "Hide the tag editor"
        } else {
            "Edit tags (add, remove, suggestions)"
        });
    rects.insert("tag:summary".into(), row.rect);
    if row.clicked() {
        tags.expanded = !expanded;
    }
    tags.expanded
}

/// Draws the tag chips of the selection (Inspector). Removing a chip or adding a typed or
/// suggested tag returns a request; it applies to every selected object.
pub(super) fn tag_chips(
    ui: &mut Ui,
    tags: &mut TagUi,
    enabled: bool,
    #[allow(unused_variables)] rects: &mut std::collections::HashMap<String, egui::Rect>,
) -> Option<TagRequest> {
    let cache = tags.cache.as_ref()?;
    let mut request = None;
    // One object: the summary row above already says "Tags".
    if cache.objects > 1 {
        ui.label(RichText::new(&cache.caption).size(11.0).color(MUTED));
    }
    ui.add_enabled_ui(enabled, |ui| {
        ui.horizontal_wrapped(|ui| {
            for (tag, text, all) in &cache.chips {
                let chip = egui::Button::new(RichText::new(text).small().color(if *all {
                    ACCENT
                } else {
                    MUTED
                }))
                .small()
                .selected(*all);
                ui.add(chip).on_hover_text(if *all {
                    "On every selected object"
                } else {
                    "On some of the selected objects; x removes it from all"
                });
                let remove = ui.small_button("x").on_hover_text("Remove this tag");
                #[cfg(test)]
                rects.insert(format!("tag:remove:{tag}"), remove.rect);
                if remove.clicked() {
                    request = Some(TagRequest {
                        add: vec![],
                        remove: vec![tag.clone()],
                    });
                }
            }
            if cache.chips.is_empty() {
                ui.label(RichText::new("no tags").small().weak());
            }
        });
        ui.horizontal(|ui| {
            let edit = ui.add(
                egui::TextEdit::singleline(&mut tags.input)
                    .hint_text("add tag…")
                    .desired_width(120.0),
            );
            #[cfg(test)]
            rects.insert("tag:input".into(), edit.rect);
            let entered = edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            let add = ui.add_enabled(
                !tags.input.trim().is_empty(),
                egui::Button::new("Add").small(),
            );
            #[cfg(test)]
            rects.insert("tag:add".into(), add.rect);
            if (entered || add.clicked()) && !tags.input.trim().is_empty() {
                request = Some(TagRequest {
                    add: vec![tags.input.trim().to_owned()],
                    remove: vec![],
                });
            }
        });
        // Suggestions: tags the world already uses (trigger/interact filters included) that
        // not every selected object has, filtered by what is typed.
        let typed = tags.input.trim();
        let mut shown = 0;
        ui.horizontal_wrapped(|ui| {
            for tag in &cache.known {
                if shown == 6 {
                    break;
                }
                let prefix = tag
                    .get(..typed.len())
                    .is_some_and(|p| p.eq_ignore_ascii_case(typed));
                let on_all = cache.chips.iter().any(|(t, _, all)| t == tag && *all);
                if !prefix || on_all {
                    continue;
                }
                shown += 1;
                let suggest = ui
                    .small_button(RichText::new(tag).small())
                    .on_hover_text("Add this tag (used elsewhere in the world)");
                #[cfg(test)]
                rects.insert(format!("tag:suggest:{tag}"), suggest.rect);
                if suggest.clicked() {
                    request = Some(TagRequest {
                        add: vec![tag.clone()],
                        remove: vec![],
                    });
                }
            }
        });
        if cache.objects > 1 {
            ui.label(
                RichText::new("Tag edits apply to every selected object")
                    .small()
                    .weak(),
            );
        }
    });
    request
}
