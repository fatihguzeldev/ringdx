use super::*;
use std::collections::HashMap;

#[derive(Clone, Copy)]
pub(super) struct Vertex {
    pub point: Point,
    pub color: Color,
}

pub(super) struct Grid {
    pub side: usize,
    pub vertices: Vec<Vertex>,
}

// A tensor patch's second derivatives are convex combinations of second
// control differences scaled by 6, or by 9 for the mixed derivative.
// Linear interpolation on a cell costs at most (duu + dvv) / 8 per axis
// pair, and splitting that bilinear cell along its diagonal costs duv / 4.
// Both terms shrink by four at every dyadic subdivision.
fn steps(p: &Patch, scale: f64) -> Result<usize> {
    let mut second = [0f64; 2];
    let mut mixed = 0f64;
    let delta = |a: Point, b: Point, c: Point, d: Point| {
        let [x, y]: [f64; 2] = std::array::from_fn(|i| {
            (f64::from(a[i]) - f64::from(b[i])) + (f64::from(d[i]) - f64::from(c[i]))
        });
        x.hypot(y)
    };
    let g = p.points;
    for y in 0..4 {
        for x in 0..4 {
            if x < 2 {
                second[0] = second[0].max(delta(g[y][x], g[y][x + 1], g[y][x + 1], g[y][x + 2]));
            }
            if y < 2 {
                second[1] = second[1].max(delta(g[y][x], g[y + 1][x], g[y + 1][x], g[y + 2][x]));
            }
            if x < 3 && y < 3 {
                mixed = mixed.max(delta(g[y][x], g[y][x + 1], g[y + 1][x], g[y + 1][x + 1]));
            }
        }
    }
    let geometry = (0.75 * (second[0] + second[1]) + 2.25 * mixed) * scale;
    let [a, b, c, d] = p.colors.map(|color| color.map(f64::from));
    let color = (0..4)
        .map(|i| ((a[i] - b[i]) + (d[i] - c[i])).abs())
        .fold(0., f64::max)
        * 0.25;
    let mut n = 1;
    while ((n * n) as f64) < (4. * geometry).max(255. * color) {
        if n * n >= MAX_CELLS {
            return Err(Error::OUT_OF_MEMORY);
        }
        n *= 2;
    }
    Ok(n)
}

// Mirror both the basis and the grouping of the sum when reversing an
// edge. This keeps shared vertices identical even for differently oriented
// neighboring patches and highly disparate coordinate magnitudes.
fn basis(t: f64) -> [f64; 4] {
    let s = 1. - t;
    [s * s * s, 3. * s * s * t, 3. * t * t * s, t * t * t]
}

fn cubic([a, b, c, d]: [f64; 4], [s, t, u, v]: [f64; 4]) -> f64 {
    (a * s + d * v) + (b * t + c * u)
}

fn vertex(p: &Patch, u: f64, v: f64) -> Vertex {
    let x = basis(u);
    let y = basis(v);
    let point = std::array::from_fn(|k| {
        let rows = p
            .points
            .map(|row| cubic(row.map(|point| f64::from(point[k])), x));
        cubic(rows, y) as f32
    });
    let color = std::array::from_fn(|k| {
        let [a, b, c, d] = p.colors.map(|color| f64::from(color[k]));
        (((1. - u) * a + u * b) * (1. - v) + ((1. - u) * c + u * d) * v) as f32
    });
    Vertex { point, color }
}

fn root(parents: &mut [usize], mut i: usize) -> usize {
    while parents[i] != i {
        parents[i] = parents[parents[i]];
        i = parents[i];
    }
    i
}

pub(super) fn build(patches: &[Patch], scale: f64) -> Result<Vec<Grid>> {
    // Synchronize subdivision only within connected components. Unrelated
    // flat patches retain their two triangles even next to a complex mesh.
    let mut edges = HashMap::new();
    let mut parents: Vec<_> = (0..patches.len()).collect();
    let mut counts = vec![1; patches.len()];
    for (i, patch) in patches.iter().enumerate() {
        let p = patch.points;
        counts[i] = steps(patch, scale)?;
        for edge in [p[0], p[3], p.map(|r| r[0]), p.map(|r| r[3])] {
            let key = edge.map(|pt| pt.map(|x| if x == 0. { 0 } else { x.to_bits() }));
            let mut reverse = key;
            reverse.reverse();
            if let Some(other) = edges.insert(key.min(reverse), i) {
                let j = root(&mut parents, other);
                parents[j] = i;
                counts[i] = counts[i].max(counts[j]);
            }
        }
    }
    drop(edges);
    let mut remaining = MAX_CELLS;
    for (i, patch) in patches.iter().enumerate() {
        let n = counts[root(&mut parents, i)];
        counts[i] = n;
        let boundary = patch.edges.iter().filter(|&&e| e != Edge::Aliased).count();
        remaining = remaining
            .checked_sub(n * (n + boundary))
            .ok_or(Error::OUT_OF_MEMORY)?;
    }
    let mut grids = Vec::new();
    grids
        .try_reserve_exact(patches.len())
        .map_err(|_| Error::OUT_OF_MEMORY)?;
    for (patch, n) in patches.iter().zip(counts) {
        let side = n + 1;
        let mut vertices = Vec::new();
        vertices
            .try_reserve_exact(side * side)
            .map_err(|_| Error::OUT_OF_MEMORY)?;
        for j in 0..side {
            for i in 0..side {
                vertices.push(vertex(patch, i as f64 / n as f64, j as f64 / n as f64));
            }
        }
        grids.push(Grid { side, vertices });
    }
    Ok(grids)
}
