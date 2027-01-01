//! Fixed-step generic executor. Installed system factories provide optional gameplay.
use crate::presentation::{Instance, RenderFrame, RenderView};
use anyhow::{ensure, Context, Result};
use axiom_core::gameplay::RuntimeCommand;
use axiom_core::*;
use glam::{Mat4, Quat, Vec3};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    any::Any,
    collections::{BTreeMap, BTreeSet, VecDeque},
};
pub const FIXED_DT: f32 = 1.0 / 120.0;
pub(crate) const MAX_PLUGIN_CALLS: usize = 64;
const CALL_ROUNDS: usize = 4;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct QueuedCallStats {
    run: u64,
    failed: u64,
    dropped: u64,
    fault: Option<String>,
}
/// Error context of a `batch` command that failed after its first `applied` items applied
/// (they stay applied; the error's diagnostic code is `batch_partial`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PartialBatch {
    pub applied: usize,
}
impl std::fmt::Display for PartialBatch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "batch partly applied: {} command(s) applied, command {} failed",
            self.applied, self.applied
        )
    }
}
impl PartialBatch {
    /// The partial-batch context of a command error, if it is one.
    pub fn of(error: &anyhow::Error) -> Option<Self> {
        error.downcast_ref::<Self>().copied()
    }
    /// Protocol reply of a partly applied batch: the diagnostic plus `applied_count` and
    /// `failed_index`.
    pub fn response(self, error: &anyhow::Error) -> Value {
        let mut response = error_response(error);
        response["applied_count"] = serde_json::json!(self.applied);
        response["failed_index"] = serde_json::json!(self.applied);
        response
    }
}
/// Protocol reply of a failed runtime request, the same for the live bridge and the
/// benchmark harness: a partly applied batch keeps its `applied_count` / `failed_index`.
pub fn request_error_response(error: &anyhow::Error) -> Value {
    match PartialBatch::of(error) {
        Some(partial) => partial.response(error),
        None => error_response(error),
    }
}
#[derive(Default, Clone)]
pub struct ActionMap(pub BTreeMap<String, f32>);
impl ActionMap {
    pub fn axis(&self, name: &str) -> f32 {
        self.0.get(name).copied().unwrap_or(0.0)
    }
    pub fn pressed(&self, name: &str) -> bool {
        self.axis(name) > 0.0
    }
    pub fn from_bindings(bindings: &InputBindings, keys: &BTreeSet<String>) -> Self {
        let mut a = Self::default();
        for (name, b) in &bindings.axes {
            a.0.insert(
                name.clone(),
                f32::from(keys.contains(&b.positive)) - f32::from(keys.contains(&b.negative)),
            );
        }
        for (name, key) in &bindings.buttons {
            a.0.insert(name.clone(), f32::from(keys.contains(key)));
        }
        a
    }
    /// [`Self::from_bindings`] plus `input.bindings.gamepad` read from `pads`: a pad button
    /// (level >= 0.5) presses its action as well; a pad axis adds `positive - negative` to the
    /// keyboard value (clamped to -1..1). Without a connected pad the result is exactly
    /// `from_bindings`.
    pub fn from_input(
        bindings: &InputBindings,
        keys: &BTreeSet<String>,
        pads: &crate::gamepad::Pads,
    ) -> Self {
        let mut a = Self::from_bindings(bindings, keys);
        let pad = &bindings.gamepad;
        if pads.connected() == 0 || pad.is_empty() {
            return a;
        }
        let levels = pads.levels(pad.deadzone);
        let level = |name: &str| axiom_core::pad_input(name).map_or(0.0, |i| levels[i]);
        for (name, input) in &pad.buttons {
            if let Some(v) = a.0.get_mut(name) {
                if level(input) >= 0.5 {
                    *v = 1.0;
                }
            }
        }
        for (name, axis) in &pad.axes {
            if let Some(v) = a.0.get_mut(name) {
                *v = (*v + level(&axis.positive) - level(&axis.negative)).clamp(-1.0, 1.0);
            }
        }
        a
    }
}
#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq)]
pub struct RuntimeEntityId {
    pub slot: u32,
    pub generation: u64,
}
/// Entity handles of a running runtime, taken for its replacement
/// ([`WorldRuntime::replacement`], [`WorldRuntime::new_replacing`]).
pub(crate) struct Replacing {
    first_generation: u64,
    /// `world.id` of the running runtime: only the same world keeps its handles.
    world: String,
    ids: BTreeMap<String, RuntimeEntityId>,
    /// `Weights::dormant` of the running runtime: the game may have switched them off.
    dormant_atlases: std::collections::BTreeSet<String>,
}
/// Handle generations left to a running runtime (its spawns) while its replacement is built
/// on a worker ([`WorldRuntime::replacement`]).
pub(crate) const GENERATION_HEADROOM: u64 = 1 << 32;
/// World matrices of `len` slots of `compiled`, parents before children, from each slot's
/// local matrix (slots outside the transform order stay identity).
pub(crate) fn compose_matrices(
    compiled: &CompiledWorld,
    len: usize,
    local: impl Fn(usize) -> Mat4,
) -> Vec<Mat4> {
    let mut out = vec![Mat4::IDENTITY; len];
    for &i in &compiled.transform_order {
        let local = local(i);
        out[i] = compiled.parents[i].map_or(local, |p| out[p] * local);
    }
    out
}
/// The simulation state of one runtime. Code outside the engine never owns one and never
/// holds two at once (engine separation, Codex review rounds 14 and 15): it is not `Clone`
/// (only the engine copies it, `RuntimeState::duplicate`), it has no public constructor,
/// `WorldRuntime::state` is read-only and `WorldRuntime::edit_state` takes a function
/// pointer and a `'static` argument. A system, hook or command handler therefore changes
/// the state it is given but can never put another state in its place.
///
/// Panics: a callback must not catch a panic that unwinds out of an engine call (for
/// example `catch_unwind(AssertUnwindSafe(..))` around `spawn`) and keep using the state;
/// that is unsupported, like any `AssertUnwindSafe` the engine cannot verify. The engine
/// only guarantees that a structural batch that unwound part way poisons the state
/// (`poisoned`), and that a poisoned state is never saved, installed by a reload or
/// restore, stepped again or given commands. Each of these is
/// refused by the compiler:
///
/// ```compile_fail
/// # use axiom_runtime::world::WorldRuntime;
/// fn swap(a: &mut WorldRuntime, b: &mut WorldRuntime) {
///     std::mem::swap(&mut a.state, &mut b.state); // the field is private
/// }
/// ```
///
/// ```compile_fail
/// # use axiom_runtime::world::WorldRuntime;
/// fn swap(a: &mut WorldRuntime, b: &mut WorldRuntime) {
///     // `edit_state` takes a function pointer: this closure captures `b`.
///     a.edit_state((), |sa, ()| b.edit_state((), |sb, ()| std::mem::swap(sa, sb)));
/// }
/// ```
///
/// ```compile_fail
/// # use axiom_runtime::world::RuntimeState;
/// fn snapshot(state: &RuntimeState) -> RuntimeState {
///     state.clone() // not Clone
/// }
/// ```
///
/// The same function compiles without the swap:
///
/// ```
/// # use axiom_runtime::world::WorldRuntime;
/// fn nudge(a: &mut WorldRuntime) -> u64 {
///     a.edit_state(1, |state, n| state.tick + n)
/// }
/// ```
pub struct RuntimeState {
    pub registry: Registry,
    pub gameplay: Option<crate::gameplay::Gameplay>,
    pub revision: i64,
    pub compiled: CompiledWorld,
    pub transforms: Vec<Option<Transform>>,
    pub columns: BTreeMap<String, ComponentTable>,
    pub ids: Vec<RuntimeEntityId>,
    pub(crate) next_generation: u64,
    pub(crate) animation_cues: crate::animation::AnimationCues,
    pub(crate) audio: crate::audio::Events,
    queued_calls: VecDeque<RuntimeCommand>,
    /// Checked values of player settings that wait for the next scheduling point.
    queued_settings: BTreeMap<String, Value>,
    /// Accepted calls since the last scheduling point, including earlier rounds.
    pub(crate) queued_call_count: usize,
    pub(crate) queued_call_stats: QueuedCallStats,
    pub events: crate::events::Events,
    pub contexts: Option<crate::input::Contexts>,
    /// Plugin-owned simulation state by extension key (`RuntimeRegistry::extension`).
    pub(crate) extensions: crate::extension::Extensions,
    /// Extension spawn/despawn hooks (copied from the registry when the world is built).
    pub(crate) slot_hooks: Vec<SlotHooks>,
    /// Slots of despawned entities, reused by the next spawns (last freed first).
    free_slots: Vec<usize>,
    /// Bumped by every spawn and despawn.
    structure: u64,
    /// Whether a structural batch is running its despawn hooks: structural changes are
    /// refused then (the batch validated its slots).
    despawn_hooks: bool,
    /// A structural batch unwound part way (a hook panicked and a caller caught it): the
    /// state may be half-applied, so it refuses further structure, ticks, checkpoints and
    /// same-world reloads. `restore_checkpoint` or switching content replaces it.
    poisoned: bool,
    /// Entities dynamically disabled via `core.set_enabled` (preserved across `sync_scenes`).
    pub disabled_entities: BTreeSet<String>,
    control_suppression: Vec<u8>,
    /// Optional explicit scene active flags (used by snapshot/script overrides even without
    /// `behavior.program`). `None` falls back to `gameplay.active` or authored `scene.active`.
    pub scene_active_override: Option<Vec<bool>>,
    pub tick: u64,
    /// SplitMix64 state. Seeded from the `core.rng` resource; checkpointed with the tick.
    pub rng: u64,
}

/// Per-entity controls that a native runtime system can suppress independently.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ControlFlags(u8);

impl ControlFlags {
    pub const MOVE: Self = Self(1 << 0);
    pub const TARGETABLE: Self = Self(1 << 1);
    pub const LOOK_AT: Self = Self(1 << 2);
    pub const GROUND_IK: Self = Self(1 << 3);

    pub const fn empty() -> Self {
        Self(0)
    }

    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }

    pub const fn contains(self, flags: Self) -> bool {
        self.0 & flags.0 == flags.0
    }

    pub(crate) fn from_bits(bits: u8) -> Result<Self> {
        let all = Self::MOVE | Self::TARGETABLE | Self::LOOK_AT | Self::GROUND_IK;
        ensure!(
            bits & !all.0 == 0,
            "invalid control suppression bits {bits}"
        );
        Ok(Self(bits))
    }
}

impl std::ops::BitOr for ControlFlags {
    type Output = Self;

    fn bitor(self, rhs: Self) -> Self {
        Self(self.0 | rhs.0)
    }
}

impl std::ops::BitAnd for ControlFlags {
    type Output = Self;

    fn bitand(self, rhs: Self) -> Self {
        Self(self.0 & rhs.0)
    }
}
pub const DEFAULT_SEED: u64 = 0x5EED_A110_C0DE_0001;
#[derive(Clone, Copy, Debug, Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RngSettings {
    pub seed: u64,
}
impl RuntimeState {
    /// A copy of this state (the event delivery's staging copy). Engine-internal on purpose:
    /// see the type.
    pub(crate) fn duplicate(&self) -> Self {
        Self {
            registry: self.registry.clone(),
            gameplay: self.gameplay.clone(),
            revision: self.revision,
            compiled: self.compiled.clone(),
            transforms: self.transforms.clone(),
            columns: self.columns.clone(),
            ids: self.ids.clone(),
            next_generation: self.next_generation,
            animation_cues: self.animation_cues.clone(),
            audio: self.audio.clone(),
            queued_calls: self.queued_calls.clone(),
            queued_settings: self.queued_settings.clone(),
            queued_call_count: self.queued_call_count,
            queued_call_stats: self.queued_call_stats.clone(),
            events: self.events.clone(),
            contexts: self.contexts.clone(),
            extensions: self.extensions.clone(),
            slot_hooks: self.slot_hooks.clone(),
            free_slots: self.free_slots.clone(),
            structure: self.structure,
            despawn_hooks: self.despawn_hooks,
            poisoned: self.poisoned,
            disabled_entities: self.disabled_entities.clone(),
            control_suppression: self.control_suppression.clone(),
            scene_active_override: self.scene_active_override.clone(),
            tick: self.tick,
            rng: self.rng,
        }
    }
    /// The state of extension `key` if this world has it and it is a `T`.
    pub fn extension<T: 'static>(&self, key: &str) -> Option<&T> {
        self.extensions.get(key)
    }
    pub fn extension_mut<T: 'static>(&mut self, key: &str) -> Option<&mut T> {
        self.extensions.get_mut(key)
    }
    /// Runs `f` with extension `key`'s state and the rest of the runtime state (the slot
    /// is empty while `f` runs). `None` if the world has no such extension of type `T`.
    pub fn with_extension<T: 'static, R>(
        &mut self,
        key: &str,
        f: impl FnOnce(&mut T, &mut RuntimeState) -> R,
    ) -> Option<R> {
        // A marker stays in the slot meanwhile: spawning or despawning is refused (the
        // extension's slot hooks could not run).
        static LOANS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let token = LOANS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let slot = self.extensions.lend(key, token)?;
        // The value goes back when the loan ends, also when `f` panics and a caller catches
        // the unwind (Codex review round 16): the state is never left without it.
        struct Loan<'a> {
            state: &'a mut RuntimeState,
            key: &'a str,
            token: u64,
            slot: Option<Box<dyn crate::extension::ExtensionState>>,
        }
        impl Drop for Loan<'_> {
            fn drop(&mut self) {
                if let Some(slot) = self.slot.take() {
                    self.state.extensions.give_back(self.key, self.token, slot);
                }
            }
        }
        let loan = &mut Loan {
            state: self,
            key,
            token,
            slot: Some(slot),
        };
        let value = loan.slot.as_mut()?.as_any_mut().downcast_mut::<T>()?;
        Some(f(value, loan.state))
    }
    /// Whether this world has extension `key` (whatever its type).
    pub fn has_extension(&self, key: &str) -> bool {
        self.extensions.contains(key)
    }
    /// Sets or clears the explicit scene list. The last ID in each exclusive group wins.
    pub fn set_active_scenes(&mut self, ids: Option<&[String]>) -> Result<()> {
        self.update_active_scenes(ids, true)
    }

    fn update_active_scenes(&mut self, ids: Option<&[String]>, strict: bool) -> Result<()> {
        if let Some(ids) = ids {
            let scenes = &self.compiled.source.scenes;
            let mut flags = vec![false; scenes.len()];
            for id in ids {
                let Some(pos) = scenes.iter().position(|s| &s.id == id) else {
                    ensure!(!strict, "unknown scene {id}");
                    continue;
                };
                if let Some(group) = &scenes[pos].exclusive_group {
                    for (i, other) in scenes.iter().enumerate() {
                        if other.exclusive_group.as_ref() == Some(group) {
                            flags[i] = false;
                        }
                    }
                }
                flags[pos] = true;
            }
            if let Some(g) = &mut self.gameplay {
                g.active = flags.clone();
            }
            self.scene_active_override = Some(flags);
        } else {
            self.scene_active_override = None;
        }
        self.sync_scenes();
        Ok(())
    }

    /// Disables an entity or clears its individual disable override.
    pub fn set_entity_enabled(&mut self, entity: &str, enabled: bool) -> Result<()> {
        let &slot = self
            .compiled
            .indices
            .get(entity)
            .with_context(|| format!("unknown entity {entity}"))?;
        self.compiled.enabled[slot] = enabled;
        if enabled {
            self.disabled_entities.remove(entity);
            self.sync_scenes();
        } else {
            self.disabled_entities.insert(entity.to_owned());
        }
        Ok(())
    }

    /// Sets or clears the requested bits without affecting the entity's other controls.
    pub fn set_control_suppressed(
        &mut self,
        entity: &str,
        flags: ControlFlags,
        suppressed: bool,
    ) -> Result<()> {
        let &slot = self
            .compiled
            .indices
            .get(entity)
            .with_context(|| format!("unknown entity {entity}"))?;
        let bits = &mut self.control_suppression[slot];
        if suppressed {
            *bits |= flags.0;
        } else {
            *bits &= !flags.0;
        }
        Ok(())
    }

    /// Current suppression bits. An unknown entity has no suppressed controls.
    pub fn control_suppressed(&self, entity: &str) -> ControlFlags {
        self.compiled
            .indices
            .get(entity)
            .map_or(ControlFlags::empty(), |&slot| {
                self.control_suppressed_at(slot)
            })
    }

    pub(crate) fn control_suppressed_at(&self, slot: usize) -> ControlFlags {
        ControlFlags(self.control_suppression[slot])
    }

    pub(crate) fn suppressed_controls(&self) -> impl Iterator<Item = (&str, u8)> {
        self.compiled
            .entities
            .iter()
            .zip(&self.control_suppression)
            .filter(|(_, bits)| **bits != 0)
            .map(|(entity, &bits)| (entity.id.as_str(), bits))
    }

    /// Emits a prepared one-shot cue at the current tick.
    pub fn emit_audio(&mut self, cue: &str) -> Result<()> {
        self.emit_audio_at(cue, self.tick)
    }

    /// Emits a cue with the source event's fixed tick. Use the current tick for events that
    /// are not stamped by their producer. The source tick may be at or before the current tick.
    pub fn emit_audio_at(&mut self, cue: &str, tick: u64) -> Result<()> {
        ensure!(tick <= self.tick, "audio event tick is in the future");
        ensure!(
            self.audio.waves.contains_key(cue),
            "unknown audio cue {cue}"
        );
        self.audio.emit(tick, cue);
        Ok(())
    }
    /// The cue IDs prepared by `audio.events` for this world.
    pub fn audio_cues(&self) -> impl Iterator<Item = &str> {
        self.audio.waves.keys().map(String::as_str)
    }
    /// Enqueues a capability action for the end of the step or top-level command.
    /// Argument validation runs when the action is dispatched.
    pub fn queue_call(&mut self, capability: &str, action: &str, args: Value) -> Result<()> {
        // Work queued on a poisoned state would never run (Codex review round 20).
        ensure!(
            !self.poisoned,
            "a structural batch unwound part way (restore a checkpoint or switch content)"
        );
        ensure!(
            self.compiled.source.capabilities.contains_key(capability),
            "capability {capability} not enabled in this world"
        );
        let id = format!("{capability}.{action}");
        ensure!(
            self.registry
                .actions
                .get(&id)
                .is_some_and(|descriptor| descriptor.capability == capability),
            Diagnostic::error("unknown_action", "/command/action", &id)
        );
        ensure!(self.queued_call_count < MAX_PLUGIN_CALLS, "call queue full");
        self.queued_calls.push_back(RuntimeCommand::Call {
            capability: capability.to_owned(),
            action: action.to_owned(),
            args,
        });
        self.queued_call_count += 1;
        Ok(())
    }
    /// Changes a setting of the player (`axiom_core::settings`) at the end of the step or top-level
    /// command, as the `setting` command does; of several values for one key the last counts.
    /// Settings are not simulation state: they are not in checkpoints, and no simulation may
    /// depend on them. What a system asks for while its world is built is a default: it is
    /// dropped when the player has a settings file, or when the world is rebuilt (load, content
    /// reload, editor Play), where the settings of the player are in effect already.
    pub fn queue_setting(&mut self, key: &str, value: Value) -> Result<()> {
        // Work queued on a poisoned state would never run.
        ensure!(
            !self.poisoned,
            "a structural batch unwound part way (restore a checkpoint or switch content)"
        );
        axiom_core::settings::PlayerSettings::default().set(key, &value)?;
        self.queued_settings.insert(key.to_owned(), value);
        Ok(())
    }
    /// Deterministic per-world random stream. Systems must draw only inside fixed steps.
    pub fn random_u64(&mut self) -> u64 {
        self.rng = self.rng.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.rng;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
    /// Uniform in [0, 1).
    pub fn random_f32(&mut self) -> f32 {
        (self.random_u64() >> 40) as f32 / (1u64 << 24) as f32
    }
    /// Spawns a copy of `template` as `id` at `position` (a one-operation structural batch).
    pub fn spawn(
        &mut self,
        template: &CompiledEntity,
        id: String,
        position: [f32; 3],
    ) -> Result<RuntimeEntityId> {
        let [spawned] = self.apply_structure(&[StructuralOp::Spawn {
            template,
            id,
            position,
        }])?[..] else {
            unreachable!("one operation, one result")
        };
        Ok(spawned.expect("a spawn returns its handle"))
    }
    /// Removes a runtime-spawned entity (a one-operation structural batch). Its handle and ID
    /// stop resolving at once; the slot keeps no ID, tags, components, typed-column rows or
    /// plugin state, stays disabled until a later spawn reuses it, and that spawn gets a new
    /// generation, so the stale handle never reaches the new entity. Authored entities are
    /// refused (disable them, or remove them from the content), as are entities others are
    /// parented to (no cascade: despawn the children first, or in the same batch).
    pub fn despawn(&mut self, handle: RuntimeEntityId) -> Result<()> {
        self.apply_structure(&[StructuralOp::Despawn(handle)])
            .map(drop)
    }
    /// Applies structural changes atomically (engine separation M4, LIFE-02): every operation
    /// is validated against the batch as a whole (handles, IDs, budgets, component values)
    /// before the first one is applied, so a refused batch changes nothing. Despawns apply
    /// before spawns (a batch may free a slot or an ID and reuse it). Returns, per operation,
    /// the handle of the entity a spawn created. Never creates an authoring revision.
    pub fn apply_structure(
        &mut self,
        ops: &[StructuralOp<'_>],
    ) -> Result<Vec<Option<RuntimeEntityId>>> {
        ensure!(
            !self.poisoned,
            "structural changes are refused: an earlier structural batch unwound part way (restore a checkpoint)"
        );
        // A hook that panics leaves the batch half-applied; if a caller catches the unwind,
        // the state says so instead of passing for consistent (Codex review round 17).
        struct Batch<'a> {
            state: &'a mut RuntimeState,
            done: bool,
        }
        impl Drop for Batch<'_> {
            fn drop(&mut self) {
                if !self.done {
                    self.state.poisoned = true;
                    self.state.despawn_hooks = false;
                }
            }
        }
        let batch = &mut Batch {
            state: self,
            done: false,
        };
        let result = batch.state.apply_structure_unguarded(ops);
        batch.done = true;
        // A nested batch (from one of this batch's hooks) unwound part way and its panic was
        // caught: this batch is not complete either.
        ensure!(
            !batch.state.poisoned,
            "a structural batch unwound part way (restore a checkpoint or switch content)"
        );
        result
    }
    /// Whether a structural batch unwound part way on this state (see `apply_structure`).
    pub fn poisoned(&self) -> bool {
        self.poisoned
    }
    #[cfg(test)]
    pub(crate) fn poison_for_test(&mut self) {
        self.poisoned = true;
    }
    fn apply_structure_unguarded(
        &mut self,
        ops: &[StructuralOp<'_>],
    ) -> Result<Vec<Option<RuntimeEntityId>>> {
        if let Some(key) = self.extensions.lent() {
            anyhow::bail!(
                "spawn and despawn are refused while extension {key} is lent out (with_extension): its slot hooks would not run"
            );
        }
        ensure!(
            !self.despawn_hooks,
            "spawn and despawn are refused inside a despawn hook: the running batch validated its slots"
        );
        ensure!(
            ops.len() <= MAX_STRUCTURAL_OPS,
            "structural batch too large ({} > {MAX_STRUCTURAL_OPS})",
            ops.len()
        );
        let authored = self.compiled.source.entities.len();
        let mut freed = BTreeSet::new();
        let mut retiring = Vec::new();
        for op in ops {
            if let StructuralOp::Despawn(handle) = op {
                let slot = self
                    .resolve(*handle)
                    .context("stale or unknown entity handle")?;
                retiring.push(slot);
                let id = &self.compiled.entities[slot].id;
                ensure!(
                    slot >= authored,
                    "{id} is authored content; disable it or remove it from the content instead of despawning it"
                );
                ensure!(freed.insert(slot), "{id} is despawned twice in one batch");
            }
        }
        for (child, parent) in self.compiled.parents.iter().enumerate() {
            if let Some(parent) = parent.filter(|p| freed.contains(p)) {
                ensure!(
                    freed.contains(&child),
                    "{} has children; despawn them first or in the same batch",
                    self.compiled.entities[parent].id
                );
            }
        }
        let parts = |e: &CompiledEntity| e.mesh.as_ref().map_or(0, |m| m.parts.len());
        let active = |e: &CompiledEntity| usize::from(e.camera.as_ref().is_some_and(|c| c.active));
        let mut instances: usize = self.compiled.entities.iter().map(parts).sum::<usize>()
            - freed
                .iter()
                .map(|&s| parts(&self.compiled.entities[s]))
                .sum::<usize>();
        let mut cameras: usize = self.compiled.entities.iter().map(active).sum::<usize>()
            - freed
                .iter()
                .map(|&s| active(&self.compiled.entities[s]))
                .sum::<usize>();
        let mut ids = BTreeSet::new();
        let mut spawns = 0usize;
        for op in ops {
            let StructuralOp::Spawn {
                template,
                id,
                position,
            } = op
            else {
                continue;
            };
            valid_id(id)?;
            let taken = self
                .compiled
                .indices
                .get(id)
                .is_some_and(|slot| !freed.contains(slot));
            ensure!(
                !taken && ids.insert(id.as_str()),
                "runtime entity ID {id} is already in use"
            );
            ensure!(
                position.iter().all(|p| p.is_finite()),
                "non-finite spawn position"
            );
            if let Some(t) = &template.transform {
                let mut t = t.clone();
                t.position = *position;
                t.validate()?;
            }
            for (name, schema) in &self.compiled.source.component_schemas {
                if let Some(value) = template.components.get(name) {
                    ComponentTable::new(schema).push(0, schema, value, &self.compiled.indices)?;
                }
            }
            spawns += 1;
            instances += parts(template);
            cameras += active(template);
        }
        let room =
            self.free_slots.len() + freed.len() + MAX_ENTITIES.saturating_sub(self.compiled.len());
        ensure!(spawns <= room, "runtime entity population budget exceeded");
        ensure!(
            instances <= MAX_INSTANCES,
            "runtime instance budget exceeded"
        );
        ensure!(cameras <= MAX_CAMERAS, "runtime camera budget exceeded");
        // Validated: from here on nothing is refused.
        self.despawn_hooks = true;
        for slot in retiring {
            self.retire(slot);
        }
        self.despawn_hooks = false;
        // Every spawned ID is indexed at the slot it will take before any row is filled, so a
        // typed reference (authored or a schema default) to an entity spawned later in the
        // same batch resolves: the result does not depend on the order of the operations.
        let mut free = self.free_slots.clone();
        let mut next = self.compiled.len();
        for op in ops {
            if let StructuralOp::Spawn { id, .. } = op {
                let slot = free.pop().unwrap_or_else(|| {
                    next += 1;
                    next - 1
                });
                self.compiled.indices.insert(id.clone(), slot);
            }
        }
        let mut out = Vec::with_capacity(ops.len());
        for op in ops {
            out.push(match op {
                StructuralOp::Despawn(_) => None,
                StructuralOp::Spawn {
                    template,
                    id,
                    position,
                } => Some(self.place(template, id.clone(), *position)?),
            });
        }
        // Plugin-owned per-slot state (e.g. health) follows the entities, once the whole batch
        // is in place (a hook may look at an entity spawned later in the batch).
        for handle in out.iter().flatten() {
            for hooks in self.slot_hooks.clone() {
                // An earlier hook despawned this entity (its slot may hold a replacement).
                if self.ids.get(handle.slot as usize) != Some(handle) {
                    break;
                }
                if let Some(spawned) = hooks.spawned {
                    spawned(self, handle.slot as usize);
                }
            }
        }
        Ok(out)
    }
    /// Fills a free slot (or a new one) with a validated spawn; `apply_structure` already
    /// indexed its ID at this slot and runs the slot hooks afterwards.
    fn place(
        &mut self,
        template: &CompiledEntity,
        id: String,
        position: [f32; 3],
    ) -> Result<RuntimeEntityId> {
        let slot = self.free_slots.pop().unwrap_or(self.compiled.len());
        let fresh = slot == self.compiled.len();
        debug_assert_eq!(self.compiled.indices.get(&id), Some(&slot));
        for (name, schema) in &self.compiled.source.component_schemas {
            if let Some(value) = template.components.get(name) {
                self.columns
                    .entry(name.clone())
                    .or_insert_with(|| ComponentTable::new(schema))
                    .push(slot, schema, value, &self.compiled.indices)?;
            }
        }
        let mut entity = template.clone();
        entity.id = id;
        if let Some(t) = &mut entity.transform {
            t.position = position;
            entity
                .components
                .insert("core.transform".into(), serde_json::to_value(&*t)?);
        }
        let runtime_id = RuntimeEntityId {
            slot: slot as u32,
            generation: self.next_generation,
        };
        self.next_generation += 1;
        self.structure += 1;
        if fresh {
            self.transforms.push(entity.transform.clone());
            self.ids.push(runtime_id);
            // By name: the template may come from another compilation with other tag ids.
            self.compiled.tag_index.push(&entity.tags);
            self.compiled.entities.push(entity);
            self.compiled.parents.push(None);
            self.compiled.transform_order.push(slot);
            self.compiled.enabled.push(true);
            self.control_suppression.push(0);
        } else {
            self.transforms[slot] = entity.transform.clone();
            self.ids[slot] = runtime_id;
            self.compiled.tag_index.assign(slot, &entity.tags);
            self.compiled.entities[slot] = entity;
            self.compiled.enabled[slot] = true;
        }
        Ok(runtime_id)
    }
    /// Empties a validated despawn's slot and frees it for reuse.
    fn retire(&mut self, slot: usize) {
        let id = std::mem::take(&mut self.compiled.entities[slot].id);
        self.compiled.indices.remove(&id);
        self.disabled_entities.remove(&id);
        self.compiled.entities[slot] = CompiledEntity::default();
        self.compiled.tag_index.clear(slot);
        self.compiled.enabled[slot] = false;
        self.transforms[slot] = None;
        self.control_suppression[slot] = 0;
        self.ids[slot].generation = self.next_generation;
        self.next_generation += 1;
        self.structure += 1;
        for table in self.columns.values_mut() {
            table.remove_slot(slot);
        }
        for hooks in self.slot_hooks.clone() {
            if let Some(despawned) = hooks.despawned {
                despawned(self, slot);
            }
        }
        self.free_slots.push(slot);
    }
    /// Whether `slot` is free: its entity was despawned and no spawn reused it yet.
    pub fn is_retired(&self, slot: usize) -> bool {
        self.compiled.entities[slot].id.is_empty()
    }
    /// Live entities (slots minus free ones).
    pub fn live_entities(&self) -> usize {
        self.compiled.len() - self.free_slots.len()
    }
    /// Changes whenever an entity is spawned or despawned (see `SlotTracker`).
    pub fn structure(&self) -> u64 {
        self.structure
    }
    /// Entity handles start at generation `first_generation` (1 for a new runtime).
    fn new(compiled: CompiledWorld, registry: Registry, first_generation: u64) -> Self {
        let events = crate::events::Events::new(&compiled.source);
        let rng = compiled
            .source
            .resource::<RngSettings>("core.rng")
            .map_or(DEFAULT_SEED, |r| r.seed);
        Self {
            rng,
            registry,
            gameplay: None,
            revision: 0,
            transforms: compiled
                .entities
                .iter()
                .map(|e| e.transform.clone())
                .collect(),
            columns: compiled.columns.clone(),
            ids: (0..compiled.len())
                .map(|i| RuntimeEntityId {
                    slot: i as u32,
                    generation: first_generation,
                })
                .collect(),
            next_generation: first_generation + 1,
            animation_cues: Default::default(),
            audio: Default::default(),
            queued_calls: VecDeque::new(),
            queued_settings: BTreeMap::new(),
            queued_call_count: 0,
            queued_call_stats: QueuedCallStats::default(),
            events,
            contexts: None,
            extensions: Default::default(),
            slot_hooks: Vec::new(),
            free_slots: Vec::new(),
            structure: 0,
            despawn_hooks: false,
            poisoned: false,
            disabled_entities: BTreeSet::new(),
            control_suppression: vec![0; compiled.len()],
            scene_active_override: None,
            compiled,
            tick: 0,
        }
    }
    /// The slot of a live entity. A free slot resolves to nothing even through the handle
    /// `ids[slot]` shows for it (its generation is bumped on despawn so trackers notice).
    /// A handle kept across a hot reload whose entity moved to another slot (content above it
    /// changed) still resolves: handles are unique, so a miss at `id.slot` falls back to a
    /// search, as every lookup did before slots were reused.
    pub fn resolve(&self, id: RuntimeEntityId) -> Option<usize> {
        let live = |slot: usize| self.ids.get(slot) == Some(&id) && !self.is_retired(slot);
        let slot = id.slot as usize;
        if live(slot) {
            return Some(slot);
        }
        self.ids.iter().position(|&v| v == id).filter(|&s| live(s))
    }
    pub fn matrices(&self) -> Vec<Mat4> {
        compose_matrices(&self.compiled, self.transforms.len(), |i| {
            self.transforms[i]
                .as_ref()
                .map_or(Mat4::IDENTITY, Transform::matrix)
        })
    }
    /// The IDs of entities carrying this tag, including disabled entities, in slot order.
    pub fn entities_tagged(&self, tag: &str) -> impl Iterator<Item = &str> {
        let tags = &self.compiled.tag_index;
        tags.id(tag).into_iter().flat_map(move |id| {
            self.compiled
                .entities
                .iter()
                .enumerate()
                .filter_map(move |(slot, entity)| tags.has(slot, id).then_some(entity.id.as_str()))
        })
    }
    /// Queries enabled `render.mesh` parts by semantic tag using live runtime transforms,
    /// returning each part's world AABB and `top_anchor` (e.g. furniture surface height).
    pub fn tagged_parts(&self, tag: Option<&str>) -> Vec<axiom_core::TaggedPart> {
        let matrices = self.matrices();
        self.compiled
            .tagged_parts_with_matrices(&matrices, tag, true)
    }
    pub fn set_position(&mut self, id: &str, p: [f32; 3]) {
        if let Some(&i) = self.compiled.indices.get(id) {
            if let Some(t) = &mut self.transforms[i] {
                t.position = p;
            }
        }
    }
    pub fn validate(&self) -> Result<()> {
        ensure!(
            !self.poisoned,
            "a structural batch unwound part way (restore a checkpoint or switch content)"
        );
        if let Some(g) = &self.gameplay {
            ensure!(g.fault.is_none(), "gameplay fault: {:?}", g.fault);
        }
        for t in self.transforms.iter().flatten() {
            t.validate()?;
        }
        ensure!(
            self.compiled.tag_index.slots() == self.compiled.len(),
            "tag index covers {} of {} entity slots",
            self.compiled.tag_index.slots(),
            self.compiled.len()
        );
        Ok(())
    }
    pub fn active_scene_flags(&self) -> Vec<bool> {
        if let Some(ov) = &self.scene_active_override {
            return ov.clone();
        }
        if let Some(g) = &self.gameplay {
            return g.active.clone();
        }
        self.compiled
            .source
            .scenes
            .iter()
            .map(|s| s.active)
            .collect()
    }
    /// Active scenes as a bit mask (bit i = scene i; worlds have at most 128 scenes), from the
    /// same flags as [`Self::active_scene_flags`] without allocating: cheap enough for systems
    /// to poll every fixed step.
    pub fn scene_mask(&self) -> u128 {
        let flags = self
            .scene_active_override
            .as_deref()
            .or_else(|| self.gameplay.as_ref().map(|g| g.active.as_slice()));
        self.compiled
            .source
            .scenes
            .iter()
            .enumerate()
            .take(128)
            .fold(0, |mask, (i, scene)| {
                let active = flags
                    .and_then(|flags| flags.get(i))
                    .copied()
                    .unwrap_or(scene.active);
                mask | (u128::from(active) << i)
            })
    }
    pub fn sync_scenes(&mut self) {
        let flags = if let Some(ov) = &self.scene_active_override {
            Some(ov.clone())
        } else {
            self.gameplay.as_ref().map(|g| g.active.clone())
        };
        if let Some(active_flags) = flags {
            self.compiled.enabled.fill(true);
            let mut membership = vec![false; self.compiled.len()];
            for scene in &self.compiled.source.scenes {
                for id in &scene.entities {
                    membership[self.compiled.indices[id]] = true;
                }
            }
            for (i, member) in membership.iter().enumerate() {
                if *member {
                    self.compiled.enabled[i] = false;
                }
            }
            for (scene, active) in self.compiled.source.scenes.iter().zip(&active_flags) {
                if *active {
                    for id in &scene.entities {
                        self.compiled.enabled[self.compiled.indices[id]] = true;
                    }
                }
            }
            for id in &self.disabled_entities {
                if let Some(&i) = self.compiled.indices.get(id) {
                    self.compiled.enabled[i] = false;
                }
            }
            for (slot, e) in self.compiled.entities.iter().enumerate() {
                if e.id.is_empty() {
                    self.compiled.enabled[slot] = false;
                }
            }
        }
    }
}
/// `Send` so a replacement runtime can be built on a worker thread and swapped in.
pub trait RuntimeSystem: Any + Send {
    fn validate(&self, _state: &RuntimeState) -> Result<()> {
        Ok(())
    }
    fn command(
        &mut self,
        _state: &mut RuntimeState,
        _capability: &str,
        _action: &str,
        _args: &Value,
    ) -> Option<Result<Value>> {
        None
    }
    /// Whether `command` would succeed now, without changing anything (`Some` from the
    /// system that handles the action). A `batch` checks every item before applying any;
    /// systems without this hook are checked only against the action's argument schema.
    fn check_command(
        &self,
        _state: &RuntimeState,
        _capability: &str,
        _action: &str,
        _args: &Value,
    ) -> Option<Result<()>> {
        None
    }
    fn screen_pointer(
        &mut self,
        _state: &mut RuntimeState,
        _pointer: &ScreenPointer,
    ) -> Result<()> {
        Ok(())
    }
    /// Whether `screen_pointer` can change this system's simulation (only then are pointer
    /// events recorded into scenarios).
    fn uses_screen_pointer(&self) -> bool {
        false
    }
    fn checkpoint_supported(&self) -> bool {
        false
    }
    /// Whether the current state can be saved now (a supported system may still hold
    /// transient state that checkpoints do not carry).
    fn checkpoint_ready(&self) -> Result<()> {
        Ok(())
    }
    /// Simulation state this system stores in checkpoints (`Checkpoint.systems`), if any.
    fn save_state(&self, _state: &RuntimeState) -> Option<Result<Value>> {
        None
    }
    /// Version of the form `save_state` writes (`Checkpoint.system_versions`). Bump it when
    /// that form changes, and convert the older forms in `migrate_state`.
    fn state_version(&self) -> u32 {
        1
    }
    /// Converts state saved by an older `state_version` into the current form (refused by
    /// default: nothing is loaded half-understood).
    fn migrate_state(&self, version: u32, _saved: &Value) -> Result<Value> {
        anyhow::bail!(
            "saved state version {version} cannot be read (current {})",
            self.state_version()
        )
    }
    /// Restores what `save_state` stored, into this freshly built system (before `restored`).
    fn load_state(&mut self, _state: &mut RuntimeState, _value: &Value) -> Result<()> {
        anyhow::bail!("this system stores no checkpoint state")
    }
    /// A checkpoint was just loaded into this freshly built system's runtime.
    fn restored(&mut self, _state: &RuntimeState) {}
    fn as_any(&self) -> &dyn Any;
    fn as_any_mut(&mut self) -> Option<&mut dyn Any> {
        None
    }
    fn step(&mut self, state: &mut RuntimeState, input: &ActionMap);
    fn finish_step(&mut self, _state: &mut RuntimeState) {}
    /// Once, after every system of a built world exists (before its first tick), in
    /// schedule order. Contribute static data to extensions here.
    fn world_ready(&mut self, _state: &mut RuntimeState) -> Result<()> {
        Ok(())
    }
    /// Every tick before any `step` (after the extensions' own begin hooks), in schedule
    /// order; also when a world is built or adopted. Contribute per-tick snapshots here.
    fn begin_tick(&mut self, _state: &mut RuntimeState) {}
    /// Every tick after every system's `step`.
    fn resolve_tick(&mut self, _state: &mut RuntimeState) {}
    /// Every tick after every system's `resolve_tick` (and before event delivery).
    fn commit_tick(&mut self, _state: &mut RuntimeState) {}
    fn input_lost(&mut self) {}
    /// Delivers this system's share of a pending cross-package event batch. Delivery is a
    /// transaction over `state` only: every consumer works on one staging copy, which is
    /// committed when all of them succeed and discarded when one fails (the batch stays
    /// pending). The system itself is therefore read-only here (`&self`): private state
    /// changed by a handler could not be rolled back, and a retried batch would apply it
    /// twice. Keep event-driven state in `state` (columns, gameplay) instead.
    fn receive_events(
        &self,
        _state: &mut RuntimeState,
        events: &[crate::events::Envelope],
    ) -> Result<()> {
        ensure!(
            events.is_empty(),
            "native system does not support event consumption"
        );
        Ok(())
    }
    fn transfer(
        &mut self,
        _old: &dyn RuntimeSystem,
        _previous: &RuntimeState,
        _next: &mut RuntimeState,
    ) -> Result<()> {
        Ok(())
    }
    /// Once before each drawn frame, after its fixed steps, also while the game waits: for work
    /// that only the picture needs (which lamps to show, what a camera sees), however many
    /// steps the frame had. `seconds` since the last one. What it leaves in `self` is for
    /// [`Self::extract`]: a replay draws other frames, so `step` and `save_state` must not
    /// read it.
    fn before_frame(&mut self, _state: &RuntimeState, _seconds: f32) {}
    /// Adds what this system draws. A camera belongs where the step put it: static meshes were
    /// left out by where the cameras were before any system extracted, for the picture and for
    /// the reflection probes near it, so a cut made here shows places with holes.
    fn extract(&self, _state: &RuntimeState, _frame: &mut RenderFrame) {}
    /// The system's HUD: what it shows, for the host to draw. The simulation trait names no UI
    /// backend.
    fn hud(&self) -> Option<&dyn crate::plugin_hud::Hud> {
        None
    }
    fn pointer(&mut self, _dx: f32, _dy: f32) {}
    /// Use a middle-button drag for relative pointer input in the host.
    fn pointer_drag(&self) -> bool {
        false
    }
    fn pointer_allowed(&self) -> bool {
        true
    }
    fn metrics(&self) -> BTreeMap<String, Value> {
        BTreeMap::new()
    }
}
pub type SystemFactory = fn(&mut RuntimeState) -> Result<Box<dyn RuntimeSystem>>;
/// Scenario recordings keep `Move` events only while the primary button is held (a drag),
/// and only the last of consecutive moves between two fixed steps: a system must treat a run
/// of moves as "the cursor is now here" (last wins) and must not change simulated state on
/// a move without a drag.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PointerKind {
    Move,
    PrimaryDown,
    PrimaryUp,
    SecondaryDown,
}
#[derive(Clone, Copy, Debug)]
pub struct ScreenPointer {
    pub kind: PointerKind,
    pub screen: [f32; 2],
    pub origin: [f32; 3],
    pub direction: [f32; 3],
    pub additive: bool,
}
struct MotionSystem;
impl RuntimeSystem for MotionSystem {
    fn checkpoint_supported(&self) -> bool {
        true
    }
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn step(&mut self, state: &mut RuntimeState, _input: &ActionMap) {
        for (i, e) in state.compiled.entities.iter().enumerate() {
            if !state.compiled.enabled[i] {
                continue;
            }
            if let (Some(m), Some(t)) = (&e.motion, &mut state.transforms[i]) {
                t.position = (Vec3::from_array(t.position)
                    + Vec3::from_array(m.velocity) * FIXED_DT)
                    .to_array();
                t.rotation =
                    (Quat::from_scaled_axis(Vec3::from_array(m.angular_velocity) * FIXED_DT)
                        * Quat::from_array(t.rotation))
                    .normalize()
                    .to_array();
            }
        }
    }
}
/// Most structural operations in one `RuntimeState::apply_structure` batch.
pub const MAX_STRUCTURAL_OPS: usize = 4096;
/// One structural change of a `RuntimeState::apply_structure` batch.
pub enum StructuralOp<'a> {
    Spawn {
        template: &'a CompiledEntity,
        id: String,
        position: [f32; 3],
    },
    Despawn(RuntimeEntityId),
}
/// Follows entity slots for a system that keeps per-slot state: reports slots whose entity
/// changed (spawned, despawned, or despawned and reused) since the last `update`, in slot
/// order. Constant time while nothing was spawned or despawned.
#[derive(Clone, Debug, Default)]
pub struct SlotTracker {
    generations: Vec<u64>,
    structure: u64,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SlotChange {
    /// The entity the slot held is gone (forget it); a `Spawned` for the same slot may follow.
    Despawned(usize),
    /// A new entity holds the slot.
    Spawned(usize),
}
impl SlotTracker {
    /// Every current slot counts as seen.
    pub fn new(state: &RuntimeState) -> Self {
        Self {
            generations: state.ids.iter().map(|id| id.generation).collect(),
            structure: state.structure,
        }
    }
    pub fn pending(&self, state: &RuntimeState) -> bool {
        self.structure != state.structure
    }
    /// Marks every change seen and returns the first newly spawned slot whose entity
    /// matches `pred` (systems that refuse spawned entities with their component).
    pub fn first_spawned(
        &mut self,
        state: &RuntimeState,
        pred: impl Fn(&CompiledEntity) -> bool,
    ) -> Option<usize> {
        let mut found = None;
        self.update(state, |change| {
            if let SlotChange::Spawned(slot) = change {
                if found.is_none() && pred(&state.compiled.entities[slot]) {
                    found = Some(slot);
                }
            }
        });
        found
    }
    /// Calls `f` for each change since the last update and marks it seen.
    pub fn update(&mut self, state: &RuntimeState, mut f: impl FnMut(SlotChange)) {
        if !self.pending(state) {
            return;
        }
        for (slot, id) in state.ids.iter().enumerate() {
            match self.generations.get(slot).copied() {
                Some(seen) if seen == id.generation => continue,
                Some(_) => {
                    f(SlotChange::Despawned(slot));
                    self.generations[slot] = id.generation;
                }
                None => self.generations.push(id.generation),
            }
            if !state.is_retired(slot) {
                f(SlotChange::Spawned(slot));
            }
        }
        self.structure = state.structure;
    }
}
/// An extension's spawn/despawn hooks, kept in the state so `spawn`/`despawn` reach them.
#[derive(Clone, Copy)]
pub(crate) struct SlotHooks {
    spawned: Option<crate::extension::ExtensionSlotHook>,
    despawned: Option<crate::extension::ExtensionSlotHook>,
}
#[derive(Clone)]
pub struct RuntimeRegistry {
    pub authoring: Registry,
    pub factories: BTreeMap<String, SystemFactory>,
    /// Ids of the plugins added with `try_with`, in order. A packaged game records the ids
    /// its content needs; a player built without one of them refuses to start.
    pub plugins: Vec<String>,
    /// Installed plugin versions by id (requirements are checked against these).
    pub plugin_versions: BTreeMap<String, String>,
    /// Declared runtime extensions by key (`crate::extension`).
    pub extensions: BTreeMap<String, crate::extension::ExtensionSpec>,
}
/// The `probe` of a `render.bake_probes` call.
fn named_probe(args: &Value) -> Result<Option<&str>> {
    let args = args
        .as_object()
        .context("render.bake_probes arguments must be an object")?;
    if let Some(key) = args.keys().find(|key| *key != "probe") {
        anyhow::bail!("render.bake_probes has no argument '{key}' (probe)");
    }
    args.get("probe")
        .map(|id| id.as_str().context("probe must be the ID of an entity"))
        .transpose()
}
fn plugins_topic() -> Value {
    serde_json::json!({
        "installed": {},
        "order": [],
        "rules": "Plugins are statically linked by the host (a game, player or editor build). Each has an id, a MAJOR.MINOR.PATCH version and optional requirements (same major, at least the minimum). Registration is atomic: a plugin may only add capabilities, schemas, actions, systems, topics, events and hooks; replacing or removing installed ones is refused. A world that names a capability no installed plugin provides is refused with missing_capability."
    })
}
/// A native extension: registers capabilities, schemas, actions, systems and factories.
/// Game crates compose plugins without editing `axiom-runtime`:
/// `axiom_runtime::standard_registry().with(MyPlugin)`.
pub trait Plugin {
    fn id(&self) -> &str;
    /// `MAJOR.MINOR.PATCH`; other plugins require a minimum version with the same major.
    fn version(&self) -> &str {
        "0.0.0"
    }
    /// Plugins that must already be installed (checked before `register` runs).
    fn requires(&self) -> Vec<PluginRequirement> {
        Vec::new()
    }
    fn register(&self, registry: &mut RuntimeRegistry);
}
/// "Plugin `plugin` is installed with the same major version and at least `min_version`".
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct PluginRequirement {
    pub plugin: String,
    pub min_version: String,
}
impl PluginRequirement {
    pub fn new(plugin: impl Into<String>, min_version: impl Into<String>) -> Self {
        Self {
            plugin: plugin.into(),
            min_version: min_version.into(),
        }
    }
}
/// `MAJOR.MINOR.PATCH` of decimal numbers (no pre-release or build suffix).
pub fn parse_plugin_version(text: &str) -> Option<[u64; 3]> {
    let mut parts = text.split('.').map(|p| {
        (!p.is_empty() && p.len() <= 9 && p.bytes().all(|b| b.is_ascii_digit()))
            .then(|| p.parse().ok())
            .flatten()
    });
    let version = [parts.next()??, parts.next()??, parts.next()??];
    parts.next().is_none().then_some(version)
}
/// Everything a plugin may add to a registry, by kind, for the duplicate/override checks
/// and for discovery. Values are compared by content; validator functions by address.
fn registry_entries(r: &RuntimeRegistry) -> BTreeMap<(&'static str, String), String> {
    fn descriptor(d: &TypeDescriptor) -> String {
        format!(
            "{}|{}|{:x}|{:x}",
            d.capability,
            d.schema,
            d.validate as usize,
            d.normalize.map_or(0, |f| f as usize)
        )
    }
    let a = &r.authoring;
    let mut out = BTreeMap::new();
    let mut put = |kind: &'static str, id: &str, value: String| {
        out.insert((kind, id.to_owned()), value);
    };
    for (id, v) in &a.capabilities {
        put("capability", id, v.to_string());
    }
    for (id, d) in &a.components {
        put("component", id, descriptor(d));
    }
    for (id, d) in &a.resources {
        put("resource", id, descriptor(d));
    }
    for (id, d) in &a.actions {
        put("action", id, descriptor(d));
    }
    for (id, d) in &a.systems {
        put("system", id, format!("{d:?}"));
    }
    for (id, f) in &r.factories {
        put("factory", id, format!("{:x}", *f as usize));
    }
    for (id, v) in &a.topics {
        // The plugin list itself is maintained by `try_add`.
        if id != PLUGINS_TOPIC {
            put("topic", id, v.to_string());
        }
    }
    for (id, e) in &a.native_events {
        put("event", id, format!("{e:?}"));
    }
    for id in &a.event_consumers {
        put("event_consumer", id, String::new());
    }
    for (id, f) in &a.resource_mergers {
        put("resource_merger", id, format!("{:x}", *f as usize));
    }
    for (id, f) in &a.migrations {
        put("migration", &id.to_string(), format!("{:x}", *f as usize));
    }
    for (id, system) in &a.movers {
        put("mover", id, system.clone());
    }
    for (id, spec) in &r.extensions {
        put("extension", id, spec.fingerprint());
    }
    out
}
/// Ordered hook lists a plugin may only append to: `(name, function addresses)`.
fn registry_hooks(a: &Registry) -> [(&'static str, Vec<usize>); 7] {
    [
        (
            "world validator",
            a.world_validators.iter().map(|f| *f as usize).collect(),
        ),
        (
            "strict world validator",
            a.strict_world_validators
                .iter()
                .map(|f| *f as usize)
                .collect(),
        ),
        (
            "write validator",
            a.write_validators.iter().map(|f| *f as usize).collect(),
        ),
        (
            "package resolver",
            a.package_resolvers.iter().map(|f| *f as usize).collect(),
        ),
        (
            "edit handler",
            a.edit_handlers.iter().map(|f| *f as usize).collect(),
        ),
        (
            "summary provider",
            a.summaries.iter().map(|f| *f as usize).collect(),
        ),
        (
            "verify warning",
            a.verify_warnings.iter().map(|f| *f as usize).collect(),
        ),
    ]
}
/// Discovery topic listing installed plugins: `{installed: {id: {version, requires,
/// provides: {kind: [ids]}}}, order: [ids]}` (`axiom discover plugins`).
pub const PLUGINS_TOPIC: &str = "plugins";
impl RuntimeRegistry {
    /// Adds a plugin, or changes nothing and returns why not. Refused: an invalid or
    /// duplicate id or version, a missing or incompatible required plugin, and any change
    /// to what is already installed — a capability version, a component, resource or action
    /// descriptor, a system descriptor or factory, a topic, a native event, a migration, a
    /// mover, or removing/reordering validators and other hooks. Plugins can only add.
    pub fn try_add(&mut self, plugin: impl Plugin) -> Result<()> {
        let id = plugin.id();
        ensure!(
            valid_plugin_id(id),
            "plugin id {id:?} must be 1-64 ASCII letters, digits, '-', '_' or '.'"
        );
        ensure!(
            !self.plugins.iter().any(|p| p == id),
            "plugin {id} is already installed"
        );
        let version = plugin.version();
        ensure!(
            parse_plugin_version(version).is_some(),
            "plugin {id} version {version:?} must be MAJOR.MINOR.PATCH"
        );
        let requires = plugin.requires();
        for need in &requires {
            let want = parse_plugin_version(&need.min_version).with_context(|| {
                format!(
                    "plugin {id} requires {} with invalid version {:?}",
                    need.plugin, need.min_version
                )
            })?;
            let installed = self.plugin_versions.get(&need.plugin).with_context(|| {
                format!(
                    "plugin {id} requires plugin {} {}, which is not installed",
                    need.plugin, need.min_version
                )
            })?;
            let have = parse_plugin_version(installed).expect("validated when installed");
            ensure!(
                have[0] == want[0] && have >= want,
                "plugin {id} requires plugin {} {}-compatible, installed {installed}",
                need.plugin,
                need.min_version
            );
        }
        let before = registry_entries(self);
        let hooks = registry_hooks(&self.authoring);
        let mut added = self.clone();
        plugin.register(&mut added);
        let after = registry_entries(&added);
        let mut provides: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
        for ((kind, key), value) in &before {
            match after.get(&(*kind, key.clone())) {
                None => anyhow::bail!("plugin {id} removes installed {kind} {key}"),
                Some(v) => ensure!(v == value, "plugin {id} replaces installed {kind} {key}"),
            }
        }
        for (kind, key) in after.keys() {
            if !before.contains_key(&(*kind, key.clone())) {
                let kind = match *kind {
                    "capability" => "capabilities",
                    "component" => "components",
                    "resource" => "resources",
                    "action" => "actions",
                    "system" => "systems",
                    "factory" => "factories",
                    "topic" => "topics",
                    "event" => "events",
                    "event_consumer" => "event_consumers",
                    "resource_merger" => "resource_mergers",
                    "migration" => "migrations",
                    "extension" => "extensions",
                    "mover" => "movers",
                    other => other,
                };
                provides.entry(kind).or_default().push(key);
            }
        }
        for ((name, old), (_, new)) in hooks.iter().zip(registry_hooks(&added.authoring)) {
            ensure!(
                new.starts_with(old),
                "plugin {id} removes or reorders an installed {name}"
            );
            if new.len() > old.len() {
                provides.entry("hooks").or_default().push(name)
            }
        }
        let entry = serde_json::json!({
            "version": version,
            "requires": requires,
            "provides": provides,
        });
        ensure!(
            added.authoring.topics.get(PLUGINS_TOPIC) == self.authoring.topics.get(PLUGINS_TOPIC),
            "plugin {id} may not register the discovery topic {PLUGINS_TOPIC} (the registry keeps it)"
        );
        let topic = added
            .authoring
            .topics
            .entry(PLUGINS_TOPIC.into())
            .or_insert_with(plugins_topic);
        topic["installed"][id] = entry;
        topic["order"]
            .as_array_mut()
            .expect("plugins topic order")
            .push(id.into());
        // Saved state envelopes name the plugin that owns each extension.
        for (key, spec) in &mut added.extensions {
            if !self.extensions.contains_key(key) {
                spec.owner = id.to_owned();
            }
        }
        added.plugins.push(id.to_owned());
        added
            .plugin_versions
            .insert(id.to_owned(), version.to_owned());
        *self = added;
        Ok(())
    }
    /// Consuming form of [`Self::try_add`].
    pub fn try_with(mut self, plugin: impl Plugin) -> Result<Self> {
        self.try_add(plugin)?;
        Ok(self)
    }
    /// `try_with` that panics on conflicts; convenient in `main`.
    pub fn with(self, plugin: impl Plugin) -> Self {
        self.try_with(plugin).unwrap_or_else(|e| panic!("{e:#}"))
    }
    /// The engine core alone: World IR, behavior.execute, motion.integrate and the core,
    /// camera, debug and render actions. No engine modules, no gameplay.
    pub fn core() -> Self {
        let mut authoring = Registry::core();
        authoring.resource(
            "runtime.bindings",
            "core",
            serde_json::json!({"events":"[{event: behavior.program event ID, calls: [up to 8 {kind:call, capability, action, args}]}]; calls run when the event fires (rules, choices, UI, input)"}),
            |v| serde_json::from_value::<EventBindings>(v.clone())?.validate(),
        );
        authoring.resource(
            "core.rng",
            "core",
            serde_json::json!({"seed":"u64; seeds the deterministic runtime random stream (SplitMix64)"}),
            |v| {
                serde_json::from_value::<RngSettings>(v.clone())?;
                Ok(())
            },
        );
        authoring.topics.insert(
            "plugin_services".into(),
            serde_json::json!({
                "type": "RuntimeState",
                "services": {
                    "play_animation": "Queue a clip with PlayOptions for an animation.player.",
                    "cancel_animation_play": "Remove a pending play for one entity without stopping the current clip.",
                    "pending_animation_plays": "Read pending plays in application order.",
                    "animation_clips": "List the clip durations for an animation.player.",
                    "animation_finished": "Check whether a player finished its current clip.",
                    "emit_audio": "Emit an audio.events cue at the current tick.",
                    "emit_audio_at": "Emit a cue stamped with a producer event tick at or before the current tick.",
                    "audio_cues": "Iterate the prepared audio cue IDs.",
                    "queue_call": "Queue an enabled capability action for the end of the step or top-level command.",
                    "queue_setting": "Change a player setting (quality, display, sound) at the end of the step or top-level command.",
                    "set_active_scenes": "Set or clear the explicit scene list; unknown scene IDs return an error.",
                    "set_entity_enabled": "Disable an entity or clear its disable override by ID.",
                    "set_control_suppressed": "Set or clear MOVE (1), TARGETABLE (2), LOOK_AT (4), or GROUND_IK (8) for an entity ID.",
                    "control_suppressed": "Read the current control flags; observe.metrics.control_suppressed lists nonzero bitmasks by entity ID.",
                    "entities_tagged": "Iterate entity IDs matching an entity tag.",
                    "tagged_parts": "Query tagged mesh parts with live world bounds and anchors.",
                    "random_u64": "Draw from the deterministic fixed-step random stream.",
                    "random_f32": "Draw a uniform value in [0, 1) from the same stream."
                }
            }),
        );
        authoring.action(
            "core.set_enabled",
            "core",
            serde_json::json!({"entity":"entity ID","enabled":"bool; false hides entity from rendering, interaction, FSM and nameplates"}),
            |v| {
                let o = v.as_object().context("core.set_enabled arguments must be an object")?;
                ensure!(
                    o.get("entity").and_then(Value::as_str).is_some(),
                    "core.set_enabled needs entity string"
                );
                ensure!(
                    o.get("enabled").and_then(Value::as_bool).is_some(),
                    "core.set_enabled needs enabled bool"
                );
                Ok(())
            },
        );
        authoring.action(
            "camera.override",
            "camera",
            serde_json::json!({"eye?":"[x,y,z] world camera position","target?":"[x,y,z] world look-at point","fov?":"vertical FOV degrees 10..150 (default 55)","near?":"near clip > 0 (default 0.05)","far?":"far clip > near (default 400)","clear?":"bool: clear override and restore normal game camera"}),
            |v| {
                let o = v
                    .as_object()
                    .context("camera.override arguments must be an object")?;
                if o.get("clear").and_then(Value::as_bool) == Some(true) {
                    return Ok(());
                }
                let vec3_ok = |key: &str| -> Result<[f32; 3]> {
                    let arr = o
                        .get(key)
                        .and_then(Value::as_array)
                        .with_context(|| format!("camera.override needs {key} [x,y,z]"))?;
                    ensure!(arr.len() == 3, "camera.override {key} must be 3 finite numbers");
                    let mut out = [0.0f32; 3];
                    for (i, n) in arr.iter().enumerate() {
                        let f = n.as_f64().context("camera.override coordinate must be a number")? as f32;
                        ensure!(
                            f.is_finite() && f.abs() <= 1e6,
                            "camera.override {key}[{i}] must be a finite f32 within +-1e6"
                        );
                        out[i] = f;
                    }
                    Ok(out)
                };
                let eye = vec3_ok("eye")?;
                let target = vec3_ok("target")?;
                let d2 = (eye[0] - target[0]).powi(2)
                    + (eye[1] - target[1]).powi(2)
                    + (eye[2] - target[2]).powi(2);
                ensure!(
                    d2.is_finite() && d2 > 1e-8,
                    "camera.override eye and target must be distinct"
                );
                if let Some(fov) = o.get("fov").or_else(|| o.get("fov_y_degrees")) {
                    let f = fov.as_f64().context("fov must be a number")? as f32;
                    ensure!(
                        f.is_finite() && (10.0..=150.0).contains(&f),
                        "fov must be finite in 10..=150"
                    );
                }
                let near = if let Some(n) = o.get("near") {
                    let f = n.as_f64().context("near must be a number")? as f32;
                    ensure!(
                        f.is_finite() && (0.005..=100.0).contains(&f),
                        "near must be finite in 0.005..=100"
                    );
                    f
                } else {
                    0.05
                };
                if let Some(far) = o.get("far") {
                    let f = far.as_f64().context("far must be a number")? as f32;
                    ensure!(
                        f.is_finite() && f > near + 0.1 && f <= 100_000.0,
                        "far must be finite in (near + 0.1)..=100000"
                    );
                }
                Ok(())
            },
        );
        authoring.action(
            "debug.overlay",
            "debug",
            serde_json::json!({"shading?":"lit|unlit|normals|uv_checker|wireframe","wireframe?":"bool shorthand for shading=wireframe","colliders?":"bool","lights?":"bool","zones?":"bool","walkable?":"bool","waypoints?":"bool","camera_trail?":"bool","probes?":"bool","clear?":"bool: reset all overlays"}),
            |v| {
                let o = v
                    .as_object()
                    .context("debug.overlay arguments must be an object")?;
                if let Some(s) = o.get("shading") {
                    let s = s.as_str().context("shading must be a string")?;
                    ensure!(
                        matches!(s, "lit" | "unlit" | "normals" | "uv_checker" | "wireframe"),
                        "invalid debug shading '{s}'"
                    );
                }
                Ok(())
            },
        );
        authoring.action(
            "render.set_environment",
            "render",
            serde_json::json!({"ambient?":"RenderEnvironment.ambient","fog?":"RenderEnvironment.fog","sky?":"RenderEnvironment.sky","post?":"RenderEnvironment.post","shadow_extent?":"1..1000","duration?":"cross-fade seconds 0..10 (default 0)","clear?":"bool: clear runtime override and restore world/scene environment"}),
            |v| {
                let o = v
                    .as_object()
                    .context("render.set_environment arguments must be an object")?;
                if o.get("clear").and_then(Value::as_bool) == Some(true) {
                    return Ok(());
                }
                if let Some(d) = o.get("duration") {
                    let sec = d.as_f64().context("duration must be a number")? as f32;
                    ensure!(
                        sec.is_finite() && (0.0..=10.0).contains(&sec),
                        "duration must be in 0..=10"
                    );
                }
                if let Some(e) = o.get("shadow_extent") {
                    let ext = e.as_f64().context("shadow_extent must be a number")? as f32;
                    ensure!(
                        ext.is_finite() && (1.0..=1000.0).contains(&ext),
                        "shadow_extent must be in 1..=1000"
                    );
                }
                let mut env_obj = serde_json::Map::new();
                for k in ["ambient", "fog", "sky", "post"] {
                    if let Some(val) = o.get(k) {
                        env_obj.insert(k.into(), val.clone());
                    }
                }
                if !env_obj.is_empty() {
                    let env: axiom_core::RenderEnvironment =
                        serde_json::from_value(Value::Object(env_obj))?;
                    // Only validate full env when sky requirement is satisfiable on its own;
                    // partial sky-ambient overrides validate once merged with base env.
                    if env.sky.is_some() || !matches!(env.ambient, Some(axiom_core::Ambient::Sky { .. })) {
                        env.validate()?;
                    }
                }
                Ok(())
            },
        );
        authoring.action(
            "render.bake_probes",
            "render",
            serde_json::json!({
                "probe": "optional ID of an entity with render.reflection_probe: only this one is captured again (a picture is not checked for changes on disk)",
                "effect": "without probe: every reflection probe and the picture sky are captured again, two in a frame while the game runs, and their pictures are read again; one that is not in use when it comes into use"
            }),
            |v| named_probe(v).map(drop),
        );
        authoring.action(
            "render.lightmap_weights",
            "render",
            axiom_core::lightmap::weights_action_schema(),
            |v| axiom_core::lightmap::LightmapWeightsArgs::parse(v).map(drop),
        );
        authoring.action(
            "render.material_values",
            "render",
            crate::material_values::action_schema(),
            |v| crate::material_values::MaterialValuesArgs::parse(v).map(drop),
        );
        authoring
            .topics
            .insert(PLUGINS_TOPIC.into(), plugins_topic());
        Self {
            authoring,
            factories: BTreeMap::from([
                (
                    "behavior.execute".into(),
                    (|state: &mut RuntimeState| {
                        state.gameplay =
                            Some(crate::gameplay::Gameplay::new(&state.compiled.source)?);
                        state.sync_scenes();
                        Ok(Box::new(crate::gameplay::BehaviorSystem) as Box<dyn RuntimeSystem>)
                    }) as SystemFactory,
                ),
                (
                    "motion.integrate".into(),
                    (|_: &mut RuntimeState| Ok(Box::new(MotionSystem) as Box<dyn RuntimeSystem>))
                        as SystemFactory,
                ),
            ]),
            plugins: Vec::new(),
            plugin_versions: BTreeMap::new(),
            extensions: BTreeMap::new(),
        }
    }
    /// Declares extension `key` (see `crate::extension`). Installing a plugin that
    /// replaces an installed extension is refused.
    pub fn extension(&mut self, key: impl Into<String>, spec: crate::extension::ExtensionSpec) {
        self.extensions.insert(key.into(), spec);
    }
}
/// Plugin ids follow the same rule as packaged game ids (they appear in `game.json`).
pub fn valid_plugin_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}
#[derive(Clone, Debug, Serialize)]
pub struct Observation {
    pub world_id: String,
    pub runtime_session: String,
    pub runtime_epoch: u64,
    pub rev: i64,
    pub requested_rev: i64,
    pub activation: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub activation_error: Option<Value>,
    pub tick: u64,
    pub elapsed_seconds: f32,
    pub entities: usize,
    pub cameras: usize,
    pub systems: Vec<String>,
    pub frame_ms_cpu: f32,
    pub fps: f32,
    pub gpu: String,
    #[serde(flatten)]
    pub metrics: BTreeMap<String, Value>,
}
/// `runtime.bindings`: native actions run when a gameplay event fires. This lets narrative
/// choices, rules and input-mapped events drive registered capabilities (animation.play,
/// fsm/rts/vfx actions…) without code. Only `call` commands are allowed, so bindings cannot
/// re-emit gameplay events and loop.
#[derive(Clone, Debug, Default, Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EventBindings {
    #[serde(default)]
    pub events: Vec<EventBinding>,
}
#[derive(Clone, Debug, Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EventBinding {
    pub event: String,
    pub calls: Vec<axiom_core::gameplay::RuntimeCommand>,
}
impl EventBindings {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            self.events.len() <= 128,
            "runtime.bindings: at most 128 event bindings"
        );
        for b in &self.events {
            valid_id(&b.event)?;
            ensure!(
                (1..=8).contains(&b.calls.len()),
                "runtime.bindings {}: 1..8 calls",
                b.event
            );
            for c in &b.calls {
                ensure!(
                    matches!(c, axiom_core::gameplay::RuntimeCommand::Call { .. }),
                    "runtime.bindings {}: only call commands are allowed (no emit/choose loops)",
                    b.event
                );
            }
        }
        Ok(())
    }
}
fn world_has_bindings(state: &RuntimeState) -> bool {
    state
        .compiled
        .source
        .resources
        .contains_key("runtime.bindings")
}
/// Wall-clock phases of building one runtime (`WorldRuntime::new`), in milliseconds.
#[derive(Clone, Copy, Debug, Default, Serialize)]
pub struct BuildTimings {
    /// IR compile (`World::compile`).
    pub compile_ms: f64,
    /// CPU shader library validation (`shader::Prepared::from_world`); no GPU work.
    pub shader_library_ms: f64,
    /// Native system factories, runtime extensions and binding setup.
    pub systems_ms: f64,
    pub total_ms: f64,
}
/// Wall-clock phases of the last revision activation (`reconcile_checked`), in milliseconds.
#[derive(Clone, Copy, Debug, Default, Serialize)]
pub struct ReconcileTimings {
    pub build: BuildTimings,
    /// Carry-over of ids, transforms, columns and native system state from the old runtime.
    pub transfer_ms: f64,
    /// Caller-supplied preparation (GPU shader/pipeline preparation in the app).
    pub prepare_ms: f64,
    pub total_ms: f64,
}
fn ms(since: std::time::Instant) -> f64 {
    since.elapsed().as_secs_f64() * 1000.0
}
/// What the systems may leave out of a frame.
enum Culling<'a> {
    /// What neither the cameras of the world nor these views need.
    Views(&'a [RenderView]),
    Nothing,
}
/// Id of the views that are only there while the systems cull.
pub(crate) const ONLY_CULLS: &str = "engine.culling";

/// Engine-level free review/inspection camera override (`camera.override`, G-15).
#[derive(Clone, Debug, PartialEq)]
pub struct CameraOverride {
    pub eye: Vec3,
    pub target: Vec3,
    pub fov_degrees: f32,
    pub near: f32,
    pub far: f32,
}

impl CameraOverride {
    pub(crate) fn view(&self) -> RenderView {
        let forward = (self.target - self.eye).normalize_or(-Vec3::Z);
        let up = if forward.y.abs() > 0.98 {
            Vec3::Z
        } else {
            Vec3::Y
        };
        let right = forward.cross(up).normalize_or(Vec3::X);
        RenderView {
            id: "engine.override".into(),
            eye: self.eye,
            forward,
            up: right.cross(forward).normalize_or(Vec3::Y),
            camera: Camera {
                projection: axiom_core::Projection::Perspective {
                    fov_degrees: self.fov_degrees,
                },
                near: self.near,
                far: self.far,
                viewport: [0.0, 0.0, 1.0, 1.0],
                active: true,
            },
            instances: vec![],
        }
    }
}

#[derive(Clone, Debug)]
struct EnvBlend {
    /// From and to.
    ends: std::sync::Arc<[axiom_core::RenderEnvironment; 2]>,
    elapsed: f32,
    duration: f32,
}
impl EnvBlend {
    fn new(
        from: axiom_core::RenderEnvironment,
        to: axiom_core::RenderEnvironment,
        duration: f32,
    ) -> Self {
        Self {
            ends: [from, to].into(),
            elapsed: 0.0,
            duration,
        }
    }
    fn fade(&self) -> crate::presentation::EnvironmentFade {
        let t = if self.duration > 0.0 {
            (self.elapsed / self.duration).clamp(0.0, 1.0)
        } else {
            1.0
        };
        crate::presentation::EnvironmentFade {
            ends: self.ends.clone(),
            t,
        }
    }
}

fn lerp3(a: [f32; 3], b: [f32; 3], t: f32) -> [f32; 3] {
    [
        a[0] + (b[0] - a[0]) * t,
        a[1] + (b[1] - a[1]) * t,
        a[2] + (b[2] - a[2]) * t,
    ]
}

/// Bloom that only one side has comes or goes by its intensity.
fn lerp_bloom(
    a: Option<axiom_core::post::Bloom>,
    b: Option<axiom_core::post::Bloom>,
    t: f32,
) -> Option<axiom_core::post::Bloom> {
    let none = |other: axiom_core::post::Bloom| axiom_core::post::Bloom {
        intensity: 0.0,
        ..other
    };
    let (a, b) = match (a, b) {
        (Some(a), Some(b)) => (a, b),
        (Some(a), None) => (a, none(a)),
        (None, Some(b)) => (none(b), b),
        (None, None) => return None,
    };
    Some(axiom_core::post::Bloom {
        threshold: a.threshold + (b.threshold - a.threshold) * t,
        intensity: a.intensity + (b.intensity - a.intensity) * t,
        radius: a.radius + (b.radius - a.radius) * t,
    })
}

fn lerp_env(
    a: &axiom_core::RenderEnvironment,
    b: &axiom_core::RenderEnvironment,
    t: f32,
) -> axiom_core::RenderEnvironment {
    let t = t.clamp(0.0, 1.0);
    if t <= 0.0 {
        return a.clone();
    }
    if t >= 1.0 {
        return b.clone();
    }
    let ambient = match (&a.ambient, &b.ambient) {
        (Some(aa), Some(bb)) => match (aa, bb) {
            (
                axiom_core::Ambient::Color {
                    color: c0,
                    intensity: i0,
                },
                axiom_core::Ambient::Color {
                    color: c1,
                    intensity: i1,
                },
            ) => Some(axiom_core::Ambient::Color {
                color: lerp3(*c0, *c1, t),
                intensity: i0 + (i1 - i0) * t,
            }),
            (
                axiom_core::Ambient::Gradient {
                    sky: s0,
                    equator: e0,
                    ground: g0,
                    intensity: i0,
                },
                axiom_core::Ambient::Gradient {
                    sky: s1,
                    equator: e1,
                    ground: g1,
                    intensity: i1,
                },
            ) => Some(axiom_core::Ambient::Gradient {
                sky: lerp3(*s0, *s1, t),
                equator: lerp3(*e0, *e1, t),
                ground: lerp3(*g0, *g1, t),
                intensity: i0 + (i1 - i0) * t,
            }),
            (
                axiom_core::Ambient::Sky { intensity: i0 },
                axiom_core::Ambient::Sky { intensity: i1 },
            ) => Some(axiom_core::Ambient::Sky {
                intensity: i0 + (i1 - i0) * t,
            }),
            _ => Some(if t < 0.5 { aa.clone() } else { bb.clone() }),
        },
        (_, Some(bb)) => Some(bb.clone()),
        (Some(aa), None) => Some(aa.clone()),
        (None, None) => None,
    };
    let fog = match (&a.fog, &b.fog) {
        (Some(f0), Some(f1)) => Some(axiom_core::Fog {
            color: lerp3(f0.color, f1.color, t),
            density: f0.density + (f1.density - f0.density) * t,
        }),
        (None, Some(f1)) => Some(axiom_core::Fog {
            color: f1.color,
            density: f1.density * t,
        }),
        (Some(f0), None) => Some(axiom_core::Fog {
            color: f0.color,
            density: f0.density * (1.0 - t),
        }),
        (None, None) => None,
    };
    let sky = match (&a.sky, &b.sky) {
        (
            Some(axiom_core::Sky::Gradient {
                zenith_color: z0,
                horizon_color: h0,
                ground_color: g0,
                exponent: e0,
                intensity: i0,
            }),
            Some(axiom_core::Sky::Gradient {
                zenith_color: z1,
                horizon_color: h1,
                ground_color: g1,
                exponent: e1,
                intensity: i1,
            }),
        ) => Some(axiom_core::Sky::Gradient {
            zenith_color: lerp3(*z0, *z1, t),
            horizon_color: lerp3(*h0, *h1, t),
            ground_color: lerp3(*g0, *g1, t),
            exponent: e0 + (e1 - e0) * t,
            intensity: i0 + (i1 - i0) * t,
        }),
        (
            Some(axiom_core::Sky::Equirectangular {
                path: p0,
                intensity: i0,
                rotation_degrees: r0,
            }),
            Some(axiom_core::Sky::Equirectangular {
                path: p1,
                intensity: i1,
                rotation_degrees: r1,
            }),
        ) if p0 == p1 => {
            let mut dr = (r1 - r0).rem_euclid(360.0);
            if dr > 180.0 {
                dr -= 360.0;
            }
            Some(axiom_core::Sky::Equirectangular {
                path: p1.clone(),
                intensity: i0 + (i1 - i0) * t,
                rotation_degrees: (r0 + dr * t).rem_euclid(360.0),
            })
        }
        (
            Some(axiom_core::Sky::Procedural {
                sun_size_degrees: s0,
                atmosphere: a0,
                ground_color: g0,
                exposure: e0,
            }),
            Some(axiom_core::Sky::Procedural {
                sun_size_degrees: s1,
                atmosphere: a1,
                ground_color: g1,
                exposure: e1,
            }),
        ) => Some(axiom_core::Sky::Procedural {
            sun_size_degrees: s0 + (s1 - s0) * t,
            atmosphere: a0 + (a1 - a0) * t,
            ground_color: lerp3(*g0, *g1, t),
            exposure: e0 + (e1 - e0) * t,
        }),
        (_, Some(s1)) => Some(s1.clone()),
        (Some(s0), None) => Some(s0.clone()),
        (None, None) => None,
    };
    let post = match (a.post, b.post) {
        (Some(pa), Some(pb)) => {
            let ssao = match (pa.ssao, pb.ssao) {
                (Some(s0), Some(s1)) => Some(axiom_core::post::Ssao {
                    intensity: s0.intensity + (s1.intensity - s0.intensity) * t,
                    radius: s0.radius + (s1.radius - s0.radius) * t,
                    bias: s0.bias + (s1.bias - s0.bias) * t,
                    power: s0.power + (s1.power - s0.power) * t,
                }),
                (None, Some(s1)) => Some(axiom_core::post::Ssao {
                    intensity: s1.intensity * t,
                    ..s1
                }),
                (Some(s0), None) => Some(axiom_core::post::Ssao {
                    intensity: s0.intensity * (1.0 - t),
                    ..s0
                }),
                (None, None) => None,
            };
            // Without HDR on both sides there is nothing between: the tone curve of the target
            // environment is there at once.
            let hdr = match (pa.hdr, pb.hdr) {
                (Some(h0), Some(h1)) => Some(axiom_core::post::Hdr {
                    exposure: h0.exposure + (h1.exposure - h0.exposure) * t,
                    bloom: lerp_bloom(h0.bloom, h1.bloom, t),
                    ..h1
                }),
                (_, hdr) => hdr,
            };
            Some(axiom_core::post::PostProcess { ssao, hdr, ..pb })
        }
        (None, Some(mut pb)) => {
            if let Some(s1) = &mut pb.ssao {
                s1.intensity *= t;
            }
            Some(pb)
        }
        (Some(mut pa), None) => {
            if let Some(s0) = &mut pa.ssao {
                s0.intensity *= 1.0 - t;
            }
            Some(pa)
        }
        (None, None) => None,
    };
    axiom_core::RenderEnvironment {
        ambient,
        fog,
        sky,
        post,
    }
}

/// A copy of a runtime state that cannot be put in place of one (its state is private): it
/// exists to measure what the engine's own copies cost (`WorldRuntime::copy_state`).
pub struct StateCopy(#[allow(dead_code)] RuntimeState);
impl WorldRuntime {
    /// Unique per world and Restart; kept across content reloads of the same world.
    pub(crate) fn world_instance_id(&self) -> u64 {
        self.world_instance_id
    }
    /// The runtime state. Code outside the engine reads it here and changes it only through
    /// the methods below (Codex review round 15): no API hands out a `&mut RuntimeState`
    /// except a callback's own, so no code can put one runtime's state in place of another's.
    pub fn state(&self) -> &RuntimeState {
        &self.state
    }
    /// Runs `edit` on this runtime's state. A function pointer with a `'static` argument:
    /// it captures nothing, so it can never hold another `&mut RuntimeState` at the same time
    /// (which would let it put one state in place of another).
    pub fn edit_state<A: 'static, R: 'static>(
        &mut self,
        arg: A,
        edit: fn(&mut RuntimeState, A) -> R,
    ) -> R {
        edit(&mut self.state, arg)
    }
    /// `RuntimeState::set_position` on this runtime's state.
    pub fn set_position(&mut self, id: &str, p: [f32; 3]) {
        self.state.set_position(id, p)
    }
    /// `RuntimeState::spawn` on this runtime's state.
    pub fn spawn(
        &mut self,
        template: &CompiledEntity,
        id: String,
        position: [f32; 3],
    ) -> Result<RuntimeEntityId> {
        self.state.spawn(template, id, position)
    }
    /// `RuntimeState::despawn` on this runtime's state.
    pub fn despawn(&mut self, handle: RuntimeEntityId) -> Result<()> {
        self.state.despawn(handle)
    }
    /// `RuntimeState::apply_structure` on this runtime's state.
    pub fn apply_structure(
        &mut self,
        ops: &[StructuralOp<'_>],
    ) -> Result<Vec<Option<RuntimeEntityId>>> {
        self.state.apply_structure(ops)
    }
    /// `RuntimeState::extension_mut` on this runtime's state.
    pub fn extension_mut<T: 'static>(&mut self, key: &str) -> Option<&mut T> {
        self.state.extension_mut(key)
    }
    /// Runs `f` with extension `key`'s state lent out (the state's structure is refused
    /// meanwhile), without exposing the rest of the state.
    pub fn with_extension<T: 'static, R>(
        &mut self,
        key: &str,
        f: impl FnOnce(&mut T) -> R,
    ) -> Option<R> {
        self.state.with_extension(key, |value: &mut T, _| f(value))
    }
    /// What the engine's staging copy of the state costs (benchmarks).
    #[doc(hidden)]
    pub fn copy_state(&self) -> StateCopy {
        StateCopy(self.state.duplicate())
    }
}
pub struct WorldRuntime {
    /// Phases of the `new` call that built this runtime.
    pub build_timings: BuildTimings,
    /// Phases of the activation that produced this runtime, if it came from `reconcile`.
    pub reconcile_timings: Option<ReconcileTimings>,
    /// Per-system factory time (ms) of the `new` call that built this runtime.
    pub system_build_ms: Vec<(String, f64)>,
    pub runtime_session: String,
    pub runtime_epoch: u64,
    pub(crate) state: RuntimeState,
    pub rev: i64,
    pub requested_rev: i64,
    pub activation_error: Option<Value>,
    pub(crate) authored_visibility: Vec<bool>,
    registry: RuntimeRegistry,
    systems: Vec<(String, Box<dyn RuntimeSystem>)>,
    pub bindings: InputBindings,
    /// Player settings (plan S1): the host loads and saves them in its settings file; never
    /// part of revisions, checkpoints or `state_hash`. `player_rev` counts changes.
    player: axiom_core::settings::PlayerSettings,
    player_rev: u64,
    settings: RenderSettings,
    environment: axiom_core::RenderEnvironment,
    pub(crate) shaders: std::sync::Arc<crate::shader::Prepared>,
    /// What `render.material_values` changed of them.
    pub(crate) materials: crate::material_values::Materials,
    event_bindings: EventBindings,
    /// Last gameplay trace sequence already scanned for bindings.
    pub(crate) bound_seq: u64,
    pub(crate) binding_fault: Option<String>,
    pub(crate) binding_calls: u64,
    /// The program has `call` actions (rules / narrative): observe shows `calls`.
    has_calls: bool,
    /// Opt-in wall time of each system's `step` (ms, summed since the last `take_system_profile`;
    /// same order as `system_ids`). `None` = not measured (no `Instant` reads per step).
    system_profile: Option<Vec<f64>>,
    /// Model front versus motion of every animated character (`observe facing`).
    pub(crate) facing: crate::facing::Monitor,
    /// Engine-level camera override (`camera.override`, G-15).
    camera_override: Option<CameraOverride>,
    /// Active debug render overlay settings (`debug.overlay`, G-09).
    debug_overlay: crate::presentation::DebugOverlay,
    /// Runtime environment override (`render.set_environment`, G-03).
    env_override: Option<axiom_core::RenderEnvironment>,
    shadow_extent_override: Option<f32>,
    env_blend: Option<EnvBlend>,
    /// Bounded trail of recent primary camera eye positions for debug overlay visualization (G-09).
    camera_trail: std::collections::VecDeque<Vec3>,
    /// Incremented by `render.bake_probes` to force re-baking cached reflection probe cubemaps.
    probe_bake_epoch: u64,
    /// How often it named each probe.
    probe_bakes: std::sync::Arc<BTreeMap<String, u64>>,
    /// Unique per-world-instance ID (changes on new world / Restart; preserved on same-world
    /// reconcile) so fresh worlds never inherit an outgoing world's `OnLoad` reflection probes.
    world_instance_id: u64,
    /// Pre-validated environment image paths declared in this world/scenes/probes (enforces
    /// package containment on runtime `render.set_environment` commands and strict headless checks).
    allowed_env_images: std::sync::Arc<std::collections::BTreeSet<String>>,
    /// The weights of `render.lightmaps` and `RenderFrame::lightmaps`.
    pub(crate) lightmaps: crate::lightmap::Weights,
}
impl WorldRuntime {
    /// Run `runtime.bindings` calls for gameplay events that fired since the last scan.
    fn dispatch_bindings(&mut self) {
        if self.state.poisoned || self.event_bindings.events.is_empty() {
            return;
        }
        let Some(g) = &self.state.gameplay else {
            return;
        };
        let fired: Vec<String> = g
            .trace
            .iter()
            .filter(|t| t.seq > self.bound_seq && t.kind == "event")
            .map(|t| t.id.clone())
            .collect();
        if let Some(last) = g.trace.back() {
            self.bound_seq = self.bound_seq.max(last.seq);
        }
        for event in fired {
            let calls: Vec<_> = self
                .event_bindings
                .events
                .iter()
                .filter(|b| b.event == event)
                .flat_map(|b| b.calls.clone())
                .collect();
            for call in calls {
                match self
                    .check_event_delivery()
                    .and_then(|()| self.single(&call))
                {
                    Ok(_) => self.binding_calls += 1,
                    Err(e) => {
                        self.binding_fault
                            .get_or_insert_with(|| format!("{event}: {e:#}"));
                    }
                }
            }
        }
    }
    pub fn system<T: Any>(&self) -> Option<&T> {
        self.systems
            .iter()
            .find_map(|(_, s)| s.as_any().downcast_ref::<T>())
    }
    pub fn system_mut<T: Any>(&mut self) -> Option<&mut T> {
        self.systems
            .iter_mut()
            .find_map(|(_, s)| s.as_any_mut()?.downcast_mut::<T>())
    }
    pub fn command(&mut self, command: &axiom_core::gameplay::RuntimeCommand) -> Result<Value> {
        self.check_event_delivery()?;
        let out = match command {
            RuntimeCommand::Batch { commands } => self.batch(commands),
            RuntimeCommand::Slide { widget, value } => self.slide(widget, *value),
            other => self.single(other),
        };
        // Earlier commands may have queued calls even if a later batch item failed.
        self.dispatch_calls();
        // A command that poisoned the state does not report success; an error it already
        // reports (e.g. a partial batch with its applied count) is kept as it is, so a retry
        // receipt still records what was applied (Codex review round 19).
        match out {
            Ok(_) if self.state.poisoned => Err(anyhow::anyhow!(
                "a structural batch unwound part way (restore a checkpoint or switch content)"
            )),
            out => out,
        }
    }
    fn check_event_delivery(&self) -> Result<()> {
        ensure!(
            !self.state.poisoned,
            "a structural batch unwound part way (restore a checkpoint or switch content)"
        );
        ensure!(
            self.state.events.fault.is_none(),
            "event delivery failed; repair content before issuing gameplay commands"
        );
        Ok(())
    }
    /// `id` is a reflection probe of this world, active or not.
    fn check_probe(&self, id: &str) -> Result<()> {
        let compiled = &self.state.compiled;
        let entity = compiled.indices.get(id).map(|i| &compiled.entities[*i]);
        if entity.is_none_or(|e| e.reflection_probe.is_none()) {
            return Err(Diagnostic::error(
                "unknown_probe",
                "/command/args/probe",
                format!("no entity with render.reflection_probe has the ID '{id}'"),
            ));
        }
        Ok(())
    }
    /// The action exists, its capability is enabled here and `args` fit its schema.
    fn check_call_schema(&self, capability: &str, action: &str, args: &Value) -> Result<()> {
        let id = format!("{capability}.{action}");
        let descriptor = self
            .registry
            .authoring
            .actions
            .get(&id)
            .ok_or_else(|| Diagnostic::error("unknown_action", "/command/action", &id))?;
        let universal = matches!(
            (capability, action),
            ("camera", "override")
                | ("debug", "overlay")
                | ("render", "set_environment")
                | ("render", "bake_probes")
                | ("render", "lightmap_weights" | "material_values")
        );
        ensure!(
            descriptor.capability == capability
                && (universal
                    || self
                        .state
                        .compiled
                        .source
                        .capabilities
                        .contains_key(capability)),
            "capability not enabled in this world"
        );
        axiom_core::local::at("/command/args", (descriptor.validate)(args))
    }
    /// `check_call_schema` plus the handling system's dry run (`RuntimeSystem::check_command`).
    /// `lightmaps` takes the change of a `render.lightmap_weights` that passes.
    fn check_call(
        &self,
        capability: &str,
        action: &str,
        args: &Value,
        lightmaps: &mut Option<crate::lightmap::Weights>,
    ) -> Result<()> {
        let resolved = axiom_core::gameplay::resolve_call_args(&self.state.compiled.source, args)?;
        let args = &resolved;
        self.check_call_schema(capability, action, args)?;
        if capability == "input" && action == "activate" {
            // The same context ID check as the real activation.
            return self
                .state
                .contexts
                .as_ref()
                .context("world has no input contexts")?
                .check_activate(args)
                .map(drop);
        }
        if capability == "core" && action == "set_enabled" {
            let entity = args
                .get("entity")
                .and_then(Value::as_str)
                .context("core.set_enabled needs entity")?;
            ensure!(
                self.state.compiled.indices.contains_key(entity),
                "unknown entity {entity}"
            );
            return Ok(());
        }
        if capability == "render" && action == "lightmap_weights" {
            let args = axiom_core::lightmap::LightmapWeightsArgs::parse(args)?;
            return lightmaps
                .get_or_insert_with(|| self.lightmaps.clone())
                .set(&args);
        }
        if capability == "render" && action == "material_values" {
            let args = crate::material_values::MaterialValuesArgs::parse(args)?;
            return crate::material_values::Materials::check(&self.shaders, &args);
        }
        if matches!(
            (capability, action),
            ("camera", "override")
                | ("debug", "overlay")
                | ("render", "set_environment")
                | ("render", "bake_probes")
        ) {
            return match named_probe(args) {
                Ok(Some(probe)) if action == "bake_probes" => self.check_probe(probe),
                _ => Ok(()),
            };
        }
        for (_, system) in &self.systems {
            if let Some(result) = system.check_command(&self.state, capability, action, args) {
                return result;
            }
        }
        Ok(())
    }
    /// `batch`: every item is checked against the current state (calls by schema and the
    /// handling system's dry run; gameplay items and lightmap weights on a copy, in order) before
    /// the first one applies, then all apply in order in this tick.
    fn batch(&mut self, commands: &[axiom_core::gameplay::RuntimeCommand]) -> Result<Value> {
        use axiom_core::gameplay::{RuntimeCommand, MAX_BATCH};
        ensure!(
            (1..=MAX_BATCH).contains(&commands.len()),
            "a batch holds 1..{MAX_BATCH} commands"
        );
        let tick = self.state.tick;
        let mut gameplay = self.state.gameplay.clone();
        let mut lightmaps = None;
        for (i, c) in commands.iter().enumerate() {
            axiom_core::local::at(
                &format!("/command/commands/{i}"),
                (|| -> Result<()> {
                    match c {
                        RuntimeCommand::Batch { .. } | RuntimeCommand::Slide { .. } => {
                            anyhow::bail!("a batch cannot hold batch or slide commands")
                        }
                        RuntimeCommand::Call {
                            capability,
                            action,
                            args,
                        } => self.check_call(capability, action, args, &mut lightmaps),
                        other => {
                            if let RuntimeCommand::Emit { event, .. } = other {
                                ensure!(
                                    !self.state.events.owns(event),
                                    "owned native events may only be published by their registered system"
                                );
                            }
                            gameplay
                                .as_mut()
                                .context("world has no gameplay command capability")?
                                .command(other, tick)
                        }
                    }
                })(),
            )?;
        }
        let mut results = Vec::with_capacity(commands.len());
        for (i, c) in commands.iter().enumerate() {
            match self.single(c) {
                Ok(mut v) => results.push(match v.get_mut("result") {
                    Some(r) => r.take(),
                    None => serde_json::json!({"ok":true}),
                }),
                Err(e) if i == 0 => {
                    return Err(e.context(
                        "batch command 0 failed after passing validation (the state changed in between)",
                    ))
                }
                Err(e) => {
                    // Partly applied: a typed diagnostic (`batch_partial`) with the count, so
                    // `execute` keeps a receipt and a retry never applies the prefix twice.
                    return Err(Diagnostic::error(
                        "batch_partial",
                        format!("/command/commands/{i}"),
                        format!(
                            "batch command {i} failed after passing validation (the state changed in between); commands 0..{i} stay applied: {e:#}"
                        ),
                    )
                    .context(PartialBatch { applied: i }))
                }
            }
        }
        Ok(serde_json::json!({"ok":true,"rev":self.rev,"tick":self.state.tick,"batch":results}))
    }
    /// `slide`: the slider's (snapped) value goes to its call command first, then to its
    /// variable; nothing changes when either is refused.
    fn slide(&mut self, widget: &str, value: f64) -> Result<Value> {
        use axiom_core::gameplay::RuntimeCommand;
        let tick = self.state.tick;
        let g = self
            .state
            .gameplay
            .as_ref()
            .context("world has no gameplay command capability")?;
        let slider = g.slider(widget)?.clone();
        let v = slider.snap(value)?;
        let slide = RuntimeCommand::Slide {
            widget: widget.to_owned(),
            value: v,
        };
        // Visibility and range, on a copy.
        g.clone().command(&slide, tick)?;
        let call = slider.call(v);
        if let Some(RuntimeCommand::Call {
            capability,
            action,
            args,
        }) = &call
        {
            self.check_call(capability, action, args, &mut None)?;
        }
        let result = match &call {
            Some(c) => self.single(c)?.get_mut("result").map(Value::take),
            None => None,
        };
        self.state
            .gameplay
            .as_mut()
            .context("world has no gameplay command capability")?
            .command(&slide, tick)?;
        Ok(
            serde_json::json!({"ok":true,"rev":self.rev,"tick":self.state.tick,"value":v,"result":result}),
        )
    }
    /// The end of a fixed step or top-level command is a scheduling point for both queues.
    fn dispatch_calls(&mut self) {
        if self.state.poisoned {
            return;
        }
        self.dispatch_call_rounds(true);
        self.state.queued_call_count = 0;
        self.apply_queued_settings();
    }
    pub(crate) fn drop_queued_settings(&mut self) {
        self.state.queued_settings.clear();
    }
    pub(crate) fn apply_queued_settings(&mut self) {
        if !self.state.queued_settings.is_empty() {
            let settings = self.asked_settings();
            self.state.queued_settings.clear();
            self.restore_player_settings(settings);
        }
    }
    /// The player's settings with those that wait in the queue.
    fn asked_settings(&self) -> axiom_core::settings::PlayerSettings {
        let mut settings = self.player;
        if self.state.poisoned {
            return settings;
        }
        for (key, value) in &self.state.queued_settings {
            settings.set(key, value).expect("checked when queued");
        }
        settings
    }
    fn dispatch_call_rounds(&mut self, include_plugin_calls: bool) {
        for _ in 0..CALL_ROUNDS {
            let queued = if include_plugin_calls {
                self.state.queued_calls.len()
            } else {
                0
            };
            let rules = self
                .state
                .gameplay
                .as_mut()
                .map(|g| std::mem::take(&mut g.calls))
                .unwrap_or_default();
            if queued == 0 && rules.is_empty() {
                return;
            }
            // Only work present at the start of this round can run in it.
            for _ in 0..queued {
                if let Some(call) = self.state.queued_calls.pop_front() {
                    match self.single(&call) {
                        Ok(_) => self.state.queued_call_stats.run += 1,
                        Err(e) => {
                            self.state.queued_call_stats.failed += 1;
                            self.state.queued_call_stats.fault = Some(Self::call_fault(&call, &e));
                        }
                    }
                }
            }
            for call in rules {
                let result = self.single(&call);
                let Some(stats) = self.state.gameplay.as_mut().map(|g| &mut g.call_stats) else {
                    continue;
                };
                match result {
                    Ok(_) => stats.run += 1,
                    Err(e) => {
                        stats.failed += 1;
                        stats.fault = Some(Self::call_fault(&call, &e));
                    }
                }
            }
        }
        if include_plugin_calls && !self.state.queued_calls.is_empty() {
            let n = self.state.queued_calls.len();
            self.state.queued_calls.clear();
            self.state.queued_call_stats.dropped += n as u64;
            self.state.queued_call_stats.fault = Some(Self::call_round_fault(n));
        }
        if let Some(g) = self.state.gameplay.as_mut() {
            let n = g.calls.len();
            if n > 0 {
                g.calls.clear();
                g.call_stats.failed += n as u64;
                g.call_stats.fault = Some(Self::call_round_fault(n));
            }
        }
    }
    fn call_fault(call: &RuntimeCommand, error: &anyhow::Error) -> String {
        match call {
            RuntimeCommand::Call {
                capability, action, ..
            } => format!("{capability}.{action}: {error:#}"),
            _ => format!("call: {error:#}"),
        }
    }
    fn call_round_fault(n: usize) -> String {
        format!("{n} queued call(s) dropped: calls kept queuing more calls for more than {CALL_ROUNDS} rounds")
    }
    /// One non-batch command (the body of `command`).
    /// The player's settings and their change count (the host applies and saves them).
    pub fn player_settings(&self) -> (&axiom_core::settings::PlayerSettings, u64) {
        (&self.player, self.player_rev)
    }

    /// Gives `next` (a rebuilt runtime: checkpoint load, content reload, editor Play) this
    /// runtime's player settings, with those still queued here, in place of what `next` asked
    /// for while it was built. Both are of the same world.
    pub(crate) fn carry_player_settings(&self, next: &mut WorldRuntime) {
        next.drop_queued_settings();
        next.player = self.player;
        next.player_rev = self.player_rev;
        if let Some(g) = &mut next.state.gameplay {
            g.settings = self.player;
        }
        next.restore_player_settings(self.asked_settings());
    }

    /// Replaces the player's settings (the host's settings file at start).
    pub fn restore_player_settings(&mut self, settings: axiom_core::settings::PlayerSettings) {
        if settings != self.player {
            self.player = settings;
            self.player_rev += 1;
            if let Some(g) = &mut self.state.gameplay {
                g.settings = settings;
            }
        }
    }

    fn single(&mut self, command: &axiom_core::gameplay::RuntimeCommand) -> Result<Value> {
        ensure!(
            !self.state.poisoned,
            "a structural batch unwound part way (restore a checkpoint or switch content)"
        );
        // Player settings (plan S1): host preferences, not simulation state.
        if let axiom_core::gameplay::RuntimeCommand::Setting { key, value } = command {
            ensure!(!value.is_null(), "a setting command needs a value");
            // What was asked for earlier must not undo this one later.
            self.apply_queued_settings();
            let mut next = self.player;
            next.set(key, value)?;
            self.restore_player_settings(next);
            return Ok(
                serde_json::json!({"ok":true,"rev":self.rev,"tick":self.state.tick,"settings":self.player.to_json()}),
            );
        }
        if let axiom_core::gameplay::RuntimeCommand::Emit { event, .. } = command {
            ensure!(
                !self.state.events.owns(event),
                "owned native events may only be published by their registered system"
            );
        }
        ensure!(
            !matches!(
                command,
                axiom_core::gameplay::RuntimeCommand::Batch { .. }
                    | axiom_core::gameplay::RuntimeCommand::Slide { .. }
            ),
            "batch and slide commands cannot be nested"
        );
        if let axiom_core::gameplay::RuntimeCommand::Call {
            capability,
            action,
            args,
        } = command
        {
            let resolved =
                axiom_core::gameplay::resolve_call_args(&self.state.compiled.source, args)?;
            let args = &resolved;
            self.check_call_schema(capability, action, args)?;
            if capability == "input" && action == "activate" {
                self.state
                    .contexts
                    .as_mut()
                    .context("world has no input contexts")?
                    .activate(args)?;
                for (id, system) in &mut self.systems {
                    if !self.state.contexts.as_ref().unwrap().routes(id) {
                        system.input_lost();
                    }
                }
                return Ok(
                    serde_json::json!({"ok":true,"rev":self.rev,"tick":self.state.tick,"input":self.state.contexts.as_ref().unwrap().observation()}),
                );
            }
            if capability == "core" && action == "set_enabled" {
                let entity = args
                    .get("entity")
                    .and_then(Value::as_str)
                    .context("core.set_enabled needs entity")?;
                let enabled = args
                    .get("enabled")
                    .and_then(Value::as_bool)
                    .context("core.set_enabled needs enabled")?;
                let &slot = self
                    .state
                    .compiled
                    .indices
                    .get(entity)
                    .with_context(|| format!("unknown entity {entity}"))?;
                if enabled {
                    self.state.disabled_entities.remove(entity);
                } else {
                    self.state.disabled_entities.insert(entity.to_owned());
                }
                self.state.compiled.enabled[slot] = enabled;
                return Ok(
                    serde_json::json!({"ok":true,"rev":self.rev,"tick":self.state.tick,"result":{"entity":entity,"enabled":enabled}}),
                );
            }
            if capability == "camera" && action == "override" {
                if args.get("clear").and_then(Value::as_bool) == Some(true) {
                    self.camera_override = None;
                    return Ok(
                        serde_json::json!({"ok":true,"rev":self.rev,"tick":self.state.tick,"result":{"active":false}}),
                    );
                }
                let parse3 = |k: &str| -> Result<Vec3> {
                    let a = args
                        .get(k)
                        .and_then(Value::as_array)
                        .with_context(|| format!("camera.override needs {k}"))?;
                    ensure!(a.len() == 3, "camera.override {k} needs 3 numbers");
                    let v = Vec3::new(
                        a[0].as_f64().context("invalid number")? as f32,
                        a[1].as_f64().context("invalid number")? as f32,
                        a[2].as_f64().context("invalid number")? as f32,
                    );
                    ensure!(
                        v.is_finite() && v.abs().max_element() <= 1e6,
                        "camera.override {k} must be finite f32 within +-1e6"
                    );
                    Ok(v)
                };
                let eye = parse3("eye")?;
                let target = parse3("target")?;
                ensure!(
                    eye.distance_squared(target) > 1e-8,
                    "camera.override eye and target must be distinct"
                );
                let fov_degrees = match args.get("fov").or_else(|| args.get("fov_y_degrees")) {
                    Some(v) => {
                        let f = v.as_f64().context("fov must be a number")? as f32;
                        ensure!(
                            f.is_finite() && (10.0..=150.0).contains(&f),
                            "fov must be finite in 10..=150"
                        );
                        f
                    }
                    None => 55.0,
                };
                let near = match args.get("near") {
                    Some(v) => {
                        let f = v.as_f64().context("near must be a number")? as f32;
                        ensure!(
                            f.is_finite() && (0.005..=100.0).contains(&f),
                            "near must be finite in 0.005..=100"
                        );
                        f
                    }
                    None => 0.05,
                };
                let far = match args.get("far") {
                    Some(v) => {
                        let f = v.as_f64().context("far must be a number")? as f32;
                        ensure!(
                            f.is_finite() && f > near + 0.1 && f <= 100_000.0,
                            "far must be finite in (near + 0.1)..=100000"
                        );
                        f
                    }
                    None => 400.0f32.max(near + 1.0),
                };
                self.camera_override = Some(CameraOverride {
                    eye,
                    target,
                    fov_degrees,
                    near,
                    far,
                });
                return Ok(
                    serde_json::json!({"ok":true,"rev":self.rev,"tick":self.state.tick,"result":{"active":true,"eye":eye.to_array(),"target":target.to_array(),"fov":fov_degrees}}),
                );
            }
            if capability == "debug" && action == "overlay" {
                if args.get("clear").and_then(Value::as_bool) == Some(true) {
                    self.debug_overlay = Default::default();
                } else {
                    if let Some(s) = args.get("shading").and_then(Value::as_str) {
                        self.debug_overlay.shading = match s {
                            "unlit" => crate::presentation::DebugShading::Unlit,
                            "normals" => crate::presentation::DebugShading::Normals,
                            "uv_checker" => crate::presentation::DebugShading::UvChecker,
                            "wireframe" => crate::presentation::DebugShading::Wireframe,
                            _ => crate::presentation::DebugShading::Lit,
                        };
                    }
                    if let Some(w) = args.get("wireframe").and_then(Value::as_bool) {
                        self.debug_overlay.shading = if w {
                            crate::presentation::DebugShading::Wireframe
                        } else {
                            crate::presentation::DebugShading::Lit
                        };
                    }
                    if let Some(v) = args.get("colliders").and_then(Value::as_bool) {
                        self.debug_overlay.colliders = v;
                    }
                    if let Some(v) = args.get("lights").and_then(Value::as_bool) {
                        self.debug_overlay.lights = v;
                    }
                    if let Some(v) = args.get("zones").and_then(Value::as_bool) {
                        self.debug_overlay.zones = v;
                    }
                    if let Some(v) = args.get("walkable").and_then(Value::as_bool) {
                        self.debug_overlay.walkable = v;
                    }
                    if let Some(v) = args.get("waypoints").and_then(Value::as_bool) {
                        self.debug_overlay.waypoints = v;
                    }
                    if let Some(v) = args.get("camera_trail").and_then(Value::as_bool) {
                        self.debug_overlay.camera_trail = v;
                    }
                    if let Some(v) = args.get("probes").and_then(Value::as_bool) {
                        self.debug_overlay.probes = v;
                    }
                }
                return Ok(
                    serde_json::json!({"ok":true,"rev":self.rev,"tick":self.state.tick,"result":self.debug_overlay}),
                );
            }
            if capability == "render" && action == "bake_probes" {
                if let Some(probe) = named_probe(args)? {
                    self.check_probe(probe)?;
                    let entities = &self.state.compiled;
                    let bakes = std::sync::Arc::make_mut(&mut self.probe_bakes);
                    // Only what is in the world, however many probes come and go.
                    bakes.retain(|id, _| entities.indices.contains_key(id));
                    let count = bakes.entry(probe.to_owned()).or_default();
                    *count += 1;
                    return Ok(
                        serde_json::json!({"ok":true,"rev":self.rev,"tick":self.state.tick,"result":{"probe":probe,"bakes":*count}}),
                    );
                }
                self.probe_bake_epoch = self.probe_bake_epoch.wrapping_add(1);
                return Ok(
                    serde_json::json!({"ok":true,"rev":self.rev,"tick":self.state.tick,"result":{"bake_epoch":self.probe_bake_epoch}}),
                );
            }
            if capability == "render" && action == "lightmap_weights" {
                let args = axiom_core::lightmap::LightmapWeightsArgs::parse(args)?;
                self.lightmaps.set(&args)?;
                return Ok(
                    serde_json::json!({"ok":true,"rev":self.rev,"tick":self.state.tick,"result":self.lightmaps.observation()}),
                );
            }
            if capability == "render" && action == "material_values" {
                let args = crate::material_values::MaterialValuesArgs::parse(args)?;
                self.materials.set(&self.shaders, args)?;
                return Ok(
                    serde_json::json!({"ok":true,"rev":self.rev,"tick":self.state.tick,"result":self.materials.observation()}),
                );
            }
            if capability == "render" && action == "set_environment" {
                let duration = args
                    .get("duration")
                    .and_then(Value::as_f64)
                    .map_or(0.0, |v| (v as f32).clamp(0.0, 10.0));
                if args.get("clear").and_then(Value::as_bool) == Some(true) {
                    let from = self.environment_to_fade_from();
                    self.env_override = None;
                    // Clear any in-flight blend BEFORE computing the authored destination `to`,
                    // otherwise `effective_environment()` returns the stale intermediate blend.
                    self.env_blend = None;
                    self.shadow_extent_override = None;
                    if duration > 0.0 {
                        let to = self.effective_environment();
                        self.env_blend = Some(EnvBlend::new(from, to, duration));
                    }
                    return Ok(
                        serde_json::json!({"ok":true,"rev":self.rev,"tick":self.state.tick,"result":{"cleared":true}}),
                    );
                }
                let mut env_obj = serde_json::Map::new();
                for k in ["ambient", "fog", "sky", "post"] {
                    if let Some(val) = args.get(k) {
                        env_obj.insert(k.into(), val.clone());
                    }
                }
                if !env_obj.is_empty() {
                    let patch: axiom_core::RenderEnvironment =
                        serde_json::from_value(Value::Object(env_obj))?;
                    if let Some(axiom_core::Sky::Equirectangular { path, .. }) = &patch.sky {
                        ensure!(
                            self.allowed_env_images.contains(path),
                            "render.set_environment sky image '{path}' is not a package-resolved environment asset"
                        );
                    }
                    // What the patch leaves out goes on to where a running fade takes it.
                    let base = match &self.env_blend {
                        Some(blend) => blend.ends[1].clone(),
                        None => self.effective_environment(),
                    };
                    let merged = base.merged(&patch);
                    merged.validate()?;
                    // Before the override: afterwards it would be where the fade ends.
                    let from = self.environment_to_fade_from();
                    self.env_override = Some(merged.clone());
                    if duration > 0.0 {
                        self.env_blend = Some(EnvBlend::new(from, merged, duration));
                    } else {
                        self.env_blend = None;
                    }
                }
                if let Some(ext) = args.get("shadow_extent").and_then(Value::as_f64) {
                    self.shadow_extent_override = Some((ext as f32).clamp(1.0, 1000.0));
                }
                return Ok(
                    serde_json::json!({"ok":true,"rev":self.rev,"tick":self.state.tick,"result":{"active":true,"duration":duration}}),
                );
            }
            for (_, system) in &mut self.systems {
                if let Some(result) = system.command(&mut self.state, capability, action, args) {
                    return Ok(
                        serde_json::json!({"ok":true,"rev":self.rev,"tick":self.state.tick,"result":result?}),
                    );
                }
            }
            anyhow::bail!("runtime handler missing for {capability}.{action}");
        }
        self.state
            .gameplay
            .as_mut()
            .context("world has no gameplay command capability")?
            .command(command, self.state.tick)?;
        self.state.sync_scenes();
        // Choices, UI emits and loopback events may fire bound native actions immediately.
        self.dispatch_bindings();
        Ok(
            serde_json::json!({"ok":true,"rev":self.rev,"tick":self.state.tick,"gameplay":self.state.gameplay.as_ref().unwrap().observation()}),
        )
    }
    /// Read-only runtime state of entity `id`: the result of every installed
    /// `CAPABILITY.inspect {"id": id}` action enabled in this world that answers for it
    /// (actions that do not know the entity or take other arguments are skipped).
    pub fn inspect_entity(&mut self, id: &str) -> Vec<(String, Value)> {
        let actions: Vec<(String, String)> = self
            .registry
            .authoring
            .actions
            .iter()
            .filter(|(name, d)| {
                name.ends_with(".inspect")
                    && self
                        .state
                        .compiled
                        .source
                        .capabilities
                        .contains_key(&d.capability)
            })
            .filter_map(|(name, d)| {
                let action = name
                    .strip_prefix(d.capability.as_str())?
                    .strip_prefix('.')?;
                Some((d.capability.clone(), action.to_owned()))
            })
            .collect();
        let args = serde_json::json!({ "id": id });
        let mut out = vec![];
        for (capability, action) in actions {
            let name = format!("{capability}.{action}");
            let command = axiom_core::gameplay::RuntimeCommand::Call {
                capability,
                action,
                args: args.clone(),
            };
            if let Ok(mut response) = self.command(&command) {
                out.push((name, response["result"].take()));
            }
        }
        out
    }
    pub(crate) fn checkpoint_supported(&self) -> Result<()> {
        ensure!(
            self.state.contexts.is_none(),
            "input contexts do not implement checkpoints"
        );
        ensure!(
            self.state.compiled.source.capabilities.contains_key("save"),
            "world does not enable save capability"
        );
        for (id, s) in &self.systems {
            ensure!(
                s.checkpoint_supported(),
                "system {id} does not implement checkpoints"
            );
        }
        for key in self.state.extensions.keys() {
            let policy = self
                .registry
                .extensions
                .get(key)
                .map(|spec| spec.checkpoint);
            ensure!(
                !policy.is_some_and(|p| p.is_refused()),
                "runtime extension {key} does not implement checkpoints"
            );
        }
        Ok(())
    }
    /// Saving needs every system's transient state to be saveable now (`checkpoint_ready`).
    pub(crate) fn checkpoint_ready(&self) -> Result<()> {
        ensure!(
            !self.state.poisoned,
            "cannot checkpoint: a structural batch unwound part way"
        );
        ensure!(
            self.state.queued_calls.is_empty(),
            "cannot checkpoint with pending plugin calls"
        );
        ensure!(
            self.state
                .gameplay
                .as_ref()
                .is_none_or(|g| g.calls.is_empty()),
            "cannot checkpoint with pending gameplay calls"
        );
        for (id, s) in &self.systems {
            s.checkpoint_ready()
                .map_err(|e| anyhow::anyhow!("system {id}: {e:#}"))?;
        }
        Ok(())
    }
    /// State of every system that stores some (`RuntimeSystem::save_state`).
    /// Saved system states and the version of each (`RuntimeSystem::state_version`).
    pub(crate) fn save_system_states(
        &self,
    ) -> Result<(BTreeMap<String, Value>, BTreeMap<String, u32>)> {
        let mut out = BTreeMap::new();
        let mut versions = BTreeMap::new();
        for (id, s) in &self.systems {
            if let Some(v) = s.save_state(&self.state) {
                out.insert(
                    id.clone(),
                    v.map_err(|e| anyhow::anyhow!("system {id}: {e:#}"))?,
                );
                versions.insert(id.clone(), s.state_version());
            }
        }
        Ok((out, versions))
    }
    /// Loads saved system states; a system that stores state must find it and every saved
    /// entry must belong to a running system (nothing is dropped silently).
    /// Versions absent from `versions` are 1 (saves written before state was versioned).
    pub(crate) fn load_system_states(
        &mut self,
        saved: &BTreeMap<String, Value>,
        versions: &BTreeMap<String, u32>,
    ) -> Result<()> {
        for id in saved.keys() {
            ensure!(
                self.systems.iter().any(|(s, _)| s == id),
                "checkpoint holds state of system {id}, which this world does not run"
            );
        }
        for id in versions.keys() {
            ensure!(
                saved.contains_key(id),
                "checkpoint versions state of system {id} but holds none"
            );
        }
        for (id, s) in &mut self.systems {
            match saved.get(id.as_str()) {
                Some(v) => {
                    let version = versions.get(id.as_str()).copied().unwrap_or(1);
                    let current = s.state_version();
                    ensure!(
                        (1..=current).contains(&version),
                        "system {id}: saved state version {version} is not readable by this build (current {current})"
                    );
                    let migrated;
                    let v = if version < current {
                        migrated = s
                            .migrate_state(version, v)
                            .map_err(|e| anyhow::anyhow!("system {id}: {e:#}"))?;
                        &migrated
                    } else {
                        v
                    };
                    s.load_state(&mut self.state, v)
                        .map_err(|e| anyhow::anyhow!("system {id}: {e:#}"))?
                }
                None if s.save_state(&self.state).is_some() => anyhow::bail!(
                    "checkpoint lacks the state of system {id} (saved before it supported checkpoints)"
                ),
                None => {}
            }
        }
        Ok(())
    }
    /// Tells every system that a checkpoint was loaded into this runtime.
    pub(crate) fn restored(&mut self) {
        for (_, s) in &mut self.systems {
            s.restored(&self.state);
        }
    }
    pub fn registry_clone(&self) -> RuntimeRegistry {
        self.registry.clone()
    }
    /// The declaration of the runtime extension `key`, if a plugin installed one.
    pub(crate) fn extension_spec(&self, key: &str) -> Option<&crate::extension::ExtensionSpec> {
        self.registry.extensions.get(key)
    }
    pub fn new(
        world: impl std::borrow::Borrow<World>,
        rev: i64,
        registry: RuntimeRegistry,
    ) -> Result<Self> {
        Self::build(world, rev, registry, 1, None)
    }
    /// What a replacement for this runtime needs before its system factories run
    /// ([`Self::new_replacing`]). `headroom` leaves generations for entities this runtime
    /// may still spawn while the replacement is built on another thread.
    pub(crate) fn replacement(&self, headroom: u64) -> Replacing {
        let ids = &self.state.ids;
        Replacing {
            first_generation: self.state.next_generation.saturating_add(headroom),
            world: self.state.compiled.source.id.clone(),
            ids: self
                .state
                .compiled
                .indices
                .iter()
                .map(|(id, &slot)| (id.clone(), ids[slot]))
                .collect(),
            dormant_atlases: self.lightmaps.dormant(),
        }
    }
    /// A runtime built to replace another one (`adopt`): its final entity handles are set
    /// before any system factory runs, so a handle a factory keeps stays valid after
    /// `adopt`. In the same world an entity keeps the handle it has in the replaced runtime
    /// (the one `transfer_state` carries over); new entities, and every entity of another
    /// world, get generations from `replacing.first_generation` up, never equal to a handle
    /// of the replaced runtime.
    pub(crate) fn new_replacing(
        world: impl std::borrow::Borrow<World>,
        rev: i64,
        registry: RuntimeRegistry,
        replacing: Replacing,
    ) -> Result<Self> {
        let first = replacing.first_generation.max(1);
        Self::build(world, rev, registry, first, Some(replacing))
    }
    fn build(
        world: impl std::borrow::Borrow<World>,
        rev: i64,
        registry: RuntimeRegistry,
        first_generation: u64,
        replacing: Option<Replacing>,
    ) -> Result<Self> {
        let world: &World = world.borrow();
        let started = std::time::Instant::now();
        let compiled = world.compile(&registry.authoring)?;
        let compile_ms = ms(started);
        let authored_visibility = compiled.enabled.clone();
        let phase = std::time::Instant::now();
        let shaders = std::sync::Arc::new(crate::shader::Prepared::from_world(world)?);
        let shader_library_ms = ms(phase);
        let phase = std::time::Instant::now();
        let settings = if world.resources.contains_key("render.settings") {
            world.resource("render.settings")?
        } else {
            RenderSettings::default()
        };
        let environment = if world.resources.contains_key("render.environment") {
            world.resource("render.environment")?
        } else {
            axiom_core::RenderEnvironment::default()
        };
        let bindings = if world.resources.contains_key("input.bindings") {
            world.resource("input.bindings")?
        } else {
            InputBindings::default()
        };
        let mut state = RuntimeState::new(compiled, registry.authoring.clone(), first_generation);
        state.contexts = crate::input::Contexts::new(world)?;
        state.revision = rev;
        let mut dormant_before = std::collections::BTreeSet::new();
        if let Some(previous) = replacing.filter(|r| r.world == state.compiled.source.id) {
            // Same world: the handles `transfer_state` carries over, set before the extension
            // constructors and the system factories run.
            dormant_before = previous.dormant_atlases;
            for (slot, entity) in state.compiled.entities.iter().enumerate() {
                match previous.ids.get(&entity.id) {
                    Some(&id) => state.ids[slot] = id,
                    None => {
                        state.ids[slot].generation = state.next_generation;
                        state.next_generation += 1;
                    }
                }
            }
        }
        for (key, spec) in &registry.extensions {
            if let Some(extension) = (spec.create)(&state)? {
                state.extensions.insert(key, extension);
            }
            if spec.spawned.is_some() || spec.despawned.is_some() {
                state.slot_hooks.push(SlotHooks {
                    spawned: spec.spawned,
                    despawned: spec.despawned,
                });
            }
        }
        let mut system_build_ms = vec![];
        let mut systems = vec![];
        for d in state.compiled.schedule.clone() {
            let factory = registry
                .factories
                .get(&d.id)
                .with_context(|| format!("runtime implementation missing for {}", d.id))?;
            let started = std::time::Instant::now();
            let system = factory(&mut state)?;
            system_build_ms.push((d.id.clone(), ms(started)));
            systems.push((d.id, system));
        }
        crate::bound_ui::prepare_assets(state.gameplay.as_mut())?;
        for (_, system) in &mut systems {
            system.world_ready(&mut state)?;
        }
        begin_tick(&registry.extensions, &mut state, &mut systems);
        extensions_ready(&registry.extensions, &mut state)?;
        ensure!(
            !state.poisoned,
            "a structural batch unwound part way (restore a checkpoint or switch content)"
        );
        let event_bindings: EventBindings = if world_has_bindings(&state) {
            state.compiled.source.resource("runtime.bindings")?
        } else {
            EventBindings::default()
        };
        event_bindings.validate()?;
        let bound_seq = state
            .gameplay
            .as_ref()
            .and_then(|g| g.trace.back())
            .map_or(0, |t| t.seq);
        let has_calls = state.gameplay.as_ref().is_some_and(|g| {
            let c = &g.compiled;
            c.rules
                .iter()
                .flatten()
                .flat_map(|r| &r.ops)
                .chain(
                    c.nodes
                        .iter()
                        .flat_map(|n| n.enter.iter().chain(n.choices.iter().flat_map(|c| &c.ops))),
                )
                .any(|op| matches!(op, axiom_core::gameplay::Op::Call(_)))
        });
        let facing = crate::facing::Monitor::new(&state);
        let allowed_env_images =
            std::sync::Arc::new(crate::ibl::collect_world_env_images(&state.compiled));
        let lightmaps = crate::lightmap::Weights::of(&state.compiled)?;
        // Kick off non-blocking off-thread prewarming of any uncached IBL images so neither
        // interactive Play/Restart nor the render thread stalls on disk I/O. Not the lightmaps
        // nothing shows yet: a world may have many times the size of what it needs at once. Nor
        // those the game had switched off: the renderer asks for what it misses.
        // Their files may have changed as well, so an old decode or upload does not count.
        let dormant = lightmaps.dormant();
        let (later, at_start) = (allowed_env_images.iter().cloned()).partition(|path| {
            dormant.contains(path) || (dormant_before.contains(path) && lightmaps.only_atlas(path))
        });
        crate::ibl::prewarm_world_images_async(&at_start);
        for path in &later {
            crate::ibl::mark_env_image_changed(std::path::Path::new(path));
        }
        let build_timings = BuildTimings {
            compile_ms,
            shader_library_ms,
            systems_ms: ms(phase),
            total_ms: ms(started),
        };
        let player =
            axiom_core::settings::defaults(state.compiled.source.resources.get("game.settings"))?;
        if let Some(g) = &mut state.gameplay {
            g.settings = player;
        }
        Ok(Self {
            player,
            player_rev: 0,
            build_timings,
            system_build_ms,
            reconcile_timings: None,
            runtime_session: format!(
                "{:x}-{:x}-{:x}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)?
                    .as_nanos(),
                {
                    static SERIAL: std::sync::atomic::AtomicU64 =
                        std::sync::atomic::AtomicU64::new(0);
                    SERIAL.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
                }
            ),
            runtime_epoch: 1,
            state,
            rev,
            requested_rev: rev,
            activation_error: None,
            authored_visibility,
            registry,
            bound_seq,
            systems,
            bindings,
            settings,
            environment,
            shaders,
            materials: Default::default(),
            event_bindings,
            binding_fault: None,
            binding_calls: 0,
            has_calls,
            system_profile: None,
            facing,
            camera_override: None,
            debug_overlay: Default::default(),
            env_override: None,
            shadow_extent_override: None,
            env_blend: None,
            camera_trail: std::collections::VecDeque::new(),
            probe_bake_epoch: 0,
            probe_bakes: Default::default(),
            world_instance_id: {
                static WORLD_INST: std::sync::atomic::AtomicU64 =
                    std::sync::atomic::AtomicU64::new(1);
                WORLD_INST.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            },
            allowed_env_images,
            lightmaps,
        })
    }
    /// Prepare a complete replacement and migrate state before changing the active runtime.
    pub fn reconcile(&mut self, world: impl std::borrow::Borrow<World>, rev: i64) -> Result<()> {
        self.reconcile_checked(world, rev, |_| Ok(()))
    }
    pub(crate) fn shaders(&self) -> &std::sync::Arc<crate::shader::Prepared> {
        &self.shaders
    }
    pub(crate) fn reconcile_checked(
        &mut self,
        world: impl std::borrow::Borrow<World>,
        rev: i64,
        prepare: impl FnOnce(&Self) -> Result<()>,
    ) -> Result<()> {
        let started = std::time::Instant::now();
        self.requested_rev = rev;
        // Built and adopted on this thread: nothing spawns in between, no headroom needed.
        let next = Self::new_replacing(world, rev, self.registry.clone(), self.replacement(0));
        self.adopt(next, prepare, started).map(drop)
    }
    /// Migrates state from this runtime into a replacement built for a new revision (here
    /// or on a worker thread), runs `prepare` and swaps it in, returning the replaced
    /// runtime. On error this runtime stays active and records the activation error.
    pub(crate) fn adopt(
        &mut self,
        next: Result<Self>,
        prepare: impl FnOnce(&Self) -> Result<()>,
        started: std::time::Instant,
    ) -> Result<Self> {
        let prepared = (|| -> Result<Self> {
            let mut next = next?;
            let transfer = std::time::Instant::now();
            next.runtime_session = self.runtime_session.clone();
            // Simulation state only carries over within the same world. Another world (a
            // different `world.id`, e.g. switching content) starts fresh even when entity
            // IDs and authored values coincide; only handle generations stay monotonic so
            // a handle from the old world never resolves in the new one.
            let same_world = next.state.compiled.source.id == self.state.compiled.source.id;
            next.runtime_epoch = self.runtime_epoch + u64::from(!same_world);
            if !same_world {
                // A replacement built with `new_replacing` already starts above every
                // generation this runtime issued, so the handles its system factories saw
                // stay valid. Only one that is not (built by `new`, or this runtime spawned
                // past the headroom meanwhile) is renumbered here, as a last resort.
                let clash = next
                    .state
                    .ids
                    .iter()
                    .any(|id| id.generation < self.state.next_generation);
                next.state.next_generation =
                    next.state.next_generation.max(self.state.next_generation);
                if clash {
                    for id in &mut next.state.ids {
                        id.generation = next.state.next_generation;
                        next.state.next_generation += 1;
                    }
                }
            } else {
                self.transfer_state(&mut next)?;
            }
            begin_tick(
                &next.registry.extensions,
                &mut next.state,
                &mut next.systems,
            );
            extensions_ready(&next.registry.extensions, &mut next.state)?;
            if same_world {
                self.carry_player_settings(&mut next);
            }
            next.state.validate()?;
            let transfer_ms = ms(transfer);
            let phase = std::time::Instant::now();
            prepare(&next)?;
            next.reconcile_timings = Some(ReconcileTimings {
                build: next.build_timings,
                transfer_ms,
                prepare_ms: ms(phase),
                total_ms: ms(started),
            });
            Ok(next)
        })();
        match prepared {
            Ok(next) => Ok(std::mem::replace(self, next)),
            Err(e) => {
                self.activation_error = Some(error_response(&e));
                Err(e)
            }
        }
    }
    /// Carries simulation state from this runtime into `next`, a replacement for a new
    /// revision of the same world: tick, random stream, pending events, entity handles and
    /// live values (matched by entity ID), custom columns, native system state, runtime extensions (by their transfer hooks),
    /// event batches and input contexts.
    fn transfer_state(&self, next: &mut Self) -> Result<()> {
        ensure!(
            !self.state.poisoned,
            "cannot carry over simulation state: a structural batch unwound part way (restore a checkpoint or switch content)"
        );
        {
            next.state.tick = self.state.tick;
            next.state.queued_call_stats = self.state.queued_call_stats.clone();
            // Calls queued between scheduling points (pointer input, host code) run at the next
            // one; the new world validates them then and counts failures.
            next.state.queued_calls = self.state.queued_calls.clone();
            next.state.queued_call_count = self.state.queued_call_count;
            next.camera_override = self.camera_override.clone();
            next.debug_overlay = self.debug_overlay.clone();
            let env_allowed = |env: &axiom_core::RenderEnvironment| match &env.sky {
                Some(axiom_core::Sky::Equirectangular { path, .. }) => {
                    next.allowed_env_images.contains(path)
                }
                _ => true,
            };
            next.env_override = self.env_override.clone().filter(env_allowed);
            next.shadow_extent_override = self.shadow_extent_override;
            next.env_blend = self
                .env_blend
                .clone()
                .filter(|b| b.ends.iter().all(env_allowed));
            next.probe_bake_epoch = self.probe_bake_epoch;
            next.probe_bakes = self.probe_bakes.clone();
            next.lightmaps.carry(&self.lightmaps);
            next.materials.carry(&self.materials, &next.shaders);
            next.state.scene_active_override =
                self.state.scene_active_override.as_ref().and_then(|flags| {
                    remap_scene_flags(
                        &self.state.compiled.source.scenes,
                        flags,
                        &next.state.compiled.source.scenes,
                    )
                });
            if next.state.scene_active_override.is_some() {
                next.state.sync_scenes();
            }
            if next.state.compiled.source.id == self.state.compiled.source.id {
                next.world_instance_id = self.world_instance_id;
                // Plays queued but not applied yet survive the edit while their player and
                // clip do; a play the new runtime queued while starting is newer and wins.
                // Systems that drop their own cues on a reload remove them in `transfer`.
                let cues = &mut next.state.animation_cues;
                let started = std::mem::take(&mut cues.pending);
                let carried: Vec<_> = self
                    .state
                    .animation_cues
                    .pending
                    .iter()
                    .filter(|c| {
                        cues.catalog
                            .get(&c.entity)
                            .is_some_and(|clips| clips.contains_key(&c.clip))
                            && !started.iter().any(|s| s.entity == c.entity)
                    })
                    .cloned()
                    .collect();
                cues.pending = carried.into_iter().chain(started).collect();
            }
            // Content edits continue the random stream; editing the seed restarts it.
            if next.state.compiled.source.resources.get("core.rng")
                == self.state.compiled.source.resources.get("core.rng")
            {
                next.state.rng = self.state.rng;
            }
            if let Some(g) = &mut next.state.gameplay {
                for event in &mut g.pending {
                    event.due = event
                        .due
                        .checked_add(next.state.tick)
                        .context("event tick overflow")?;
                }
                for trace in &mut g.trace {
                    trace.tick = trace.tick.saturating_add(next.state.tick);
                }
            }
            // A replacement from `new_replacing` already holds these handles (its system
            // factories saw them); one built by `new` gets them here.
            next.state.next_generation = next.state.next_generation.max(self.state.next_generation);
            for e in &next.state.compiled.entities {
                // A slot the replacement already freed (a system despawned in `world_ready`)
                // holds no entity to carry over.
                if e.id.is_empty() {
                    continue;
                }
                if let Some(&old) = self.state.compiled.indices.get(&e.id) {
                    let new = next.state.compiled.indices[&e.id];
                    next.state.ids[new] = self.state.ids[old];
                    next.state.control_suppression[new] = self.state.control_suppression[old];
                    if e.transform == self.state.compiled.entities[old].transform {
                        next.state.transforms[new] = self.state.transforms[old].clone();
                    }
                } else {
                    let new = next.state.compiled.indices[&e.id];
                    // A new entity keeps the fresh handle `new_replacing` gave it; one that
                    // could equal a handle of this runtime (built by `new`) gets another.
                    if next.state.ids[new].generation < self.state.next_generation {
                        next.state.ids[new].generation = next.state.next_generation;
                        next.state.next_generation += 1;
                    }
                }
            }
            for (name, table) in &mut next.state.columns {
                if next.state.compiled.source.component_schemas.get(name)
                    != self.state.compiled.source.component_schemas.get(name)
                {
                    continue;
                }
                if let Some(previous) = self.state.columns.get(name) {
                    let rows = previous
                        .entities
                        .iter()
                        .enumerate()
                        .map(|(row, slot)| (*slot, row))
                        .collect::<BTreeMap<_, _>>();
                    for (row, &slot) in table.entities.iter().enumerate() {
                        let entity = &next.state.compiled.entities[slot];
                        if let Some(&old_slot) = self.state.compiled.indices.get(&entity.id) {
                            if entity.components.get(name)
                                != self.state.compiled.entities[old_slot].components.get(name)
                            {
                                continue;
                            }
                            if let Some(&old_row) = rows.get(&old_slot) {
                                for (field, column) in &mut table.fields {
                                    let old_column = &previous.fields[field];
                                    match (column, old_column) {
                                        (Column::Entity(dst), Column::Entity(src)) => {
                                            let target = src[old_row]
                                                .and_then(|i| self.state.compiled.entities.get(i))
                                                .and_then(|e| {
                                                    next.state.compiled.indices.get(&e.id)
                                                })
                                                .copied();
                                            if target.is_some() || src[old_row].is_none() {
                                                dst[row] = target;
                                            }
                                        }
                                        (column, old) => {
                                            column.preserve_scalar(row, old, old_row);
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
            // Extension state the old world had (e.g. health, committed combat events waiting for
            // bus room) moves by its owner's rules first: the systems' own transfer below and the
            // event bus see it already carried over.
            for (key, spec) in &self.registry.extensions {
                if let Some(transfer) = spec.transfer.filter(|_| self.state.has_extension(key)) {
                    transfer(&self.state, &mut next.state)?;
                }
            }
            let slots_before_transfer = next.state.compiled.len();
            for (id, system) in &mut next.systems {
                if let Some((_, old)) = self.systems.iter().find(|(name, _)| name == id) {
                    system.transfer(old.as_ref(), &self.state, &mut next.state)?;
                }
            }
            // Systems may re-create their runtime-produced entities during transfer.
            for (slot, entity) in next
                .state
                .compiled
                .entities
                .iter()
                .enumerate()
                .skip(slots_before_transfer)
            {
                if let Some(&old) = self.state.compiled.indices.get(&entity.id) {
                    next.state.control_suppression[slot] = self.state.control_suppression[old];
                }
            }
            next.state.events.transfer(&self.state.events)?;
            if let (Some(previous), Some(contexts)) =
                (&self.state.contexts, &mut next.state.contexts)
            {
                contexts.transfer(previous);
            }
        }
        // The carried-over transforms are the new monitor's starting point.
        next.facing = crate::facing::Monitor::new(&next.state);
        Ok(())
    }
    pub fn step(&mut self, input: &ActionMap) {
        if self.state.events.fault.is_some() || self.state.poisoned {
            return;
        }
        // An open pause page (plan M6) stops the fixed step: UI, scenarios and loopback alike.
        // Gameplay commands still apply (they do not run through the step), so the page's
        // own buttons can close it.
        if self.ui_paused() {
            return;
        }
        self.state.tick += 1;
        begin_tick(
            &self.registry.extensions,
            &mut self.state,
            &mut self.systems,
        );
        // A callback may catch a panic from a structural batch: nothing more of this tick
        // runs on the half-applied state (Codex review round 18).
        if self.state.poisoned {
            return;
        }
        if let Some(contexts) = &mut self.state.contexts {
            contexts.step(input.pressed("context.next"));
        }
        let empty = ActionMap::default();
        for (index, (id, system)) in self.systems.iter_mut().enumerate() {
            if self.state.poisoned {
                return;
            }
            let input = if self.state.contexts.as_ref().is_none_or(|c| c.routes(id)) {
                input
            } else {
                &empty
            };
            if self.state.contexts.as_ref().is_some_and(|c| !c.routes(id)) {
                system.input_lost();
            }
            match &mut self.system_profile {
                Some(profile) => {
                    let started = std::time::Instant::now();
                    system.step(&mut self.state, input);
                    if let Some(slot) = profile.get_mut(index) {
                        *slot += started.elapsed().as_secs_f64() * 1000.0;
                    }
                }
                None => system.step(&mut self.state, input),
            }
        }
        for (_, system) in &mut self.systems {
            if self.state.poisoned {
                return;
            }
            system.resolve_tick(&mut self.state);
        }
        for (_, system) in &mut self.systems {
            if self.state.poisoned {
                return;
            }
            system.commit_tick(&mut self.state);
        }
        if self.state.poisoned {
            return;
        }
        let routed = |state: &RuntimeState, systems: &[(String, Box<dyn RuntimeSystem>)]| {
            systems
                .iter()
                .any(|(id, _)| !state.events.for_consumer(id).is_empty())
        };
        if self.state.events.fault.is_none()
            && !self.state.events.pending.is_empty()
            && !routed(&self.state, &self.systems)
        {
            // No system consumes any pending event (receive_events with no events is a
            // no-op), so delivery cannot fail and needs no transactional copy.
            self.state.events.acknowledge();
        }
        if self.state.events.fault.is_none() && !self.state.events.pending.is_empty() {
            let mut prepared = self.state.duplicate();
            let result = self.systems.iter().try_for_each(|(id, system)| {
                // A consumer that caught a batch panic: the next one must not see the copy.
                ensure!(
                    !prepared.poisoned,
                    "event delivery left a structural batch half-applied"
                );
                let events = prepared.events.for_consumer(id);
                system.receive_events(&mut prepared, &events)
            });
            match result {
                // A consumer that caught a panic from a structural batch returns a
                // half-applied copy: discard it like a failed delivery.
                Ok(()) if prepared.poisoned => {
                    self.state.events.fault = Some(error_response(&anyhow::anyhow!(
                        "event delivery left a structural batch half-applied"
                    )))
                }
                Ok(()) => {
                    prepared.events.acknowledge();
                    self.state = prepared;
                }
                Err(error) => self.state.events.fault = Some(error_response(&error)),
            }
        }
        for (_, system) in &mut self.systems {
            if self.state.poisoned {
                return;
            }
            system.finish_step(&mut self.state);
        }
        if self.state.poisoned {
            return;
        }
        self.dispatch_bindings();
        self.dispatch_calls();
        if self.state.poisoned {
            return;
        }
        if let Some(g) = &mut self.state.gameplay {
            g.step_fade();
        }
        if let Some(blend) = &mut self.env_blend {
            blend.elapsed += FIXED_DT;
            if blend.elapsed >= blend.duration {
                self.env_blend = None;
            }
        }
        self.lightmaps.step();
        self.facing.step(&self.state);
        if self.debug_overlay.camera_trail {
            let eye = if let Some(ov) = &self.camera_override {
                Some(ov.eye)
            } else {
                self.state
                    .compiled
                    .entities
                    .iter()
                    .enumerate()
                    .find(|(i, e)| {
                        self.state.compiled.enabled[*i]
                            && e.camera.as_ref().is_some_and(|c| c.active)
                    })
                    .and_then(|(i, _)| self.state.transforms[i].as_ref())
                    .map(|t| Vec3::from_array(t.position))
            };
            if let Some(p) = eye.filter(|p| p.is_finite()) {
                if self
                    .camera_trail
                    .back()
                    .is_none_or(|prev| prev.distance_squared(p) >= 0.0625)
                {
                    if self.camera_trail.len() >= 128 {
                        self.camera_trail.pop_front();
                    }
                    self.camera_trail.push_back(p);
                }
            }
        }
    }
    /// Whether a system acts on screen pointer events (see `RuntimeSystem::uses_screen_pointer`).
    pub fn uses_screen_pointer(&self) -> bool {
        self.systems.iter().any(|(_, s)| s.uses_screen_pointer())
    }
    /// IDs of the installed systems in step order.
    pub fn system_ids(&self) -> impl ExactSizeIterator<Item = &str> {
        self.systems.iter().map(|(id, _)| id.as_str())
    }
    /// Lets the systems prepare a drawn frame ([`RuntimeSystem::before_frame`]). A host calls it
    /// once before [`Self::render_frame`].
    pub fn before_frame(&mut self, seconds: f32) {
        if self.state.poisoned {
            return;
        }
        for (_, system) in &mut self.systems {
            system.before_frame(&self.state, seconds);
        }
    }
    /// Starts or stops measuring each system's `step` wall time (debug tooling; the
    /// simulation is unchanged). Turning it on allocates one slot per system, once.
    pub fn set_system_profiling(&mut self, on: bool) {
        match (on, self.system_profile.is_some()) {
            (true, false) => self.system_profile = Some(vec![0.0; self.systems.len()]),
            (false, true) => self.system_profile = None,
            _ => {}
        }
    }
    /// Milliseconds each system spent in `step` since the last call (step order), then
    /// zeroes them. Empty when profiling is off.
    pub fn take_system_profile(&mut self, mut each: impl FnMut(usize, f64)) {
        if let Some(profile) = &mut self.system_profile {
            for (index, ms) in profile.iter_mut().enumerate() {
                each(index, *ms);
                *ms = 0.0;
            }
        }
    }
    pub fn pointer(&mut self, dx: f32, dy: f32) {
        for (id, system) in &mut self.systems {
            if self.state.contexts.as_ref().is_none_or(|c| c.routes(id)) {
                system.pointer(dx, dy);
            }
        }
    }
    pub fn screen_pointer(
        &mut self,
        kind: PointerKind,
        screen: [f32; 2],
        aspect: f32,
        additive: bool,
    ) -> Result<()> {
        // Pointer handlers issue gameplay commands: refused on a poisoned state like commands.
        ensure!(
            !self.state.poisoned,
            "a structural batch unwound part way (restore a checkpoint or switch content)"
        );
        ensure!(
            aspect.is_finite() && aspect > 0.0 && screen.iter().all(|v| v.is_finite()),
            "invalid screen pointer"
        );
        let Some((slot, camera)) =
            self.state
                .compiled
                .entities
                .iter()
                .enumerate()
                .find_map(|(i, e)| {
                    let camera = e.camera.as_ref()?;
                    let [x, y, w, h] = camera.viewport;
                    (self.state.compiled.enabled[i]
                        && camera.active
                        && self.state.contexts.as_ref().is_none_or(|c| c.camera(&e.id))
                        && screen[0] >= x
                        && screen[0] <= x + w
                        && screen[1] >= y
                        && screen[1] <= y + h)
                        .then_some((i, camera))
                })
        else {
            return Ok(());
        };
        let mut model = self.state.transforms[slot]
            .as_ref()
            .map_or(Mat4::IDENTITY, Transform::matrix);
        let mut parent = self.state.compiled.parents[slot];
        while let Some(i) = parent {
            model = self.state.transforms[i]
                .as_ref()
                .map_or(Mat4::IDENTITY, Transform::matrix)
                * model;
            parent = self.state.compiled.parents[i];
        }
        let eye = model.transform_point3(Vec3::ZERO);
        let forward = model.transform_vector3(-Vec3::Z).normalize();
        let up = model.transform_vector3(Vec3::Y).normalize();
        let [x, y, w, h] = camera.viewport;
        let projection = match camera.projection {
            Projection::Perspective { fov_degrees } => Mat4::perspective_rh(
                fov_degrees.to_radians(),
                aspect * w / h,
                camera.near,
                camera.far,
            ),
            Projection::Orthographic { height } => Mat4::orthographic_rh(
                -height * aspect * w / h * 0.5,
                height * aspect * w / h * 0.5,
                -height * 0.5,
                height * 0.5,
                camera.near,
                camera.far,
            ),
        };
        let inverse = (projection * Mat4::look_at_rh(eye, eye + forward, up)).inverse();
        let ndc = Vec3::new(
            (screen[0] - x) / w * 2.0 - 1.0,
            1.0 - (screen[1] - y) / h * 2.0,
            0.0,
        );
        let near = inverse.project_point3(ndc);
        let far = inverse.project_point3(Vec3::new(ndc.x, ndc.y, 1.0));
        let pointer = ScreenPointer {
            kind,
            screen,
            origin: near.to_array(),
            direction: (far - near).normalize().to_array(),
            additive,
        };
        for (id, system) in &mut self.systems {
            if self.state.contexts.as_ref().is_none_or(|c| c.routes(id)) {
                system.screen_pointer(&mut self.state, &pointer)?;
            }
        }
        // Pointer-driven rules run immediately; plugin calls wait for the next scheduling point.
        self.dispatch_call_rounds(false);
        Ok(())
    }
    pub fn pointer_allowed(&self) -> bool {
        self.state.events.fault.is_none()
            && self
                .state
                .contexts
                .as_ref()
                .map_or(self.bindings.capture_pointer, |c| c.capture())
            && self.systems.iter().all(|(_, s)| s.pointer_allowed())
    }
    pub(crate) fn pointer_drag(&self) -> bool {
        self.state.events.fault.is_none()
            && self.systems.iter().any(|(id, system)| {
                self.state.contexts.as_ref().is_none_or(|c| c.routes(id)) && system.pointer_drag()
            })
    }
    /// Whether an open `ui.document` page pauses the simulation (plan M6).
    pub fn ui_paused(&self) -> bool {
        self.state.gameplay.as_ref().is_some_and(|g| g.paused())
    }

    /// The top open `ui.document` page (plan M6).
    pub fn top_page(&self) -> Option<&str> {
        self.state
            .gameplay
            .as_ref()?
            .pages
            .last()
            .map(String::as_str)
    }

    /// The page Esc (gamepad Start) opens and closes, and whether it is open now (plan M6).
    pub fn escape_page(&self) -> Option<(String, bool)> {
        let g = self.state.gameplay.as_ref()?;
        let (id, _) = g
            .compiled
            .ui
            .as_ref()?
            .pages
            .iter()
            .find(|(_, p)| p.escape)?;
        Some((id.clone(), g.pages.contains(id)))
    }

    /// The HUDs of the systems that take input now, with the systems' IDs, in schedule order.
    pub fn huds(&self) -> impl Iterator<Item = (&str, &dyn crate::plugin_hud::Hud)> {
        self.systems.iter().filter_map(|(id, system)| {
            let routed = self.state.contexts.as_ref().is_none_or(|c| c.routes(id));
            system
                .hud()
                .filter(|_| routed)
                .map(|hud| (id.as_str(), hud))
        })
    }

    /// The key that goes to the next input context.
    pub(crate) fn next_context_key(&self) -> Option<&str> {
        let key = self.bindings.buttons.get("context.next");
        key.map(String::as_str)
    }

    /// Sets or clears the engine-level camera override (used by `camera.override` & `snapshot`).
    pub fn set_camera_override(&mut self, ov: Option<CameraOverride>) {
        self.camera_override = ov;
    }
    /// Active debug render overlay settings.
    pub fn debug_overlay(&self) -> &crate::presentation::DebugOverlay {
        &self.debug_overlay
    }
    pub fn debug_overlay_mut(&mut self) -> &mut crate::presentation::DebugOverlay {
        &mut self.debug_overlay
    }
    pub fn set_debug_overlay(&mut self, overlay: crate::presentation::DebugOverlay) {
        self.debug_overlay = overlay;
    }
    /// Sets active scenes by scene IDs (for `snapshot --camera-script` or runtime switching).
    pub fn set_active_scenes(&mut self, active_ids: Option<&[String]>) {
        // The legacy host API skips unknown IDs, including in a mixed list.
        let _ = self.state.update_active_scenes(active_ids, false);
    }

    /// Returns any lighting budget warnings produced by the currently active combination of scenes.
    pub fn active_lighting_budget_warnings(&self) -> Vec<String> {
        let active_lights = self
            .state
            .compiled
            .entities
            .iter()
            .enumerate()
            .filter(|(i, _)| self.state.compiled.enabled[*i])
            .filter_map(|(_, e)| e.light.as_ref().filter(|l| l.enabled))
            .map(|l| (l.kind, l.shadows));
        axiom_core::light::active_light_budget_warnings(active_lights)
    }
    /// Hides or shows an entity by ID (restored cleanly by clearing `disabled_entities`).
    pub fn set_entity_hidden(&mut self, entity: &str, hidden: bool) -> bool {
        self.state.set_entity_enabled(entity, !hidden).is_ok()
    }
    /// Effective render environment: world base -> active scenes' `environment` -> runtime override/blend.
    pub fn effective_environment(&self) -> axiom_core::RenderEnvironment {
        let mut env = self.environment.clone();
        let active = self.state.active_scene_flags();
        for (scene, &is_active) in self.state.compiled.source.scenes.iter().zip(&active) {
            if is_active {
                if let Some(scene_env) = &scene.environment {
                    env = env.merged(scene_env);
                }
            }
        }
        if let Some(blend) = &self.env_blend {
            let fade = blend.fade();
            return lerp_env(&fade.ends[0], &fade.ends[1], fade.t);
        }
        if let Some(ov) = &self.env_override {
            env = env.merged(ov);
        }
        env
    }
    /// The effective environment as the start of another fade. Two skies that are mixed now,
    /// or an ambient and none, are nothing to start from: it is the one that shows more.
    fn environment_to_fade_from(&self) -> axiom_core::RenderEnvironment {
        let mut from = self.effective_environment();
        if let Some(fade) = self.env_blend.as_ref().map(EnvBlend::fade) {
            let more = &fade.ends[usize::from(fade.t >= 0.5)];
            if fade.mixes_sky() {
                from.sky = more.sky.clone();
            }
            if fade.ends.iter().any(|end| end.ambient.is_none()) {
                from.ambient = more.ambient.clone();
            }
        }
        from
    }
    /// Effective render settings (incorporating active scene `shadow_extent` and
    /// `shadow_distance` & runtime override).
    pub fn effective_settings(&self) -> RenderSettings {
        let mut settings = self.settings.clone();
        let active = self.state.active_scene_flags();
        for (scene, &is_active) in self.state.compiled.source.scenes.iter().zip(&active) {
            if is_active {
                if let Some(ext) = scene.shadow_extent {
                    settings.shadow_extent = ext;
                }
                if let Some(far) = scene.shadow_distance {
                    settings.shadow_distance = Some(far).filter(|far| *far > 0.0);
                }
            }
        }
        if let Some(ext) = self.shadow_extent_override {
            settings.shadow_extent = ext;
        }
        settings
    }
    /// A frame that draws only the interface (no views, nothing extracted).
    pub fn interface_frame(&self) -> RenderFrame {
        RenderFrame {
            draw_world: false,
            tick: self.state.tick,
            settings: self.effective_settings(),
            instances: vec![],
            views: vec![],
            meshes: vec![],
            near_fades: vec![],
            rooms: None,
            materials: self.materials.frame(),
            shaders: self.shaders.clone(),
            cube_materials: vec![],
            vfx: Default::default(),
            lights: vec![],
            scene_lights: vec![],
            environment: self.effective_environment(),
            environment_fade: None,
            mirrors: vec![],
            postfx: vec![],
            shadow_center: None,
            debug_overlay: self.debug_overlay.clone(),
            debug_lines: vec![],
            probes: vec![],
            declared_env_images: self.allowed_env_images.clone(),
            lightmaps: self.lightmaps.frame(),
            world_rev: self.rev as u64,
            world_instance_id: self.world_instance_id,
            probe_bake_epoch: self.probe_bake_epoch,
            probe_bakes: self.probe_bakes.clone(),
        }
    }
    /// What the sun shadow map is centred on (`None`: the world origin).
    fn shadow_center(&self, frame: &RenderFrame) -> Option<Vec3> {
        if let Some(ov) = &self.camera_override {
            return Some(ov.target);
        }
        if !frame.settings.shadow_follow_camera {
            return None;
        }
        let v = frame.views.first()?;
        let look_dist = (frame.settings.shadow_extent * 0.4).min(12.0);
        Some(v.eye + v.forward * look_dist)
    }
    pub fn render_frame(&self) -> RenderFrame {
        self.extract(Culling::Views(&[]))
    }
    /// [`Self::render_frame`] for a host that also shows it from `others`: what they see is kept.
    pub(crate) fn render_frame_seen_by(&self, others: &[RenderView]) -> RenderFrame {
        self.extract(Culling::Views(others))
    }
    /// [`Self::render_frame`] with all that is there, whether a camera sees it or not.
    pub fn render_frame_of_all(&self) -> RenderFrame {
        self.extract(Culling::Nothing)
    }
    pub(crate) fn every_mesh(&self) -> Vec<crate::presentation::MeshFrame> {
        self.render_frame_of_all().meshes
    }
    fn extract(&self, culling: Culling<'_>) -> RenderFrame {
        let matrices = self.state.matrices();
        let settings = self.effective_settings();
        let environment = self.effective_environment();
        let mut frame = RenderFrame {
            draw_world: true,
            tick: self.state.tick,
            settings,
            instances: vec![],
            views: vec![],
            meshes: vec![],
            near_fades: vec![],
            rooms: None,
            materials: self.materials.frame(),
            shaders: self.shaders.clone(),
            cube_materials: vec![],
            vfx: Default::default(),
            lights: vec![],
            scene_lights: vec![],
            environment,
            environment_fade: self.env_blend.as_ref().map(EnvBlend::fade),
            mirrors: vec![],
            postfx: vec![],
            shadow_center: None,
            debug_overlay: self.debug_overlay.clone(),
            debug_lines: vec![],
            probes: vec![],
            declared_env_images: self.allowed_env_images.clone(),
            lightmaps: self.lightmaps.frame(),
            world_rev: self.rev as u64,
            world_instance_id: self.world_instance_id,
            probe_bake_epoch: self.probe_bake_epoch,
            probe_bakes: self.probe_bakes.clone(),
        };
        for (i, e) in self.state.compiled.entities.iter().enumerate() {
            if !self.state.compiled.enabled[i] {
                continue;
            }
            if let Some(mesh) = &e.mesh {
                let start = frame.instances.len() as u32;
                frame.instances.extend(mesh.parts.iter().map(|p| {
                    let mut instance = Instance::part(matrices[i], p);
                    [instance.material[2], instance.material[3]] =
                        crate::presentation::surface_params(e.surface);
                    instance
                }));
                if let Some(material) = &e.material {
                    let end = frame.instances.len() as u32;
                    if let Some((range, _)) = frame
                        .cube_materials
                        .last_mut()
                        .filter(|(r, id)| r.end == start && *id == material.id)
                    {
                        range.end = end;
                    } else {
                        frame.cube_materials.push((start..end, material.id.clone()));
                    }
                }
            }
            if let Some(light) = e.light.as_ref().filter(|l| l.enabled) {
                let m = matrices[i];
                let (direction, right) = crate::presentation::light_axes(&m);
                frame.scene_lights.push(crate::presentation::SceneLight {
                    id: e.id.clone(),
                    light: light.clone(),
                    position: m.transform_point3(Vec3::ZERO),
                    direction,
                    right,
                });
            }
            if let Some(probe) = e.reflection_probe.as_ref().filter(|p| p.enabled) {
                let pos = matrices[i].transform_point3(Vec3::ZERO);
                frame.probes.push(crate::presentation::SceneProbe {
                    id: e.id.clone(),
                    probe: probe.clone(),
                    position: pos,
                });
                if self.debug_overlay.probes || self.debug_overlay.lights {
                    let ext = Vec3::from_array(probe.box_extents);
                    crate::presentation::DebugLine::push_aabb(
                        &mut frame.debug_lines,
                        (pos - ext).to_array(),
                        (pos + ext).to_array(),
                        [0.2, 0.85, 1.0, 0.9],
                    );
                    if probe.blend_distance > 0.05 {
                        let inner =
                            (ext - Vec3::splat(probe.blend_distance)).max(Vec3::splat(0.05));
                        crate::presentation::DebugLine::push_aabb(
                            &mut frame.debug_lines,
                            (pos - inner).to_array(),
                            (pos + inner).to_array(),
                            [0.4, 0.95, 0.85, 0.55],
                        );
                    }
                    crate::presentation::DebugLine::push_sphere(
                        &mut frame.debug_lines,
                        pos,
                        0.3,
                        [0.85, 0.95, 1.0, 0.95],
                    );
                }
            }
            if let Some(mirror) = e.planar_reflection.as_ref().filter(|m| m.enabled) {
                frame.mirrors.push(crate::planar::SceneMirror {
                    id: e.id.clone(),
                    mirror: mirror.clone(),
                    model: matrices[i],
                });
            }
            if let Some(camera) = &e.camera {
                if camera.active {
                    frame.views.push(RenderView {
                        id: e.id.clone(),
                        eye: matrices[i].transform_point3(Vec3::ZERO),
                        forward: matrices[i].transform_vector3(-Vec3::Z).normalize(),
                        up: matrices[i].transform_vector3(Vec3::Y).normalize(),
                        camera: camera.clone(),
                        instances: vec![],
                    });
                }
            }
            if self.debug_overlay.colliders {
                let pos = matrices[i].transform_point3(Vec3::ZERO);
                if let Some(c) = &e.collider {
                    let c_pos = pos;
                    let color = if c.sensor {
                        [0.2, 0.95, 0.45, 0.95]
                    } else {
                        [1.0, 0.35, 0.18, 0.95]
                    };
                    match c.shape {
                        axiom_core::ColliderShape::Box { half_extents } => {
                            let h = Vec3::from_array(half_extents);
                            crate::presentation::DebugLine::push_aabb(
                                &mut frame.debug_lines,
                                (c_pos - h).to_array(),
                                (c_pos + h).to_array(),
                                color,
                            );
                        }
                        axiom_core::ColliderShape::Sphere { radius } => {
                            crate::presentation::DebugLine::push_sphere(
                                &mut frame.debug_lines,
                                c_pos,
                                radius,
                                color,
                            );
                        }
                        axiom_core::ColliderShape::Capsule {
                            half_height,
                            radius,
                        } => {
                            let h = Vec3::new(radius, half_height + radius, radius);
                            crate::presentation::DebugLine::push_aabb(
                                &mut frame.debug_lines,
                                (c_pos - h).to_array(),
                                (c_pos + h).to_array(),
                                color,
                            );
                        }
                        axiom_core::ColliderShape::Mesh { .. }
                        | axiom_core::ColliderShape::Convex { .. } => {
                            let lines = &mut frame.debug_lines;
                            let line = |a: Vec3, b: Vec3| {
                                lines.push(crate::presentation::DebugLine {
                                    start: a.to_array(),
                                    end: b.to_array(),
                                    color,
                                })
                            };
                            let source = &self.state.compiled.source;
                            crate::collision::outline(source, &c.shape, matrices[i], 500, line);
                        }
                    }
                }
                if let Some(b) = e.components.get("nav.blocker").and_then(|v| {
                    serde_json::from_value::<axiom_core::blocker::NavBlocker>(v.clone()).ok()
                }) {
                    let cx = pos.x + b.offset[0];
                    let cz = pos.z + b.offset[1];
                    crate::presentation::DebugLine::push_aabb(
                        &mut frame.debug_lines,
                        [cx - b.half[0], pos.y, cz - b.half[1]],
                        [cx + b.half[0], pos.y + 2.0, cz + b.half[1]],
                        [1.0, 0.55, 0.12, 0.95],
                    );
                }
            }
            if self.debug_overlay.zones {
                if let Some(tz) = &e.trigger {
                    let pos = matrices[i].transform_point3(Vec3::ZERO);
                    let color = [0.22, 0.95, 0.58, 0.9];
                    match tz.shape {
                        axiom_core::trigger::TriggerShape::Box => {
                            let h = Vec3::from_array(tz.half_extents.unwrap_or([1.0; 3]));
                            crate::presentation::DebugLine::push_aabb(
                                &mut frame.debug_lines,
                                (pos - h).to_array(),
                                (pos + h).to_array(),
                                color,
                            );
                        }
                        axiom_core::trigger::TriggerShape::Sphere => {
                            crate::presentation::DebugLine::push_sphere(
                                &mut frame.debug_lines,
                                pos,
                                tz.radius.unwrap_or(1.5),
                                color,
                            );
                        }
                    }
                }
            }
        }
        let shown = |v: &RenderView| {
            let contexts = self.state.contexts.as_ref();
            contexts.is_none_or(|c| c.camera(&v.id))
        };
        // Nothing is kept or left out for a camera that is not shown.
        frame.views.retain(shown);
        // Systems cull by the shadow centre; the views can still change until they are done.
        let shadow_center = self.shadow_center(&frame);
        frame.shadow_center = shadow_center;
        let override_view = self.camera_override.as_ref().map(CameraOverride::view);
        let mut unused = vec![];
        match culling {
            Culling::Views(others) => {
                let others = others.iter().chain(&override_view);
                frame.views.extend(others.map(|v| RenderView {
                    id: ONLY_CULLS.into(),
                    ..v.clone()
                }));
                // What is only seen in a mirror.
                let mirrored = (frame.views.iter())
                    .flat_map(|v| crate::planar::views(&frame.mirrors, v))
                    .collect::<Vec<_>>();
                frame.views.extend(mirrored);
            }
            Culling::Nothing => std::mem::swap(&mut frame.views, &mut unused),
        }
        for (_, s) in &self.systems {
            s.extract(&self.state, &mut frame);
        }
        frame.views.retain(|v| v.id != ONLY_CULLS);
        frame.views.append(&mut unused);
        frame.views.retain(shown);
        if let Some(view) = override_view {
            frame.views = vec![view];
            frame.shadow_center = shadow_center;
        } else if frame.shadow_center == shadow_center {
            // No system chose another one.
            frame.shadow_center = self.shadow_center(&frame);
        }
        if self.debug_overlay.camera_trail && self.camera_trail.len() >= 2 {
            let mut iter = self.camera_trail.iter();
            if let Some(mut prev) = iter.next().copied() {
                for &next in iter {
                    frame.debug_lines.push(crate::presentation::DebugLine {
                        start: prev.to_array(),
                        end: next.to_array(),
                        color: [0.25, 0.95, 1.0, 0.95],
                    });
                    prev = next;
                }
            }
        }
        if self.debug_overlay.lights {
            for sl in &frame.scene_lights {
                let col = [
                    sl.light.color[0].clamp(0.25, 1.0),
                    sl.light.color[1].clamp(0.25, 1.0),
                    sl.light.color[2].clamp(0.25, 1.0),
                    0.9,
                ];
                match sl.light.kind {
                    axiom_core::LightKind::Point => {
                        crate::presentation::DebugLine::push_sphere(
                            &mut frame.debug_lines,
                            sl.position,
                            sl.light.range.unwrap_or(1.0),
                            col,
                        );
                    }
                    axiom_core::LightKind::Spot => {
                        let range = sl.light.range.unwrap_or(1.0);
                        let outer = sl
                            .light
                            .spot
                            .as_ref()
                            .map_or(35.0_f32, |s| s.outer_degrees)
                            .to_radians()
                            * 0.5;
                        let base_r = range * outer.tan().min(4.0);
                        let end = sl.position + sl.direction * range;
                        let up = sl.direction.cross(sl.right).normalize_or(Vec3::Y);
                        crate::presentation::DebugLine::push_circle(
                            &mut frame.debug_lines,
                            end,
                            sl.right,
                            up,
                            base_r,
                            16,
                            col,
                        );
                        for k in 0..4 {
                            let a = k as f32 * std::f32::consts::FRAC_PI_2;
                            let rim = end + (sl.right * a.cos() + up * a.sin()) * base_r;
                            frame.debug_lines.push(crate::presentation::DebugLine {
                                start: sl.position.to_array(),
                                end: rim.to_array(),
                                color: col,
                            });
                        }
                    }
                    axiom_core::LightKind::Area => {
                        let (hw, hh) = sl
                            .light
                            .area
                            .as_ref()
                            .map_or((0.5, 0.5), |a| (a.size[0] * 0.5, a.size[1] * 0.5));
                        let up = sl.direction.cross(sl.right).normalize_or(Vec3::Y);
                        let c0 = sl.position - sl.right * hw - up * hh;
                        let c1 = sl.position + sl.right * hw - up * hh;
                        let c2 = sl.position + sl.right * hw + up * hh;
                        let c3 = sl.position - sl.right * hw + up * hh;
                        for (a, b) in [(c0, c1), (c1, c2), (c2, c3), (c3, c0)] {
                            frame.debug_lines.push(crate::presentation::DebugLine {
                                start: a.to_array(),
                                end: b.to_array(),
                                color: col,
                            });
                        }
                        crate::presentation::DebugLine::push_circle(
                            &mut frame.debug_lines,
                            sl.position,
                            sl.right,
                            sl.direction,
                            sl.light.range.unwrap_or(1.0),
                            16,
                            [col[0], col[1], col[2], 0.45],
                        );
                    }
                    axiom_core::LightKind::Directional => {
                        let end = sl.position + sl.direction * 3.0;
                        frame.debug_lines.push(crate::presentation::DebugLine {
                            start: sl.position.to_array(),
                            end: end.to_array(),
                            color: [1.0, 0.95, 0.4, 1.0],
                        });
                    }
                }
            }
        }
        frame
    }
    pub fn observation(&self) -> Observation {
        let mut metrics = BTreeMap::new();
        for (key, spec) in &self.registry.extensions {
            if let Some(value) = spec.observe.and_then(|observe| observe(&self.state)) {
                metrics.insert(key.clone(), value);
            }
        }
        if let Some(contexts) = &self.state.contexts {
            metrics.insert("input".into(), contexts.observation());
        }
        if let Some(packages) = &self.state.compiled.source.packages {
            metrics.insert("events".into(), self.state.events.observation());
            metrics.insert("packages".into(), packages.summary());
        }
        for (_, s) in &self.systems {
            metrics.extend(s.metrics());
        }
        metrics.insert(
            "queued_calls".into(),
            serde_json::json!(self.state.queued_call_stats),
        );
        let suppressed = self.state.suppressed_controls().collect::<BTreeMap<_, _>>();
        if !suppressed.is_empty() {
            metrics.insert("control_suppressed".into(), serde_json::json!(suppressed));
        }
        if let Some(g) = &self.state.gameplay {
            metrics.insert("gameplay".into(), g.observation());
        }
        if !self.facing.is_empty() {
            metrics.insert("facing".into(), self.facing.observation());
            // Player settings: when the world declares defaults or the player changed one.
            if self
                .state
                .compiled
                .source
                .resources
                .contains_key("game.settings")
                || self.player != axiom_core::settings::PlayerSettings::default()
            {
                metrics.insert("settings".into(), self.player.to_json());
            }
        }
        if !self.event_bindings.events.is_empty() {
            metrics.insert(
                "bindings".into(),
                serde_json::json!({"events":self.event_bindings.events.len(),"calls":self.binding_calls,"fault":self.binding_fault}),
            );
        }
        let light_warnings = self.active_lighting_budget_warnings();
        if !light_warnings.is_empty() {
            metrics.insert(
                "lighting_budget_warnings".into(),
                serde_json::json!(light_warnings),
            );
        }
        if let Some(g) = self.state.gameplay.as_ref().filter(|_| self.has_calls) {
            metrics.insert("calls".into(), serde_json::json!(g.call_stats));
        }
        if let Some(weights) = self.lightmaps.observation() {
            metrics.insert("lightmap_weights".into(), weights);
        }
        if let Some(values) = self.materials.observation() {
            metrics.insert("material_values".into(), values);
        }
        if !self.shaders.materials.is_empty() {
            metrics.insert("shader".into(), serde_json::json!({"programs": self.shaders.programs.len(), "materials": self.shaders.materials.len()}));
        }
        if !self.state.audio.waves.is_empty() {
            // Cue counters join the `audio.spatial` section when both systems run.
            let cues = self.state.audio.observation();
            match metrics.get_mut("audio").and_then(Value::as_object_mut) {
                Some(audio) => {
                    if let Value::Object(cues) = cues {
                        audio.extend(cues);
                    }
                }
                None => {
                    metrics.insert("audio".into(), cues);
                }
            }
        }
        Observation {
            world_id: self.state.compiled.source.id.clone(),
            runtime_session: self.runtime_session.clone(),
            runtime_epoch: self.runtime_epoch,
            rev: self.rev,
            requested_rev: self.requested_rev,
            activation: if self.activation_error.is_some() {
                "activation_failed"
            } else {
                "applied"
            }
            .into(),
            activation_error: self.activation_error.clone(),
            tick: self.state.tick,
            elapsed_seconds: self.state.tick as f32 * FIXED_DT,
            entities: self.state.compiled.len(),
            cameras: self
                .state
                .compiled
                .entities
                .iter()
                .enumerate()
                .filter(|(i, e)| {
                    self.state.compiled.enabled[*i]
                        && e.camera.as_ref().is_some_and(|c| c.active)
                        && self.state.contexts.as_ref().is_none_or(|c| c.camera(&e.id))
                })
                .count(),
            systems: self
                .state
                .compiled
                .schedule
                .iter()
                .map(|s| s.id.clone())
                .collect(),
            frame_ms_cpu: 0.0,
            fps: 0.0,
            gpu: String::new(),
            metrics,
        }
    }
    pub fn assert_valid(&self) -> Result<()> {
        ensure!(
            self.state.events.fault.is_none(),
            "cross-package event delivery failed: {:?}",
            self.state.events.fault
        );
        ensure!(self.state.tick < u64::MAX, "tick budget exhausted");
        self.state.validate()?;
        for (_, system) in &self.systems {
            system.validate(&self.state)?;
        }
        Ok(())
    }
}

/// Scene flags of `old` scenes mapped onto `new` scenes by ID (scenes can be reordered,
/// added or removed; absent scenes are inactive). `None` when the edit made the flags violate
/// an `exclusive_group` (two active scenes in one group): the authored activity applies.
fn remap_scene_flags(
    old: &[axiom_core::Scene],
    flags: &[bool],
    new: &[axiom_core::Scene],
) -> Option<Vec<bool>> {
    let active: BTreeSet<&str> = old
        .iter()
        .zip(flags)
        .filter_map(|(scene, &on)| on.then_some(scene.id.as_str()))
        .collect();
    let out: Vec<bool> = new
        .iter()
        .map(|scene| active.contains(scene.id.as_str()))
        .collect();
    let mut groups = BTreeSet::new();
    for (scene, &on) in new.iter().zip(&out) {
        if let Some(group) = scene.exclusive_group.as_deref().filter(|_| on) {
            if !groups.insert(group) {
                return None;
            }
        }
    }
    Some(out)
}

/// The begin hooks of every present extension, then every system's `begin_tick`.
fn begin_tick(
    specs: &BTreeMap<String, crate::extension::ExtensionSpec>,
    state: &mut RuntimeState,
    systems: &mut [(String, Box<dyn RuntimeSystem>)],
) {
    for (key, spec) in specs {
        if let Some(hook) = spec.begin_tick.filter(|_| state.has_extension(key)) {
            hook(state);
        }
    }
    for (_, system) in systems {
        system.begin_tick(state);
    }
}
/// The `ready` checks of every present extension.
fn extensions_ready(
    specs: &BTreeMap<String, crate::extension::ExtensionSpec>,
    state: &mut RuntimeState,
) -> Result<()> {
    for (key, spec) in specs {
        if let Some(ready) = spec.ready.filter(|_| state.has_extension(key)) {
            ready(state)?;
        }
    }
    Ok(())
}
#[cfg(test)]
mod generation_tests {
    use super::*;

    struct Holder {
        handle: RuntimeEntityId,
    }
    impl RuntimeSystem for Holder {
        fn as_any(&self) -> &dyn Any {
            self
        }
        fn step(&mut self, _state: &mut RuntimeState, _input: &ActionMap) {}
    }

    fn registry() -> RuntimeRegistry {
        let mut r = RuntimeRegistry::core();
        r.authoring.capabilities.insert("holder".into(), 1);
        r.authoring.systems.insert(
            "holder.keep".into(),
            SystemDescriptor {
                id: "holder.keep".into(),
                capability: "holder".into(),
                phase: 9,
                reads: vec![],
                writes: vec![],
                after: vec![],
            },
        );
        r.factories.insert("holder.keep".into(), |state| {
            Ok(Box::new(Holder {
                handle: state.ids[0],
            }) as Box<dyn RuntimeSystem>)
        });
        r
    }

    fn world(id: &str) -> World {
        let mut w = World::empty(id);
        w.capabilities.insert("holder".into(), 1);
        w.systems.push("holder.keep".into());
        let mut e = Entity::new("box");
        e.set("core.transform", Transform::default()).unwrap();
        w.entities.push(e);
        w
    }

    /// The background activation path: the replacement is built (factories run) while the
    /// running runtime keeps spawning, then adopted for another world.
    #[test]
    fn a_replacement_built_off_thread_keeps_its_factory_handles_across_worlds() {
        let mut running = WorldRuntime::new(world("a"), 1, registry()).unwrap();
        let headroom = 1 << 32;
        let next = WorldRuntime::new_replacing(
            world("b"),
            2,
            running.registry_clone(),
            running.replacement(headroom),
        );
        // The running runtime spawns while the replacement is being built.
        let template = running.state.compiled.entities[0].clone();
        let spawned = running
            .state
            .spawn(&template, "spawned".into(), [1.0, 0.0, 0.0])
            .unwrap();
        running
            .adopt(next, |_| Ok(()), std::time::Instant::now())
            .unwrap();
        let kept = running.system::<Holder>().unwrap().handle;
        assert_eq!(running.state.resolve(kept), Some(0));
        assert!(running.state.resolve(spawned).is_none());
        // A replacement that could clash (built without a floor) is still renumbered, so
        // old handles never resolve in the new world.
        let old = running.state.ids[0];
        let plain = WorldRuntime::new(world("c"), 3, running.registry_clone());
        running
            .adopt(plain, |_| Ok(()), std::time::Instant::now())
            .unwrap();
        assert!(running.state.resolve(old).is_none());
        assert!(running.state.ids[0].generation >= kept.generation);
    }

    /// A-F5 (round 3): a hot reload of the same world (a title-only edit, then an entity
    /// added in front) on the synchronous and the background path. A handle a factory kept
    /// is the entity's final handle: it resolves, and an entity that carried over keeps the
    /// handle it had before.
    #[test]
    fn a_same_world_hot_reload_keeps_the_handles_its_factories_saw() {
        let mut running = WorldRuntime::new(world("a"), 1, registry()).unwrap();
        // Generations move past the first build's (as after spawns in play).
        let template = running.state.compiled.entities[0].clone();
        running
            .state
            .spawn(&template, "spawned".into(), [1.0, 0.0, 0.0])
            .unwrap();
        let boxed = running.state.ids[0];
        let kept = |r: &WorldRuntime| r.system::<Holder>().unwrap().handle;
        // Synchronous, title only.
        let mut titled = world("a");
        titled.title = "Renamed".into();
        running.reconcile(titled.clone(), 2).unwrap();
        assert_eq!(kept(&running), boxed, "the carried-over handle");
        assert_eq!(running.state.resolve(kept(&running)), Some(0));
        // Background, title only: the running runtime spawns while it builds.
        let next = WorldRuntime::new_replacing(
            &titled,
            3,
            running.registry_clone(),
            running.replacement(GENERATION_HEADROOM),
        );
        let spawned = running
            .state
            .spawn(&template, "late".into(), [2.0, 0.0, 0.0])
            .unwrap();
        running
            .adopt(next, |_| Ok(()), std::time::Instant::now())
            .unwrap();
        assert_eq!(kept(&running), boxed);
        assert_eq!(running.state.resolve(kept(&running)), Some(0));
        // A new entity in front: the factory keeps the new entity's fresh handle, which
        // never equals one the replaced runtime issued; the old entity keeps its handle.
        let mut added = titled;
        let mut first = Entity::new("added");
        first.set("core.transform", Transform::default()).unwrap();
        added.entities.insert(0, first);
        let next = WorldRuntime::new_replacing(
            &added,
            4,
            running.registry_clone(),
            running.replacement(GENERATION_HEADROOM),
        );
        running
            .adopt(next, |_| Ok(()), std::time::Instant::now())
            .unwrap();
        let fresh = kept(&running);
        assert_eq!(running.state.resolve(fresh), Some(0));
        assert!(fresh.generation > spawned.generation);
        let slot = running.state.compiled.indices["box"];
        assert_eq!(running.state.ids[slot], boxed);
        assert_ne!(fresh, boxed);
    }

    /// Codex review round 7: a system that spawns and despawns a temporary entity in
    /// `world_ready` leaves a freed slot in the replacement; a same-world reload adopts it.
    #[test]
    fn a_reload_adopts_a_replacement_with_a_freed_slot() {
        struct Temp;
        impl RuntimeSystem for Temp {
            fn as_any(&self) -> &dyn Any {
                self
            }
            fn step(&mut self, _state: &mut RuntimeState, _input: &ActionMap) {}
            fn world_ready(&mut self, state: &mut RuntimeState) -> Result<()> {
                let template = state.compiled.entities[0].clone();
                let temp = state.spawn(&template, "temp".into(), [0.0; 3])?;
                state.despawn(temp)
            }
        }
        let mut registry = registry();
        registry.factories.insert("holder.keep".into(), |_| {
            Ok(Box::new(Temp) as Box<dyn RuntimeSystem>)
        });
        let mut running = WorldRuntime::new(world("a"), 1, registry).unwrap();
        assert!(running.state.is_retired(1));
        let mut titled = world("a");
        titled.title = "Renamed".into();
        running.reconcile(titled, 2).unwrap();
        assert_eq!(running.state.compiled.indices["box"], 0);
        running.assert_valid().unwrap();
    }

    #[test]
    fn the_axes_of_a_light_are_square_under_a_parent_of_uneven_scale() {
        let mut w = World::empty("skewed");
        w.capabilities.insert("render".into(), 1);
        let turn = glam::Quat::from_rotation_y(std::f32::consts::FRAC_PI_4).to_array();
        let mut parent = Entity::new("parent");
        parent.components.insert(
            "core.transform".into(),
            serde_json::json!({"scale": [2.0, 1.0, 1.0]}),
        );
        let mut lamp = Entity::new("lamp");
        lamp.components.insert(
            "core.transform".into(),
            serde_json::json!({ "rotation": turn }),
        );
        lamp.components.insert(
            "render.light".into(),
            serde_json::json!({"kind": "point", "range": 5.0}),
        );
        w.entities = vec![parent, lamp];
        w.relations.push(axiom_core::Relation {
            source: "lamp".into(),
            kind: "parent".into(),
            target: "parent".into(),
        });
        let rt = WorldRuntime::new(&w, 1, crate::installed_registry()).unwrap();
        let light = &rt.render_frame().scene_lights[0];
        assert!(light.direction.z < 0.0 && light.direction.x.abs() > 0.8);
        assert!(light.right.dot(light.direction).abs() < 1e-6);
        assert!((light.right.length() - 1.0).abs() < 1e-6 && light.right.x > 0.0);
    }

    #[test]
    fn an_environment_fades_also_between_modes() {
        let mut w = World::empty("env_modes");
        w.capabilities.insert("render".into(), 1);
        w.resources.insert(
            "render.environment".into(),
            serde_json::json!({
                "sky": { "mode": "procedural", "exposure": 1.0, "atmosphere": 2.0 },
                "ambient": { "mode": "sky", "intensity": 1.0 },
                "post": { "hdr": { "exposure": 1.0 } }
            }),
        );
        let mut rt = WorldRuntime::new(w, 1, crate::installed_registry()).unwrap();
        let set = |rt: &mut WorldRuntime, args: Value| {
            rt.command(&axiom_core::gameplay::RuntimeCommand::Call {
                capability: "render".into(),
                action: "set_environment".into(),
                args,
            })
            .unwrap();
        };
        let run = |rt: &mut WorldRuntime, steps: usize| {
            for _ in 0..steps {
                rt.step(&ActionMap::default());
            }
            rt.render_frame()
        };
        assert!(run(&mut rt, 1).environment_fade.is_none());

        // Between two procedural skies, exposures and a bloom that is new.
        set(
            &mut rt,
            serde_json::json!({
                "duration": 1.0,
                "sky": { "mode": "procedural", "exposure": 3.0, "atmosphere": 1.0 },
                "post": { "hdr": { "exposure": 2.0, "bloom": { "intensity": 0.8 } } }
            }),
        );
        let half = run(&mut rt, 60).environment;
        let near = |got: f32, want: f32| assert!((got - want).abs() < 0.02, "{got} {want}");
        let Some(axiom_core::Sky::Procedural {
            exposure,
            atmosphere,
            ..
        }) = half.sky
        else {
            panic!("{:?}", half.sky);
        };
        near(exposure, 2.0);
        near(atmosphere, 1.5);
        let hdr = half.post.unwrap().hdr.unwrap();
        near(hdr.exposure, 1.5);
        near(hdr.bloom.unwrap().intensity, 0.4);
        near(hdr.bloom.unwrap().radius, 0.7);
        let done = run(&mut rt, 61);
        assert!(done.environment_fade.is_none());
        near(done.environment.post.unwrap().hdr.unwrap().exposure, 2.0);

        // To a gradient: the frame has both skies.
        let gradient = serde_json::json!({
            "mode": "gradient", "zenith_color": [0.1, 0.2, 0.3],
            "horizon_color": [0.4, 0.5, 0.6], "ground_color": [0.1, 0.1, 0.1]
        });
        set(
            &mut rt,
            serde_json::json!({
                "duration": 1.0, "sky": gradient, "post": { "hdr": { "exposure": 4.0 } },
                "ambient": { "mode": "color", "color": [0.2, 0.3, 0.4], "intensity": 1.0 }
            }),
        );
        let frame = run(&mut rt, 30);
        let fade = frame.environment_fade.as_ref().unwrap();
        near(fade.t, 0.25);
        assert!(fade.mixes_sky() && fade.mixes_ambient());
        assert_eq!(fade.ends[1].sky, frame.environment.sky);
        assert_eq!(fade.ends[0].sky, done.environment.sky);

        // Another fade begins with the sky and the ambient that showed more.
        set(
            &mut rt,
            serde_json::json!({ "duration": 1.0, "fog": { "color": [0, 0, 0], "density": 0.1 } }),
        );
        let early = run(&mut rt, 1).environment_fade.unwrap();
        assert_eq!(early.ends[0].sky, done.environment.sky);
        assert_eq!(early.ends[0].ambient, done.environment.ambient);
        // The rest goes on to where the first fade took it.
        let exposure = |end: usize| early.ends[end].post.unwrap().hdr.unwrap().exposure;
        near(exposure(0), 2.5);
        near(exposure(1), 4.0);
        assert_eq!(early.ends[1].sky, frame.environment.sky);
        run(&mut rt, 89);
        set(
            &mut rt,
            serde_json::json!({ "duration": 1.0, "clear": true }),
        );
        let late = run(&mut rt, 1).environment_fade.unwrap();
        assert_eq!(late.ends[0].sky, frame.environment.sky);
        assert_eq!(late.ends[0].ambient, fade.ends[1].ambient);

        // So does one that begins while an ambient comes where there was none.
        let mut w = World::empty("env_ambient");
        w.capabilities.insert("render".into(), 1);
        let mut rt = WorldRuntime::new(w, 1, crate::installed_registry()).unwrap();
        let ambient = serde_json::json!({ "mode": "color", "color": [1, 1, 1], "intensity": 1 });
        set(
            &mut rt,
            serde_json::json!({ "duration": 1.0, "ambient": ambient }),
        );
        let first = run(&mut rt, 30).environment_fade.unwrap();
        set(
            &mut rt,
            serde_json::json!({ "duration": 1.0, "fog": { "color": [0, 0, 0], "density": 0.1 } }),
        );
        let second = run(&mut rt, 1).environment_fade.unwrap();
        assert_eq!(second.ends[0].ambient, None);
        assert!(first.ends[1].ambient.is_some());
        assert_eq!(second.ends[1].ambient, first.ends[1].ambient);
    }

    #[test]
    fn clearing_in_flight_env_blend_fades_ssao_to_authored_instead_of_snapping() {
        let mut w = World::empty("env_blend_clear");
        w.capabilities.insert("render".into(), 1);
        w.resources.insert(
            "render.environment".into(),
            serde_json::json!({
                "post": { "ssao": { "intensity": 0.0, "radius": 0.5, "bias": 0.025, "power": 1.5 } }
            }),
        );
        let mut rt = WorldRuntime::new(w, 1, crate::installed_registry()).unwrap();
        // Start a 1.0s fade UP to intensity 2.0, step halfway (0.5s -> intensity ~1.0).
        rt.command(&axiom_core::gameplay::RuntimeCommand::Call {
            capability: "render".into(),
            action: "set_environment".into(),
            args: serde_json::json!({
                "duration": 1.0,
                "post": { "ssao": { "intensity": 2.0 } }
            }),
        })
        .unwrap();
        for _ in 0..60 {
            rt.step(&ActionMap::default());
        }
        let mid = rt
            .effective_environment()
            .post
            .and_then(|p| p.ssao)
            .unwrap()
            .intensity;
        assert!(
            (mid - 1.0).abs() < 0.05,
            "mid-fade SSAO intensity should be ~1.0, got {mid}"
        );
        // Now clear WITH a 1.0s fade while the first blend is still in flight!
        rt.command(&axiom_core::gameplay::RuntimeCommand::Call {
            capability: "render".into(),
            action: "set_environment".into(),
            args: serde_json::json!({ "clear": true, "duration": 1.0 }),
        })
        .unwrap();
        // Step halfway through the clear fade (0.5s): intensity must drop from ~1.0 toward ~0.5
        // (NOT remain frozen at ~1.0 until expiration!).
        for _ in 0..60 {
            rt.step(&ActionMap::default());
        }
        let clearing_mid = rt
            .effective_environment()
            .post
            .and_then(|p| p.ssao)
            .unwrap()
            .intensity;
        assert!(
            clearing_mid < mid * 0.65 && clearing_mid > 0.3,
            "clearing in-flight blend must smoothly fade toward authored 0.0 (~0.5 at midpoint), got {clearing_mid}"
        );
    }
}
