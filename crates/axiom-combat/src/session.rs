//! The shared combat state of a running world (engine separation M3).
//!
//! The runtime keeps one [`Combat`] in its extension slot [`KEY`] while a world has
//! `combat.session`. Controllers (Action, RTS, third-party plugins) snapshot their bodies into
//! it and submit hits; the combat plugin resolves the hits once per tick and publishes the
//! results through an [`EventBus`]. Nothing here depends on the runtime, so controllers reach
//! the state through this crate and the extension key, not through another plugin crate.
use crate::{Body, Hit, Outcome, Scene};
use anyhow::{ensure, Result};
use axiom_core::{gameplay::Scalar, World};
use serde_json::{json, Value};
use std::collections::{BTreeMap, VecDeque};

/// Extension key of the shared combat state.
pub const KEY: &str = "combat";
/// The resource that enables combat in a world.
pub const SESSION: &str = "combat.session";
/// Combat events waiting for room on the cross-package event bus (bounded FIFO).
/// Two full 4096-hit batches' worth: one batch always fits once the backlog drains.
pub const MAX_OUTBOX: usize = 8192;
/// Hits one fixed tick may submit.
pub const MAX_HITS: usize = 4096;

/// The cross-package event bus as combat sees it.
pub trait EventBus {
    /// Envelopes that can still be published this tick.
    fn room(&self) -> usize;
    /// Whether the world declares this event contract.
    fn owns(&self, event: &str) -> bool;
    fn publish(&mut self, event: &'static str, tick: u64, fields: BTreeMap<String, Scalar>);
}

/// What a controller's runtime knows about a body's entity at snapshot time.
#[derive(Clone, Copy, Debug)]
pub struct BodySlot {
    pub enabled: bool,
    pub generation: u64,
    /// Maximum health of the entity, when it has one.
    pub max_health: Option<f32>,
}

type Queued = (&'static str, u64, BTreeMap<String, Scalar>);
#[derive(Clone)]
pub struct Combat {
    pub scene: Scene,
    pub pending: Vec<Hit>,
    pub receipts: Vec<crate::Receipt>,
    history: VecDeque<Value>,
    outbox: VecDeque<Queued>,
    error: Option<String>,
    hits: u64,
    deaths: u64,
    evaded: u64,
    rejected: u64,
    sequence: u64,
}
impl Combat {
    /// The combat state of `world`, if it has `combat.session`.
    pub fn new(world: &World) -> Result<Option<Self>> {
        world
            .resources
            .get(SESSION)
            .map(|v| {
                Ok(Self {
                    scene: Scene::new(serde_json::from_value(v.clone())?),
                    pending: vec![],
                    receipts: vec![],
                    history: VecDeque::new(),
                    outbox: VecDeque::new(),
                    error: None,
                    hits: 0,
                    deaths: 0,
                    evaded: 0,
                    rejected: 0,
                    sequence: 0,
                })
            })
            .transpose()
    }
    /// Puts each body into the scene, replacing an earlier snapshot of the same ID. A body
    /// whose entity is unknown (`slot` returns `None`) is skipped, and so is a living body of
    /// a disabled entity; the body takes its entity's generation and maximum health.
    pub fn snapshot(&mut self, bodies: Vec<Body>, slot: impl Fn(&str) -> Option<BodySlot>) {
        for mut body in bodies {
            let Some(entity) = slot(&body.handle.id) else {
                continue;
            };
            if !entity.enabled && body.alive() {
                continue;
            }
            if let Some(max) = entity.max_health {
                body.max_health = max;
            }
            body.handle.generation = entity.generation;
            self.scene.bodies.insert(body.handle.id.clone(), body);
        }
    }
    /// Drops bodies whose entity was despawned, or whose ID now names another entity, since
    /// they were snapshotted: hits against them are rejected instead of committed.
    pub fn retain_current(&mut self, slot: impl Fn(&str) -> Option<BodySlot>) {
        self.scene.bodies.retain(|id, body| {
            slot(id).is_some_and(|entity| entity.generation == body.handle.generation)
        });
    }
    pub fn submit(&mut self, hits: Vec<Hit>) -> Result<()> {
        ensure!(
            self.pending.len() + hits.len() <= MAX_HITS,
            "combat hit budget exceeded (4096 per fixed tick)"
        );
        self.pending.extend(hits);
        Ok(())
    }
    pub fn observation(&self) -> Value {
        json!({"bodies":self.scene.bodies.len(),"alive":self.scene.bodies.values().filter(|b|b.alive()).count(),
            "hits":self.hits,"deaths":self.deaths,"evaded":self.evaded,"rejected":self.rejected,
            "pending":self.pending.len(),"queued_events":self.outbox.len(),"error":self.error,
            "sequence":self.sequence,"recent":self.history.iter().rev().take(12).collect::<Vec<_>>()})
    }
    /// Committed combat events still waiting for room on the event bus.
    pub fn queued_events(&self) -> usize {
        self.outbox.len()
    }
    /// Keeps the counters, history and event backlog of the state this one replaces.
    pub fn inherit(&mut self, old: &Self) {
        self.history = old.history.clone();
        self.outbox = old.outbox.clone();
        self.error = old.error.clone();
        self.sequence = old.sequence;
        self.hits = old.hits;
        self.deaths = old.deaths;
        self.evaded = old.evaded;
        self.rejected = old.rejected;
    }
    /// Delivers queued events in FIFO order, as many as the bus accepts this tick.
    fn flush(&mut self, bus: &mut impl EventBus) {
        let room = bus.room().min(self.outbox.len());
        for (event, tick, fields) in self.outbox.drain(..room) {
            if !bus.owns(event) {
                // Only queued while owned; a reload that changes the contract is refused while
                // events wait, so this is a broken invariant: say so instead of dropping quietly.
                self.error = Some(format!(
                    "combat event {event} of tick {tick} lost its contract and was not delivered"
                ));
                continue;
            }
            bus.publish(event, tick, fields);
        }
    }
    /// Resolves the hits submitted this tick (damage commits once) and publishes
    /// `combat.hit`/`combat.defeated` for the contracts the world declares.
    pub fn resolve(&mut self, tick: u64, bus: &mut impl EventBus) {
        // Events left from an earlier burst go first, keeping their tick and order.
        self.flush(bus);
        let hits = std::mem::take(&mut self.pending);
        // Worst case every hit publishes `combat.hit` and `combat.defeated`; reserve that
        // room before any health changes so damage never commits without its events.
        let per_hit =
            usize::from(bus.owns("combat.hit")) + usize::from(bus.owns("combat.defeated"));
        if self.outbox.len() + per_hit * hits.len() > MAX_OUTBOX {
            self.rejected += hits.len() as u64;
            self.error = Some(format!(
                "combat event backlog exceeded ({} queued + {} possible > {MAX_OUTBOX}); {} hits rejected at tick {} before damage",
                self.outbox.len(),
                per_hit * hits.len(),
                hits.len(),
                tick
            ));
            self.receipts.clear();
            return;
        }
        self.receipts = self.scene.resolve(hits);
        for receipt in &self.receipts {
            self.sequence += 1;
            match receipt.outcome {
                Outcome::Hit => {
                    self.hits += 1;
                    if bus.owns("combat.hit") {
                        self.outbox.push_back((
                            "combat.hit",
                            tick,
                            [
                                ("source".into(), Scalar::Text(receipt.source.clone())),
                                ("target".into(), Scalar::Text(receipt.target.clone())),
                                ("amount".into(), Scalar::Number(f64::from(receipt.amount))),
                            ]
                            .into(),
                        ));
                    }
                    if receipt.killed {
                        self.deaths += 1;
                        let faction = self.scene.bodies[&receipt.target].faction;
                        if bus.owns("combat.defeated") {
                            self.outbox.push_back((
                                "combat.defeated",
                                tick,
                                [
                                    ("entity".into(), Scalar::Text(receipt.target.clone())),
                                    ("source".into(), Scalar::Text(receipt.source.clone())),
                                    ("faction".into(), Scalar::Int(i64::from(faction))),
                                ]
                                .into(),
                            ));
                        }
                    }
                }
                Outcome::Evaded => self.evaded += 1,
                Outcome::Rejected => self.rejected += 1,
            }
            self.history
                .push_back(json!({"seq":self.sequence,"tick":tick,"receipt":receipt}));
            if self.history.len() > 64 {
                self.history.pop_front();
            }
        }
        self.flush(bus);
    }
}
