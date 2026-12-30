//! How much light a point gets: rays from it into the scene, thrown back from surface to surface.
//! In the units of the engine: a lamp gives `color * intensity * GpuLocalLight::sample`, and a
//! surface gives back that times its color (no 1/pi).
use crate::scene::{face, Lamp, Light, Scene};
use axiom_core::lightmap::MAX_LIGHTMAP_LAYERS;
use glam::{Vec2, Vec3};

/// Farther than anything.
const FAR: f32 = 1.0e6;

/// A direction around `normal`, those close to it more often (by the cosine), from two numbers
/// 0..1.
pub fn around(normal: Vec3, uv: Vec2) -> Vec3 {
    let (sin, cos) = (uv.y * std::f32::consts::TAU).sin_cos();
    let out = uv.x.clamp(0.0, 1.0).sqrt();
    let (x, y) = normal.any_orthonormal_pair();
    let up = (1.0 - uv.x).max(0.0).sqrt();
    (x * (cos * out) + y * (sin * out) + normal * up).normalize()
}

/// Random numbers that depend on nothing but the seed.
struct Random(u64);

impl Random {
    fn new(texel: u64, sample: u64) -> Self {
        let mut random = Self(texel.wrapping_mul(0x9e37_79b9_7f4a_7c15) ^ (sample << 40));
        random.next();
        random
    }
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }
    fn unit(&mut self) -> f32 {
        (self.next() >> 40) as f32 / (1u64 << 24) as f32
    }
    fn pair(&mut self) -> Vec2 {
        Vec2::new(self.unit(), self.unit())
    }
}

/// A place on a surface: where rays start, and the normals of the triangle and of the shading.
#[derive(Clone, Copy, Debug)]
pub struct Point {
    pub at: Vec3,
    pub face: Vec3,
    pub normal: Vec3,
}

impl Point {
    /// `side` says on which side of the surface it is.
    pub fn new(corners: &[Vec3; 3], normals: &[Vec3; 3], weights: [f32; 3], side: Vec3) -> Self {
        let sum = |v: &[Vec3; 3]| v[0] * weights[0] + v[1] * weights[1] + v[2] * weights[2];
        let face = face(corners);
        let face = if face.dot(side) < 0.0 { -face } else { face };
        let normal = sum(normals).try_normalize().unwrap_or(face);
        let normal = if normal.dot(side) < 0.0 {
            -normal
        } else {
            normal
        };
        let at = sum(corners);
        // Off the surface, more so far from the origin, where positions are coarse.
        let off = 2.0e-4 + at.abs().max_element() * 2.0e-6;
        Self {
            at: at + face * off,
            face,
            normal,
        }
    }

    /// Smooth normals lean: directions into the surface go out of it instead.
    fn direction(&self, uv: Vec2) -> Vec3 {
        let d = around(self.normal, uv);
        d - self.face * (d.dot(self.face) * 2.0).min(0.0)
    }
}

/// The light of a place in one layer.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Lit {
    /// Straight from the lamps, when the layer has that: exact.
    pub straight: Vec3,
    /// By way of other surfaces and from the environment: the mean of the rays.
    pub around: Vec3,
    /// How far off that mean may be, squared.
    pub variance: Vec3,
}

/// The light of each layer.
pub type Lits = [Lit; MAX_LIGHTMAP_LAYERS];

pub struct Tracer<'a> {
    pub scene: &'a Scene,
    /// At most as many as in [`Lits`]. The rays do not depend on them: a layer is the same whatever
    /// others are baked with it.
    pub layers: &'a [&'a Light],
    pub samples: u32,
    pub bounces: u32,
}

impl Tracer<'_> {
    /// What comes straight from the lamps of a layer: as at `p`, by the share of the `views` that
    /// see the lamp.
    fn lamps(&self, light: &Light, p: &Point, views: &[Vec3], rays: &mut u64) -> Vec3 {
        let mut sum = Vec3::ZERO;
        for lamp in &light.lamps {
            let (toward, part, size) = match lamp {
                Lamp::Sun(toward, color) => {
                    (*toward, *color * p.normal.dot(*toward).max(0.0), None)
                }
                Lamp::Local(lamp) => {
                    let (toward, amount) = lamp.sample(p.at, p.normal);
                    let [r, g, b, strength] = lamp.color_intensity;
                    // What is as close to the lamp as it is large is the lamp itself.
                    let size = lamp.axis[3].max(1.0e-3);
                    (toward, Vec3::new(r, g, b) * (strength * amount), Some(size))
                }
            };
            if part == Vec3::ZERO {
                continue;
            }
            *rays += views.len() as u64;
            let sees = |from: &&Vec3| {
                let (toward, until) = match size {
                    None => (toward, FAR),
                    Some(size) => {
                        let toward = p.at + toward - **from;
                        (toward, 1.0 - size / toward.length().max(size))
                    }
                };
                let blocks = |hit: &_| self.scene.solid(hit);
                !self.scene.bvh.any(**from, toward, 0.0, until, blocks)
            };
            sum += part * (views.iter().filter(sees).count() as f32 / views.len() as f32);
        }
        sum
    }

    /// The light at `p`, the `texel`th place asked for, or `None` when it is inside of something:
    /// most of what is around it shows its back.
    pub fn at(&self, p: &Point, views: &[Vec3], texel: u64, rays: &mut u64) -> Option<Lits> {
        let mut inside = 0;
        // Of the rays and of their squares.
        let mut sums = [[Vec3::ZERO; 2]; MAX_LIGHTMAP_LAYERS];
        let turn = Random::new(texel, 0).pair();
        for sample in 0..self.samples {
            let mut random = Random::new(texel, u64::from(sample) + 1);
            // The first directions are spread evenly.
            let step = f64::from(sample) + 0.5;
            let even = Vec2::new(
                ((step * 0.754_877_666_246_692_7 + f64::from(turn.x)) % 1.0) as f32,
                ((step * 0.569_840_290_998_053_3 + f64::from(turn.y)) % 1.0) as f32,
            );
            let mut from = *p;
            let mut uv = even;
            let mut left = Vec3::ONE;
            let mut found = [Vec3::ZERO; MAX_LIGHTMAP_LAYERS];
            for bounce in 0..=self.bounces {
                let direction = from.direction(uv);
                *rays += 1;
                let hit =
                    (self.scene.bvh).closest(from.at, direction, 0.0, FAR, |h| self.scene.solid(h));
                let Some(hit) = hit else {
                    for (sum, light) in found.iter_mut().zip(self.layers) {
                        if let Some(environment) = &light.environment {
                            *sum += left * environment.from(from.normal, direction);
                        }
                    }
                    break;
                };
                let i = hit.triangle as usize;
                let paint = &self.scene.paints[self.scene.paint_of[i] as usize];
                if hit.back && !paint.double_sided {
                    inside += u32::from(bounce == 0);
                    break;
                }
                if bounce == self.bounces {
                    break;
                }
                let weights = [1.0 - hit.u - hit.v, hit.u, hit.v];
                let (corners, normals) = (&self.scene.corners[i], &self.scene.normals[i]);
                from = Point::new(corners, normals, weights, -direction);
                left *= self.scene.color(&hit);
                if left == Vec3::ZERO {
                    break;
                }
                for (sum, light) in found.iter_mut().zip(self.layers) {
                    *sum += left * self.lamps(light, &from, &[from.at], rays);
                }
                uv = random.pair();
            }
            for ([sum, squares], found) in sums.iter_mut().zip(found) {
                *sum += found;
                *squares += found * found;
            }
        }
        if inside * 2 > self.samples {
            return None;
        }
        let count = self.samples as f32;
        let mut lits = Lits::default();
        for ((lit, light), [sum, squares]) in lits.iter_mut().zip(self.layers).zip(sums) {
            lit.around = sum / count;
            let spread = (squares / count - lit.around * lit.around).max(Vec3::ZERO);
            lit.variance = spread / (count - 1.0).max(1.0);
            if light.direct {
                lit.straight = self.lamps(light, p, views, rays);
            }
        }
        Some(lits)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn directions_follow_the_cosine() {
        let n = Vec3::new(0.3, -0.8, 0.5).normalize();
        let mut random = Random::new(3, 0);
        let mut mean = Vec3::ZERO;
        for _ in 0..50_000 {
            let d = around(n, random.pair());
            assert!(d.dot(n) >= 0.0 && (d.length() - 1.0).abs() < 1e-5);
            mean += d / 50_000.0;
        }
        assert!(mean.distance(n * (2.0 / 3.0)) < 0.01, "{mean}");
    }

    #[test]
    fn a_direction_never_goes_into_the_surface() {
        let point = Point {
            at: Vec3::ZERO,
            face: Vec3::Y,
            normal: Vec3::new(0.9, 0.3, 0.0).normalize(),
        };
        let mut random = Random::new(1, 1);
        assert!((0..2000).all(|_| point.direction(random.pair()).y >= -1e-6));
    }
}
