//! Where the light of each mesh goes in the image.
use crate::scene::Target;
use anyhow::{ensure, Context, Result};
use axiom_core::lightmap::MAX_LIGHTMAP_SIDE;
use glam::Vec2;

/// Texels between two meshes, on each side of each.
const EDGE: u32 = 1;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rect {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

impl Rect {
    /// A place of TEXCOORD_1 in texels of this rectangle. 0 and 1 are the centres of its outermost
    /// texels, so that nothing of a neighbour is mixed in there.
    pub fn texels(&self, uv: Vec2) -> Vec2 {
        uv * Vec2::new((self.width - 1) as f32, (self.height - 1) as f32) + 0.5
    }

    /// `render.lightmap.scale_offset` in an image of this size.
    pub fn scale_offset(&self, width: u32, height: u32) -> [f32; 4] {
        let size = Vec2::new(width as f32, height as f32);
        let scale = Vec2::new((self.width - 1) as f32, (self.height - 1) as f32) / size;
        let offset = (Vec2::new(self.x as f32, self.y as f32) + 0.5) / size;
        [scale.x, scale.y, offset.x, offset.y]
    }
}

/// Texels a mesh needs across and down for `density` of them per meter on the average.
pub fn size(target: &Target, density: f32) -> Result<(u32, u32)> {
    let (mut along, mut total) = (Vec2::ZERO, 0.0);
    for (p, uv) in target.corners.iter().zip(&target.uv) {
        let inside =
            |v: &Vec2| v.cmpge(Vec2::splat(-1e-3)).all() && v.cmple(Vec2::splat(1.001)).all();
        ensure!(
            uv.iter().all(inside),
            "{}: its TEXCOORD_1 leaves the square from 0 to 1",
            target.id
        );
        let (e1, e2) = (p[1] - p[0], p[2] - p[0]);
        let (d1, d2) = (uv[1] - uv[0], uv[2] - uv[0]);
        let det = d1.perp_dot(d2);
        let area = e1.cross(e2).length();
        if det.abs() < 1e-12 || area == 0.0 {
            continue;
        }
        // Meters per unit of u and of v.
        let across = (e1 * d2.y - e2 * d1.y) / det;
        let down = (e2 * d1.x - e1 * d2.x) / det;
        along += Vec2::new(across.length(), down.length()) * area;
        total += area;
    }
    ensure!(
        total > 0.0,
        "{}: its TEXCOORD_1 has no area: every triangle is a point or a line in it",
        target.id
    );
    let texels = (along / total * density).ceil() + 1.0;
    let largest = MAX_LIGHTMAP_SIDE - 2 * EDGE;
    ensure!(
        texels.max_element() <= largest as f32,
        "{}: needs {} x {} texels, more than {largest}: lower texels_per_meter",
        target.id,
        texels.x,
        texels.y
    );
    Ok((texels.x.max(2.0) as u32, texels.y.max(2.0) as u32))
}

/// Rows of rectangles, the highest first.
fn shelves(sizes: &[(u32, u32)], order: &[usize], width: u32) -> Option<(Vec<Rect>, u32)> {
    let mut rects = vec![
        Rect {
            x: 0,
            y: 0,
            width: 0,
            height: 0
        };
        sizes.len()
    ];
    let (mut x, mut y, mut row) = (0, 0, 0);
    for &i in order {
        let (w, h) = (sizes[i].0 + 2 * EDGE, sizes[i].1 + 2 * EDGE);
        if x + w > width {
            (x, y, row) = (0, y + row, 0);
        }
        if w > width || y + h > MAX_LIGHTMAP_SIDE {
            return None;
        }
        rects[i] = Rect {
            x: x + EDGE,
            y: y + EDGE,
            width: sizes[i].0,
            height: sizes[i].1,
        };
        x += w;
        row = row.max(h);
    }
    Some((rects, y + row))
}

/// A place for each size, and the size of the smallest image found for all of them.
pub fn pack(sizes: &[(u32, u32)]) -> Result<(Vec<Rect>, u32, u32)> {
    let mut order: Vec<usize> = (0..sizes.len()).collect();
    order.sort_by_key(|&i| {
        (
            std::cmp::Reverse(sizes[i].1),
            std::cmp::Reverse(sizes[i].0),
            i,
        )
    });
    (3..=MAX_LIGHTMAP_SIDE.ilog2())
        .map(|p| 1 << p)
        .filter_map(|width| shelves(sizes, &order, width).map(|(rects, h)| (rects, width, h)))
        .min_by_key(|(_, w, h)| (w * h, w.abs_diff(*h)))
        .with_context(|| {
            format!("the targets do not fit into one map of {MAX_LIGHTMAP_SIDE} x {MAX_LIGHTMAP_SIDE} texels: lower texels_per_meter")
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use glam::Vec3;

    fn quad(width: f32, depth: f32, uv: f32) -> Target {
        let p = |x: f32, z: f32| Vec3::new(x * width, 0.0, z * depth);
        let t = |x: f32, z: f32| Vec2::new(x, z) * uv;
        Target {
            id: "quad".into(),
            corners: vec![[p(0.0, 0.0), p(0.0, 1.0), p(1.0, 1.0)]],
            normals: vec![[Vec3::Y; 3]],
            uv: vec![[t(0.0, 0.0), t(0.0, 1.0), t(1.0, 1.0)]],
        }
    }

    #[test]
    fn a_mesh_gets_its_texels_per_meter() {
        assert_eq!(size(&quad(4.0, 2.0, 1.0), 8.0).unwrap(), (33, 17));
        // Half of the square: the same density needs twice the image.
        assert_eq!(size(&quad(4.0, 2.0, 0.5), 8.0).unwrap(), (65, 33));
        assert_eq!(size(&quad(0.01, 0.01, 1.0), 1.0).unwrap(), (2, 2));
        let error = |t: &Target, density| size(t, density).unwrap_err().to_string();
        assert!(error(&quad(4.0, 2.0, 1.0), 600.0).contains("texels_per_meter"));
        assert!(error(&quad(4.0, 2.0, 1.5), 8.0).contains("leaves the square"));
        assert!(error(&quad(4.0, 2.0, 0.0), 8.0).contains("no area"));
    }

    #[test]
    fn meshes_do_not_touch_in_the_image() {
        let sizes: Vec<_> = (0..60).map(|i| (3 + i * 7 % 50, 2 + i * 13 % 40)).collect();
        let (rects, width, height) = pack(&sizes).unwrap();
        for (i, a) in rects.iter().enumerate() {
            assert_eq!((a.width, a.height), sizes[i]);
            assert!(a.x >= 1 && a.y >= 1);
            assert!(a.x + a.width < width && a.y + a.height < height);
            for b in &rects[..i] {
                let apart = |a0, a1, b0, b1| a0 >= b1 + 2 || b0 >= a1 + 2;
                assert!(
                    apart(a.x, a.x + a.width, b.x, b.x + b.width)
                        || apart(a.y, a.y + a.height, b.y, b.y + b.height),
                    "{a:?} {b:?}"
                );
            }
        }
        let used: u32 = sizes.iter().map(|(w, h)| w * h).sum();
        assert!(width * height < used * 2, "{width} x {height} for {used}");
        assert!(pack(&[(2046, 1500), (2046, 1500)]).is_err());
        assert!(pack(&[(2046, 2046)]).is_ok());
    }

    #[test]
    fn the_corners_of_the_square_are_texel_centres() {
        let rect = Rect {
            x: 5,
            y: 9,
            width: 4,
            height: 3,
        };
        assert_eq!(rect.texels(Vec2::ZERO), Vec2::splat(0.5));
        assert_eq!(rect.texels(Vec2::ONE), Vec2::new(3.5, 2.5));
        let [sx, sy, ox, oy] = rect.scale_offset(16, 32);
        let texel = |u: f32, v: f32| ((u * sx + ox) * 16.0, (v * sy + oy) * 32.0);
        assert_eq!(texel(0.0, 0.0), (5.5, 9.5));
        assert_eq!(texel(1.0, 1.0), (8.5, 11.5));
    }
}
