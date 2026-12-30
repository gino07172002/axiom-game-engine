//! Generates lightmap charts in model units before normalizing them to UVs.
use anyhow::{ensure, Context, Result};
use glam::{DVec2, DVec3, Vec2, Vec3};
use std::{cmp::Ordering, collections::BTreeMap, ops::Range};

const NONE: usize = usize::MAX;
const CHART_COS: f64 = 0.56;
const EDGE_COS: f64 = 0.65;

#[derive(Debug)]
pub struct Unwrapped {
    /// For the corners of each triangle, 0..=1 on both axes.
    pub uv: Vec<[Vec2; 3]>,
    /// Which flat piece each triangle is in, 0.. without holes.
    pub chart: Vec<u32>,
    /// Size of the unit square in the units of the model.
    pub size: Vec2,
}

/// `texel`: size of the largest texel that will be used, in the units of the model.
pub fn unwrap(positions: &[Vec3], triangles: &[[u32; 3]], texel: f32) -> Result<Unwrapped> {
    ensure!(!triangles.is_empty(), "no triangles to unwrap");
    ensure!(
        texel.is_finite() && texel > 0.0,
        "texel must be finite and positive"
    );
    u32::try_from(triangles.len()).context("too many triangles to unwrap")?;
    let vertices = weld(positions)?;
    let mut faces = Vec::with_capacity(triangles.len());
    for (i, triangle) in triangles.iter().enumerate() {
        let mut ids = [0; 3];
        for (id, &index) in ids.iter_mut().zip(triangle) {
            *id = *vertices
                .get(index as usize)
                .with_context(|| format!("triangle {i} has vertex index {index} out of range"))?;
        }
        let points = ids.map(|id| positions[id].as_dvec3());
        let [yz, zx, xy] = [
            points.map(|p| DVec2::new(p.y, p.z)),
            points.map(|p| DVec2::new(p.z, p.x)),
            points.map(|p| DVec2::new(p.x, p.y)),
        ];
        let normal = DVec3::new(
            determinant(yz[0], yz[1], yz[2]),
            determinant(zx[0], zx[1], zx[2]),
            determinant(xy[0], xy[1], xy[2]),
        );
        let area = normal.length();
        faces.push(Face {
            ids,
            normal: if area > 0.0 {
                normal / area
            } else {
                DVec3::ZERO
            },
            area,
            links: [NONE; 3],
            borders: [NONE; 3],
            anchor: None,
        });
    }
    drop(vertices);
    let mut seeds: Vec<_> = (0..faces.len()).filter(|&i| faces[i].area > 0.0).collect();
    ensure!(!seeds.is_empty(), "every triangle has no area");
    seeds.sort_unstable_by(|&a, &b| faces[b].area.total_cmp(&faces[a].area).then(a.cmp(&b)));

    let borders = connect(&mut faces);
    let mut builder = Charts::new(&faces);
    let mut claimed = vec![NONE; borders];
    for seed in seeds {
        if builder.rank[seed] == NONE {
            builder.grow(seed, positions, &mut claimed);
        }
    }
    builder.attach_points();
    let (offsets, extent) = pack(&builder.sizes, f64::from(texel))?;
    let size = extent.as_vec2();
    ensure!(
        size.is_finite(),
        "the lightmap chart layout is too large for f32"
    );
    let uv = builder
        .projected
        .iter()
        .zip(&builder.ids)
        .map(|(triangle, &id)| {
            triangle.map(|p| {
                ((p + offsets[id as usize]) / extent)
                    .as_vec2()
                    .clamp(Vec2::ZERO, Vec2::ONE)
            })
        })
        .collect();
    Ok(Unwrapped {
        uv,
        chart: builder.ids,
        size,
    })
}

fn weld(positions: &[Vec3]) -> Result<Vec<usize>> {
    let mut ids = BTreeMap::new();
    positions
        .iter()
        .enumerate()
        .map(|(i, &p)| {
            ensure!(p.is_finite(), "vertex {i} has a non-finite position");
            let key = p.to_array().map(|v| (v + 0.0).to_bits());
            Ok(*ids.entry(key).or_insert(i))
        })
        .collect()
}

struct Face {
    ids: [usize; 3],
    normal: DVec3,
    area: f64,
    links: [usize; 3],
    borders: [usize; 3],
    anchor: Option<(usize, usize)>,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Edge {
    ends: [usize; 2],
    face: usize,
    corner: usize,
    forward: bool,
}

fn can_join(faces: &[Face], a: Edge, b: Edge) -> bool {
    a.forward != b.forward && faces[a.face].normal.dot(faces[b.face].normal) >= EDGE_COS
}

fn join(faces: &mut [Face], a: Edge, b: Edge) {
    faces[a.face].links[a.corner] = b.face;
    faces[b.face].links[b.corner] = a.face;
}

fn join_two_sided(faces: &mut [Face], [a, b, c, d]: [Edge; 4]) -> bool {
    let third = |e: Edge| faces[e.face].ids[(e.corner + 2) % 3];
    for (back, front, other_back) in [(b, c, d), (c, b, d), (d, b, c)] {
        if third(a) != third(front)
            && third(a) == third(back)
            && third(front) == third(other_back)
            && a.forward != back.forward
            && front.forward != other_back.forward
        {
            let (front, other_back) = if a.forward == front.forward {
                (other_back, front)
            } else {
                (front, other_back)
            };
            if can_join(faces, a, front) && can_join(faces, back, other_back) {
                join(faces, a, front);
                join(faces, back, other_back);
                return true;
            }
        }
    }
    false
}

fn connect(faces: &mut [Face]) -> usize {
    let mut edges = Vec::new();
    for (face, f) in faces.iter().enumerate() {
        for corner in 0..3 {
            let (a, b) = (f.ids[corner], f.ids[(corner + 1) % 3]);
            if a != b {
                edges.push(Edge {
                    ends: [a.min(b), a.max(b)],
                    face,
                    corner,
                    forward: a < b,
                });
            }
        }
    }
    edges.sort_unstable();
    let mut borders = 0;
    for edge in edges.chunk_by(|a, b| a.ends == b.ends) {
        let mut sides = edge.iter().copied().filter(|e| faces[e.face].area > 0.0);
        let Some(a) = sides.next() else { continue };
        let other = std::array::from_fn::<_, 4, _>(|_| sides.next());
        match other {
            [None, ..] => {}
            [Some(b), None, ..] if can_join(faces, a, b) => join(faces, a, b),
            // A doubled sheet still has a manifold edge within each side.
            [Some(b), Some(c), Some(d), None] if join_two_sided(faces, [a, b, c, d]) => {}
            _ => {
                for e in edge {
                    faces[e.face].borders[e.corner] = borders;
                }
                borders += 1;
            }
        }
        for e in edge {
            if faces[e.face].area == 0.0 {
                faces[e.face].anchor.get_or_insert((a.face, a.corner));
            }
        }
    }
    borders
}

struct Charts<'a> {
    faces: &'a [Face],
    rank: Vec<usize>,
    order: Vec<usize>,
    projected: Vec<[DVec2; 3]>,
    winding: Vec<Ordering>,
    ids: Vec<u32>,
    sizes: Vec<DVec2>,
    queue: Vec<usize>,
    outline: Outline,
    sweep: Sweep,
}

impl<'a> Charts<'a> {
    fn new(faces: &'a [Face]) -> Self {
        let len = faces.len();
        Self {
            faces,
            rank: vec![NONE; len],
            order: Vec::with_capacity(len),
            projected: vec![[DVec2::ZERO; 3]; len],
            winding: vec![Ordering::Equal; len],
            ids: vec![u32::MAX; len],
            sizes: Vec::new(),
            queue: Vec::new(),
            outline: Outline::default(),
            sweep: Sweep::default(),
        }
    }

    fn grow(&mut self, seed: usize, positions: &[Vec3], claimed: &mut [usize]) {
        let start = self.order.len();
        let axis = self.faces[seed].normal;
        self.visit(seed, start, claimed);
        let mut next = start;
        while next < self.order.len() {
            let i = self.order[next];
            next += 1;
            for j in self.faces[i].links.into_iter().filter(|&j| j != NONE) {
                let face = &self.faces[j];
                if self.rank[j] == NONE
                    && axis.dot(face.normal) >= CHART_COS
                    && face
                        .borders
                        .iter()
                        .all(|&edge| edge == NONE || claimed[edge] != start)
                {
                    self.visit(j, start, claimed);
                }
            }
        }

        let tangent = [DVec3::X, DVec3::Y, DVec3::Z]
            .into_iter()
            .min_by(|a, b| axis.dot(*a).abs().total_cmp(&axis.dot(*b).abs()))
            .unwrap_or(DVec3::X);
        let u = (tangent - axis * axis.dot(tangent)).normalize();
        let v = axis.cross(u);
        // Use an endpoint of the shortest edge to preserve thin seed triangles.
        let corners = self.faces[seed].ids.map(|id| positions[id].as_dvec3());
        let corner = (0..3)
            .min_by(|&a, &b| {
                let length = |i: usize| corners[i].distance_squared(corners[(i + 1) % 3]);
                length(a).total_cmp(&length(b))
            })
            .unwrap_or(0);
        let origin = corners[corner];
        for &i in &self.order[start..next] {
            let [a, b, c] = self.faces[i].ids.map(|id| {
                let p = positions[id].as_dvec3() - origin;
                DVec2::new(p.dot(u) + 0.0, p.dot(v) + 0.0)
            });
            self.projected[i] = [a, b, c];
            self.winding[i] = orient(a, b, c);
        }
        self.split(start..next);
    }

    fn visit(&mut self, face: usize, start: usize, claimed: &mut [usize]) {
        self.rank[face] = self.order.len();
        self.order.push(face);
        for edge in self.faces[face]
            .borders
            .into_iter()
            .filter(|&edge| edge != NONE)
        {
            claimed[edge] = start;
        }
    }

    fn split(&mut self, range: Range<usize>) {
        if range.len() > 1 && self.overlaps(&range) {
            let middle = range.start + range.len() / 2;
            self.split(range.start..middle);
            self.split(middle..range.end);
            return;
        }
        for at in range.clone() {
            let seed = self.order[at];
            if self.ids[seed] != u32::MAX {
                continue;
            }
            let id = self.sizes.len() as u32;
            self.queue.clear();
            self.queue.push(seed);
            self.ids[seed] = id;
            let mut next = 0;
            while next < self.queue.len() {
                let i = self.queue[next];
                next += 1;
                for j in self.faces[i].links.into_iter().filter(|&j| j != NONE) {
                    if self.ids[j] == u32::MAX && range.contains(&self.rank[j]) {
                        self.ids[j] = id;
                        self.queue.push(j);
                    }
                }
            }
            self.sizes
                .push(self.outline.fit(&self.queue, &mut self.projected));
        }
    }

    fn overlaps(&mut self, range: &Range<usize>) -> bool {
        self.sweep.clear();
        for &i in &self.order[range.clone()] {
            let points = self.projected[i];
            let winding = self.winding[i];
            if winding == Ordering::Equal {
                continue;
            }
            for (corner, j) in self.faces[i].links.into_iter().enumerate() {
                // Interior edges contribute equal and opposite coverage.
                if j != NONE && range.contains(&self.rank[j]) && self.winding[j] == winding {
                    continue;
                }
                let (a, b) = (points[corner], points[(corner + 1) % 3]);
                if winding == Ordering::Greater {
                    self.sweep.edge(a, b);
                } else {
                    self.sweep.edge(b, a);
                }
            }
        }
        self.sweep.overlaps()
    }

    fn attach_points(&mut self) {
        for (i, face) in self.faces.iter().enumerate() {
            if face.area > 0.0 {
                continue;
            }
            if let Some((j, corner)) = face.anchor {
                self.ids[i] = self.ids[j];
                self.projected[i] = [self.projected[j][corner]; 3];
            } else {
                self.ids[i] = self.sizes.len() as u32;
                self.sizes.push(DVec2::ZERO);
            }
        }
    }
}

fn sign(value: f64) -> Ordering {
    (value > 0.0).cmp(&(value < 0.0))
}

fn two_sum(a: f64, b: f64) -> [f64; 2] {
    let sum = a + b;
    let part = sum - a;
    [sum, (a - (sum - part)) + (b - part)]
}

fn orient(a: DVec2, b: DVec2, c: DVec2) -> Ordering {
    sign(determinant(a, b, c))
}

fn determinant(a: DVec2, b: DVec2, c: DVec2) -> f64 {
    let (ab, ac) = (b - a, c - a);
    let (left, right) = (ab.x * ac.y, ab.y * ac.x);
    let det = left - right;
    if det.abs() > 4.0 * f64::EPSILON * (left.abs() + right.abs()) {
        return det;
    }
    if a == b || b == c || c == a {
        return 0.0;
    }
    let (abx, aby) = (two_sum(b.x, -a.x), two_sum(b.y, -a.y));
    let (acx, acy) = (two_sum(c.x, -a.x), two_sum(c.y, -a.y));
    if left == right && [abx[1], aby[1], acx[1], acy[1]] == [0.0; 4] {
        return ab.x.mul_add(ac.y, -left) - ab.y.mul_add(ac.x, -right);
    }

    // Keep the rounding tails when the fast determinant cannot decide the sign.
    let mut expansion = [0.0; 16];
    let mut len = 0;
    for (xs, ys) in [(abx, acy), (aby.map(|y| -y), acx)] {
        for x in xs {
            for y in ys {
                let product = x * y;
                for mut carry in [x.mul_add(y, -product), product] {
                    if carry == 0.0 {
                        continue;
                    }
                    let mut kept = 0;
                    let mut i = 0;
                    while i < len {
                        let [sum, tail] = two_sum(carry, expansion[i]);
                        if tail != 0.0 {
                            expansion[kept] = tail;
                            kept += 1;
                        }
                        carry = sum;
                        i += 1;
                    }
                    if carry != 0.0 {
                        expansion[kept] = carry;
                        kept += 1;
                    }
                    len = kept;
                }
            }
        }
    }
    expansion[..len].last().copied().unwrap_or(0.0)
}

#[derive(Clone, Copy)]
struct Segment {
    start: DVec2,
    end: DVec2,
    delta: i8,
}

impl Segment {
    fn side(self, point: DVec2) -> Ordering {
        orient(self.start, self.end, point)
    }

    fn crosses(self, other: Self) -> bool {
        if self.end.x <= other.start.x
            || other.end.x <= self.start.x
            || self.start.y.max(self.end.y) <= other.start.y.min(other.end.y)
            || other.start.y.max(other.end.y) <= self.start.y.min(self.end.y)
        {
            return false;
        }
        let a = self.side(other.start);
        let b = other.side(self.start);
        a != Ordering::Equal
            && a.reverse() == self.side(other.end)
            && b != Ordering::Equal
            && b.reverse() == other.side(self.end)
    }
}

struct Event {
    x: f64,
    edge: usize,
    ends: bool,
}

#[derive(Default)]
struct Sweep {
    edges: Vec<Segment>,
    events: Vec<Event>,
    nodes: Vec<Node>,
}

impl Sweep {
    fn clear(&mut self) {
        self.edges.clear();
        self.events.clear();
        self.nodes.clear();
    }

    fn edge(&mut self, a: DVec2, b: DVec2) {
        let (start, end, delta) = if a.x < b.x {
            (a, b, 1)
        } else if b.x < a.x {
            (b, a, -1)
        } else {
            return;
        };
        let edge = self.edges.len();
        self.edges.push(Segment { start, end, delta });
        self.events.push(Event {
            x: start.x + 0.0,
            edge,
            ends: false,
        });
        self.events.push(Event {
            x: end.x + 0.0,
            edge,
            ends: true,
        });
        self.nodes.push(Node::leaf(edge));
    }

    fn overlaps(&mut self) -> bool {
        self.events.sort_unstable_by(|a, b| {
            a.x.total_cmp(&b.x)
                .then(b.ends.cmp(&a.ends))
                .then(a.edge.cmp(&b.edge))
        });
        let mut tree = Active {
            edges: &self.edges,
            nodes: &mut self.nodes,
        };
        let mut root = NONE;
        for events in self.events.chunk_by(|a, b| a.x == b.x) {
            for event in events {
                root = if event.ends {
                    let Some(next) = tree.remove(root, event.edge) else {
                        return true;
                    };
                    next
                } else {
                    tree.insert(root, event.edge)
                };
                if root != NONE && tree.nodes[root].crosses {
                    return true;
                }
            }
            // Crossing a bottom or top edge adds or removes one layer of coverage.
            if root != NONE {
                let node = tree.nodes[root];
                if !node.alternates
                    || tree.edges[node.first].delta != 1
                    || tree.edges[node.last].delta != -1
                {
                    return true;
                }
            }
        }
        false
    }
}

#[derive(Clone, Copy)]
struct Node {
    left: usize,
    right: usize,
    first: usize,
    last: usize,
    height: i32,
    crosses: bool,
    alternates: bool,
}

impl Node {
    fn leaf(edge: usize) -> Self {
        Self {
            left: NONE,
            right: NONE,
            first: edge,
            last: edge,
            height: 1,
            crosses: false,
            alternates: true,
        }
    }
}

// An AVL tree keeps the sweep bounded even when many triangle bounds coincide.
struct Active<'a> {
    edges: &'a [Segment],
    nodes: &'a mut [Node],
}

impl Active<'_> {
    fn compare(&self, edge: usize, other: usize, ends: bool) -> Ordering {
        let (a, b) = (self.edges[edge], self.edges[other]);
        let (event, away) = if ends {
            (a.end, a.start)
        } else {
            (a.start, a.end)
        };
        b.side(event)
            .then_with(|| b.side(away))
            // At a shared boundary, leave the lower triangle before entering the upper one.
            .then(a.delta.cmp(&b.delta))
            .then(edge.cmp(&other))
    }

    fn height(&self, node: usize) -> i32 {
        if node == NONE {
            0
        } else {
            self.nodes[node].height
        }
    }

    fn update(&mut self, at: usize) {
        let mut node = self.nodes[at];
        node.first = at;
        node.last = at;
        node.height = 1 + self.height(node.left).max(self.height(node.right));
        node.crosses = false;
        node.alternates = true;
        let edge = self.edges[at];
        if node.left != NONE {
            let left = self.nodes[node.left];
            let neighbor = self.edges[left.last];
            node.first = left.first;
            node.crosses = left.crosses || edge.crosses(neighbor);
            node.alternates = left.alternates && edge.delta != neighbor.delta;
        }
        if node.right != NONE {
            let right = self.nodes[node.right];
            let neighbor = self.edges[right.first];
            node.last = right.last;
            node.crosses |= right.crosses || edge.crosses(neighbor);
            node.alternates &= right.alternates && edge.delta != neighbor.delta;
        }
        self.nodes[at] = node;
    }

    fn rotate_left(&mut self, root: usize) -> usize {
        let right = self.nodes[root].right;
        self.nodes[root].right = self.nodes[right].left;
        self.nodes[right].left = root;
        self.update(root);
        self.update(right);
        right
    }

    fn rotate_right(&mut self, root: usize) -> usize {
        let left = self.nodes[root].left;
        self.nodes[root].left = self.nodes[left].right;
        self.nodes[left].right = root;
        self.update(root);
        self.update(left);
        left
    }

    fn lean(&self, root: usize) -> i32 {
        let node = self.nodes[root];
        self.height(node.left) - self.height(node.right)
    }

    fn balance(&mut self, root: usize) -> usize {
        match self.lean(root) {
            2 => {
                let left = self.nodes[root].left;
                if self.lean(left) < 0 {
                    self.nodes[root].left = self.rotate_left(left);
                }
                self.rotate_right(root)
            }
            -2 => {
                let right = self.nodes[root].right;
                if self.lean(right) > 0 {
                    self.nodes[root].right = self.rotate_right(right);
                }
                self.rotate_left(root)
            }
            _ => {
                self.update(root);
                root
            }
        }
    }

    fn insert(&mut self, root: usize, edge: usize) -> usize {
        if root == NONE {
            return edge;
        }
        let node = self.nodes[root];
        if self.compare(edge, root, false) == Ordering::Less {
            self.nodes[root].left = self.insert(node.left, edge);
        } else {
            self.nodes[root].right = self.insert(node.right, edge);
        }
        self.balance(root)
    }

    fn take_first(&mut self, root: usize) -> (usize, usize) {
        let node = self.nodes[root];
        if node.left == NONE {
            return (node.right, root);
        }
        let (rest, first) = self.take_first(node.left);
        self.nodes[root].left = rest;
        (self.balance(root), first)
    }

    fn remove(&mut self, root: usize, edge: usize) -> Option<usize> {
        if root == NONE {
            return None;
        }
        let node = self.nodes[root];
        match self.compare(edge, root, true) {
            Ordering::Less => self.nodes[root].left = self.remove(node.left, edge)?,
            Ordering::Greater => self.nodes[root].right = self.remove(node.right, edge)?,
            Ordering::Equal => {
                if node.left == NONE {
                    return Some(node.right);
                }
                if node.right == NONE {
                    return Some(node.left);
                }
                let (rest, first) = self.take_first(node.right);
                self.nodes[first].left = node.left;
                self.nodes[first].right = rest;
                return Some(self.balance(first));
            }
        }
        Some(self.balance(root))
    }
}

#[derive(Default)]
struct Outline {
    points: Vec<DVec2>,
    hull: Vec<DVec2>,
}

impl Outline {
    fn fit(&mut self, faces: &[usize], projected: &mut [[DVec2; 3]]) -> DVec2 {
        self.points.clear();
        self.hull.clear();
        self.points.extend(faces.iter().flat_map(|&i| projected[i]));
        self.points
            .sort_unstable_by(|a, b| a.x.total_cmp(&b.x).then(a.y.total_cmp(&b.y)));
        self.points.dedup();
        self.extend_hull(false);
        self.extend_hull(true);

        let origin = self.points[0];
        let mut axis = DVec2::X;
        if self.hull.len() > 1 {
            let (min, max) = self.hull.iter().fold(
                (DVec2::splat(f64::INFINITY), DVec2::splat(f64::NEG_INFINITY)),
                |(min, max), &p| (min.min(p), max.max(p)),
            );
            let mut area = (max.x - min.x) * (max.y - min.y);
            let mut supports = [0; 4];
            let mut advances = [0; 4];
            for i in 0..self.hull.len() {
                let edge = self.hull[(i + 1) % self.hull.len()] - self.hull[i];
                let direction = (edge / edge.abs().max_element()).normalize();
                let across = direction.perp();
                let axes = [direction, -direction, across, -across];
                for (j, along) in axes.into_iter().enumerate() {
                    if i == 0 {
                        supports[j] = self.support(along);
                    }
                    while advances[j] < self.hull.len() {
                        let next = (supports[j] + 1) % self.hull.len();
                        if (self.hull[next] - self.hull[supports[j]]).dot(along) <= 0.0 {
                            break;
                        }
                        supports[j] = next;
                        advances[j] += 1;
                    }
                }
                let [right, left, top, bottom] = supports.map(|j| self.hull[j]);
                let candidate = (right - left).dot(direction) * (top - bottom).dot(across);
                if candidate >= 0.0 && candidate < area * (1.0 - 32.0 * f64::EPSILON) {
                    area = candidate;
                    axis = direction;
                }
            }
        }

        let across = axis.perp();
        let mut min = DVec2::splat(f64::INFINITY);
        let mut max = DVec2::splat(f64::NEG_INFINITY);
        for &i in faces {
            for point in &mut projected[i] {
                let p = *point - origin;
                *point = DVec2::new(p.dot(axis), p.dot(across));
                min = min.min(*point);
                max = max.max(*point);
            }
        }
        let size = max - min;
        for &i in faces {
            for point in &mut projected[i] {
                *point -= min;
                if size.y > size.x {
                    *point = DVec2::new(point.y, size.x - point.x);
                }
            }
        }
        if size.y > size.x {
            DVec2::new(size.y, size.x)
        } else {
            size
        }
    }

    fn extend_hull(&mut self, reverse: bool) {
        let start = self.hull.len();
        for i in 0..self.points.len() {
            let point = self.points[if reverse {
                self.points.len() - 1 - i
            } else {
                i
            }];
            while self.hull.len() >= start + 2 {
                let n = self.hull.len();
                if orient(self.hull[n - 2], self.hull[n - 1], point) == Ordering::Greater {
                    break;
                }
                self.hull.pop();
            }
            self.hull.push(point);
        }
        self.hull.pop();
    }

    fn support(&self, axis: DVec2) -> usize {
        let mut at = 0;
        for (i, &point) in self.hull.iter().enumerate().skip(1) {
            if (point - self.hull[at]).dot(axis) > 0.0 {
                at = i;
            }
        }
        at
    }
}

fn pack(sizes: &[DVec2], texel: f64) -> Result<(Vec<DVec2>, DVec2)> {
    let mut order: Vec<_> = (0..sizes.len()).collect();
    order.sort_unstable_by(|&a, &b| {
        sizes[b]
            .y
            .total_cmp(&sizes[a].y)
            .then(sizes[b].x.total_cmp(&sizes[a].x))
            .then(a.cmp(&b))
    });
    let widest = sizes.iter().map(|s| s.x).fold(0.0, f64::max);
    let mut offsets = vec![DVec2::ZERO; sizes.len()];
    let mut padding = 3.0 * texel;
    for _ in 0..4 {
        let area = sizes
            .iter()
            .map(|s| (s.x + padding) * (s.y + padding))
            .sum::<f64>();
        let side = area.sqrt();
        let mut best = (f64::INFINITY, widest);
        for factor in [0.0, 0.65, 0.8, 0.9, 1.0, 1.1, 1.25, 1.5, 1.75, 2.0] {
            let width = (side * factor).max(widest);
            let size = shelves(sizes, &order, width, padding, &mut []);
            let size = size.max(DVec2::splat(texel));
            let score = size.x * size.y + 0.15 * (size.x - size.y).powi(2);
            if score < best.0 {
                best = (score, width);
            }
        }
        let size = shelves(sizes, &order, best.1, padding, &mut offsets).max(DVec2::splat(texel));
        if sizes.len() == 1 {
            return Ok((offsets, size));
        }
        // Leave room for rounding normalized UVs and restoring their scale in f32.
        let rounding = f64::from(f32::EPSILON) * size.max_element();
        if padding >= 2.5 * texel + 2.0 * rounding {
            return Ok((offsets, size));
        }
        padding = 3.0 * texel + 4.0 * rounding;
    }
    anyhow::bail!("lightmap chart spacing cannot be represented at this scale")
}

fn shelves(
    sizes: &[DVec2],
    order: &[usize],
    width: f64,
    padding: f64,
    offsets: &mut [DVec2],
) -> DVec2 {
    let (mut x, mut y, mut row, mut right) = (0.0, 0.0, 0.0, 0.0_f64);
    for &i in order {
        let size = sizes[i];
        if x + size.x > width {
            (x, y, row) = (0.0, y + row + padding, 0.0);
        }
        if let Some(offset) = offsets.get_mut(i) {
            *offset = DVec2::new(x, y);
        }
        right = right.max(x + size.x);
        x += size.x + padding;
        row = f64::max(row, size.y);
    }
    DVec2::new(right, y + row)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::raster;

    fn check_areas(positions: &[Vec3], triangles: &[[u32; 3]], result: &Unwrapped, cos: f64) {
        for (i, (&triangle, &uv)) in triangles.iter().zip(&result.uv).enumerate() {
            let [a, b, c] = triangle.map(|j| positions[j as usize].as_dvec3());
            let area = (b - a).cross(c - a).length();
            let [a, b, c] = uv.map(|p| {
                assert!(p.cmpge(Vec2::ZERO).all() && p.cmple(Vec2::ONE).all());
                p.as_dvec2() * result.size.as_dvec2()
            });
            let projected = (b - a).perp_dot(c - a).abs();
            assert!(
                projected >= cos * area && projected <= area * 1.0001,
                "triangle {i}: {projected} / {area}"
            );
        }
    }

    fn check_raster(result: &Unwrapped, texel: f32) {
        let scale = result.size / texel;
        let (width, height) = (scale.x.ceil() as u32, scale.y.ceil() as u32);
        let triangles: Vec<_> = result.uv.iter().map(|uv| uv.map(|p| p * scale)).collect();
        let combined = raster::cover(&triangles, width, height).unwrap();
        assert!(!combined.texels.is_empty());
        assert_eq!(combined.overlap, None);

        let mut charts = BTreeMap::<_, Vec<_>>::new();
        for (&id, triangle) in result.chart.iter().zip(triangles) {
            charts.entry(id).or_default().push(triangle);
        }
        let mut owner = vec![u32::MAX; (width * height) as usize];
        for (expected, (id, triangles)) in (0..).zip(charts) {
            assert_eq!(id, expected);
            for hit in raster::cover(&triangles, width, height).unwrap().texels {
                for y in hit.y.saturating_sub(1)..=(hit.y + 1).min(height - 1) {
                    for x in hit.x.saturating_sub(1)..=(hit.x + 1).min(width - 1) {
                        let previous = owner[(y * width + x) as usize];
                        assert!(
                            previous == u32::MAX || previous == id,
                            "charts {previous} and {id} at ({x}, {y})"
                        );
                    }
                }
                owner[(hit.y * width + hit.x) as usize] = id;
            }
        }
    }

    fn cuboid() -> ([Vec3; 8], [[u32; 4]; 6]) {
        (
            [
                Vec3::new(0.0, 0.0, 0.0),
                Vec3::new(2.0, 0.0, 0.0),
                Vec3::new(2.0, 3.0, 0.0),
                Vec3::new(0.0, 3.0, 0.0),
                Vec3::new(0.0, 0.0, 5.0),
                Vec3::new(2.0, 0.0, 5.0),
                Vec3::new(2.0, 3.0, 5.0),
                Vec3::new(0.0, 3.0, 5.0),
            ],
            [
                [0, 3, 2, 1],
                [4, 5, 6, 7],
                [0, 1, 5, 4],
                [3, 7, 6, 2],
                [0, 4, 7, 3],
                [1, 2, 6, 5],
            ],
        )
    }

    fn face_triangles([a, b, c, d]: [u32; 4]) -> [[u32; 3]; 2] {
        [[a, b, c], [a, c, d]]
    }

    #[test]
    fn boxes_are_six_rectangles_with_shared_or_repeated_vertices() {
        let (vertices, quads) = cuboid();
        let triangles: Vec<_> = quads.into_iter().flat_map(face_triangles).collect();
        let texel = 0.12;
        let shared = unwrap(&vertices, &triangles, texel).unwrap();

        let mut repeated_vertices = Vec::new();
        let mut repeated_triangles = Vec::new();
        for quad in quads {
            let base = repeated_vertices.len() as u32;
            repeated_vertices.extend(quad.map(|i| {
                Vec3::from_array(vertices[i as usize].to_array().map(|v| {
                    if v == 0.0 {
                        -0.0
                    } else {
                        v
                    }
                }))
            }));
            repeated_triangles.extend(face_triangles([base, base + 1, base + 2, base + 3]));
        }
        let repeated = unwrap(&repeated_vertices, &repeated_triangles, texel).unwrap();
        assert_eq!(
            (&shared.chart, &shared.uv, shared.size),
            (&repeated.chart, &repeated.uv, repeated.size)
        );

        let mut ids = repeated.chart.clone();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids, [0, 1, 2, 3, 4, 5]);
        for (side, (pair, charts)) in repeated
            .uv
            .as_chunks::<2>()
            .0
            .iter()
            .zip(repeated.chart.as_chunks::<2>().0)
            .enumerate()
        {
            assert_eq!(charts[0], charts[1]);
            let min = pair.iter().flatten().copied().fold(Vec2::ONE, Vec2::min);
            let max = pair.iter().flatten().copied().fold(Vec2::ZERO, Vec2::max);
            let wants = [(3.0, 2.0), (5.0, 2.0), (5.0, 3.0)][side / 2];
            let size = (max - min) * repeated.size;
            assert!((size - Vec2::new(wants.0, wants.1)).abs().max_element() < 1e-4);
            assert!(pair
                .iter()
                .flatten()
                .all(|p| (p.x == min.x || p.x == max.x) && (p.y == min.y || p.y == max.y)));
        }
        check_areas(&vertices, &triangles, &shared, 0.9999);
        check_raster(&shared, texel);
        check_raster(&repeated, texel);
    }

    #[test]
    fn a_rotated_mirrored_rectangle_keeps_lengths_and_reaches_the_edges() {
        let along = Vec3::new(1.0, 2.0, 2.0).normalize();
        let across = Vec3::new(-2.0, -1.0, 2.0).normalize();
        let mut vertices = [
            Vec3::ZERO,
            4.0 * along,
            4.0 * along + 2.0 * across,
            2.0 * across,
        ];
        for vertex in &mut vertices {
            vertex.x = -vertex.x;
        }
        let triangles = face_triangles([0, 1, 2, 3]);
        let texel = 0.11;
        let result = unwrap(&vertices, &triangles, texel).unwrap();
        assert_eq!(result.chart, [0, 0]);
        assert!((result.size - Vec2::new(4.0, 2.0)).abs().max_element() < 1e-4);
        let min = result
            .uv
            .iter()
            .flatten()
            .copied()
            .fold(Vec2::ONE, Vec2::min);
        let max = result
            .uv
            .iter()
            .flatten()
            .copied()
            .fold(Vec2::ZERO, Vec2::max);
        assert_eq!((min, max), (Vec2::ZERO, Vec2::ONE));
        assert!(result.uv.iter().flatten().all(|p| {
            let error = |v: f32| v.min(1.0 - v);
            error(p.x).max(error(p.y)) < 1e-5
        }));
        check_areas(&vertices, &triangles, &result, 0.9999);
        check_raster(&result, texel);
    }

    /// A gentle fold stays together; the light of a sharp one must not run over it.
    #[test]
    fn a_fold_parts_the_charts_when_it_is_sharp() {
        for (degrees, charts) in [(45.0f32, 1), (52.0, 2)] {
            let (sin, cos) = degrees.to_radians().sin_cos();
            let mut vertices = vec![];
            for z in [0.0, 1.0] {
                vertices.extend([
                    Vec3::new(-1.0, 0.0, z),
                    Vec3::new(0.0, 0.0, z),
                    Vec3::new(cos, sin, z),
                ]);
            }
            let faces = [[0, 1, 4, 3], [1, 2, 5, 4]];
            let triangles: Vec<_> = faces.into_iter().flat_map(face_triangles).collect();
            let result = unwrap(&vertices, &triangles, 0.1).unwrap();
            let count = result.chart.iter().max().unwrap() + 1;
            assert_eq!(count, charts, "{degrees} degrees");
        }
    }

    #[test]
    fn a_large_grid_is_one_chart() {
        let (width, height) = (85, 60);
        let mut vertices = Vec::new();
        let mut triangles = Vec::new();
        for y in 0..=height {
            for x in 0..=width {
                vertices.push(Vec3::new(x as f32, y as f32, 0.0));
                if x < width && y < height {
                    let i = y * (width + 1) + x;
                    triangles.extend(face_triangles([i, i + 1, i + width + 2, i + width + 1]));
                }
            }
        }
        let texel = 0.8;
        let result = unwrap(&vertices, &triangles, texel).unwrap();
        assert!(result.chart.iter().all(|&id| id == 0));
        assert_eq!(result.size, Vec2::new(width as f32, height as f32));
        check_areas(&vertices, &triangles, &result, 0.9999);
        check_raster(&result, texel);
    }

    #[test]
    fn a_sphere_keeps_area_in_a_moderate_number_of_charts() {
        let (rows, columns) = (16_u32, 32_u32);
        let mut vertices = vec![Vec3::Y];
        for row in 1..rows {
            let (radius, y) = (std::f32::consts::PI * row as f32 / rows as f32).sin_cos();
            for col in 0..columns {
                let (z, x) = (std::f32::consts::TAU * col as f32 / columns as f32).sin_cos();
                vertices.push(Vec3::new(radius * x, y, radius * z));
            }
        }
        let south = vertices.len() as u32;
        vertices.push(-Vec3::Y);
        let index = |row, col| match row {
            0 => 0,
            r if r == rows => south,
            r => 1 + (r - 1) * columns + col % columns,
        };
        let mut triangles = Vec::new();
        for row in 0..rows {
            for col in 0..columns {
                let [top, bottom] = face_triangles([
                    index(row, col),
                    index(row, col + 1),
                    index(row + 1, col + 1),
                    index(row + 1, col),
                ]);
                if row > 0 {
                    triangles.push(top);
                }
                if row + 1 < rows {
                    triangles.push(bottom);
                }
            }
        }
        let texel = 0.07;
        let result = unwrap(&vertices, &triangles, texel).unwrap();
        let charts = result.chart.iter().max().copied().unwrap() + 1;
        assert!((4..=18).contains(&charts), "{charts} charts");
        check_areas(&vertices, &triangles, &result, 0.5);
        check_raster(&result, texel);
    }

    #[test]
    fn a_two_turn_ramp_splits_where_its_projection_overlaps() {
        let mut vertices = Vec::new();
        let mut triangles = Vec::new();
        for i in 0..=96 {
            let (y, x) = (std::f32::consts::TAU * i as f32 / 48.0).sin_cos();
            let z = i as f32 / 48.0;
            vertices.extend([
                Vec3::new(2.0 * x, 2.0 * y, z),
                Vec3::new(4.0 * x, 4.0 * y, z),
            ]);
            if i != 0 {
                let end = 2 * i;
                triangles.extend(face_triangles([end - 2, end - 1, end + 1, end]));
            }
        }
        let texel = 0.11;
        let result = unwrap(&vertices, &triangles, texel).unwrap();
        let charts = result.chart.iter().max().copied().unwrap() + 1;
        assert!((2..=8).contains(&charts), "{charts} charts");
        check_areas(&vertices, &triangles, &result, 0.97);
        check_raster(&result, texel);
    }

    #[test]
    fn opposite_sides_and_repeated_faces_get_their_own_light() {
        let vertices = [Vec3::ZERO, Vec3::X, Vec3::ONE - Vec3::Z, Vec3::Y, Vec3::Z];
        let sheet = [[0, 1, 2], [0, 2, 3], [2, 1, 0], [3, 2, 0]];
        let texel = 0.16;
        let result = unwrap(&vertices, &sheet, texel).unwrap();
        assert_eq!(result.chart[0], result.chart[1]);
        assert_eq!(result.chart[2], result.chart[3]);
        assert_ne!(result.chart[0], result.chart[2]);
        check_raster(&result, texel);

        let triangles = [
            [0, 1, 2],
            [0, 1, 2],
            [1, 0, 4],
            [1, 0, 2],
            [0, 1, 1],
            [2, 2, 2],
        ];
        let result = unwrap(&vertices, &triangles, texel).unwrap();
        let mut solid = result.chart[..4].to_vec();
        solid.sort_unstable();
        solid.dedup();
        assert_eq!(solid.len(), 4);
        assert_eq!(result.chart[4], result.chart[0]);
        assert!(!solid.contains(&result.chart[5]));
        for p in &result.uv[4..] {
            assert!(p[0].is_finite());
            assert_eq!(*p, [p[0]; 3]);
        }
        check_raster(&result, texel);
    }

    #[test]
    fn loose_triangles_pack_tightly_and_repeat_bit_for_bit() {
        let count = 8192;
        let mut vertices = Vec::new();
        let mut triangles = Vec::new();
        for i in 0..count {
            let base = Vec3::X * (i * 3) as f32;
            vertices.extend([base, base + Vec3::X, base + Vec3::Y]);
            triangles.push([3 * i, 3 * i + 1, 3 * i + 2]);
        }
        let texel = 0.08_f32;
        let a = unwrap(&vertices, &triangles, texel).unwrap();
        let b = unwrap(&vertices, &triangles, texel).unwrap();
        assert_eq!(a.chart, (0..count).collect::<Vec<_>>());
        assert_eq!(a.chart, b.chart);
        assert_eq!(
            a.size.to_array().map(f32::to_bits),
            b.size.to_array().map(f32::to_bits)
        );
        for (a, b) in a.uv.iter().flatten().zip(b.uv.iter().flatten()) {
            assert_eq!(
                a.to_array().map(f32::to_bits),
                b.to_array().map(f32::to_bits)
            );
        }
        assert!(a.size.max_element() < 1.2 * a.size.min_element());
        assert!(a.size.x * a.size.y < 1.1 * count as f32 * (1.0 + 3.0 * texel).powi(2));
        check_areas(&vertices, &triangles, &a, 0.9999);
    }

    #[test]
    fn the_smallest_extent_is_one_texel() {
        let vertices = [Vec3::ZERO, Vec3::X * 0.125, Vec3::Y * 0.0625];
        let triangles = [[0, 1, 2]];
        let result = unwrap(&vertices, &triangles, 1.0).unwrap();
        assert_eq!(result.size, Vec2::ONE);
        check_areas(&vertices, &triangles, &result, 0.9999);
    }

    #[test]
    fn reports_bad_inputs() {
        let mut vertices = [Vec3::ZERO, Vec3::X, Vec3::Y, Vec3::X * 2.0];
        let error = |positions: &[Vec3], triangles: &[[u32; 3]], texel| {
            unwrap(positions, triangles, texel).unwrap_err().to_string()
        };
        assert!(error(&vertices[..3], &[], 1.0).contains("no triangles"));
        for texel in [0.0, -1.0, f32::NAN, f32::INFINITY] {
            assert!(error(&vertices[..3], &[[0, 1, 2]], texel).contains("texel"));
        }
        assert!(error(&vertices[..3], &[[0, 1, 2], [1, 3, 0]], 1.0).contains("triangle 1"));
        assert!(error(&vertices, &[[0, 1, 3], [0, 0, 0]], 1.0).contains("no area"));
        for bad in [f32::NAN, f32::INFINITY] {
            vertices[3].x = bad;
            assert!(error(&vertices, &[[0, 1, 2]], 1.0).contains("vertex 3"));
        }
    }

    #[test]
    fn orientation_retains_the_area_of_a_thin_triangle() {
        let a = DVec2::splat(1e20);
        let b = DVec2::new(0.0, 1e-10);
        let c = DVec2::ZERO;
        assert!((determinant(a, b, c) / 1e10 - 1.0).abs() < 1e-14);
        assert_eq!(orient(a, c, b), Ordering::Less);
    }

    #[test]
    fn sweep_accepts_touching_edges_and_detects_crossing_and_containment() {
        let first = [(0.0, 0.0), (4.0, 0.0), (0.0, 4.0)];
        let overlaps = |other: [(f64, f64); 3]| {
            let mut sweep = Sweep::default();
            for triangle in [first, other] {
                let [a, b, c] = triangle.map(|(x, y)| DVec2::new(x, y));
                sweep.edge(a, b);
                sweep.edge(b, c);
                sweep.edge(c, a);
            }
            sweep.overlaps()
        };
        assert!(!overlaps([(1.0, -1.0), (3.0, 0.0), (1.0, 0.0)]));
        assert!(!overlaps([(4.0, 0.0), (5.0, 0.0), (5.0, 1.0)]));
        assert!(overlaps([(1.0, 1.0), (2.0, 1.0), (1.0, 2.0)]));
        assert!(overlaps([(-1.0, 2.0), (3.0, -1.0), (3.0, 3.0)]));
        assert!(overlaps(first));
    }
}
