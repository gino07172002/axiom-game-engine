//! Colours of 8 bits a channel, sRGB, multiplied by their alpha.

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub(crate) struct Color32([u8; 4]);

/// A line's width in points and its colour.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Stroke {
    pub width: f32,
    pub color: Color32,
}

impl Stroke {
    pub(crate) const NONE: Self = Self {
        width: 0.0,
        color: Color32::TRANSPARENT,
    };

    pub(crate) fn new(width: f32, color: Color32) -> Self {
        Self { width, color }
    }
}

impl Color32 {
    pub(crate) const TRANSPARENT: Self = Self([0; 4]);
    pub(crate) const BLACK: Self = Self::from_gray(0);
    pub(crate) const LIGHT_GRAY: Self = Self::from_gray(220);
    pub(crate) const WHITE: Self = Self::from_gray(255);

    pub(crate) const fn from_rgb(r: u8, g: u8, b: u8) -> Self {
        Self([r, g, b, 255])
    }

    pub(crate) const fn from_gray(v: u8) -> Self {
        Self::from_rgb(v, v, v)
    }

    pub(crate) const fn from_rgba_premultiplied(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self([r, g, b, a])
    }

    /// The alpha counts in linear light.
    pub(crate) fn from_rgba_unmultiplied(r: u8, g: u8, b: u8, a: u8) -> Self {
        if a == 255 {
            return Self::from_rgb(r, g, b);
        }
        let by = f32::from(a) / 255.0;
        let [r, g, b] =
            [r, g, b].map(|v| gamma_u8_from_linear_f32(linear_f32_from_gamma_u8(v) * by));
        Self([r, g, b, a])
    }

    pub(crate) const fn from_black_alpha(a: u8) -> Self {
        Self([0, 0, 0, a])
    }

    pub(crate) fn from_white_alpha(a: u8) -> Self {
        Self::from_rgba_unmultiplied(255, 255, 255, a)
    }

    pub(crate) const fn to_array(self) -> [u8; 4] {
        self.0
    }

    pub(crate) const fn r(self) -> u8 {
        self.0[0]
    }

    pub(crate) const fn g(self) -> u8 {
        self.0[1]
    }

    pub(crate) const fn b(self) -> u8 {
        self.0[2]
    }

    pub(crate) const fn a(self) -> u8 {
        self.0[3]
    }

    pub(crate) fn to_srgba_unmultiplied(self) -> [u8; 4] {
        let [r, g, b, a] = self.0;
        if a == 0 || a == 255 {
            return self.0;
        }
        let by = f32::from(a) / 255.0;
        let [r, g, b] =
            [r, g, b].map(|v| gamma_u8_from_linear_f32(linear_f32_from_gamma_u8(v) / by));
        [r, g, b, a]
    }

    /// Fainter (or, above 1, stronger) by `by`, as the eye sees it.
    pub(crate) fn gamma_multiply(self, by: f32) -> Self {
        Self(self.0.map(|v| round(f32::from(v) * by)))
    }

    /// The same in linear light.
    pub(crate) fn linear_multiply(self, by: f32) -> Self {
        let [r, g, b, a] = self.0;
        let [r, g, b] =
            [r, g, b].map(|v| gamma_u8_from_linear_f32(linear_f32_from_gamma_u8(v) * by));
        Self([r, g, b, round(f32::from(a) * by)])
    }
}

/// To the nearest; a cast of a float stops at the ends.
fn round(v: f32) -> u8 {
    (v + 0.5) as u8
}

pub(crate) fn linear_f32_from_gamma_u8(v: u8) -> f32 {
    let s = f32::from(v);
    if v <= 10 {
        s / 3294.6
    } else {
        ((s + 14.025) / 269.025).powf(2.4)
    }
}

pub(crate) fn gamma_u8_from_linear_f32(v: f32) -> u8 {
    if v <= 0.0 {
        0
    } else if v <= 0.003_130_8 {
        round(3294.6 * v)
    } else if v <= 1.0 {
        round(269.025 * v.powf(1.0 / 2.4) - 14.025)
    } else {
        255
    }
}

/// Hue, saturation and value, each 0 to 1.
pub(crate) fn hsv_from_rgb([r, g, b]: [f32; 3]) -> (f32, f32, f32) {
    let (min, max) = (r.min(g).min(b), r.max(g).max(b));
    let range = max - min;
    let hue = if range == 0.0 {
        0.0
    } else if max == r {
        (g - b) / (6.0 * range)
    } else if max == g {
        (b - r) / (6.0 * range) + 1.0 / 3.0
    } else {
        (r - g) / (6.0 * range) + 2.0 / 3.0
    };
    let saturation = if max == 0.0 { 0.0 } else { 1.0 - min / max };
    ((hue + 1.0) % 1.0, saturation, max)
}
