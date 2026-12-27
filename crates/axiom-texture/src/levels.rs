//! The smaller levels of a texture, as `mesh_textures.wgsl` of the runtime makes them on the GPU.
use crate::Kind;

/// The texels of the larger level that one of the smaller reads along an axis, with their share:
/// the middles of its two halves, each between two texels. With an even size exactly two.
type Reads = [(usize, f32); 4];

fn reads(at: usize, small: usize, large: usize) -> Reads {
    let mut out = [(0, 0.0); 4];
    for (half, side) in [-0.25, 0.25].into_iter().enumerate() {
        let middle = (at as f32 + 0.5 + side) / small as f32 * large as f32 - 0.5;
        let first = middle.floor();
        let share = middle - first;
        let texel = |i: f32| i.clamp(0.0, (large - 1) as f32) as usize;
        out[half * 2] = (texel(first), (1.0 - share) * 0.5);
        out[half * 2 + 1] = (texel(first + 1.0), share * 0.5);
    }
    out
}

fn to_linear(v: u8) -> f32 {
    let v = f32::from(v) / 255.0;
    if v <= 0.04045 {
        v / 12.92
    } else {
        ((v + 0.055) / 1.055).powf(2.4)
    }
}

fn to_srgb(v: f32) -> f32 {
    if v <= 0.003_130_8 {
        v * 12.92
    } else {
        1.055 * v.powf(1.0 / 2.4) - 0.055
    }
}

/// Light in 4096 steps to sRGB in bytes. Between two steps near black there is more than one byte,
/// so those few are computed.
struct ToBytes([u8; 4096]);
impl ToBytes {
    fn new() -> Self {
        Self(std::array::from_fn(|i| byte(to_srgb(i as f32 / 4095.0))))
    }
    fn of(&self, light: f32) -> u8 {
        if light < 0.05 {
            return byte(to_srgb(light));
        }
        self.0[((light * 4095.0 + 0.5) as usize).min(4095)]
    }
}

fn byte(v: f32) -> u8 {
    (v * 255.0).round().clamp(0.0, 255.0) as u8
}

/// The level after the one of `width` x `height`; none when `stop` said so, asked once in four
/// rows.
pub fn halve(
    width: u32,
    height: u32,
    rgba: &[u8],
    kind: Kind,
    stop: &dyn Fn() -> bool,
) -> Option<Vec<u8>> {
    let (large_w, large_h) = (width as usize, height as usize);
    let (w, h) = ((large_w / 2).max(1), (large_h / 2).max(1));
    let srgb = matches!(kind, Kind::Color | Kind::Cutout);
    let table: [f32; 256] = std::array::from_fn(|v| match srgb {
        true => to_linear(v as u8),
        false => v as f32 / 255.0,
    });
    let bytes = ToBytes::new();
    let columns: Vec<Reads> = (0..w).map(|x| reads(x, w, large_w)).collect();
    let mut out = Vec::with_capacity(w * h * 4);
    for y in 0..h {
        if y % 4 == 0 && stop() {
            return None;
        }
        let rows = reads(y, h, large_h);
        for column in &columns {
            // The mean, and the mean of the colours weighted by their alpha.
            let (mut all, mut seen) = ([0.0f32; 4], [0.0f32; 3]);
            for (row, down) in rows {
                for (x, across) in column {
                    let share = down * across;
                    if share == 0.0 {
                        continue;
                    }
                    let at = (row * large_w + x) * 4;
                    let alpha = f32::from(rgba[at + 3]) / 255.0;
                    for c in 0..3 {
                        let v = table[usize::from(rgba[at + c])] * share;
                        all[c] += v;
                        seen[c] += v * alpha;
                    }
                    all[3] += alpha * share;
                }
            }
            let [r, g, b, a] = all;
            let rgb = match kind {
                Kind::Cutout if a > 0.0 => seen.map(|v| v / a),
                Kind::Normal => {
                    let n = [r, g, b].map(|v| v * 2.0 - 1.0);
                    let length = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt();
                    n.map(|v| v / length.max(0.0001) * 0.5 + 0.5)
                }
                _ => [r, g, b],
            };
            out.extend(rgb.map(|v| if srgb { bytes.of(v) } else { byte(v) }));
            out.push(byte(a));
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn half(width: u32, height: u32, texels: &[[u8; 4]], kind: Kind) -> Vec<[u8; 4]> {
        let rgba = texels.concat();
        let out = halve(width, height, &rgba, kind, &|| false).unwrap();
        out.chunks(4).map(|t| t.try_into().unwrap()).collect()
    }

    #[test]
    fn light_normals_and_what_is_opaque_are_averaged() {
        let checker = |a: [u8; 4], b| [a, b, b, a];
        let (black, white) = ([0, 0, 0, 255], [255; 4]);
        // Half the light of white is 188 in sRGB, not 128.
        assert_eq!(
            half(2, 2, &checker(black, white), Kind::Color),
            [[188, 188, 188, 255]]
        );
        assert_eq!(
            half(2, 2, &checker(black, white), Kind::Linear),
            [[128, 128, 128, 255]]
        );
        let leaf = [40, 200, 40, 255];
        assert_eq!(
            half(2, 2, &checker(leaf, [0; 4]), Kind::Cutout),
            [[40, 200, 40, 128]]
        );
        let hidden = [90, 10, 60, 0];
        assert_eq!(half(2, 2, &checker(hidden, hidden), Kind::Cutout), [hidden]);
        let leaning = checker([38, 128, 218, 255], [218, 128, 218, 255]);
        assert_eq!(half(2, 2, &leaning, Kind::Normal), [[128, 128, 255, 255]]);
    }

    #[test]
    fn odd_and_flat_sizes() {
        // The three texels of a row in shares of 3/8, 1/4 and 3/8.
        let row = [[0, 0, 0, 255], [255; 4], [0, 0, 0, 255]];
        let [mean] = half(3, 1, &row, Kind::Linear)[..] else {
            panic!();
        };
        assert_eq!(mean, [64, 64, 64, 255]);
        assert_eq!(half(1, 1, &[[9; 4]], Kind::Linear), [[9; 4]]);
        assert_eq!(half(5, 2, &[[7; 4]; 10], Kind::Color).len(), 2);
        assert!(halve(4, 4, &[0; 64], Kind::Color, &|| true).is_none());
    }
}
