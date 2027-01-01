//! Places and sizes in points: y grows downwards.
use std::ops::{Add, AddAssign, Div, Index, IndexMut, Mul, MulAssign, Neg, RangeInclusive, Sub};
use std::ops::{DivAssign, SubAssign};

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Vec2 {
    pub x: f32,
    pub y: f32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Pos2 {
    pub x: f32,
    pub y: f32,
}

pub(crate) const fn vec2(x: f32, y: f32) -> Vec2 {
    Vec2 { x, y }
}

pub(crate) const fn pos2(x: f32, y: f32) -> Pos2 {
    Pos2 { x, y }
}

/// What places and sizes have in common.
macro_rules! pair {
    ($name:ident, $make:ident) => {
        impl $name {
            pub(crate) const ZERO: Self = $make(0.0, 0.0);

            pub(crate) const fn new(x: f32, y: f32) -> Self {
                $make(x, y)
            }

            fn map(self, f: impl Fn(f32) -> f32) -> Self {
                $make(f(self.x), f(self.y))
            }

            pub(crate) fn round(self) -> Self {
                self.map(f32::round)
            }

            pub(crate) fn floor(self) -> Self {
                self.map(f32::floor)
            }

            pub(crate) fn ceil(self) -> Self {
                self.map(f32::ceil)
            }

            pub(crate) fn min(self, other: Self) -> Self {
                $make(self.x.min(other.x), self.y.min(other.y))
            }

            pub(crate) fn max(self, other: Self) -> Self {
                $make(self.x.max(other.x), self.y.max(other.y))
            }

            pub(crate) fn clamp(self, min: Self, max: Self) -> Self {
                $make(self.x.clamp(min.x, max.x), self.y.clamp(min.y, max.y))
            }

            pub(crate) fn is_finite(self) -> bool {
                self.x.is_finite() && self.y.is_finite()
            }
        }

        impl From<[f32; 2]> for $name {
            fn from([x, y]: [f32; 2]) -> Self {
                $make(x, y)
            }
        }

        impl From<$name> for [f32; 2] {
            fn from(v: $name) -> Self {
                [v.x, v.y]
            }
        }

        impl From<(f32, f32)> for $name {
            fn from((x, y): (f32, f32)) -> Self {
                $make(x, y)
            }
        }

        impl Mul<f32> for $name {
            type Output = Self;
            fn mul(self, by: f32) -> Self {
                self.map(|v| v * by)
            }
        }

        impl Mul<$name> for f32 {
            type Output = $name;
            fn mul(self, v: $name) -> $name {
                v * self
            }
        }

        impl Div<f32> for $name {
            type Output = Self;
            fn div(self, by: f32) -> Self {
                self.map(|v| v / by)
            }
        }

        impl Add<Vec2> for $name {
            type Output = Self;
            fn add(self, by: Vec2) -> Self {
                $make(self.x + by.x, self.y + by.y)
            }
        }

        impl AddAssign<Vec2> for $name {
            fn add_assign(&mut self, by: Vec2) {
                *self = *self + by;
            }
        }

        impl SubAssign<Vec2> for $name {
            fn sub_assign(&mut self, by: Vec2) {
                *self = $make(self.x - by.x, self.y - by.y);
            }
        }

        impl Index<usize> for $name {
            type Output = f32;
            fn index(&self, at: usize) -> &f32 {
                match at {
                    0 => &self.x,
                    1 => &self.y,
                    _ => panic!("two numbers, not {at}"),
                }
            }
        }

        impl IndexMut<usize> for $name {
            fn index_mut(&mut self, at: usize) -> &mut f32 {
                match at {
                    0 => &mut self.x,
                    1 => &mut self.y,
                    _ => panic!("two numbers, not {at}"),
                }
            }
        }
    };
}

pair!(Vec2, vec2);
pair!(Pos2, pos2);

impl Vec2 {
    pub(crate) const X: Self = vec2(1.0, 0.0);
    pub(crate) const Y: Self = vec2(0.0, 1.0);

    pub(crate) const fn splat(v: f32) -> Self {
        vec2(v, v)
    }

    pub(crate) fn to_pos2(self) -> Pos2 {
        pos2(self.x, self.y)
    }

    pub(crate) fn abs(self) -> Self {
        self.map(f32::abs)
    }

    pub(crate) fn dot(self, other: Self) -> f32 {
        self.x * other.x + self.y * other.y
    }

    pub(crate) fn length(self) -> f32 {
        self.x.hypot(self.y)
    }

    pub(crate) fn length_sq(self) -> f32 {
        self.dot(self)
    }

    /// Of length 1; nothing stays nothing.
    pub(crate) fn normalized(self) -> Self {
        let length = self.length();
        if length > 0.0 {
            self / length
        } else {
            self
        }
    }
}

impl Sub for Vec2 {
    type Output = Self;
    fn sub(self, by: Self) -> Self {
        vec2(self.x - by.x, self.y - by.y)
    }
}

impl Neg for Vec2 {
    type Output = Self;
    fn neg(self) -> Self {
        vec2(-self.x, -self.y)
    }
}

impl Mul for Vec2 {
    type Output = Self;
    fn mul(self, by: Self) -> Self {
        vec2(self.x * by.x, self.y * by.y)
    }
}

impl Div for Vec2 {
    type Output = Self;
    fn div(self, by: Self) -> Self {
        vec2(self.x / by.x, self.y / by.y)
    }
}

impl MulAssign<f32> for Vec2 {
    fn mul_assign(&mut self, by: f32) {
        *self = *self * by;
    }
}

impl DivAssign<f32> for Vec2 {
    fn div_assign(&mut self, by: f32) {
        *self = *self / by;
    }
}

impl Pos2 {
    pub(crate) fn to_vec2(self) -> Vec2 {
        vec2(self.x, self.y)
    }

    pub(crate) fn distance(self, to: Self) -> f32 {
        (self - to).length()
    }

    pub(crate) fn distance_sq(self, to: Self) -> f32 {
        (self - to).length_sq()
    }

    pub(crate) fn lerp(self, to: Self, t: f32) -> Self {
        pos2((1.0 - t) * self.x + t * to.x, (1.0 - t) * self.y + t * to.y)
    }
}

impl Sub for Pos2 {
    type Output = Vec2;
    fn sub(self, from: Self) -> Vec2 {
        vec2(self.x - from.x, self.y - from.y)
    }
}

impl Sub<Vec2> for Pos2 {
    type Output = Self;
    fn sub(self, by: Vec2) -> Self {
        pos2(self.x - by.x, self.y - by.y)
    }
}

/// A turn, clockwise on the screen.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Rot2 {
    sin: f32,
    cos: f32,
}

impl Rot2 {
    pub(crate) fn from_angle(angle: f32) -> Self {
        let (sin, cos) = angle.sin_cos();
        Self { sin, cos }
    }
}

impl Mul<Vec2> for Rot2 {
    type Output = Vec2;
    fn mul(self, v: Vec2) -> Vec2 {
        vec2(
            self.cos * v.x - self.sin * v.y,
            self.sin * v.x + self.cos * v.y,
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Rect {
    pub min: Pos2,
    pub max: Pos2,
}

impl Rect {
    pub(crate) const ZERO: Self = Self::from_min_max(Pos2::ZERO, Pos2::ZERO);
    pub(crate) const EVERYTHING: Self = Self::from_min_max(
        pos2(f32::NEG_INFINITY, f32::NEG_INFINITY),
        pos2(f32::INFINITY, f32::INFINITY),
    );
    /// Nowhere; the union with it is the other one.
    pub(crate) const NOTHING: Self = Self::from_min_max(
        pos2(f32::INFINITY, f32::INFINITY),
        pos2(f32::NEG_INFINITY, f32::NEG_INFINITY),
    );

    pub(crate) const fn from_min_max(min: Pos2, max: Pos2) -> Self {
        Self { min, max }
    }

    pub(crate) fn from_min_size(min: Pos2, size: Vec2) -> Self {
        Self::from_min_max(min, min + size)
    }

    pub(crate) fn from_center_size(center: Pos2, size: Vec2) -> Self {
        Self::from_min_max(center - size * 0.5, center + size * 0.5)
    }

    pub(crate) fn from_two_pos(a: Pos2, b: Pos2) -> Self {
        Self::from_min_max(a.min(b), a.max(b))
    }

    pub(crate) fn from_x_y_ranges(x: RangeInclusive<f32>, y: RangeInclusive<f32>) -> Self {
        Self::from_min_max(pos2(*x.start(), *y.start()), pos2(*x.end(), *y.end()))
    }

    pub(crate) fn with_min_x(mut self, x: f32) -> Self {
        self.min.x = x;
        self
    }

    pub(crate) fn with_min_y(mut self, y: f32) -> Self {
        self.min.y = y;
        self
    }

    pub(crate) fn with_max_x(mut self, x: f32) -> Self {
        self.max.x = x;
        self
    }

    pub(crate) fn with_max_y(mut self, y: f32) -> Self {
        self.max.y = y;
        self
    }

    pub(crate) fn expand(self, by: f32) -> Self {
        self.expand2(Vec2::splat(by))
    }

    pub(crate) fn expand2(self, by: Vec2) -> Self {
        Self::from_min_max(self.min - by, self.max + by)
    }

    pub(crate) fn shrink(self, by: f32) -> Self {
        self.shrink2(Vec2::splat(by))
    }

    pub(crate) fn shrink2(self, by: Vec2) -> Self {
        Self::from_min_max(self.min + by, self.max - by)
    }

    pub(crate) fn translate(self, by: Vec2) -> Self {
        Self::from_min_size(self.min + by, self.size())
    }

    pub(crate) fn intersects(self, other: Self) -> bool {
        self.min.x <= other.max.x
            && other.min.x <= self.max.x
            && self.min.y <= other.max.y
            && other.min.y <= self.max.y
    }

    /// Both edges belong to it.
    pub(crate) fn contains(self, at: Pos2) -> bool {
        self.min.x <= at.x && at.x <= self.max.x && self.min.y <= at.y && at.y <= self.max.y
    }

    pub(crate) fn contains_rect(self, other: Self) -> bool {
        self.contains(other.min) && self.contains(other.max)
    }

    pub(crate) fn union(self, other: Self) -> Self {
        Self::from_min_max(self.min.min(other.min), self.max.max(other.max))
    }

    pub(crate) fn intersect(self, other: Self) -> Self {
        Self::from_min_max(self.min.max(other.min), self.max.min(other.max))
    }

    pub(crate) fn center(self) -> Pos2 {
        pos2(
            (self.min.x + self.max.x) / 2.0,
            (self.min.y + self.max.y) / 2.0,
        )
    }

    pub(crate) fn size(self) -> Vec2 {
        self.max - self.min
    }

    pub(crate) fn width(self) -> f32 {
        self.max.x - self.min.x
    }

    pub(crate) fn height(self) -> f32 {
        self.max.y - self.min.y
    }

    pub(crate) fn area(self) -> f32 {
        self.width() * self.height()
    }

    /// 0 inside.
    pub(crate) fn distance_sq_to_pos(self, at: Pos2) -> f32 {
        if self.is_negative() {
            return f32::INFINITY;
        }
        let off = |min: f32, v: f32, max: f32| (min - v).max(v - max).max(0.0);
        let by = vec2(
            off(self.min.x, at.x, self.max.x),
            off(self.min.y, at.y, self.max.y),
        );
        by.length_sq()
    }

    pub(crate) fn is_negative(self) -> bool {
        self.max.x < self.min.x || self.max.y < self.min.y
    }

    pub(crate) fn is_positive(self) -> bool {
        self.min.x < self.max.x && self.min.y < self.max.y
    }

    pub(crate) fn is_finite(self) -> bool {
        self.min.is_finite() && self.max.is_finite()
    }

    pub(crate) fn left(self) -> f32 {
        self.min.x
    }

    pub(crate) fn right(self) -> f32 {
        self.max.x
    }

    pub(crate) fn top(self) -> f32 {
        self.min.y
    }

    pub(crate) fn bottom(self) -> f32 {
        self.max.y
    }

    pub(crate) fn left_top(self) -> Pos2 {
        self.min
    }

    pub(crate) fn center_top(self) -> Pos2 {
        pos2(self.center().x, self.min.y)
    }

    pub(crate) fn right_top(self) -> Pos2 {
        pos2(self.max.x, self.min.y)
    }

    pub(crate) fn left_center(self) -> Pos2 {
        pos2(self.min.x, self.center().y)
    }

    pub(crate) fn right_center(self) -> Pos2 {
        pos2(self.max.x, self.center().y)
    }

    pub(crate) fn left_bottom(self) -> Pos2 {
        pos2(self.min.x, self.max.y)
    }

    pub(crate) fn center_bottom(self) -> Pos2 {
        pos2(self.center().x, self.max.y)
    }

    pub(crate) fn right_bottom(self) -> Pos2 {
        self.max
    }

    /// To 1/32 of a point, so that sums of places do not drift.
    pub(crate) fn round_ui(self) -> Self {
        let round = |v: f32| (v * 32.0).round() / 32.0;
        Self::from_min_max(self.min.map(round), self.max.map(round))
    }
}

/// Which point of a thing is at the place given for it: 0 left or top, 1 right or bottom.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Align2(pub Vec2);

impl Align2 {
    pub(crate) const LEFT_TOP: Self = Self(vec2(0.0, 0.0));
    pub(crate) const CENTER_TOP: Self = Self(vec2(0.5, 0.0));
    pub(crate) const RIGHT_TOP: Self = Self(vec2(1.0, 0.0));
    pub(crate) const LEFT_CENTER: Self = Self(vec2(0.0, 0.5));
    pub(crate) const CENTER_CENTER: Self = Self(vec2(0.5, 0.5));
    pub(crate) const RIGHT_CENTER: Self = Self(vec2(1.0, 0.5));
    pub(crate) const LEFT_BOTTOM: Self = Self(vec2(0.0, 1.0));
    pub(crate) const CENTER_BOTTOM: Self = Self(vec2(0.5, 1.0));
    pub(crate) const RIGHT_BOTTOM: Self = Self(vec2(1.0, 1.0));
}
