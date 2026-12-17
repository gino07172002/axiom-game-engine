//! Shared combat as an optional plugin (engine separation M3): collision snapshots from every
//! controller and one damage commit per fixed tick.
//!
//! The shared state is `axiom_combat::session::Combat` in the runtime extension slot
//! `axiom_combat::session::KEY`. Controllers (Action, RTS, third-party plugins) reach it
//! through that crate and the key; this plugin owns its lifecycle: it creates the state for
//! worlds with `combat.session`, clears the bodies before the controllers snapshot them each
//! tick, resolves the submitted hits once (the `resolve_tick` of `combat.resolve`) and
//! publishes `combat.hit`/`combat.defeated`.
use anyhow::{ensure, Context, Result};
pub use axiom_combat::session::{Combat, KEY, MAX_OUTBOX};
use axiom_combat::{
    session::{BodySlot, EventBus},
    Body, Config, Hit,
};
use axiom_core::{
    gameplay::{Scalar, ScalarType},
    *,
};
use axiom_runtime::world::*;
use serde_json::{json, Value};
use std::{any::Any, collections::BTreeMap};

/// The combat plugin (`axiom.combat`): capability `combat`, resource `combat.session`,
/// system `combat.resolve`, events `combat.hit`/`combat.defeated`, action
/// `combat.inspect`.
pub struct CombatPlugin;
impl Plugin for CombatPlugin {
    fn id(&self) -> &str {
        "axiom.combat"
    }
    fn version(&self) -> &str {
        env!("CARGO_PKG_VERSION")
    }
    fn register(&self, registry: &mut RuntimeRegistry) {
        register(registry);
    }
}

/// The combat state of this world (`None` without `combat.session`).
pub fn combat(state: &RuntimeState) -> Option<&Combat> {
    state.extension(KEY)
}
pub fn combat_mut(state: &mut RuntimeState) -> Option<&mut Combat> {
    state.extension_mut(KEY)
}
/// What the runtime knows about a body's entity: enabled, handle generation, max health.
pub fn body_slot(state: &RuntimeState, id: &str) -> Option<BodySlot> {
    let &slot = state.compiled.indices.get(id)?;
    Some(BodySlot {
        enabled: state.compiled.enabled[slot],
        generation: state.ids[slot].generation,
        max_health: state
            .extension::<axiom_core::health::HealthColumn>(axiom_core::health::KEY)
            .and_then(|c| c.get(slot))
            .map(|h| h.max),
    })
}
/// Snapshots a controller's bodies into this tick's scene (no-op without combat).
pub fn snapshot(state: &mut RuntimeState, bodies: Vec<Body>) {
    state.with_extension(KEY, |combat: &mut Combat, state| {
        combat.snapshot(bodies, |id| body_slot(state, id));
    });
}
/// Submits hits for this tick's resolve; over the budget, the event bus faults.
pub fn submit(state: &mut RuntimeState, hits: Vec<Hit>) {
    if let Some(Err(error)) =
        state.with_extension(KEY, |combat: &mut Combat, _| combat.submit(hits))
    {
        state.events.fault = Some(error_response(&error));
    }
}
/// Publishes as `combat.resolve`, the declared publisher of both contracts.
struct Bus<'a>(&'a mut axiom_runtime::events::Events);
impl EventBus for Bus<'_> {
    fn room(&self) -> usize {
        self.0.room()
    }
    fn owns(&self, event: &str) -> bool {
        self.0.owns(event)
    }
    fn publish(&mut self, event: &'static str, tick: u64, fields: BTreeMap<String, Scalar>) {
        self.0.publish("combat.resolve", event, tick, fields);
    }
}
/// Resolves this tick's hits once and publishes the results.
pub fn resolve(state: &mut RuntimeState) {
    state.with_extension(KEY, |combat: &mut Combat, state| {
        combat.retain_current(|id| body_slot(state, id));
        let tick = state.tick;
        combat.resolve(tick, &mut Bus(&mut state.events));
    });
}
struct CombatSystem;
impl RuntimeSystem for CombatSystem {
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn step(&mut self, _state: &mut RuntimeState, _input: &ActionMap) {}
    /// Damage commits once, after every controller moved and submitted its hits.
    fn resolve_tick(&mut self, state: &mut RuntimeState) {
        resolve(state);
    }
    fn command(
        &mut self,
        state: &mut RuntimeState,
        cap: &str,
        action: &str,
        args: &Value,
    ) -> Option<Result<Value>> {
        if cap != "combat" {
            return None;
        }
        Some((|| {
            ensure!(action == "inspect", "unknown combat action");
            let ids: Vec<String> = serde_json::from_value(args["ids"].clone())?;
            ensure!(ids.len() <= 128, "combat inspection budget exceeded");
            let combat = combat(state).context("combat not active")?;
            let bodies = ids
                .iter()
                .map(|id| {
                    combat
                        .scene
                        .bodies
                        .get(id)
                        .with_context(|| format!("combat body missing: {id}"))
                })
                .collect::<Result<Vec<_>>>()?;
            Ok(json!({"tick":state.tick,"bodies":bodies}))
        })())
    }
}
fn create(
    state: &RuntimeState,
) -> Result<Option<Box<dyn axiom_runtime::extension::ExtensionState>>> {
    Ok(Combat::new(&state.compiled.source)?
        .map(|c| Box::new(c) as Box<dyn axiom_runtime::extension::ExtensionState>))
}
/// Bodies are snapshotted afresh every tick by the controllers' `begin_tick`.
fn clear_bodies(state: &mut RuntimeState) {
    if let Some(combat) = combat_mut(state) {
        combat.scene.bodies.clear();
    }
}
/// After the controllers' `world_ready` (static obstacles) and first snapshot.
fn ready(state: &mut RuntimeState) -> Result<()> {
    let combat = combat(state).context("combat not active")?;
    combat.scene.config.validate()?;
    combat.scene.validate()
}
/// Combat events whose damage already committed wait for bus room; they may only move into
/// the same contract graph (as `Events::transfer` requires of a pending batch), never be
/// dropped by a reload.
fn transfer(old: &RuntimeState, next: &mut RuntimeState) -> Result<()> {
    let Some(previous) = combat(old) else {
        return Ok(());
    };
    let queued = previous.queued_events();
    ensure!(
        queued == 0 || (next.has_extension(KEY) && next.events.same_contract(&old.events)),
        "{queued} queued combat events require the same contract graph and combat.session; repair the consumer before changing contracts"
    );
    if let Some(new) = combat_mut(next) {
        new.inherit(previous);
    }
    Ok(())
}
fn observe(state: &RuntimeState) -> Option<Value> {
    combat(state).map(Combat::observation)
}
/// Registers combat on a registry (what `CombatPlugin` does).
pub fn register(r: &mut RuntimeRegistry) {
    r.extension(
        KEY,
        axiom_runtime::extension::ExtensionSpec::new(
            create,
            axiom_runtime::extension::ExtensionCheckpoint::Refused,
        )
        .begin_tick(clear_bodies)
        .ready(ready)
        .transfer(transfer)
        .observe(observe),
    );
    r.authoring.capabilities.insert("combat".into(), 1);
    r.authoring.resource("combat.session","combat",json!({"bounds":"{min:[x,z],max:[x,z]}","obstacles":"up to 2048 axis-aligned rectangles", "policy":"solid discs; hostile factions only; shared XZ world space"}),|v|serde_json::from_value::<Config>(v.clone())?.validate());
    r.authoring.systems.insert(
        "combat.resolve".into(),
        SystemDescriptor {
            id: "combat.resolve".into(),
            capability: "combat".into(),
            phase: 90,
            reads: vec!["combat.session".into()],
            writes: vec!["core.health".into()],
            // Damage commits in `resolve_tick`, after every system's step, so this needs no
            // ordering against the controllers (an RTS-only host has no `action.simulate`).
            after: vec![],
        },
    );
    for (id, fields) in [
        (
            "combat.hit",
            BTreeMap::from([
                ("source".into(), ScalarType::Text),
                ("target".into(), ScalarType::Text),
                ("amount".into(), ScalarType::Number),
            ]),
        ),
        (
            "combat.defeated",
            BTreeMap::from([
                ("entity".into(), ScalarType::Text),
                ("source".into(), ScalarType::Text),
                ("faction".into(), ScalarType::Int),
            ]),
        ),
    ] {
        r.authoring.native_events.insert(
            id.into(),
            NativeEvent {
                version: 1,
                publisher: "combat.resolve".into(),
                fields,
            },
        );
    }
    r.authoring.action("combat.inspect","combat",json!({"ids":"up to 128 stable body IDs; returns generation, owner, position, faction, health, invulnerability"}),|v| {
        ensure!(v.as_object().is_some_and(|o|o.len()==1)&&v["ids"].as_array().is_some_and(|a|a.len()<=128&&a.iter().all(Value::is_string)),"invalid combat inspection"); Ok(())
    });
    r.authoring.topics.insert("combat".into(),json!({"resource":"combat.session","system":"combat.resolve","collision":"XZ discs, shared rectangles, substepped controller movement","damage":"one commit after controller movement; friendly fire off; dodge windows apply to both controllers","events":["combat.hit","combat.defeated"],"observe":"/combat","inspect":{"kind":"call","capability":"combat","action":"inspect","args":{"ids":["hero","enemy/guard"]}}}));
    r.authoring.world_validators.push(|w| {
        let active = w.resources.contains_key("combat.session");
        ensure!(
            active == w.systems.iter().any(|s| s == "combat.resolve"),
            "combat.session and combat.resolve must be enabled together"
        );
        if !active {
            return Ok(());
        }
        let config: Config = w.resource("combat.session")?;
        config.validate()?;
        for e in &w.entities {
            let c = w.resolved_components(e);
            let owners = ["rts.unit", "rts.building", "action.actor"]
                .iter()
                .filter(|id| c.contains_key(**id))
                .count();
            ensure!(owners <= 1, "competing combat owners for {}", e.id);
            if owners == 0 {
                continue;
            }
            ensure!(
                !w.relations
                    .iter()
                    .any(|r| r.kind == "parent" && r.source == e.id),
                "shared combat bodies require world-space root transforms: {}",
                e.id
            );
        }
        Ok(())
    });
    r.factories
        .insert("combat.resolve".into(), |_| Ok(Box::new(CombatSystem)));
}
