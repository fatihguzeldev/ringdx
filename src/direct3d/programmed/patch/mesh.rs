use super::{Backend, Basis, BufferData, Controls, Gather, Shape};
use crate::direct3d::programmed::{Error, Result};
use crate::graphics::modern::BufferMemory;
use std::rc::Rc;

#[derive(Clone)]
pub(super) struct Mesh {
    pub vertices: BufferData,
    pub indices: Rc<[u8]>,
    pub stride: u32,
}
pub(super) fn build(
    backend: &mut impl Backend,
    input: &Controls,
    edges: [f32; 4],
    continuous: bool,
) -> Result<Mesh> {
    let attrs = input.layout.layout().attributes();
    let physical = input.physical.layout();
    let out_stride = physical.stride(0);
    let shape = input.shape;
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
    for field in attrs.iter().filter(|f| f.method != 4) {
        let stream = input.streams[usize::from(field.stream)]
            .as_ref()
            .ok_or(Error::INVALID_CALL)?;
        let extent = u32::from(field.offset) + u32::from(field.format.bytes());
        let end = last
            .checked_mul(u64::from(stream.stride))
            .and_then(|n| n.checked_add(u64::from(stream.offset) + u64::from(extent)));
        if stream.stride < extent || end.is_none_or(|end| end > u64::from(stream.bytes.size())) {
            return Err(Error::INVALID_CALL);
        }
    }
    let (uv, indices) = if continuous {
        super::lattice::continuous(edges, triangle)
    } else {
        super::lattice::discrete(edges.map(|n| n as u32), triangle)
    };
    let size = uv
        .len()
        .checked_mul(out_stride as usize)
        .ok_or(Error::OUT_OF_MEMORY)?;
    let device = input
        .streams
        .iter()
        .flatten()
        .any(|s| s.bytes.host().is_none());
    let mut coefficients = Vec::new();
    if device {
        let terms = if triangle {
            count
        } else {
            (degree + 1) * (degree + 1)
        };
        coefficients
            .try_reserve_exact(uv.len() * terms * 16)
            .map_err(|_| Error::OUT_OF_MEMORY)?;
    }
    let mut out = Vec::new();
    out.try_reserve_exact(size)
        .map_err(|_| Error::OUT_OF_MEMORY)?;
    out.resize(size, 0);
    for ([u, v], vertex) in uv
        .into_iter()
        .zip(out.chunks_exact_mut(out_stride as usize))
    {
        let mut weights = [(0u64, [0.0; 3]); 36];
        let mut n = 0;
        if triangle {
            for row in 0..=degree {
                for col in 0..=row {
                    let i = (row - col) as i32;
                    let j = col as i32;
                    let lower = triangle_weight(degree - 1, i, j, u, v);
                    let du = degree as f32 * (triangle_weight(degree - 1, i - 1, j, u, v) - lower);
                    let dv = degree as f32 * (triangle_weight(degree - 1, i, j - 1, u, v) - lower);
                    weights[n] = (
                        u64::from(first) + n as u64,
                        [triangle_weight(degree, i, j, u, v), du, dv],
                    );
                    n += 1;
                }
            }
        } else {
            let (x0, wx, dx) = basis_weights(basis, degree, columns, u);
            let (y0, wy, dy) = basis_weights(basis, degree, rows, v);
            for y in 0..=degree {
                for x in 0..=degree {
                    let index =
                        u64::from(first) + (y0 + y) as u64 * u64::from(row_pitch) + (x0 + x) as u64;
                    weights[n] = (index, [wx[x] * wy[y], dx[x] * wy[y], wx[x] * dy[y]]);
                    n += 1;
                }
            }
        }
        if device {
            for (index, values) in &weights[..n] {
                coefficients.extend_from_slice(&(*index as u32).to_le_bytes());
                for x in values {
                    coefficients.extend_from_slice(&x.to_le_bytes());
                }
            }
        }
        for (source, target) in attrs.iter().zip(physical.attributes()) {
            let result = if source.method == 4 {
                [u, v, 0., 1.]
            } else {
                let stream = input.streams[usize::from(source.stream)].as_ref().unwrap();
                let Some(bytes) = stream.bytes.host() else {
                    continue;
                };
                let mut result = [0.; 4];
                let mut dv = [0.; 4];
                for &(index, coefficients) in &weights[..n] {
                    let byte = (u64::from(stream.offset)
                        + index * u64::from(stream.stride)
                        + u64::from(source.offset)) as usize;
                    let value = source.format.unpack(&bytes[byte..])?;
                    let weight = match source.method {
                        0 => coefficients[0],
                        2 => coefficients[2],
                        _ => coefficients[1],
                    };
                    for (r, v) in result.iter_mut().zip(value) {
                        *r += weight * v;
                    }
                    if source.method == 3 {
                        for (r, v) in dv.iter_mut().zip(value) {
                            *r += coefficients[2] * v;
                        }
                    }
                }
                if source.method == 3 {
                    let [x, y, z, _] = result;
                    [
                        y * dv[2] - z * dv[1],
                        z * dv[0] - x * dv[2],
                        x * dv[1] - y * dv[0],
                        1.,
                    ]
                } else {
                    result
                }
            };
            target
                .format
                .pack(&mut vertex[usize::from(target.offset)..], result, 15)?;
        }
    }
    let vertices = if device {
        let weights = BufferMemory::new(coefficients.into());
        let output = BufferMemory::new(out.into());
        for (source, target) in attrs
            .iter()
            .zip(physical.attributes())
            .filter(|(s, _)| s.method != 4)
        {
            let stream = input.streams[usize::from(source.stream)].as_ref().unwrap();
            if let BufferData::Device(memory) = &stream.bytes {
                backend.gather(
                    memory,
                    Gather::Patch {
                        weights: weights.clone(),
                        output: output.clone(),
                        offset: stream.offset + u32::from(source.offset),
                        stride: stream.stride,
                        destination: u32::from(target.offset),
                        pitch: out_stride,
                        format: source.format,
                        method: source.method,
                    },
                )?;
            }
        }
        BufferData::Device(output)
    } else {
        BufferData::Host(out.into())
    };
    Ok(Mesh {
        vertices,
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

fn triangle_weight(n: usize, i: i32, j: i32, u: f32, v: f32) -> f32 {
    if i < 0 || j < 0 || i + j > n as i32 {
        return 0.;
    }
    let row = (i + j) as usize;
    binomial(n, row)
        * binomial(row, j as usize)
        * (1. - u - v).max(0.).powi((n - row) as i32)
        * u.powi(i)
        * v.powi(j)
}

fn basis_weights(
    basis: Basis,
    degree: usize,
    size: usize,
    coord: f32,
) -> (usize, [f32; 6], [f32; 6]) {
    let spans = size - degree;
    let scaled = coord * spans as f32;
    let start = (scaled as usize).min(spans - 1);
    let t = scaled - start as f32;
    let mut w = [0.; 6];
    let mut dw = [0.; 6];
    if basis == Basis::Interpolate {
        let t2 = t * t;
        let t3 = t2 * t;
        w[..4].copy_from_slice(&[
            (-t + 2. * t2 - t3) * 0.5,
            1. + (-5. * t2 + 3. * t3) * 0.5,
            (t + 4. * t2 - 3. * t3) * 0.5,
            (-t2 + t3) * 0.5,
        ]);
        dw[..4].copy_from_slice(&[
            (-1. + 4. * t - 3. * t2) * 0.5,
            -5. * t + 4.5 * t2,
            (1. + 8. * t - 9. * t2) * 0.5,
            -t + 1.5 * t2,
        ]);
    } else {
        // Differentiate the degree recurrence alongside the weights.
        w[0] = 1.;
        for order in 1..=degree {
            let mut carry = 0.;
            let mut derivative = 0.;
            for k in 0..order {
                let (left, right, scale) = if basis == Basis::Bezier {
                    (1. - t, t, 1.)
                } else {
                    (
                        k as f32 + 1. - t,
                        t + (order - k - 1) as f32,
                        1. / order as f32,
                    )
                };
                let value = w[k] * scale;
                let slope = dw[k] * scale;
                w[k] = carry + left * value;
                dw[k] = derivative + left * slope - value;
                carry = right * value;
                derivative = right * slope + value;
            }
            w[order] = carry;
            dw[order] = derivative;
        }
    }
    for d in &mut dw {
        *d *= spans as f32;
    }
    (start, w, dw)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn surface_bases_preserve_constant_attributes() {
        for basis in [Basis::Bezier, Basis::BSpline, Basis::Interpolate] {
            for t in [0., 0.2, 0.5, 1.] {
                let (_, w, _) = basis_weights(basis, 3, 4, t);
                assert!((w.iter().sum::<f32>() - 1.).abs() < 1e-6);
            }
        }
    }
}
