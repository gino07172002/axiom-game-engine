//! Named runtime extension slots and their tick hooks (engine separation ADR-SEP-03).
//!
//! A plugin that owns simulation state shared by several systems (combat's collision scene,
//! for example) declares an extension with [`RuntimeRegistry::extension`]: a key, a
//! constructor from the freshly built state (compiled world, before any system exists), a
//! checkpoint policy and optional hooks. The runtime creates
//! the state when a world is built, keeps it in [`RuntimeState`] under that key, clones it
//! with the state, and calls the hooks at fixed points of the tick:
//!
//! 1. `begin_tick` of every present extension, then [`RuntimeSystem::begin_tick`] of every
//!    system in schedule order (systems contribute to the extension here);
//! 2. every system's `step`;
//! 3. every system's [`RuntimeSystem::resolve_tick`], then every system's
//!    [`RuntimeSystem::commit_tick`];
//! 4. event delivery and `finish_step`.
//!
//! Building a world runs [`RuntimeSystem::world_ready`] once, then the begin hooks, then the
//! extension's `ready` check; adopting a hot-reloaded world runs `transfer` for every
//! extension the old state had (before the systems' own `transfer`), then the begin hooks and
//! `ready` again.
//!
//! Systems reach the state only by key and type ([`RuntimeState::extension`]); there is no
//! lookup by type alone.
//!
//! [`RuntimeRegistry::extension`]: crate::world::RuntimeRegistry::extension
//! [`RuntimeSystem::begin_tick`]: crate::world::RuntimeSystem::begin_tick
//! [`RuntimeSystem::resolve_tick`]: crate::world::RuntimeSystem::resolve_tick
//! [`RuntimeSystem::commit_tick`]: crate::world::RuntimeSystem::commit_tick
//! [`RuntimeSystem::world_ready`]: crate::world::RuntimeSystem::world_ready
//! [`RuntimeState::extension`]: crate::world::RuntimeState::extension
use crate::world::RuntimeState;
use anyhow::Result;
use serde_json::Value;
use std::{any::Any, collections::BTreeMap};

/// State kept in an extension slot: any `Clone + Send + Sync` type.
pub trait ExtensionState: Any + Send + Sync {
    fn clone_state(&self) -> Box<dyn ExtensionState>;
    fn as_any(&self) -> &dyn Any;
    fn as_any_mut(&mut self) -> &mut dyn Any;
}
impl<T: Any + Clone + Send + Sync> ExtensionState for T {
    fn clone_state(&self) -> Box<dyn ExtensionState> {
        Box::new(self.clone())
    }
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

/// What a checkpoint does with an extension's state.
#[derive(Clone, Copy)]
pub enum ExtensionCheckpoint {
    /// The state is not saved: a checkpoint is refused while the extension is present, so
    /// its state is never dropped silently.
    Refused,
    /// Derived or scratch state that checkpoints do not carry: a restored runtime keeps the
    /// state the plugin creates from the content (declared, never assumed).
    Transient,
    /// Saved in `Checkpoint.extensions` as a versioned envelope (owner plugin, `version`,
    /// state). `load` receives the version the save was written with (at most `version`;
    /// a newer one is refused before `load` runs) and converts older forms itself.
    Saved {
        version: u32,
        save: ExtensionSave,
        load: ExtensionLoad,
    },
}
impl ExtensionCheckpoint {
    pub fn is_refused(&self) -> bool {
        matches!(self, Self::Refused)
    }
}
impl std::fmt::Debug for ExtensionCheckpoint {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Refused => f.write_str("Refused"),
            Self::Transient => f.write_str("Transient"),
            Self::Saved {
                version,
                save,
                load,
            } => write!(
                f,
                "Saved(v{version}, {:x}, {:x})",
                *save as usize, *load as usize
            ),
        }
    }
}
/// Hooks receive the whole runtime state; the extension's own state is in its slot.
pub type ExtensionCreate = fn(&RuntimeState) -> Result<Option<Box<dyn ExtensionState>>>;
pub type ExtensionSave = fn(&RuntimeState) -> Result<Value>;
/// `(state, saved version, saved state)`; the version is always in `1..=` the current one.
pub type ExtensionLoad = fn(&mut RuntimeState, u32, &Value) -> Result<()>;
pub type ExtensionHook = fn(&mut RuntimeState);
pub type ExtensionCheck = fn(&mut RuntimeState) -> Result<()>;
/// `(old state, next state)` on hot reload; `next` may not have the extension.
pub type ExtensionTransfer = fn(&RuntimeState, &mut RuntimeState) -> Result<()>;
pub type ExtensionObserve = fn(&RuntimeState) -> Option<Value>;
/// `(state, slot)` after an entity was spawned into `slot` or despawned from it. Infallible:
/// the entity was validated when its template was compiled.
pub type ExtensionSlotHook = fn(&mut RuntimeState, usize);

/// A declared extension (see the module documentation for when each hook runs).
#[derive(Clone)]
pub struct ExtensionSpec {
    /// The plugin that registered the extension (`RuntimeRegistry::try_add` sets it; empty
    /// for one a host registered directly). Recorded in saved state envelopes.
    pub owner: String,
    pub create: ExtensionCreate,
    pub checkpoint: ExtensionCheckpoint,
    /// Before the systems' `begin_tick`, every tick and when a world becomes ready.
    pub begin_tick: Option<ExtensionHook>,
    /// After `world_ready` and the begin hooks of a built or adopted world.
    pub ready: Option<ExtensionCheck>,
    /// When a world replaces one that had this extension (hot reload).
    pub transfer: Option<ExtensionTransfer>,
    /// Shown in `observe` under `metrics.<key>`.
    pub observe: Option<ExtensionObserve>,
    /// After `RuntimeState::spawn` filled a slot (per-slot state grows with the world).
    pub spawned: Option<ExtensionSlotHook>,
    /// After `RuntimeState::despawn` retired a slot (drop what the slot held).
    pub despawned: Option<ExtensionSlotHook>,
    /// A checkpoint has no entry for this `Saved` extension (written where its plugin was
    /// not installed, or before the extension saved state), on the freshly built state:
    /// return `Ok` only when nothing is lost by that. Without it such a restore is refused.
    pub missing: Option<ExtensionCheck>,
}
impl ExtensionSpec {
    pub fn new(create: ExtensionCreate, checkpoint: ExtensionCheckpoint) -> Self {
        Self {
            owner: String::new(),
            create,
            checkpoint,
            begin_tick: None,
            ready: None,
            transfer: None,
            observe: None,
            spawned: None,
            despawned: None,
            missing: None,
        }
    }
    pub fn missing(mut self, hook: ExtensionCheck) -> Self {
        self.missing = Some(hook);
        self
    }
    pub fn spawned(mut self, hook: ExtensionSlotHook) -> Self {
        self.spawned = Some(hook);
        self
    }
    pub fn despawned(mut self, hook: ExtensionSlotHook) -> Self {
        self.despawned = Some(hook);
        self
    }
    pub fn begin_tick(mut self, hook: ExtensionHook) -> Self {
        self.begin_tick = Some(hook);
        self
    }
    pub fn ready(mut self, hook: ExtensionCheck) -> Self {
        self.ready = Some(hook);
        self
    }
    pub fn transfer(mut self, hook: ExtensionTransfer) -> Self {
        self.transfer = Some(hook);
        self
    }
    pub fn observe(mut self, hook: ExtensionObserve) -> Self {
        self.observe = Some(hook);
        self
    }
    /// Function addresses, compared when a plugin is added (an installed extension may not
    /// be replaced).
    pub(crate) fn fingerprint(&self) -> String {
        format!(
            "{:x}|{:?}|{:x}|{:x}|{:x}|{:x}|{:x}|{:x}|{:x}",
            self.create as usize,
            self.checkpoint,
            self.begin_tick.map_or(0, |f| f as usize),
            self.ready.map_or(0, |f| f as usize),
            self.transfer.map_or(0, |f| f as usize),
            self.observe.map_or(0, |f| f as usize),
            self.spawned.map_or(0, |f| f as usize),
            self.despawned.map_or(0, |f| f as usize),
            self.missing.map_or(0, |f| f as usize),
        )
    }
}

/// Stands in an extension's slot while `RuntimeState::with_extension` has lent it out. Part
/// of the state, so a snapshot taken during a loan says so and a rolled-back state is
/// consistent: the extension is put back only where its marker still stands.
/// Carries the loan's process-unique token: only that loan gives the value back.
#[derive(Clone)]
struct Lent(u64);

/// The extension slots of one runtime state.
#[derive(Default)]
pub struct Extensions(BTreeMap<String, Box<dyn ExtensionState>>);
impl Clone for Extensions {
    fn clone(&self) -> Self {
        Self(
            self.0
                .iter()
                .map(|(k, v)| (k.clone(), (**v).clone_state()))
                .collect(),
        )
    }
}
impl Extensions {
    pub(crate) fn insert(&mut self, key: &str, state: Box<dyn ExtensionState>) {
        self.0.insert(key.to_owned(), state);
    }
    /// Whether extension `key` is here (not lent out).
    pub fn contains(&self, key: &str) -> bool {
        self.0
            .get(key)
            .is_some_and(|v| !(**v).as_any().is::<Lent>())
    }
    /// The extensions here (not lent out).
    pub fn keys(&self) -> impl Iterator<Item = &str> {
        self.0
            .iter()
            .filter(|(_, v)| !(***v).as_any().is::<Lent>())
            .map(|(k, _)| k.as_str())
    }
    /// Whether extension `key` is lent out (its marker stands here).
    pub fn is_lent(&self, key: &str) -> bool {
        self.0.get(key).is_some_and(|v| (**v).as_any().is::<Lent>())
    }
    /// The first extension lent out right now, if any.
    pub fn lent(&self) -> Option<&str> {
        self.0
            .iter()
            .find(|(_, v)| (***v).as_any().is::<Lent>())
            .map(|(k, _)| k.as_str())
    }
    /// Lends extension `key` out under loan `token`, leaving its marker in place.
    pub(crate) fn lend(&mut self, key: &str, token: u64) -> Option<Box<dyn ExtensionState>> {
        let slot = self.0.get_mut(key)?;
        if (**slot).as_any().is::<Lent>() {
            return None;
        }
        Some(std::mem::replace(slot, Box::new(Lent(token))))
    }
    /// Puts the value of loan `token` back where that loan's marker stands. A state put in
    /// place meanwhile without it keeps its own extension (or none); a state with another
    /// loan's marker (a snapshot taken during that loan) keeps the marker: its value is not
    /// this one, so the state stays explicitly incomplete instead of mixing two worlds.
    pub(crate) fn give_back(&mut self, key: &str, token: u64, state: Box<dyn ExtensionState>) {
        if let Some(slot) = self.0.get_mut(key) {
            if (**slot)
                .as_any()
                .downcast_ref::<Lent>()
                .is_some_and(|l| l.0 == token)
            {
                *slot = state;
            }
        }
    }
    pub(crate) fn get<T: 'static>(&self, key: &str) -> Option<&T> {
        (**self.0.get(key)?).as_any().downcast_ref()
    }
    pub(crate) fn get_mut<T: 'static>(&mut self, key: &str) -> Option<&mut T> {
        (**self.0.get_mut(key)?).as_any_mut().downcast_mut()
    }
}
