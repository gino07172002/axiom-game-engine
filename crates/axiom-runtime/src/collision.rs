//! Colliders made of a model (`physics.collider` with the shape `mesh` or `convex`): the surface
//! of an entry of `render.mesh_library`, or the convex hull around it.
//!
//! `axiom-core` reads no files, so what it says of colliders leaves these out (the navigation grid
//! does too, see docs/physics.zh-TW.md). Rigid bodies get the shape as it is; cameras, characters
//! and sight get its triangles, placed in the world once, because nothing may move them.
use crate::world::RuntimeState;
use anyhow::{ensure, Context, Result};
use axiom_animation::SkinnedVertex;
use axiom_core::camera::{collect_blockers, Blocker, BlockerSource};
use axiom_core::raycast::Shape;
use axiom_core::{Collider, ColliderShape, World};
use glam::{Mat4, Vec3};
use rapier3d::na::Point3;
use rapier3d::parry::transformation::try_convex_hull;
use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

/// Triangles of one model that is a collider.
pub const MAX_SOLID_TRIANGLES: usize = 20_000;
/// Triangles of a world that cameras, characters and sight meet.
pub const MAX_WORLD_TRIANGLES: usize = 65_536;
/// Longer edges (m) are cut in two for them: tests of a near body against a very large triangle
/// are inexact.
const LONGEST: f32 = 16.0;

/// A surface in the space of its model. Corners at the same place are one.
#[derive(Debug, Default, PartialEq)]
pub struct Solid {
    pub(crate) points: Vec<Vec3>,
    pub(crate) triangles: Vec<[u32; 3]>,
}

impl Solid {
    /// `None` for a triangle without an area.
    fn corners(&self, [a, b, c]: [u32; 3], m: Mat4) -> Option<[Vec3; 3]> {
        let [a, b, c] = [a, b, c].map(|i| m.transform_point3(self.points[i as usize]));
        let area = (b - a).cross(c - a).length_squared();
        (area > 1e-14).then_some([a, b, c])
    }

    pub(crate) fn of_mesh(vertices: &[SkinnedVertex], indices: &[u32]) -> Result<Self> {
        let mut solid = Self::default();
        let mut known = HashMap::new();
        for corners in indices.as_chunks::<3>().0 {
            let triangle = corners.map(|i| {
                // -0 and 0 are the same place.
                let p = vertices[i as usize].position + Vec3::ZERO;
                *known
                    .entry(p.to_array().map(f32::to_bits))
                    .or_insert_with(|| {
                        solid.points.push(p);
                        solid.points.len() as u32 - 1
                    })
            });
            if solid.corners(triangle, Mat4::IDENTITY).is_some() {
                solid.triangles.push(triangle);
            }
        }
        ensure!(!solid.triangles.is_empty(), "the model has no surface");
        ensure!(
            solid.points.iter().all(|p| p.is_finite()),
            "the model has a corner that is nowhere"
        );
        Ok(solid)
    }

    pub(crate) fn hull(&self) -> Result<Self> {
        let points: Vec<_> = (self.points.iter())
            .map(|p| Point3::new(p.x, p.y, p.z))
            .collect();
        let (points, triangles) = try_convex_hull(&points)
            .map_err(|e| anyhow::anyhow!("the model has no convex hull: {e:?}"))?;
        let points: Vec<_> = (points.iter()).map(|p| Vec3::new(p.x, p.y, p.z)).collect();
        // Points of one plane have a hull too, but nothing tells which way out of it is.
        let low = points.iter().copied().fold(Vec3::INFINITY, Vec3::min);
        let high = points.iter().copied().fold(Vec3::NEG_INFINITY, Vec3::max);
        let from = |i: u32| (points[i as usize] - low).as_dvec3();
        let six = (triangles.iter()).map(|&[a, b, c]| from(a).dot(from(b).cross(from(c))));
        let six = six.sum::<f64>().abs();
        ensure!(
            six > 1e-7 * f64::from(low.distance(high)).powi(3),
            "the convex hull of the model is flat (use the shape mesh)"
        );
        Ok(Self { points, triangles })
    }
}

/// The library entry of a collider made of a model, and whether it is the hull.
pub fn model_of(shape: &ColliderShape) -> Option<(&str, bool)> {
    match shape {
        ColliderShape::Mesh { mesh } => Some((mesh, false)),
        ColliderShape::Convex { mesh } => Some((mesh, true)),
        _ => None,
    }
}

/// What was loaded last from a path, for what draws colliders in every frame.
static LOADED: Mutex<BTreeMap<(PathBuf, bool), Arc<Solid>>> = Mutex::new(BTreeMap::new());

/// The surface of a library entry. Reads the file.
pub(crate) fn load(world: &World, mesh: &str, hull: bool) -> Result<Arc<Solid>> {
    let source = crate::static_mesh::source(world, mesh)?;
    let solid = crate::static_mesh::solid(&source, hull)
        .with_context(|| format!("collider made of the model {mesh}"))?;
    if let Ok(mut loaded) = LOADED.lock() {
        if loaded.len() >= crate::static_mesh::MAX_LIBRARY_MESHES {
            loaded.clear();
        }
        loaded.insert((source.path, hull), solid.clone());
    }
    Ok(solid)
}

/// The surfaces of the models of a world, each read once.
#[derive(Default)]
pub(crate) struct Models(HashMap<(String, bool), Arc<Solid>>);

impl Models {
    pub(crate) fn get(&mut self, world: &World, mesh: &str, hull: bool) -> Result<Arc<Solid>> {
        let key = (mesh.to_owned(), hull);
        if let Some(solid) = self.0.get(&key) {
            return Ok(solid.clone());
        }
        let solid = load(world, mesh, hull)?;
        self.0.insert(key, solid.clone());
        Ok(solid)
    }
}

/// Places the triangles of such colliders in the world.
#[derive(Default)]
pub(crate) struct Triangles {
    models: Models,
    count: usize,
}

impl Triangles {
    /// Hands the triangles of `collider`, when it is made of a model, to `out`.
    pub(crate) fn place(
        &mut self,
        world: &World,
        collider: &Collider,
        m: Mat4,
        mut out: impl FnMut(Shape),
    ) -> Result<()> {
        let Some((mesh, hull)) = model_of(&collider.shape) else {
            return Ok(());
        };
        let solid = self.models.get(world, mesh, hull)?;
        let mut open = vec![];
        for triangle in &solid.triangles {
            open.extend(solid.corners(*triangle, m));
            while let Some([a, b, c]) = open.pop() {
                let edges = [(a, b, c), (b, c, a), (c, a, b)];
                let long = |(a, b, _): &(Vec3, Vec3, Vec3)| a.distance_squared(*b);
                let longest = edges.into_iter().max_by(|a, b| long(a).total_cmp(&long(b)));
                if let Some((a, b, c)) = longest.filter(|e| long(e) > LONGEST * LONGEST) {
                    let middle = (a + b) * 0.5;
                    open.extend([[a, middle, c], [middle, b, c]]);
                } else {
                    self.count += 1;
                    out(Shape::Triangle { a, b, c });
                }
                if self.count + open.len() > MAX_WORLD_TRIANGLES {
                    return Err(axiom_core::Diagnostic::error(
                        "physics_budget",
                        "/entities",
                        format!("colliders made of models have more than {MAX_WORLD_TRIANGLES} triangles (edges over {LONGEST} m are cut); use simpler models"),
                    ));
                }
            }
        }
        Ok(())
    }
}

/// All static camera blockers: `collect_blockers` and the colliders made of models.
pub(crate) fn blockers(state: &RuntimeState) -> Result<Vec<Blocker>> {
    let c = &state.compiled;
    let mut all = collect_blockers(&c.entities, &c.parents, &state.registry.movers)?;
    let mut triangles = Triangles::default();
    for (owner, e) in c.entities.iter().enumerate() {
        let Some(collider) = e.collider.as_ref().filter(|_| e.transform.is_some()) else {
            continue;
        };
        let m = axiom_core::navigation::authored_matrix(&c.entities, &c.parents, owner);
        triangles.place(&c.source, collider, m, |shape| {
            all.push(Blocker {
                shape,
                owner,
                source: BlockerSource::Collider,
            })
        })?;
    }
    Ok(all)
}

/// The lines that show such a collider: its edges, or the box around it when there are more than
/// `most` triangles. Nothing until the world with it is built.
pub(crate) fn outline(
    world: &World,
    shape: &ColliderShape,
    m: Mat4,
    most: usize,
    mut line: impl FnMut(Vec3, Vec3),
) {
    let Some((mesh, hull)) = model_of(shape) else {
        return;
    };
    let entry = world.resources.get(crate::static_mesh::LIBRARY);
    let path = entry.and_then(|v| v.get("meshes")?.get(mesh)?.get("path")?.as_str());
    let Some(path) = path else { return };
    let key = (PathBuf::from(path), hull);
    let solid = LOADED.lock().ok().and_then(|l| l.get(&key).cloned());
    let Some(solid) = solid else { return };
    if solid.triangles.len() <= most {
        for [a, b, c] in &solid.triangles {
            let at = |i: &u32| m.transform_point3(solid.points[*i as usize]);
            for (a, b) in [(a, b), (b, c), (c, a)] {
                line(at(a), at(b));
            }
        }
        return;
    }
    let low = solid.points.iter().copied().fold(Vec3::INFINITY, Vec3::min);
    let high = (solid.points.iter().copied()).fold(Vec3::NEG_INFINITY, Vec3::max);
    let corner = |i: usize| {
        let pick = |bit: usize| i & bit != 0;
        m.transform_point3(Vec3::select(
            glam::BVec3::new(pick(1), pick(2), pick(4)),
            high,
            low,
        ))
    };
    for i in 0..8 {
        for bit in [1, 2, 4] {
            if i & bit == 0 {
                line(corner(i), corner(i | bit));
            }
        }
    }
}
