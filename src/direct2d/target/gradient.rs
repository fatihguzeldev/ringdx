//! Project a colored triangle into the same ordered instance stream as
//! rectangles. Device coordinates are local to the current layer texture.
use super::*;
use gradient_mesh::Edge;

impl Projection {
    pub(in crate::direct2d) fn triangle(
        &self,
        mut points: [Point; 3],
        mut colors: [Color; 3],
        mut edges: [Edge; 3],
    ) -> Result<Option<Quad>> {
        let [[ax, ay], [bx, by], [cx, cy]] = points;
        let det = (bx - ax) * (cy - ay) - (by - ay) * (cx - ax);
        if !det.is_finite() {
            return Err(Error::INVALID_ARGUMENT);
        }
        if det == 0. {
            return Ok(None);
        }
        let pad = if edges == [Edge::Aliased; 3] { 0. } else { 0.5 };
        let bounds = intersection(
            self.clip,
            [
                ax.min(bx).min(cx) - pad,
                ay.min(by).min(cy) - pad,
                ax.max(bx).max(cx) + pad,
                ay.max(by).max(cy) + pad,
            ],
        );
        if empty(bounds) {
            return Ok(None);
        }
        // Make every interior half-plane positive, even under reflection.
        // Edge modes follow AB, BC and CA respectively.
        if det < 0. {
            points.swap(1, 2);
            colors.swap(1, 2);
            edges.swap(0, 2);
        }
        let [ox, oy] = self.origin;
        let [[ax, ay], [bx, by], [cx, cy]] = points.map(|[x, y]| [x - ox, y - oy]);
        let shift = |r: Rect| std::array::from_fn(|i| r[i] - self.origin[i % 2]);
        let modes = edges[0] as u32 | (edges[1] as u32) << 2 | (edges[2] as u32) << 4;
        let [w, h] = self.size;
        Ok(Some(Quad {
            bounds: shift(bounds),
            clip: shift(self.clip),
            rect: [ax, ay, bx, by],
            inverse: [cx, cy, 0., 0.],
            offset_radii: colors[0],
            color: colors[1],
            source: colors[2],
            params: [w as f32, h as f32, -1., modes as f32],
        }))
    }
}
