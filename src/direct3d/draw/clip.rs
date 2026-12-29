use super::{DrawVertex, Processed, Values, Viewport};

pub(in crate::direct3d) fn clip_mask(d: &[f32; 12]) -> u32 {
    d.iter()
        .enumerate()
        .fold(0, |mask, (n, &dist)| mask | (u32::from(dist < 0.) << n))
}
pub(in crate::direct3d) fn clip_distances(
    s: &Values,
    p: &Processed,
    v: Viewport,
    transformed: bool,
) -> [f32; 12] {
    let [x, y, z, w] = p.clip;
    let [l, r, b, t] = if transformed {
        [-1., 1., -1., 1.]
    } else {
        v.viewport_bounds()
    };
    let mut d = [1.; 12];
    d[..6].copy_from_slice(&[x - l * w, r * w - x, t * w - y, y - b * w, z, w - z]);
    if !transformed {
        for (i, plane) in s.planes.iter().enumerate() {
            if s.render[152] & (1 << i) != 0 {
                d[6 + i] = plane.iter().zip(p.world_position).map(|(n, x)| n * x).sum();
            }
        }
    }
    d
}
pub(super) fn clip_indices(
    verts: &mut Vec<DrawVertex>,
    dist: &[[f32; 12]],
    ids: &[u32],
    arity: usize,
) -> Option<Vec<u32>> {
    if ids
        .iter()
        .all(|&i| dist[i as usize].iter().all(|&d| d >= 0.))
    {
        return None;
    }
    let mut out = Vec::new();
    for primitive in ids.chunks_exact(arity) {
        if primitive
            .iter()
            .all(|&i| dist[i as usize].iter().all(|&d| d >= 0.))
        {
            out.extend_from_slice(primitive);
            continue;
        }
        if arity == 1 {
            continue;
        }
        let mut poly: Vec<_> = primitive
            .iter()
            .map(|&id| (verts[id as usize], dist[id as usize]))
            .collect();
        for axis in 0..12 {
            if poly.is_empty() {
                break;
            }
            if arity == 2 {
                let (a, b) = (poly[0], poly[1]);
                let (na, nb) = (a.1[axis] < 0., b.1[axis] < 0.);
                if na && nb {
                    poly.clear()
                } else if na != nb {
                    poly[if na { 0 } else { 1 }] = intersection(a, b, axis)
                }
                continue;
            }
            let input = std::mem::take(&mut poly);
            let mut prev = *input.last().unwrap();
            for curr in input {
                // An on-plane endpoint already enters the polygon as a vertex.
                if (prev.1[axis] < 0. && curr.1[axis] > 0.)
                    || (prev.1[axis] > 0. && curr.1[axis] < 0.)
                {
                    poly.push(intersection(prev, curr, axis))
                }
                if curr.1[axis] >= 0. {
                    poly.push(curr)
                }
                prev = curr;
            }
        }
        if poly.len() < arity {
            continue;
        }
        let first = verts.len() as u32;
        verts.extend(poly.iter().map(|p| p.0));
        if arity == 2 {
            out.extend([first, first + 1]);
        } else {
            for i in 1..poly.len() as u32 - 1 {
                out.extend([first, first + i, first + i + 1]);
            }
        }
    }
    Some(out)
}
fn intersection(
    a: (DrawVertex, [f32; 12]),
    b: (DrawVertex, [f32; 12]),
    axis: usize,
) -> (DrawVertex, [f32; 12]) {
    let t = a.1[axis] / (a.1[axis] - b.1[axis]);
    fn lerp<const N: usize>(a: [f32; N], b: [f32; N], t: f32) -> [f32; N] {
        std::array::from_fn(|i| a[i] + (b[i] - a[i]) * t)
    }
    (
        DrawVertex {
            clip_position: lerp(a.0.clip_position, b.0.clip_position, t),
            color: lerp(a.0.color, b.0.color, t),
            texcoord: lerp(a.0.texcoord, b.0.texcoord, t),
            texcoord_z: lerp(a.0.texcoord_z, b.0.texcoord_z, t),
            texcoord1: lerp(a.0.texcoord1, b.0.texcoord1, t),
            specular_fog: lerp(a.0.specular_fog, b.0.specular_fog, t),
        },
        lerp(a.1, b.1, t),
    )
}
