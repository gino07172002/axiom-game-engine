//! Segment casts against static blocker shapes (oriented boxes, capsules, triangles), shared by the
//! follow camera and anything else that needs "how far can I go along this line".
//!
//! A sphere cast of radius `r` is a segment cast against each shape inflated by `r` (the
//! Minkowski sum). For capsules (radius + r) and triangles that is exact. For boxes the inflation keeps
//! sharp edges and corners instead of rounding them, so near an edge the cast stops up to
//! `r * (sqrt(3) - 1)` early: conservative (never later than the true contact).
//!
//! Everything here is pure and allocation-free per query; [`BlockerGrid`] buckets shapes in
//! a uniform XZ grid built once so a cast tests only the shapes near the segment.
use glam::{Mat4, Vec3};

/// A static shape in world space.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Shape {
    /// Oriented box: center, unit axes and half extents along them.
    Box {
        center: Vec3,
        axes: [Vec3; 3],
        half: Vec3,
    },
    /// Segment `a`..`b` swept by a sphere of `radius`.
    Capsule { a: Vec3, b: Vec3, radius: f32 },
    /// A piece of a surface: it has two sides and nothing in it.
    Triangle { a: Vec3, b: Vec3, c: Vec3 },
}

/// Whether `p`, on the plane of the triangle with the normal `n` (any length), is on it.
fn on_triangle(p: Vec3, [a, b, c]: [Vec3; 3], n: Vec3) -> bool {
    // An edge belongs to both of its triangles: nothing slips through between them.
    let slack = -1e-6 * n.length_squared();
    [(a, b), (b, c), (c, a)]
        .iter()
        .all(|(a, b)| (*b - *a).cross(p - *a).dot(n) >= slack)
}

fn segment_distance_squared(p: Vec3, a: Vec3, b: Vec3) -> f32 {
    let ab = b - a;
    let t = ((p - a).dot(ab) / ab.length_squared().max(1e-20)).clamp(0.0, 1.0);
    p.distance_squared(a + ab * t)
}

/// Smallest root of `a t^2 + 2 b t + c = 0` that is >= 0 when the start is outside.
fn smaller_root(a: f32, b: f32, c: f32) -> Option<f32> {
    if a.abs() < 1e-12 {
        return None;
    }
    let h = b * b - a * c;
    if h < 0.0 {
        return None;
    }
    Some((-b - h.sqrt()) / a)
}

impl Shape {
    /// The unit cube (-0.5..0.5) placed by `m` (a mesh part's world matrix). Scale is part
    /// of the extents; shear (non-uniform scale under a rotated parent) is approximated by
    /// the matrix's column directions.
    pub fn unit_box(m: Mat4) -> Self {
        let columns = [
            m.x_axis.truncate(),
            m.y_axis.truncate(),
            m.z_axis.truncate(),
        ];
        let lengths = columns.map(Vec3::length);
        Self::Box {
            center: m.transform_point3(Vec3::ZERO),
            axes: [0, 1, 2].map(|i| columns[i].normalize_or(Vec3::AXES[i])),
            half: Vec3::new(lengths[0], lengths[1], lengths[2]) * 0.5,
        }
    }

    /// Axis-aligned box from world min / max corners.
    pub fn aligned(min: Vec3, max: Vec3) -> Self {
        Self::Box {
            center: (min + max) * 0.5,
            axes: Vec3::AXES,
            half: (max - min).abs() * 0.5,
        }
    }

    /// World-space bounds, grown by `inflate`.
    pub fn bounds(&self, inflate: f32) -> (Vec3, Vec3) {
        match *self {
            Self::Box { center, axes, half } => {
                let extent =
                    axes[0].abs() * half.x + axes[1].abs() * half.y + axes[2].abs() * half.z;
                let e = extent + Vec3::splat(inflate);
                (center - e, center + e)
            }
            Self::Capsule { a, b, radius } => {
                let r = Vec3::splat(radius + inflate);
                (a.min(b) - r, a.max(b) + r)
            }
            Self::Triangle { a, b, c } => {
                let r = Vec3::splat(inflate);
                (a.min(b).min(c) - r, a.max(b).max(c) + r)
            }
        }
    }

    /// True when `p` lies inside the shape grown by `inflate` (boundary included).
    pub fn contains(&self, p: Vec3, inflate: f32) -> bool {
        match *self {
            Self::Box { center, axes, half } => {
                let d = p - center;
                (0..3).all(|i| d.dot(axes[i]).abs() <= half[i] + inflate)
            }
            Self::Capsule { a, b, radius } => {
                let ab = b - a;
                let t = if ab.length_squared() > 0.0 {
                    ((p - a).dot(ab) / ab.length_squared()).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                p.distance_squared(a + ab * t) <= (radius + inflate) * (radius + inflate)
            }
            Self::Triangle { a, b, c } => {
                if inflate <= 0.0 {
                    return false;
                }
                let n = (b - a).cross(c - a);
                let off = (p - a).dot(n) / n.length();
                let edges = [(a, b), (b, c), (c, a)];
                off.abs() <= inflate
                    && (on_triangle(p, [a, b, c], n)
                        || (edges.iter())
                            .any(|(a, b)| segment_distance_squared(p, *a, *b) <= inflate * inflate))
            }
        }
    }

    /// Entry parameter of `origin + t * segment` (t >= 0) into the shape grown by `inflate`,
    /// for an origin outside it. `None` when the line misses or the shape is behind.
    fn enter(&self, origin: Vec3, segment: Vec3, inflate: f32) -> Option<f32> {
        match *self {
            Self::Box { center, axes, half } => {
                let o = origin - center;
                let (mut near, mut far) = (f32::NEG_INFINITY, f32::INFINITY);
                for i in 0..3 {
                    let (oi, di, h) = (o.dot(axes[i]), segment.dot(axes[i]), half[i] + inflate);
                    if di.abs() < 1e-12 {
                        if oi.abs() > h {
                            return None;
                        }
                        continue;
                    }
                    let (a, b) = ((-h - oi) / di, (h - oi) / di);
                    near = near.max(a.min(b));
                    far = far.min(a.max(b));
                    if near > far {
                        return None;
                    }
                }
                (far >= 0.0).then_some(near.max(0.0))
            }
            Self::Capsule { a, b, radius } => {
                let r = radius + inflate;
                let ab = b - a;
                let oa = origin - a;
                let (abab, abd, aboa) = (ab.dot(ab), ab.dot(segment), ab.dot(oa));
                let (dd, doa, oaoa) = (segment.dot(segment), segment.dot(oa), oa.dot(oa));
                let mut best: Option<f32> = None;
                let mut keep = |t: Option<f32>| {
                    if let Some(t) = t.filter(|t| *t >= 0.0) {
                        best = Some(best.map_or(t, |b: f32| b.min(t)));
                    }
                };
                // Cylinder body (only where the hit projects between the end points).
                let body = smaller_root(
                    abab * dd - abd * abd,
                    abab * doa - aboa * abd,
                    abab * oaoa - aboa * aboa - r * r * abab,
                );
                keep(body.filter(|t| {
                    let y = aboa + t * abd;
                    y >= 0.0 && y <= abab
                }));
                // End spheres.
                for c in [a, b] {
                    let oc = origin - c;
                    keep(smaller_root(dd, segment.dot(oc), oc.dot(oc) - r * r));
                }
                best
            }
            Self::Triangle { a, b, c } => {
                let n = (b - a).cross(c - a).normalize();
                let (off, along) = ((origin - a).dot(n), segment.dot(n));
                let side = off.signum();
                // The plane pushed out toward the origin, then the rounded edges.
                let t = (side * inflate - off) / along;
                if along * side < 0.0 && t >= 0.0 {
                    let p = origin + segment * t;
                    if on_triangle(p, [a, b, c], n * (b - a).cross(c - a).length()) {
                        return Some(t);
                    }
                }
                if inflate <= 0.0 {
                    return None;
                }
                let edges =
                    [(a, b), (b, c), (c, a)].map(|(a, b)| Self::Capsule { a, b, radius: 0.0 });
                let met = edges
                    .iter()
                    .filter_map(|e| e.enter(origin, segment, inflate));
                met.min_by(f32::total_cmp)
            }
        }
    }

    /// The direction out of the shape at a point on its surface.
    pub fn normal_at(&self, p: Vec3) -> Vec3 {
        match *self {
            Self::Box { center, axes, half } => {
                let d = p - center;
                let out = |i: usize| d.dot(axes[i]).abs() - half[i];
                let i = (1..3).fold(0, |a, b| if out(b) > out(a) { b } else { a });
                axes[i] * d.dot(axes[i]).signum()
            }
            Self::Capsule { a, b, .. } => {
                let ab = b - a;
                let t = ((p - a).dot(ab) / ab.length_squared().max(1e-12)).clamp(0.0, 1.0);
                (p - a - ab * t).normalize_or(Vec3::Y)
            }
            Self::Triangle { a, b, c } => {
                let n = (b - a).cross(c - a).normalize_or(Vec3::Y);
                n * (p - a).dot(n).signum()
            }
        }
    }

    /// Where a sphere of radius `inflate` moving from `origin` along `segment` first touches
    /// this shape, as a fraction of the segment in 0..=1.
    ///
    /// An origin already inside the grown shape but outside the shape itself (standing
    /// closer than `inflate` to it) stops where the bare segment enters the shape, so moving
    /// away from a nearby wall is free. An origin inside the shape itself is never blocked
    /// by it (nothing sensible to stop at).
    pub fn cast(&self, origin: Vec3, segment: Vec3, inflate: f32) -> Option<f32> {
        let t = if self.contains(origin, inflate) {
            if self.contains(origin, 0.0) {
                return None;
            }
            self.enter(origin, segment, 0.0)?
        } else {
            self.enter(origin, segment, inflate)?
        };
        (t <= 1.0).then_some(t)
    }
}

/// Shapes whose XZ bounds span more cells than this are tested by every cast instead of
/// being copied into each cell (a large floor or boundary wall).
const BIG_SPAN_CELLS: i64 = 64;
/// Cell edge in meters. Cells are hashed into buckets, so the cell size does not depend on
/// how far apart the shapes are (a far-away shape cannot coarsen a dense area).
const CELL: f32 = 4.0;
/// A cast whose bounds cover more cells than this tests every shape instead (still within
/// its budget).
const MAX_QUERY_CELLS: i64 = 4096;

/// Static shapes bucketed by their XZ bounds in hashed 4 m cells (built once, read-only).
#[derive(Clone, Debug, Default)]
pub struct BlockerGrid {
    shapes: Vec<Shape>,
    /// Caller data per shape (for example the owning entity slot).
    owners: Vec<u32>,
    /// Bucket b holds `items[starts[b]..starts[b + 1]]` (power-of-two bucket count).
    starts: Vec<u32>,
    items: Vec<u32>,
    big: Vec<u32>,
    /// The largest inflation the bucketing accounts for.
    max_inflate: f32,
}

/// Per-caller scratch that keeps one shape from being tested twice in one cast.
#[derive(Clone, Debug, Default)]
pub struct CastScratch {
    marks: Vec<u32>,
    query: u32,
}

impl CastScratch {
    /// Starts a query over `shapes` shapes; returns the mark of those it has seen.
    fn begin(&mut self, shapes: usize) -> u32 {
        if self.marks.len() != shapes {
            self.marks = vec![0; shapes];
            self.query = 0;
        }
        self.query = self.query.wrapping_add(1);
        if self.query == 0 {
            self.marks.fill(0);
            self.query = 1;
        }
        self.query
    }
}

/// Result of [`BlockerGrid::cast`].
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Cast {
    /// Nearest hit: segment fraction and the shape index.
    pub hit: Option<(f32, usize)>,
    /// Shapes tested (after the skip filter).
    pub tests: usize,
    /// More than the budget of shapes was near the segment; `hit` covers only those tested.
    pub over_budget: bool,
}

/// Cell coordinate of a world X or Z (clamped far beyond any authored position).
fn cell(v: f32) -> i64 {
    (v / CELL).floor().clamp(-1.0e9, 1.0e9) as i64
}

impl BlockerGrid {
    /// Buckets `shapes` (with one caller value each) for casts of inflation up to
    /// `max_inflate`.
    pub fn new(shapes: Vec<(Shape, u32)>, max_inflate: f32) -> Self {
        let mut grid = Self {
            max_inflate,
            ..Self::default()
        };
        let mut ranges = Vec::with_capacity(shapes.len());
        let mut inserts = 0usize;
        for (i, (shape, _)) in shapes.iter().enumerate() {
            let (a, b) = shape.bounds(max_inflate);
            let (x0, z0, x1, z1) = (cell(a.x), cell(a.z), cell(b.x), cell(b.z));
            if (x1 - x0 + 1).saturating_mul(z1 - z0 + 1) > BIG_SPAN_CELLS {
                grid.big.push(i as u32);
                ranges.push(None);
            } else {
                inserts += ((x1 - x0 + 1) * (z1 - z0 + 1)) as usize;
                ranges.push(Some((x0, z0, x1, z1)));
            }
        }
        (grid.shapes, grid.owners) = shapes.into_iter().unzip();
        let buckets = (inserts * 2).max(16).next_power_of_two();
        let mut counts = vec![0u32; buckets + 1];
        let cells = |r: &(i64, i64, i64, i64)| {
            let &(x0, z0, x1, z1) = r;
            (z0..=z1).flat_map(move |z| (x0..=x1).map(move |x| (x, z)))
        };
        for range in ranges.iter().flatten() {
            for (x, z) in cells(range) {
                counts[Self::bucket(x, z, buckets) + 1] += 1;
            }
        }
        for b in 0..buckets {
            counts[b + 1] += counts[b];
        }
        grid.items = vec![0; counts[buckets] as usize];
        let mut fill = counts.clone();
        for (i, range) in ranges.iter().enumerate() {
            for (x, z) in range.iter().flat_map(cells) {
                let b = Self::bucket(x, z, buckets);
                grid.items[fill[b] as usize] = i as u32;
                fill[b] += 1;
            }
        }
        grid.starts = counts;
        grid
    }

    fn bucket(x: i64, z: i64, buckets: usize) -> usize {
        let h = (x as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15)
            ^ (z as u64).wrapping_mul(0xC2B2_AE3D_27D4_EB4F);
        ((h ^ (h >> 29)) as usize) & (buckets - 1)
    }

    pub fn len(&self) -> usize {
        self.shapes.len()
    }
    pub fn is_empty(&self) -> bool {
        self.shapes.is_empty()
    }
    pub fn shape(&self, i: usize) -> &Shape {
        &self.shapes[i]
    }
    pub fn owner(&self, i: usize) -> u32 {
        self.owners[i]
    }
    /// (buckets, shapes tested by every cast, cell size in meters).
    pub fn layout(&self) -> (usize, usize, f32) {
        (self.starts.len().saturating_sub(1), self.big.len(), CELL)
    }

    /// Calls `visit` once for every shape whose bounds may touch the box `lo`..`hi`. Does not
    /// allocate once `scratch` has grown to the shape count.
    pub fn near(
        &self,
        lo: Vec3,
        hi: Vec3,
        scratch: &mut CastScratch,
        mut visit: impl FnMut(usize),
    ) {
        if self.shapes.is_empty() {
            return;
        }
        let query = scratch.begin(self.shapes.len());
        let mut test = |i: usize| {
            if std::mem::replace(&mut scratch.marks[i], query) == query {
                return;
            }
            let (a, b) = self.shapes[i].bounds(0.0);
            if a.cmple(hi).all() && b.cmpge(lo).all() {
                visit(i);
            }
        };
        self.big.iter().for_each(|&i| test(i as usize));
        let (x0, z0, x1, z1) = (cell(lo.x), cell(lo.z), cell(hi.x), cell(hi.z));
        if (x1 - x0 + 1).saturating_mul(z1 - z0 + 1) > MAX_QUERY_CELLS {
            (0..self.shapes.len()).for_each(test);
            return;
        }
        let buckets = self.starts.len() - 1;
        for (x, z) in (z0..=z1).flat_map(|z| (x0..=x1).map(move |x| (x, z))) {
            let b = Self::bucket(x, z, buckets);
            let items = &self.items[self.starts[b] as usize..self.starts[b + 1] as usize];
            items.iter().for_each(|&i| test(i as usize));
        }
    }

    /// Nearest shape a sphere of radius `inflate` (at most the grid's `max_inflate`) touches
    /// moving from `origin` along `segment`, testing at most `budget` shapes. `skip(owner)`
    /// excludes shapes by their caller value. Does not allocate once `scratch` has grown to
    /// the shape count.
    pub fn cast(
        &self,
        origin: Vec3,
        segment: Vec3,
        inflate: f32,
        budget: usize,
        scratch: &mut CastScratch,
        skip: impl Fn(u32) -> bool,
    ) -> Cast {
        let mut out = Cast::default();
        if self.shapes.is_empty() {
            return out;
        }
        debug_assert!(inflate <= self.max_inflate + 1e-6);
        let query = scratch.begin(self.shapes.len());
        let mut test = |i: usize, out: &mut Cast| -> bool {
            if scratch.marks[i] == query {
                return true;
            }
            scratch.marks[i] = query;
            if skip(self.owners[i]) {
                return true;
            }
            if out.tests == budget {
                out.over_budget = true;
                return false;
            }
            out.tests += 1;
            if let Some(t) = self.shapes[i].cast(origin, segment, inflate) {
                if out.hit.is_none_or(|(best, _)| t < best) {
                    out.hit = Some((t, i));
                }
            }
            true
        };
        for &i in &self.big {
            if !test(i as usize, &mut out) {
                return out;
            }
        }
        let end = origin + segment;
        let (lo, hi) = (origin.min(end), origin.max(end));
        let r = self.max_inflate;
        let (x0, z0, x1, z1) = (
            cell(lo.x - r),
            cell(lo.z - r),
            cell(hi.x + r),
            cell(hi.z + r),
        );
        if (x1 - x0 + 1).saturating_mul(z1 - z0 + 1) > MAX_QUERY_CELLS {
            for i in 0..self.shapes.len() {
                if !test(i, &mut out) {
                    return out;
                }
            }
            return out;
        }
        let buckets = self.starts.len() - 1;
        for z in z0..=z1 {
            for x in x0..=x1 {
                let b = Self::bucket(x, z, buckets);
                for k in self.starts[b]..self.starts[b + 1] {
                    if !test(self.items[k as usize] as usize, &mut out) {
                        return out;
                    }
                }
            }
        }
        out
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use glam::Quat;

    #[test]
    fn what_is_near_is_found_once_and_nothing_else() {
        let slab = |x: f32, half: f32| {
            let half = Vec3::new(half, 1.0, half);
            Shape::aligned(Vec3::new(x, 0.0, 0.0) - half, Vec3::new(x, 0.0, 0.0) + half)
        };
        // A floor over many cells, one of several cells, one far off.
        let shapes = vec![
            (slab(0.0, 200.0), 7),
            (slab(5.0, 6.0), 8),
            (slab(90.0, 1.0), 9),
        ];
        let grid = BlockerGrid::new(shapes, 0.0);
        let mut scratch = CastScratch::default();
        for _ in 0..2 {
            let mut found = vec![];
            let (lo, hi) = (Vec3::new(-3.0, 0.5, -9.0), Vec3::new(9.0, 2.0, 9.0));
            grid.near(lo, hi, &mut scratch, |i| found.push(grid.owner(i)));
            assert_eq!(found, [7, 8]);
        }
        let mut above = 0;
        let (lo, hi) = (Vec3::new(0.0, 1.5, 0.0), Vec3::new(1.0, 2.0, 1.0));
        grid.near(lo, hi, &mut scratch, |_| above += 1);
        assert_eq!(above, 0);
    }

    #[test]
    fn the_normal_points_out_of_the_side_that_was_met() {
        let turned = Quat::from_rotation_z(0.5);
        let ramp = Shape::unit_box(Mat4::from_scale_rotation_translation(
            Vec3::new(40.0, 0.2, 2.0),
            turned,
            Vec3::ZERO,
        ));
        let from = Vec3::new(3.0, 30.0, 0.0);
        let t = ramp.cast(from, Vec3::NEG_Y * 60.0, 0.0).unwrap();
        let normal = ramp.normal_at(from + Vec3::NEG_Y * 60.0 * t);
        assert!(normal.distance(turned * Vec3::Y) < 1e-3, "{normal}");
        let ball = Shape::Capsule {
            a: Vec3::ZERO,
            b: Vec3::ZERO,
            radius: 2.0,
        };
        assert!(ball.normal_at(Vec3::X * 2.0).distance(Vec3::X) < 1e-6);
    }

    #[test]
    fn a_triangle_is_met_from_both_sides_and_at_its_rounded_edges() {
        let [a, b, c] = [Vec3::ZERO, Vec3::Z * 4.0, Vec3::X * 4.0];
        let t = Shape::Triangle { a, b, c };
        let far = |from: Vec3, way: Vec3, r: f32| Some(t.cast(from, way, r)? * way.length());
        let down = Vec3::NEG_Y * 10.0;
        for (side, r) in [(1.0, 0.0), (-1.0, 0.0), (1.0, 0.25), (-1.0, 0.25)] {
            let from = Vec3::new(1.0, 3.0 * side, 1.0);
            let d = far(from, down * side, r).unwrap();
            assert!(close(d, 3.0 - r), "{d}");
            assert_eq!(far(from, -down * side, r), None);
            assert!(
                t.normal_at(Vec3::new(1.0, 0.1 * side, 1.0))
                    .distance(Vec3::Y * side)
                    < 1e-6
            );
        }
        // Beside the edge x = 0: a ray misses, a ball of 0.5 m touches it 0.4 m above.
        let beside = Vec3::new(-0.3, 3.0, 1.0);
        assert_eq!(far(beside, down, 0.0), None);
        assert!(close(far(beside, down, 0.5).unwrap(), 2.6));
        assert_eq!(far(beside, down, 0.29), None);
        // Beyond the slanted edge, though within the bounds.
        assert_eq!(far(Vec3::new(3.0, 3.0, 3.0), down, 0.5), None);
        // In its plane: only a ball meets it.
        let flat = Vec3::new(-3.0, 0.0, 1.0);
        assert_eq!(far(flat, Vec3::X * 10.0, 0.0), None);
        assert!(close(far(flat, Vec3::X * 10.0, 0.5).unwrap(), 2.5));
        assert_eq!(far(Vec3::new(1.0, 3.0, 1.0), Vec3::NEG_Y * 2.0, 0.5), None);
        // Nothing is in it, but near it.
        let on = Vec3::new(1.0, 0.2, 1.0);
        assert!(!t.contains(on, 0.0) && !t.contains(on, 0.1) && t.contains(on, 0.3));
        let off = Vec3::new(-0.3, 0.3, 1.0);
        assert!(!t.contains(off, 0.4) && t.contains(off, 0.5));
        let (low, high) = t.bounds(0.5);
        assert_eq!(low, Vec3::splat(-0.5));
        assert_eq!(high, Vec3::new(4.5, 0.5, 4.5));
        // The edge between two of them is part of both.
        let other = Shape::Triangle {
            a: b,
            b: Vec3::new(4.0, 0.0, 4.0),
            c,
        };
        for i in 0..100 {
            let x = i as f32 * 0.04;
            let from = Vec3::new(x, 1.0, 4.0 - x);
            let met = |s: &Shape| s.cast(from, down, 0.0).is_some();
            assert!(met(&t) || met(&other), "{x}");
        }
    }

    fn close(a: f32, b: f32) -> bool {
        (a - b).abs() < 1e-4
    }

    #[test]
    fn box_casts_stop_at_the_inflated_face_and_ignore_misses() {
        let wall = Shape::aligned(Vec3::new(-2.0, 0.0, 4.0), Vec3::new(2.0, 3.0, 4.2));
        let origin = Vec3::new(0.0, 1.0, 0.0);
        // Straight +Z, 10 m: the face is at z=4, a 0.25 m sphere stops at z=3.75.
        let t = wall.cast(origin, Vec3::Z * 10.0, 0.25).unwrap();
        assert!(close(t * 10.0, 3.75), "{t}");
        assert!(close(
            wall.cast(origin, Vec3::Z * 10.0, 0.0).unwrap() * 10.0,
            4.0
        ));
        // Too short to reach, pointing away, passing beside, passing over.
        assert_eq!(wall.cast(origin, Vec3::Z * 3.0, 0.25), None);
        assert_eq!(wall.cast(origin, -Vec3::Z * 10.0, 0.25), None);
        assert_eq!(
            wall.cast(Vec3::new(3.0, 1.0, 0.0), Vec3::Z * 10.0, 0.25),
            None
        );
        assert_eq!(
            wall.cast(Vec3::new(0.0, 4.0, 0.0), Vec3::Z * 10.0, 0.25),
            None
        );
        // Rotated box (unit_box of a matrix): 45 deg about Y, 2 m wide.
        let m = Mat4::from_scale_rotation_translation(
            Vec3::splat(2.0),
            Quat::from_rotation_y(std::f32::consts::FRAC_PI_4),
            Vec3::new(0.0, 0.0, 5.0),
        );
        let rotated = Shape::unit_box(m);
        let t = rotated.cast(Vec3::ZERO, Vec3::Z * 10.0, 0.0).unwrap();
        // Corner at distance sqrt(2) from the center toward -Z.
        assert!(close(t * 10.0, 5.0 - 2.0_f32.sqrt()), "{t}");
    }

    #[test]
    fn origins_near_or_inside_a_shape_are_handled() {
        let wall = Shape::aligned(Vec3::new(-2.0, 0.0, 4.0), Vec3::new(2.0, 3.0, 4.2));
        // 0.1 m from the face with a 0.25 m sphere: moving away is free, moving in stops at
        // the bare face.
        let near = Vec3::new(0.0, 1.0, 3.9);
        assert_eq!(wall.cast(near, -Vec3::Z * 5.0, 0.25), None);
        let t = wall.cast(near, Vec3::Z * 5.0, 0.25).unwrap();
        assert!(close(t * 5.0, 0.1), "{t}");
        // Inside the wall itself: never blocked by it.
        assert_eq!(
            wall.cast(Vec3::new(0.0, 1.0, 4.1), Vec3::Z * 5.0, 0.25),
            None
        );
    }

    #[test]
    fn capsule_casts_hit_the_body_and_the_caps() {
        let pillar = Shape::Capsule {
            a: Vec3::new(0.0, 0.5, 5.0),
            b: Vec3::new(0.0, 2.5, 5.0),
            radius: 0.5,
        };
        // Body: radius 0.5 + 0.25.
        let t = pillar
            .cast(Vec3::new(0.0, 1.0, 0.0), Vec3::Z * 10.0, 0.25)
            .unwrap();
        assert!(close(t * 10.0, 4.25), "{t}");
        // Straight down onto the top cap: cap center y 2.5, radius 0.75 -> y 3.25.
        let t = pillar
            .cast(Vec3::new(0.0, 6.0, 5.0), -Vec3::Y * 10.0, 0.25)
            .unwrap();
        assert!(close(6.0 - t * 10.0, 3.25), "{t}");
        // Miss beside it.
        assert_eq!(
            pillar.cast(Vec3::new(1.0, 1.0, 0.0), Vec3::Z * 10.0, 0.25),
            None
        );
        assert!(pillar.contains(Vec3::new(0.0, 1.0, 4.6), 0.0));
        assert!(!pillar.contains(Vec3::new(0.0, 1.0, 4.6), -0.2));
    }

    #[test]
    fn the_grid_finds_the_nearest_shape_dedupes_and_respects_the_budget() {
        // A row of 1 m boxes along +X every 2 m, plus one huge floor (tested by every cast).
        let mut shapes: Vec<(Shape, u32)> = (0..64)
            .map(|i| {
                let x = i as f32 * 2.0;
                (
                    Shape::aligned(Vec3::new(x, 0.0, 9.5), Vec3::new(x + 1.0, 2.0, 10.5)),
                    i,
                )
            })
            .collect();
        shapes.push((
            Shape::aligned(
                Vec3::new(-1000.0, -1.0, -1000.0),
                Vec3::new(1000.0, 0.0, 1000.0),
            ),
            99,
        ));
        let grid = BlockerGrid::new(shapes, 0.5);
        assert_eq!(grid.layout().1, 1, "the floor is tested by every cast");
        let mut scratch = CastScratch::default();
        let cast = grid.cast(
            Vec3::new(10.5, 1.0, 0.0),
            Vec3::Z * 20.0,
            0.25,
            64,
            &mut scratch,
            |_| false,
        );
        let (t, i) = cast.hit.unwrap();
        assert_eq!(grid.owner(i), 5);
        assert!(close(t * 20.0, 9.25));
        assert!(
            cast.tests < 10,
            "only nearby shapes are tested: {}",
            cast.tests
        );
        // Skipping the owner lets the cast through.
        let cast = grid.cast(
            Vec3::new(10.5, 1.0, 0.0),
            Vec3::Z * 20.0,
            0.25,
            64,
            &mut scratch,
            |o| o == 5,
        );
        assert_eq!(cast.hit, None);
        // A budget of one test stops after the floor and says so.
        let cast = grid.cast(
            Vec3::new(10.5, 1.0, 0.0),
            Vec3::Z * 20.0,
            0.25,
            1,
            &mut scratch,
            |_| false,
        );
        assert!(cast.over_budget && cast.tests == 1);
        // A diagonal sweep across the row sees each box once (no double counting).
        let cast = grid.cast(
            Vec3::new(-2.0, 1.0, 10.0),
            Vec3::X * 140.0,
            0.25,
            1000,
            &mut scratch,
            |_| false,
        );
        assert_eq!(cast.tests, 65);
        assert_eq!(grid.owner(cast.hit.unwrap().1), 0);
        // A dense 1 m field plus one shape 5 km away: the far shape does not coarsen the
        // cells, so a short cast in the field tests only its neighbourhood.
        let mut field: Vec<(Shape, u32)> = (0..900)
            .map(|i| {
                let (x, z) = ((i % 30) as f32, (i / 30) as f32);
                let c = Vec3::new(x, 1.0, z);
                (
                    Shape::aligned(c - Vec3::splat(0.1), c + Vec3::splat(0.1)),
                    i,
                )
            })
            .collect();
        field.push((
            Shape::aligned(
                Vec3::new(5000.0, 0.0, 5000.0),
                Vec3::new(5001.0, 1.0, 5001.0),
            ),
            900,
        ));
        let grid = BlockerGrid::new(field, 0.2);
        let cast = grid.cast(
            Vec3::new(10.5, 1.0, 10.0),
            Vec3::new(1.0, 0.0, 0.0),
            0.2,
            512,
            &mut scratch,
            |_| false,
        );
        assert!(!cast.over_budget && cast.tests < 120, "{}", cast.tests);
        assert_eq!(grid.owner(cast.hit.unwrap().1), 311);
    }
}
