//! Nontrivial paths use destination-space bins. Memory for bin references is
//! bounded independently of image size and triangle count. Dense or oversized
//! bins fall back to the same full scanline sampler without splitting alpha.
use super::rasterize;

const TILE: usize = 16;
const MAX_REFERENCES: usize = 65_536;
type Rect = [i32; 4];

pub(crate) fn path_mask(
    vertices: &[[f32; 2]],
    indices: &[u32],
    bounds: Rect,
    aliased: bool,
) -> Option<Vec<u8>> {
    if aliased || indices.len() <= 6 {
        return rasterize(vertices, indices, bounds, aliased);
    }
    binned(vertices, indices, bounds, MAX_REFERENCES)
        .or_else(|| rasterize(vertices, indices, bounds, false))
}

fn binned(
    vertices: &[[f32; 2]],
    indices: &[u32],
    [left, top, right, bottom]: Rect,
    budget: usize,
) -> Option<Vec<u8>> {
    let width = usize::try_from(right.checked_sub(left)?).ok()?;
    let height = usize::try_from(bottom.checked_sub(top)?).ok()?;
    if width <= TILE && height <= TILE || !indices.len().is_multiple_of(3) {
        return None;
    }
    let columns = width.div_ceil(TILE);
    let rows = height.div_ceil(TILE);
    if columns.checked_mul(rows)? > budget {
        return None;
    }
    let mut refs = Vec::new();
    for triangle in indices.chunks_exact(3) {
        let mut start = [right, bottom];
        let mut end = [left, top];
        for &i in triangle {
            let point = vertices.get(i as usize)?;
            for k in 0..2 {
                if !point[k].is_finite() {
                    return None;
                }
                start[k] = start[k].min(point[k].floor() as i32);
                end[k] = end[k].max(point[k].ceil() as i32);
            }
        }
        let bins = |axis: usize, origin: i32, max: i32| {
            let first = start[axis].max(origin).abs_diff(origin) as usize;
            let last = end[axis].min(max).abs_diff(origin) as usize;
            first / TILE..last.div_ceil(TILE)
        };
        let xs = bins(0, left, right);
        let ys = bins(1, top, bottom);
        let count = xs.len().checked_mul(ys.len())?;
        if count > budget - refs.len() {
            return None;
        }
        refs.try_reserve(count).ok()?;
        for y in ys {
            for x in xs.clone() {
                refs.push((y * columns + x, triangle));
            }
        }
    }
    refs.sort_unstable_by_key(|r| r.0);
    let mut out = Vec::new();
    let pixels = width.checked_mul(height)?;
    out.try_reserve_exact(pixels).ok()?;
    out.resize(pixels, 0);
    let mut local = Vec::new();
    for group in refs.chunk_by(|a, b| a.0 == b.0) {
        let tile = group[0].0;
        let x = tile % columns * TILE;
        let y = tile / columns * TILE;
        let w = (width - x).min(TILE);
        let h = (height - y).min(TILE);
        let l = left + x as i32;
        let t = top + y as i32;
        local.clear();
        local.try_reserve(group.len() * 3).ok()?;
        for (_, tri) in group {
            local.extend_from_slice(tri);
        }
        let mask = rasterize(vertices, &local, [l, t, l + w as i32, t + h as i32], false)?;
        for (row, line) in mask.chunks_exact(w).enumerate() {
            let i = (y + row) * width + x;
            out[i..i + w].copy_from_slice(line);
        }
    }
    Some(out)
}

#[test]
fn overlapping_fringe_samples_are_covered_once_in_partial_tiles_and_on_overflow() {
    let vertices = [[0.375, 0.25], [32.625, 0.25], [0.375, 32.5], [32.625, 32.5]];
    let indices = [0, 1, 2, 1, 3, 2, 0, 1, 2, 1, 3, 2];
    let bounds = [0, 0, 33, 33];
    let expected: Vec<_> = (0..33 * 33)
        .map(|index| {
            let (x, y) = (index % 33, index / 33);
            let mut hits = 0;
            for j in 0..8 {
                for i in 0..8 {
                    let px = x * 8 + i;
                    let py = y * 8 + j;
                    hits += u32::from((3..261).contains(&px) && (2..260).contains(&py));
                }
            }
            ((hits * 255 + 32) / 64) as u8
        })
        .collect();
    assert_eq!(binned(&vertices, &indices, bounds, 36).unwrap(), expected);
    assert!(binned(&vertices, &indices, bounds, 35).is_none());
    let overflow = indices.repeat(MAX_REFERENCES / 36 + 1);
    assert!(binned(&vertices, &overflow, bounds, MAX_REFERENCES).is_none());
    assert_eq!(
        path_mask(&vertices, &overflow, bounds, false).unwrap(),
        expected
    );
}
