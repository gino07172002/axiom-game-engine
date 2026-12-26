//! `render.rooms`: the rooms of a world and the openings between them, by which the static meshes
//! behind walls are left out of the picture. What the walls look like is not part of it.
use anyhow::{ensure, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;

pub const ROOMS: &str = "render.rooms";
pub const MAX_ROOMS: usize = 512;
pub const MAX_PORTALS: usize = 2048;

/// A box along the world axes.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Room {
    pub min: [f32; 3],
    pub max: [f32; 3],
}

/// An opening one can see through: a doorway, a window, a stairwell.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Portal {
    /// The two rooms it joins, or one that it opens to the outside.
    pub rooms: Vec<String>,
    pub min: [f32; 3],
    pub max: [f32; 3],
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct RenderRooms {
    #[serde(default)]
    pub rooms: BTreeMap<String, Room>,
    #[serde(default)]
    pub portals: Vec<Portal>,
}

fn check_box(what: &str, min: [f32; 3], max: [f32; 3], flat: bool) -> Result<()> {
    let ordered = min.iter().zip(&max).all(|(a, b)| a < b || (flat && a == b));
    ensure!(
        ordered && min.iter().chain(&max).all(|v| v.abs() <= 1e6),
        "{what}: min must be {} max on every axis, within 1e6",
        if flat { "at most" } else { "less than" }
    );
    Ok(())
}

impl RenderRooms {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            self.rooms.len() <= MAX_ROOMS && self.portals.len() <= MAX_PORTALS,
            "{ROOMS} holds at most {MAX_ROOMS} rooms and {MAX_PORTALS} portals"
        );
        for (id, room) in &self.rooms {
            ensure!(!id.is_empty(), "a room needs an ID");
            check_box(&format!("room {id}"), room.min, room.max, false)?;
        }
        for (i, portal) in self.portals.iter().enumerate() {
            let what = format!("portals/{i}");
            check_box(&what, portal.min, portal.max, true)?;
            ensure!(
                matches!(portal.rooms.len(), 1 | 2) && portal.rooms.first() != portal.rooms.get(1),
                "{what}: rooms must name the two rooms it joins, or one for an opening to the outside"
            );
            if let Some(unknown) = portal.rooms.iter().find(|r| !self.rooms.contains_key(*r)) {
                anyhow::bail!("{what}: unknown room '{unknown}'");
            }
        }
        Ok(())
    }
}

/// The rooms and the openings of two packages together.
pub fn merge(a: &Value, b: &Value) -> Result<Value> {
    let mut all = RenderRooms::deserialize(a)?;
    let more = RenderRooms::deserialize(b)?;
    for (id, room) in more.rooms {
        ensure!(!all.rooms.contains_key(&id), "duplicate room '{id}'");
        all.rooms.insert(id, room);
    }
    all.portals.extend(more.portals);
    Ok(serde_json::to_value(all)?)
}

pub fn rooms_schema() -> Value {
    json!({
        "rooms": format!("id -> {{min: [x,y,z], max: [x,y,z]}}: world boxes, up to {MAX_ROOMS}; they may touch or overlap"),
        "portals": format!("[{{rooms: [A, B] or [A] for an opening to the outside, min, max}}], up to {MAX_PORTALS}: boxes around doorways, windows, stairwells (doors count as open)"),
        "effect": "a render.static_mesh is not drawn for a camera when no line of openings leads from the rooms the camera is in to a room the mesh touches; shadows and reflection probes still see it. A mesh that is not inside one room also belongs to the outside",
        "limits": "a missing portal makes what is behind it disappear; orthographic cameras, the editor's Scene view, animated and procedural meshes are not affected"
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rooms_are_checked_with_reasons() {
        let check =
            |v: Value| -> Result<()> { serde_json::from_value::<RenderRooms>(v)?.validate() };
        let rooms = json!({"a": {"min": [0, 0, 0], "max": [4, 3, 4]}, "b": {"min": [4, 0, 0], "max": [8, 3, 4]}});
        let with = |portals: Value| check(json!({"rooms": rooms, "portals": portals}));
        check(json!({})).unwrap();
        // An opening may be flat.
        with(json!([
            {"rooms": ["a", "b"], "min": [4, 0, 1], "max": [4, 2, 2]},
            {"rooms": ["b"], "min": [7.9, 1, 1], "max": [8.1, 2, 2]}
        ]))
        .unwrap();
        let error = |r: Result<()>| format!("{:#}", r.unwrap_err());
        let portal = |rooms: Value| {
            error(with(
                json!([{"rooms": rooms, "min": [4, 0, 1], "max": [4, 2, 2]}]),
            ))
        };
        assert!(portal(json!(["a", "c"])).contains("unknown room 'c'"));
        assert!(portal(json!(["a", "a"])).contains("two rooms"));
        assert!(portal(json!([])).contains("two rooms"));
        assert!(portal(json!(["a", "b", "a"])).contains("two rooms"));
        let flat = json!({"rooms": {"a": {"min": [0, 0, 0], "max": [4, 0, 4]}}});
        assert!(error(check(flat)).contains("less than"));
        let turned = json!([{"rooms": ["a"], "min": [4, 2, 1], "max": [4, 0, 2]}]);
        assert!(error(with(turned)).contains("at most"));
    }

    #[test]
    fn two_packages_bring_their_rooms_together() {
        let part = |id: &str| {
            let room = json!({"min": [0.0, 0.0, 0.0], "max": [4.0, 3.0, 4.0]});
            let window = json!({"rooms": [id], "min": [4.0, 1.0, 1.0], "max": [4.0, 2.0, 2.0]});
            json!({"rooms": {id: room}, "portals": [window]})
        };
        let merger = crate::Registry::core().resource_mergers[ROOMS];
        let both: RenderRooms =
            serde_json::from_value(merger(&part("a"), &part("b")).unwrap()).unwrap();
        both.validate().unwrap();
        assert_eq!((both.rooms.len(), both.portals.len()), (2, 2));
        let twice = merger(&part("a"), &part("a")).unwrap_err();
        assert!(twice.to_string().contains("duplicate room 'a'"));
    }
}
