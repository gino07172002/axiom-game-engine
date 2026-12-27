//! Light in 4 bytes: three parts of 9 bits with one exponent, half of what four half floats take.

/// The largest value it holds.
const MOST: f32 = 65408.0;

fn from_half(half: u16) -> f32 {
    // The exponent moves by 112; also right for the smallest values, which have none.
    f32::from_bits(u32::from(half) << 13) * f32::from_bits((127 + 112) << 23)
}

/// Texels of four half floats, none of them negative or infinite, without their fourth part.
/// The brightest part keeps 9 bits, the others steps of the same size.
///
/// # Panics
/// When `to` does not have the length for them.
pub fn pack_light(from: &[u16], to: &mut [u32]) {
    assert_eq!(from.len(), to.len() * 4);
    for (texel, out) in from.as_chunks::<4>().0.iter().zip(to) {
        let light = [texel[0], texel[1], texel[2]].map(|v| from_half(v).min(MOST));
        let most = light[0].max(light[1]).max(light[2]);
        // Of the power of two below the brightest, 2^-16 at least.
        let mut exponent = (most.to_bits() >> 23).max(127 - 16) - (127 - 16);
        // 9 bits: one step is 2^(exponent - 24).
        let steps = |exponent: u32| f32::from_bits((127 + 24 - exponent) << 23);
        if (most * steps(exponent) + 0.5) as u32 == 512 {
            exponent += 1;
        }
        let scale = steps(exponent);
        let [r, g, b] = light.map(|v| (v * scale + 0.5) as u32);
        *out = r | g << 9 | b << 18 | exponent << 27;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn light(packed: u32) -> [f32; 3] {
        let step = 2f32.powi((packed >> 27) as i32 - 24);
        [0, 9, 18].map(|at| (packed >> at & 511) as f32 * step)
    }

    #[test]
    fn every_half_comes_back_within_half_a_step() {
        // Each value as the brightest, with a third of it and nothing beside it.
        for half in 0..0x7C00u16 {
            let value = from_half(half);
            let third = half.saturating_sub(1536);
            let mut out = [0; 3];
            let texels = [half, third, 0, 0, 0, half, third, 7, third, 0, half, 0];
            pack_light(&texels, &mut out);
            let [a, b, c] = out.map(light);
            assert_eq!((a[0], b[1], c[2]), (a[0], a[0], a[0]));
            assert_eq!((a[1], b[2], c[0]), (a[1], a[1], a[1]));
            assert_eq!((a[2], b[0], c[1]), (0.0, 0.0, 0.0));
            // 9 bits of the brightest; the smallest step is 2^-24.
            let half_step = (value / 256.0).max(2f32.powi(-24)) / 2.0;
            if value <= MOST {
                assert!(
                    (a[0] - value).abs() <= half_step,
                    "{half:#x}: {value} {}",
                    a[0]
                );
            } else {
                assert_eq!(a[0], MOST);
            }
            assert!(
                (a[1] - from_half(third)).abs() <= half_step,
                "{half:#x}: {}",
                a[1]
            );
        }
        let mut one = [0];
        pack_light(&[0x3C00, 0x3800, 0, 0x3C00], &mut one);
        assert_eq!(one, [256 | 128 << 9 | 16 << 27]);
    }
}
