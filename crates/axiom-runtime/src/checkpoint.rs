//! Checkpoints contain simulation state, independent of immutable authoring history.
use crate::extension::ExtensionCheckpoint;
use crate::{
    gameplay::Progress,
    world::{ControlFlags, QueuedCallStats, WorldRuntime},
};
use anyhow::{ensure, Context, Result};
use axiom_core::{health, *};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{collections::BTreeMap, path::Path};
pub const MAX_SAVE_BYTES: u64 = 8_388_608;
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EntityState {
    pub transform: Option<Transform>,
    /// Read from saves written before health moved into a plugin, never written: current
    /// `core.health`. Health now lives in the extension of the plugin that owns it and is
    /// saved under `Checkpoint.extensions`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub health: Option<Health>,
    pub components: Components,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Checkpoint {
    pub save_version: u32,
    pub engine_version: String,
    pub authoring_rev: i64,
    pub content: World,
    pub tick: u64,
    pub entities: BTreeMap<String, EntityState>,
    pub gameplay: Option<Progress>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) gameplay_diagnostics: Option<crate::gameplay::SavedDiagnostics>,
    /// Random stream position. Absent in pre-0.4.1 saves, which restore the content seed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rng: Option<u64>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub control_suppressed: BTreeMap<String, u8>,
    /// Native system state by system ID (`RuntimeSystem::save_state`, e.g. animation
    /// playback). Absent in older saves; a system that needs it then refuses the load.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub systems: BTreeMap<String, Value>,
    /// `RuntimeSystem::state_version` of each entry of `systems`; absent entries (and saves
    /// written before state was versioned) are version 1.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub system_versions: BTreeMap<String, u32>,
    /// Runtime extension state by key (`ExtensionCheckpoint::Saved`). Absent in older saves:
    /// a restored extension then keeps the state its plugin creates from the content, except
    /// health, which the legacy per-entity `health` records restore.
    /// Saves from the first health-plugin builds stored `health` as a bare slot array; it
    /// reads as a version-1 envelope of the health owner.
    #[serde(
        default,
        skip_serializing_if = "BTreeMap::is_empty",
        deserialize_with = "read_extensions"
    )]
    pub extensions: BTreeMap<String, ExtensionEnvelope>,
    /// Effective scene/entity state may include transient visibility writes made this tick.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<Vec<bool>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scene_active_override: Option<Vec<bool>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub disabled_entities: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) dispatch: Option<DispatchState>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) events: Option<crate::events::SavedEvents>,
    /// The weights of `render.lightmaps` that `render.lightmap_weights` changed.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub lightmap_weights: BTreeMap<String, crate::lightmap::SavedWeight>,
    /// What `render.material_values` changed.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub material_values: BTreeMap<String, crate::material_values::MaterialChange>,
}
/// Saved state of one runtime extension (engine separation M4, SAVE-01).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExtensionEnvelope {
    /// Plugin that owns the extension (`ExtensionSpec::owner`; empty for a host's own).
    pub owner: String,
    /// `ExtensionCheckpoint::Saved::version` the state was written with.
    pub version: u32,
    pub state: Value,
}
fn read_extensions<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> std::result::Result<BTreeMap<String, ExtensionEnvelope>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Form {
        Envelope(ExtensionEnvelope),
        Bare(Vec<Value>),
    }
    let mut out = BTreeMap::new();
    for (key, form) in BTreeMap::<String, Form>::deserialize(d)? {
        let envelope = match form {
            Form::Envelope(e) => e,
            Form::Bare(slots) if key == health::KEY => ExtensionEnvelope {
                owner: health::OWNER.into(),
                version: 1,
                state: Value::Array(slots),
            },
            Form::Bare(_) => {
                return Err(serde::de::Error::custom(format!(
                    "runtime extension {key}: saved state is not an envelope"
                )))
            }
        };
        out.insert(key, envelope);
    }
    Ok(out)
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct DispatchState {
    queued_stats: QueuedCallStats,
    queued_count: usize,
    binding_calls: u64,
    binding_fault: Option<String>,
    /// Last gameplay trace sequence dispatched through runtime.bindings.
    #[serde(default)]
    bound_seq: u64,
}

pub(crate) fn column_value(
    column: &Column,
    row: usize,
    state: &crate::world::RuntimeState,
) -> Option<Value> {
    match column {
        Column::Bool(v) => v[row].map(|v| json!(v)),
        Column::Int(v) => v[row].map(|v| json!(v)),
        Column::Float(v) => v[row].map(|v| json!(v)),
        Column::String(v) => v[row].as_ref().map(|v| json!(v)),
        Column::Vec3(v) => v[row].map(|v| json!(v)),
        Column::Entity(v) => v[row].map(|i| json!(state.compiled.entities[i].id)),
    }
}
impl WorldRuntime {
    pub fn checkpoint(&self) -> Result<Checkpoint> {
        self.checkpoint_supported()?;
        self.checkpoint_ready()?;
        ensure!(
            self.state.compiled.len() == self.state.compiled.source.entities.len(),
            "cannot checkpoint with runtime-spawned entities (also after they were despawned; saving runtime entities is not supported yet)"
        );
        self.assert_valid()?;
        let mut entities = self
            .state
            .compiled
            .entities
            .iter()
            .enumerate()
            .map(|(i, e)| {
                (
                    e.id.clone(),
                    EntityState {
                        transform: self.state.transforms[i].clone(),
                        health: None,
                        components: BTreeMap::new(),
                    },
                )
            })
            .collect::<BTreeMap<_, _>>();
        for (name, table) in &self.state.columns {
            for (row, slot) in table.entities.iter().enumerate() {
                let fields = table
                    .fields
                    .iter()
                    .filter_map(|(field, col)| {
                        column_value(col, row, &self.state).map(|v| (field.clone(), v))
                    })
                    .collect::<serde_json::Map<_, _>>();
                entities
                    .get_mut(&self.state.compiled.entities[*slot].id)
                    .unwrap()
                    .components
                    .insert(name.clone(), Value::Object(fields));
            }
        }
        let (systems, system_versions) = self.save_system_states()?;
        Ok(Checkpoint {
            save_version: 1,
            engine_version: env!("CARGO_PKG_VERSION").into(),
            authoring_rev: self.rev,
            content: self.state.compiled.source.clone(),
            tick: self.state.tick,
            entities,
            gameplay: self.state.gameplay.as_ref().map(|g| g.progress()),
            gameplay_diagnostics: self.state.gameplay.as_ref().map(|g| g.save_diagnostics()),
            rng: Some(self.state.rng),
            control_suppressed: self
                .state
                .suppressed_controls()
                .map(|(id, bits)| (id.to_owned(), bits))
                .collect(),
            systems,
            system_versions,
            extensions: self.save_extension_states()?,
            enabled: Some(self.state.compiled.enabled.clone()),
            scene_active_override: self.state.scene_active_override.clone(),
            disabled_entities: self.state.disabled_entities.iter().cloned().collect(),
            dispatch: Some(DispatchState {
                queued_stats: self.state.queued_call_stats.clone(),
                queued_count: self.state.queued_call_count,
                binding_calls: self.binding_calls,
                binding_fault: self.binding_fault.clone(),
                bound_seq: self.bound_seq,
            }),
            events: Some(self.state.events.save()),
            lightmap_weights: self.lightmaps.save(),
            material_values: self.materials.save(),
        })
    }
    pub fn restore_checkpoint(&mut self, c: &Checkpoint) -> Result<()> {
        self.checkpoint_supported()?;
        ensure!(c.save_version == 1, "unsupported checkpoint version");
        ensure!(
            ["0.3.0", "0.3.1", env!("CARGO_PKG_VERSION")].contains(&c.engine_version.as_str()),
            "checkpoint engine version mismatch"
        );
        ensure!(
            c.content == self.state.compiled.source,
            "checkpoint content mismatch; load the matching content revision or migrate explicitly"
        );
        // Runtime-spawned entities are not saved (`checkpoint` refuses them); restoring drops
        // the ones this runtime spawned, and their handles stop resolving.
        let authored = self.state.compiled.source.entities.len();
        ensure!(
            c.tick < 1_000_000_000_000 && c.entities.len() == authored,
            "invalid checkpoint tick/entity budget"
        );
        // Saves from before health moved into a plugin carry it per entity.
        let legacy_health = !c.extensions.contains_key(health::KEY);
        let mut snapshot = c.content.clone();
        for e in &mut snapshot.entities {
            let saved = c.entities.get(&e.id).context("checkpoint entity missing")?;
            let i = self.state.compiled.indices[&e.id];
            let original = &self.state.compiled.entities[i];
            let has_health = original.components.contains_key(health::COMPONENT);
            ensure!(
                saved.transform.is_some() == original.transform.is_some()
                    && if legacy_health {
                        saved.health.is_some() == has_health
                    } else {
                        saved.health.is_none()
                    },
                "checkpoint component layout mismatch"
            );
            if let Some(t) = &saved.transform {
                t.validate()?;
                e.set("core.transform", t)?;
            }
            if let Some(h) = &saved.health {
                h.validate()?;
                e.set("core.health", h)?;
            }
            let expected = original
                .components
                .keys()
                .filter(|id| snapshot.component_schemas.contains_key(*id))
                .collect::<Vec<_>>();
            ensure!(
                saved.components.len() == expected.len()
                    && saved.components.keys().all(|id| expected.contains(&id)),
                "checkpoint custom component layout mismatch"
            );
            for (id, value) in &saved.components {
                e.components.insert(id.clone(), value.clone());
            }
        }
        let storage = snapshot.compile(&self.registry_clone().authoring)?;
        // Built with the final entity handles (this runtime's, the content is the same) before
        // any system factory runs, so per-slot trackers start from the handles they will see.
        let mut next = Self::new_replacing(
            c.content.clone(),
            self.rev,
            self.registry_clone(),
            self.replacement(0),
        )?;
        for (i, e) in storage.entities.iter().enumerate() {
            next.state.transforms[i] = e.transform.clone();
        }
        next.state.columns = storage.columns;
        let mut extensions = c.extensions.clone();
        if legacy_health && c.entities.values().any(|e| e.health.is_some()) {
            // The column's saved form: current health per slot, in slot order.
            let slots = self.state.compiled.entities[..authored]
                .iter()
                .map(|e| c.entities[&e.id].health.clone())
                .collect::<Vec<_>>();
            let owner = self
                .extension_spec(health::KEY)
                .map(|spec| spec.owner.clone())
                .unwrap_or_default();
            extensions.insert(
                health::KEY.into(),
                ExtensionEnvelope {
                    owner,
                    version: 1,
                    state: serde_json::to_value(slots)?,
                },
            );
        }
        next.load_extension_states(&extensions)?;
        next.state.tick = c.tick;
        if let Some(rng) = c.rng {
            next.state.rng = rng;
        }
        next.lightmaps.restore(&c.lightmap_weights)?;
        next.materials.restore(&next.shaders, &c.material_values)?;
        for (id, &bits) in &c.control_suppressed {
            next.state
                .set_control_suppressed(id, ControlFlags::from_bits(bits)?, true)?;
        }
        ensure!(
            next.state.gameplay.is_some() == c.gameplay.is_some(),
            "checkpoint gameplay state mismatch"
        );
        if let (Some(g), Some(p)) = (&mut next.state.gameplay, &c.gameplay) {
            g.restore(p, c.tick)?;
            if let Some(diagnostics) = &c.gameplay_diagnostics {
                g.restore_diagnostics(diagnostics, c.tick)?;
            }
        }
        // Keep entity handles valid when loading state into the same content.
        next.state.ids = self.state.ids[..authored].to_vec();
        next.runtime_session = self.runtime_session.clone();
        next.runtime_epoch = self.runtime_epoch + 1;
        next.state.next_generation = next.state.next_generation.max(self.state.next_generation);
        if let Some(flags) = &c.scene_active_override {
            ensure!(
                flags.len() == c.content.scenes.len(),
                "checkpoint scene override count mismatch"
            );
            next.state.scene_active_override = Some(flags.clone());
        }
        for id in &c.disabled_entities {
            ensure!(
                next.state.compiled.indices.contains_key(id),
                "checkpoint disables missing entity {id}"
            );
            ensure!(
                next.state.disabled_entities.insert(id.clone()),
                "duplicate checkpoint disabled entity {id}"
            );
        }
        next.state.sync_scenes();
        if let Some(enabled) = &c.enabled {
            ensure!(
                enabled.len() == next.state.compiled.len(),
                "checkpoint effective entity count mismatch"
            );
            next.state.compiled.enabled.clone_from(enabled);
        }
        if let Some(dispatch) = &c.dispatch {
            ensure!(
                dispatch.queued_count <= crate::world::MAX_PLUGIN_CALLS,
                "invalid checkpoint call budget"
            );
            next.state.queued_call_stats = dispatch.queued_stats.clone();
            next.state.queued_call_count = dispatch.queued_count;
            next.binding_calls = dispatch.binding_calls;
            next.binding_fault = dispatch.binding_fault.clone();
            ensure!(
                dispatch.bound_seq <= next.state.gameplay.as_ref().map_or(0, |g| g.trace_sequence),
                "checkpoint binding cursor exceeds the gameplay trace"
            );
            next.bound_seq = dispatch.bound_seq;
        }
        if let Some(events) = &c.events {
            next.state.events.load(events, c.tick)?;
        }
        next.load_system_states(&c.systems, &c.system_versions)?;
        // A diagnostic, not saved: a new window starting at the restored transforms.
        next.facing = crate::facing::Monitor::new(&next.state);
        next.restored();
        // The player's settings are not part of a save: loading keeps the current ones.
        self.carry_player_settings(&mut next);
        next.assert_valid()?;
        *self = next;
        Ok(())
    }
    fn save_extension_states(&self) -> Result<BTreeMap<String, ExtensionEnvelope>> {
        let mut saved = BTreeMap::new();
        for key in self.state.extensions.keys() {
            let spec = self.extension_spec(key);
            match spec.map(|spec| spec.checkpoint) {
                Some(ExtensionCheckpoint::Saved { version, save, .. }) => {
                    let state = save(&self.state)
                        .with_context(|| format!("save runtime extension {key}"))?;
                    saved.insert(
                        key.to_owned(),
                        ExtensionEnvelope {
                            owner: spec.map(|s| s.owner.clone()).unwrap_or_default(),
                            version,
                            state,
                        },
                    );
                }
                Some(ExtensionCheckpoint::Transient) => {}
                _ => anyhow::bail!("runtime extension {key} does not implement checkpoints"),
            }
        }
        Ok(saved)
    }
    /// Loads saved extension state into this freshly built runtime. Every saved key must be
    /// an extension this runtime has and can load. An extension this runtime saves but the
    /// checkpoint has no entry for (saved where its plugin was missing, or before it saved
    /// state) is refused instead of restarting it from the content, unless its owner's
    /// `missing` hook accepts the freshly built state (nothing is lost).
    fn load_extension_states(&mut self, saved: &BTreeMap<String, ExtensionEnvelope>) -> Result<()> {
        let absent: Vec<String> = self
            .state
            .extensions
            .keys()
            .filter(|key| !saved.contains_key(*key))
            .map(|key| key.to_string())
            .collect();
        for key in absent {
            let Some(spec) = self.extension_spec(&key) else {
                continue;
            };
            if !matches!(spec.checkpoint, ExtensionCheckpoint::Saved { .. }) {
                continue;
            }
            let missing = spec.missing.with_context(|| {
                format!("checkpoint has no state of runtime extension {key}, and its plugin does not accept a save without it")
            })?;
            missing(&mut self.state)
                .with_context(|| format!("checkpoint has no state of runtime extension {key}"))?;
        }
        for (key, envelope) in saved {
            // A host without the health owner reads a save of content without health made
            // where the owner was installed: its envelope is provably empty (one null per
            // authored entity), so nothing is lost by skipping it. Anything else is checked
            // below and refused if this host cannot load it.
            if key == health::KEY
                && !self.state.has_extension(key)
                && envelope.owner == health::OWNER
                && envelope.version == 1
                && envelope.state.as_array().is_some_and(|slots| {
                    slots.len() == self.state.compiled.source.entities.len()
                        && slots.iter().all(Value::is_null)
                })
            {
                continue;
            }
            let owner = if envelope.owner.is_empty() {
                "the host".to_owned()
            } else {
                format!("plugin {}", envelope.owner)
            };
            let spec = self.extension_spec(key).with_context(|| {
                format!("checkpoint holds state of runtime extension {key} of {owner}, which is not installed")
            })?;
            // A host that registered the stats plugin's health directly before `register` named
            // the owner saved it with an empty one; only that installed owner reads it so.
            let legacy_direct_stats =
                key == health::KEY && envelope.owner.is_empty() && spec.owner == health::OWNER;
            ensure!(
                spec.owner == envelope.owner || legacy_direct_stats,
                "checkpoint holds state of runtime extension {key} of {owner}, but the installed one belongs to {}",
                if spec.owner.is_empty() { "the host".to_owned() } else { format!("plugin {}", spec.owner) }
            );
            let ExtensionCheckpoint::Saved { version, load, .. } = spec.checkpoint else {
                anyhow::bail!("checkpoint holds state of runtime extension {key}, which this build does not save");
            };
            ensure!(
                (1..=version).contains(&envelope.version),
                "runtime extension {key}: saved state version {} is not readable by this build (current {version})",
                envelope.version
            );
            let value = &envelope.state;
            ensure!(
                self.state.has_extension(key),
                "checkpoint holds state of runtime extension {key}, which this content does not use"
            );
            load(&mut self.state, envelope.version, value)
                .with_context(|| format!("load runtime extension {key}"))?;
        }
        Ok(())
    }
    pub fn save_slot(&self, root: &Path, slot: &str) -> Result<Value> {
        let path = slot_path(root, &self.state.compiled.source.id, slot)?;
        let raw = serde_json::to_vec_pretty(&self.checkpoint()?)?;
        ensure!(
            raw.len() as u64 <= MAX_SAVE_BYTES,
            "checkpoint exceeds size budget"
        );
        std::fs::create_dir_all(path.parent().unwrap())?;
        let temp = path.with_extension(format!("{}.tmp", std::process::id()));
        {
            use std::io::Write;
            let mut f = std::fs::File::create(&temp)?;
            f.write_all(&raw)?;
            f.sync_all()?;
        }
        // rename cannot replace an existing file on Windows; use a backup to keep the old save recoverable.
        let backup = path.with_extension("json.bak");
        if path.exists() {
            if backup.exists() {
                std::fs::remove_file(&backup)?;
            }
            std::fs::rename(&path, &backup)?;
        }
        if let Err(e) = std::fs::rename(&temp, &path) {
            if backup.exists() {
                let _ = std::fs::rename(&backup, &path);
            }
            return Err(e.into());
        }
        Ok(json!({"ok":true,"slot":slot,"save_version":1,"rev":self.rev,"tick":self.state.tick}))
    }
    pub fn load_slot(&mut self, root: &Path, slot: &str) -> Result<Value> {
        let path = slot_path(root, &self.state.compiled.source.id, slot)?;
        let path = if path.exists() {
            path
        } else {
            path.with_extension("json.bak")
        };
        ensure!(
            std::fs::metadata(&path)?.len() <= MAX_SAVE_BYTES,
            "checkpoint exceeds size budget"
        );
        let checkpoint: Checkpoint = serde_json::from_slice(&std::fs::read(path)?)?;
        self.restore_checkpoint(&checkpoint)?;
        Ok(json!({"ok":true,"slot":slot,"save_version":1,"rev":self.rev,"tick":self.state.tick}))
    }
}
fn slot_path(root: &Path, world: &str, slot: &str) -> Result<std::path::PathBuf> {
    // Flat file names, including reserved Windows names, never accept a path from a protocol request.
    ensure!(
        !slot.is_empty()
            && slot.len() <= 48
            && slot
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_'),
        "invalid save slot"
    );
    let world = world
        .bytes()
        .map(|b| format!("{b:02x}"))
        .collect::<String>();
    let mut path = root.to_path_buf();
    for chunk in world.as_bytes().chunks(96) {
        path.push(std::str::from_utf8(chunk)?);
    }
    Ok(path.join(format!("slot-{slot}.json")))
}
