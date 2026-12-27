//! BC7, the three modes that carry most pictures: 6 (one line through RGBA in 16 steps), 1 (two
//! lines through RGB in 8 steps, each for a part of the block) and 5 (RGB and alpha apart, in 4
//! steps each).
use crate::Sum;

/// Weights of 16, 8 and 4 steps between two ends, in 64ths.
const STEPS_16: [i32; 16] = [0, 4, 9, 13, 17, 21, 26, 30, 34, 38, 43, 47, 51, 55, 60, 64];
const STEPS_8: [i32; 8] = [0, 9, 18, 27, 37, 46, 55, 64];
const STEPS_4: [i32; 4] = [0, 21, 43, 64];

/// The texels of the second part (bit 0 is the first texel) in each of the 64 ways to divide a
/// block.
const PARTS: [u16; 64] = [
    0xCCCC, 0x8888, 0xEEEE, 0xECC8, 0xC880, 0xFEEC, 0xFEC8, 0xEC80, 0xC800, 0xFFEC, 0xFE80, 0xE800,
    0xFFE8, 0xFF00, 0xFFF0, 0xF000, 0xF710, 0x008E, 0x7100, 0x08CE, 0x008C, 0x7310, 0x3100, 0x8CCE,
    0x088C, 0x3110, 0x6666, 0x366C, 0x17E8, 0x0FF0, 0x718E, 0x399C, 0xAAAA, 0xF0F0, 0x5A5A, 0x33CC,
    0x3C3C, 0x55AA, 0x9696, 0xA55A, 0x73CE, 0x13C8, 0x324C, 0x3BDC, 0x6996, 0xC33C, 0x9966, 0x0660,
    0x0272, 0x04E4, 0x4E40, 0x2720, 0xC936, 0x936C, 0x39C6, 0x639C, 0x9336, 0x9CC6, 0x817E, 0xE718,
    0xCCF0, 0x0FCC, 0x7744, 0xEE22,
];
/// The texel of the second part whose code is one bit shorter; of the first part it is texel 0.
const ANCHORS: [u8; 64] = [
    15, 15, 15, 15, 15, 15, 15, 15, 15, 15, 15, 15, 15, 15, 15, 15, 15, 2, 8, 2, 2, 8, 8, 15, 2, 8,
    2, 2, 8, 8, 2, 2, 15, 15, 6, 8, 2, 8, 15, 15, 2, 8, 2, 2, 2, 15, 15, 6, 6, 2, 6, 8, 15, 15, 2,
    2, 15, 15, 15, 15, 15, 2, 2, 15,
];
/// Ways to divide a block that are tried, the most promising ones.
const TRIES: usize = 4;
/// Squared error of a block that one line is good enough for.
const GOOD: f32 = 64.0;

type Texel = [f32; 4];
type Block = [Texel; 16];

fn sub(a: Texel, b: Texel) -> Texel {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2], a[3] - b[3]]
}
fn dot(a: Texel, b: Texel) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2] + a[3] * b[3]
}

/// `cutout`: only what is visible counts.
pub(crate) fn encode(texels: &[[u8; 4]; 16], cutout: bool, error: &mut Sum) -> u128 {
    let mut block: Block = texels.map(|t| t.map(f32::from));
    if cutout {
        hide(&mut block);
    }
    let opaque = texels.iter().all(|t| t[3] == 255);
    let mut one = one_line(&block, opaque);
    let better = match one.error > GOOD {
        false => None,
        true if opaque => two_lines(&block, one.error).map(|mut two| (two.bits(), two.error)),
        true => Some(alpha_apart(&block, cutout)).filter(|(_, error)| *error < one.error),
    };
    let (bits, squares) = better.unwrap_or_else(|| (one.bits(), one.error));
    if cutout && !opaque {
        let (mut squares, mut values) = (0.0, 0.0);
        for (shown, source) in decode(bits).iter().zip(texels) {
            let seen = f32::from(source[3]) / 255.0;
            let square = |c: usize| (f32::from(shown[c]) - f32::from(source[c])).powi(2);
            squares += seen * (square(0) + square(1) + square(2)) + square(3);
            values += seen * 3.0 + 1.0;
        }
        error.add(squares, values);
    } else {
        error.add(squares, 64.0);
    }
    bits
}

/// Gives what is invisible the mean of what is seen, so that it does not pull the line.
fn hide(block: &mut Block) {
    let (mut sum, mut seen) = ([0.0; 3], 0.0);
    for t in block.iter() {
        for c in 0..3 {
            sum[c] += t[c] * t[3];
        }
        seen += t[3];
    }
    if seen > 0.0 {
        for t in block.iter_mut().filter(|t| t[3] == 0.0) {
            for c in 0..3 {
                t[c] = sum[c] / seen;
            }
        }
    }
}

/// The ends of the texels along the line through them that leaves the least beside it.
fn ends(texels: &[Texel]) -> (Texel, Texel) {
    let n = texels.len() as f32;
    let mut mean = [0.0; 4];
    for t in texels {
        for c in 0..4 {
            mean[c] += t[c] / n;
        }
    }
    let mut spread = [[0.0f32; 4]; 4];
    for t in texels {
        let d = sub(*t, mean);
        for (row, x) in spread.iter_mut().zip(d) {
            for (v, y) in row.iter_mut().zip(d) {
                *v += x * y;
            }
        }
    }
    let widest = (0..4).max_by(|a, b| spread[*a][*a].total_cmp(&spread[*b][*b]));
    let mut axis = spread[widest.unwrap_or(0)];
    for _ in 0..4 {
        let next = spread.map(|row| dot(row, axis));
        let largest = next.iter().fold(0.0f32, |m, v| m.max(v.abs()));
        if largest < 1e-6 {
            return (mean, mean);
        }
        axis = next.map(|v| v / largest);
    }
    let length = dot(axis, axis);
    let (mut low, mut high) = (f32::MAX, f32::MIN);
    for t in texels {
        let at = dot(sub(*t, mean), axis) / length;
        (low, high) = (low.min(at), high.max(at));
    }
    let end = |at: f32| std::array::from_fn(|c| mean[c] + axis[c] * at);
    (end(low), end(high))
}

/// The ends that fit the texels best when each keeps its step.
fn refit(texels: &[Texel], codes: &[u8], steps: &[i32]) -> Option<(Texel, Texel)> {
    let (mut aa, mut ab, mut bb) = (0.0, 0.0, 0.0);
    let (mut ax, mut bx) = ([0.0; 4], [0.0; 4]);
    for (t, code) in texels.iter().zip(codes) {
        let b = steps[usize::from(*code)] as f32 / 64.0;
        let a = 1.0 - b;
        aa += a * a;
        ab += a * b;
        bb += b * b;
        for c in 0..4 {
            ax[c] += a * t[c];
            bx[c] += b * t[c];
        }
    }
    let det = aa * bb - ab * ab;
    if det.abs() < 1e-5 {
        return None;
    }
    let low = std::array::from_fn(|c| (ax[c] * bb - bx[c] * ab) / det);
    let high = std::array::from_fn(|c| (bx[c] * aa - ax[c] * ab) / det);
    Some((low, high))
}

fn mix(from: i32, to: i32, weight: i32) -> i32 {
    (from * (64 - weight) + to * weight + 32) >> 6
}

/// Picks the nearest step for each texel; the squared error.
fn assign(texels: &[Texel], ends: [[i32; 4]; 2], steps: &[i32], codes: &mut [u8; 16]) -> f32 {
    let mut colors = [[0.0; 4]; 16];
    for (color, weight) in colors.iter_mut().zip(steps) {
        *color = std::array::from_fn(|c| mix(ends[0][c], ends[1][c], *weight) as f32);
    }
    let last = steps.len() - 1;
    let along = sub(colors[last], colors[0]);
    let length = dot(along, along);
    let mut error = 0.0;
    for (t, code) in texels.iter().zip(codes) {
        let at = match length > 0.0 {
            true => dot(sub(*t, colors[0]), along) / length,
            false => 0.0,
        };
        let near = (at * last as f32).round().clamp(0.0, last as f32) as usize;
        let mut best = (f32::MAX, 0);
        let from = near.saturating_sub(1);
        for (step, color) in (from..=last).zip(&colors[from..]).take(3) {
            let d = sub(*t, *color);
            let square = dot(d, d);
            if square < best.0 {
                best = (square, step);
            }
        }
        *code = best.1 as u8;
        error += best.0;
    }
    error
}

/// Writes fields from the lowest bit up.
#[derive(Default)]
struct Bits(u128, u32);
impl Bits {
    fn put(&mut self, value: i32, bits: u32) {
        self.0 |= (value as u128) << self.1;
        self.1 += bits;
    }
}

struct OneLine {
    /// 7 bits per part of an end, and the bit below them that all parts of the end share.
    ends: [[i32; 4]; 2],
    shared: [i32; 2],
    codes: [u8; 16],
    error: f32,
}

/// An end in 7 bits, its shared bit, and what they stand for.
fn quantize_7(end: Texel, opaque: bool) -> ([i32; 4], i32, [i32; 4]) {
    let with = |bit: i32| {
        let parts = end.map(|v| (((v - bit as f32) / 2.0).round() as i32).clamp(0, 127));
        let full = parts.map(|v| v * 2 + bit);
        let off: f32 = (0..4).map(|c| (full[c] as f32 - end[c]).powi(2)).sum();
        (off, (parts, bit, full))
    };
    let set = with(1);
    // Only with the bit set can alpha be 255.
    if opaque {
        return set.1;
    }
    let clear = with(0);
    if clear.0 < set.0 {
        clear.1
    } else {
        set.1
    }
}

fn one_line(block: &Block, opaque: bool) -> OneLine {
    let (mut low, mut high) = ends(block);
    let mut best: Option<OneLine> = None;
    for _ in 0..3 {
        let (a, a_bit, a_full) = quantize_7(low, opaque);
        let (b, b_bit, b_full) = quantize_7(high, opaque);
        let mut codes = [0; 16];
        let error = assign(block, [a_full, b_full], &STEPS_16, &mut codes);
        if best.as_ref().is_some_and(|b| b.error <= error) {
            break;
        }
        let better = refit(block, &codes, &STEPS_16);
        best = Some(OneLine {
            ends: [a, b],
            shared: [a_bit, b_bit],
            codes,
            error,
        });
        match better {
            Some(next) if error > 0.0 => (low, high) = next,
            _ => break,
        }
    }
    best.expect("the first try is kept")
}

impl OneLine {
    fn bits(&mut self) -> u128 {
        // The first code has 3 bits.
        if self.codes[0] > 7 {
            self.ends.swap(0, 1);
            self.shared.swap(0, 1);
            self.codes = self.codes.map(|c| 15 - c);
        }
        let mut out = Bits::default();
        out.put(1 << 6, 7);
        for c in 0..4 {
            out.put(self.ends[0][c], 7);
            out.put(self.ends[1][c], 7);
        }
        out.put(self.shared[0], 1);
        out.put(self.shared[1], 1);
        for (i, code) in self.codes.iter().enumerate() {
            out.put(i32::from(*code), if i == 0 { 3 } else { 4 });
        }
        out.0
    }
}

struct TwoLines {
    division: usize,
    /// Per part of the block two ends of 6 bits, and the bit below them that both share.
    ends: [[[i32; 3]; 2]; 2],
    shared: [i32; 2],
    codes: [[u8; 16]; 2],
    error: f32,
}

/// 7 bits as 8.
fn widen(seven: i32) -> i32 {
    seven << 1 | seven >> 6
}
/// 6 bits and the shared one as 8.
fn stretch(part: i32, bit: i32) -> i32 {
    widen(part * 2 + bit)
}

/// Two ends in 6 bits, their shared bit, and what they stand for.
fn quantize_6(ends: [Texel; 2]) -> ([[i32; 3]; 2], i32, [[i32; 4]; 2]) {
    let with = |bit: i32| {
        let (mut parts, mut full, mut off) = ([[0; 3]; 2], [[255; 4]; 2], 0.0);
        for (e, end) in ends.iter().enumerate() {
            for c in 0..3 {
                let seven = end[c] * 127.0 / 255.0;
                parts[e][c] = ((seven - bit as f32) / 2.0).round().clamp(0.0, 63.0) as i32;
                full[e][c] = stretch(parts[e][c], bit);
                off += (full[e][c] as f32 - end[c]).powi(2);
            }
        }
        (off, (parts, bit, full))
    };
    let (clear, set) = (with(0), with(1));
    if clear.0 < set.0 {
        clear.1
    } else {
        set.1
    }
}

/// The best of the promising divisions, when it is better than `bound`.
fn two_lines(block: &Block, bound: f32) -> Option<TwoLines> {
    let texels = moments(block);
    let mut all = [0.0; 9];
    for texel in &texels {
        for (sum, v) in all.iter_mut().zip(texel) {
            *sum += v;
        }
    }
    let mut order: [(f32, usize); 64] =
        std::array::from_fn(|i| (beside(&texels, &all, PARTS[i]), i));
    order.select_nth_unstable_by(TRIES, |a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
    let mut best: Option<TwoLines> = None;
    let mut promising = [0; TRIES];
    for (to, from) in promising.iter_mut().zip(&order) {
        *to = from.1;
    }
    // In the order of the table, whatever order the selection left.
    promising.sort_unstable();
    for division in promising {
        let bound = best.as_ref().map_or(bound, |b| b.error);
        best = divided(block, division, bound).or(best);
    }
    best
}

/// Red, green, blue, and their products two by two.
type Moments = [f32; 9];

fn moments(block: &Block) -> [Moments; 16] {
    block.map(|[r, g, b, _]| [r, g, b, r * r, r * g, r * b, g * g, g * b, b * b])
}

/// The variance of both parts beside their own line, about.
fn beside(texels: &[Moments; 16], all: &Moments, mask: u16) -> f32 {
    let mut second = [0.0; 9];
    let mut left = mask;
    while left != 0 {
        let texel = &texels[left.trailing_zeros() as usize];
        for (sum, v) in second.iter_mut().zip(texel) {
            *sum += v;
        }
        left &= left - 1;
    }
    let first = std::array::from_fn(|i| all[i] - second[i]);
    let count = mask.count_ones() as f32;
    beside_line(&first, 16.0 - count) + beside_line(&second, count)
}

fn beside_line(sums: &Moments, count: f32) -> f32 {
    let [r, g, b, rr, rg, rb, gg, gb, bb] = *sums;
    let (xx, xy, xz) = (rr - r * r / count, rg - r * g / count, rb - r * b / count);
    let (yy, yz, zz) = (gg - g * g / count, gb - g * b / count, bb - b * b / count);
    let mut axis = if xx >= yy && xx >= zz {
        [xx, xy, xz]
    } else if yy >= zz {
        [xy, yy, yz]
    } else {
        [xz, yz, zz]
    };
    let mut along = 0.0;
    for _ in 0..2 {
        let [x, y, z] = axis;
        let length = x * x + y * y + z * z;
        if length < 1e-6 {
            break;
        }
        let next = [
            xx * x + xy * y + xz * z,
            xy * x + yy * y + yz * z,
            xz * x + yz * y + zz * z,
        ];
        along = (next[0] * x + next[1] * y + next[2] * z) / length;
        let shorter = 1.0 / length.sqrt();
        axis = next.map(|v| v * shorter);
    }
    (xx + yy + zz - along).max(0.0)
}

fn divided(block: &Block, division: usize, bound: f32) -> Option<TwoLines> {
    let mut parts = [[[0.0; 4]; 16]; 2];
    let mut counts = [0; 2];
    for (i, t) in block.iter().enumerate() {
        let part = usize::from(PARTS[division] >> i & 1);
        parts[part][counts[part]] = *t;
        counts[part] += 1;
    }
    let mut out = TwoLines {
        division,
        ends: [[[0; 3]; 2]; 2],
        shared: [0; 2],
        codes: [[0; 16]; 2],
        error: 0.0,
    };
    for part in 0..2 {
        let texels = &parts[part][..counts[part]];
        let (mut low, mut high) = ends(texels);
        let mut error = f32::MAX;
        for _ in 0..3 {
            let (ends, bit, full) = quantize_6([low, high]);
            let mut codes = [0; 16];
            let next = assign(texels, full, &STEPS_8, &mut codes);
            if next >= error {
                break;
            }
            error = next;
            (out.ends[part], out.shared[part], out.codes[part]) = (ends, bit, codes);
            match refit(texels, &codes, &STEPS_8) {
                Some(better) if error > 0.0 => (low, high) = better,
                _ => break,
            }
        }
        out.error += error;
        if out.error >= bound {
            return None;
        }
    }
    Some(out)
}

impl TwoLines {
    fn bits(&mut self) -> u128 {
        let part_of = |i: usize| usize::from(PARTS[self.division] >> i & 1);
        let anchor = usize::from(ANCHORS[self.division]);
        let (mut codes, mut counts) = ([0; 16], [0; 2]);
        for (i, code) in codes.iter_mut().enumerate() {
            let part = part_of(i);
            *code = self.codes[part][counts[part]];
            counts[part] += 1;
        }
        // The codes of texel 0 and of the anchor have 2 bits.
        for (part, first) in [(0, 0), (1, anchor)] {
            if codes[first] > 3 {
                self.ends[part].swap(0, 1);
                for (i, code) in codes.iter_mut().enumerate() {
                    if part_of(i) == part {
                        *code = 7 - *code;
                    }
                }
            }
        }
        let mut out = Bits::default();
        out.put(1 << 1, 2);
        out.put(self.division as i32, 6);
        for c in 0..3 {
            for end in self.ends.iter().flatten() {
                out.put(end[c], 6);
            }
        }
        out.put(self.shared[0], 1);
        out.put(self.shared[1], 1);
        for (i, code) in codes.iter().enumerate() {
            let short = i == 0 || i == anchor;
            out.put(i32::from(*code), if short { 2 } else { 3 });
        }
        out.0
    }
}

/// Mode 5: the colours on a line of their own, and alpha between its lowest and its highest.
fn alpha_apart(block: &Block, cutout: bool) -> (u128, f32) {
    let mut colors = block.map(|[r, g, b, _]| [r, g, b, 0.0]);
    if cutout {
        // On a line without alpha the mean would be one more colour; one that is there is none.
        if let Some(seen) = block.iter().position(|t| t[3] > 0.0) {
            let color = colors[seen];
            for (c, _) in colors.iter_mut().zip(block).filter(|(_, t)| t[3] == 0.0) {
                *c = color;
            }
        }
    }
    let (mut low, mut high) = ends(&colors);
    let mut error = f32::MAX;
    let (mut color_ends, mut color_codes) = ([[0; 3]; 2], [0; 16]);
    for _ in 0..3 {
        let seven = |end: Texel| -> [i32; 3] {
            std::array::from_fn(|c| (end[c] * 127.0 / 255.0).round().clamp(0.0, 127.0) as i32)
        };
        let parts = [seven(low), seven(high)];
        let full = parts.map(|[r, g, b]| [widen(r), widen(g), widen(b), 0]);
        let mut codes = [0; 16];
        let next = assign(&colors, full, &STEPS_4, &mut codes);
        if next >= error {
            break;
        }
        (error, color_ends, color_codes) = (next, parts, codes);
        match refit(&colors, &codes, &STEPS_4) {
            Some(better) if error > 0.0 => (low, high) = better,
            _ => break,
        }
    }
    let alphas = block.map(|t| [0.0, 0.0, 0.0, t[3]]);
    let lowest = alphas.iter().fold(255.0f32, |m, t| m.min(t[3])) as i32;
    let highest = alphas.iter().fold(0.0f32, |m, t| m.max(t[3])) as i32;
    let mut alpha_ends = [lowest, highest];
    let mut alpha_codes = [0; 16];
    let full = alpha_ends.map(|a| [0, 0, 0, a]);
    error += assign(&alphas, full, &STEPS_4, &mut alpha_codes);
    // The first code of each has 1 bit.
    if color_codes[0] > 1 {
        color_ends.swap(0, 1);
        color_codes = color_codes.map(|c| 3 - c);
    }
    if alpha_codes[0] > 1 {
        alpha_ends.swap(0, 1);
        alpha_codes = alpha_codes.map(|c| 3 - c);
    }
    let mut out = Bits::default();
    // Mode 5, and no part changes places with alpha.
    out.put(1 << 5, 8);
    for (low, high) in color_ends[0].iter().zip(color_ends[1]) {
        out.put(*low, 7);
        out.put(high, 7);
    }
    out.put(alpha_ends[0], 8);
    out.put(alpha_ends[1], 8);
    for codes in [color_codes, alpha_codes] {
        for (i, code) in codes.iter().enumerate() {
            out.put(i32::from(*code), if i == 0 { 1 } else { 2 });
        }
    }
    (out.0, error)
}

/// The three modes that [`encode`] writes; any other block is black.
pub(crate) fn decode(bits: u128) -> [[u8; 4]; 16] {
    let mut at = 0;
    let mut take = |n: u32| {
        let value = (bits >> at) as i32 & ((1 << n) - 1);
        at += n;
        value
    };
    if bits & 0x7F == 1 << 6 {
        take(7);
        let mut ends = [[0; 4]; 2];
        for c in 0..4 {
            for end in &mut ends {
                end[c] = take(7);
            }
        }
        for end in &mut ends {
            let bit = take(1);
            *end = end.map(|v| v * 2 + bit);
        }
        return std::array::from_fn(|i| {
            let weight = STEPS_16[take(if i == 0 { 3 } else { 4 }) as usize];
            std::array::from_fn(|c| mix(ends[0][c], ends[1][c], weight) as u8)
        });
    }
    if bits & 0xFF == 1 << 5 {
        take(8);
        let mut ends = [[0; 4]; 2];
        for (c, bits) in [7, 7, 7, 8].into_iter().enumerate() {
            for end in &mut ends {
                end[c] = take(bits);
            }
        }
        let ends = ends.map(|[r, g, b, a]| [widen(r), widen(g), widen(b), a]);
        let mut codes = [[0; 16]; 2];
        for codes in &mut codes {
            for (i, code) in codes.iter_mut().enumerate() {
                *code = take(if i == 0 { 1 } else { 2 }) as usize;
            }
        }
        return std::array::from_fn(|i| {
            let weights = codes.map(|c| STEPS_4[c[i]]);
            std::array::from_fn(|c| mix(ends[0][c], ends[1][c], weights[c / 3]) as u8)
        });
    }
    if bits & 3 == 2 {
        take(2);
        let division = take(6) as usize;
        let mut ends = [[[255; 4]; 2]; 2];
        for c in 0..3 {
            for end in ends.iter_mut().flatten() {
                end[c] = take(6);
            }
        }
        for part in &mut ends {
            let bit = take(1);
            for end in part {
                for v in &mut end[..3] {
                    *v = stretch(*v, bit);
                }
            }
        }
        return std::array::from_fn(|i| {
            let short = i == 0 || i == usize::from(ANCHORS[division]);
            let weight = STEPS_8[take(if short { 2 } else { 3 }) as usize];
            let [from, to] = ends[usize::from(PARTS[division] >> i & 1)];
            std::array::from_fn(|c| mix(from[c], to[c], weight) as u8)
        });
    }
    [[0; 4]; 16]
}

/// A block of every division with every part of it in use, for the runtime to compare with what
/// a GPU makes of them.
pub fn every_division() -> Vec<[u8; 16]> {
    let ends = [[[2, 60, 33], [58, 9, 12]], [[40, 20, 5], [7, 63, 50]]];
    let block = |division: usize| {
        let mut codes = [[0; 16]; 2];
        for (part, codes) in codes.iter_mut().enumerate() {
            *codes = std::array::from_fn(|i| ((i * 3 + part + division) % 8) as u8);
        }
        let shared = [division as i32 & 1, division as i32 >> 1 & 1];
        let mut block = TwoLines {
            division,
            ends,
            shared,
            codes,
            error: 0.0,
        };
        block.bits().to_le_bytes()
    };
    (0..64).map(block).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_first_texel_of_each_part_can_be_shortened() {
        for (mask, anchor) in PARTS.iter().zip(ANCHORS) {
            assert_eq!((mask & 1, mask >> anchor & 1), (0, 1), "{mask:#x}");
        }
    }

    #[test]
    fn bits_come_back_as_they_were_meant() {
        for (division, block) in every_division().into_iter().enumerate() {
            let bits = u128::from_le_bytes(block);
            assert_eq!((bits & 3, bits >> 2 & 63), (2, division as u128));
            let texels = decode(bits);
            assert!(texels.iter().all(|t| t[3] == 255));
            // Both lines are there.
            let part = |p| (0..16).filter(move |i| PARTS[division] >> i & 1 == p);
            let red = |p| part(p).map(|i| texels[i][0]).collect::<Vec<_>>();
            assert!(red(0).iter().any(|v| *v > 160 || *v < 20), "{division}");
            assert!(red(1).iter().all(|v| (28..=170).contains(v)), "{division}");
        }
        assert_eq!(decode(0), [[0; 4]; 16]);
    }

    #[test]
    fn the_error_is_that_of_what_is_shown() {
        let mut seed = 3u32;
        let mut next = || {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            seed >> 24
        };
        for round in 0..400 {
            // Two colours each with a little noise, and now and then a see-through texel.
            let (a, b) = ([next(), next(), next()], [next(), next(), next()]);
            let mask = PARTS[next() as usize % 64];
            let texels: [[u8; 4]; 16] = std::array::from_fn(|i| {
                let from = if mask >> i & 1 == 0 { a } else { b };
                let mut t = [0, 0, 0, 255];
                for c in 0..3 {
                    t[c] = (from[c] + next() % 24).min(255) as u8;
                }
                if round % 3 == 0 && next() % 4 == 0 {
                    t[3] = next() as u8;
                }
                t
            });
            let mut error = Sum::default();
            let shown = decode(encode(&texels, false, &mut error));
            let mut squares = 0.0;
            for (s, t) in shown.iter().zip(&texels) {
                for c in 0..4 {
                    squares += (f64::from(s[c]) - f64::from(t[c])).powi(2);
                }
            }
            assert!(
                (squares - error.squares).abs() < 1.0,
                "{squares} {}",
                error.squares
            );
            assert_eq!(error.values, 64.0);
            if round % 3 != 0 {
                assert!(squares / 48.0 < 80.0, "round {round}: {squares}");
            }
        }
    }
}
