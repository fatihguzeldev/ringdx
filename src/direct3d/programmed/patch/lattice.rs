pub(super) fn continuous(edges: [f32; 4], tri: bool) -> (Vec<[f32; 2]>, Vec<u8>) {
    let corners = if tri {
        &[[0., 0.], [1., 0.], [0., 1.]][..]
    } else {
        &[[0., 0.], [1., 0.], [1., 1.], [0., 1.]][..]
    };
    let edges = if tri {
        [edges[2], edges[1], edges[0], 1.]
    } else {
        edges
    };
    let mut uv = Vec::new();
    for (side, &start) in corners.iter().enumerate() {
        let end = corners[(side + 1) % corners.len()];
        let factor = edges[side];
        // Odd segment counts let a pair of samples grow from opposite endpoints.
        // Centered coordinates produce identical samples when an edge is reversed.
        let count = (factor.ceil() as u32) | 1;
        uv.push(start);
        for i in 1..count {
            let offset = (i as f32 - count as f32 * 0.5) / factor;
            uv.push(std::array::from_fn(|k| {
                if start[k] == end[k] {
                    start[k]
                } else {
                    0.5 + (end[k] - start[k]) * offset
                }
            }));
        }
    }
    let perimeter = uv.len();
    let radial_factor = edges[..corners.len()].iter().copied().fold(1., f32::max) * 0.5;
    let rings = radial_factor.ceil() as usize;
    let center = if tri { 1. / 3. } else { 0.5 };
    uv.reserve(perimeter * (rings - 1) + 1);
    // New interior rings grow out of the center when the outer density increases.
    for ring in 1..rings {
        let radius = 1. - ring as f32 / radial_factor;
        for i in 0..perimeter {
            uv.push(uv[i].map(|x| center + (x - center) * radius));
        }
    }
    let center_index = uv.len();
    uv.push([center; 2]);
    let mut indices = Vec::with_capacity(perimeter * (rings * 2 - 1) * 12);
    let mut emit = |face: [usize; 3]| {
        for index in face {
            indices.extend_from_slice(&(index as u32).to_le_bytes());
        }
    };
    for ring in 0..rings {
        for i in 0..perimeter {
            let a = ring * perimeter + i;
            let b = ring * perimeter + (i + 1) % perimeter;
            if ring + 1 == rings {
                emit([a, b, center_index]);
            } else {
                emit([a, b, a + perimeter]);
                emit([b, b + perimeter, a + perimeter]);
            }
        }
    }
    (uv, indices)
}

pub(super) fn discrete(edges: [u32; 4], tri: bool) -> (Vec<[f32; 2]>, Vec<u8>) {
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
    fn discrete_edges_preserve_integer_segment_counts() {
        let (uv, indices) = discrete([4, 3, 2, 1], false);
        let edge = uv
            .iter()
            .filter(|p| p[1] == 1.)
            .map(|p| p[0].to_bits())
            .collect::<std::collections::BTreeSet<_>>();
        assert_eq!(edge.len(), 3);
        assert!(indices.len().is_multiple_of(12));
        assert_eq!(discrete([3; 4], true).1.len(), 9 * 12);
    }

    #[test]
    fn fractional_boundaries_match_in_reverse_and_cover_the_whole_domain() {
        let edges = [2.25, 1.125, 2.25, 5.5];
        let (rect, _) = continuous(edges, false);
        let mut top: Vec<_> = rect.iter().filter(|p| p[1] == 0.).map(|p| p[0]).collect();
        let mut bottom: Vec<_> = rect.iter().filter(|p| p[1] == 1.).map(|p| p[0]).collect();
        top.sort_by(f32::total_cmp);
        bottom.sort_by(f32::total_cmp);
        assert_eq!(top, bottom);
        assert_eq!(top, [0., 0.5 - 0.5 / 2.25, 0.5 + 0.5 / 2.25, 1.]);
        for tri in [false, true] {
            let (uv, indices) = continuous(edges, tri);
            let mut area = 0.;
            for face in indices.chunks_exact(12) {
                let [a, b, c] = std::array::from_fn(|i| {
                    let index = u32::from_le_bytes(face[i * 4..i * 4 + 4].try_into().unwrap());
                    uv[index as usize].map(f64::from)
                });
                let cross = (b[0] - a[0]) * (c[1] - a[1]) - (c[0] - a[0]) * (b[1] - a[1]);
                assert!(cross > 0.);
                area += cross * 0.5;
            }
            assert!((area - if tri { 0.5 } else { 1. }).abs() < 1e-6);
        }
    }
}
