//! Bakes the light of a content package into its lightmaps, on the CPU. A tool: the engine does
//! not depend on it. The result is the same for the same input, however many threads work.
pub mod atlas;
pub mod bvh;
pub mod hdr;
pub mod job;
pub mod light;
pub mod model;
mod output;
pub mod raster;
pub mod scene;
pub mod unwrap;

use anyhow::{ensure, Context, Result};
use atlas::Rect;
use axiom_core::ContentPackage;
use axiom_runtime::{world::RuntimeRegistry, WorldRuntime};
use glam::Vec3;
use job::Job;
use light::{Point, Tracer};
use scene::{Light, Scene, Target};
use serde_json::{json, Value};
use std::{
    path::Path,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Mutex,
    },
    time::Instant,
};

/// Texels a thread takes at a time.
const PORTION: usize = 64;

/// A baked image and where each target is in it.
pub struct Baked {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<Vec3>,
    pub rects: Vec<Rect>,
    /// Texels of each target with light of their own, and those inside of something, which got
    /// that of their neighbours.
    pub texels: Vec<[usize; 2]>,
    pub rays: u64,
}

/// A texel of the image and what it shows.
struct Work {
    pixel: usize,
    target: usize,
    point: Point,
}

/// A bit off the edge of the triangle: a point exactly in a corner of a room would be in the wall.
fn off_the_edge(corners: &[Vec3; 3], [a, b, c]: [f32; 3]) -> [f32; 3] {
    let at = corners[0] * a + corners[1] * b + corners[2] * c;
    let middle = (corners[0] + corners[1] + corners[2]) / 3.0;
    let part = (2.0e-3 / at.distance(middle).max(1.0e-6)).min(0.1);
    [a, b, c].map(|w| w + (1.0 / 3.0 - w) * part)
}

/// Bakes one layer. `progress` hears how many texels of how many are done, from any thread.
pub fn bake(
    scene: &Scene,
    targets: &[Target],
    light: &Light,
    job: &Job,
    direct: bool,
    threads: usize,
    progress: &(dyn Fn(usize, usize) + Sync),
) -> Result<Baked> {
    let sizes: Vec<_> = (targets.iter())
        .map(|t| atlas::size(t, job.texels_per_meter))
        .collect::<Result<_>>()?;
    let (rects, width, height) = atlas::pack(&sizes)?;
    let mut work = vec![];
    for (i, (target, rect)) in targets.iter().zip(&rects).enumerate() {
        let uv: Vec<_> = (target.uv.iter())
            .map(|t| t.map(|uv| rect.texels(uv)))
            .collect();
        let cover = raster::cover(&uv, rect.width, rect.height)
            .with_context(|| format!("{}: TEXCOORD_1", target.id))?;
        if let Some((a, b)) = cover.overlap {
            anyhow::bail!(
                "{}: triangles {a} and {b} lie on each other in TEXCOORD_1, and would get the same light",
                target.id
            );
        }
        for texel in cover.texels {
            let t = texel.triangle as usize;
            let (corners, normals) = (&target.corners[t], &target.normals[t]);
            let weights = off_the_edge(corners, texel.weights);
            let side = normals[0] + normals[1] + normals[2];
            work.push(Work {
                pixel: ((rect.y + texel.y) * width + rect.x + texel.x) as usize,
                target: i,
                point: Point::new(corners, normals, weights, side),
            });
        }
    }

    let tracer = Tracer {
        scene,
        light,
        samples: job.samples,
        bounces: job.bounces,
        direct,
    };
    let (next, done) = (AtomicUsize::new(0), AtomicUsize::new(0));
    let results = Mutex::new((vec![None; work.len()], 0u64));
    std::thread::scope(|scope| {
        for _ in 0..threads.max(1) {
            scope.spawn(|| loop {
                let from = next.fetch_add(PORTION, Ordering::Relaxed);
                let Some(rest) = work.get(from..).filter(|w| !w.is_empty()) else {
                    return;
                };
                let portion = &rest[..rest.len().min(PORTION)];
                let mut rays = 0;
                let lit: Vec<_> = (portion.iter())
                    .map(|w| tracer.at(&w.point, w.pixel as u64, &mut rays))
                    .collect();
                {
                    let mut results = results.lock().unwrap_or_else(|e| e.into_inner());
                    results.0[from..from + lit.len()].copy_from_slice(&lit);
                    results.1 += rays;
                }
                let count = done.fetch_add(lit.len(), Ordering::Relaxed) + lit.len();
                progress(count, work.len());
            });
        }
    });
    let (lit, rays) = results.into_inner().unwrap_or_else(|e| e.into_inner());

    let count = (width * height) as usize;
    let mut pixels = vec![Vec3::ZERO; count];
    let mut texels = vec![[0; 2]; targets.len()];
    let mut valid = vec![false; count];
    for (w, light) in work.iter().zip(lit) {
        texels[w.target][usize::from(light.is_none())] += 1;
        if let Some(light) = light {
            (pixels[w.pixel], valid[w.pixel]) = (light, true);
        }
    }
    for rect in &rects {
        spread(&mut pixels, &mut valid, width, rect)?;
    }
    Ok(Baked {
        width,
        height,
        pixels,
        rects,
        texels,
        rays,
    })
}

/// Fills the rest of a rectangle and the edge around it from its own texels alone.
fn spread(pixels: &mut [Vec3], valid: &mut [bool], width: u32, rect: &Rect) -> Result<()> {
    let (w, h) = (rect.width + 2, rect.height + 2);
    let index = |i: usize| {
        let (x, y) = (i as u32 % w, i as u32 / w);
        ((rect.y - 1 + y) * width + rect.x - 1 + x) as usize
    };
    let count = (w * h) as usize;
    let mut own: Vec<_> = (0..count).map(|i| pixels[index(i)]).collect();
    let mut known: Vec<_> = (0..count).map(|i| valid[index(i)]).collect();
    raster::fill(&mut own, &mut known, w, h, w.max(h))?;
    for i in 0..count {
        (pixels[index(i)], valid[index(i)]) = (own[i], known[i]);
    }
    Ok(())
}

/// How many threads to use when none is asked for: all but one.
pub fn default_threads() -> usize {
    std::thread::available_parallelism().map_or(1, |n| n.get().saturating_sub(1).max(1))
}

/// Bakes `job` for the package `pack` and writes the package with its lightmaps to `out`, which
/// must not exist. `pack` stays as it is.
pub fn bake_package(
    pack: &Path,
    job: &Job,
    out: &Path,
    registry: &RuntimeRegistry,
    threads: usize,
    progress: &(dyn Fn(usize, usize) + Sync),
) -> Result<Value> {
    let started = Instant::now();
    let output = output::Output::prepare(pack, out)?;
    let package = ContentPackage::load(pack, &registry.authoring)?;
    let runtime = WorldRuntime::new(package.world, 1, registry.clone())?;
    let frame = runtime.render_frame_of_all();
    ensure!(
        axiom_runtime::lighting::pack(&frame).authored,
        "the world does not author its lighting (a directional light or render.environment), so it shows no lightmaps"
    );
    let (scene, targets, models) = scene::build(&runtime, &frame, job)?;
    let layer = &job.layers[0];
    let light = Light::of(&frame, layer)?;
    output.check(&layer.map, &targets, &models, &light, layer.direct)?;
    let read = started.elapsed();

    let baked = bake(
        &scene,
        &targets,
        &light,
        job,
        layer.direct,
        threads,
        progress,
    )?;
    let image = hdr::encode(&baked.pixels, baked.width, baked.height)?;
    let changed = output.write(
        &layer.map,
        &image,
        &targets,
        &models,
        &baked,
        &light,
        layer.direct,
        registry,
    )?;
    let targets: Vec<_> = (targets.iter().zip(&baked.rects).zip(&baked.texels))
        .map(|((t, r), [own, inside])| {
            json!({"id": t.id, "rect": [r.x, r.y, r.width, r.height], "texels": own + inside, "inside": inside})
        })
        .collect();
    Ok(json!({
        "out": out,
        "map": {"id": layer.map, "width": baked.width, "height": baked.height, "bytes": image.len()},
        "targets": targets,
        "models": changed,
        "lights": light.ids,
        "triangles": scene.corners.len(),
        "rays": baked.rays,
        "threads": threads,
        "seconds": {"read": read.as_secs_f32(), "all": started.elapsed().as_secs_f32()},
    }))
}
