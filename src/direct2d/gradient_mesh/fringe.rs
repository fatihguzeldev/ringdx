//! A shared half-pixel strip around the boundary. Extending each triangle's
//! outer half-plane independently also extends its diagonal, so two segments
//! can cover the same sample where their inflated edges meet.
use super::{tessellate::Vertex, *};

fn offset(a: Point, b: Point, left: Edge, right: Edge) -> Point {
    let d = |e| if e == Edge::Aliased { 0. } else { 0.5 };
    let [u, v] = [d(left), d(right)];
    let det = a[0] * b[1] - a[1] * b[0];
    // Intersect the displaced lines. Limit sharp joins to one device pixel
    // and use the common normal where two segments are nearly parallel.
    let delta = if det.abs() < 1e-5 {
        [u * a[0] + v * b[0], u * a[1] + v * b[1]].map(|x| x * 0.5)
    } else {
        [(u * b[1] - v * a[1]) / det, (v * a[0] - u * b[0]) / det]
    };
    let limit = delta[0].hypot(delta[1]).max(1.);
    delta.map(|x| x / limit)
}

impl Grid {
    pub(super) fn fringe(
        &self,
        world: Matrix,
        [top, left, bottom, right]: [Edge; 4],
        mut emit: impl FnMut([Vertex; 3]) -> Result<()>,
    ) -> Result<()> {
        let n = self.side - 1;
        let sides = [top, right, bottom, left];
        if sides == [Edge::Aliased; 4] {
            return Ok(());
        }
        let vertex = |i: usize| Vertex {
            point: world.point(self.vertices[i].point),
            color: self.vertices[i].color,
        };
        let segment = |i: usize| {
            let s = self.side;
            let k = i % n;
            let (a, b, c) = match i / n {
                0 => (k, k + 1, k + s),
                1 => (k * s + n, (k + 1) * s + n, k * s + n - 1),
                2 => (n * s + n - k, n * s + n - k - 1, (n - 1) * s + n - k),
                _ => ((n - k) * s, (n - k - 1) * s, (n - k) * s + 1),
            };
            let v = vertex(a);
            let [x, y] = v.point;
            let [bx, by] = vertex(b).point;
            let [cx, cy] = vertex(c).point;
            let dx = bx - x;
            let dy = by - y;
            let det = dx * (cy - y) - dy * (cx - x);
            let normal = if det == 0. {
                [0.; 2]
            } else {
                let scale = det.signum() / dx.hypot(dy);
                [dy * scale, -dx * scale]
            };
            (v, normal, sides[i / n])
        };
        let join = |(_, a, left), (v, b, right): (Vertex, Point, Edge)| {
            let [x, y] = offset(a, b, left, right);
            Vertex {
                point: [v.point[0] + x, v.point[1] + y],
                ..v
            }
        };
        let mut current = segment(0);
        let mut outer = join(segment(4 * n - 1), current);
        for i in 0..4 * n {
            let next = segment((i + 1) % (4 * n));
            let end = join(current, next);
            let (mut a, _, edge) = current;
            if edge != Edge::Aliased {
                let mut b = next.0;
                let mut d = end;
                if edge == Edge::Antialiased {
                    a.color[3] *= 0.5;
                    b.color[3] *= 0.5;
                    outer.color[3] = 0.;
                    d.color[3] = 0.;
                }
                emit([a, b, outer])?;
                emit([outer, b, d])?;
            }
            current = next;
            outer = end;
        }
        Ok(())
    }
}
