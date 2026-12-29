//! Deterministic coverage for tessellated paths and glyph outlines.
//! One scanline of bits keeps overlapping triangles from doubling alpha.
mod path;
pub(crate) use path::path_mask;
type Point = [f64; 2];
type Triangle = [Point; 3];

fn intersection(a: Point, b: Point, y: f64) -> f64 {
    a[0] + (b[0] - a[0]) * ((y - a[1]) / (b[1] - a[1]))
}

fn span(row: &mut [u64], left: usize, right: usize, sample: usize) {
    if left >= right {
        return;
    }
    let first = left / 8;
    let last = (right - 1) / 8;
    let start = 0xffu64 & (0xff << (left % 8));
    let end = 0xffu64 >> (7 - (right - 1) % 8);
    let shift = sample * 8;
    if first == last {
        row[first] |= (start & end) << shift;
    } else {
        row[first] |= start << shift;
        row[last] |= end << shift;
        for pixel in &mut row[first + 1..last] {
            *pixel |= 0xff << shift;
        }
    }
}

/// Bounds are in destination pixels, with exclusive right and bottom edges.
/// Intersect at sample centers, including top and left and excluding bottom and right.
pub(crate) fn rasterize(
    vertices: &[[f32; 2]],
    indices: &[u32],
    [left, top, right, bottom]: [i32; 4],
    aliased: bool,
) -> Option<Vec<u8>> {
    let width = usize::try_from(right.checked_sub(left)?).ok()?;
    let height = usize::try_from(bottom.checked_sub(top)?).ok()?;
    let pixels = width.checked_mul(height)?;
    if !indices.len().is_multiple_of(3) {
        return None;
    }
    if pixels == 0 {
        return Some(Vec::new());
    }
    let steps = if aliased { 1 } else { 8 };
    let scale = steps as f64;
    let columns = width.checked_mul(steps)?;
    let rows = height.checked_mul(steps)?;
    let point = |index: u32| {
        let &[x, y] = vertices.get(index as usize)?;
        (x.is_finite() && y.is_finite()).then_some([
            (f64::from(x) - f64::from(left)) * scale - 0.5,
            (f64::from(y) - f64::from(top)) * scale - 0.5,
        ])
    };
    let mut triangles = Vec::<Triangle>::new();
    triangles.try_reserve_exact(indices.len() / 3).ok()?;
    for tri in indices.chunks_exact(3) {
        let mut points = [point(tri[0])?, point(tri[1])?, point(tri[2])?];
        points.sort_unstable_by(|a, b| a[1].total_cmp(&b[1]));
        if points[0][1] < rows as f64 && points[2][1] > 0. && points[0][1] < points[2][1] {
            triangles.push(points);
        }
    }
    triangles.sort_unstable_by(|a, b| a[0][1].total_cmp(&b[0][1]));
    let mut active = Vec::<&Triangle>::new();
    active.try_reserve_exact(triangles.len()).ok()?;
    let mut result = Vec::new();
    result.try_reserve_exact(pixels).ok()?;
    let mut row = Vec::new();
    row.try_reserve_exact(width).ok()?;
    row.resize(width, 0u64);
    let mut pending = triangles.iter().peekable();
    for scan in 0..rows {
        let y = scan as f64;
        while let Some(triangle) = pending.next_if(|t| t[0][1] <= y) {
            active.push(triangle);
        }
        active.retain(|t| t[2][1] > y);
        for &&[a, b, c] in &active {
            let x = intersection(a, c, y);
            let other = if y < b[1] {
                intersection(a, b, y)
            } else {
                intersection(b, c, y)
            };
            let start = (x.min(other).ceil() as usize).min(columns);
            let end = (x.max(other).ceil() as usize).min(columns);
            if aliased {
                row[start..end].fill(u64::MAX);
            } else {
                span(&mut row, start, end, scan % steps);
            }
        }
        if (scan + 1) % steps == 0 {
            result.extend(
                row.iter()
                    .map(|mask| ((mask.count_ones() * 255 + 32) / 64) as u8),
            );
            row.fill(0);
        }
    }
    Some(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn shared_edges_and_overlapping_triangles_contribute_only_once() {
        let v = [[-0.25, 0.], [1.5, 0.], [1.5, 1.], [-0.25, 1.]];
        let i = [0, 1, 2, 0, 2, 3, 0, 2, 3];
        assert_eq!(
            rasterize(&v, &i, [-1, 0, 2, 1], false).unwrap(),
            [64, 255, 128]
        );
        assert_eq!(rasterize(&v, &i, [-1, 0, 2, 1], true).unwrap(), [0, 255, 0]);
    }
    #[test]
    fn coverage_respects_partial_scanlines_and_bounds() {
        let v = [[0., 0.], [2., 0.], [0., 2.]];
        let i = [0, 1, 2];
        assert_eq!(
            rasterize(&v, &i, [0, 0, 2, 2], false).unwrap(),
            [255, 112, 112, 0]
        );
        assert_eq!(
            rasterize(&v, &i, [0, 0, 2, 2], true).unwrap(),
            [255, 0, 0, 0]
        );
        assert!(rasterize(&v, &[0, 2, 3], [0, 0, 1, 1], false).is_none());
        assert!(rasterize(&v, &i, [i32::MIN, 0, i32::MAX, 1], true).is_none());
    }
}
