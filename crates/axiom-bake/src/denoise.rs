//! Edge-preserving denoising for baked indirect light.

use anyhow::{ensure, Context, Result};
use glam::{BVec3, Vec3};
use std::thread;

/// What a texel shows.
#[derive(Clone, Copy, Debug)]
pub struct Texel {
    /// Noisy reflected and ambient light. Direct light from lamps is excluded.
    pub light: Vec3,
    /// Estimated variance of the mean light per channel (sample variance divided by sample count).
    pub variance: Vec3,
    /// World position in meters.
    pub at: Vec3,
    /// Unit surface normal.
    pub normal: Vec3,
}

const STEPS: [u8; 4] = [1, 2, 4, 8];
const MAX_STEP: u8 = STEPS[3];
/// Share of each of the two neighbors in a pass.
const TAP: f32 = 0.25;
/// Standard deviations by which texels may differ and still be mixed in the wider passes. Measured on three scenes
/// at 16, 64 and 256 rays (docs/plans/lightmap-bake/PLAN.md, section 6).
const NOISE: f32 = 2.5;

#[derive(Clone, Copy, Default)]
struct Sample {
    light: Vec3,
    variance: Vec3,
}

#[derive(Clone, Copy, Default)]
struct Reach {
    left: u8,
    right: u8,
    up: u8,
    down: u8,
    noisy: BVec3,
}

/// Filters the reflected and ambient light. `texel` is the approximate distance in meters
/// between neighbors on a surface. Empty texels return zero and stop the filter.
pub fn denoise(
    texels: &[Option<Texel>],
    width: u32,
    height: u32,
    texel: f32,
    threads: usize,
) -> Result<Vec<Vec3>> {
    ensure!(
        (1..=2048).contains(&width) && (1..=2048).contains(&height),
        "denoise dimensions must be in 1..=2048, got {width} x {height}"
    );
    let width = width as usize;
    ensure!(
        texels.len() == width * height as usize,
        "denoise slice length {} does not match {width} x {height}",
        texels.len()
    );
    ensure!(
        texel.is_finite() && texel > 0.0,
        "denoise texel spacing must be finite and positive"
    );
    validate_texels(texels, width)?;

    let mut reach = vec![Reach::default(); texels.len()];
    geometry_links(texels, &mut reach, width, f64::from(texel), threads)?;
    let mut samples = vec![Sample::default(); texels.len()];
    remove_fireflies(texels, &reach, &mut samples, width, threads)?;
    light_links(&samples, &mut reach, width, threads)?;
    extend_reach(&mut reach, width);

    let mut scratch = vec![Sample::default(); samples.len()];
    for step in STEPS {
        filter_axis(&samples, &mut scratch, &reach, width, step, false, threads)?;
        filter_axis(&scratch, &mut samples, &reach, width, step, true, threads)?;
    }
    Ok(samples.into_iter().map(|sample| sample.light).collect())
}

fn validate_texels(texels: &[Option<Texel>], width: usize) -> Result<()> {
    for (i, sample) in texels.iter().enumerate() {
        let Some(sample) = sample else { continue };
        let (x, y) = (i % width, i / width);
        ensure!(
            sample.light.is_finite() && sample.light.min_element() >= 0.0,
            "denoise texel ({x}, {y}) has non-finite or negative light"
        );
        ensure!(
            sample.variance.is_finite() && sample.variance.min_element() >= 0.0,
            "denoise texel ({x}, {y}) has non-finite or negative variance"
        );
        ensure!(
            sample.at.is_finite(),
            "denoise texel ({x}, {y}) has a non-finite position"
        );
        ensure!(
            sample.normal.is_finite() && (sample.normal.length_squared() - 1.0).abs() <= 1e-3,
            "denoise texel ({x}, {y}) must have a finite unit normal"
        );
    }
    Ok(())
}

fn for_rows<T: Send>(
    output: &mut [T],
    width: usize,
    threads: usize,
    work: impl Fn(usize, &mut [T]) + Sync,
) -> Result<()> {
    let height = output.len() / width;
    let workers = threads.clamp(1, 64).min(height);
    let run = |first_row, rows: &mut [T]| {
        for (row, items) in rows.chunks_mut(width).enumerate() {
            work(first_row + row, items);
        }
    };
    if workers == 1 {
        run(0, output);
        return Ok(());
    }
    let rows_per_worker = height.div_ceil(workers);
    thread::scope(|scope| {
        for (worker, rows) in output.chunks_mut(rows_per_worker * width).enumerate() {
            thread::Builder::new()
                .spawn_scoped(scope, move || run(worker * rows_per_worker, rows))
                .context("could not start a denoise worker")?;
        }
        Ok(())
    })
}

fn geometry_links(
    texels: &[Option<Texel>],
    reach: &mut [Reach],
    width: usize,
    spacing: f64,
    threads: usize,
) -> Result<()> {
    for_rows(reach, width, threads, |y, row| {
        for (x, links) in row.iter_mut().enumerate() {
            let i = y * width + x;
            let Some(center) = &texels[i] else { continue };
            if x + 1 < width {
                links.right = u8::from(same_surface(center, texels[i + 1].as_ref(), spacing));
            }
            if i + width < texels.len() {
                links.down = u8::from(same_surface(center, texels[i + width].as_ref(), spacing));
            }
        }
    })
}

fn same_surface(a: &Texel, b: Option<&Texel>, spacing: f64) -> bool {
    let Some(b) = b else { return false };
    let delta = b.at.as_dvec3() - a.at.as_dvec3();
    let distance_squared = delta.length_squared();
    let max_distance = 2.5 * spacing;
    let (a_normal, b_normal) = (a.normal.as_dvec3(), b.normal.as_dvec3());
    if distance_squared > max_distance * max_distance || a_normal.dot(b_normal) < 0.65 {
        return false;
    }
    // A curved surface can leave the tangent plane as its normal turns.
    let lift = delta.dot(a_normal).abs().max(delta.dot(b_normal).abs());
    let excess = (lift - 0.02 * spacing).max(0.0);
    excess * excess <= 0.5625 * distance_squared * (a_normal - b_normal).length_squared()
}

fn remove_fireflies(
    texels: &[Option<Texel>],
    reach: &[Reach],
    samples: &mut [Sample],
    width: usize,
    threads: usize,
) -> Result<()> {
    for_rows(samples, width, threads, |y, row| {
        for (x, sample) in row.iter_mut().enumerate() {
            let i = y * width + x;
            let Some(center) = &texels[i] else { continue };
            let neighbors = [
                (x > 0 && reach[i - 1].right != 0).then(|| i - 1),
                (reach[i].right != 0).then_some(i + 1),
                (y > 0 && reach[i - width].down != 0).then(|| i - width),
                (reach[i].down != 0).then_some(i + width),
            ]
            .map(|neighbor| neighbor.and_then(|index| texels[index].as_ref()));
            let neighbor_count = neighbors.iter().flatten().count();
            *sample = Sample {
                light: center.light,
                variance: center.variance,
            };
            for channel in 0..3 {
                let variance_limit = center.variance[channel] * (1.0 / 16.0);
                let mut reliable = [(0.0f32, 0.0f32); 4];
                let mut count = 0;
                for neighbor in neighbors.into_iter().flatten() {
                    if neighbor.variance[channel] < variance_limit {
                        reliable[count] = (neighbor.light[channel], neighbor.variance[channel]);
                        count += 1;
                    }
                }
                // A bright corner can have as many dark neighbors as bright ones.
                if count < 2 || count * 2 <= neighbor_count {
                    continue;
                }
                reliable[..count]
                    .sort_unstable_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.1.total_cmp(&b.1)));
                let (lo, hi) = (reliable[(count - 1) / 2], reliable[count / 2]);
                let median = f64::midpoint(f64::from(lo.0), f64::from(hi.0));
                let variance = lo.1.max(hi.1);
                let excess = f64::from(center.light[channel]) - median;
                if excess > 0.5 * median && excess * excess > 16.0 * f64::from(variance) {
                    sample.light[channel] = median as f32;
                    sample.variance[channel] = variance;
                }
            }
        }
    })
}

fn light_links(
    samples: &[Sample],
    reach: &mut [Reach],
    width: usize,
    threads: usize,
) -> Result<()> {
    for_rows(reach, width, threads, |y, row| {
        for (x, links) in row.iter_mut().enumerate() {
            let i = y * width + x;
            let center = samples[i];
            links.noisy = center.variance.cmpgt(Vec3::ZERO);
            if links.right != 0 && !same_light(center, samples[i + 1]) {
                links.right = 0;
            }
            if links.down != 0 && !same_light(center, samples[i + width]) {
                links.down = 0;
            }
        }
    })
}

fn same_light(a: Sample, b: Sample) -> bool {
    let (a_light, b_light) = (a.light.as_dvec3(), b.light.as_dvec3());
    let difference = (a_light - b_light).abs();
    let variance = a.variance.as_dvec3() + b.variance.as_dvec3();
    // A small relative floor keeps noisy variance estimates from freezing gentle gradients.
    !(difference.cmpgt(a_light.max(b_light) * 0.04)
        & (difference * difference).cmpgt(variance * 16.0))
    .any()
}

fn extend_reach(reach: &mut [Reach], width: usize) {
    // Wide taps can only travel along chains of open unit links.
    for start in (0..reach.len()).step_by(width) {
        for x in 0..width {
            let i = start + x;
            if x > 0 && reach[i - 1].right != 0 {
                reach[i].left = (reach[i - 1].left + 1).min(MAX_STEP);
            }
            if start > 0 && reach[i - width].down != 0 {
                reach[i].up = (reach[i - width].up + 1).min(MAX_STEP);
            }
        }
    }
    for i in (0..reach.len()).rev() {
        if reach[i].right != 0 {
            reach[i].right = (reach[i + 1].right + 1).min(MAX_STEP);
        }
        if reach[i].down != 0 {
            reach[i].down = (reach[i + width].down + 1).min(MAX_STEP);
        }
    }
}

fn filter_axis(
    input: &[Sample],
    output: &mut [Sample],
    reach: &[Reach],
    width: usize,
    step: u8,
    vertical: bool,
    threads: usize,
) -> Result<()> {
    let offset = usize::from(step) * if vertical { width } else { 1 };
    for_rows(output, width, threads, |y, row| {
        for (x, value) in row.iter_mut().enumerate() {
            let i = y * width + x;
            let center = input[i];
            *value = center;
            let links = reach[i];
            if !links.noisy.any() {
                continue;
            }
            let (before, after) = if vertical {
                (links.up, links.down)
            } else {
                (links.left, links.right)
            };
            let taps = [
                (before >= step).then(|| input[i - offset]),
                (after >= step).then(|| input[i + offset]),
            ];
            // Missing taps keep their weight at the center, so noisy pairs exchange equally.
            let (mut change, mut kept, mut variance) = (Vec3::ZERO, 1.0, Vec3::ZERO);
            for tap in taps.into_iter().flatten() {
                let difference = tap.light - center.light;
                let noise = tap.variance + center.variance;
                // More than the noise that is left is light: soft shadows stay. Next to each other
                // the links have decided, or a texel far off would stay alone.
                if step == 1
                    || (difference * difference)
                        .cmple(noise * (NOISE * NOISE))
                        .all()
                {
                    change += difference * TAP;
                    kept -= TAP;
                    variance += tap.variance * (TAP * TAP);
                }
            }
            variance += center.variance * (kept * kept);
            value.light = Vec3::select(links.noisy, center.light + change, center.light);
            value.variance = Vec3::select(links.noisy, variance, center.variance);
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use glam::DVec3;

    struct Random(u32);

    impl Random {
        fn uniform(&mut self) -> f32 {
            self.0 = self.0.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            ((self.0 >> 9) as f32 + 0.5) / (1u32 << 23) as f32
        }

        fn gaussian(&mut self) -> f32 {
            (-2.0 * self.uniform().ln()).sqrt() * (std::f32::consts::TAU * self.uniform()).cos()
        }
    }

    fn flat(x: u32, y: u32, light: Vec3, variance: Vec3) -> Texel {
        Texel {
            light,
            variance,
            at: Vec3::new(x as f32, y as f32, 0.0),
            normal: Vec3::Z,
        }
    }

    fn noisy_field(
        width: u32,
        height: u32,
        signal: impl Fn(u32, u32) -> Vec3,
    ) -> (Vec<Option<Texel>>, Vec<Vec3>) {
        let mut random = Random(17);
        let mut input = Vec::new();
        let mut truth = Vec::new();
        for y in 0..height {
            for x in 0..width {
                let exact = signal(x, y);
                let sigma = exact * 0.05;
                let noise = Vec3::new(random.gaussian(), random.gaussian(), random.gaussian());
                input.push(Some(flat(x, y, exact + sigma * noise, sigma * sigma)));
                truth.push(exact);
            }
        }
        (input, truth)
    }

    fn light(input: &[Option<Texel>]) -> Vec<Vec3> {
        input.iter().map(|t| t.unwrap().light).collect()
    }

    fn rms(values: &[Vec3], truth: &[Vec3]) -> f64 {
        let squared: f64 = values
            .iter()
            .zip(truth)
            .map(|(value, exact)| (value.as_dvec3() - exact.as_dvec3()).length_squared())
            .sum();
        (squared / (3 * values.len()) as f64).sqrt()
    }

    fn mean(values: &[Vec3]) -> DVec3 {
        values.iter().map(Vec3::as_dvec3).sum::<DVec3>() / values.len() as f64
    }

    #[test]
    fn smooth_light_loses_noise_and_keeps_its_energy() {
        let (width, height) = (96, 80);
        let (input, truth) = noisy_field(width, height, |x, y| {
            Vec3::new(0.7, 1.0, 1.5) + Vec3::splat((x + y) as f32 * 0.001)
        });
        let raw = light(&input);
        let filtered = denoise(&input, width, height, 1.0, 1).unwrap();
        let ratio = rms(&filtered, &truth) / rms(&raw, &truth);
        assert!(ratio < 1.0 / 3.0, "RMS ratio {ratio}");
        for reference in [mean(&raw), mean(&truth)] {
            let drift = ((mean(&filtered) - reference) / reference).abs();
            assert!(drift.max_element() < 0.01, "mean drift {drift}");
        }

        let exact: Vec<_> = input
            .into_iter()
            .zip(&truth)
            .map(|(sample, &light)| {
                Some(Texel {
                    light,
                    ..sample.unwrap()
                })
            })
            .collect();
        let filtered = denoise(&exact, width, height, 1.0, 1).unwrap();
        for y in 15..height - 15 {
            for x in 15..width - 15 {
                let i = (y * width + x) as usize;
                assert!((filtered[i] - truth[i]).abs().max_element() < 1e-6);
            }
        }
    }

    #[test]
    fn a_step_keeps_its_edge_on_the_same_surface() {
        let (width, height) = (80, 72);
        let (input, truth) = noisy_field(width, height, |x, y| {
            let boundary = width / 2 - 9 + y / 4;
            Vec3::new(0.7, 1.0, 1.4) * if x < boundary { 1.0 } else { 2.0 }
        });
        let filtered = denoise(&input, width, height, 1.0, 1).unwrap();
        let ratio = rms(&filtered, &truth) / rms(&light(&input), &truth);
        assert!(ratio < 0.5, "RMS ratio {ratio}");
        for y in 0..height {
            let boundary = width / 2 - 9 + y / 4;
            for x in [boundary - 1, boundary] {
                let i = (y * width + x) as usize;
                let relative = ((filtered[i] - truth[i]) / truth[i]).abs().max_element();
                assert!(relative < 0.1, "edge error {relative} at ({x}, {y})");
            }
        }
    }

    #[test]
    fn nearby_atlas_pixels_can_belong_to_different_surfaces() {
        const HALF: u32 = 24;
        const HEIGHT: u32 = 40;
        for (origin, across, normal, gap) in [
            (Vec3::X * 100.0, Vec3::X, Vec3::Z, 0),
            (Vec3::ZERO, Vec3::Z, Vec3::X, 0),
            (Vec3::Z * 0.005, Vec3::NEG_X, Vec3::NEG_Z, 0),
            (Vec3::Z * 0.12, Vec3::NEG_X, Vec3::Z, 0),
            (Vec3::ZERO, Vec3::X, Vec3::Z, 2),
        ] {
            let width = 2 * HALF + gap;
            let (mut input, truth) = noisy_field(width, HEIGHT, |x, _| {
                Vec3::splat(if x < HALF { 1.0 } else { 3.0 })
            });
            for (i, sample) in input.iter_mut().enumerate() {
                let x = i as u32 % width;
                let y = i as u32 / width;
                let row = Vec3::Y * y as f32;
                let mut surface = sample.unwrap();
                // Uncertain lighting lets the geometry alone decide these links.
                surface.variance = Vec3::ONE;
                *sample = if x < HALF {
                    surface.at = row + Vec3::X * (x as f32 - HALF as f32 + 0.5);
                    Some(surface)
                } else if x >= HALF + gap {
                    surface.at = origin + row + across * ((x - HALF - gap) as f32 + 0.5);
                    surface.normal = normal;
                    Some(surface)
                } else {
                    None
                };
            }
            let filtered = denoise(&input, width, HEIGHT, 1.0, 1).unwrap();
            for (i, (&value, &exact)) in filtered.iter().zip(&truth).enumerate() {
                if input[i].is_none() {
                    assert_eq!(value, Vec3::ZERO);
                } else {
                    let error = ((value - exact) / exact).abs().max_element();
                    assert!(
                        error < 0.05,
                        "error {error} at {i}, origin {origin}, normal {normal}"
                    );
                }
            }
        }
    }

    #[test]
    fn the_filter_follows_a_curve() {
        let width = 80;
        let (mut input, truth) = noisy_field(width, 1, |_, _| Vec3::ONE);
        for (x, sample) in input.iter_mut().enumerate() {
            let surface = sample.as_mut().unwrap();
            let (sin, cos) = (x as f32 / 6.0).sin_cos();
            surface.normal = Vec3::new(cos, sin, 0.0);
            surface.at = surface.normal * 6.0;
        }
        let filtered = denoise(&input, width, 1, 1.0, 1).unwrap();
        let ratio = rms(&filtered, &truth) / rms(&light(&input), &truth);
        assert!(ratio < 1.0 / 3.0, "RMS ratio {ratio}");
    }

    #[test]
    fn smooth_support_reaches_eight_texels() {
        let width = 33;
        let (mut input, _) = noisy_field(width, 1, |_, _| Vec3::ONE);
        for sample in &mut input {
            sample.as_mut().unwrap().light = Vec3::ONE;
        }
        input[16].as_mut().unwrap().light.x = 1.125;
        let out = denoise(&input, width, 1, 1.0, 1).unwrap();
        assert!(out[8].x > 1.0 && out[24].x > 1.0);
        assert_eq!(out[0], Vec3::ONE);
        assert_eq!(out[32], Vec3::ONE);
    }

    #[test]
    fn fireflies_leave_no_bright_spots_and_spare_the_mean() {
        let (width, height) = (121, 102);
        let (mut input, truth) = noisy_field(width, height, |_, _| Vec3::ONE);
        for i in [216, 5120, 11_123] {
            let sample = input[i].as_mut().unwrap();
            sample.light = Vec3::new(70.0, 25.0, 1.0);
            sample.variance = Vec3::new(4900.0, 625.0, 0.0025);
        }
        let filtered = denoise(&input, width, height, 1.0, 1).unwrap();
        let near = |i: usize| {
            [216, 5120, 11_123].iter().any(|spot| {
                let across = i % width as usize;
                let down = i / width as usize;
                let (x, y) = (spot % width as usize, spot / width as usize);
                across.abs_diff(x) <= 1 && down.abs_diff(y) <= 1
            })
        };
        for (i, (value, exact)) in filtered.iter().zip(&truth).enumerate() {
            // Elsewhere one of ten thousand is far off by itself: three times the noise.
            let most = if near(i) { 0.05 } else { 0.15 };
            assert!(
                (*value - *exact).abs().max_element() < most,
                "light {value} at {i}"
            );
        }
        for (reference, limit) in [(mean(&light(&input)), 0.03), (mean(&truth), 0.01)] {
            let drift = ((mean(&filtered) - reference) / reference)
                .abs()
                .max_element();
            assert!(drift < limit, "mean drift {drift}");
        }
    }

    #[test]
    fn a_bright_corner_survives_firefly_removal() {
        let side = 32;
        let (input, truth) = noisy_field(side, side, |x, y| {
            Vec3::splat(if x >= side / 2 && y >= side / 2 {
                8.0
            } else {
                1.0
            })
        });
        let filtered = denoise(&input, side, side, 1.0, 1).unwrap();
        let corner = (side / 2 * side + side / 2) as usize;
        let relative = ((filtered[corner] - truth[corner]) / truth[corner])
            .abs()
            .max_element();
        assert!(relative < 0.1, "bright corner error {relative}");
    }

    #[test]
    fn constant_images_and_exact_channels_keep_their_bits() {
        let width = 16;
        let light = Vec3::new(f32::MAX, 0.3, f32::from_bits(1));
        let input: Vec<_> = (0..width)
            .map(|x| Some(flat(x, 0, light, Vec3::new(0.0, x as f32, 1.0))))
            .collect();
        let filtered = denoise(&input, width, 1, 1.0, 0).unwrap();
        assert!(filtered.iter().all(|&value| bits(value) == bits(light)));

        let mut input = input;
        let exact = input[8].as_mut().unwrap();
        exact.light.y = 0.305;
        exact.variance.y = 0.0;
        let filtered = denoise(&input, width, 1, 1.0, 1).unwrap();
        assert_eq!(filtered[8].y.to_bits(), 0.305f32.to_bits());
        assert!(filtered[7].y > 0.3);
    }

    fn bits(light: Vec3) -> [u32; 3] {
        light.to_array().map(f32::to_bits)
    }

    #[test]
    fn thread_counts_produce_identical_bits() {
        let (width, height) = (83, 49);
        let (mut input, _) = noisy_field(width, height, |x, _| {
            Vec3::splat(if x < 40 { 1.0 } else { 2.0 })
        });
        input[981] = None;
        let firefly = input[852].as_mut().unwrap();
        firefly.light = Vec3::splat(9.0);
        firefly.variance = Vec3::splat(81.0);
        let one = denoise(&input, width, height, 1.0, 1).unwrap();
        for threads in [0, 5] {
            let other = denoise(&input, width, height, 1.0, threads).unwrap();
            assert!(one
                .iter()
                .copied()
                .map(bits)
                .eq(other.into_iter().map(bits)));
        }
    }

    #[test]
    fn invalid_inputs_report_the_field_and_coordinates() {
        for (width, height) in [(0, 1), (2049, 1), (1, 0), (1, 2049)] {
            let error = denoise(&[], width, height, 1.0, 1).unwrap_err();
            assert!(error.to_string().contains("dimensions"));
        }
        let error = denoise(&[None; 3], 2, 2, 1.0, 1).unwrap_err();
        assert!(error.to_string().contains("slice length"));
        for spacing in [0.0, -1.0, f32::NAN, f32::INFINITY] {
            let error = denoise(&[None], 1, 1, spacing, 1).unwrap_err();
            assert!(error.to_string().contains("texel spacing"));
        }

        let valid = flat(1, 1, Vec3::ONE, Vec3::ZERO);
        for (bad, field) in [
            (
                Texel {
                    light: Vec3::splat(-0.1),
                    ..valid
                },
                "light",
            ),
            (
                Texel {
                    light: Vec3::splat(f32::NAN),
                    ..valid
                },
                "light",
            ),
            (
                Texel {
                    variance: Vec3::splat(-1.0),
                    ..valid
                },
                "variance",
            ),
            (
                Texel {
                    variance: Vec3::splat(f32::INFINITY),
                    ..valid
                },
                "variance",
            ),
            (
                Texel {
                    at: Vec3::splat(f32::INFINITY),
                    ..valid
                },
                "position",
            ),
            (
                Texel {
                    normal: Vec3::splat(f32::NAN),
                    ..valid
                },
                "normal",
            ),
            (
                Texel {
                    normal: Vec3::ZERO,
                    ..valid
                },
                "normal",
            ),
        ] {
            let error = denoise(&[None, None, None, Some(bad)], 2, 2, 1.0, 1)
                .unwrap_err()
                .to_string();
            assert!(error.contains("(1, 1)") && error.contains(field), "{error}");
        }
        assert_eq!(denoise(&[None], 1, 1, 1.0, 1).unwrap(), [Vec3::ZERO]);
    }

    #[test]
    #[ignore = "time on the target laptop with optimization enabled"]
    fn megapixel_budget() {
        let side = 1024;
        let (input, truth) = noisy_field(side, side, |_, _| Vec3::ONE);
        let start = std::time::Instant::now();
        let output = denoise(&input, side, side, 1.0, 7).unwrap();
        let elapsed = start.elapsed();
        assert!(elapsed.as_secs_f64() <= 10.0, "denoise took {elapsed:?}");
        assert!(rms(&output, &truth) < 0.05 / 3.0);
    }
}
