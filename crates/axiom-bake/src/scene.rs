//! The world as the tracer sees it: triangles, what they are painted with, lamps and the sky.
//! Taken from what the engine would draw, so that both agree on where everything is.
use crate::{
    bvh::Bvh,
    job::{select, Job, Layer},
    model::{self, Layout, Model},
};
use anyhow::{bail, ensure, Context, Result};
use axiom_animation::{AlphaMode, Asset, Material, Texture};
use axiom_core::{light::Sky, LightKind};
use axiom_runtime::{
    lighting::{pack, GpuLocalLight, SkyParams},
    presentation::{Instance, MeshFrame, RenderFrame},
    WorldRuntime,
};
use glam::{Mat4, Vec2, Vec3};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Paint {
    /// Share of the light that comes back.
    pub albedo: Vec3,
    /// Its back is seen too.
    pub double_sided: bool,
}

/// What stops light and throws it back.
pub struct Scene {
    pub corners: Vec<[Vec3; 3]>,
    pub normals: Vec<[Vec3; 3]>,
    pub paint_of: Vec<u32>,
    pub paints: Vec<Paint>,
    pub bvh: Bvh,
}

/// A mesh that gets light baked.
pub struct Target {
    pub id: String,
    pub corners: Vec<[Vec3; 3]>,
    pub normals: Vec<[Vec3; 3]>,
    /// TEXCOORD_1.
    pub uv: Vec<[Vec2; 3]>,
}

pub enum Lamp {
    Local(Box<GpuLocalLight>),
    /// Toward it, and its color.
    Sun(Vec3, Vec3),
}

/// The light of one layer.
pub struct Light {
    pub lamps: Vec<Lamp>,
    pub environment: Option<Environment>,
    /// IDs of the lamps, in their order.
    pub ids: Vec<String>,
}

fn corner_normals(model: Mat4, n: [Vec3; 3], face: Vec3) -> [Vec3; 3] {
    let inverse = model.inverse().transpose();
    let turn = if inverse.is_finite() { inverse } else { model };
    n.map(|n| turn.transform_vector3(n).try_normalize().unwrap_or(face))
}

/// Triangles in the world. A mirrored one is turned round: its front stays its front.
fn place(model: Mat4, corners: [Vec3; 3]) -> ([Vec3; 3], bool) {
    let [a, b, c] = corners.map(|p| model.transform_point3(p));
    let mirrored = model.determinant() < 0.0;
    (if mirrored { [a, c, b] } else { [a, b, c] }, mirrored)
}

fn swap<T: Copy>([a, b, c]: [T; 3], mirrored: bool) -> [T; 3] {
    if mirrored {
        [a, c, b]
    } else {
        [a, b, c]
    }
}

#[derive(Default)]
struct Builder {
    corners: Vec<[Vec3; 3]>,
    normals: Vec<[Vec3; 3]>,
    paint_of: Vec<u32>,
    paints: Vec<Paint>,
}

impl Builder {
    fn paint(&mut self, paint: Paint) -> u32 {
        self.paints.push(paint);
        self.paints.len() as u32 - 1
    }

    fn triangle(&mut self, model: Mat4, corners: [Vec3; 3], normals: [Vec3; 3], paint: u32) {
        let (corners, mirrored) = place(model, corners);
        self.normals.push(swap(
            corner_normals(model, normals, face(&corners)),
            mirrored,
        ));
        self.corners.push(corners);
        self.paint_of.push(paint);
    }

    /// One part of a `render.mesh`: a cube of 1 m.
    fn cube(&mut self, cube: &Instance) {
        let [r, g, b, _] = cube.color;
        let metallic = if cube.material[3] > 0.5 {
            cube.material[2]
        } else {
            0.0
        };
        let paint = self.paint(Paint {
            albedo: albedo(Vec3::new(r, g, b), metallic),
            double_sided: false,
        });
        let model = Mat4::from_cols_array_2d(&cube.model);
        for axis in 0..3 {
            for side in [-1.0, 1.0] {
                let mut n = Vec3::ZERO;
                n[axis] = side;
                let mut u = Vec3::ZERO;
                u[(axis + 1) % 3] = 0.5;
                let v = n.cross(u);
                let m = n * 0.5;
                let square = [m - u - v, m + u - v, m + u + v, m - u + v];
                for [a, b, c] in [[0, 1, 2], [0, 2, 3]] {
                    self.triangle(model, [square[a], square[b], square[c]], [n; 3], paint);
                }
            }
        }
    }

    fn mesh(&mut self, mesh: &MeshFrame) {
        for (i, material) in shown(mesh) {
            // Light goes through what is blended.
            if material.alpha == AlphaMode::Blend {
                continue;
            }
            let own = &material.pbr;
            let metallic = match mesh.surface {
                Some(surface) => surface.metallic,
                None if own.has_pbr_factors => own.metallic_factor,
                None => 0.0,
            };
            let paint = self.paint(Paint {
                albedo: albedo(base_color(&mesh.asset, material), metallic),
                double_sided: material.double_sided,
            });
            for t in triangles(&mesh.asset, i) {
                let v = t.map(|v| mesh.vertices[v]);
                self.triangle(
                    mesh.model,
                    v.map(|v| v.position),
                    v.map(|v| v.normal),
                    paint,
                );
            }
        }
    }

    fn build(self) -> Result<Scene> {
        Ok(Scene {
            bvh: Bvh::new(&self.corners)?,
            corners: self.corners,
            normals: self.normals,
            paint_of: self.paint_of,
            paints: self.paints,
        })
    }
}

/// The unit normal of the front of a triangle, up when it has no area.
pub fn face([a, b, c]: &[Vec3; 3]) -> Vec3 {
    (*b - *a).cross(*c - *a).try_normalize().unwrap_or(Vec3::Y)
}

fn albedo(color: Vec3, metallic: f32) -> Vec3 {
    (color * (1.0 - metallic)).clamp(Vec3::ZERO, Vec3::ONE)
}

/// The parts of a mesh that are not hidden.
pub fn shown(mesh: &MeshFrame) -> impl Iterator<Item = (usize, &Material)> {
    let hidden = |i: usize| i < 256 && (mesh.hidden[i / 64] >> (i % 64)) & 1 == 1;
    (mesh.asset.materials.iter().enumerate()).filter(move |(i, _)| !hidden(*i))
}

/// Vertices of the triangles of one material.
fn triangles(asset: &Asset, material: usize) -> impl Iterator<Item = [usize; 3]> + '_ {
    let m = &asset.materials[material];
    let part = &asset.indices[m.first_index as usize..][..m.index_count as usize];
    part.as_chunks::<3>()
        .0
        .iter()
        .map(|t| t.map(|i| i as usize))
}

/// The color of a material: that of its texture on the average.
fn base_color(asset: &Asset, material: &Material) -> Vec3 {
    let [r, g, b, _] = material.color;
    let texture = material.texture.and_then(|t| asset.textures.get(t));
    Vec3::new(r, g, b) * texture.map_or(Vec3::ONE, average)
}

/// The mean of the pixels as light (they are sRGB), those that can be seen at all.
fn average(texture: &Texture) -> Vec3 {
    let linear: Vec<f64> = (0..256)
        .map(|v| {
            let v = f64::from(v) / 255.0;
            if v <= 0.04045 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        })
        .collect();
    let (mut sum, mut count) = ([0.0; 3], 0.0);
    for p in texture.rgba.as_chunks::<4>().0.iter().filter(|p| p[3] > 0) {
        for (sum, &v) in sum.iter_mut().zip(p) {
            *sum += linear[usize::from(v)];
        }
        count += 1.0;
    }
    if count == 0.0 {
        return Vec3::ONE;
    }
    Vec3::from_array(sum.map(|v| (v / count) as f32))
}

/// `layout`: its TEXCOORD_1 when the model has none.
fn target(mesh: &MeshFrame, layout: Option<&Layout>) -> Result<Target> {
    let mut target = Target {
        id: mesh.id.clone(),
        corners: vec![],
        normals: vec![],
        uv: vec![],
    };
    for (i, material) in shown(mesh) {
        let first = material.first_index as usize / 3;
        for (k, t) in triangles(&mesh.asset, i).enumerate() {
            let v = t.map(|v| mesh.vertices[v]);
            let (corners, mirrored) = place(mesh.model, v.map(|v| v.position));
            let normals = corner_normals(mesh.model, v.map(|v| v.normal), face(&corners));
            target.normals.push(swap(normals, mirrored));
            let uv = layout.map_or(v.map(|v| v.uv1), |l| l[first + k]);
            target.uv.push(swap(uv, mirrored));
            target.corners.push(corners);
        }
    }
    ensure!(!target.corners.is_empty(), "{}: nothing to light", mesh.id);
    Ok(target)
}

/// What moves cannot leave its shadow in a lightmap.
fn moves(entity: &axiom_core::CompiledEntity) -> bool {
    entity.body.is_some() || entity.components.contains_key("animation.player")
}

/// What stands in the way of the light, what gets it, and models that need a TEXCOORD_1 for it.
pub fn build(
    runtime: &WorldRuntime,
    frame: &RenderFrame,
    job: &Job,
) -> Result<(Scene, Vec<Target>, Vec<Model>)> {
    let state = runtime.state();
    let entities = &state.compiled.entities;
    let on = || {
        let enabled = &state.compiled.enabled;
        entities.iter().enumerate().filter(|(i, _)| enabled[*i])
    };
    let left_out = select("exclude", &job.exclude, on().map(|(_, e)| e.id.as_str()))?;
    let stays = |e: &axiom_core::CompiledEntity| !moves(e) && !left_out.contains(&e.id.as_str());

    let mut builder = Builder::default();
    let matrices = state.matrices();
    for (i, entity) in on().filter(|(_, e)| stays(e)) {
        for part in entity.mesh.iter().flat_map(|m| &m.parts) {
            let mut cube = Instance::part(matrices[i], part);
            [cube.material[2], cube.material[3]] =
                axiom_runtime::presentation::surface_params(entity.surface);
            builder.cube(&cube);
        }
    }
    let entity = |id: &str| Some(&entities[*state.compiled.indices.get(id)?]);
    let meshes: Vec<&MeshFrame> = (frame.meshes.iter())
        .filter(|m| entity(&m.id).is_some_and(stays))
        .collect();
    for mesh in meshes.iter().filter(|m| m.cast_shadow) {
        builder.mesh(mesh);
    }

    let ids = meshes.iter().filter(|m| m.shown).map(|m| m.id.as_str());
    let wanted = select("target", &job.targets, ids).with_context(|| {
        "targets are entities with render.static_mesh or render.geometry that do not move"
    })?;
    let wanted: Vec<&MeshFrame> = (meshes.into_iter())
        .filter(|m| wanted.contains(&m.id.as_str()))
        .collect();
    let (layouts, models) = model::layouts(runtime, &wanted, job.texels_per_meter)?;
    let targets = (wanted.iter())
        .map(|m| target(m, layouts.get(&m.id)))
        .collect::<Result<_>>()?;
    Ok((builder.build()?, targets, models))
}

impl Light {
    pub fn of(frame: &RenderFrame, layer: &Layer) -> Result<Self> {
        let all = frame.scene_lights.iter();
        let ids = select("light", &layer.lights, all.clone().map(|l| l.id.as_str()))
            .context("lights are entities with a render.light that is on")?;
        let lamps = all
            .filter(|l| ids.contains(&l.id.as_str()))
            .map(|l| {
                if l.light.kind == LightKind::Directional {
                    let color = Vec3::from_array(l.light.color) * l.light.intensity;
                    return Lamp::Sun(-l.direction, color);
                }
                Lamp::Local(Box::new(GpuLocalLight::of(l)))
            })
            .collect();
        let environment = layer
            .environment
            .then(|| Environment::of(frame))
            .transpose()?;
        Ok(Self {
            lamps,
            environment,
            ids: ids.into_iter().map(String::from).collect(),
        })
    }
}

/// The ambient light, as something that shines in from all around and can be kept out.
pub struct Environment {
    /// Up, level and down.
    trilight: [Vec3; 3],
    /// `ambient: sky`: the sky and how strong it is.
    sky: Option<(SkyParams, f32)>,
    /// How much of a cosine-weighted look around a normal goes up, by the height of the normal
    /// from -1 to 1: the mean of `max(direction.y, 0)`.
    upward: Vec<f32>,
}

impl Environment {
    const STEPS: usize = 64;

    fn of(frame: &RenderFrame) -> Result<Self> {
        let environment = &frame.environment;
        if matches!(environment.sky, Some(Sky::Equirectangular { .. })) {
            bail!("the light of a sky picture (render.environment sky equirectangular) cannot be baked yet");
        }
        let lighting = pack(frame);
        let [up, level, down] = lighting.ambient.map(|[r, g, b, _]| Vec3::new(r, g, b));
        Ok(Self::new(
            [up, level, down],
            environment.sky_ambient().map(|k| (lighting.sky, k)),
        ))
    }

    fn new(trilight: [Vec3; 3], sky: Option<(SkyParams, f32)>) -> Self {
        let upward = (0..=Self::STEPS)
            .map(|i| {
                let y = i as f32 / Self::STEPS as f32 * 2.0 - 1.0;
                let normal = Vec3::new((1.0 - y * y).max(0.0).sqrt(), y, 0.0);
                let (rings, turns) = (32, 64);
                let mut sum = 0.0;
                for ring in 0..rings {
                    for turn in 0..turns {
                        let u = (ring as f32 + 0.5) / rings as f32;
                        let v = (turn as f32 + 0.5) / turns as f32;
                        sum += crate::light::around(normal, Vec2::new(u, v)).y.max(0.0);
                    }
                }
                sum / (rings * turns) as f32
            })
            .collect();
        Self {
            trilight,
            sky,
            upward,
        }
    }

    /// What a surface with the unit normal `n` gets from the direction `d`. The mean over all
    /// directions is the ambient light of the engine, so that a place in the open looks the same
    /// with and without a lightmap.
    pub fn from(&self, n: Vec3, d: Vec3) -> Vec3 {
        if let Some((sky, strength)) = &self.sky {
            return Vec3::from_array(sky.radiance(d, false)) * *strength;
        }
        let [up, level, down] = self.trilight;
        let mix = |high: f32, low: f32| up * high + down * low + level * (1.0 - high - low);
        let y = n.y.clamp(-1.0, 1.0);
        let at = (y + 1.0) * 0.5 * Self::STEPS as f32;
        let i = (at as usize).min(Self::STEPS - 1);
        let high = self.upward[i] + (self.upward[i + 1] - self.upward[i]) * (at - i as f32);
        // The mean height of the directions is 2/3 of that of the normal.
        let mean = mix(high, (high - y * 2.0 / 3.0).max(0.0));
        let ambient = mix(y.max(0.0), (-y).max(0.0));
        let here = mix(d.y.max(0.0), (-d.y).max(0.0));
        let share = here / mean.max(Vec3::splat(1e-6));
        ambient * share
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn in_the_open_the_environment_is_the_ambient_light() {
        let trilight = [
            Vec3::new(1.0, 0.5, 0.0),
            Vec3::new(0.2, 0.5, 0.4),
            Vec3::new(0.0, 0.5, 0.1),
        ];
        let environment = Environment::new(trilight, None);
        for y in [-1.0, -0.63, 0.0, 0.31, 1.0f32] {
            let n = Vec3::new(0.0, y, (1.0 - y * y).sqrt());
            let mut sum = Vec3::ZERO;
            let count = 40_000;
            for i in 0..count {
                let uv = Vec2::new(
                    (i as f32 + 0.5) / count as f32,
                    (i as f32 * 0.618_034) % 1.0,
                );
                sum += environment.from(n, crate::light::around(n, uv));
            }
            let level = trilight[1];
            let end = if y > 0.0 { trilight[0] } else { trilight[2] };
            let ambient = level + (end - level) * y.abs();
            let mean = sum / count as f32;
            assert!(
                (mean - ambient).abs().max_element() < 4e-3,
                "{y}: {mean} {ambient}"
            );
        }
        // From above more than from below.
        let up = environment.from(Vec3::Z, Vec3::Y);
        assert!(
            up.x > environment.from(Vec3::Z, Vec3::NEG_Y).x + 0.5,
            "{up}"
        );
    }

    #[test]
    fn a_cube_is_closed_and_faces_outward() {
        for model in [
            Mat4::from_scale(Vec3::new(2.0, 1.0, 3.0)),
            Mat4::from_scale(Vec3::new(-2.0, 1.0, 3.0)),
        ] {
            let mut builder = Builder::default();
            builder.cube(&Instance::new(model, [0.5; 3], 0.0, false));
            assert_eq!(builder.corners.len(), 12);
            let mut volume = 0.0;
            for (corners, normals) in builder.corners.iter().zip(&builder.normals) {
                let [a, b, c] = *corners;
                volume += a.dot(b.cross(c)) / 6.0;
                assert!(face(corners).distance(normals[0]) < 1e-5);
            }
            assert!((volume - 6.0).abs() < 1e-4, "{volume}");
        }
    }

    #[test]
    fn a_texture_counts_as_its_mean_light() {
        let texture = Texture::new(3, 1, vec![255, 0, 188, 255, 255, 0, 188, 255, 9, 9, 9, 0]);
        let mean = average(&texture);
        assert_eq!((mean.x, mean.y), (1.0, 0.0));
        assert!((mean.z - 0.503).abs() < 0.002, "{mean}");
        assert_eq!(average(&Texture::new(1, 1, vec![0; 4])), Vec3::ONE);
    }
}
