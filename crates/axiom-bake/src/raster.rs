//! Which point of which triangle each texel of a lightmap shows.
use anyhow::{ensure, Context, Result};
use glam::{DVec2, DVec3, Vec2, Vec3};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Texel {
    pub x: u32,
    pub y: u32,
    pub triangle: u32,
    /// Of the corners of the triangle; their sum is 1.
    pub weights: [f32; 3],
}

pub struct Coverage {
    /// By row, one for each texel that shows something.
    pub texels: Vec<Texel>,
    /// Two triangles that both have the centre of one texel well inside.
    pub overlap: Option<(u32, u32)>,
}

const NO_TRIANGLE: u32 = u32::MAX;

#[derive(Clone, Copy)]
struct Sample {
    triangle: u32,
    interior: u32,
    distance_squared: f64,
    weights: [f32; 3],
}

impl Sample {
    const EMPTY: Self = Self {
        triangle: NO_TRIANGLE,
        interior: NO_TRIANGLE,
        distance_squared: f64::INFINITY,
        weights: [0.0; 3],
    };
}

struct Edge {
    start: DVec2,
    end: DVec2,
    delta: DVec2,
    normal: DVec2,
    offset: f64,
    length_squared: f64,
    reach: f64,
    interior_margin: f64,
}

impl Edge {
    fn new(start: DVec2, end: DVec2, offset: f64, winding: f64) -> Self {
        let delta = end - start;
        let normal = DVec2::new(-delta.y, delta.x) * winding;
        let length_squared = delta.length_squared();
        Self {
            start,
            end,
            delta,
            normal,
            offset: offset * winding,
            length_squared,
            reach: 0.5 * (normal.x.abs() + normal.y.abs()),
            interior_margin: 0.05 * length_squared.sqrt(),
        }
    }

    fn side(&self, point: DVec2) -> f64 {
        (self.normal.x * point.x + self.normal.y * point.y) + self.offset
    }

    fn closest(&self, point: DVec2, side: f64) -> (f64, [f32; 2]) {
        let from_start = point - self.start;
        let start_projection = from_start.dot(self.delta);
        if start_projection <= 0.0 {
            return (from_start.length_squared(), [1.0, 0.0]);
        }
        let from_end = point - self.end;
        let end_projection = -from_end.dot(self.delta);
        if end_projection <= 0.0 {
            return (from_end.length_squared(), [0.0, 1.0]);
        }
        let total = start_projection + end_projection;
        (
            side * side / self.length_squared,
            [
                (end_projection / total) as f32,
                (start_projection / total) as f32,
            ],
        )
    }
}

/// `triangles` are in texels: the centre of texel (x, y) is at (x + 0.5, y + 0.5). A texel that is
/// only touched shows the nearest point of what touches it.
pub fn cover(triangles: &[[Vec2; 3]], width: u32, height: u32) -> Result<Coverage> {
    ensure!(
        (1..=2048).contains(&width) && (1..=2048).contains(&height),
        "coverage dimensions must be in 1..=2048"
    );
    u32::try_from(triangles.len()).context("too many triangles for coverage")?;
    let mut samples = vec![Sample::EMPTY; (width * height) as usize];
    let mut overlap = None;
    let mut overlap_index = samples.len();

    for (triangle, corners) in triangles.iter().enumerate() {
        ensure!(
            corners.iter().all(|p| p.is_finite()),
            "triangle {triangle} has a non-finite UV corner"
        );
        let triangle = triangle as u32;
        let [a, b, c] = corners.map(|p| p.as_dvec2());
        let min = a.min(b).min(c);
        let max = a.max(b).max(c);
        // Include texel squares that touch the bounds, even at integer coordinates.
        let first_x = ((min.x.ceil() - 1.0) as u32).min(width);
        let first_y = ((min.y.ceil() - 1.0) as u32).min(height);
        let end_x = ((max.x.floor() + 1.0) as u32).min(width);
        let end_y = ((max.y.floor() + 1.0) as u32).min(height);
        if first_x >= end_x || first_y >= end_y {
            continue;
        }

        let offsets = [b.perp_dot(c), c.perp_dot(a), a.perp_dot(b)];
        let mut terms = offsets;
        terms.sort_unstable_by(|left, right| right.abs().total_cmp(&left.abs()));
        let area = terms[0] + terms[1] + terms[2];
        if area == 0.0 {
            continue;
        }
        let winding = area.signum();
        let edges = [
            Edge::new(b, c, offsets[0], winding),
            Edge::new(c, a, offsets[1], winding),
            Edge::new(a, b, offsets[2], winding),
        ];

        for y in first_y..end_y {
            for x in first_x..end_x {
                let index = (y * width + x) as usize;
                let sample = &mut samples[index];
                let point = DVec2::new(f64::from(x) + 0.5, f64::from(y) + 0.5);
                let sides = std::array::from_fn::<_, 3, _>(|i| edges[i].side(point));
                if sides.iter().all(|&side| side >= 0.0) {
                    if sides
                        .iter()
                        .zip(&edges)
                        .all(|(&side, edge)| side > edge.interior_margin)
                    {
                        if sample.interior == NO_TRIANGLE {
                            sample.interior = triangle;
                        } else if index < overlap_index {
                            overlap = Some((sample.interior, triangle));
                            overlap_index = index;
                        }
                    }
                    if sample.distance_squared > 0.0 {
                        let sum = sides.iter().sum::<f64>();
                        if sum > 0.0 {
                            sample.triangle = triangle;
                            sample.distance_squared = 0.0;
                            sample.weights = sides.map(|side| (side / sum) as f32);
                        }
                    }
                } else if sample.distance_squared > 0.0
                    && sides
                        .iter()
                        .zip(&edges)
                        .all(|(&side, edge)| side >= -edge.reach)
                {
                    for (corner, (edge, side)) in edges.iter().zip(sides).enumerate() {
                        let (distance_squared, [start, end]) = edge.closest(point, side);
                        let distance_squared = distance_squared.max(f64::MIN_POSITIVE);
                        if distance_squared < sample.distance_squared {
                            sample.triangle = triangle;
                            sample.distance_squared = distance_squared;
                            sample.weights = [0.0; 3];
                            sample.weights[(corner + 1) % 3] = start;
                            sample.weights[(corner + 2) % 3] = end;
                        }
                    }
                }
            }
        }
    }

    let texels = samples
        .into_iter()
        .enumerate()
        .filter_map(|(index, sample)| {
            (sample.triangle != NO_TRIANGLE).then_some(Texel {
                x: index as u32 % width,
                y: index as u32 / width,
                triangle: sample.triangle,
                weights: sample.weights,
            })
        })
        .collect();
    Ok(Coverage { texels, overlap })
}

/// Gives texels that are not valid the mean of their valid neighbours, `steps` times.
pub fn fill(
    pixels: &mut [Vec3],
    valid: &mut [bool],
    width: u32,
    height: u32,
    steps: u32,
) -> Result<()> {
    let count = u64::from(width) * u64::from(height);
    ensure!(
        count == pixels.len() as u64 && count == valid.len() as u64,
        "wrong slice lengths for fill dimensions"
    );
    if count == 0 || steps == 0 {
        return Ok(());
    }
    let width = width as usize;
    let height = height as usize;
    let mut updates = Vec::new();
    for _ in 0..steps {
        for (index, &is_valid) in valid.iter().enumerate() {
            if is_valid {
                continue;
            }
            let x = index % width;
            let y = index / width;
            let mut sum = DVec3::ZERO;
            let mut neighbors = 0;
            for row in y.saturating_sub(1)..=(y + 1).min(height - 1) {
                for column in x.saturating_sub(1)..=(x + 1).min(width - 1) {
                    let neighbor = row * width + column;
                    if valid[neighbor] {
                        sum += pixels[neighbor].as_dvec3();
                        neighbors += 1;
                    }
                }
            }
            if neighbors != 0 {
                updates.push((index, (sum / f64::from(neighbors)).as_vec3()));
            }
        }
        if updates.is_empty() {
            break;
        }
        for (index, value) in updates.drain(..) {
            pixels[index] = value;
            valid[index] = true;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn triangle(points: [(f32, f32); 3]) -> [Vec2; 3] {
        points.map(|(x, y)| Vec2::new(x, y))
    }

    #[test]
    fn unit_square_covers_every_texel_and_resolves_its_diagonal() {
        let size = 8;
        let triangles = [
            triangle([(0.0, 0.0), (1.0, 0.0), (1.0, 1.0)]),
            triangle([(0.0, 0.0), (1.0, 1.0), (0.0, 1.0)]),
        ]
        .map(|corners| corners.map(|point| point * size as f32));
        let coverage = cover(&triangles, size, size).unwrap();
        assert_eq!(coverage.overlap, None);
        assert_eq!(coverage.texels.len(), (size * size) as usize);
        for (i, texel) in coverage.texels.iter().enumerate() {
            assert_eq!((texel.x, texel.y), (i as u32 % size, i as u32 / size));
            assert_eq!(texel.triangle, u32::from(texel.y > texel.x));
            assert!(texel.weights.iter().all(|&w| (0.0..=1.0).contains(&w)));
            assert!((texel.weights.iter().sum::<f32>() - 1.0).abs() <= f32::EPSILON);
            let [a, b, c] = triangles[texel.triangle as usize];
            let [u, v, w] = texel.weights;
            assert_eq!(
                a * u + b * v + c * w,
                Vec2::new(texel.x as f32 + 0.5, texel.y as f32 + 0.5)
            );
        }
    }

    #[test]
    fn slivers_sample_the_nearest_point_and_centers_take_precedence() {
        let far = triangle([(0.0, 0.125), (2.0, 0.125), (0.0, 0.0)]);
        let near = triangle([(0.0, 0.25), (2.0, 0.25), (0.0, 0.125)]);
        let coverage = cover(&[far, near, near], 3, 2).unwrap();
        assert_eq!(coverage.overlap, None);
        assert_eq!(
            coverage.texels,
            [
                Texel {
                    x: 0,
                    y: 0,
                    triangle: 1,
                    weights: [0.75, 0.25, 0.0]
                },
                Texel {
                    x: 1,
                    y: 0,
                    triangle: 1,
                    weights: [0.25, 0.75, 0.0]
                },
                Texel {
                    x: 2,
                    y: 0,
                    triangle: 1,
                    weights: [0.0, 1.0, 0.0]
                },
            ]
        );
        let centered = triangle([(0.0, 0.0), (2.0, 0.0), (0.0, 2.0)]);
        assert_eq!(
            cover(&[near, centered], 1, 1).unwrap().texels[0].triangle,
            1
        );
        let mirrored = cover(&[[near[2], near[1], near[0]]], 1, 1).unwrap();
        assert_eq!(mirrored.texels[0].weights, [0.0, 0.25, 0.75]);
    }

    #[test]
    fn overlap_uses_strict_edge_distance_and_texel_order() {
        let early = triangle([(0.0, 0.0), (2.0, 0.0), (0.0, 2.0)]);
        let late = early.map(|p| p + Vec2::splat(3.0));
        let fringe = triangle([(0.0, 0.49), (2.0, 0.49), (0.0, 2.0)]);
        assert_eq!(cover(&[early, fringe], 1, 1).unwrap().overlap, None);
        assert_eq!(
            cover(&[late, late, fringe, early, early], 5, 5)
                .unwrap()
                .overlap,
            Some((3, 4))
        );
    }

    #[test]
    fn clipping_and_degenerate_triangles() {
        let huge = triangle([
            (-f32::MAX, -f32::MAX),
            (f32::MAX, -f32::MAX),
            (0.0, f32::MAX),
        ]);
        let far = triangle([(-10.0, 0.0), (-1.0, 0.0), (-1.0, 2.0)]);
        let degenerate = triangle([(0.0, 0.0), (1.0, 1.0), (2.0, 2.0)]);
        let clipped = triangle([(-1.0, 0.0), (1.0, 0.0), (-1.0, 2.0)]);
        assert!(cover(&[far, degenerate], 2, 2).unwrap().texels.is_empty());
        let coverage = cover(&[clipped], 2, 2).unwrap();
        assert_eq!(
            coverage
                .texels
                .iter()
                .map(|t| (t.x, t.y))
                .collect::<Vec<_>>(),
            [(0, 0), (1, 0), (0, 1)]
        );
        assert_eq!(cover(&[huge], 2, 2).unwrap().texels.len(), 4);
        let separate = triangle([(0.75, 1.5), (1.5, 0.75), (1.5, 1.5)]);
        assert!(cover(&[separate], 1, 1).unwrap().texels.is_empty());
    }

    #[test]
    fn fill_uses_a_snapshot_and_does_not_wrap() {
        let mut pixels = [
            Vec3::splat(2.0),
            Vec3::ZERO,
            Vec3::ZERO,
            Vec3::ZERO,
            Vec3::splat(10.0),
        ];
        let mut valid = [true, false, false, false, true];
        fill(&mut pixels, &mut valid, 5, 1, 1).unwrap();
        assert_eq!(valid, [true, true, false, true, true]);
        assert_eq!(pixels, [2.0, 2.0, 0.0, 10.0, 10.0].map(Vec3::splat));
        fill(&mut pixels, &mut valid, 5, 1, u32::MAX).unwrap();
        assert_eq!(valid, [true; 5]);
        assert_eq!(pixels, [2.0, 2.0, 6.0, 10.0, 10.0].map(Vec3::splat));

        let mut pixels = [0.0, 2.0, 4.0, 6.0, 0.0, 8.0, 10.0, 12.0, 14.0].map(Vec3::splat);
        let mut valid = [false, true, true, true, false, true, true, true, true];
        fill(&mut pixels, &mut valid, 3, 3, 1).unwrap();
        assert_eq!(valid, [true; 9]);
        assert_eq!(pixels[0], Vec3::splat(4.0));
        assert_eq!(pixels[4], Vec3::splat(8.0));

        let mut pixels = [
            Vec3::ZERO,
            Vec3::ZERO,
            Vec3::splat(7.0),
            Vec3::ZERO,
            Vec3::ZERO,
            Vec3::ZERO,
        ];
        let mut valid = [false, false, true, false, false, false];
        fill(&mut pixels, &mut valid, 3, 2, 1).unwrap();
        assert_eq!(valid, [false, true, true, false, true, true]);
    }

    #[test]
    fn validates_inputs() {
        assert!(cover(&[], 0, 1).is_err());
        assert!(cover(&[], 1, 2049).is_err());
        assert!(cover(&[], 1, 1).unwrap().texels.is_empty());
        let error = cover(&[[Vec2::ZERO; 3], [Vec2::splat(f32::NAN); 3]], 1, 1)
            .err()
            .unwrap();
        assert!(error.to_string().contains("triangle 1"));
        assert!(fill(&mut [Vec3::ZERO], &mut [], 1, 1, 1).is_err());
        assert!(fill(&mut [], &mut [false], 1, 1, 1).is_err());
        let mut pixels = [Vec3::ONE];
        let mut valid = [false];
        fill(&mut pixels, &mut valid, 1, 1, u32::MAX).unwrap();
        assert_eq!((pixels, valid), ([Vec3::ONE], [false]));
    }
}
