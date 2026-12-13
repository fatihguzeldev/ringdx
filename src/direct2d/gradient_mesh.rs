//! Bicubic tensor patches. A mesh owns its controls and caches one grid per
//! patch at a common device-space tolerance. Panning does not rebuild grids.
use super::{Color, Device, Error, Matrix, Point, Rect, RenderTarget, Result};
use std::{cell::RefCell, rc::Rc};

mod fringe;
mod tessellate;
use tessellate::Grid;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u32)]
pub enum Edge {
    #[default]
    Aliased,
    Antialiased,
    AliasedInflated,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Patch {
    /// Tensor controls in row-major order, from point00 through point33.
    pub points: [[Point; 4]; 4],
    /// Top left, top right, bottom left and bottom right, with straight alpha.
    pub colors: [Color; 4],
    /// Top, left, bottom and right.
    pub edges: [Edge; 4],
}

/// Clockwise perimeter starting at the top left, returning 11, 12, 21 and 22.
/// The Coons surface adds two ruled surfaces and subtracts their shared
/// bilinear corner interpolation. The same operation holds on Bézier controls.
pub fn coons_interior(points: [Point; 12]) -> [Point; 4] {
    let p = points.map(|v| v.map(f64::from));
    std::array::from_fn(|i| {
        let x = i % 2 + 1;
        let y = i / 2 + 1;
        let u = x as f64;
        let v = y as f64;
        std::array::from_fn(|k| {
            let horizontal = (3. - u) * p[12 - y][k] + u * p[3 + y][k];
            let vertical = (3. - v) * p[x][k] + v * p[9 - x][k];
            let corners = (3. - v) * ((3. - u) * p[0][k] + u * p[3][k])
                + v * ((3. - u) * p[9][k] + u * p[6][k]);
            ((3. * (horizontal + vertical) - corners) / 9.) as f32
        })
    })
}

struct Mesh {
    patches: Vec<Patch>,
    cache: RefCell<Option<(f64, Rc<Vec<Grid>>)>>,
}

#[derive(Clone)]
pub struct GradientMesh(Device, Rc<Mesh>);

impl Device {
    pub fn create_gradient_mesh(&self, patches: &[Patch]) -> Result<GradientMesh> {
        if patches.is_empty() {
            return Err(Error::INVALID_ARGUMENT);
        }
        if patches.len() > MAX_PATCHES {
            return Err(Error::OUT_OF_MEMORY);
        }
        for p in patches {
            if !p
                .points
                .iter()
                .flatten()
                .flatten()
                .chain(p.colors.iter().flatten())
                .all(|x| x.is_finite())
            {
                return Err(Error::INVALID_ARGUMENT);
            }
        }
        let mut owned = Vec::new();
        owned
            .try_reserve_exact(patches.len())
            .map_err(|_| Error::OUT_OF_MEMORY)?;
        owned.extend_from_slice(patches);
        Ok(GradientMesh(
            self.clone(),
            Rc::new(Mesh {
                patches: owned,
                cache: RefCell::default(),
            }),
        ))
    }
}

// Bound the transient draw and the retained tessellation before expanding
// controls. Each cell emits at most two 128-byte instances.
const MAX_CELLS: usize = 1 << 18;
pub(crate) const MAX_PATCHES: usize = MAX_CELLS;

impl GradientMesh {
    pub fn device(&self) -> &Device {
        &self.0
    }
    pub fn patch_count(&self) -> u32 {
        self.1.patches.len() as u32
    }
    pub fn patches(&self, start: u32, count: u32) -> Result<&[Patch]> {
        let end = start.checked_add(count).ok_or(Error::INVALID_ARGUMENT)?;
        self.1
            .patches
            .get(start as usize..end as usize)
            .ok_or(Error::INVALID_ARGUMENT)
    }

    fn grids(&self, world: Matrix) -> Result<Rc<Vec<Grid>>> {
        let scale = f64::from(world.maximum_scale_factor());
        if !scale.is_finite() || !world.0.iter().all(|v| v.is_finite()) {
            return Err(Error::INVALID_ARGUMENT);
        }
        let scale = scale.log2().ceil().exp2();
        let mut cache = self.1.cache.borrow_mut();
        if let Some((s, grids)) = cache.as_ref()
            && *s == scale
        {
            return Ok(grids.clone());
        }
        let grids = Rc::new(tessellate::build(&self.1.patches, scale)?);
        *cache = Some((scale, grids.clone()));
        Ok(grids)
    }
}

impl RenderTarget {
    /// World bounds are in DIPs, independent of the current target and clip.
    pub fn gradient_mesh_world_bounds(&self, mesh: &GradientMesh) -> Result<Rect> {
        self.device().validate(mesh.device())?;
        let world = self.transform();
        let scale = self.dpi().map(|dpi| 96. / dpi);
        let mut bounds = [
            f32::INFINITY,
            f32::INFINITY,
            f32::NEG_INFINITY,
            f32::NEG_INFINITY,
        ];
        for (grid, patch) in mesh.grids(world)?.iter().zip(&mesh.1.patches) {
            let mut add = |[x, y]: Point| {
                if !x.is_finite() || !y.is_finite() {
                    return Err(Error::INVALID_ARGUMENT);
                }
                bounds = [
                    bounds[0].min(x),
                    bounds[1].min(y),
                    bounds[2].max(x),
                    bounds[3].max(y),
                ];
                Ok(())
            };
            for vertex in &grid.vertices {
                add(world.point(vertex.point))?;
            }
            grid.fringe(world, patch.edges, |vs| {
                for v in vs {
                    add(v.point)?;
                }
                Ok(())
            })?;
        }
        Ok(std::array::from_fn(|i| bounds[i] * scale[i % 2]))
    }
}

impl GradientMesh {
    fn pack(&self, target: &RenderTarget) -> Result<Vec<crate::graphics::overlay::Quad>> {
        target.device().validate(self.device())?;
        let world = target.transform();
        let projection = target.projection();
        let mut quads = Vec::new();
        for (grid, patch) in self.grids(world)?.iter().zip(&self.1.patches) {
            let n = grid.side - 1;
            let mut pack = |vs: [tessellate::Vertex; 3], edges| -> Result<()> {
                if let Some(quad) =
                    projection.triangle(vs.map(|v| v.point), vs.map(|v| v.color), edges)?
                {
                    quads.try_reserve(1).map_err(|_| Error::OUT_OF_MEMORY)?;
                    quads.push(quad);
                }
                Ok(())
            };
            let mut emit = |ids: [usize; 3], edges| {
                pack(
                    ids.map(|i| {
                        let v = grid.vertices[i];
                        tessellate::Vertex {
                            point: world.point(v.point),
                            ..v
                        }
                    }),
                    edges,
                )
            };
            let [top, left, bottom, right] = patch.edges;
            for y in 0..n {
                for x in 0..n {
                    let a = y * grid.side + x;
                    let c = a + grid.side;
                    let outside = |boundary, edge| if boundary { edge } else { Edge::Aliased };
                    emit(
                        [a, a + 1, c],
                        [outside(y == 0, top), Edge::Aliased, outside(x == 0, left)],
                    )?;
                    emit(
                        [c, a + 1, c + 1],
                        [
                            Edge::Aliased,
                            outside(x + 1 == n, right),
                            outside(y + 1 == n, bottom),
                        ],
                    )?;
                }
            }
            grid.fringe(world, patch.edges, |vs| pack(vs, [Edge::Aliased; 3]))?;
        }
        Ok(quads)
    }
}

impl RenderTarget {
    pub fn draw_gradient_mesh(&mut self, mesh: &GradientMesh) {
        if self.capture(|| super::Command::GradientMesh(mesh.clone())) || !self.active() {
            return;
        }
        match mesh.pack(self) {
            Ok(quads) => self.append_instances(&quads, None, None, self.state.blend),
            Err(error) => self.fail(error),
        }
    }
}

#[cfg(test)]
mod tests;
