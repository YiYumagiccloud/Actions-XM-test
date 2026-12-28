//! The shadow of the sun is kept in four square maps. Each belongs to a slice of what the camera sees, from one distance to the next,
//! but a slice seen from the sun has the shape of a wedge, so half of its square or more is never looked at. This finds the
//! part of the square that is.

pub type Point = [f32; 2];
/// Left, top, right, bottom.
pub type Rect = [i32; 4];

/// The matrices of the engine take a point as a row: `point * matrix`, with the shift in the last row.
pub type Matrix = [[f32; 4]; 4];

/// The most strips that a square is cut into.
pub const STRIPS: usize = 16;

/// The camera as the renderer keeps it.
pub struct Camera {
    pub view: Matrix,
    /// Half of the width and of the height of the picture, one metre in front of the camera.
    pub half: [f32; 2],
}

impl Camera {
    /// Turned, not stretched, and somewhere.
    pub fn is_sane(&self) -> bool {
        let row = |i: usize| [self.view[i][0], self.view[i][1], self.view[i][2]];
        let dot = |a: [f32; 3], b: [f32; 3]| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
        (0..3).all(|i| (dot(row(i), row(i)) - 1.0).abs() < 0.01 && dot(row(i), row((i + 1) % 3)).abs() < 0.01)
            && self.view[3][..3].iter().all(|v| v.abs() < 1e6)
            && self.half.iter().all(|h| (0.01..10.0).contains(h))
    }

    /// The eight corners of the slice between two distances, in the world.
    pub fn corners(&self, near: f32, far: f32) -> [[f32; 3]; 8] {
        std::array::from_fn(|i| {
            let depth = if i & 4 == 0 { near } else { far };
            let side = |bit: usize, half: f32| if i & bit == 0 { -half * depth } else { half * depth };
            let seen = [side(1, self.half[0]), side(2, self.half[1]), depth];
            let from: [f32; 3] = std::array::from_fn(|k| seen[k] - self.view[3][k]);
            std::array::from_fn(|j| (0..3).map(|k| from[k] * self.view[j][k]).sum())
        })
    }
}

/// Where points of the world are in a picture of this size, with the matrix that gives 0 to 1 over the whole picture.
pub fn place(points: &[[f32; 3]; 8], matrix: &Matrix, size: [f32; 2]) -> [Point; 8] {
    std::array::from_fn(|i| {
        std::array::from_fn(|k| {
            let at: f32 = (0..3).map(|j| points[i][j] * matrix[j][k]).sum();
            (at + matrix[3][k]) * size[k]
        })
    })
}

/// How far the points reach out of the square, as a part of its width. 0 if they don't.
pub fn outside(points: &[Point; 8], rect: Rect) -> f32 {
    if points.iter().flatten().any(|v| !v.is_finite()) {
        return f32::INFINITY;
    }
    let [left, top, right, bottom] = rect.map(|v| v as f32);
    let most = points.iter().fold(0.0f32, |most, p| most.max(left - p[0]).max(p[0] - right).max(top - p[1]).max(p[1] - bottom));
    most / (right - left).max(1.0)
}

/// The strips of the square that hold the shape around the points, with a margin in pixels.
pub fn strips(points: &[Point; 8], rect: Rect, margin: f32) -> ([Rect; STRIPS], usize) {
    let mut out = [[0; 4]; STRIPS];
    let mut count = 0;
    let [left, top, right, bottom] = rect;
    for i in 0..STRIPS as i32 {
        let edge = |i: i32| top + (bottom - top) * i / STRIPS as i32;
        let (from, to) = (edge(i), edge(i + 1));
        let (low, high) = (from as f32 - margin, to as f32 + margin);
        // Every line between two of the points is inside of the shape, and its outline is among them.
        let (mut least, mut most) = (f32::INFINITY, f32::NEG_INFINITY);
        for a in 0..points.len() {
            for b in a..points.len() {
                let ([ax, ay], [bx, by]) = (points[a], points[b]);
                if ay.max(by) < low || ay.min(by) > high {
                    continue;
                }
                let along = |y: f32| if (by - ay).abs() < 1e-3 { ax } else { ax + (bx - ax) * ((y - ay) / (by - ay)).clamp(0.0, 1.0) };
                let ends = if (by - ay).abs() < 1e-3 { [ax, bx] } else { [along(low), along(high)] };
                for x in ends {
                    least = least.min(x);
                    most = most.max(x);
                }
            }
        }
        if least > most {
            continue;
        }
        let (x0, x1) = (((least - margin).floor() as i32).max(left), ((most + margin).ceil() as i32).min(right));
        if x0 < x1 {
            out[count] = [x0, from, x1, to];
            count += 1;
        }
    }
    (out, count)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Looks along +z from (10, 2, -5).
    fn camera() -> Camera {
        let view = [[1.0, 0.0, 0.0, 0.0], [0.0, 1.0, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0], [-10.0, -2.0, 5.0, 1.0]];
        Camera { view, half: [0.8, 0.45] }
    }

    /// Turned by an angle around the upright axis.
    fn turned(angle: f32) -> Camera {
        let (s, c) = angle.sin_cos();
        Camera { view: [[c, 0.0, s, 0.0], [0.0, 1.0, 0.0, 0.0], [-s, 0.0, c, 0.0], [3.0, 1.0, 7.0, 1.0]], half: [0.8, 0.45] }
    }

    #[test]
    fn corners_are_in_front_of_the_camera() {
        assert!(camera().is_sane());
        let c = camera().corners(1.0, 100.0);
        assert_eq!(c[0], [10.0 - 0.8, 2.0 - 0.45, -4.0]);
        assert_eq!(c[7], [10.0 + 80.0, 2.0 + 45.0, 95.0]);
    }

    #[test]
    fn corners_go_back_through_the_view() {
        for angle in [0.3f32, 1.7, -2.2] {
            let camera = turned(angle);
            assert!(camera.is_sane());
            for (i, w) in camera.corners(2.0, 50.0).iter().enumerate() {
                let seen: Vec<f32> = (0..3).map(|k| (0..3).map(|j| w[j] * camera.view[j][k]).sum::<f32>() + camera.view[3][k]).collect();
                let depth = if i < 4 { 2.0 } else { 50.0 };
                assert!((seen[2] - depth).abs() < 0.01, "{seen:?}");
                assert!((seen[0].abs() - 0.8 * depth).abs() < 0.01 && (seen[1].abs() - 0.45 * depth).abs() < 0.01, "{seen:?}");
            }
        }
    }

    #[test]
    fn a_stretched_camera_is_not_trusted() {
        let mut c = camera();
        c.view[0][0] = 2.0;
        assert!(!c.is_sane());
        c.view[0][0] = f32::NAN;
        assert!(!c.is_sane());
    }

    /// Everything between the corners has to be in one of the strips.
    #[test]
    fn strips_hold_the_whole_shape() {
        let rect = [8192, 0, 12288, 4096];
        for angle in 0..24 {
            let camera = turned(angle as f32 * 0.26);
            let points = camera.corners(20.0, 90.0);
            // Seen from above, 100 m around the middle of the slice.
            let middle: [f32; 3] = std::array::from_fn(|k| points.iter().map(|p| p[k]).sum::<f32>() / 8.0);
            let scale = 1.0 / 200.0;
            let m = [
                [scale * 0.25, 0.0, 0.0, 0.0],
                [0.0, 0.0, 0.1, 0.0],
                [0.0, scale * 0.5, 0.0, 0.0],
                [0.625 - middle[0] * scale * 0.25, 0.25 - middle[2] * scale * 0.5, 0.0, 1.0],
            ];
            let placed = place(&points, &m, [16384.0, 8192.0]);
            assert_eq!(outside(&placed, rect), 0.0);
            let (list, count) = strips(&placed, rect, 4.0);
            let list = &list[..count];
            let area: i64 = list.iter().map(|r| i64::from(r[2] - r[0]) * i64::from(r[3] - r[1])).sum();
            assert!(area < 4096 * 4096 / 2, "{area}");
            // Points inside: mixtures of the corners.
            let mut seed = 7u32;
            for _ in 0..2000 {
                let mut weights = [0.0f32; 8];
                for w in &mut weights {
                    seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                    *w = ((seed >> 8) & 0xFFFF) as f32;
                }
                let sum: f32 = weights.iter().sum();
                let p: [f32; 2] = std::array::from_fn(|k| placed.iter().zip(weights).map(|(p, w)| p[k] * w / sum).sum());
                let (x, y) = (p[0] as i32, p[1] as i32);
                assert!(list.iter().any(|r| (r[0]..r[2]).contains(&x) && (r[1]..r[3]).contains(&y)), "{x} {y}");
            }
            for p in placed {
                let (x, y) = (p[0] as i32, p[1] as i32);
                assert!(list.iter().any(|r| (r[0]..r[2]).contains(&x) && (r[1]..r[3]).contains(&y)), "corner {x} {y}");
            }
        }
    }

    #[test]
    fn strips_do_not_overlap_and_stay_inside() {
        let rect = [0, 4096, 4096, 8192];
        let points = [[-500.0, 5000.0], [9000.0, 5100.0], [100.0, 9000.0], [2000.0, 3000.0], [0.0, 0.0], [1.0, 1.0], [2.0, 2.0], [3.0, 3.0]];
        let (list, count) = strips(&points, rect, 10.0);
        for (i, r) in list[..count].iter().enumerate() {
            assert!(r[0] >= rect[0] && r[2] <= rect[2] && r[1] >= rect[1] && r[3] <= rect[3]);
            assert!(i == 0 || r[1] == list[i - 1][3]);
        }
        assert!(outside(&points, rect) > 1.0);
    }

    #[test]
    fn nonsense_is_outside() {
        assert!(outside(&[[f32::NAN, 0.0]; 8], [0, 0, 100, 100]).is_infinite());
        assert!(outside(&[[f32::INFINITY, 0.0]; 8], [0, 0, 100, 100]).is_infinite());
    }
}
