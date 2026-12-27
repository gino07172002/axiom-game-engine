//! `animation.attachment`: an entity that hangs on a bone of another one (what a hand holds, a hat,
//! a lamp on a belt). The runtime moves it after the bones, in the same fixed step.
use crate::*;

pub const ATTACH: &str = "animation.attachment";
pub const MAX_ATTACHED: usize = 256;

/// What an entity hangs on, and how.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Holder {
    pub entity: String,
    /// A bone of its `animation.player`; its origin without one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bone: Option<String>,
    /// Where on the bone, in its space (as the `offset` of an IK socket).
    #[serde(default)]
    pub position: Vec3,
    #[serde(default)]
    pub rotation: Quat,
}

impl Holder {
    pub fn validate(&self) -> Result<()> {
        axiom_core::valid_id(&self.entity)?;
        ensure!(
            (self.bone.as_ref()).is_none_or(|b| !b.is_empty() && b.len() <= 256),
            "invalid bone"
        );
        ensure!(
            self.position.is_finite()
                && self.rotation.is_finite()
                && (self.rotation.length_squared() - 1.0).abs() < 0.001,
            "position must be finite and rotation a unit quaternion"
        );
        Ok(())
    }
}

/// The component. Without `to` the entity stays where it is until an action attaches it.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Attach {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to: Option<Holder>,
}

/// The action.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AttachArgs {
    pub entity: String,
    pub to: Option<Holder>,
}

impl AttachArgs {
    pub fn parse(value: &serde_json::Value) -> Result<Self> {
        ensure!(
            value.get("to").is_some(),
            "to is required: a holder, or null to let go"
        );
        let args: Self = serde_json::from_value(value.clone())?;
        axiom_core::valid_id(&args.entity)?;
        args.to.as_ref().map_or(Ok(()), Holder::validate)?;
        Ok(args)
    }
}

/// The entries `0..count` that hang on something, each after the one it hangs on (`holder`: the
/// entry that is, if it is one). `None` when some hang on each other.
pub fn order(
    count: usize,
    hangs: impl Fn(usize) -> bool,
    holder: impl Fn(usize) -> Option<usize>,
) -> Option<Vec<usize>> {
    let mut depths = Vec::with_capacity(count);
    for entry in (0..count).filter(|e| hangs(*e)) {
        let (mut depth, mut at) = (0, entry);
        while let Some(next) = holder(at) {
            depth += 1;
            at = next;
            if depth > count {
                return None;
            }
        }
        depths.push((depth, entry));
    }
    depths.sort_unstable();
    Some(depths.into_iter().map(|(_, entry)| entry).collect())
}

pub fn register(r: &mut axiom_core::Registry) {
    let to = "{entity, bone?: of its animation.player (its origin without), position?: [x,y,z] in the space of the bone, rotation?: [x,y,z,w]}";
    r.component(
        ATTACH,
        "animation",
        serde_json::json!({
            "to": format!("{to}; optional: without it the entity waits for the animation.attach action"),
            "order": "moved after the bones in the same fixed step; keeps its own scale; needs animation.evaluate in systems",
        }),
        |v| {
            let attach: Attach = serde_json::from_value(v.clone())?;
            attach.to.as_ref().map_or(Ok(()), Holder::validate)
        },
    );
    r.movers.insert(ATTACH.into(), "animation.evaluate".into());
    r.action(
        "animation.attach",
        "animation",
        serde_json::json!({
            "entity": "an entity that has the component animation.attachment",
            "to": format!("{to}, or null: let go, it stays where it is"),
        }),
        |v| AttachArgs::parse(v).map(drop),
    );
    r.world_validators.push(|w| {
        let own = |e: &axiom_core::Entity| {
            let prefab = e.prefab.as_ref().and_then(|p| w.prefabs.get(p));
            e.components.contains_key(ATTACH)
                || prefab.is_some_and(|p| p.components.contains_key(ATTACH))
        };
        let mut attached = Vec::new();
        for e in w.entities.iter().filter(|e| own(e)) {
            let components = w.resolved_components(e);
            let attach: Attach = serde_json::from_value(components[ATTACH].clone())?;
            ensure!(
                components.contains_key("core.transform"),
                "{ATTACH} on {} requires core.transform",
                e.id
            );
            ensure!(
                !w.relations
                    .iter()
                    .any(|r| r.kind == "parent" && r.source == e.id),
                "{ATTACH} on {}: an entity with a parent already follows it",
                e.id
            );
            if let Some(to) = &attach.to {
                let holder = w.entities.iter().find(|x| x.id == to.entity);
                let holder = holder.with_context(|| {
                    format!("{ATTACH} on {}: entity {} does not exist", e.id, to.entity)
                })?;
                ensure!(
                    to.bone.is_none()
                        || w.resolved_components(holder)
                            .contains_key("animation.player"),
                    "{ATTACH} on {}: {} has no animation.player for the bone",
                    e.id,
                    to.entity
                );
            }
            attached.push((e.id.as_str(), attach.to));
        }
        if attached.is_empty() {
            return Ok(());
        }
        ensure!(
            attached.len() <= MAX_ATTACHED,
            "{ATTACH} budget exceeded ({} > {MAX_ATTACHED})",
            attached.len()
        );
        ensure!(
            w.systems.iter().any(|s| s == "animation.evaluate"),
            "{ATTACH} on {} needs the animation.evaluate system (add it to systems)",
            attached[0].0
        );
        let parent = |id: &str| {
            let mut parents = w.relations.iter().filter(|r| r.kind == "parent");
            parents.find(|r| r.source == id).map(|r| r.target.as_str())
        };
        // What hangs has no parent, so of the holder and those above it only the topmost can.
        let holder = |i: usize| {
            let mut top = attached[i].1.as_ref()?.entity.as_str();
            for _ in 0..w.entities.len() {
                let Some(above) = parent(top) else { break };
                top = above;
            }
            attached.iter().position(|(id, _)| *id == top)
        };
        ensure!(
            order(attached.len(), |i| attached[i].1.is_some(), holder).is_some(),
            "{ATTACH}: entities hang on each other"
        );
        Ok(())
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_something_hangs_on_comes_first() {
        // 0 on 2, 2 on 3, 3 on something else, 1 on nothing.
        let holders = [Some(2), None, Some(3), None];
        let hangs = |i: usize| i != 1;
        assert_eq!(order(4, hangs, |i| holders[i]), Some(vec![3, 2, 0]));
        let ring = [Some(1), Some(0), Some(0)];
        assert_eq!(order(3, |_| true, |i| ring[i]), None);
        assert_eq!(order(1, |_| true, |_| Some(0)), None, "itself");
        assert_eq!(order(0, |_| true, |_| None), Some(vec![]));
    }

    #[test]
    fn an_action_says_what_to_do() {
        let parse = |v| AttachArgs::parse(&v);
        assert!(parse(serde_json::json!({"entity": "cup"})).is_err());
        let loose = parse(serde_json::json!({"entity": "cup", "to": null})).unwrap();
        assert!(loose.to.is_none());
        let held = serde_json::json!({"entity": "cup", "to": {"entity": "hero", "bone": "hand"}});
        let to = parse(held).unwrap().to.unwrap();
        assert_eq!((to.position, to.rotation), (Vec3::ZERO, Quat::IDENTITY));
        let bent = serde_json::json!({"entity": "cup", "to": {"entity": "hero", "rotation": [1, 1, 0, 0]}});
        assert!(parse(bent).is_err());
    }
}
