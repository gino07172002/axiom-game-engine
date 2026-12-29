//! Writes Radiance .hdr images.
use anyhow::{ensure, Context, Result};
use glam::Vec3;

const MIN_EXPONENT: i32 = -127;
const MAX_EXPONENT: i32 = 127;

/// `pixels` are linear, by row from the top.
pub fn encode(pixels: &[Vec3], width: u32, height: u32) -> Result<Vec<u8>> {
    ensure!(width != 0 && height != 0, "HDR dimensions must be nonzero");
    let count = u64::from(width) * u64::from(height);
    ensure!(
        count == pixels.len() as u64,
        "wrong pixel count for HDR dimensions"
    );

    let rle = (8..=32767).contains(&width);
    let mut output =
        format!("#?RADIANCE\nFORMAT=32-bit_rle_rgbe\n\n-Y {height} +X {width}\n").into_bytes();
    let width_usize = width as usize;
    let row_overhead = if rle {
        // Runs save enough bytes to cover the extra literal packet headers.
        (1 + width_usize.div_ceil(128)) * 4
    } else {
        0
    };
    let extra = row_overhead
        .checked_mul(height as usize)
        .and_then(|overhead| pixels.len().checked_mul(4)?.checked_add(overhead))
        .context("HDR output is too large")?;
    output
        .try_reserve_exact(extra)
        .context("allocating HDR output")?;

    let mut scanline = Vec::new();
    if rle {
        scanline
            .try_reserve_exact(width_usize)
            .context("allocating HDR scanline")?;
    }
    for (y, row) in pixels.chunks_exact(width_usize).enumerate() {
        if rle {
            scanline.clear();
            for (x, &pixel) in row.iter().enumerate() {
                scanline.push(to_rgbe(pixel, x, y)?);
            }
            let [high, low] = (width as u16).to_be_bytes();
            output.extend_from_slice(&[2, 2, high, low]);
            for channel in 0..4 {
                encode_component(&scanline, channel, &mut output);
            }
        } else {
            for (x, &pixel) in row.iter().enumerate() {
                let rgbe = to_rgbe(pixel, x, y)?;
                // The image decoder checks these markers even at flat scanline widths.
                ensure!(
                    rgbe[..3] != [1, 1, 1]
                        && !(x == 0 && rgbe[0] == 2 && rgbe[1] == 2 && rgbe[2] < 128),
                    "HDR texel ({x}, {y}) is ambiguous in a flat scanline"
                );
                output.extend_from_slice(&rgbe);
            }
        }
    }
    Ok(output)
}

fn mantissa_step(exponent: i32) -> f64 {
    f64::from_bits(((exponent + 1023 - 8) as u64) << 52)
}

fn to_rgbe(pixel: Vec3, x: usize, y: usize) -> Result<[u8; 4]> {
    ensure!(
        pixel.is_finite() && pixel.min_element() >= 0.0,
        "HDR texel ({x}, {y}) must have finite, nonnegative channels"
    );
    let largest = f64::from(pixel.max_element());
    ensure!(
        largest <= 255.0 * mantissa_step(MAX_EXPONENT),
        "HDR texel ({x}, {y}) exceeds RGBE range"
    );
    if largest < 0.5 * mantissa_step(MIN_EXPONENT) {
        return Ok([0; 4]);
    }

    let mut exponent = (((largest.to_bits() >> 52) as i32) - 1022).max(MIN_EXPONENT);
    if (largest / mantissa_step(exponent)).round() == 256.0 {
        exponent += 1;
    }
    let step = mantissa_step(exponent);
    let [r, g, b] = pixel
        .to_array()
        .map(|value| (f64::from(value) / step).round() as u8);
    Ok([r, g, b, (exponent + 128) as u8])
}

fn encode_component(scanline: &[[u8; 4]], channel: usize, output: &mut Vec<u8>) {
    let mut start = 0;
    let mut cursor = 0;
    while cursor < scanline.len() {
        let value = scanline[cursor][channel];
        let mut end = cursor + 1;
        while end < scanline.len() && end - cursor < 127 && scanline[end][channel] == value {
            end += 1;
        }
        if end - cursor >= 4 {
            write_literal(&scanline[start..cursor], channel, output);
            output.extend_from_slice(&[128 + (end - cursor) as u8, value]);
            start = end;
        }
        cursor = end;
    }
    write_literal(&scanline[start..], channel, output);
}

fn write_literal(literal: &[[u8; 4]], channel: usize, output: &mut Vec<u8>) {
    for chunk in literal.chunks(128) {
        output.push(chunk.len() as u8);
        output.extend(chunk.iter().map(|pixel| pixel[channel]));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{codecs::hdr::HdrDecoder, ImageDecoder};

    fn decode(encoded: &[u8], width: u32, height: u32) -> Vec<Vec3> {
        let decoder = HdrDecoder::new(encoded).unwrap();
        assert_eq!(decoder.dimensions(), (width, height));
        let mut bytes = vec![0; decoder.total_bytes() as usize];
        decoder.read_image(&mut bytes).unwrap();
        bytes
            .as_chunks::<12>()
            .0
            .iter()
            .map(|rgb| {
                Vec3::from_array(std::array::from_fn(|channel| {
                    let start = channel * 4;
                    f32::from_ne_bytes(rgb[start..start + 4].try_into().unwrap())
                }))
            })
            .collect()
    }

    #[test]
    fn scanline_formats_and_row_order() {
        for width in [1, 7, 8, 200, 32767, 32768] {
            let pixels = (0..width * 2)
                .map(|index| Vec3::new(1.0, (index % 128) as f32 / 128.0, (index / width) as f32))
                .collect::<Vec<_>>();
            let encoded = encode(&pixels, width, 2).unwrap();
            let header = format!("#?RADIANCE\nFORMAT=32-bit_rle_rgbe\n\n-Y 2 +X {width}\n");
            assert!(encoded.starts_with(header.as_bytes()));
            let prefix = &encoded[header.len()..][..4];
            if (8..=32767).contains(&width) {
                let [high, low] = (width as u16).to_be_bytes();
                assert_eq!(prefix, [2, 2, high, low]);
            } else {
                assert_eq!(prefix, [128, 0, 0, 129]);
            }
            assert_eq!(decode(&encoded, width, 2), pixels);
        }
    }

    #[test]
    fn run_and_literal_packets() {
        let mut pixels = vec![Vec3::new(1.0, 0.25, 0.125); 200];
        pixels.extend((0..200).map(|x| {
            Vec3::new(
                1.0,
                ((x * 73) % 128) as f32 / 128.0,
                ((x * 19) % 128) as f32 / 128.0,
            )
        }));
        let encoded = encode(&pixels, 200, 2).unwrap();
        let header_len = "#?RADIANCE\nFORMAT=32-bit_rle_rgbe\n\n-Y 2 +X 200\n".len();
        assert_eq!(&encoded[header_len + 4..][..4], &[255, 128, 201, 128]);
        assert_eq!(decode(&encoded, 200, 2), pixels);
    }

    #[test]
    fn rounding_across_the_exponent_range() {
        let mut cases = vec![(Vec3::ZERO, mantissa_step(MIN_EXPONENT))];
        for exponent in [-127, -120, -91, -33, 0, 23, 66, 126, 127] {
            let step = mantissa_step(exponent);
            cases.push((Vec3::new(173.31, 91.62, 0.49) * step as f32, step));
        }
        let min_step = mantissa_step(MIN_EXPONENT);
        cases.push((Vec3::splat(0.25 * min_step as f32), min_step));
        cases.push((Vec3::new(2.0, 2.0, 1.0) * min_step as f32, min_step));
        cases.push((Vec3::new(255.75, 2.75, 1.25) / 256.0, 1.0 / 128.0));
        cases.resize(16, (Vec3::ZERO, min_step));
        let pixels: Vec<_> = cases.iter().map(|&(pixel, _)| pixel).collect();
        let actual = decode(&encode(&pixels, 16, 1).unwrap(), 16, 1);
        for ((expected, step), actual) in cases.into_iter().zip(actual) {
            assert!(f64::from((expected - actual).abs().max_element()) <= 0.5 * step);
        }
        assert_eq!(
            to_rgbe(Vec3::new(255.75, 2.75, 1.25) / 256.0, 0, 0).unwrap(),
            [128, 1, 1, 129]
        );
        assert_eq!(
            to_rgbe(
                Vec3::splat(255.0 * mantissa_step(MAX_EXPONENT) as f32),
                0,
                0
            )
            .unwrap(),
            [255; 4]
        );
    }

    #[test]
    fn rejects_invalid_pixels_sizes_and_flat_markers() {
        assert!(encode(&[], 0, 1).is_err());
        assert!(encode(&[], u32::MAX, u32::MAX).is_err());
        assert!(encode(&[Vec3::ZERO], 1, 2).is_err());
        for bad in [f32::NAN, f32::INFINITY, -1.0, f32::MAX, 2.0_f32.powi(127)] {
            let error = encode(&[Vec3::ZERO, Vec3::new(0.0, 0.0, bad)], 2, 1).unwrap_err();
            assert!(error.to_string().contains("(1, 0)"));
        }
        let step = mantissa_step(MIN_EXPONENT) as f32;
        let new_marker = Vec3::new(2.0, 2.0, 1.0) * step;
        assert!(encode(&[new_marker], 1, 1).is_err());
        assert!(encode(&[Vec3::ZERO, Vec3::splat(step)], 2, 1).is_err());
        let pixels = [Vec3::ZERO, new_marker];
        assert_eq!(decode(&encode(&pixels, 2, 1).unwrap(), 2, 1), pixels);
    }
}
