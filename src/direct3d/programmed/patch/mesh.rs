use super::{Basis, Shape};
use crate::{
    direct3d::programmed::{Error, Result},
    shaders::VertexLayout,
};
use std::rc::Rc;

#[derive(Clone)]
pub(super) struct Mesh {
    pub vertices: Rc<[u8]>,
    pub indices: Rc<[u8]>,
    pub stride: u32,
}
pub(super) fn build(
    shape: Shape,
    layout: &VertexLayout,
    controls: &[u8],
    stride: u32,
    offset: u32,
    edges: [u32; 4],
) -> Result<Mesh> {
    let attrs = layout.attributes();
    if attrs.iter().any(|f| f.stream != 0 || f.method != 0) {
        return Err(Error::NOT_AVAILABLE);
    }
    let out_stride = layout.stride(0);
    if out_stride == 0 || stride < out_stride {
        return Err(Error::INVALID_CALL);
    }
    let (degree, basis, columns, rows, row_pitch, first) = shape.grid()?;
    let triangle = matches!(shape, Shape::Triangle(_));
    let count = if triangle {
        (degree + 1) * (degree + 2) / 2
    } else {
        rows
    };
    let last = if triangle {
        u64::from(first) + (count - 1) as u64
    } else {
        u64::from(first) + (rows - 1) as u64 * u64::from(row_pitch) + (columns - 1) as u64
    };
    let end = last
        .checked_mul(u64::from(stride))
        .and_then(|n| n.checked_add(u64::from(offset) + u64::from(out_stride)));
    if end.is_none_or(|end| end > controls.len() as u64) {
        return Err(Error::INVALID_CALL);
    }
    let (uv, indices) = lattice(edges, triangle);
    let size = uv
        .len()
        .checked_mul(out_stride as usize)
        .ok_or(Error::OUT_OF_MEMORY)?;
    let mut out = Vec::new();
    out.try_reserve_exact(size)
        .map_err(|_| Error::OUT_OF_MEMORY)?;
    out.resize(size, 0);
    for ([u, v], vertex) in uv
        .into_iter()
        .zip(out.chunks_exact_mut(out_stride as usize))
    {
        let mut weights = [(0u64, 0.0f32); 36];
        let mut n = 0;
        if triangle {
            for row in 0..=degree {
                for col in 0..=row {
                    let b = binomial(degree, row) * binomial(row, col);
                    let weight = b
                        * (1.0 - u - v).max(0.0).powi((degree - row) as i32)
                        * u.powi((row - col) as i32)
                        * v.powi(col as i32);
                    weights[n] = (u64::from(first) + n as u64, weight);
                    n += 1;
                }
            }
        } else {
            let (x0, wx) = basis_weights(basis, degree, columns, u);
            let (y0, wy) = basis_weights(basis, degree, rows, v);
            for (y, cy) in wy.iter().enumerate().take(degree + 1) {
                for (x, cx) in wx.iter().enumerate().take(degree + 1) {
                    let index =
                        u64::from(first) + (y0 + y) as u64 * u64::from(row_pitch) + (x0 + x) as u64;
                    weights[n] = (index, cx * cy);
                    n += 1;
                }
            }
        }
        for f in attrs {
            let mut result = [0.; 4];
            for &(index, coeff) in &weights[..n] {
                if coeff == 0.0 {
                    continue;
                }
                let byte =
                    (u64::from(offset) + index * u64::from(stride) + u64::from(f.offset)) as usize;
                let values = f.format.unpack(&controls[byte..])?;
                for (o, c) in result.iter_mut().zip(values) {
                    *o += coeff * c;
                }
            }
            f.format
                .pack(&mut vertex[usize::from(f.offset)..], result, 15)?;
        }
    }
    Ok(Mesh {
        vertices: out.into(),
        indices: indices.into(),
        stride: out_stride,
    })
}

fn binomial(n: usize, k: usize) -> f32 {
    const C: [[u8; 6]; 6] = [
        [1, 0, 0, 0, 0, 0],
        [1, 1, 0, 0, 0, 0],
        [1, 2, 1, 0, 0, 0],
        [1, 3, 3, 1, 0, 0],
        [1, 4, 6, 4, 1, 0],
        [1, 5, 10, 10, 5, 1],
    ];
    f32::from(C[n][k])
}

fn basis_weights(basis: Basis, degree: usize, size: usize, coord: f32) -> (usize, [f32; 6]) {
    let spans = size - degree;
    let scaled = coord * spans as f32;
    let start = (scaled as usize).min(spans - 1);
    let t = scaled - start as f32;
    let mut w = [0.0; 6];
    match basis {
        Basis::Bezier => {
            for (k, weight) in w.iter_mut().enumerate().take(degree + 1) {
                *weight =
                    binomial(degree, k) * (1. - t).powi((degree - k) as i32) * t.powi(k as i32);
            }
        }
        Basis::BSpline => {
            // Cox-de Boor on a uniform knot vector, restricted to the active span.
            w[0] = 1.;
            for order in 1..=degree {
                let mut left = 0.;
                for (k, weight) in w.iter_mut().enumerate().take(order) {
                    let previous = *weight / order as f32;
                    *weight = left + (k as f32 + 1. - t) * previous;
                    left = (t + (order - k - 1) as f32) * previous;
                }
                w[order] = left;
            }
        }
        Basis::Interpolate => {
            // Cubic Catmull-Rom interpolates the two central control points.
            let t2 = t * t;
            let t3 = t2 * t;
            w[..4].copy_from_slice(&[
                (-t + 2. * t2 - t3) * 0.5,
                1. + (-5. * t2 + 3. * t3) * 0.5,
                (t + 4. * t2 - 3. * t3) * 0.5,
                (-t2 + t3) * 0.5,
            ]);
        }
    }
    (start, w)
}

fn lattice(edges: [u32; 4], tri: bool) -> (Vec<[f32; 2]>, Vec<u8>) {
    let (nx, ny) = if tri {
        let m = *edges[..3].iter().max().unwrap();
        (m, m)
    } else {
        (edges[0].max(edges[2]), edges[1].max(edges[3]))
    };
    let mut uv = Vec::with_capacity(((ny + 1) * (nx + 1)) as usize);
    let mut indices = Vec::with_capacity((nx * ny * 24) as usize);
    let quantize = |i: u32, total: u32, n: u32| ((i * n + total / 2) / total) as f32 / n as f32;
    let mut prev = 0;
    for y in 0..=ny {
        let start = uv.len() as u32;
        let xmax = if tri { nx - y } else { nx };
        for x in 0..=xmax {
            let mut u = x as f32 / nx as f32;
            let mut v = y as f32 / ny as f32;
            if tri {
                if x == 0 {
                    v = quantize(y, ny, edges[0]);
                } else if x + y == nx {
                    v = quantize(y, ny, edges[1]);
                    u = 1. - v;
                } else if y == 0 {
                    u = quantize(x, nx, edges[2]);
                }
            } else {
                if y == 0 || y == ny {
                    u = quantize(x, nx, edges[if y == 0 { 0 } else { 2 }]);
                }
                if x == 0 || x == nx {
                    v = quantize(y, ny, edges[if x == 0 { 3 } else { 1 }]);
                }
            }
            uv.push([u, v]);
        }
        if y != 0 {
            for x in 0..=xmax {
                let a = prev + x;
                let b = start + x;
                let mut emit = |i: u32, j: u32, k: u32| {
                    let [a, b, c] = [i, j, k].map(|n| uv[n as usize]);
                    if (b[0] - a[0]) * (c[1] - a[1]) != (c[0] - a[0]) * (b[1] - a[1]) {
                        for n in [i, j, k] {
                            indices.extend_from_slice(&n.to_le_bytes());
                        }
                    }
                };
                if x < xmax || tri {
                    emit(a, a + 1, b);
                }
                if x < xmax {
                    emit(a + 1, b + 1, b);
                }
            }
        }
        prev = start;
    }
    (uv, indices)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn surfaces_preserve_constant_attributes_and_exact_edge_segment_counts() {
        for basis in [Basis::Bezier, Basis::BSpline, Basis::Interpolate] {
            for t in [0., 0.2, 0.5, 1.] {
                let (_, w) = basis_weights(basis, 3, 4, t);
                assert!((w.iter().sum::<f32>() - 1.).abs() < 1e-6);
            }
        }
        let (uv, indices) = lattice([4, 3, 2, 1], false);
        let edge = uv
            .iter()
            .filter(|p| p[1] == 1.)
            .map(|p| p[0].to_bits())
            .collect::<std::collections::BTreeSet<_>>();
        assert_eq!(edge.len(), 3);
        assert!(indices.len().is_multiple_of(12));
        assert_eq!(lattice([3; 4], true).1.len(), 9 * 12);
    }
}
