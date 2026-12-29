//! Rays against triangles, through a tree of boxes. Both sides of a triangle are hit.
use anyhow::{ensure, Context, Result};
use glam::{DVec3, Vec3};

const LEAF_SIZE: usize = 4;
const BIN_COUNT: usize = 12;
const SAH_DEPTH_LIMIT: usize = 24;
// Beyond the SAH limit, halving a u32-sized input takes at most 32 more levels.
const STACK_SIZE: usize = SAH_DEPTH_LIMIT + u32::BITS as usize + 1;

/// The point `a * (1 - u - v) + b * u + c * v` of a triangle, `t` directions from the origin.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Hit {
    pub triangle: u32,
    pub t: f32,
    pub u: f32,
    pub v: f32,
    /// The ray comes from behind: the corners go round clockwise as it sees them.
    pub back: bool,
}

pub struct Bvh {
    triangles: Vec<[Vec3; 3]>,
    order: Vec<u32>,
    nodes: Vec<Node>,
}

#[derive(Clone, Copy)]
struct Bounds {
    min: Vec3,
    max: Vec3,
}

impl Bounds {
    const EMPTY: Self = Self {
        min: Vec3::splat(f32::INFINITY),
        max: Vec3::splat(f32::NEG_INFINITY),
    };

    fn include(&mut self, other: Self) {
        self.min = self.min.min(other.min);
        self.max = self.max.max(other.max);
    }

    fn half_area(self) -> f64 {
        let size = self.max.as_dvec3() - self.min.as_dvec3();
        size.x * size.y + size.x * size.z + size.y * size.z
    }
}

struct Primitive {
    triangle: u32,
    bounds: Bounds,
    centroid: DVec3,
}

struct Node {
    bounds: Bounds,
    kind: NodeKind,
}

#[derive(Clone, Copy)]
enum NodeKind {
    Leaf { start: usize, end: usize },
    Branch { left: usize, right: usize },
}

#[derive(Clone, Copy)]
struct Bin {
    bounds: Bounds,
    count: usize,
}

impl Bin {
    const EMPTY: Self = Self {
        bounds: Bounds::EMPTY,
        count: 0,
    };

    fn include(&mut self, other: Self) {
        self.bounds.include(other.bounds);
        self.count += other.count;
    }
}

#[derive(Clone, Copy)]
struct BinAxis {
    axis: usize,
    min: f64,
    scale: f64,
}

impl BinAxis {
    fn index(self, primitive: &Primitive) -> usize {
        (((primitive.centroid[self.axis] - self.min) * self.scale) as usize).min(BIN_COUNT - 1)
    }
}

impl Bvh {
    pub fn new(triangles: &[[Vec3; 3]]) -> Result<Self> {
        u32::try_from(triangles.len()).context("too many triangles for BVH")?;
        let mut primitives = Vec::new();
        for (index, &[a, b, c]) in triangles.iter().enumerate() {
            ensure!(
                a.is_finite() && b.is_finite() && c.is_finite(),
                "triangle {index} has a non-finite coordinate"
            );
            let (ad, bd, cd) = (a.as_dvec3(), b.as_dvec3(), c.as_dvec3());
            if (bd - ad).cross(cd - ad) == DVec3::ZERO {
                continue;
            }
            primitives.push(Primitive {
                triangle: index as u32,
                bounds: Bounds {
                    min: a.min(b).min(c),
                    max: a.max(b).max(c),
                },
                centroid: (ad + bd + cd) / 3.0,
            });
        }

        let mut nodes = Vec::new();
        if !primitives.is_empty() {
            build(&mut primitives, &mut nodes, 0, 0);
        }
        let order = primitives
            .iter()
            .map(|primitive| primitive.triangle)
            .collect();
        Ok(Self {
            triangles: triangles.to_vec(),
            order,
            nodes,
        })
    }

    /// The nearest hit with `min < t < max` that `accept` allows, of equally near ones that of the
    /// lowest triangle.
    pub fn closest(
        &self,
        origin: Vec3,
        direction: Vec3,
        min: f32,
        max: f32,
        accept: impl Fn(&Hit) -> bool,
    ) -> Option<Hit> {
        let ray = Ray::new(origin, direction, min, max)?;
        self.trace(&ray, accept, false)
    }

    /// Whether there is a hit that [`Self::closest`] could give.
    pub fn any(
        &self,
        origin: Vec3,
        direction: Vec3,
        min: f32,
        max: f32,
        accept: impl Fn(&Hit) -> bool,
    ) -> bool {
        Ray::new(origin, direction, min, max)
            .is_some_and(|ray| self.trace(&ray, accept, true).is_some())
    }

    fn trace(&self, ray: &Ray, accept: impl Fn(&Hit) -> bool, first: bool) -> Option<Hit> {
        let mut limit = f64::from(ray.max);
        let root = ray.enter(self.nodes.first()?.bounds, limit)?;
        let mut stack = [(0, 0.0); STACK_SIZE];
        stack[0] = (0, root);
        let mut pending = 1;
        let mut best: Option<Hit> = None;

        while pending != 0 {
            pending -= 1;
            let (index, entry) = stack[pending];
            if entry > limit {
                continue;
            }
            match self.nodes[index].kind {
                NodeKind::Leaf { start, end } => {
                    for &triangle in &self.order[start..end] {
                        let Some(hit) = ray.intersect(triangle, self.triangles[triangle as usize])
                        else {
                            continue;
                        };
                        if best.is_none_or(|old| {
                            hit.t < old.t || (hit.t == old.t && hit.triangle < old.triangle)
                        }) && accept(&hit)
                        {
                            if first {
                                return Some(hit);
                            }
                            best = Some(hit);
                            // Keep hits that round to the same distance in contention.
                            limit = f64::from(hit.t.next_up().min(ray.max));
                        }
                    }
                }
                NodeKind::Branch { left, right } => {
                    let left_entry = ray.enter(self.nodes[left].bounds, limit);
                    let right_entry = ray.enter(self.nodes[right].bounds, limit);
                    match (left_entry, right_entry) {
                        (Some(a), Some(b)) => {
                            let (near, far) = if a <= b {
                                ((left, a), (right, b))
                            } else {
                                ((right, b), (left, a))
                            };
                            stack[pending] = far;
                            stack[pending + 1] = near;
                            pending += 2;
                        }
                        (Some(entry), None) => {
                            stack[pending] = (left, entry);
                            pending += 1;
                        }
                        (None, Some(entry)) => {
                            stack[pending] = (right, entry);
                            pending += 1;
                        }
                        (None, None) => {}
                    }
                }
            }
        }
        best
    }
}

fn build(primitives: &mut [Primitive], nodes: &mut Vec<Node>, start: usize, depth: usize) -> usize {
    let mut bounds = Bounds::EMPTY;
    let mut min = DVec3::splat(f64::INFINITY);
    let mut max = DVec3::splat(f64::NEG_INFINITY);
    for primitive in primitives.iter() {
        bounds.include(primitive.bounds);
        min = min.min(primitive.centroid);
        max = max.max(primitive.centroid);
    }
    let index = nodes.len();
    nodes.push(Node {
        bounds,
        kind: NodeKind::Leaf {
            start,
            end: start + primitives.len(),
        },
    });
    if primitives.len() <= LEAF_SIZE {
        return index;
    }

    let mut middle = primitives.len() / 2;
    let split = if depth < SAH_DEPTH_LIMIT {
        choose_split(primitives, min, max)
    } else {
        None
    };
    if let Some((axis, cut)) = split {
        middle = 0;
        for i in 0..primitives.len() {
            if axis.index(&primitives[i]) <= cut {
                primitives.swap(middle, i);
                middle += 1;
            }
        }
    }
    let (left, right) = primitives.split_at_mut(middle);
    let left = build(left, nodes, start, depth + 1);
    let right = build(right, nodes, start + middle, depth + 1);
    nodes[index].kind = NodeKind::Branch { left, right };
    index
}

fn choose_split(primitives: &[Primitive], min: DVec3, max: DVec3) -> Option<(BinAxis, usize)> {
    let mut best_cost = f64::INFINITY;
    let mut best = None;
    for axis in 0..3 {
        let extent = max[axis] - min[axis];
        if extent == 0.0 {
            continue;
        }
        let axis = BinAxis {
            axis,
            min: min[axis],
            scale: BIN_COUNT as f64 / extent,
        };
        let mut bins = [Bin::EMPTY; BIN_COUNT];
        for primitive in primitives {
            let bin = &mut bins[axis.index(primitive)];
            bin.bounds.include(primitive.bounds);
            bin.count += 1;
        }

        let mut suffix = [Bin::EMPTY; BIN_COUNT];
        let mut cumulative = Bin::EMPTY;
        for (i, &bin) in bins.iter().enumerate().rev() {
            cumulative.include(bin);
            suffix[i] = cumulative;
        }
        let mut left = Bin::EMPTY;
        for (i, (&bin, right)) in bins.iter().zip(suffix.into_iter().skip(1)).enumerate() {
            left.include(bin);
            if left.count == 0 || right.count == 0 {
                continue;
            }
            let cost = left.bounds.half_area() * left.count as f64
                + right.bounds.half_area() * right.count as f64;
            if cost < best_cost {
                best_cost = cost;
                best = Some((axis, i));
            }
        }
    }
    best
}

struct Ray {
    origin: DVec3,
    direction: DVec3,
    min: f32,
    max: f32,
    axes: [usize; 3],
    inverse_z: f64,
}

impl Ray {
    fn new(origin: Vec3, direction: Vec3, min: f32, max: f32) -> Option<Self> {
        if !origin.is_finite()
            || !direction.is_finite()
            || direction == Vec3::ZERO
            || min.partial_cmp(&max) != Some(std::cmp::Ordering::Less)
        {
            return None;
        }
        let direction = direction.as_dvec3();
        let absolute = direction.abs();
        let z = if absolute.x >= absolute.y && absolute.x >= absolute.z {
            0
        } else if absolute.y >= absolute.z {
            1
        } else {
            2
        };
        let (mut x, mut y) = ((z + 1) % 3, (z + 2) % 3);
        if direction[z] < 0.0 {
            std::mem::swap(&mut x, &mut y);
        }
        Some(Self {
            origin: origin.as_dvec3(),
            direction,
            min,
            max,
            axes: [x, y, z],
            inverse_z: direction[z].recip(),
        })
    }

    fn enter(&self, bounds: Bounds, limit: f64) -> Option<f64> {
        let mut near = f64::from(self.min);
        let mut far = limit;
        for axis in 0..3 {
            let direction = self.direction[axis];
            let origin = self.origin[axis];
            let lower = f64::from(bounds.min[axis]);
            let upper = f64::from(bounds.max[axis]);
            if direction == 0.0 {
                if origin < lower || origin > upper {
                    return None;
                }
                continue;
            }
            let a = (lower - origin) / direction;
            let b = (upper - origin) / direction;
            let entry = a.min(b);
            let exit = a.max(b);
            // Round the slabs outwards to keep grazing hits in the traversal.
            near = near.max(entry - entry.abs() * (4.0 * f64::EPSILON));
            far = far.min(exit + exit.abs() * (4.0 * f64::EPSILON));
            if near > far {
                return None;
            }
        }
        Some(near)
    }

    fn intersect(&self, triangle: u32, vertices: [Vec3; 3]) -> Option<Hit> {
        let [x, y, z] = self.axes;
        let (dx, dy, dz) = (self.direction[x], self.direction[y], self.direction[z]);
        let [a, b, c] = vertices.map(|vertex| {
            let p = vertex.as_dvec3() - self.origin;
            // Project without dividing the shear coefficients.
            DVec3::new(
                dz * p[x] - dx * p[z],
                dz * p[y] - dy * p[z],
                self.inverse_z * p[z],
            )
        });
        // Each shared edge uses the same two products in opposite order.
        let a_weight = b.x * c.y - b.y * c.x;
        let b_weight = c.x * a.y - c.y * a.x;
        let c_weight = a.x * b.y - a.y * b.x;
        if a_weight.min(b_weight).min(c_weight) < 0.0 && a_weight.max(b_weight).max(c_weight) > 0.0
        {
            return None;
        }
        let total = a_weight + b_weight + c_weight;
        if total == 0.0 {
            return None;
        }
        let t = ((a_weight * a.z + b_weight * b.z + c_weight * c.z) / total) as f32;
        if !t.is_finite() || t <= self.min || t >= self.max {
            return None;
        }
        Some(Hit {
            triangle,
            t,
            u: (b_weight / total) as f32,
            v: (c_weight / total) as f32,
            back: total > 0.0,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    const TRIANGLE: [Vec3; 3] = [Vec3::ZERO, Vec3::X, Vec3::Y];

    struct Lcg(u32);

    impl Lcg {
        fn scalar(&mut self) -> f32 {
            self.0 = self.0.wrapping_mul(1664525).wrapping_add(1013904223);
            (self.0 >> 8) as f32 / 16_777_216.0
        }

        fn vector(&mut self) -> Vec3 {
            Vec3::new(self.scalar(), self.scalar(), self.scalar()) * 2.0 - Vec3::ONE
        }
    }

    fn brute_force(
        triangles: &[[Vec3; 3]],
        origin: Vec3,
        direction: Vec3,
        min: f32,
        max: f32,
    ) -> Option<Hit> {
        let origin = origin.as_dvec3();
        let direction = direction.as_dvec3();
        triangles
            .iter()
            .enumerate()
            .filter_map(|(triangle, vertices)| {
                let [a, b, c] = vertices.map(|point| point.as_dvec3());
                let ab = b - a;
                let ac = c - a;
                let p = direction.cross(ac);
                let det = ab.dot(p);
                if det == 0.0 {
                    return None;
                }
                let from_a = origin - a;
                let u = from_a.dot(p) / det;
                let q = from_a.cross(ab);
                let v = direction.dot(q) / det;
                let t = (ac.dot(q) / det) as f32;
                ((0.0..=1.0).contains(&u) && v >= 0.0 && u + v <= 1.0 && t > min && t < max)
                    .then_some(Hit {
                        triangle: triangle as u32,
                        t,
                        u: u as f32,
                        v: v as f32,
                        back: det < 0.0,
                    })
            })
            .min_by(|a, b| {
                a.t.total_cmp(&b.t)
                    .then_with(|| a.triangle.cmp(&b.triangle))
            })
    }

    #[test]
    fn binned_tree_matches_independent_intersections() {
        let mut rng = Lcg(87);
        let triangles: Vec<_> = (0..2500)
            .map(|_| {
                let center = rng.vector() * 10.0;
                std::array::from_fn(|_| center + rng.vector())
            })
            .collect();
        let bvh = Bvh::new(&triangles).unwrap();
        let mut hits = 0;
        let mut misses = 0;
        for i in 0..160 {
            let direction = rng.vector() * 2.0;
            let origin = if i % 2 == 0 {
                let [a, b, c] = triangles[i * 13];
                (a + b + c) / 3.0 - direction
            } else {
                rng.vector() * 16.0
            };
            let expected = brute_force(&triangles, origin, direction, 0.01, 7.0);
            let actual = bvh.closest(origin, direction, 0.01, 7.0, |_| true);
            assert_eq!(
                bvh.any(origin, direction, 0.01, 7.0, |_| true),
                expected.is_some()
            );
            match (expected, actual) {
                (Some(expected), Some(actual)) => {
                    hits += 1;
                    assert_eq!(actual.triangle, expected.triangle);
                    assert_eq!(actual.back, expected.back);
                    assert!((actual.t - expected.t).abs() < 1.0e-5);
                    assert!((actual.u - expected.u).abs() < 1.0e-5);
                    assert!((actual.v - expected.v).abs() < 1.0e-5);
                }
                (None, None) => misses += 1,
                _ => panic!("expected {expected:?}, got {actual:?}"),
            }
        }
        assert!(hits >= 80 && misses > 0);
    }

    #[test]
    fn axis_aligned_slabs_and_open_segment() {
        let bvh = Bvh::new(&[TRIANGLE]).unwrap();
        let origin = Vec3::new(0.0, 0.5, 2.0);
        let direction = -2.0 * Vec3::Z;
        let hit = bvh.closest(origin, direction, 0.0, 2.0, |_| true).unwrap();
        assert_eq!(
            hit,
            Hit {
                triangle: 0,
                t: 1.0,
                u: 0.0,
                v: 0.5,
                back: false
            }
        );
        assert!(!bvh.any(origin, direction, 1.0, 2.0, |_| true));
        assert!(!bvh.any(origin, direction, 0.0, 1.0, |_| true));
        assert!(!bvh.any(origin - Vec3::X, direction, 0.0, 2.0, |_| true));
        assert!(!bvh.any(Vec3::ZERO, Vec3::X, -1.0, 2.0, |_| true));
        let back = bvh
            .closest(
                Vec3::new(0.0, 0.5, -2.0),
                -direction,
                f32::NEG_INFINITY,
                f32::INFINITY,
                |_| true,
            )
            .unwrap();
        assert_eq!(back, Hit { back: true, ..hit });
    }

    #[test]
    fn shared_grid_edges_and_vertices_are_watertight() {
        let mut triangles = Vec::new();
        for y in 0..6 {
            for x in 0..6 {
                let a = Vec3::new(x as f32, y as f32, 0.0);
                let b = a + Vec3::X;
                let c = a + Vec3::X + Vec3::Y;
                let d = a + Vec3::Y;
                triangles.extend([[a, b, c], [a, c, d]]);
            }
        }
        let bvh = Bvh::new(&triangles).unwrap();
        for y in 0..=12 {
            for x in 0..=12 {
                let point = Vec3::new(x as f32 * 0.5, y as f32 * 0.5, 0.0);
                for direction in [
                    -Vec3::Z,
                    Vec3::new(0.375, -0.125, 2.0),
                    Vec3::new(1.0, 1.0, 49.0),
                ] {
                    let hit = bvh
                        .closest(point - direction, direction, 0.0, 2.0, |_| true)
                        .unwrap();
                    assert_eq!(hit.t, 1.0);
                    let [a, b, c] = triangles[hit.triangle as usize];
                    let actual = a * (1.0 - hit.u - hit.v) + b * hit.u + c * hit.v;
                    assert!((actual - point).length() < 1.0e-6);
                }
            }
        }
    }

    #[test]
    fn equal_distances_in_different_leaves_use_original_order() {
        let left = [
            Vec3::ZERO,
            Vec3::new(-1.0, 1.0, 1.0),
            Vec3::new(-1.0, -1.0, 0.0),
        ];
        let right = [
            Vec3::ZERO,
            Vec3::new(1.0, -1.0, 0.0),
            Vec3::new(1.0, 1.0, 0.0),
        ];
        let bvh = Bvh::new(&[right, left, left, left, left, right, right, right]).unwrap();
        let first = Cell::new(u32::MAX);
        let hit = bvh
            .closest(2.0 * Vec3::Z, -Vec3::Z, 0.0, 3.0, |hit| {
                if first.get() == u32::MAX {
                    first.set(hit.triangle);
                }
                true
            })
            .unwrap();
        assert_eq!(first.get(), 1);
        assert_eq!((hit.triangle, hit.t), (0, 2.0));
    }

    #[test]
    fn coincident_centroids_and_acceptance() {
        let triangles = vec![TRIANGLE; 100_000];
        let bvh = Bvh::new(&triangles).unwrap();
        let origin = Vec3::new(0.25, 0.25, 2.0);
        let direction = -Vec3::Z;
        assert!(bvh.nodes.iter().all(|node| match node.kind {
            NodeKind::Leaf { start, end } => end - start <= LEAF_SIZE,
            NodeKind::Branch { .. } => true,
        }));
        assert_eq!(
            bvh.closest(origin, direction, 0.0, 3.0, |_| true)
                .unwrap()
                .triangle,
            0
        );
        let calls = Cell::new(0);
        assert!(bvh.any(origin, direction, 0.0, 3.0, |_| {
            calls.set(calls.get() + 1);
            true
        }));
        assert_eq!(calls.get(), 1);

        let lower = TRIANGLE.map(|p| p - Vec3::Z);
        let bvh = Bvh::new(&[lower, TRIANGLE, lower]).unwrap();
        assert_eq!(
            bvh.closest(origin, direction, 0.0, 4.0, |_| true)
                .unwrap()
                .triangle,
            1
        );
        let accepted = bvh
            .closest(origin, direction, 0.0, 4.0, |hit| hit.t > 2.0)
            .unwrap();
        assert_eq!((accepted.triangle, accepted.t), (0, 3.0));
        assert!(!bvh.any(origin, direction, 0.0, 4.0, |_| false));
    }

    #[test]
    fn empty_degenerate_and_invalid_inputs() {
        let degenerate = [Vec3::ZERO, Vec3::X, 2.0 * Vec3::X];
        let origin = Vec3::Z;
        let direction = -Vec3::Z;
        for triangles in [&[][..], &[degenerate][..]] {
            let bvh = Bvh::new(triangles).unwrap();
            assert_eq!(bvh.closest(origin, direction, 0.0, 2.0, |_| true), None);
            assert!(!bvh.any(origin, direction, 0.0, 2.0, |_| true));
        }
        let bvh = Bvh::new(&[degenerate, TRIANGLE]).unwrap();
        assert_eq!(
            bvh.closest(origin, direction, 0.0, 2.0, |_| true)
                .unwrap()
                .triangle,
            1
        );
        assert!(!bvh.any(origin, Vec3::ZERO, 0.0, 2.0, |_| true));
        assert!(!bvh.any(origin, direction, f32::NAN, 2.0, |_| true));
        let error = Bvh::new(&[TRIANGLE, [Vec3::splat(f32::INFINITY); 3]])
            .err()
            .unwrap();
        assert!(error.to_string().contains("triangle 1"));
    }
}
