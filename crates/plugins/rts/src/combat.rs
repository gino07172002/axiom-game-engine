//! This controller's link to shared combat: the state in the runtime extension slot
//! `axiom_combat::session::KEY`, reached through `axiom_combat` only (no other plugin crate).
//! Every function is a no-op for a world without `combat.session`.
use axiom_combat::{
    session::{BodySlot, Combat, KEY},
    Body, Hit,
};
use axiom_runtime::world::RuntimeState;

pub(crate) fn active(state: &RuntimeState) -> bool {
    state.has_extension(KEY)
}
pub(crate) fn combat(state: &RuntimeState) -> Option<&Combat> {
    state.extension(KEY)
}
pub(crate) fn combat_mut(state: &mut RuntimeState) -> Option<&mut Combat> {
    state.extension_mut(KEY)
}
fn body_slot(state: &RuntimeState, id: &str) -> Option<BodySlot> {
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
/// A copy of the tick's scene for planning (movement, spawn positions), without bodies whose
/// entity was despawned or replaced since the snapshot.
pub(crate) fn current_scene(state: &RuntimeState) -> Option<axiom_combat::Scene> {
    let mut scene = combat(state)?.scene.clone();
    scene.bodies.retain(|id, body| {
        body_slot(state, id).is_some_and(|slot| slot.generation == body.handle.generation)
    });
    Some(scene)
}
/// Puts this controller's bodies into the tick's scene.
pub(crate) fn snapshot(state: &mut RuntimeState, bodies: Vec<Body>) {
    state.with_extension(KEY, |combat: &mut Combat, state| {
        combat.snapshot(bodies, |id| body_slot(state, id));
    });
}
/// Submits hits for the tick's single resolve; over the budget, the event bus faults.
pub(crate) fn submit(state: &mut RuntimeState, hits: Vec<Hit>) {
    if let Some(Err(error)) =
        state.with_extension(KEY, |combat: &mut Combat, _| combat.submit(hits))
    {
        state.events.fault = Some(axiom_core::error_response(&error));
    }
}
