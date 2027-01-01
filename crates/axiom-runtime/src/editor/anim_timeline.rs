//! Animation tab: a skeletal clip on a timeline with the ability events that play over it.
//! Scrubbing (ruler or clip row) poses the model at the playhead in the scene view for that
//! frame only (edit mode; nothing is written and the simulation's controller is restored after
//! extraction). Event markers are the clip-synchronised events the engine has: an
//! `action.abilities` ability plays its clip stretched over `duration` ticks and fires
//! `events [{tick, sound}]`; add at the playhead / drag (one revision on release) / delete =
//! `ACL: ability ID event add|move|sound|remove`. Ability windows are drawn read-only.
use super::canvas::CanvasCell;
use super::{Action, Dock, Editor};
use crate::ui_shell::Ui;
use crate::world::WorldRuntime;
use axiom_core::ops::{self, AbilityEventEdit};
use serde_json::{json, Value};

#[path = "anim_panel.rs"]
mod panel;

const RULER: f32 = 18.0;
const ROW: f32 = 26.0;
const LABELS: f32 = 112.0;
const MARKER: f32 = 6.0;

#[derive(Default)]
pub(crate) struct AnimUi {
    /// Model (entity with an `animation.player`) and clip on the timeline.
    pub entity: Option<String>,
    pub clip: Option<String>,
    /// Playhead in clip seconds.
    pub time: f32,
    /// The scene shows the model at the playhead while the tab is drawn.
    pub preview: bool,
    /// The tab was drawn this frame (`Tuning::begin_frame` clears it).
    pub visible: bool,
    /// Selected event: (ability, index).
    pub selected: Option<(String, usize)>,
    /// The (tick, sound) the selection should still find at its index after the next
    /// revision; another value there (an external edit shifted the events) clears it.
    selected_value: Option<(u32, String)>,
    /// The event the sound menu was opened for, as [`Self::selected`], and its tick and sound.
    menu_for: Option<((String, usize), (u32, String))>,
    /// Marker being dragged: (ability, index, tick).
    pub drag: Option<(String, usize, u32)>,
    /// Ability that "+ Event" adds to, and the cue it uses.
    pub ability: Option<String>,
    pub sound: String,
    /// The selection the model last followed (a new selection with a player switches to it).
    followed: Option<String>,
    cache: Option<Model>,
    strip: CanvasCell,
    /// Times the ability model was rebuilt (tests: not per frame).
    pub builds: usize,
}

#[derive(Clone)]
struct Ability {
    id: String,
    clip: String,
    duration: u32,
    events: Vec<(u32, String)>,
    /// (name, start, end) ticks, half-open.
    windows: Vec<(&'static str, u32, u32)>,
}

struct Model {
    key: (i64, u64),
    abilities: Vec<Ability>,
    cues: Vec<String>,
}

impl Model {
    fn build(key: (i64, u64), world: &axiom_core::World) -> Self {
        let mut abilities = vec![];
        if let Some(map) = world
            .resources
            .get(ops::ABILITIES)
            .and_then(|r| r.get("abilities"))
            .and_then(Value::as_object)
        {
            for (id, a) in map {
                let events = a["events"]
                    .as_array()
                    .map(|e| {
                        e.iter()
                            .map(|e| {
                                (
                                    e["tick"].as_u64().unwrap_or(0) as u32,
                                    e["sound"].as_str().unwrap_or_default().to_owned(),
                                )
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                let windows = ["active", "invulnerable", "chain_window", "dodge_window"]
                    .into_iter()
                    .filter_map(|w| {
                        let v = a.get(w)?;
                        Some((w, v["start"].as_u64()? as u32, v["end"].as_u64()? as u32))
                    })
                    .collect();
                abilities.push(Ability {
                    id: id.clone(),
                    clip: a["clip"].as_str().unwrap_or_default().to_owned(),
                    duration: a["duration"].as_u64().unwrap_or(0) as u32,
                    events,
                    windows,
                });
            }
        }
        let cues = world
            .resources
            .get("audio.library")
            .and_then(|l| l.get("cues"))
            .and_then(Value::as_object)
            .map(|c| c.keys().cloned().collect())
            .unwrap_or_default();
        Self {
            key,
            abilities,
            cues,
        }
    }
    /// The abilities that play `clip`.
    fn rows<'a>(&'a self, clip: &'a str) -> impl Iterator<Item = &'a Ability> + Clone {
        self.abilities.iter().filter(move |a| a.clip == clip)
    }
}

impl AnimUi {
    pub fn observation(&self) -> Value {
        json!({
            "entity":self.entity,
            "clip":self.clip,
            "time":self.time,
            "preview":self.preview && self.visible,
            "selected":self.selected.as_ref().map(|(a, i)| format!("{a}#{i}")),
        })
    }
}

/// Tick of an ability at clip fraction `f` (the clip is stretched over the ability).
fn tick_at(f: f32, duration: u32) -> u32 {
    ((f.clamp(0.0, 1.0) * duration as f32).round() as u32).min(duration.saturating_sub(1))
}

enum Intent {
    Edit(String, AbilityEventEdit),
    Select(Option<(String, usize)>),
}

impl Editor {
    /// One ability timeline edit (`ACL: ability ID event ..`).
    pub(super) fn ability_event_edit(
        &mut self,
        ability: &str,
        edit: &AbilityEventEdit,
    ) -> Option<Action> {
        let result = ops::edit_ability_event(&self.world, ability, edit);
        self.tuning_write(result)
    }

    /// `anim.target ENTITY [CLIP]` (view only).
    pub(super) fn anim_target_command(&mut self, arg: Option<&str>) -> anyhow::Result<()> {
        self.show_dock(Dock::Animation);
        let Some(arg) = arg else {
            return Ok(());
        };
        let mut words = arg.split_whitespace();
        let entity = words.next().unwrap_or_default();
        anyhow::ensure!(
            self.world
                .entity(entity)
                .is_some_and(
                    |e| super::ui::component_value(&self.world, e, "animation.player").is_some()
                ),
            "anim.target: {entity} has no animation.player"
        );
        self.tuning.anim.entity = Some(entity.to_owned());
        self.tuning.anim.clip = words.next().map(str::to_owned);
        self.tuning.anim.time = 0.0;
        self.tuning.anim.selected = None;
        Ok(())
    }

    /// `anim.marker add [SECONDS] [event=E] [cue=C] | remove I | move I SECONDS` on the
    /// timeline's clip (`add` without a time uses the playhead) = ACL `marker CLIP ..`.
    pub(super) fn anim_marker_command(&mut self, arg: Option<&str>) -> anyhow::Result<Vec<Action>> {
        self.show_dock(Dock::Animation);
        let Some(arg) = arg else {
            return Ok(vec![]);
        };
        let clip = self
            .tuning
            .anim
            .clip
            .clone()
            .ok_or_else(|| anyhow::anyhow!("pick a model and clip in the Animation tab"))?;
        let mut words: Vec<String> = arg.split_whitespace().map(str::to_owned).collect();
        if words.first().map(String::as_str) == Some("add")
            && words.get(1).is_none_or(|w| w.parse::<f32>().is_err())
        {
            // Rounded to the millisecond so the ACL text and the written value agree.
            let at = (self.tuning.anim.time * 1000.0).round() / 1000.0;
            words.insert(1, format!("{at}"));
        }
        let statement = format!("marker {clip} {}", words.join(" "));
        let result = axiom_core::acl::tuning_command_edits(&self.world, &statement);
        Ok(self.tuning_write(result).into_iter().collect())
    }

    /// `anim.scrub SECONDS` (view only): moves the playhead and previews the pose.
    pub(super) fn anim_scrub_command(&mut self, arg: Option<&str>) -> anyhow::Result<()> {
        self.show_dock(Dock::Animation);
        let Some(arg) = arg else {
            return Ok(());
        };
        let t: f32 = arg
            .parse()
            .map_err(|_| anyhow::anyhow!("anim.scrub takes seconds, e.g. 0.5"))?;
        anyhow::ensure!(t.is_finite() && t >= 0.0, "anim.scrub takes seconds >= 0");
        self.tuning.anim.time = t;
        self.tuning.anim.preview = true;
        Ok(())
    }

    /// The model, clip and playhead the scene view poses this frame (edit mode only).
    pub(super) fn anim_scrub_target(&self) -> Option<(&str, &str, f32)> {
        let a = &self.tuning.anim;
        if !a.preview || !a.visible || self.previewing {
            return None;
        }
        Some((a.entity.as_deref()?, a.clip.as_deref()?, a.time))
    }

    /// The Animation tab body.
    pub(super) fn animation_tab(
        &mut self,
        ui: &mut Ui,
        runtime: &WorldRuntime,
        actions: &mut Vec<Action>,
    ) {
        self.tuning.anim.visible = true;
        let key = (self.rev, self.world_version);
        if self.tuning.anim.cache.as_ref().is_none_or(|m| m.key != key) {
            self.tuning.anim.cache = Some(Model::build(key, &self.world));
            self.tuning.anim.builds += 1;
            self.tuning.anim.drag = None;
            // Event indices may have shifted in the new revision: keep the selection only
            // where the expected event still is.
            let a = &mut self.tuning.anim;
            let still = a
                .selected
                .as_ref()
                .zip(a.selected_value.as_ref())
                .is_some_and(|((id, i), (tick, sound))| {
                    a.cache
                        .as_ref()
                        .and_then(|m| m.abilities.iter().find(|x| &x.id == id))
                        .and_then(|x| x.events.get(*i))
                        .is_some_and(|(t, s)| t == tick && s == sound)
                });
            if !still {
                a.selected = None;
                a.selected_value = None;
            }
        }
        let model = self.tuning.anim.cache.take().expect("built above");
        let catalog = &runtime.state.animation_cues.catalog;
        // Model: the selection when it has a player, else the chosen / first one.
        if let Some(sel) = self
            .selected
            .as_deref()
            .filter(|s| catalog.contains_key(*s))
        {
            if self.tuning.anim.followed.as_deref() != Some(sel) {
                self.tuning.anim.followed = Some(sel.to_owned());
                if self.tuning.anim.entity.as_deref() != Some(sel) {
                    self.tuning.anim.entity = Some(sel.to_owned());
                    self.tuning.anim.clip = None;
                }
            }
        }
        if self
            .tuning
            .anim
            .entity
            .as_ref()
            .is_none_or(|e| !catalog.contains_key(e))
        {
            self.tuning.anim.entity = catalog.keys().next().cloned();
            self.tuning.anim.clip = None;
        }
        let mut intents = vec![];
        let strip = self.tuning.anim.strip.clone();
        let spec = |scale| panel::spec(scale, &strip);
        self.show_panel(ui, "animation", spec, |e, ui, panel| {
            e.animation_frame(ui, panel, catalog, &model, &mut intents)
        });
        self.tuning.anim.cache = Some(model);
        for intent in intents {
            match intent {
                Intent::Select(s) => {
                    let a = &mut self.tuning.anim;
                    a.selected_value = s.as_ref().and_then(|(id, i)| {
                        a.cache
                            .as_ref()?
                            .abilities
                            .iter()
                            .find(|x| &x.id == id)?
                            .events
                            .get(*i)
                            .cloned()
                    });
                    a.selected = s;
                }
                Intent::Edit(ability, edit) => {
                    let events = self
                        .tuning
                        .anim
                        .cache
                        .as_ref()
                        .and_then(|m| m.abilities.iter().find(|a| a.id == ability))
                        .map(|a| a.events.clone())
                        .unwrap_or_default();
                    // What the edited event looks like once the write lands.
                    let (selected, value) = match &edit {
                        AbilityEventEdit::Add { tick, sound } => (
                            Some((ability.clone(), events.len())),
                            Some((*tick, sound.clone())),
                        ),
                        AbilityEventEdit::Move { index, tick } => (
                            Some((ability.clone(), *index)),
                            events.get(*index).map(|(_, s)| (*tick, s.clone())),
                        ),
                        AbilityEventEdit::Sound { index, sound } => (
                            Some((ability.clone(), *index)),
                            events.get(*index).map(|(t, _)| (*t, sound.clone())),
                        ),
                        AbilityEventEdit::Remove { .. } => (None, None),
                    };
                    self.tuning.anim.selected = selected;
                    self.tuning.anim.selected_value = value;
                    actions.extend(self.ability_event_edit(&ability, &edit));
                }
            }
        }
    }
}
