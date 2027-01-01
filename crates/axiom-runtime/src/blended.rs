//! The order of the blended surfaces of a view: from far to near, cubes and mesh parts together,
//! for the cameras and the probe captures alike.
use glam::{Mat4, Vec3};

/// Of surfaces that are equally far the lesser is drawn first: cubes, then meshes, in the order
/// of the world.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Surface {
    Cube {
        run: u32,
        instance: u32,
    },
    Part {
        mesh: u32,
        part: u32,
    },
    /// The pane of the one `render.planar_reflection` of the frame.
    Mirror,
}

/// Where a picture is taken from.
#[derive(Clone, Copy)]
pub(crate) struct Viewer {
    pub eye: Vec3,
    /// The direction of an orthographic camera: what is in front of what does not depend on how
    /// far to the side it is.
    pub flat: Option<Vec3>,
}
impl Viewer {
    pub(crate) fn of(view: &crate::presentation::RenderView) -> Self {
        let flat = matches!(
            view.camera.projection,
            axiom_core::Projection::Orthographic { .. }
        );
        Self {
            eye: view.eye,
            flat: flat.then_some(view.forward),
        }
    }
}

/// How far the surface with the box `bounds` in `model` space is from the viewer: to its middle,
/// or, if it surrounds the eye as a sky dome does, to its corners, since the rest of it lies
/// behind what is inside.
pub(crate) fn distance(from: Viewer, model: &Mat4, (low, high): (Vec3, Vec3)) -> f32 {
    let Viewer { eye, flat } = from;
    // In model space: the world box of a thin pane that stands askew would be around much.
    let near = model.inverse().transform_point3(eye);
    let inside = low.cmple(near).all() && near.cmple(high).all();
    let middle = model.transform_point3((low + high) * 0.5);
    let half = model.transform_vector3((high - low) * 0.5).length();
    if inside {
        half
    } else {
        flat.map_or(middle.distance(eye), |forward| (middle - eye).dot(forward))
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
        let from = Viewer {
            eye: Vec3::ZERO,
            flat: None,
        };
        let order = |world: &[(Mat4, (Vec3, Vec3))]| {
            let mut surfaces: Vec<_> = (0..)
                .zip(world)
                .map(|(mesh, (model, bounds))| {
                    let far = distance(from, model, *bounds);
                    (far, Surface::Part { mesh, part: 0 })
                })
                .collect();
            sort(&mut surfaces);
            let index = |s| match s {
                Surface::Part { mesh, .. } => mesh as usize,
                Surface::Cube { .. } | Surface::Mirror => unreachable!(),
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
    fn a_pane_askew_beside_the_eye_does_not_surround_it() {
        let from = Viewer {
            eye: Vec3::ZERO,
            flat: None,
        };
        let far = |at: Vec3| {
            let turn = Mat4::from_rotation_y(std::f32::consts::FRAC_PI_4);
            let half = Vec3::new(0.85, 1.0, 0.01);
            distance(from, &(Mat4::from_translation(at) * turn), (-half, half))
        };
        let (near, behind) = (far(Vec3::new(-0.25, 0.0, -0.25)), far(Vec3::Z * -0.9));
        assert!(near < behind, "{near} {behind}");
    }

    #[test]
    fn an_orthographic_camera_sorts_by_depth_wherever_it_is_panned_to() {
        let far = |x: f32, z: f32| {
            let from = Viewer {
                eye: Vec3::X * x,
                flat: Some(-Vec3::Z),
            };
            let (model, bounds) = pane(z);
            distance(from, &model, bounds)
        };
        for x in [0.0, 30.0] {
            assert!((far(x, -5.0) - 5.0).abs() < 1e-5);
        }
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
