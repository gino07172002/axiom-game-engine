//! Bakes the light of a content package into its lightmaps, on the CPU. A tool: the engine does
//! not depend on it. The result is the same for the same input, however many threads work.
pub mod atlas;
pub mod bvh;
mod cache;
pub mod denoise;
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
use axiom_core::{
    lightmap::{MAX_LIGHTMAP_LAYERS, MAX_LIGHTMAP_TEXELS},
    ContentPackage,
};
use axiom_runtime::{presentation::RenderFrame, world::RuntimeRegistry, WorldRuntime};
use glam::{Vec2, Vec3};
use job::Job;
use light::{Point, Tracer};
use scene::{Light, Scene, Target};
use serde_json::{json, Value};
use std::{
    collections::BTreeSet,
    path::Path,
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        Mutex,
    },
    time::Instant,
};

/// Texels a thread takes at a time.
const PORTION: usize = 64;

/// Where each target is, on images that are the same for every layer.
pub struct Places {
    /// Width and height of the images.
    pub pages: Vec<(u32, u32)>,
    /// Image and place of each target.
    pub rects: Vec<(usize, Rect)>,
}

pub struct Baked {
    /// By layer and page.
    pub images: Vec<Vec<Vec<Vec3>>>,
    /// Texels of each target with light of their own, and those inside of something, which got
    /// that of their neighbours.
    pub texels: Vec<[usize; 2]>,
    pub rays: u64,
}

/// What a bake uses besides what it bakes.
pub struct Run<'a> {
    pub threads: usize,
    /// Folder that keeps the light of each layer, by all that it depends on.
    pub cache: Option<&'a Path>,
    /// Hears how many texels of how many are done, from any thread. The bake ends when it says
    /// `false`.
    pub progress: &'a (dyn Fn(usize, usize) -> bool + Sync),
}

/// A texel of a target and what it shows.
struct Work {
    target: usize,
    pixel: usize,
    triangle: u32,
    point: Point,
}

/// Places a texel looks for a lamp from, across and down: the edges of shadows are smooth.
const VIEWS: usize = 4;

/// The triangle each texel of a rectangle shows, or none of them.
struct Shown(Vec<u32>);

impl Shown {
    fn of(work: &[Work], places: &Places) -> Vec<Self> {
        let mut all: Vec<_> = (places.rects.iter())
            .map(|(_, r)| Self(vec![u32::MAX; (r.width * r.height) as usize]))
            .collect();
        for w in work {
            let (x, y, rect) = w.place(places);
            all[w.target].0[(y * rect.width + x) as usize] = w.triangle;
        }
        all
    }
}

impl Work {
    /// Column and row in the rectangle of its target.
    fn place<'a>(&self, places: &'a Places) -> (u32, u32, &'a Rect) {
        let (page, rect) = &places.rects[self.target];
        let (pixel, width) = (self.pixel as u32, places.pages[*page].0);
        (pixel % width - rect.x, pixel / width - rect.y, rect)
    }

    /// Places all over the texel. Where it reaches over the edge of the surface, those on the edge:
    /// a wall may begin there.
    fn views(&self, target: &Target, places: &Places, shown: &Shown) -> [Vec3; VIEWS * VIEWS] {
        let (x, y, rect) = self.place(places);
        let mut near = [self.triangle; 9];
        for (i, near) in near.iter_mut().enumerate().skip(1) {
            // The middle one is its own.
            let i = if i <= 4 { i as u32 - 1 } else { i as u32 };
            let (x, y) = (x + i % 3, y + i / 3);
            if (1..=rect.width).contains(&x) && (1..=rect.height).contains(&y) {
                *near = shown.0[((y - 1) * rect.width + x - 1) as usize];
            }
        }
        let at = |triangle: u32, weights: [f32; 3]| {
            let (corners, normals) = (
                &target.corners[triangle as usize],
                &target.normals[triangle as usize],
            );
            let side = normals[0] + normals[1] + normals[2];
            Point::new(corners, normals, off_the_edge(corners, weights), side).at
        };
        let weights = |triangle: u32, at: Vec2| {
            let [a, b, c] = target.uv[triangle as usize].map(|uv| rect.texels(uv));
            let (e1, e2, to) = (b - a, c - a, at - a);
            let area = e1.perp_dot(e2);
            let (v, w) = (to.perp_dot(e2) / area, e1.perp_dot(to) / area);
            [1.0 - v - w, v, w]
        };
        std::array::from_fn(|i| {
            let part = |i: usize| (i as f32 + 0.5) / VIEWS as f32;
            let to = Vec2::new(x as f32 + part(i % VIEWS), y as f32 + part(i / VIEWS));
            for &triangle in near.iter().filter(|t| **t != u32::MAX) {
                let weights = weights(triangle, to);
                if weights.iter().all(|w| *w >= -1.0e-4) {
                    return at(triangle, weights);
                }
            }
            let inside = weights(self.triangle, to).map(|w| w.max(0.0));
            let sum: f32 = inside.iter().sum();
            if !sum.is_finite() || sum <= 0.0 {
                return self.point.at;
            }
            at(self.triangle, inside.map(|w| w / sum))
        })
    }
}

/// Finds a place for all targets.
pub fn arrange(targets: &[Target], job: &Job) -> Result<Places> {
    let sizes: Vec<_> = (targets.iter())
        .map(|t| atlas::size(t, job.texels_per_meter))
        .collect::<Result<_>>()?;
    let pages = atlas::pack(&sizes);
    let mut rects = vec![None; targets.len()];
    for (page, content) in pages.iter().enumerate() {
        for &(i, rect) in &content.items {
            rects[i] = Some((page, rect));
        }
    }
    let pages: Vec<_> = pages.iter().map(|p| (p.width, p.height)).collect();
    let texels: u64 = pages.iter().map(|(w, h)| u64::from(w * h)).sum();
    let texels = texels * job.layers.len() as u64;
    ensure!(
        texels <= MAX_LIGHTMAP_TEXELS,
        "the maps would have {texels} texels together, more than {MAX_LIGHTMAP_TEXELS}: lower texels_per_meter, or let equal meshes share their light"
    );
    Ok(Places {
        pages,
        rects: rects.into_iter().flatten().collect(),
    })
}

/// A bit off the edge of the triangle: a point exactly in a corner of a room would be in the wall.
fn off_the_edge(corners: &[Vec3; 3], [a, b, c]: [f32; 3]) -> [f32; 3] {
    let at = corners[0] * a + corners[1] * b + corners[2] * c;
    let middle = (corners[0] + corners[1] + corners[2]) / 3.0;
    let part = (2.0e-3 / at.distance(middle).max(1.0e-6)).min(0.1);
    [a, b, c].map(|w| w + (1.0 / 3.0 - w) * part)
}

fn work(targets: &[Target], places: &Places) -> Result<Vec<Work>> {
    let mut work = vec![];
    for (i, (target, (page, rect))) in targets.iter().zip(&places.rects).enumerate() {
        let width = places.pages[*page].0;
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
                triangle: texel.triangle,
                point: Point::new(corners, normals, weights, side),
            });
        }
    }
    Ok(work)
}

/// Bakes the light of each layer.
pub fn bake(
    scene: &Scene,
    targets: &[Target],
    places: &Places,
    layers: &[&Light],
    job: &Job,
    run: &Run,
) -> Result<Baked> {
    ensure!(layers.len() <= MAX_LIGHTMAP_LAYERS, "too many layers");
    let work = work(targets, places)?;
    let tracer = Tracer {
        scene,
        layers,
        samples: job.samples,
        bounces: job.bounces,
    };
    let direct = layers.iter().any(|l| l.direct);
    let shown = if direct {
        Shown::of(&work, places)
    } else {
        vec![]
    };
    let (next, done) = (AtomicUsize::new(0), AtomicUsize::new(0));
    // By texel and layer.
    let blank = vec![None; work.len() * layers.len()];
    let results = Mutex::new((blank, 0u64));
    let ended = AtomicBool::new(false);
    std::thread::scope(|scope| {
        for _ in 0..run.threads.max(1) {
            scope.spawn(|| {
                while !ended.load(Ordering::Relaxed) {
                    let from = next.fetch_add(PORTION, Ordering::Relaxed);
                    let Some(rest) = work.get(from..).filter(|w| !w.is_empty()) else {
                        return;
                    };
                    let portion = &rest[..rest.len().min(PORTION)];
                    let mut rays = 0;
                    let lit: Vec<_> = (portion.iter().zip(from as u64..))
                        .flat_map(|(w, i)| {
                            let views = if direct {
                                &w.views(&targets[w.target], places, &shown[w.target])[..]
                            } else {
                                &[]
                            };
                            let lits = tracer.at(&w.point, views, i, &mut rays);
                            (0..layers.len()).map(move |layer| lits.map(|l| l[layer]))
                        })
                        .collect();
                    {
                        let mut results = results.lock().unwrap_or_else(|e| e.into_inner());
                        let at = from * layers.len();
                        results.0[at..at + lit.len()].copy_from_slice(&lit);
                        results.1 += rays;
                    }
                    let count = done.fetch_add(portion.len(), Ordering::Relaxed) + portion.len();
                    if !(run.progress)(count, work.len()) {
                        ended.store(true, Ordering::Relaxed);
                    }
                }
            });
        }
    });
    ensure!(!ended.into_inner(), "the bake was ended");
    let (lit, rays) = results.into_inner().unwrap_or_else(|e| e.into_inner());

    let mut texels = vec![[0; 2]; targets.len()];
    for (w, lits) in work.iter().zip(lit.chunks_exact(layers.len())) {
        texels[w.target][usize::from(lits[0].is_none())] += 1;
    }
    let mut images = vec![];
    for layer in 0..layers.len() {
        let mut pages = vec![];
        for (page, &(width, height)) in places.pages.iter().enumerate() {
            let own = (work
                .iter()
                .zip(lit.iter().skip(layer).step_by(layers.len())))
            .filter(|(w, _)| places.rects[w.target].0 == page)
            .filter_map(|(w, lit)| Some((w, lit.as_ref()?)));
            let mut pixels = vec![Vec3::ZERO; (width * height) as usize];
            let mut valid = vec![false; pixels.len()];
            if job.denoise {
                let mut shown = vec![None; pixels.len()];
                for (w, lit) in own.clone() {
                    shown[w.pixel] = Some(denoise::Texel {
                        light: lit.around,
                        variance: lit.variance,
                        at: w.point.at,
                        normal: w.point.normal,
                    });
                }
                let apart = 1.0 / job.texels_per_meter;
                pixels = denoise::denoise(&shown, width, height, apart, run.threads)?;
            } else {
                for (w, lit) in own.clone() {
                    pixels[w.pixel] = lit.around;
                }
            }
            for (w, lit) in own {
                pixels[w.pixel] += lit.straight;
                valid[w.pixel] = true;
            }
            for (_, rect) in places.rects.iter().filter(|(p, _)| *p == page) {
                spread(&mut pixels, &mut valid, width, rect)?;
            }
            pages.push(pixels);
        }
        images.push(pages);
    }
    Ok(Baked {
        images,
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

/// What is seen but gets no light from the maps: lamps that are baked are off for it.
fn shown_without_light(
    runtime: &WorldRuntime,
    frame: &RenderFrame,
    targets: &[Target],
) -> Vec<String> {
    let compiled = &runtime.state().compiled;
    let baked: BTreeSet<&String> = (targets.iter())
        .flat_map(|t| std::iter::once(&t.id).chain(&t.shared))
        .collect();
    let cubes = (compiled.entities.iter().zip(&compiled.enabled))
        .filter(|(e, on)| **on && e.mesh.as_ref().is_some_and(|m| !m.parts.is_empty()))
        .map(|(e, _)| &e.id);
    let seen: BTreeSet<&String> = frame.meshes.iter().map(|m| &m.id).chain(cubes).collect();
    seen.difference(&baked).map(|id| id.to_string()).collect()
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
    run: &Run,
) -> Result<Value> {
    let started = Instant::now();
    if let Some(cache) = run.cache {
        let whole = |p: &Path| std::path::absolute(p).with_context(|| p.display().to_string());
        ensure!(
            !whole(cache)?.starts_with(whole(pack)?) && !whole(cache)?.starts_with(whole(out)?),
            "the cache must not be inside of a package, or it becomes a part of it"
        );
    }
    let output = output::Output::prepare(pack, out)?;
    let package = ContentPackage::load(pack, &registry.authoring)?;
    let runtime = WorldRuntime::new(package.world, 1, registry.clone())?;
    let frame = runtime.render_frame_of_all();
    ensure!(
        axiom_runtime::lighting::pack(&frame).authored,
        "the world does not author its lighting (a directional light or render.environment), so it shows no lightmaps"
    );
    let (scene, targets, models) = scene::build(&runtime, &frame, job)?;
    let lights: Vec<_> = (job.layers.iter())
        .map(|layer| Light::of(&frame, layer).with_context(|| format!("layer '{}'", layer.map)))
        .collect::<Result<_>>()?;
    let places = arrange(&targets, job)?;
    let plan = output::Plan {
        layers: &job.layers,
        lights: &lights,
        targets: &targets,
        places: &places,
        models: &models,
    };
    output.check(&plan)?;
    let read = started.elapsed();
    let mut dark = vec![];
    if job.layers.iter().any(|l| l.direct) {
        dark = shown_without_light(&runtime, &frame, &targets);
    }

    let cache = (run.cache)
        .map(|folder| cache::Cache::new(folder, &scene, &targets, &places, job))
        .transpose()?;
    let known: Vec<Option<cache::Entry>> = (lights.iter())
        .map(|light| cache.as_ref()?.read(light))
        .collect();
    let mut rays = 0;
    let missing: Vec<&Light> = (lights.iter().zip(&known))
        .filter_map(|(light, known)| known.is_none().then_some(light))
        .collect();
    let mut texels = known.iter().flatten().map(|k| k.texels.clone()).next();
    let mut fresh = vec![];
    if !missing.is_empty() {
        let baked = bake(&scene, &targets, &places, &missing, job, run)?;
        if let Some(cache) = &cache {
            for (light, pages) in missing.iter().zip(&baked.images) {
                cache.write(light, pages, &baked.texels)?;
            }
        }
        (rays, texels, fresh) = (baked.rays, Some(baked.texels), baked.images);
    }
    let cached: Vec<&str> = (job.layers.iter().zip(&known))
        .filter_map(|(layer, known)| known.as_ref().map(|_| layer.map.as_str()))
        .collect();
    let mut fresh = fresh.into_iter();
    let images: Vec<_> = (known.into_iter())
        .filter_map(|known| known.map(|k| k.pages).or_else(|| fresh.next()))
        .collect();
    let maps = output.write(&plan, &images, registry)?;
    let shown: Vec<_> = (targets
        .iter()
        .zip(&places.rects)
        .zip(texels.iter().flatten()))
    .map(|((t, (page, r)), [own, inside])| {
        json!({"id": t.id, "shared": t.shared, "page": page + 1,
                "rect": [r.x, r.y, r.width, r.height], "texels": own + inside, "inside": inside})
    })
    .collect();
    let lights: Vec<_> = (job.layers.iter().zip(&lights))
        .map(|(layer, light)| json!({"map": layer.map, "lights": light.ids}))
        .collect();
    Ok(json!({
        "out": out,
        "maps": maps,
        "targets": shown,
        "models": models.iter().map(|m| output.inside(m)).collect::<Result<Vec<_>>>()?,
        "layers": lights,
        "without_light": {"count": dark.len(), "first": dark.iter().take(16).collect::<Vec<_>>()},
        "triangles": scene.corners.len(),
        "cached": cached,
        "rays": rays,
        "threads": run.threads,
        "seconds": {"read": read.as_secs_f32(), "all": started.elapsed().as_secs_f32()},
    }))
}
