//! Block compression of the textures of mesh materials, a quarter of the memory of RGBA8, and the
//! packed format of lightmaps, half of that of four half floats.
//!
//! No dependencies and no GPU types, so that the development profiles can compile it with all
//! optimizations on its own.
mod bc5;
mod bc7;
mod levels;
mod rgb9e5;

pub use bc7::every_division;
pub use levels::halve;
pub use rgb9e5::pack_light;

/// Part of the key of what is stored of a compressed texture. Raise it when the result changes.
pub const VERSION: u32 = 1;

/// Root mean square error, in steps of 1/255, up to which a compressed texture is shown.
pub const MAX_ERROR: f32 = 5.0;

/// What is read from a texture, which decides its format and how its smaller levels are made.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    Color,
    /// Colour of a masked or blended material: what is transparent does not tint its neighbours.
    Cutout,
    Linear,
    /// Tangent-space normals, of length 1 in every level.
    Normal,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    Bc7,
    /// Red and green alone: the third part of a normal follows from the other two.
    Bc5,
}

impl Kind {
    pub fn format(self) -> Format {
        match self {
            Kind::Color | Kind::Cutout | Kind::Linear => Format::Bc7,
            Kind::Normal => Format::Bc5,
        }
    }
}

/// What came out of [`compress`].
#[derive(Clone, Debug, PartialEq)]
pub enum Outcome {
    /// Every level from the largest to 1x1, one after the other, 16 bytes per block of 4x4.
    Compressed(Vec<u8>),
    /// The largest level would differ from its source by this much ([`MAX_ERROR`]).
    TooDifferent(f32),
    /// `stop` said so.
    Stopped,
}

/// The levels of a texture of that size.
pub fn levels(width: u32, height: u32) -> u32 {
    width.max(height).max(1).ilog2() + 1
}

/// Whether a GPU takes a block-compressed texture of that size.
pub fn fits(width: u32, height: u32) -> bool {
    width >= 4 && height >= 4 && width.is_multiple_of(4) && height.is_multiple_of(4)
}

/// The bytes of all levels of a compressed texture of that size.
pub fn compressed_bytes(width: u32, height: u32) -> u64 {
    let blocks = |side: u32, level: u32| u64::from((side >> level).max(1).div_ceil(4));
    (0..levels(width, height))
        .map(|l| blocks(width, l) * blocks(height, l) * 16)
        .sum()
}

/// Compresses `rgba` (4 bytes per pixel, rows without padding) with all its levels. `stop` is
/// asked once per row of blocks.
///
/// # Panics
/// When `rgba` does not have the length of that size or the size does not [`fits`].
pub fn compress(
    width: u32,
    height: u32,
    rgba: &[u8],
    kind: Kind,
    stop: &dyn Fn() -> bool,
) -> Outcome {
    assert!(fits(width, height));
    assert_eq!(rgba.len() as u64, u64::from(width) * u64::from(height) * 4);
    let mut out = Vec::with_capacity(compressed_bytes(width, height) as usize);
    let Some(error) = level(width, height, rgba, kind, stop, &mut out) else {
        return Outcome::Stopped;
    };
    if error > MAX_ERROR {
        return Outcome::TooDifferent(error);
    }
    let (mut w, mut h) = (width, height);
    let mut last = std::borrow::Cow::Borrowed(rgba);
    while w > 1 || h > 1 {
        let Some(next) = halve(w, h, &last, kind, stop) else {
            return Outcome::Stopped;
        };
        (w, h) = ((w / 2).max(1), (h / 2).max(1));
        if level(w, h, &next, kind, stop, &mut out).is_none() {
            return Outcome::Stopped;
        }
        last = next.into();
    }
    Outcome::Compressed(out)
}

/// Appends the blocks of one level; its root mean square error, none when stopped.
fn level(
    width: u32,
    height: u32,
    rgba: &[u8],
    kind: Kind,
    stop: &dyn Fn() -> bool,
    out: &mut Vec<u8>,
) -> Option<f32> {
    let (width, height) = (width as usize, height as usize);
    let mut error = Sum::default();
    for y in (0..height).step_by(4) {
        if stop() {
            return None;
        }
        for x in (0..width).step_by(4) {
            // Past the edge of a small level its last texels go on.
            let texels: [[u8; 4]; 16] = std::array::from_fn(|i| {
                let (x, y) = ((x + i % 4).min(width - 1), (y + i / 4).min(height - 1));
                let at = (y * width + x) * 4;
                [rgba[at], rgba[at + 1], rgba[at + 2], rgba[at + 3]]
            });
            out.extend_from_slice(&block(&texels, kind, &mut error));
        }
    }
    Some(error.root_mean())
}

fn block(texels: &[[u8; 4]; 16], kind: Kind, error: &mut Sum) -> [u8; 16] {
    let bits = match kind.format() {
        Format::Bc7 => bc7::encode(texels, kind == Kind::Cutout, error),
        Format::Bc5 => bc5::encode(texels, error),
    };
    bits.to_le_bytes()
}

/// One block of 4x4 texels, row after row, whatever its error.
pub fn encode(texels: &[[u8; 4]; 16], kind: Kind) -> [u8; 16] {
    block(texels, kind, &mut Sum::default())
}

/// Squared differences and how many values they are of.
#[derive(Default)]
struct Sum {
    squares: f64,
    values: f64,
}

impl Sum {
    fn add(&mut self, squares: f32, values: f32) {
        self.squares += f64::from(squares);
        self.values += f64::from(values);
    }
    fn root_mean(&self) -> f32 {
        if self.values == 0.0 {
            return 0.0;
        }
        (self.squares / self.values).sqrt() as f32
    }
}

/// The 16 texels of a block as a GPU reads them, row after row. BC5 leaves blue at 0.
pub fn decode(block: [u8; 16], format: Format) -> [[u8; 4]; 16] {
    let bits = u128::from_le_bytes(block);
    match format {
        Format::Bc7 => bc7::decode(bits),
        Format::Bc5 => bc5::decode(bits),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn go() -> bool {
        false
    }

    /// `width` x `height` texels.
    fn picture(width: u32, height: u32, texel: impl Fn(u32, u32) -> [u8; 4]) -> Vec<u8> {
        (0..height)
            .flat_map(|y| (0..width).map(move |x| (x, y)))
            .flat_map(|(x, y)| texel(x, y))
            .collect()
    }

    fn compressed(width: u32, height: u32, rgba: &[u8], kind: Kind) -> Vec<u8> {
        match compress(width, height, rgba, kind, &go) {
            Outcome::Compressed(bytes) => bytes,
            other => panic!("{other:?}"),
        }
    }

    /// The largest level, decoded.
    fn largest(width: u32, height: u32, bytes: &[u8], kind: Kind) -> Vec<[u8; 4]> {
        let mut out = vec![[0; 4]; (width * height) as usize];
        for (i, block) in bytes.chunks(16).enumerate() {
            let (x, y) = (i as u32 % (width / 4) * 4, i as u32 / (width / 4) * 4);
            if y >= height {
                break;
            }
            let texels = decode(block.try_into().unwrap(), kind.format());
            for (k, texel) in texels.into_iter().enumerate() {
                let (x, y) = (x + k as u32 % 4, y + k as u32 / 4);
                out[(y * width + x) as usize] = texel;
            }
        }
        out
    }

    /// Waves and an edge: what BC7 has two lines per block for.
    fn wavy(x: u32, y: u32) -> [u8; 4] {
        let wave = |f: f32, p: f32| (128.0 + 100.0 * ((x + 2 * y) as f32 * f + p).sin()) as u8;
        if (x / 7 + y / 5).is_multiple_of(2) {
            [wave(0.05, 0.0), wave(0.05, 1.0), 40, 255]
        } else {
            [230, wave(0.03, 2.0), wave(0.04, 0.5), 255]
        }
    }

    #[test]
    fn a_picture_comes_back_nearly_the_same() {
        let rgba = picture(64, 32, wavy);
        for kind in [Kind::Color, Kind::Cutout, Kind::Linear] {
            let bytes = compressed(64, 32, &rgba, kind);
            assert_eq!(bytes.len() as u64, compressed_bytes(64, 32));
            let mut worst = 0;
            for (a, b) in largest(64, 32, &bytes, kind).iter().zip(rgba.chunks(4)) {
                assert_eq!(a[3], 255, "opaque stays opaque");
                for c in 0..3 {
                    worst = worst.max(a[c].abs_diff(b[c]));
                }
            }
            assert!(worst <= 24, "{kind:?}: {worst}");
        }
    }

    #[test]
    fn two_colors_with_a_curved_edge_take_two_lines() {
        // Four colours: one line through all of them misses two.
        let rgba = picture(4, 4, |x, y| match (x + y > 3, y.is_multiple_of(2)) {
            (false, false) => [200, 20, 20, 255],
            (false, true) => [120, 10, 10, 255],
            (true, false) => [20, 20, 200, 255],
            (true, true) => [20, 200, 200, 255],
        });
        let bytes = compressed(4, 4, &rgba, Kind::Color);
        assert_eq!(bytes[0] & 3, 2, "mode 1");
        for (a, b) in largest(4, 4, &bytes, Kind::Color)
            .iter()
            .zip(rgba.chunks(4))
        {
            assert!((0..3).all(|c| a[c].abs_diff(b[c]) <= 4), "{a:?} {b:?}");
        }
    }

    #[test]
    fn what_is_invisible_does_not_change_the_color_beside_it() {
        // Dark green leaves in a transparent picture whose hidden colour is white.
        let rgba = picture(16, 16, |x, y| {
            let step = (x % 4) as u8;
            if (x * 3 + y * 5) % 7 < 3 {
                [40 + 15 * step, 140 - 25 * step, 20, 255]
            } else {
                [255, 255, 255, 0]
            }
        });
        let bytes = compressed(16, 16, &rgba, Kind::Cutout);
        let texels = largest(16, 16, &bytes, Kind::Cutout);
        for (a, b) in texels.iter().zip(rgba.chunks(4)).filter(|(_, b)| b[3] > 0) {
            assert!((0..4).all(|c| a[c].abs_diff(b[c]) <= 2), "{a:?} {b:?}");
        }
        // Nor at a soft edge, which goes from all to nothing within a block.
        let soft = picture(4, 4, |x, y| match (y * 4 + x) as u8 {
            0 => [255, 255, 255, 0],
            i => [40, 140, 20, i * 17],
        });
        let bytes = compressed(4, 4, &soft, Kind::Cutout);
        let texels = largest(4, 4, &bytes, Kind::Cutout);
        for (a, b) in texels.iter().zip(soft.chunks(4)).skip(1) {
            assert!((0..4).all(|c| a[c].abs_diff(b[c]) <= 3), "{a:?} {b:?}");
        }
        // As plain colour the white takes one end of every line.
        let plain = compress(16, 16, &rgba, Kind::Color, &go);
        assert!(matches!(plain, Outcome::TooDifferent(_)), "{plain:?}");
    }

    #[test]
    fn normals_keep_two_parts() {
        let rgba = picture(32, 32, |x, y| {
            let (a, b) = ((x as f32 * 0.2).sin() * 0.5, (y as f32 * 0.15).cos() * 0.5);
            let z = (1.0 - a * a - b * b).sqrt();
            [a, b, z, 1.0].map(|v| ((v * 0.5 + 0.5) * 255.0).round() as u8)
        });
        let bytes = compressed(32, 32, &rgba, Kind::Normal);
        for (a, b) in largest(32, 32, &bytes, Kind::Normal)
            .iter()
            .zip(rgba.chunks(4))
        {
            assert!(
                a[0].abs_diff(b[0]) <= 3 && a[1].abs_diff(b[1]) <= 3,
                "{a:?} {b:?}"
            );
            assert_eq!((a[2], a[3]), (0, 255));
        }
    }

    #[test]
    fn noise_is_refused_and_a_stop_is_obeyed() {
        let mut seed = 7u32;
        let noise: Vec<u8> = (0..64 * 64 * 4)
            .map(|_| {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                (seed >> 24) as u8
            })
            .collect();
        for kind in [Kind::Color, Kind::Cutout, Kind::Linear, Kind::Normal] {
            let Outcome::TooDifferent(error) = compress(64, 64, &noise, kind, &go) else {
                panic!("{kind:?}");
            };
            assert!(error > MAX_ERROR);
        }
        // Asked once per row of blocks: also while the smaller levels are made.
        let rgba = picture(64, 64, wavy);
        let mut rows = 0;
        loop {
            let asked = std::cell::Cell::new(0);
            let stop = || asked.replace(asked.get() + 1) >= rows;
            match compress(64, 64, &rgba, Kind::Color, &stop) {
                Outcome::Stopped => rows += 1,
                Outcome::Compressed(_) => break,
                other => panic!("{other:?}"),
            }
        }
        assert!(rows > 16 + 8 + 4 + 2, "{rows}");
    }

    #[test]
    fn sizes() {
        assert!(fits(4, 4) && fits(1180, 128) && !fits(2, 4) && !fits(6, 8) && !fits(0, 0));
        assert_eq!((levels(1, 1), levels(8, 2), levels(0, 0)), (1, 4, 1));
        // 8x8, 4x4, 2x2, 1x1.
        assert_eq!(compressed_bytes(8, 8), (4 + 1 + 1 + 1) * 16);
        // 16x4, 8x2, 4x1, 2x1, 1x1.
        assert_eq!(compressed_bytes(16, 4), (4 + 2 + 1 + 1 + 1) * 16);
        let rgba = picture(16, 4, wavy);
        assert_eq!(compressed(16, 4, &rgba, Kind::Linear).len(), 9 * 16);
    }
}
