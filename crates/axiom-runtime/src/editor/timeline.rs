//! Inspector ▸ Tween timeline: one strip per clip with a row of key markers per track.
//! Scrubbing moves the playhead and previews the clip in the scene view for the current frame
//! only (edit mode, nothing is written); key edits and options go through `axiom_core::ops`
//! like their ACL verbs (`tween ID key ...`, `tween ID clip NAME set ...`).
use crate::ui_shell::Color32;
use axiom_core::ops::TweenClipOptions;

#[path = "tween_panel.rs"]
mod panel;

const ROW: f32 = 18.0;
const RULER: f32 = 16.0;
const LABELS: f32 = 74.0;
const KEY: Color32 = Color32::from_rgb(105, 222, 195);
const SELECTED: Color32 = Color32::from_rgb(255, 178, 111);
const PLAYHEAD: Color32 = Color32::from_rgb(240, 72, 72);
const GRID: Color32 = Color32::from_rgb(52, 62, 78);
const TEXT: Color32 = Color32::from_rgb(155, 174, 194);

/// Editor-only timeline state (never in revisions).
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct TweenUi {
    /// Clip shown on the timeline (default: the first).
    pub clip: Option<String>,
    /// Playhead (seconds).
    pub time: f32,
    /// Track that Record key writes to.
    pub track: usize,
    /// Selected key of `track`.
    pub key: Option<usize>,
    /// The scene view shows the clip at the playhead (edit mode).
    pub preview: bool,
    /// Key being dragged: (track, index, time).
    pub drag: Option<(usize, usize, f32)>,
    /// Runtime playback (clip, time) of the selected object during Play preview.
    pub live: Option<(String, f32)>,
    /// Event typed into "Play on" (not yet bound).
    pub play_on: String,
    /// The clip a menu of the timeline was opened for.
    pub(super) menu: Option<String>,
    /// The clip whose tab was clicked after a command for the one shown.
    pub(super) next: Option<String>,
    /// The world version and a hash of what the timeline shows of it.
    pub(super) content: Option<(u64, u64)>,
}

/// A `runtime.bindings` call that plays the timeline clip when `event` fires: binding
/// `binding` of `/events`, call `call` of its `calls` (`calls` long).
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct PlayOn {
    pub event: String,
    pub binding: usize,
    pub call: usize,
    pub calls: usize,
    /// The call plays the clip backwards (`"reverse": true`).
    pub reverse: bool,
}

/// What the Play on row shows: the events that play the timeline clip and the declared
/// events offered for a new one.
#[derive(Clone, Debug, Default)]
pub(crate) struct Bindings {
    pub plays: Vec<PlayOn>,
    pub events: Vec<String>,
}

impl Bindings {
    pub fn of(world: &axiom_core::World, id: &str, clip: &str) -> Self {
        Bindings {
            plays: play_ons(world, id, clip),
            events: world
                .resources
                .get("behavior.program")
                .and_then(|p| p.get("events"))
                .and_then(serde_json::Value::as_object)
                .map(|e| e.keys().cloned().collect())
                .unwrap_or_default(),
        }
    }
}

/// The bindings that play `clip` on `id` (`tween.play {id, clip}` calls).
pub(crate) fn play_ons(world: &axiom_core::World, id: &str, clip: &str) -> Vec<PlayOn> {
    let mut out = vec![];
    let Some(events) = world
        .resources
        .get("runtime.bindings")
        .and_then(|b| b.get("events"))
        .and_then(serde_json::Value::as_array)
    else {
        return out;
    };
    for (binding, b) in events.iter().enumerate() {
        let calls = b["calls"].as_array().map_or(&[][..], Vec::as_slice);
        for (call, c) in calls.iter().enumerate() {
            if c["capability"] == "tween"
                && c["action"] == "play"
                && c["args"]["id"] == id
                && c["args"]["clip"] == clip
            {
                out.push(PlayOn {
                    event: b["event"].as_str().unwrap_or_default().to_owned(),
                    binding,
                    call,
                    calls: calls.len(),
                    reverse: c["args"]["reverse"] == true,
                });
            }
        }
    }
    out
}

/// What the timeline asks the editor to do after drawing.
pub(super) enum TweenRequest {
    Command(&'static str),
    MoveKey {
        clip: String,
        track: usize,
        index: usize,
        time: f32,
    },
    Options {
        clip: String,
        options: TweenClipOptions,
    },
    AddTrack {
        clip: String,
        property: String,
    },
    RemoveClip(String),
    /// Stop playing the clip on an event: remove that `runtime.bindings` call (or the whole
    /// binding when it is its only call).
    Unbind(PlayOn),
}

fn track_label(target: &str, property: &str) -> String {
    let short = property.rsplit('/').next().unwrap_or(property);
    let short = if property.starts_with("render.light/") {
        format!("light {short}")
    } else if property.starts_with("render.mesh/") {
        format!("mesh {short}")
    } else if property.starts_with("behavior.program/") {
        format!("var {short}")
    } else {
        short.to_owned()
    };
    match target.rsplit('/').next() {
        Some(t) if !target.is_empty() => format!("{t}·{short}"),
        _ => short,
    }
}

/// Ruler step (seconds) that keeps at most about 8 labels.
fn ruler_step(length: f32) -> f32 {
    [
        0.1, 0.25, 0.5, 1.0, 2.0, 5.0, 10.0, 30.0, 60.0, 300.0, 600.0,
    ]
    .into_iter()
    .find(|s| length / s <= 8.0)
    .unwrap_or(1200.0)
}
