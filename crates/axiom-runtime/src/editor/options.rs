//! Options dialogs of the create commands (Object menu / command palette): the same options
//! the ACL verbs take, prefilled with the defaults, producing the same `axiom_core::ops`
//! call as the ACL line shown under the fields. Only fields changed from their default are
//! passed, exactly like an ACL line that names only those options. From a shortcut or the
//! bridge (`editor_view {command}`) these commands still run at once with the defaults.
use super::bars::{hex, BarRun};
use super::canvas::Key as Hash;
use super::panel::{Panel, PanelMenu, Spec};
use super::parts::{self, control, opens, Control, FIELD};
use super::window::Window;
use super::{theme, Action, Editor};
use crate::ui_shell;
use crate::ui_shell::{Key, Ui};
use axiom_core::assets::AssetKind;
use axiom_core::ops::{self, NewAsset};

#[derive(Clone, Copy, Debug, PartialEq)]
enum Input {
    Text,
    Number,
    Bool,
    Choice(&'static [&'static str]),
    /// A clip of `audio.library` (or any name for a new library).
    Clip,
    /// A `behavior.program` event name (declared ones offered).
    Event,
    /// An `fsm.machines` machine (dropdown; typed when the world has none).
    Machine,
    /// A shader for a new material (built-in and the world's custom ones offered).
    Shader,
}

#[derive(Clone, Debug)]
struct Field {
    /// ACL option name (`key=value`); `""` for the leading positional argument.
    key: &'static str,
    label: &'static str,
    input: Input,
    value: String,
    default: String,
}

impl Field {
    fn new(
        key: &'static str,
        label: &'static str,
        input: Input,
        default: impl Into<String>,
    ) -> Self {
        let default = default.into();
        Field {
            key,
            label,
            input,
            value: default.clone(),
            default,
        }
    }
    fn changed(&self) -> bool {
        self.value.trim() != self.default
    }
    fn number(&self) -> Result<f32, String> {
        self.value
            .trim()
            .parse::<f32>()
            .ok()
            .filter(|v| v.is_finite())
            .ok_or_else(|| format!("{} must be a number", self.label))
    }
    fn on(&self) -> bool {
        self.value == "on"
    }
}

/// The names of what a field of the dialog is made of. Its panel has a line for each field any
/// command has; the dialog that is open says what is in them.
struct Slot {
    row: &'static str,
    label: &'static str,
    /// The text typed into the field, and what the panel wrote there.
    text: [&'static str; 2],
    input: &'static str,
    typed: &'static str,
    ink: &'static str,
    hint: &'static str,
    /// Its choices, and the menu they are in.
    choice: Control,
    value: &'static str,
    chosen: &'static str,
    /// The names it can be filled with.
    more: Control,
    has_more: &'static str,
    menu: &'static str,
    check: &'static str,
    checked: &'static str,
    is_check: &'static str,
}

macro_rules! slots {
    ($($n:literal)*) => {
        [$(Slot {
            row: concat!("row_", $n),
            label: concat!("label_", $n),
            text: [concat!("text_", $n), concat!("shown_", $n)],
            input: concat!("input_", $n),
            typed: concat!("typed_", $n),
            ink: concat!("color_", $n),
            hint: concat!("hint_", $n),
            choice: control!(concat!("choice_", $n)),
            value: concat!("value_", $n),
            chosen: concat!("chosen_", $n),
            more: control!(concat!("more_", $n)),
            has_more: concat!("has_more_", $n),
            menu: concat!("options_", $n),
            check: concat!("check_", $n),
            checked: concat!("checked_", $n),
            is_check: concat!("is_check_", $n),
        }),*]
    };
}

static SLOTS: [Slot; 10] = slots!(0 1 2 3 4 5 6 7 8 9);

const CREATE: Control = control!("create");
const CANCEL: Control = control!("cancel");
const LABEL: f32 = 250.0;
const WIDTH: f32 = 500.0;

fn spec(scale: f32) -> Spec {
    let [text, muted] = [theme::TEXT, theme::MUTED].map(hex);
    let chevron = opens(scale);
    let mut document =
        format!("use Studio\n\nWindow #root \"\":\n  Column #bar w={WIDTH} gap=6 pad=0:\n");
    for s in &SLOTS {
        let (input, [bound, _]) = (s.input, s.text);
        let choice = (s.choice).button(
            &format!("@{}", s.value),
            &format!("{chevron} visible=@{}", s.chosen),
        );
        let more = s.more.button(
            "\"…\"",
            &format!("w=26 visible=@{} tooltip=\"Declared events\"", s.has_more),
        );
        for line in [
            format!("    Row visible=@{} gap=8 align=center:", s.row),
            format!(
                "      Text @{} pad=0 w={LABEL} h=24 font=12.5 color={text}",
                s.label
            ),
            format!(
                "      Input #{input} placeholder=@{} w=200 {FIELD} color=@{} visible=@{} <-> {bound}",
                s.hint, s.ink, s.typed
            ),
            format!("      {}", choice.trim_end()),
            format!("      {}", more.trim_end()),
            format!(
                "      Checkbox #{0} \"\" h=24 checked=@{1} visible=@{2} -> {0}",
                s.check, s.checked, s.is_check
            ),
        ] {
            document += &line;
            document.push('\n');
        }
    }
    for line in [
        format!("Text \"Play on event: the clip plays whenever the event fires (runtime.bindings)\" visible=@is_tween pad=0 wrap=true font=11 color={muted}"),
        format!("Column h=1 bg={}", hex(theme::BORDER)),
        format!("Text @acl pad=0 wrap=true font=11 color={muted}"),
        format!("Row gap=6 align=center:\n      {}      {}", CREATE.button("\"Create\"", ""), CANCEL.button("\"Cancel\"", "").trim_end()),
    ] {
        document += "    ";
        document += &line;
        document.push('\n');
    }
    Spec {
        document,
        widgets: vec![],
    }
}

/// An open create-command options dialog.
#[derive(Clone, Debug)]
pub(crate) struct OptionsDialog {
    pub command: &'static str,
    title: &'static str,
    fields: Vec<Field>,
    focused: bool,
    /// The frame it was first shown in: another one open later is not this one.
    opened: u64,
    /// The field that opened a menu.
    menu: Option<usize>,
}

fn on_off(b: bool) -> &'static str {
    if b {
        "on"
    } else {
        "off"
    }
}

/// `"text with spaces"` for an ACL token, bare otherwise.
fn token(v: &str) -> String {
    if v.is_empty() || v.chars().any(|c| c.is_whitespace() || c == '"') {
        serde_json::to_string(v).unwrap_or_default()
    } else {
        v.to_owned()
    }
}

impl OptionsDialog {
    /// The dialog for `command`, prefilled for the current selection; `None` when the
    /// command has no options.
    pub fn for_command(editor: &Editor, command: &'static str) -> Option<Self> {
        use Input::*;
        let schema_default = |component: &str, field: &str, fallback: &str| -> String {
            axiom_core::typed_schema::typed_schema(&editor.registry, &editor.world, component)
                .and_then(|s| s["properties"][field].get("default").cloned())
                .map(|d| match d {
                    serde_json::Value::String(s) => s,
                    serde_json::Value::Bool(b) => on_off(b).to_owned(),
                    other => other.to_string(),
                })
                .unwrap_or_else(|| fallback.to_owned())
        };
        let (title, fields) = match command {
            "object.interactable" => (
                "Make Interactable",
                vec![
                    Field::new("event", "Event", Event, axiom_core::interact::DEFAULT_EVENT),
                    Field::new("prompt", "Prompt", Text, ""),
                    Field::new(
                        "range",
                        "Range (m)",
                        Number,
                        schema_default("interact.target", "range", "2"),
                    ),
                    Field::new(
                        "action",
                        "Input button",
                        Text,
                        axiom_core::interact::DEFAULT_ACTION,
                    ),
                ],
            ),
            "object.tween_clip" => (
                "Add Tween Clip",
                vec![
                    Field::new(
                        "",
                        "Clip name",
                        Text,
                        ops::free_clip_name(&editor.world, &editor.selection()),
                    ),
                    Field::new(
                        "property",
                        "Property",
                        Choice(&axiom_core::tween::PROPERTIES),
                        ops::DEFAULT_TWEEN_PROPERTY,
                    ),
                    Field::new("target", "Target (child ID)", Text, ""),
                    Field::new("duration", "Duration (s)", Number, "1"),
                    Field::new(
                        "mode",
                        "Mode",
                        Choice(&["once", "loop", "ping_pong"]),
                        "once",
                    ),
                    Field::new("speed", "Speed", Number, "1"),
                    Field::new("autoplay", "Autoplay", Bool, "off"),
                    Field::new("on_finish", "On finish event", Event, ""),
                    Field::new("play_on", "Play on event", Event, ""),
                ],
            ),
            "object.audio_source" => {
                let first = editor
                    .world
                    .resources
                    .get("audio.library")
                    .and_then(|l| l.get("clips"))
                    .and_then(serde_json::Value::as_object)
                    .and_then(|c| c.keys().next().cloned())
                    .unwrap_or_else(|| "tone".into());
                (
                    "Add Audio Source",
                    vec![
                        Field::new("clip", "Clip", Clip, first),
                        Field::new(
                            "volume",
                            "Volume",
                            Number,
                            schema_default("audio.source", "volume", "1"),
                        ),
                        Field::new("loop", "Loop", Bool, "off"),
                        Field::new("autoplay", "Autoplay", Bool, "off"),
                        Field::new("spatial", "Spatial", Bool, "on"),
                        Field::new(
                            "min",
                            "Min distance (m)",
                            Number,
                            schema_default("audio.source", "min_distance", "1"),
                        ),
                        Field::new(
                            "max",
                            "Max distance (m)",
                            Number,
                            schema_default("audio.source", "max_distance", "30"),
                        ),
                        Field::new(
                            "rolloff",
                            "Rolloff",
                            Choice(&["inverse", "linear"]),
                            "inverse",
                        ),
                        Field::new("bus", "Volume bus", Choice(&["sfx", "music"]), "sfx"),
                    ],
                )
            }
            "audio.new_clip" => (
                "New Audio Clip",
                vec![
                    Field::new(
                        "",
                        "Preset",
                        Choice(&axiom_core::audio::CLIP_PRESETS),
                        "tone",
                    ),
                    Field::new(
                        "",
                        "Clip ID",
                        Text,
                        ops::free_audio_clip_id(&editor.world, "tone"),
                    ),
                    Field::new(
                        "file",
                        "File (.wav / .ogg, instead of the preset)",
                        Text,
                        "",
                    ),
                    Field::new(
                        "quality",
                        "File quality (stream = music)",
                        Choice(&axiom_core::audio::FileQuality::NAMES),
                        "compact",
                    ),
                ],
            ),
            "object.follow_path" => (
                "Follow Path",
                vec![
                    Field::new(
                        "speed",
                        "Speed (m/s)",
                        Number,
                        schema_default("path.follow", "speed", "1.5"),
                    ),
                    Field::new(
                        "end",
                        "At the end",
                        Choice(&["loop", "ping_pong", "stop"]),
                        "loop",
                    ),
                    Field::new("offset", "Side offset (m)", Number, "0"),
                ],
            ),
            "object.nav_agent" => (
                "Add Nav Agent",
                vec![
                    Field::new(
                        "speed",
                        "Speed (m/s)",
                        Number,
                        schema_default("nav.agent", "speed", "1.4"),
                    ),
                    Field::new(
                        "radius",
                        "Radius (m)",
                        Number,
                        schema_default("nav.agent", "radius", "0.3"),
                    ),
                ],
            ),
            "object.rigid_body" => (
                "Add Rigid Body",
                vec![
                    Field::new("kind", "Kind", Choice(&["dynamic", "kinematic"]), "dynamic"),
                    Field::new(
                        "mass",
                        "Mass (kg)",
                        Number,
                        schema_default(axiom_core::physics::BODY, "mass", "1"),
                    ),
                    Field::new(
                        "shape",
                        "Collider (fit to mesh when missing)",
                        Choice(&["keep", "box", "sphere", "capsule"]),
                        "keep",
                    ),
                ],
            ),
            "object.camera_follow" => (
                "Camera Follow Selected",
                vec![
                    Field::new(
                        "distance",
                        "Distance (m)",
                        Number,
                        schema_default("camera.follow", "distance", "5"),
                    ),
                    Field::new(
                        "min",
                        "Min distance (m)",
                        Number,
                        schema_default("camera.follow", "min_distance", "1"),
                    ),
                    Field::new(
                        "max",
                        "Max distance (m)",
                        Number,
                        schema_default("camera.follow", "max_distance", "12"),
                    ),
                    Field::new(
                        "yaw",
                        "Yaw (°)",
                        Number,
                        schema_default("camera.follow", "yaw", "0"),
                    ),
                    Field::new(
                        "pitch",
                        "Pitch (°)",
                        Number,
                        schema_default("camera.follow", "pitch", "20"),
                    ),
                    Field::new(
                        "height",
                        "Look height (m)",
                        Number,
                        schema_default("camera.follow", "look_height", "1.5"),
                    ),
                    Field::new("radius", "Collision radius (m)", Number, "0.2"),
                    Field::new("collide", "Stop at walls", Bool, "on"),
                    Field::new("drag", "Mouse drag orbits", Bool, "off"),
                    Field::new("bone", "Look at bone", Text, ""),
                ],
            ),
            "behavior.fsm_agent" => {
                let first = editor
                    .world
                    .resources
                    .get(ops::FSM_RESOURCE)
                    .and_then(|r| r["machines"].as_object())
                    .and_then(|m| m.keys().next().cloned())
                    .unwrap_or_else(|| "agent".into());
                (
                    "Add Behavior: FSM Agent",
                    vec![
                        Field::new("", "Machine", Machine, first),
                        Field::new("radius", "Radius (m)", Number, "0.3"),
                    ],
                )
            }
            "behavior.patrol" | "behavior.guard" | "behavior.dialogue" => {
                let template = command.strip_prefix("behavior.").unwrap_or_default();
                let machine = ops::free_machine_id(&editor.world, template);
                let mut fields = vec![Field::new("machine", "Machine ID", Text, machine.clone())];
                match template {
                    "patrol" => fields.extend([
                        Field::new("range", "Wander radius (m)", Number, "4"),
                        Field::new("speed", "Speed (m/s)", Number, "1.2"),
                    ]),
                    "guard" => fields.extend([
                        Field::new("tag", "Watch tag", Text, "player"),
                        Field::new("range", "Chase range (m)", Number, "6"),
                        Field::new("speed", "Chase speed (m/s)", Number, "2.5"),
                    ]),
                    _ => fields.extend([
                        Field::new("tag", "Talk to tag", Text, "player"),
                        Field::new("range", "Talk range (m)", Number, "2.4"),
                        Field::new("event", "Greeting event", Event, format!("near_{machine}")),
                    ]),
                }
                let title = match template {
                    "patrol" => "Add Behavior: Patrol",
                    "guard" => "Add Behavior: Guard",
                    _ => "Add Behavior: NPC Dialogue",
                };
                (title, fields)
            }
            "asset.new_material" => (
                "New Material",
                vec![
                    Field::new(
                        "",
                        "Material ID",
                        Text,
                        ops::free_asset_id(&editor.world, AssetKind::Material, "material"),
                    ),
                    Field::new("shader", "Shader", Shader, "lit"),
                    Field::new("tint", "Tint (r,g,b,a)", Text, ""),
                ],
            ),
            "asset.new_prefab" => (
                "New Prefab",
                vec![
                    Field::new(
                        "",
                        "Prefab ID",
                        Text,
                        ops::free_asset_id(&editor.world, AssetKind::Prefab, "prefab"),
                    ),
                    Field::new("from", "From object (optional)", Text, ""),
                ],
            ),
            "asset.new_machine" => (
                "New FSM Machine",
                vec![
                    Field::new(
                        "",
                        "Machine ID",
                        Text,
                        ops::free_asset_id(&editor.world, AssetKind::Machine, "machine"),
                    ),
                    Field::new("initial", "Initial state", Text, "idle"),
                ],
            ),
            "asset.new_ui_document" => (
                "New UI Document",
                vec![Field::new("locale", "Locale", Text, "en")],
            ),
            "asset.new_input_map" => ("New Input Map", vec![]),
            _ => return None,
        };
        Some(OptionsDialog {
            command,
            title,
            fields,
            focused: false,
            opened: 0,
            menu: None,
        })
    }

    fn field(&self, label: &str) -> &Field {
        self.fields
            .iter()
            .find(|f| f.label == label)
            .expect("dialog field")
    }

    /// The value of the option named `key` when it differs from its default.
    fn get(&self, key: &str) -> Option<&Field> {
        self.fields.iter().find(|f| f.key == key && f.changed())
    }

    fn text(&self, key: &str) -> Option<String> {
        self.get(key).map(|f| f.value.trim().to_owned())
    }

    fn number(&self, key: &str) -> Result<Option<f32>, String> {
        self.get(key).map(Field::number).transpose()
    }

    fn bool(&self, key: &str) -> Option<bool> {
        self.get(key).map(Field::on)
    }

    /// Assets ▸ New: the asset the fields describe (only changed options are passed).
    fn new_asset(&self) -> Result<Option<NewAsset>, String> {
        let id = |label: &str| self.field(label).value.trim().to_owned();
        Ok(Some(match self.command {
            "asset.new_material" => NewAsset::Material {
                id: id("Material ID"),
                shader: self.text("shader"),
                tint: self
                    .text("tint")
                    .map(|t| {
                        let v: Vec<f32> = t
                            .split(',')
                            .map(|p| p.trim().parse::<f32>())
                            .collect::<Result<_, _>>()
                            .map_err(|_| "tint is r,g,b or r,g,b,a numbers".to_owned())?;
                        match v.as_slice() {
                            [r, g, b] => Ok([*r, *g, *b, 1.0]),
                            [r, g, b, a] => Ok([*r, *g, *b, *a]),
                            _ => Err("tint is r,g,b or r,g,b,a numbers".to_owned()),
                        }
                    })
                    .transpose()?,
            },
            "asset.new_prefab" => NewAsset::Prefab {
                id: id("Prefab ID"),
                from: self.text("from"),
            },
            "asset.new_machine" => NewAsset::Machine {
                id: id("Machine ID"),
                initial: self.text("initial"),
            },
            "asset.new_ui_document" => NewAsset::Ui {
                locale: self.text("locale"),
            },
            "asset.new_input_map" => NewAsset::Input,
            _ => return Ok(None),
        }))
    }

    /// The equivalent ACL statement on the editor's selection (shown under the fields; the
    /// parity tests run it).
    pub fn acl(&self, editor: &Editor) -> String {
        match self.new_asset() {
            Ok(Some(new)) => return new.acl(),
            Err(e) => return e,
            Ok(None) => {}
        }
        let list = |ids: &[String]| match ids {
            [] => "SEL".to_owned(),
            [one] => one.clone(),
            many => format!(
                "entities[{}]",
                many.iter()
                    .map(|id| format!("id={id}"))
                    .collect::<Vec<_>>()
                    .join(",")
            ),
        };
        let sel = list(&editor.selection());
        let options: Vec<String> = self
            .fields
            .iter()
            .filter(|f| !f.key.is_empty() && f.changed())
            .map(|f| format!("{}={}", f.key, token(f.value.trim())))
            .collect();
        let options = options.join(" ");
        let line = match self.command {
            "object.interactable" => format!("interact {sel} {options}"),
            "object.tween_clip" => format!(
                "tween {sel} clip {} {options}",
                token(self.field("Clip name").value.trim())
            ),
            "object.audio_source" => format!("audio {sel} source {options}"),
            "audio.new_clip" if self.text("file").is_some_and(|f| !f.is_empty()) => format!(
                "audio clip {} {options}",
                token(self.field("Clip ID").value.trim())
            ),
            "audio.new_clip" => format!(
                "audio clip {} {}",
                token(self.field("Clip ID").value.trim()),
                self.field("Preset").value
            ),
            "object.follow_path" => match editor.follow_targets() {
                Some((followers, path)) => format!("follow {} {path} {options}", list(&followers)),
                None => format!("follow {sel} PATH {options}"),
            },
            "object.nav_agent" => format!("nav {sel} agent {options}"),
            "object.rigid_body" => format!("physics {sel} body {options}"),
            "object.camera_follow" => match editor.camera_targets() {
                Some((cameras, target)) => {
                    format!("camera {} follow {target} {options}", list(&cameras))
                }
                None => format!("camera {sel} follow TARGET {options}"),
            },
            "behavior.fsm_agent" => format!(
                "fsm {sel} agent {} {options}",
                token(self.field("Machine").value.trim())
            ),
            "behavior.patrol" | "behavior.guard" | "behavior.dialogue" => format!(
                "behavior {sel} {} {options}",
                self.command.strip_prefix("behavior.").unwrap_or_default()
            ),
            _ => String::new(),
        };
        line.trim_end().to_owned()
    }

    /// New audio clip: an untouched Clip ID follows the preset (`engine`, `engine2`, ...).
    /// NPC dialogue: an untouched greeting event follows the machine ID (`near_MACHINE`).
    fn sync(&mut self, world: &axiom_core::World) {
        if self.command == "behavior.dialogue" {
            let proposed = format!("near_{}", self.field("Machine ID").value.trim());
            let event = self
                .fields
                .iter_mut()
                .find(|f| f.key == "event")
                .expect("dialog field");
            if !event.changed() && event.default != proposed {
                event.default = proposed.clone();
                event.value = proposed;
            }
            return;
        }
        if self.command != "audio.new_clip" {
            return;
        }
        let preset = self.field("Preset").value.clone();
        let proposed = ops::free_audio_clip_id(world, &preset);
        let id = self
            .fields
            .iter_mut()
            .find(|f| f.label == "Clip ID")
            .expect("dialog field");
        if !id.changed() && id.default != proposed {
            id.default = proposed.clone();
            id.value = proposed;
        }
    }

    /// Runs the command with the dialog's options (same ops call as the ACL line).
    pub fn run(&mut self, editor: &mut Editor) -> Result<Option<Action>, String> {
        self.sync(&editor.world);
        if let Some(new) = self.new_asset()? {
            return Ok(editor.create_asset(&new));
        }
        Ok(match self.command {
            "object.interactable" => {
                let options = ops::InteractOptions {
                    event: self.text("event"),
                    prompt: self.text("prompt"),
                    range: self.number("range")?,
                    action: self.text("action"),
                };
                editor.make_interactable(&options)
            }
            "object.tween_clip" => {
                let mode = self
                    .text("mode")
                    .map(|m| axiom_core::tween::TweenMode::parse(&m).map_err(|e| e.to_string()))
                    .transpose()?;
                let options = ops::TweenClipOptions {
                    property: self.text("property"),
                    target: self.text("target"),
                    duration: self.number("duration")?.map(Some),
                    mode,
                    speed: self.number("speed")?,
                    autoplay: self.bool("autoplay"),
                    on_finish: self.text("on_finish"),
                    play_on: self.text("play_on"),
                };
                let name = token(self.field("Clip name").value.trim()).to_owned();
                editor.add_tween_clip(&name, &options)
            }
            "object.audio_source" => {
                let rolloff = self.text("rolloff").map(|r| match r.as_str() {
                    "linear" => axiom_core::audio::Rolloff::Linear,
                    _ => axiom_core::audio::Rolloff::Inverse,
                });
                let options = ops::AudioSourceOptions {
                    clip: self.text("clip"),
                    volume: self.number("volume")?,
                    looping: self.bool("loop"),
                    autoplay: self.bool("autoplay"),
                    spatial: self.bool("spatial"),
                    min_distance: self.number("min")?,
                    max_distance: self.number("max")?,
                    rolloff,
                    bus: self.text("bus").map(|b| match b.as_str() {
                        "music" => axiom_core::audio::AudioBus::Music,
                        _ => axiom_core::audio::AudioBus::Sfx,
                    }),
                };
                editor.add_audio_source(&options)
            }
            "audio.new_clip" => {
                let id = self.field("Clip ID").value.trim().to_owned();
                match self.text("file").filter(|f| !f.is_empty()) {
                    Some(file) => {
                        let quality = self
                            .text("quality")
                            .map(|q| axiom_core::audio::FileQuality::parse(&q))
                            .transpose()
                            .map_err(|e| e.to_string())?;
                        editor.add_audio_file_clip(&id, &file, quality)
                    }
                    None => {
                        let preset = self.field("Preset").value.clone();
                        editor.add_audio_clip(&id, &preset)
                    }
                }
            }
            "object.follow_path" => {
                let end = self.text("end").map(|e| match e.as_str() {
                    "ping_pong" => axiom_core::path::PathEnd::PingPong,
                    "stop" => axiom_core::path::PathEnd::Stop,
                    _ => axiom_core::path::PathEnd::Loop,
                });
                let options = ops::FollowOptions {
                    speed: self.number("speed")?,
                    end,
                    offset: self.number("offset")?,
                };
                editor.follow_selection(&options)
            }
            "object.nav_agent" => {
                let options = ops::NavOptions {
                    speed: self.number("speed")?,
                    radius: self.number("radius")?,
                };
                editor.add_nav_agents(&options)
            }
            "object.rigid_body" => {
                let kind = self.text("kind").map(|k| match k.as_str() {
                    "kinematic" => axiom_core::physics::BodyKind::Kinematic,
                    _ => axiom_core::physics::BodyKind::Dynamic,
                });
                let options = ops::BodyOptions {
                    kind,
                    mass: self.number("mass")?,
                    shape: self.text("shape"),
                };
                editor.add_rigid_bodies(&options)
            }
            "object.camera_follow" => {
                let options = ops::CameraFollowOptions {
                    distance: self.number("distance")?,
                    min_distance: self.number("min")?,
                    max_distance: self.number("max")?,
                    yaw: self.number("yaw")?,
                    pitch: self.number("pitch")?,
                    look_height: self.number("height")?,
                    radius: self.number("radius")?,
                    collision: self.bool("collide"),
                    drag: self.bool("drag"),
                    bone: self.text("bone").filter(|b| !b.is_empty()),
                    ..Default::default()
                };
                editor.camera_follow_selection(&options)
            }
            "behavior.fsm_agent" => {
                let machine = self.field("Machine").value.trim().to_owned();
                let radius = self.number("radius")?;
                editor.add_fsm_agent(&machine, radius)
            }
            "behavior.patrol" | "behavior.guard" | "behavior.dialogue" => {
                let template = self
                    .command
                    .strip_prefix("behavior.")
                    .and_then(ops::BehaviorTemplate::parse)
                    .expect("registered template");
                let options = ops::BehaviorOptions {
                    machine: self.text("machine"),
                    tag: self.text("tag"),
                    range: self.number("range")?,
                    speed: self.number("speed")?,
                    event: self.text("event"),
                };
                editor.add_behavior(template, &options)
            }
            _ => None,
        })
    }

    /// Sets the field labelled `label` (tests drive the dialog through its fields).
    #[cfg(test)]
    pub fn set(&mut self, label: &str, value: &str) {
        self.fields
            .iter_mut()
            .find(|f| f.label == label)
            .unwrap_or_else(|| panic!("no field {label}"))
            .value = value.to_owned();
    }
}

impl Editor {
    /// Menu / palette entry point: commands with options open their dialog; every other
    /// command runs at once.
    pub(crate) fn invoke(&mut self, id: &'static str, actions: &mut Vec<Action>) {
        if self.command_blocked(id).is_none() {
            if let Some(dialog) = OptionsDialog::for_command(self, id) {
                self.options = Some(dialog);
                return;
            }
        }
        self.run_into(id, actions);
    }

    /// Draws the open options dialog; Create runs it, Esc / Cancel closes it.
    pub(crate) fn options_window(&mut self, ctx: &ui_shell::Context, actions: &mut Vec<Action>) {
        let Some(mut dialog) = self.options.take() else {
            return;
        };
        let (mut create, mut cancel) = (false, false);
        let window = Window {
            name: "options.window",
            title: dialog.title,
            size: ui_shell::vec2(WIDTH, self.panels.bar_height("options")),
            ..Default::default()
        };
        self.show_window(ctx, window, |e, ui| {
            e.show_bar(ui, "options", spec, |e, ui, panel| {
                (create, cancel) = e.options_frame(ui, panel, &mut dialog)?;
                Ok(())
            });
        });
        cancel |= ctx.input(|i| i.key_pressed(Key::Escape));
        let mut problem = None;
        if create && !cancel {
            match dialog.run(self) {
                Ok(Some(action)) => {
                    actions.push(action);
                    return;
                }
                Ok(None) => return,
                Err(e) => problem = Some(e),
            }
        }
        if let Some(problem) = problem {
            self.set_error(problem);
        }
        if !cancel {
            self.options = Some(dialog);
        }
    }

    /// The names a field can be filled with (what the entry says and is).
    fn option_names(&self, input: Input) -> Vec<(String, String)> {
        let resource = |name: &str, part: &str| -> Vec<String> {
            let of = self.world.resources.get(name).and_then(|r| r.get(part));
            let of = of.and_then(serde_json::Value::as_object);
            of.map(|of| of.keys().cloned().collect())
                .unwrap_or_default()
        };
        let names = match input {
            Input::Choice(options) => options.iter().map(|o| (*o).to_owned()).collect(),
            Input::Clip => resource("audio.library", "clips"),
            Input::Event => resource("behavior.program", "events"),
            Input::Machine => resource(ops::FSM_RESOURCE, "machines"),
            Input::Shader => {
                let ours = axiom_core::assets::map(&self.world, AssetKind::Shader);
                let ours = ours.into_iter().flat_map(|s| s.keys().cloned());
                let builtin = axiom_core::assets::BUILTIN_SHADERS.into_iter();
                builtin.map(str::to_owned).chain(ours).collect()
            }
            Input::Text | Input::Number | Input::Bool => vec![],
        };
        names.into_iter().map(|n| (n.clone(), n)).collect()
    }

    /// Whether to create it, and whether to close the dialog.
    fn options_frame(
        &mut self,
        ui: &mut Ui,
        panel: &mut Panel,
        dialog: &mut OptionsDialog,
    ) -> anyhow::Result<(bool, bool)> {
        if dialog.opened == 0 {
            dialog.opened = ui.ctx().cumulative_pass_nr().max(1);
        }
        // A button is for the dialog it was pressed in.
        let subject = Hash::default().add(dialog.opened).finish();
        panel.begin(ui)?;
        // Until it was drawn, the panel holds what another dialog had.
        let ours = dialog.focused;
        let (mut create, mut cancel) = (false, false);
        for (n, (slot, f)) in SLOTS.iter().zip(&mut dialog.fields).enumerate() {
            let typed = parts::typed(panel, slot.text).filter(|_| ours);
            if let Some(typed) = typed {
                typed.clone_into(&mut f.value);
            }
            // Also one picked since the last frame: Create can be clicked in this one.
            let given = self.bar_runs.iter().rev().find_map(|run| match run {
                BarRun::Pick(menu, value) if *menu == slot.menu => Some(value.clone()),
                _ => None,
            });
            let pick = self.take_pick(slot.menu);
            let pick = given.or(pick).filter(|_| dialog.menu == Some(n));
            // What it names can be gone from the world by now.
            let known = |pick: &String| self.option_names(f.input).iter().any(|(_, v)| v == pick);
            if let Some(pick) = pick.filter(known) {
                f.value = pick;
                dialog.menu = None;
            }
        }
        // Enter on a control in focus is that control's.
        let mut used = false;
        for action in panel.take() {
            used |= ours;
            let name = &*action.name;
            match name {
                _ if !ours => {}
                "create" => create = true,
                "cancel" => cancel = true,
                _ => {
                    let at = SLOTS
                        .iter()
                        .position(|s| [s.choice.id, s.more.id, s.check].contains(&name));
                    let Some((n, slot)) = at.map(|n| (n, &SLOTS[n])) else {
                        continue;
                    };
                    let Some(f) = dialog.fields.get_mut(n) else {
                        continue;
                    };
                    if name == slot.check {
                        f.value = on_off(!f.on()).into();
                        continue;
                    }
                    let more = name == slot.more.id;
                    let under = [slot.choice.id, slot.more.id][usize::from(more)];
                    let (input, value) = (f.input, f.value.clone());
                    dialog.menu = Some(n);
                    let Some(place) = panel.rect(under) else {
                        continue;
                    };
                    // It is gone with the dialog, also when another one is open by then, and
                    // offers what the world has now.
                    let of = (dialog.opened, dialog.menu);
                    let items = move |editor: &Editor| {
                        let open = editor.options.as_ref().map(|d| (d.opened, d.menu));
                        if open != Some(of) {
                            return vec![];
                        }
                        parts::choices(slot.menu, &editor.option_names(input), |v| v == value)
                    };
                    self.panel_menu = Some(PanelMenu {
                        panel: "options",
                        id: slot.menu,
                        at: place.left_bottom() + ui_shell::vec2(0.0, 2.0),
                        items: Box::new(items),
                    });
                    ui.ctx().request_repaint();
                }
            }
        }
        // A menu that is open has Enter for itself.
        create |= ours && !used && !self.menu_open && ui.input(|i| i.key_pressed(Key::Enter));
        dialog.sync(&self.world);
        let machines = self.world.resources.get(ops::FSM_RESOURCE);
        let machines = machines.and_then(|r| r["machines"].as_object());
        let no_machines = machines.is_none_or(|m| m.is_empty());
        let acl = dialog.acl(self);
        panel.end(ui, None, |panel| {
            let v = &mut panel.values();
            for (n, slot) in SLOTS.iter().enumerate() {
                let field = dialog.fields.get(n);
                v.flag(slot.row, field.is_some());
                let Some(f) = field else { continue };
                let check = f.input == Input::Bool;
                let typed = match f.input {
                    Input::Text | Input::Number | Input::Event => true,
                    Input::Machine => no_machines,
                    _ => false,
                };
                v.text(slot.label, f.label);
                let hint = match f.input {
                    Input::Event => "(none)",
                    Input::Machine => "new machine id",
                    _ => "",
                };
                v.text(slot.hint, hint);
                v.flag(slot.typed, typed);
                v.flag(slot.is_check, check);
                v.flag(slot.checked, check && f.on());
                v.flag(slot.chosen, !typed && !check);
                v.flag(slot.has_more, f.input == Input::Event);
                for name in slot.text {
                    v.text(name, &f.value);
                }
                v.text(slot.value, &f.value);
                let wrong = f.input == Input::Number && f.number().is_err();
                v.ink(slot.ink, if wrong { theme::ERROR } else { theme::TEXT });
                slot.choice.blocked(v, None);
                slot.more.blocked(v, None);
            }
            v.flag("is_tween", dialog.command == "object.tween_clip");
            v.text("acl", format_args!("ACL: {acl}"));
            CREATE.blocked(v, None);
            CANCEL.blocked(v, None);
        })?;
        panel.drew(subject);
        if !ours && panel.rect("create").is_some() {
            for slot in &SLOTS {
                panel.start_anew(slot.input);
            }
            // Keys are for the dialog from now on: its first field, if it is one to type in.
            if panel.rect(SLOTS[0].input).is_some() {
                panel.focus(ui.ctx(), SLOTS[0].input);
            } else {
                ui.memory_mut(|m| m.focused().into_iter().for_each(|id| m.surrender_focus(id)));
            }
            dialog.focused = true;
            ui.ctx().request_repaint();
        }
        #[cfg(test)]
        {
            self.rects.retain(|key, _| !key.starts_with("options:"));
            for (slot, f) in SLOTS.iter().zip(&dialog.fields) {
                let parts = [slot.input, slot.choice.id, slot.check];
                let rect = parts.into_iter().find_map(|id| panel.rect(id));
                (self.rects).extend(rect.map(|r| (format!("options:{}", f.label), r)));
                let more = panel.rect(slot.more.id);
                (self.rects).extend(more.map(|r| (format!("options:{}:more", f.label), r)));
            }
            for id in ["create", "cancel"] {
                let rect = panel.rect(id).map(|r| (format!("options:{id}"), r));
                self.rects.extend(rect);
            }
        }
        Ok((create, cancel))
    }
}
