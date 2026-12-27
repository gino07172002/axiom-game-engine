//! What hangs on bones (`animation.attachment`). Placed after every player has its pose of this step,
//! so nothing trails behind; what hangs on something that hangs itself comes after it. The world
//! validators see to it that nothing else moves these entities.
use super::{rig::model_of, AnimationSystem, Controller};
use crate::world::RuntimeState;
use anyhow::{ensure, Context, Result};
use axiom_animation::attach::{order, Attach, AttachArgs, Holder, ATTACH};
use serde_json::{json, Value};
use std::collections::BTreeMap;

struct Attached {
    id: String,
    authored: Option<Holder>,
    to: Option<Holder>,
}

#[derive(Default)]
pub(super) struct Attachments {
    all: Vec<Attached>,
    /// Those that hang on something, in the order they are placed.
    order: Vec<usize>,
}

impl Attachments {
    pub(super) fn build(
        state: &RuntimeState,
        players: &BTreeMap<String, Controller>,
    ) -> Result<Self> {
        let mut all = Vec::new();
        for e in &state.compiled.entities {
            let Some(value) = e.components.get(ATTACH) else {
                continue;
            };
            // Those with a stricter rule of their own are refused when the world is written.
            let movers = &state.registry.movers;
            let other = e
                .components
                .keys()
                .find(|c| *c != ATTACH && movers.contains_key(*c));
            if let Some(other) = other {
                anyhow::bail!(
                    "{} has {ATTACH} and {other} (moved by {}); an entity takes one mover",
                    e.id,
                    movers[other]
                );
            }
            let Attach { to } = serde_json::from_value(value.clone())?;
            if let Some(to) = &to {
                let path = format!(
                    "/entities/@{}/components/{ATTACH}/to",
                    axiom_core::local::escape(&e.id)
                );
                axiom_core::local::at(&path, check(state, players, to))?;
            }
            all.push(Attached {
                id: e.id.clone(),
                authored: to.clone(),
                to,
            });
        }
        let order = placing(state, &all, None).context("entities hang on each other")?;
        Ok(Self { all, order })
    }

    fn find(&self, id: &str) -> Result<usize> {
        let found = self.all.iter().position(|a| a.id == id);
        found.with_context(|| format!("{id} has no component {ATTACH}"))
    }

    pub(super) fn save(&self) -> BTreeMap<String, Option<Holder>> {
        let all = self.all.iter();
        all.map(|a| (a.id.clone(), a.to.clone())).collect()
    }

    pub(super) fn load(
        &mut self,
        state: &RuntimeState,
        players: &BTreeMap<String, Controller>,
        saved: BTreeMap<String, Option<Holder>>,
    ) -> Result<()> {
        ensure!(
            saved.len() == self.all.len(),
            "checkpoint {ATTACH} does not match the content"
        );
        for (id, to) in saved {
            if let Some(to) = &to {
                to.validate()?;
                check(state, players, to)?;
            }
            let entry = self.find(&id)?;
            self.all[entry].to = to;
        }
        self.order = placing(state, &self.all, None).context("entities hang on each other")?;
        Ok(())
    }

    /// What the game attached or let go stays so over an edit that does not touch the component,
    /// while the bone is still there.
    pub(super) fn transfer(
        &mut self,
        old: &Self,
        state: &RuntimeState,
        players: &BTreeMap<String, Controller>,
    ) {
        for a in &mut self.all {
            let before = old.all.iter().find(|b| b.id == a.id);
            let Some(before) = before.filter(|b| b.authored == a.authored) else {
                continue;
            };
            if (before.to.as_ref()).is_none_or(|to| check(state, players, to).is_ok()) {
                a.to.clone_from(&before.to);
            }
        }
        match placing(state, &self.all, None) {
            Some(order) => self.order = order,
            // An edited entity now hangs on one that the game had hung on it.
            None => {
                for a in &mut self.all {
                    a.to.clone_from(&a.authored);
                }
                self.order = placing(state, &self.all, None).unwrap_or_default();
            }
        }
    }

    pub(super) fn metrics(&self) -> Option<Value> {
        let held = self.order.iter().map(|i| {
            let a = &self.all[*i];
            let to = a.to.as_ref().expect("in the order");
            (a.id.clone(), json!({"entity": to.entity, "bone": to.bone}))
        });
        let held: serde_json::Map<_, _> = held.collect();
        (!self.all.is_empty()).then(|| held.into())
    }

    /// Tells the other systems what hangs on what; after every change of that.
    pub(super) fn publish(&self, state: &mut RuntimeState) {
        let held = self.order.iter().filter_map(|i| {
            let a = &self.all[*i];
            Some((a.id.clone(), a.to.as_ref()?.entity.clone()))
        });
        state.animation_cues.held = held.collect();
    }

    /// Puts each where its holder is now.
    pub(super) fn place(&self, state: &mut RuntimeState, players: &BTreeMap<String, Controller>) {
        for i in &self.order {
            let Attached { id, to, .. } = &self.all[*i];
            let Some(to) = to else { continue };
            let indices = &state.compiled.indices;
            let (Some(&slot), Some(&on)) = (indices.get(id), indices.get(&to.entity)) else {
                continue;
            };
            // It stays where it is while there is nothing to follow.
            if !state.compiled.enabled[on] {
                continue;
            }
            let mut holder = model_of(state, on);
            if let Some(bone) = &to.bone {
                let pose = players.get(&to.entity).and_then(|p| {
                    let bone = p.asset.skeleton.indices.get(bone)?;
                    p.globals.get(*bone)
                });
                let Some(pose) = pose else { continue };
                holder *= *pose;
            }
            let (_, rotation, _) = holder.to_scale_rotation_translation();
            let Some(before) = &state.transforms[slot] else {
                continue;
            };
            let mut next = before.clone();
            next.position = holder.transform_point3(to.position).to_array();
            next.rotation = (rotation * to.rotation).normalize().to_array();
            // A holder without extent has no rotation.
            if next.validate().is_ok() {
                state.transforms[slot] = Some(next);
            }
        }
    }
}

/// The order of placing `all`, with one of them changed. `None`: some would hang on each other.
fn placing(
    state: &RuntimeState,
    all: &[Attached],
    changed: Option<(usize, Option<&Holder>)>,
) -> Option<Vec<usize>> {
    let c = &state.compiled;
    let to = |i: usize| match changed {
        Some((entry, to)) if entry == i => to,
        _ => all[i].to.as_ref(),
    };
    order(
        all.len(),
        |i| to(i).is_some(),
        |i| {
            // What hangs has no parent, so of the holder and those above it only the topmost can.
            let mut top = *c.indices.get(&to(i)?.entity)?;
            while let Some(parent) = c.parents[top] {
                top = parent;
            }
            all.iter().position(|a| c.indices.get(&a.id) == Some(&top))
        },
    )
}

/// Whether the content has what `to` names.
fn check(state: &RuntimeState, players: &BTreeMap<String, Controller>, to: &Holder) -> Result<()> {
    let slot = state.compiled.indices.get(&to.entity);
    ensure!(
        slot.is_some_and(|s| *s < state.compiled.source.entities.len()),
        "entity {} is not in the content",
        to.entity
    );
    if let Some(bone) = &to.bone {
        let player = players
            .get(&to.entity)
            .with_context(|| format!("{} has no animation.player for bone {bone}", to.entity))?;
        player.asset.skeleton.bone(bone)?;
    }
    Ok(())
}

impl AnimationSystem {
    /// What the action would change; nothing yet.
    pub(super) fn plan_attach(
        &self,
        state: &RuntimeState,
        args: &Value,
    ) -> Result<(usize, Option<Holder>, Vec<usize>)> {
        let AttachArgs { entity, to } = AttachArgs::parse(args)?;
        let entry = self.attachments.find(&entity)?;
        if let Some(to) = &to {
            check(state, &self.players, to)?;
        }
        let order = placing(state, &self.attachments.all, Some((entry, to.as_ref())))
            .context("entities would hang on each other")?;
        Ok((entry, to, order))
    }

    pub(super) fn attach_command(
        &mut self,
        state: &mut RuntimeState,
        args: &Value,
    ) -> Result<Value> {
        let (entry, to, order) = self.plan_attach(state, args)?;
        self.attachments.all[entry].to = to;
        self.attachments.order = order;
        self.attachments.publish(state);
        self.attachments.place(state, &self.players);
        Ok(json!({"attached": self.attachments.metrics()}))
    }
}
