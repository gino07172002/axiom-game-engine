//! Hit points (`core.health`): a content schema and a per-entity runtime column, owned by an
//! optional plugin (`axiom.stats`). Neither the base registry nor the generic runtime state
//! has a health field; engine modules that read health (FSM conditions and attacks,
//! interaction, scenarios) look the column up in the runtime extension slot [`KEY`] and treat
//! an absent column as "no entity has health".
use crate::{Components, Registry};
use anyhow::{ensure, Result};
use serde::{Deserialize, Serialize};
use serde_json::json;

/// Component id in content (unchanged since v1).
pub const COMPONENT: &str = "core.health";
/// Runtime extension slot holding the [`HealthColumn`].
pub const KEY: &str = "health";
/// The id of the plugin that owns `core.health` (`axiom-plugin-stats`), as saved state
/// envelopes record it.
pub const OWNER: &str = "axiom.stats";

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Health {
    pub value: f32,
    pub max: f32,
}
impl Health {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            self.max.is_finite()
                && self.value.is_finite()
                && self.max > 0.0
                && self.value >= 0.0
                && self.value <= self.max,
            "health requires 0 <= value <= max, max > 0"
        );
        Ok(())
    }
    /// The authored `core.health` of a component map, if any.
    pub fn of(components: &Components) -> Result<Option<Self>> {
        components
            .get(COMPONENT)
            .map(|v| {
                let h: Self = serde_json::from_value(v.clone())?;
                h.validate()?;
                Ok(h)
            })
            .transpose()
    }
}

/// Registers the `core.health` component schema (capability `core`, as before).
pub fn register(r: &mut Registry) {
    r.typed_component::<Health>(
        COMPONENT,
        "core",
        json!({"value":"number >= 0","max":"number > 0"}),
        |v| crate::registry::typed_value::<Health>(v, Health::validate),
    );
}

/// Current health per entity slot. Serialized as the slot array alone, which is the form
/// scenario state hashes and checkpoints have always used.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct HealthColumn {
    values: Vec<Option<Health>>,
    /// Authored value per slot (hot reload applies the authored change to the current value).
    authored: Vec<Option<f32>>,
}
impl HealthColumn {
    pub fn from_slots(slots: impl IntoIterator<Item = Option<Health>>) -> Self {
        let values: Vec<_> = slots.into_iter().collect();
        let authored = values.iter().map(|h| h.as_ref().map(|h| h.value)).collect();
        Self { values, authored }
    }
    pub fn slots(&self) -> &[Option<Health>] {
        &self.values
    }
    pub fn len(&self) -> usize {
        self.values.len()
    }
    pub fn is_empty(&self) -> bool {
        self.values.is_empty()
    }
    pub fn get(&self, slot: usize) -> Option<&Health> {
        self.values.get(slot)?.as_ref()
    }
    pub fn get_mut(&mut self, slot: usize) -> Option<&mut Health> {
        self.values.get_mut(slot)?.as_mut()
    }
    pub fn value(&self, slot: usize) -> Option<f32> {
        self.get(slot).map(|h| h.value)
    }
    pub fn authored(&self, slot: usize) -> Option<f32> {
        self.authored.get(slot).copied().flatten()
    }
    /// A slot added at runtime (spawned entity).
    pub fn push(&mut self, health: Option<Health>) {
        self.authored.push(health.as_ref().map(|h| h.value));
        self.values.push(health);
    }
    /// Sets `slot` (past the end grows the column with empty slots up to it): a spawned or
    /// despawned entity. A nested spawn from a batch's spawn hook can take a slot before the
    /// rows of the batch's later slots are written.
    pub fn put(&mut self, slot: usize, health: Option<Health>) {
        if slot >= self.values.len() {
            self.values.resize(slot, None);
            self.authored.resize(slot, None);
            self.push(health);
        } else {
            self.authored[slot] = health.as_ref().map(|h| h.value);
            self.values[slot] = health;
        }
    }
    /// Sets `slot`'s current value, clamped to `0..=max`. No effect without health.
    pub fn set(&mut self, slot: usize, value: f32) {
        if let Some(h) = self.get_mut(slot) {
            h.value = value.clamp(0.0, h.max);
        }
    }
    /// Subtracts `amount`, kept in `0..=max` (a negative amount heals up to max; a NaN one
    /// leaves 0). Returns whether the slot has health.
    pub fn damage(&mut self, slot: usize, amount: f32) -> bool {
        match self.get_mut(slot) {
            Some(h) => {
                h.value = (h.value - amount).max(0.0).min(h.max);
                true
            }
            None => false,
        }
    }
    pub fn validate(&self) -> Result<()> {
        for h in self.values.iter().flatten() {
            h.validate()?;
        }
        Ok(())
    }
}

/// Whether `slot` is alive: entities without health (or without a column) always are.
pub fn alive(column: Option<&HealthColumn>, slot: usize) -> bool {
    column
        .and_then(|c| c.get(slot))
        .is_none_or(|h| h.value > 0.0)
}
/// Whether `slot` has health and it reached 0.
pub fn defeated(column: Option<&HealthColumn>, slot: usize) -> bool {
    column
        .and_then(|c| c.get(slot))
        .is_some_and(|h| h.value <= 0.0)
}
/// Current value of `slot`, if it has health.
pub fn value(column: Option<&HealthColumn>, slot: usize) -> Option<f32> {
    column.and_then(|c| c.value(slot))
}
