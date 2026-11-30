use super::PatchInfo;

pub(super) struct Topology {
    pub uv: Vec<[f32; 2]>,
    pub indices: Vec<u32>,
}

impl Topology {
    pub fn new(info: PatchInfo, factors: [f32; 4], continuous: bool) -> Self {
        let mut uv = Vec::new();
        let mut indices = Vec::new();
        // Match each boundary to its own subdivision grid, including edges adjacent
        // to patches with a different interior density.
        let edges = factors.map(|factor| {
            if continuous {
                (factor.ceil() as u32) | 1
            } else {
                factor as u32
            }
        });
        let coord = |n: u32, fraction: f32, edge: usize| {
            let index = (fraction * n as f32).round() as u32;
            if !continuous || index == 0 || index == n {
                return index as f32 / n as f32;
            }
            // Keep the inner segments equal and let the two end segments grow
            // symmetrically as the factor changes between adjacent odd counts.
            (0.5 + (index as f32 - 0.5 * n as f32) / factors[edge]).clamp(0., 1.)
        };
        let snap = |x, edge: usize| coord(edges[edge], x, edge);
        match info {
            PatchInfo::Rect(_) => {
                let nx = edges[0].max(edges[2]);
                let ny = edges[1].max(edges[3]);
                for y in 0..=ny {
                    for x in 0..=nx {
                        let mut u = x as f32 / nx as f32;
                        let mut v = y as f32 / ny as f32;
                        if y == 0 {
                            u = snap(u, 0)
                        } else if y == ny {
                            u = snap(u, 2)
                        }
                        if x == 0 {
                            v = snap(v, 3)
                        } else if x == nx {
                            v = snap(v, 1)
                        }
                        if continuous && x > 0 && x < nx && y > 0 && y < ny {
                            let lower = snap(u, 0);
                            let upper = snap(u, 2);
                            let left = snap(v, 3);
                            let right = snap(v, 1);
                            (u, v) = (lower + (upper - lower) * v, left + (right - left) * u);
                        }
                        uv.push([u, v]);
                        if x < nx && y < ny {
                            let a = y * (nx + 1) + x;
                            let b = a + nx + 1;
                            indices.extend([a, a + 1, b, a + 1, b + 1, b]);
                        }
                    }
                }
            }
            PatchInfo::Tri(_) => {
                let n = edges[0].max(edges[1]).max(edges[2]);
                for y in 0..=n {
                    let start = uv.len() as u32;
                    for x in 0..=n - y {
                        let mut u = x as f32 / n as f32;
                        let mut v = y as f32 / n as f32;
                        if x == 0 {
                            v = snap(v, 0)
                        } else if y == 0 {
                            u = snap(u, 2)
                        } else if x + y == n {
                            u = snap(u, 1);
                            v = 1. - u;
                        }
                        uv.push([u, v]);
                        if x + y < n {
                            let a = start + x;
                            let b = a + (n - y + 1);
                            indices.extend([a, a + 1, b]);
                            if x + y + 1 < n {
                                indices.extend([a + 1, b + 1, b]);
                            }
                        }
                    }
                }
            }
        }
        Self { uv, indices }
    }
}

fn binomial(n: usize, k: usize) -> f32 {
    const COEFFICIENTS: [[u8; 6]; 6] = [
        [1, 0, 0, 0, 0, 0],
        [1, 1, 0, 0, 0, 0],
        [1, 2, 1, 0, 0, 0],
        [1, 3, 3, 1, 0, 0],
        [1, 4, 6, 4, 1, 0],
        [1, 5, 10, 10, 5, 1],
    ];
    f32::from(COEFFICIENTS[n][k])
}

fn curve(basis: u32, degree: usize, count: usize, t: f32) -> (usize, [f32; 6]) {
    let mut w = [0.; 6];
    if basis == 0 {
        for (i, weight) in w.iter_mut().enumerate().take(degree + 1) {
            *weight = binomial(degree, i) * t.powi(i as i32) * (1. - t).powi((degree - i) as i32);
        }
        return (0, w);
    }
    let spans = count - degree;
    let p = t * spans as f32;
    let start = (p as usize).min(spans - 1);
    let f = p - start as f32;
    if basis == 2 {
        let f2 = f * f;
        let f3 = f2 * f;
        w[..4].copy_from_slice(&[
            (-f + 2. * f2 - f3) * 0.5,
            1. - 2.5 * f2 + 1.5 * f3,
            (f + 4. * f2 - 3. * f3) * 0.5,
            (-f2 + f3) * 0.5,
        ]);
    } else {
        // Cox–de Boor on the equally spaced, non-clamped knot vector.
        w[0] = 1.;
        for level in 1..=degree {
            let mut saved = 0.;
            for (r, weight) in w[..level].iter_mut().enumerate() {
                let term = *weight / level as f32;
                *weight = saved + (r as f32 + 1. - f) * term;
                saved = (f + (level - r - 1) as f32) * term;
            }
            w[level] = saved;
        }
    }
    (start, w)
}

pub(super) fn weights(info: PatchInfo, [u, v]: [f32; 2]) -> Vec<(usize, f32)> {
    let mut result = Vec::with_capacity(36);
    match info {
        PatchInfo::Rect(r) => {
            let n = r.degree as usize;
            let width = r.width as usize;
            let (x, col) = curve(r.basis, n, width, u);
            let (y, row) = curve(r.basis, n, r.height as usize, v);
            for (j, b) in row.into_iter().take(n + 1).enumerate() {
                for (i, a) in col.into_iter().take(n + 1).enumerate() {
                    if a * b != 0. {
                        result.push(((j + y) * width + i + x, a * b))
                    }
                }
            }
        }
        PatchInfo::Tri(t) => {
            let n = t.degree as usize;
            let w = (1. - u - v).max(0.);
            for row in 0..=n {
                for col in 0..=row {
                    let coeff = binomial(n, row) * binomial(row, col);
                    let weight = coeff
                        * w.powi((n - row) as i32)
                        * u.powi((row - col) as i32)
                        * v.powi(col as i32);
                    if weight != 0. {
                        result.push((row * (row + 1) / 2 + col, weight));
                    }
                }
            }
        }
    }
    result
}

pub(super) fn derivatives(
    info: PatchInfo,
    [u, v]: [f32; 2],
    values: &[[f32; 4]],
) -> ([f32; 4], [f32; 4]) {
    let mut du = [0.; 4];
    let mut dv = [0.; 4];
    match info {
        PatchInfo::Rect(r) => {
            let n = r.degree as usize;
            let width = r.width as usize;
            let (x, col) = curve(r.basis, n, width, u);
            let (y, row) = curve(r.basis, n, r.height as usize, v);
            let dc = derivative_curve(r.basis, n, width, u);
            let dr = derivative_curve(r.basis, n, r.height as usize, v);
            for j in 0..=n {
                for i in 0..=n {
                    let control = values[(j + y) * width + i + x];
                    for lane in 0..4 {
                        du[lane] += control[lane] * dc[i] * row[j];
                        dv[lane] += control[lane] * col[i] * dr[j];
                    }
                }
            }
        }
        PatchInfo::Tri(t) => {
            let n = t.degree as usize;
            let w = (1. - u - v).max(0.);
            for row in 0..n {
                let start = row * (row + 1) / 2;
                for col in 0..=row {
                    let a = start + col;
                    let b = a + row + 1;
                    let weight = n as f32
                        * binomial(n - 1, row)
                        * binomial(row, col)
                        * w.powi((n - 1 - row) as i32)
                        * u.powi((row - col) as i32)
                        * v.powi(col as i32);
                    for lane in 0..4 {
                        du[lane] += (values[b][lane] - values[a][lane]) * weight;
                        dv[lane] += (values[b + 1][lane] - values[a][lane]) * weight;
                    }
                }
            }
        }
    }
    (du, dv)
}

fn derivative_curve(basis: u32, n: usize, count: usize, t: f32) -> [f32; 6] {
    let spans = (count - n) as f32;
    let mut d = [0.; 6];
    if basis == 2 {
        let p = t * spans;
        let f = p - (p.floor().min(spans - 1.));
        let f2 = f * f;
        for (dst, coefficient) in d.iter_mut().zip([
            -1. + 4. * f - 3. * f2,
            -10. * f + 9. * f2,
            1. + 8. * f - 9. * f2,
            -2. * f + 3. * f2,
        ]) {
            *dst = coefficient * 0.5 * spans;
        }
    } else {
        let (_, lower) = curve(basis, n - 1, count - 1, t);
        let scale = if basis == 0 { n as f32 } else { spans };
        for i in 0..=n {
            let left = if i > 0 { lower[i - 1] } else { 0. };
            let right = if i < n { lower[i] } else { 0. };
            d[i] = (left - right) * scale;
        }
    }
    d
}

#[cfg(test)]
mod tests {
    use super::super::{RectPatchInfo, TriPatchInfo};
    use super::*;

    #[test]
    fn splines_and_bezier_patches_have_the_documented_control_point_order() {
        let (_, w) = curve(0, 3, 4, 0.5);
        assert_eq!(&w[..4], &[0.125, 0.375, 0.375, 0.125]);
        let (_, w) = curve(1, 3, 4, 0.);
        for (actual, expected) in w.into_iter().zip([1. / 6., 4. / 6., 1. / 6., 0.]) {
            assert!((actual - expected).abs() < 1e-6);
        }
        let (first, w) = curve(2, 3, 6, 1.);
        assert_eq!(first, 2);
        assert_eq!(&w[..4], &[0., 0., 1., 0.]);
        let tri = PatchInfo::Tri(TriPatchInfo {
            start_vertex_offset: 7,
            num_vertices: 10,
            degree: 3,
            basis: 0,
        });
        assert_eq!(weights(tri, [0., 0.]), [(0, 1.)]);
        assert_eq!(weights(tri, [1., 0.]), [(6, 1.)]);
        assert_eq!(weights(tri, [0., 1.]), [(9, 1.)]);
        for uv in [[0.5, 0.5], [0.2, 0.3], [0.31, 0.63]] {
            let sum: f32 = weights(tri, uv).iter().map(|pair| pair.1).sum();
            assert!((sum - 1.).abs() < 1e-6);
        }
        let rect = PatchInfo::Rect(RectPatchInfo {
            start_vertex_offset_width: 1,
            start_vertex_offset_height: 2,
            width: 4,
            height: 4,
            stride: 5,
            degree: 3,
            basis: 0,
        });
        assert_eq!(&rect.control_indices().unwrap()[..5], &[11, 12, 13, 14, 16]);
        let mesh = Topology::new(rect, [2., 3., 4., 2.], false);
        let fractional = Topology::new(rect, [2.; 4], true);
        assert_eq!(
            &fractional.uv[..4],
            &[[0., 0.], [0.25, 0.], [0.75, 0.], [1., 0.]]
        );
        let near = Topology::new(rect, [3.001; 4], true);
        assert!(near.uv[1][0] < 0.001);
        assert!((near.uv[2][0] - 1. / 3.).abs() < 0.001);
        assert_eq!(mesh.indices.len(), 4 * 3 * 6);
        assert_eq!(
            &mesh.uv[..5],
            &[[0., 0.], [0.5, 0.], [0.5, 0.], [1., 0.], [1., 0.]]
        );
    }
}
