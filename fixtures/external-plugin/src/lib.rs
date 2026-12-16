//! A third-party plugin written only against the public SDK of `axiom-core` and
//! `axiom-runtime`: capability, component schema with a legacy-form migration, resource,
//! world validator, system with a typed command, discovery topic, observation metrics, and a
//! second plugin that requires the first. Nothing here is genre code and nothing in the
//! engine knows about it.
use anyhow::{ensure, Context, Result};
use axiom_core::{Registry, SystemDescriptor, World};
use axiom_runtime::world::{
    ActionMap, Plugin, PluginRequirement, RuntimeRegistry, RuntimeState, RuntimeSystem,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{any::Any, collections::BTreeMap};

pub const CAPABILITY: &str = "beacon";
pub const COMPONENT: &str = "beacon.light";
pub const RESOURCE: &str = "beacon.config";
pub const SYSTEM: &str = "beacon.blink";

/// `beacon.light`: toggles every `period` fixed ticks.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Light {
    pub period: u32,
    #[serde(default)]
    pub lit: bool,
}
impl Light {
    fn validate(&self) -> Result<()> {
        ensure!(
            (1..=10_000).contains(&self.period),
            "beacon.light period must be 1..=10000 ticks"
        );
        Ok(())
    }
}
/// `beacon.config`: `hide_when_dark` hides dark beacons through the engine's
/// `core.set_enabled` action (a cross-capability typed call, not a private hook).
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    #[serde(default)]
    pub hide_when_dark: bool,
}

/// Version 0 of this plugin stored `[period, lit]`; the normalizer migrates it on read.
/// (The engine consults component normalizers for array-valued legacy forms and for prefab
/// overrides of one: `Registry::normalize`. An object-to-object migration needs a world
/// schema migration instead.)
fn legacy_light(stored: &Value, _inherited: Option<&Value>) -> Option<Value> {
    match stored.as_array()?.as_slice() {
        [period, lit] => Some(json!({ "period": period.as_u64()?, "lit": lit.as_bool()? })),
        _ => None,
    }
}

pub struct BeaconPlugin;
impl Plugin for BeaconPlugin {
    fn id(&self) -> &str {
        "fixture.beacon"
    }
    fn version(&self) -> &str {
        "1.2.0"
    }
    fn register(&self, r: &mut RuntimeRegistry) {
        register_authoring(&mut r.authoring);
        r.factories.insert(SYSTEM.into(), |state| {
            let config: Config = state
                .compiled
                .source
                .resources
                .get(RESOURCE)
                .map(|v| serde_json::from_value(v.clone()))
                .transpose()?
                .unwrap_or_default();
            let mut lights = BTreeMap::new();
            for entity in &state.compiled.entities {
                if let Some(v) = entity.components.get(COMPONENT) {
                    lights.insert(
                        entity.id.clone(),
                        serde_json::from_value::<Light>(v.clone())?,
                    );
                }
            }
            Ok(Box::new(Blink {
                config,
                lights,
                flashes: 0,
                draws: 0,
            }) as Box<dyn RuntimeSystem>)
        });
    }
}

fn register_authoring(r: &mut Registry) {
    r.capabilities.insert(CAPABILITY.into(), 1);
    r.component(
        COMPONENT,
        CAPABILITY,
        json!({"period":"fixed ticks between toggles, 1..=10000","lit?":"bool initial state"}),
        |v| serde_json::from_value::<Light>(v.clone())?.validate(),
    );
    r.components
        .get_mut(COMPONENT)
        .expect("just registered")
        .normalize = Some(legacy_light);
    r.resource(
        RESOURCE,
        CAPABILITY,
        json!({"hide_when_dark?":"bool"}),
        |v| {
            serde_json::from_value::<Config>(v.clone())
                .map(drop)
                .map_err(Into::into)
        },
    );
    r.action(
        "beacon.toggle",
        CAPABILITY,
        json!({"id":"entity ID with beacon.light"}),
        |v| {
            ensure!(
                v.as_object().is_some_and(|o| o.len() == 1)
                    && v.get("id").and_then(Value::as_str).is_some(),
                "beacon.toggle needs exactly {{id}}"
            );
            Ok(())
        },
    );
    r.systems.insert(
        SYSTEM.into(),
        SystemDescriptor {
            id: SYSTEM.into(),
            capability: CAPABILITY.into(),
            phase: 50,
            reads: vec![COMPONENT.into(), RESOURCE.into()],
            writes: vec![],
            after: vec![],
        },
    );
    r.world_validators.push(|w: &World| {
        if !w.capabilities.contains_key(CAPABILITY) {
            return Ok(());
        }
        let lights = w
            .entities
            .iter()
            .filter(|e| w.resolved_components(e).contains_key(COMPONENT))
            .count();
        ensure!(
            lights <= 256,
            "at most 256 beacon.light entities ({lights})"
        );
        Ok(())
    });
    r.topics.insert(
        CAPABILITY.into(),
        json!({"component":COMPONENT,"resource":RESOURCE,"system":SYSTEM,"action":"beacon.toggle","observe":"/metrics/beacon"}),
    );
}

struct Blink {
    config: Config,
    lights: BTreeMap<String, Light>,
    flashes: u64,
    draws: u64,
}
impl Blink {
    fn apply(&self, state: &mut RuntimeState, id: &str) -> Result<()> {
        if self.config.hide_when_dark {
            let lit = self.lights[id].lit;
            state.queue_call("core", "set_enabled", json!({"entity": id, "enabled": lit}))?;
        }
        Ok(())
    }
}
impl RuntimeSystem for Blink {
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn step(&mut self, state: &mut RuntimeState, _input: &ActionMap) {
        let tick = state.tick;
        let due: Vec<String> = self
            .lights
            .iter()
            .filter(|(_, l)| tick % u64::from(l.period) == 0)
            .map(|(id, _)| id.clone())
            .collect();
        for id in due {
            let light = self.lights.get_mut(&id).expect("listed above");
            light.lit = !light.lit;
            self.flashes += u64::from(light.lit);
            // Deterministic stream shared with every other system (same seed => same run).
            self.draws = self.draws.wrapping_add(state.random_u64() >> 60);
            // A full call queue is a recoverable condition the engine reports in observe.
            let _ = self.apply(state, &id);
        }
    }
    /// Hot reload of the same world: live on/off state and counters carry over for beacons
    /// that still exist, while each beacon takes its newly authored period.
    fn transfer(
        &mut self,
        old: &dyn RuntimeSystem,
        _previous: &RuntimeState,
        _next: &mut RuntimeState,
    ) -> Result<()> {
        let old = old
            .as_any()
            .downcast_ref::<Blink>()
            .context("beacon.blink can only take over from beacon.blink")?;
        for (id, light) in &mut self.lights {
            if let Some(previous) = old.lights.get(id) {
                light.lit = previous.lit;
            }
        }
        self.flashes = old.flashes;
        self.draws = old.draws;
        Ok(())
    }
    fn command(
        &mut self,
        state: &mut RuntimeState,
        capability: &str,
        action: &str,
        args: &Value,
    ) -> Option<Result<Value>> {
        if capability != CAPABILITY {
            return None;
        }
        Some((|| {
            ensure!(action == "toggle", "unknown beacon action {action}");
            let id = args["id"].as_str().context("id")?;
            let light = self
                .lights
                .get_mut(id)
                .with_context(|| format!("{id} has no beacon.light"))?;
            light.lit = !light.lit;
            let lit = light.lit;
            self.apply(state, id)?;
            Ok(json!({"id": id, "lit": lit}))
        })())
    }
    fn metrics(&self) -> BTreeMap<String, Value> {
        BTreeMap::from([(
            CAPABILITY.into(),
            json!({
                "lit": self.lights.iter().filter(|(_, l)| l.lit).map(|(id, _)| id).collect::<Vec<_>>(),
                "flashes": self.flashes,
                "draws": self.draws,
            }),
        )])
    }
}

/// A second third-party plugin that builds on the first: it requires `fixture.beacon` 1.x
/// and only adds a discovery topic and an action schema to the beacon capability.
pub struct BeaconExtrasPlugin;
impl Plugin for BeaconExtrasPlugin {
    fn id(&self) -> &str {
        "fixture.beacon-extras"
    }
    fn version(&self) -> &str {
        "0.1.0"
    }
    fn requires(&self) -> Vec<PluginRequirement> {
        vec![PluginRequirement::new("fixture.beacon", "1.1.0")]
    }
    fn register(&self, r: &mut RuntimeRegistry) {
        r.authoring
            .topics
            .insert("beacon_extras".into(), json!({"extends": CAPABILITY}));
    }
}
