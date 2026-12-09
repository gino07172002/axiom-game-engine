//! A native extension written outside `axiom-runtime`, using only public APIs.
//! It adds a `spin` capability: entities with `spin.rate` rotate about Y every fixed step.
use anyhow::{ensure, Context, Result};
use axiom_core::SystemDescriptor;
use axiom_runtime::world::{
    ActionMap, ControlFlags, Plugin, RuntimeRegistry, RuntimeState, RuntimeSystem, FIXED_DT,
};
use glam::Quat;
use serde_json::{json, Value};
use std::any::Any;

pub struct SpinPlugin;

struct Spin {
    /// (entity slot, radians per second): dense, built once per activation.
    spinners: Vec<(usize, f32)>,
    announce: bool,
}

enum Display {
    Scenes { ids: Option<Vec<String>> },
    Entity { id: String, enabled: bool },
    Rotation { id: String, paused: bool },
}

impl Display {
    fn parse(args: &Value) -> Result<Self> {
        let id = || {
            args["id"]
                .as_str()
                .map(str::to_owned)
                .context("expected id")
        };
        match args["kind"].as_str() {
            Some("scenes") => Ok(Self::Scenes {
                ids: serde_json::from_value(args["ids"].clone())?,
            }),
            Some("entity") => Ok(Self::Entity {
                id: id()?,
                enabled: args["enabled"].as_bool().context("expected enabled bool")?,
            }),
            Some("rotation") => Ok(Self::Rotation {
                id: id()?,
                paused: args["paused"].as_bool().context("expected paused bool")?,
            }),
            _ => anyhow::bail!("expected display kind scenes, entity, or rotation"),
        }
    }
}

fn rate(v: &Value) -> Result<f32> {
    let r = v
        .get("degrees_per_second")
        .and_then(Value::as_f64)
        .ok_or_else(|| anyhow::anyhow!("spin.rate needs degrees_per_second"))?;
    ensure!(
        r.is_finite() && r.abs() <= 3600.0,
        "degrees_per_second must be -3600..3600"
    );
    Ok(r as f32)
}

impl RuntimeSystem for Spin {
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn checkpoint_supported(&self) -> bool {
        // Stateless: everything lives in transforms, which checkpoints already store.
        true
    }
    fn command(
        &mut self,
        state: &mut RuntimeState,
        capability: &str,
        action: &str,
        args: &Value,
    ) -> Option<Result<Value>> {
        if (capability, action) == ("spin", "announce") {
            return Some(state.emit_audio("spin-start").map(|()| Value::Null));
        }
        if (capability, action) == ("spin", "display") {
            return Some((|| {
                match Display::parse(args)? {
                    Display::Scenes { ids } => state.set_active_scenes(ids.as_deref())?,
                    Display::Entity { id, enabled } => state.set_entity_enabled(&id, enabled)?,
                    Display::Rotation { id, paused } => {
                        state.set_control_suppressed(&id, ControlFlags::LOOK_AT, paused)?;
                    }
                }
                Ok(Value::Null)
            })());
        }
        None
    }
    fn step(&mut self, state: &mut RuntimeState, _input: &ActionMap) {
        if state.tick == 1 && self.announce && state.audio_cues().any(|cue| cue == "spin-start") {
            if let Err(error) = state.queue_call("spin", "announce", Value::Null) {
                eprintln!("spin.announce: {error:#}");
            }
        }
        for &(slot, radians) in &self.spinners {
            if !state.compiled.enabled[slot] {
                continue;
            }
            if state
                .control_suppressed(&state.compiled.entities[slot].id)
                .contains(ControlFlags::LOOK_AT)
            {
                continue;
            }
            if let Some(t) = state.transforms[slot].as_mut() {
                let q = Quat::from_rotation_y(radians * FIXED_DT) * Quat::from_array(t.rotation);
                t.rotation = q.normalize().to_array();
            }
        }
    }
}

impl Plugin for SpinPlugin {
    fn id(&self) -> &str {
        "example.spin"
    }
    fn register(&self, r: &mut RuntimeRegistry) {
        r.authoring.capabilities.insert("spin".into(), 1);
        r.authoring.component(
            "spin.rate",
            "spin",
            json!({"degrees_per_second":"-3600..3600"}),
            |v| rate(v).map(|_| ()),
        );
        r.authoring
            .action("spin.announce", "spin", json!({}), |args| {
                ensure!(args.is_null(), "spin.announce takes no arguments");
                Ok(())
            });
        r.authoring.action(
            "spin.display",
            "spin",
            json!({"kind":"scenes {ids} | entity {id, enabled} | rotation {id, paused}"}),
            |args| Display::parse(args).map(drop),
        );
        r.authoring.systems.insert(
            "spin.step".into(),
            SystemDescriptor {
                id: "spin.step".into(),
                capability: "spin".into(),
                phase: 9,
                reads: vec!["spin.rate".into()],
                writes: vec!["core.transform".into()],
                after: vec![],
            },
        );
        r.factories.insert("spin.step".into(), |state| {
            let mut spinners = vec![];
            for (slot, e) in state.compiled.entities.iter().enumerate() {
                if let Some(v) = e.components.get("spin.rate") {
                    ensure!(
                        e.transform.is_some(),
                        "{} spins without core.transform",
                        e.id
                    );
                    spinners.push((slot, rate(v)?.to_radians()));
                }
            }
            let announce = state.entities_tagged("spin.announce").next().is_some();
            Ok(Box::new(Spin { spinners, announce }) as Box<dyn RuntimeSystem>)
        });
    }
}
