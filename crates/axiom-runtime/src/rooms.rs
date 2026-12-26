//! Which rooms of `render.rooms` a camera sees: from the ones it is in through the openings, each
//! of which narrows the view of what lies behind it.
use crate::presentation::RenderView;
use anyhow::Result;
use axiom_core::rooms::{RenderRooms, ROOMS};
use glam::{Vec3, Vec4};

type Bounds = (Vec3, Vec3);

/// Closer to an opening than this one is in both its rooms: the wall it is in may belong to none.
const DOORSTEP: f32 = 0.3;
/// A mesh this close to a room can be seen from it: its walls stand around the box.
const WALL: f32 = 0.3;
/// A mesh this close to a side of its room is part of it.
const TOUCH: f32 = 0.02;

/// Asked by the renderer, with the views it draws: until then they can still change.
pub struct Rooms {
    rooms: Vec<Bounds>,
    /// The spaces it joins (the outside is the one after the rooms) and its box.
    portals: Vec<([usize; 2], Bounds)>,
}

/// The part of the picture a room is seen in: `[left, bottom, right, top]` on the plane at
/// distance 1 in front of the camera.
type Window = [f32; 4];

/// What one camera sees of the rooms.
pub(crate) struct Seen {
    /// Per space it sees into, the sides of the part of its view that shows it.
    spaces: Vec<(usize, [Vec4; 4])>,
}

fn touch(a: Bounds, b: Bounds) -> bool {
    a.0.cmple(b.1).all() && b.0.cmple(a.1).all()
}
/// Whether a mesh is only to be seen from inside `room`: not when it reaches the sides or the
/// ceiling, as its outer walls do, or lies in the floor. What stands on the floor is.
fn indoors(mesh: Bounds, room: Bounds) -> bool {
    let floor = if mesh.1.y < room.0.y + WALL {
        TOUCH
    } else {
        0.0
    };
    (room.0 + Vec3::new(TOUCH, floor, TOUCH))
        .cmple(mesh.0)
        .all()
        && mesh.1.cmple(room.1 - TOUCH).all()
}
fn overlap(a: Window, b: Window) -> Option<Window> {
    let w = [
        a[0].max(b[0]),
        a[1].max(b[1]),
        a[2].min(b[2]),
        a[3].min(b[3]),
    ];
    (w[0] <= w[2] && w[1] <= w[3]).then_some(w)
}
fn around(a: Window, b: Window) -> Window {
    [
        a[0].min(b[0]),
        a[1].min(b[1]),
        a[2].max(b[2]),
        a[3].max(b[3]),
    ]
}

impl Rooms {
    pub(crate) fn of(state: &crate::world::RuntimeState) -> Result<Option<Self>> {
        let Some(value) = state.compiled.source.resources.get(ROOMS) else {
            return Ok(None);
        };
        let source: RenderRooms = serde_json::from_value(value.clone())?;
        source.validate()?;
        Ok((!source.rooms.is_empty()).then(|| Self::new(&source)))
    }
    fn new(source: &RenderRooms) -> Self {
        let bounds = |min, max| (Vec3::from_array(min), Vec3::from_array(max));
        let index = |id: &String| source.rooms.keys().position(|r| r == id);
        let outside = source.rooms.len();
        let portals = source.portals.iter().map(|p| {
            let side = |i| p.rooms.get(i).and_then(index).unwrap_or(outside);
            ([side(0), side(1)], bounds(p.min, p.max))
        });
        Self {
            rooms: source
                .rooms
                .values()
                .map(|r| bounds(r.min, r.max))
                .collect(),
            portals: portals.collect(),
        }
    }

    /// `None`: everything may be seen.
    pub(crate) fn seen_by(&self, view: &RenderView) -> Option<Seen> {
        // The Scene view of the editor looks through walls.
        if view.id == crate::presentation::EDITOR_SCENE_VIEW {
            return None;
        }
        let axiom_core::Projection::Perspective { fov_degrees } = view.camera.projection else {
            return None;
        };
        let right = view.forward.cross(view.up).normalize_or_zero();
        let up = right.cross(view.forward);
        let eye = view.eye;
        let half = (fov_degrees.to_radians() * 0.5).tan();
        let wide = half * crate::static_mesh::widest_aspect(view);
        let whole = [-wide, -half, wide, half];

        let outside = self.rooms.len();
        let mut windows: Vec<Option<Window>> = vec![None; outside + 1];
        let mut open = vec![];
        let mut start = |space: usize| {
            if windows[space].replace(whole).is_none() {
                open.push(space);
            }
        };
        let here = |margin: f32| (eye - Vec3::splat(margin), eye + Vec3::splat(margin));
        let mut indoors = false;
        for (i, room) in self.rooms.iter().enumerate() {
            if touch(here(0.0), *room) {
                start(i);
                indoors = true;
            }
        }
        for (sides, portal) in &self.portals {
            if touch(here(DOORSTEP), *portal) {
                sides.iter().for_each(|side| start(*side));
                indoors = true;
            }
        }
        if !indoors {
            start(outside);
        }

        // The picture of an opening on the plane at distance 1.
        let window = |(low, high): Bounds, behind: Window| -> Option<Window> {
            let mut out: Option<Window> = None;
            let (mut in_front, mut all) = (false, true);
            for i in 0..8 {
                let pick = |bit: usize, a: f32, b: f32| if i & bit == 0 { a } else { b };
                let corner = Vec3::new(
                    pick(1, low.x, high.x),
                    pick(2, low.y, high.y),
                    pick(4, low.z, high.z),
                ) - eye;
                let depth = corner.dot(view.forward);
                in_front |= depth > 0.0;
                if depth < 0.01 {
                    all = false;
                    continue;
                }
                let (x, y) = (corner.dot(right) / depth, corner.dot(up) / depth);
                let point = [x, y, x, y];
                out = Some(out.map_or(point, |w| around(w, point)));
            }
            if !in_front {
                None
            } else if all {
                overlap(out?, behind)
            } else {
                // It reaches past the camera, so it can be anywhere in the picture.
                Some(behind)
            }
        };
        // A room is looked into again when it is seen through a further opening. That ends, but
        // a labyrinth of overlapping openings is not worth the time.
        let mut budget = 16 * (outside + 1) + self.portals.len();
        while let Some(space) = open.pop() {
            budget = budget.checked_sub(1)?;
            let behind = windows[space].expect("an open space has a window");
            for (sides, portal) in &self.portals {
                let next = match *sides {
                    [a, b] if a == space => b,
                    [a, b] if b == space => a,
                    _ => continue,
                };
                let Some(seen) = window(*portal, behind) else {
                    continue;
                };
                let merged = windows[next].map_or(seen, |w| around(w, seen));
                if windows[next].replace(merged) != Some(merged) {
                    open.push(next);
                }
            }
        }
        let sides = |[left, bottom, right_side, top]: Window| {
            let forward = view.forward;
            [
                right - forward * left,
                forward * right_side - right,
                up - forward * bottom,
                forward * top - up,
            ]
            .map(|n| n.extend(-n.dot(eye)))
        };
        let spaces = windows.iter().enumerate();
        Some(Seen {
            spaces: spaces
                .filter_map(|(i, w)| Some((i, sides((*w)?))))
                .collect(),
        })
    }

    /// Whether a mesh with the world box `bounds` can be in the picture.
    pub(crate) fn shows(&self, seen: &Seen, bounds: Bounds) -> bool {
        // A door stands in its opening, which can be deeper than the walls around a room.
        let in_opening = |space: usize| {
            (self.portals.iter())
                .any(|(joins, portal)| joins.contains(&space) && touch(*portal, bounds))
        };
        seen.spaces.iter().any(|(space, sides)| {
            let there = match self.rooms.get(*space) {
                Some((low, high)) => touch((low - WALL, high + WALL), bounds),
                None => !self.rooms.iter().any(|room| indoors(bounds, *room)),
            };
            crate::static_mesh::aabb_in_frustum(sides, bounds.0, bounds.1)
                && (there || in_opening(*space))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// Three rooms in a row along x and one above the first, 4 x 3 x 4 m each. Doorways at
    /// z 1.5 to 2.5 join a-b and b-c; `c` has a window to the outside in its far wall.
    fn row() -> Rooms {
        let room = |x: f32, y: f32| json!({"min": [x, y, 0.0], "max": [x + 4.0, y + 3.0, 4.0]});
        let source: RenderRooms = serde_json::from_value(json!({
            "rooms": {"a": room(0.0, 0.0), "b": room(4.0, 0.0), "c": room(8.0, 0.0), "over": room(0.0, 3.0)},
            "portals": [
                {"rooms": ["a", "b"], "min": [3.9, 0, 1.5], "max": [4.1, 2, 2.5]},
                {"rooms": ["c", "b"], "min": [7.9, 0, 1.5], "max": [8.1, 2, 2.5]},
                {"rooms": ["c"], "min": [11.9, 1, 1], "max": [12.1, 2, 3]}
            ]
        }))
        .unwrap();
        source.validate().unwrap();
        Rooms::new(&source)
    }
    fn view(eye: [f32; 3], at: [f32; 3]) -> RenderView {
        let eye = Vec3::from_array(eye);
        RenderView {
            id: "test".into(),
            eye,
            forward: (Vec3::from_array(at) - eye).normalize(),
            up: Vec3::Y,
            camera: axiom_core::Camera::perspective(),
            instances: vec![],
        }
    }
    fn thing(at: [f32; 3]) -> Bounds {
        let at = Vec3::from_array(at);
        (at - Vec3::splat(0.2), at + Vec3::splat(0.2))
    }
    /// Which of the things a view shows: in the four rooms, outside, and a wall between a and b.
    fn shown(rooms: &Rooms, view: &RenderView) -> [bool; 6] {
        let seen = rooms.seen_by(view).unwrap();
        let wall = (Vec3::new(3.9, 0.0, 0.0), Vec3::new(4.1, 3.0, 4.0));
        [
            thing([2.0, 1.0, 2.0]),
            thing([6.0, 1.0, 2.0]),
            thing([10.0, 1.0, 2.0]),
            thing([2.0, 4.0, 2.0]),
            thing([20.0, 1.5, 2.0]),
            wall,
        ]
        .map(|bounds| rooms.shows(&seen, bounds))
    }

    #[test]
    fn one_sees_through_openings_in_line_and_not_through_walls() {
        let rooms = row();
        // Along the doorways and out of the window.
        let along = view([0.5, 1.5, 2.0], [12.0, 1.5, 2.0]);
        assert_eq!(shown(&rooms, &along), [true, true, true, false, true, true]);
        // Turned away from the doorway there is only the room (and its walls).
        let away = view([3.0, 1.5, 2.0], [0.0, 1.5, 2.0]);
        assert_eq!(shown(&rooms, &away)[1..5], [false; 4]);
        // The doorway shows b, but not what is beside it in b.
        let seen = rooms.seen_by(&along).unwrap();
        assert!(rooms.shows(&seen, thing([5.0, 1.0, 2.0])));
        assert!(!rooms.shows(&seen, thing([5.0, 1.0, 0.4])));
        // From outside, far to the side, the window shows a bit of c and no further room.
        let outside = view([16.0, 1.5, -2.0], [10.0, 1.5, 2.0]);
        let shown = shown(&rooms, &outside);
        assert_eq!(
            (shown[0], shown[1], shown[3], shown[4]),
            (false, false, false, false)
        );
        let seen = rooms.seen_by(&outside).unwrap();
        assert!(rooms.shows(&seen, thing([10.8, 1.4, 2.0])));
    }

    #[test]
    fn a_camera_in_a_doorway_is_in_both_rooms() {
        let rooms = row();
        // Close enough that the doorway reaches past the camera.
        for x in [3.75, 4.0, 4.25] {
            let shown = shown(&rooms, &view([x, 1.5, 2.0], [0.0, 1.4, 2.0]));
            assert!(shown[0] && !shown[3], "at {x}");
            let seen = rooms
                .seen_by(&view([x, 1.5, 2.0], [12.0, 1.4, 2.0]))
                .unwrap();
            // Beside the doorway in b: seen from it, not from further back.
            assert!(rooms.shows(&seen, thing([7.0, 1.0, 0.5])), "at {x}");
        }
    }

    #[test]
    fn walls_around_the_rooms_and_doors_behind_the_camera() {
        let room = |min: [f32; 3], max: [f32; 3]| json!({"min": min, "max": max});
        // `b` stands behind a wall of 0.2 m after `a`; `hall` runs along both.
        let source: RenderRooms = serde_json::from_value(json!({
            "rooms": {
                "a": room([0.0, 0.0, 0.0], [4.0, 3.0, 4.0]),
                "b": room([4.2, 0.0, 0.0], [8.2, 3.0, 4.0]),
                "hall": room([-1.0, 0.0, 4.2], [9.0, 3.0, 6.0])
            },
            "portals": [
                {"rooms": ["a", "b"], "min": [4.08, 0, 1.5], "max": [4.12, 2, 2.5]},
                {"rooms": ["a", "hall"], "min": [0.2, 0, 4.0], "max": [1.0, 2, 4.2]}
            ]
        }))
        .unwrap();
        let rooms = Rooms::new(&source);
        let shows = |eye, at, what| {
            let seen = rooms.seen_by(&view(eye, at)).unwrap();
            rooms.shows(&seen, thing(what))
        };
        // On the doorstep, in the wall between them, one is in both.
        let doorstep = [4.02, 1.5, 2.0];
        assert!(shows(doorstep, [0.0, 1.5, 2.0], [1.0, 1.0, 1.0]));
        assert!(shows(doorstep, [8.0, 1.5, 2.0], [7.0, 1.0, 1.0]));
        // What is in the wall of a room belongs to it, what is further out does not.
        let inside = [3.0, 1.5, 2.0];
        assert!(shows(inside, [0.0, 1.5, 2.0], [-0.4, 1.5, 2.0]));
        assert!(!shows(inside, [0.0, 1.5, 2.0], [-0.6, 1.5, 2.0]));
        // The hall goes on in front of the camera, but its door is behind it.
        assert!(!shows(inside, [4.0, 1.5, 2.0], [7.0, 1.5, 4.8]));
        assert!(shows(inside, [0.6, 1.5, 4.2], [0.0, 1.5, 4.8]));
    }

    #[test]
    fn a_gate_in_the_middle_of_a_deep_doorway_is_seen_from_both_sides() {
        let source: RenderRooms = serde_json::from_value(json!({
            "rooms": {
                "a": {"min": [0.0, 0.0, 0.0], "max": [4.0, 3.0, 4.0]},
                "b": {"min": [5.0, 0.0, 0.0], "max": [9.0, 3.0, 4.0]},
                "c": {"min": [0.0, 0.0, 5.0], "max": [4.0, 3.0, 9.0]}
            },
            "portals": [{"rooms": ["a", "b"], "min": [4.0, 0, 1.5], "max": [5.0, 2, 2.5]}]
        }))
        .unwrap();
        let rooms = Rooms::new(&source);
        let gate = (Vec3::new(4.45, 0.0, 1.5), Vec3::new(4.55, 2.0, 2.5));
        let shows = |eye, at| rooms.shows(&rooms.seen_by(&view(eye, at)).unwrap(), gate);
        let middle = [4.5, 1.0, 2.0];
        assert!(shows([1.0, 1.5, 2.0], middle) && shows([8.0, 1.5, 2.0], middle));
        // Not from a room without that opening, nor with the back to it.
        assert!(!shows([2.0, 1.5, 7.0], middle));
        assert!(!shows([1.0, 1.5, 2.0], [0.0, 1.5, 2.0]));
    }

    #[test]
    fn what_cannot_be_decided_is_drawn() {
        let mut flat = view([2.0, 1.5, 2.0], [0.0, 1.5, 2.0]);
        flat.camera.projection = axiom_core::Projection::Orthographic { height: 10.0 };
        assert!(row().seen_by(&flat).is_none());
        // Meshes that stick out of their room are drawn when the outside is.
        let rooms = row();
        let outside = view([6.0, 1.5, -6.0], [6.0, 1.5, 0.0]);
        let seen = rooms.seen_by(&outside).unwrap();
        let bounds = |z: f32| (Vec3::new(5.0, 0.0, z), Vec3::new(7.0, 2.5, 3.0));
        assert!(rooms.shows(&seen, bounds(-0.1)) && !rooms.shows(&seen, bounds(0.1)));
        // So is a wall, ceiling or floor just inside the box of its room.
        assert!(rooms.shows(&seen, bounds(0.0)));
        let slab = |y: f32| (Vec3::new(5.0, y, 0.5), Vec3::new(7.0, y + 0.1, 3.5));
        assert_eq!(
            [0.0, 1.0, 2.9].map(|y| rooms.shows(&seen, slab(y))),
            [true, false, true]
        );
    }
}
