//! The order of the blended surfaces of a view: from far to near, cubes and mesh parts together,
//! for the cameras and the probe captures alike.
use glam::{Mat4, Vec3};

/// Of surfaces that are equally far the lesser is drawn first: cubes, then meshes, in the order
/// of the world.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Surface {
    Cube { run: u32, instance: u32 },
    Part { mesh: u32, part: u32 },
}

/// How far the surface with the box `bounds` in `model` space is from `eye`: to its middle, or, if
/// it surrounds the eye as a sky dome does, to its corners, since the rest of it lies behind what
/// is inside.
pub(crate) fn distance(eye: Vec3, model: &Mat4, (low, high): (Vec3, Vec3)) -> f32 {
    let middle = model.transform_point3((low + high) * 0.5);
    let half = model.transform_vector3((high - low) * 0.5).length();
    if crate::mesh_render::distance_squared(eye, model, (low, high)) == 0.0 {
        half
    } else {
        middle.distance(eye)
    }
}

pub(crate) fn sort(surfaces: &mut [(f32, Surface)]) {
    surfaces.sort_unstable_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pane(z: f32) -> (Mat4, (Vec3, Vec3)) {
        let half = Vec3::new(1.0, 1.0, 0.0);
        (Mat4::from_translation(Vec3::Z * z), (-half, half))
    }

    #[test]
    fn the_far_surface_is_first_whatever_the_order_of_the_world() {
        let dome = (Mat4::from_scale(Vec3::splat(80.0)), (-Vec3::ONE, Vec3::ONE));
        let world = [pane(-3.0), dome, pane(-9.0), pane(-6.0)];
        let order = |world: &[(Mat4, (Vec3, Vec3))]| {
            let mut surfaces: Vec<_> = (0..)
                .zip(world)
                .map(|(mesh, (model, bounds))| {
                    let far = distance(Vec3::ZERO, model, *bounds);
                    (far, Surface::Part { mesh, part: 0 })
                })
                .collect();
            sort(&mut surfaces);
            let index = |s| match s {
                Surface::Part { mesh, .. } => mesh as usize,
                Surface::Cube { .. } => unreachable!(),
            };
            surfaces
                .iter()
                .map(|(_, s)| world[index(*s)].0.w_axis.z)
                .collect::<Vec<_>>()
        };
        // The dome is around the eye: its middle is nearest, and it is behind everything.
        assert_eq!(order(&world), [0.0, -9.0, -6.0, -3.0]);
        let mut reversed = world;
        reversed.reverse();
        assert_eq!(order(&reversed), [0.0, -9.0, -6.0, -3.0]);
    }

    #[test]
    fn equally_far_surfaces_keep_the_order_of_the_world() {
        let cube = |instance| Surface::Cube { run: 1, instance };
        let part = |mesh, part| Surface::Part { mesh, part };
        let mut surfaces = [part(2, 0), part(0, 1), cube(4), part(0, 0), cube(3)].map(|s| (5.0, s));
        sort(&mut surfaces);
        let sorted = [cube(3), cube(4), part(0, 0), part(0, 1), part(2, 0)];
        assert_eq!(surfaces.map(|(_, s)| s), sorted);
    }
}
