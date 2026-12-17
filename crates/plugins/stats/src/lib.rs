//! Health as an optional plugin (engine separation ADR-SEP-04).
//!
//! `axiom.stats` registers the `core.health` component (the content name is unchanged) and
//! owns its runtime state: an [`HealthColumn`] in the extension slot [`KEY`], created for
//! every world, grown when entities spawn, carried across hot reloads and saved in
//! checkpoints. The generic runtime has no health field; engine modules that read health
//! (FSM `health_below`/`attack`, interaction, scenarios) look the column up by key, and a
//! world that uses them without this plugin is refused when it loads.
//!
//! Gameplay plugins read and write health through `axiom_core::health` and the key; they do
//! not depend on this crate.
use anyhow::{ensure, Context, Result};
pub use axiom_core::health::{Health, HealthColumn, COMPONENT, KEY, OWNER};
use axiom_runtime::{
    extension::{ExtensionCheckpoint, ExtensionSpec, ExtensionState},
    world::{Plugin, RuntimeRegistry, RuntimeState},
};
use serde_json::Value;

/// The health plugin (`axiom.stats`): component `core.health`, extension `health`.
pub struct StatsPlugin;
impl Plugin for StatsPlugin {
    fn id(&self) -> &str {
        axiom_core::health::OWNER
    }
    fn version(&self) -> &str {
        env!("CARGO_PKG_VERSION")
    }
    fn register(&self, registry: &mut RuntimeRegistry) {
        register(registry);
    }
}

/// Registers health on a registry (what `StatsPlugin` does).
pub fn register(r: &mut RuntimeRegistry) {
    axiom_core::health::register(&mut r.authoring);
    r.extension(
        KEY,
        ExtensionSpec::new(
            create,
            ExtensionCheckpoint::Saved {
                version: 1,
                save,
                load,
            },
        )
        .ready(ready)
        .transfer(transfer)
        .spawned(spawned)
        .despawned(despawned)
        .missing(missing),
    );
    // Also when a host registers health directly (not through `try_add(StatsPlugin)`): its
    // saves name the same owner as the stock hosts', so they move between them.
    if let Some(spec) = r.extensions.get_mut(KEY) {
        spec.owner = OWNER.into();
    }
}

/// The authored `core.health` of every compiled entity (merged with its prefab). Every world
/// gets the column, so an entity spawned later from a template with health has a place for it.
fn create(state: &RuntimeState) -> Result<Option<Box<dyn ExtensionState>>> {
    let slots = state
        .compiled
        .entities
        .iter()
        .map(|e| Health::of(&e.components).with_context(|| format!("{} {COMPONENT}", e.id)))
        .collect::<Result<Vec<_>>>()?;
    Ok(Some(Box::new(HealthColumn::from_slots(slots))))
}
/// A spawned entity's authored health (its template was validated when it was compiled).
fn spawned(state: &mut RuntimeState, slot: usize) {
    let health = Health::of(&state.compiled.entities[slot].components)
        .ok()
        .flatten();
    if let Some(column) = state.extension_mut::<HealthColumn>(KEY) {
        column.put(slot, health);
    }
}
fn despawned(state: &mut RuntimeState, slot: usize) {
    if let Some(column) = state.extension_mut::<HealthColumn>(KEY) {
        column.put(slot, None);
    }
}
fn ready(state: &mut RuntimeState) -> Result<()> {
    let column = state
        .extension::<HealthColumn>(KEY)
        .context("health not active")?;
    ensure!(
        column.len() == state.compiled.len(),
        "health column covers {} of {} entities",
        column.len(),
        state.compiled.len()
    );
    column.validate()
}
/// Hot reload: an entity that keeps its ID keeps its damage, and an authored change of its
/// health applies on top (`current + new authored - old authored`, clamped to the new max).
fn transfer(old: &RuntimeState, next: &mut RuntimeState) -> Result<()> {
    let Some(previous) = old.extension::<HealthColumn>(KEY) else {
        return Ok(());
    };
    // Authored entities only: entities a system respawned during the transfer start fresh.
    let pairs = next
        .compiled
        .entities
        .iter()
        .take(next.compiled.source.entities.len())
        .enumerate()
        .filter_map(|(new, e)| Some((new, *old.compiled.indices.get(&e.id)?)))
        .collect::<Vec<_>>();
    let Some(column) = next.extension_mut::<HealthColumn>(KEY) else {
        return Ok(());
    };
    for (new, was) in pairs {
        if let (Some(h), Some(current)) = (column.get_mut(new), previous.get(was)) {
            h.value =
                (current.value + h.value - previous.authored(was).unwrap_or(0.0)).clamp(0.0, h.max);
        }
    }
    Ok(())
}
/// Current health per slot, the form checkpoints and scenario hashes use.
fn save(state: &RuntimeState) -> Result<Value> {
    let column = state
        .extension::<HealthColumn>(KEY)
        .context("health not active")?;
    // A save the loader would refuse is refused here, before anything is written: values in
    // range, and health exactly where the content has it (the layout `load` checks).
    column.validate()?;
    ensure!(
        column.len() == state.compiled.entities.len(),
        "health has {} rows for {} entities",
        column.len(),
        state.compiled.entities.len()
    );
    for (slot, entity) in state.compiled.entities.iter().enumerate() {
        ensure!(
            column.get(slot).is_some() == entity.components.contains_key(COMPONENT),
            "health of {} does not match its content ({COMPONENT} {})",
            entity.id,
            if column.get(slot).is_some() {
                "removed"
            } else {
                "added"
            }
        );
    }
    Ok(serde_json::to_value(column.slots())?)
}
/// Into a runtime freshly built from the checkpoint's content: same entities, same layout.
/// Version 0: the save has no health state (written where this plugin was not installed, or
/// before it saved any); accepted only when no entity has health, so nothing is lost.
/// The save has no health state (written where this plugin was not installed, or before it
/// saved any): accepted only when no entity has health, so nothing is lost.
fn missing(state: &mut RuntimeState) -> Result<()> {
    let column = state
        .extension::<HealthColumn>(KEY)
        .context("health not active")?;
    ensure!(
        (0..column.len()).all(|slot| column.get(slot).is_none()),
        "checkpoint has no health state, but this content has entities with health"
    );
    Ok(())
}
fn load(state: &mut RuntimeState, _version: u32, value: &Value) -> Result<()> {
    let column = state
        .extension_mut::<HealthColumn>(KEY)
        .context("health not active")?;
    let saved: Vec<Option<Health>> = serde_json::from_value(value.clone())?;
    ensure!(
        saved.len() == column.len()
            && saved
                .iter()
                .enumerate()
                .all(|(slot, h)| h.is_some() == column.get(slot).is_some()),
        "checkpoint health layout mismatch"
    );
    for (slot, h) in saved.into_iter().enumerate() {
        if let Some(h) = h {
            h.validate()?;
            let current = column.get_mut(slot).expect("layout checked");
            *current = h;
        }
    }
    Ok(())
}
