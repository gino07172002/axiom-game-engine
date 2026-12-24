//! Optional rhythm gameplay plugin (duet timing: beats, input windows, hits, invitation flow).
//! Moved out of `axiom-runtime` by the engine separation plan (M2); behaviour is unchanged.
//! Compose it explicitly: `axiom_runtime::standard_registry().with(axiom_plugin_rhythm::RhythmPlugin)`.
//!
//! Data-authored duet timing. The stage, actors and clips are content.
mod hud;

use anyhow::{ensure, Context, Result};
use axiom_core::{
    gameplay::RuntimeCommand,
    local::{at, escape},
    valid_id, Diagnostic, InputBindings, SystemDescriptor,
};
use axiom_runtime::{
    animation::PlayOptions,
    ui::Action,
    world::{ActionMap, RuntimeRegistry, RuntimeState, RuntimeSystem, FIXED_DT},
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    any::Any,
    collections::{BTreeMap, BTreeSet},
};

const RESOURCE: &str = "rhythm.sequence";
const PATH: &str = "/resources/rhythm.sequence";
const INVITE: &str = "rhythm_invite";
const STOP: &str = "rhythm_stop";

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct Move {
    label: String,
    input: String,
    clips: [String; 2],
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct Sequence {
    performers: [String; 2],
    idle: [String; 2],
    finale: [String; 2],
    accepts_invite: bool,
    beat_ticks: u32,
    count_in: u32,
    window_ticks: u32,
    pass_hits: usize,
    moves: BTreeMap<String, Move>,
    order: Vec<String>,
}
impl Sequence {
    fn validate(&self) -> Result<()> {
        at(
            &format!("{PATH}/beat_ticks"),
            (|| {
                ensure!(
                    (30..=240).contains(&self.beat_ticks),
                    "beat interval must be 30..240 ticks"
                );
                Ok(())
            })(),
        )?;
        at(
            &format!("{PATH}/window_ticks"),
            (|| {
                ensure!(
                    (1..self.beat_ticks / 2).contains(&self.window_ticks),
                    "hit window must be positive and less than half a beat"
                );
                Ok(())
            })(),
        )?;
        ensure!(
            (1..=8).contains(&self.count_in),
            "count-in must be 1..8 beats"
        );
        ensure!(
            (1..=12).contains(&self.moves.len()) && (1..=64).contains(&self.order.len()),
            "duet sequence budget exceeded"
        );
        ensure!(
            (1..=self.order.len()).contains(&self.pass_hits),
            "pass_hits must be within the number of beats"
        );
        ensure!(
            self.performers[0] != self.performers[1],
            "performers must be distinct"
        );
        for id in self.performers.iter().chain(&self.idle).chain(&self.finale) {
            valid_id(id)?;
        }
        for (id, movement) in &self.moves {
            at(
                &format!("{PATH}/moves/{}", escape(id)),
                (|| {
                    valid_id(id)?;
                    valid_id(&movement.input)?;
                    ensure!(
                        !matches!(movement.input.as_str(), INVITE | STOP),
                        "movement input conflicts with duet controls"
                    );
                    ensure!(
                        !movement.label.trim().is_empty()
                            && movement.label.len() <= 64
                            && !movement.label.chars().any(char::is_control),
                        "invalid move label"
                    );
                    for clip in &movement.clips {
                        valid_id(clip)?;
                    }
                    Ok(())
                })(),
            )?;
        }
        for id in &self.order {
            ensure!(self.moves.contains_key(id), "unknown move in order: {id}");
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Default, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum Phase {
    #[default]
    Waiting,
    Ready,
    Declined,
    Dancing,
    Finishing,
    Finale,
    Retry,
    Stopped,
}

#[derive(Clone, Default)]
struct Progress {
    phase: Phase,
    started: u64,
    index: usize,
    hits: usize,
    misses: usize,
    wrong: usize,
    streak: usize,
    best: usize,
    ending_at: u64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Press {
    input: String,
}

struct Duet {
    sequence: Sequence,
    progress: Progress,
    inputs: BTreeMap<String, String>,
    invite_key: String,
    stop_key: String,
    held: BTreeSet<String>,
    tick: u64,
    /// The HUD's document and the path of each move button's label.
    document: String,
    keys: Vec<String>,
}

pub fn register(registry: &mut RuntimeRegistry) {
    let r = &mut registry.authoring;
    r.capabilities.insert("rhythm".into(), 1);
    r.resource(
        RESOURCE,
        "rhythm",
        json!({
            "performers":"two stable entity IDs with animation.player",
            "idle":"two clip IDs","finale":"two clip IDs","accepts_invite":"bool",
            "beat_ticks":"30..240 fixed 120 Hz ticks per beat","count_in":"1..8 beats",
            "window_ticks":"inclusive ± ticks, less than half a beat","pass_hits":"1..order length",
            "moves":"stable move ID -> {label,input,clips:[performer 1 clip, performer 2 clip]}",
            "order":"1..64 move IDs in beat order"
        }),
        |value| {
            at(
                PATH,
                serde_json::from_value::<Sequence>(value.clone()).map_err(Into::into),
            )?
            .validate()
        },
    );
    r.systems.insert(
        "rhythm.play".into(),
        SystemDescriptor {
            id: "rhythm.play".into(),
            capability: "rhythm".into(),
            phase: 35,
            after: vec!["animation.evaluate".into()],
            reads: vec![RESOURCE.into(), "input.bindings".into()],
            writes: vec!["animation.cues".into()],
        },
    );
    r.world_validators.push(|world| {
        if !world.capabilities.contains_key("rhythm") {
            return Ok(());
        }
        let sequence: Sequence = world.resource(RESOURCE)?;
        let bindings: InputBindings = world.resource("input.bindings")?;
        ensure!(
            world.systems.iter().any(|s| s == "rhythm.play"),
            "rhythm capability requires rhythm.play"
        );
        for id in &sequence.performers {
            ensure!(world.entity(id).is_some(), "unknown performer {id}");
        }
        let inputs = sequence
            .moves
            .values()
            .map(|m| m.input.as_str())
            .chain([INVITE, STOP])
            .collect::<BTreeSet<_>>();
        let keys = inputs
            .into_iter()
            .map(|id| {
                bindings
                    .buttons
                    .get(id)
                    .with_context(|| format!("rhythm input requires a button binding: {id}"))
            })
            .collect::<Result<Vec<_>>>()?;
        ensure!(
            keys.iter().all(|k| !k.is_empty())
                && keys.iter().collect::<BTreeSet<_>>().len() == keys.len(),
            "rhythm button bindings must be nonempty and distinct"
        );
        Ok(())
    });
    for name in ["invite", "begin", "stop"] {
        r.action(&format!("rhythm.{name}"), "rhythm", json!({}), |v| {
            ensure!(
                v.as_object().is_some_and(|obj| obj.is_empty()),
                "expected empty arguments"
            );
            Ok(())
        });
    }
    r.action(
        "rhythm.press",
        "rhythm",
        json!({"input":"bound action ID from the move"}),
        |v| {
            let args: Press = serde_json::from_value(v.clone())?;
            valid_id(&args.input)
        },
    );
    r.topics.insert("rhythm".into(), json!({
        "authoring":{"target":{"kind":"resource","id":RESOURCE},"fields":["beat_ticks","window_ticks","pass_hits","moves","order"]},
        "timing":"120 Hz, inclusive hit window, one score per beat",
        "actions":["invite","begin","press","stop"], "observe":"/rhythm",
        "activation":"clip IDs and animation performers are checked against prepared assets",
        "reload":"sequence changes restart the duet; unrelated edits preserve progress"
    }));
    registry.factories.insert("rhythm.play".into(), |state| {
        Ok(Box::new(Duet::new(state)?))
    });
}

impl Duet {
    fn new(state: &RuntimeState) -> Result<Self> {
        let sequence: Sequence = state.compiled.source.resource(RESOURCE)?;
        let bindings: InputBindings = state.compiled.source.resource("input.bindings")?;
        let check_pair = |pair: &[String; 2], path: &str| -> Result<()> {
            for (entity, clip) in sequence.performers.iter().zip(pair) {
                ensure!(
                    state
                        .compiled
                        .indices
                        .get(entity)
                        .is_some_and(|&slot| state.compiled.enabled[slot]),
                    "performer must belong to an active scene: {entity}"
                );
                if !state
                    .animation_clips(entity)
                    .is_some_and(|clips| clips.contains_key(clip))
                {
                    return Err(Diagnostic::error(
                        "rhythm_clip",
                        path,
                        format!("clip {clip} is missing on {entity}"),
                    ));
                }
            }
            Ok(())
        };
        check_pair(&sequence.idle, &format!("{PATH}/idle"))?;
        check_pair(&sequence.finale, &format!("{PATH}/finale"))?;
        for (id, movement) in &sequence.moves {
            check_pair(
                &movement.clips,
                &format!("{PATH}/moves/{}/clips", escape(id)),
            )?;
        }
        let inputs: BTreeMap<_, _> = sequence
            .moves
            .values()
            .map(|m| (m.input.clone(), bindings.buttons[&m.input].clone()))
            .collect();
        let window = sequence.window_ticks as f32 / sequence.beat_ticks as f32;
        Ok(Self {
            document: hud::document(inputs.len(), window),
            keys: (0..inputs.len()).map(|i| format!("key_{i}")).collect(),
            sequence,
            inputs,
            invite_key: bindings.buttons[INVITE].clone(),
            stop_key: bindings.buttons[STOP].clone(),
            progress: Progress::default(),
            held: BTreeSet::new(),
            tick: 0,
        })
    }

    fn target(&self) -> u64 {
        self.progress.started.saturating_add(
            (u64::from(self.sequence.count_in) + self.progress.index as u64)
                * u64::from(self.sequence.beat_ticks),
        )
    }

    fn play(&self, state: &mut RuntimeState, pair: &[String; 2], looping: bool) {
        for (entity, clip) in self.sequence.performers.iter().zip(pair) {
            // Several commands may arrive before a simulation tick: `play_animation` keeps the
            // latest cue per actor. Construction checked every performer clip, so a refusal
            // here means the performer left the scene and there is nothing to animate.
            let speed = if looping {
                0.75
            } else {
                let Some(&duration) = state.animation_clips(entity).and_then(|c| c.get(clip))
                else {
                    continue;
                };
                (duration / (self.sequence.beat_ticks as f32 * FIXED_DT)).clamp(0.1, 8.0)
            };
            let options = PlayOptions {
                fade_seconds: 0.10,
                looping,
                speed,
            };
            let _ = state.play_animation(entity, clip, options);
        }
    }

    fn invite(&mut self) -> Result<()> {
        ensure!(
            !matches!(
                self.progress.phase,
                Phase::Dancing | Phase::Finishing | Phase::Ready
            ),
            "duet is already active or accepted"
        );
        self.progress = Progress {
            phase: if self.sequence.accepts_invite {
                Phase::Ready
            } else {
                Phase::Declined
            },
            ..Default::default()
        };
        Ok(())
    }

    fn begin(&mut self, tick: u64) -> Result<()> {
        ensure!(
            self.progress.phase == Phase::Ready,
            "both performers must be ready"
        );
        self.progress.phase = Phase::Dancing;
        self.progress.started = tick;
        Ok(())
    }

    fn settle(&mut self, state: &mut RuntimeState) {
        if self.progress.index < self.sequence.order.len() {
            return;
        }
        self.progress.phase = Phase::Finishing;
        self.progress.ending_at = state
            .tick
            .saturating_add(u64::from(self.sequence.beat_ticks));
    }

    fn end(&mut self, state: &mut RuntimeState) {
        if self.progress.hits >= self.sequence.pass_hits {
            self.progress.phase = Phase::Finale;
            self.play(state, &self.sequence.finale, false);
        } else {
            self.progress.phase = Phase::Retry;
            self.play(state, &self.sequence.idle, true);
        }
    }

    fn expire(&mut self, state: &mut RuntimeState) {
        while self.progress.phase == Phase::Dancing
            && state.tick
                > self
                    .target()
                    .saturating_add(u64::from(self.sequence.window_ticks))
        {
            self.progress.misses += 1;
            self.progress.streak = 0;
            self.progress.index += 1;
            self.settle(state);
        }
        if self.progress.phase == Phase::Finishing && state.tick >= self.progress.ending_at {
            self.end(state);
        }
    }

    fn press(&mut self, state: &mut RuntimeState, input: &str) -> Result<bool> {
        ensure!(
            self.inputs.contains_key(input),
            "unknown movement input {input}"
        );
        self.expire(state);
        if self.progress.phase != Phase::Dancing {
            return Ok(false);
        }
        let movement = &self.sequence.moves[&self.sequence.order[self.progress.index]];
        if self.target().abs_diff(state.tick) > u64::from(self.sequence.window_ticks)
            || movement.input != input
        {
            self.progress.wrong += 1;
            return Ok(false);
        }
        self.play(state, &movement.clips, false);
        self.progress.index += 1;
        self.progress.hits += 1;
        self.progress.streak += 1;
        self.progress.best = self.progress.best.max(self.progress.streak);
        self.settle(state);
        Ok(true)
    }

    fn stop(&mut self, state: &mut RuntimeState) {
        self.progress.phase = Phase::Stopped;
        self.play(state, &self.sequence.idle, true);
    }

    fn observation(&self) -> Value {
        let target = (self.progress.phase == Phase::Dancing).then(|| self.target());
        let move_id = target.map(|_| &self.sequence.order[self.progress.index]);
        json!({
            "phase":self.progress.phase,"index":self.progress.index,"beats":self.sequence.order.len(),
            "hits":self.progress.hits,"misses":self.progress.misses,"wrong":self.progress.wrong,
            "best_streak":self.progress.best,"target_tick":target,"move":move_id,
            "input":move_id.map(|id| &self.sequence.moves[id].input),
            "window_ticks":self.sequence.window_ticks
        })
    }
}

impl RuntimeSystem for Duet {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn command(
        &mut self,
        state: &mut RuntimeState,
        capability: &str,
        action: &str,
        args: &Value,
    ) -> Option<Result<Value>> {
        if capability != "rhythm" {
            return None;
        }
        Some((|| {
            match action {
                "invite" => self.invite()?,
                "begin" => self.begin(state.tick)?,
                "stop" => self.stop(state),
                "press" => {
                    let args: Press = serde_json::from_value(args.clone())?;
                    return Ok(
                        json!({"hit":self.press(state,&args.input)?,"duet":self.observation()}),
                    );
                }
                _ => anyhow::bail!("unknown rhythm action {action}"),
            }
            Ok(self.observation())
        })())
    }

    fn step(&mut self, state: &mut RuntimeState, input: &ActionMap) {
        self.tick = state.tick;
        self.expire(state);
        let pressed = self
            .inputs
            .keys()
            .map(String::as_str)
            .chain([INVITE, STOP])
            .filter(|id| input.pressed(id))
            .map(str::to_owned)
            .collect::<BTreeSet<_>>();
        let edges = pressed.difference(&self.held).cloned().collect::<Vec<_>>();
        self.held = pressed;
        if edges.iter().any(|id| id == STOP) {
            self.stop(state);
            return;
        }
        for id in edges {
            if id == INVITE {
                if self.progress.phase == Phase::Ready {
                    let _ = self.begin(state.tick);
                } else if !matches!(self.progress.phase, Phase::Dancing | Phase::Finishing) {
                    let _ = self.invite();
                }
            } else {
                let _ = self.press(state, &id);
            }
        }
    }

    fn transfer(
        &mut self,
        old: &dyn RuntimeSystem,
        previous: &RuntimeState,
        next: &mut RuntimeState,
    ) -> Result<()> {
        if let Some(old) = old.as_any().downcast_ref::<Self>().filter(|old| {
            old.sequence == self.sequence && previous.compiled.source.id == next.compiled.source.id
        }) {
            self.progress = old.progress.clone();
            self.held = old.held.clone();
            for performer in &self.sequence.performers {
                next.cancel_animation_play(performer);
            }
            for (entity, clip, options) in previous.pending_animation_plays() {
                if self.sequence.performers.iter().any(|p| p == entity) {
                    // Same world and sequence: the clip still exists unless the reload removed it.
                    let _ = next.play_animation(entity, clip, options);
                }
            }
        } else {
            self.play(next, &self.sequence.idle, true);
        }
        self.tick = next.tick;
        Ok(())
    }

    fn metrics(&self) -> BTreeMap<String, Value> {
        BTreeMap::from([("rhythm".into(), self.observation())])
    }

    fn hud(&self) -> Option<&dyn axiom_runtime::plugin_hud::Hud> {
        Some(self)
    }
}

fn control(action: &str, args: Value) -> Action {
    Action::Gameplay(RuntimeCommand::Call {
        capability: "rhythm".into(),
        action: action.into(),
        args,
    })
}

impl Duet {
    /// The headline of the phase and what to do in it.
    fn lines(&self) -> (&'static str, &'static str) {
        match self.progress.phase {
            Phase::Waiting => (
                "The Velvet Hour",
                "Ask for a dance. Give your partner a moment to answer.",
            ),
            Phase::Ready => (
                "“I’d love to.”",
                "Catch the gold window as you count in together.",
            ),
            Phase::Declined => (
                "“Maybe another night.”",
                "Give them space. The floor is yours to enjoy.",
            ),
            Phase::Stopped => (
                "Take a breath",
                "You can invite your partner again whenever you’re ready.",
            ),
            Phase::Finale => ("One last turn", "You found each other in the rhythm."),
            Phase::Retry => (
                "Find your rhythm",
                "Breathe, watch the gold window and try the phrase again.",
            ),
            Phase::Finishing => ("Hold that feeling", "Let the last move breathe."),
            Phase::Dancing => (
                "Stay with me",
                "Tap the indicated move inside the gold window.",
            ),
        }
    }
}

fn short_key(key: &str) -> &str {
    key.strip_prefix("Key").unwrap_or(key)
}

/// The plugin: `axiom.rhythm`, versioned with the engine workspace.
pub struct RhythmPlugin;
impl axiom_runtime::world::Plugin for RhythmPlugin {
    fn id(&self) -> &str {
        "axiom.rhythm"
    }
    fn version(&self) -> &str {
        env!("CARGO_PKG_VERSION")
    }
    fn register(&self, registry: &mut axiom_runtime::world::RuntimeRegistry) {
        register(registry);
    }
}
