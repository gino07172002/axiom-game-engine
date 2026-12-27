//! BC5: red and green, each between two ends of 8 bits in steps of a seventh.
use crate::Sum;

/// Position between the ends, in sevenths, to the code of a texel.
const CODES: [u64; 8] = [0, 2, 3, 4, 5, 6, 7, 1];

pub(crate) fn encode(texels: &[[u8; 4]; 16], error: &mut Sum) -> u128 {
    let half = |channel: usize| channel_block(&texels.map(|t| t[channel]));
    let ((red, red_error), (green, green_error)) = (half(0), half(1));
    error.add((red_error + green_error) as f32, 32.0);
    u128::from(red) | u128::from(green) << 64
}

/// One channel and its squared error.
fn channel_block(values: &[u8; 16]) -> (u64, u32) {
    let (mut low, mut high) = (255, 0);
    for v in values {
        (low, high) = (low.min(*v), high.max(*v));
    }
    let mut block = u64::from(high) | u64::from(low) << 8;
    let mut error = 0;
    if high > low {
        let (from, range) = (u32::from(high), u32::from(high - low));
        for (i, v) in values.iter().enumerate() {
            let step = ((from - u32::from(*v)) * 7 + range / 2) / range;
            block |= CODES[step as usize] << (16 + 3 * i);
            error += u32::from(between(high, low, step).abs_diff(*v)).pow(2);
        }
    }
    (block, error)
}

fn between(from: u8, to: u8, sevenths: u32) -> u8 {
    ((u32::from(from) * (7 - sevenths) + u32::from(to) * sevenths + 3) / 7) as u8
}

pub(crate) fn decode(bits: u128) -> [[u8; 4]; 16] {
    let channel = |block: u64, i: usize| {
        let (from, to) = (block as u8, (block >> 8) as u8);
        let code = block >> (16 + 3 * i) & 7;
        let step = CODES.iter().position(|c| *c == code).unwrap_or(0);
        // With equal ends every code written here is 0.
        between(from, to, step as u32)
    };
    std::array::from_fn(|i| {
        [
            channel(bits as u64, i),
            channel((bits >> 64) as u64, i),
            0,
            255,
        ]
    })
}
