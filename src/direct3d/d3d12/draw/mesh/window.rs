//! One scratch allocation per command. A batch fits either all children
//! of several parents or a slice of one parent with a larger fanout.
use super::bindings::{Slots, dispatch};
use super::*;
use crate::direct3d::d3d12::queries::Active;

pub(super) struct Shape {
    pub groups: u32,
    children: u32,
    batches: u32,
    resident: bool,
}

#[derive(Default)]
pub(super) struct Bounds {
    pub groups: u32,
    fanout: u32,
}

impl Producer {
    pub(super) fn bounds(&self, grids: impl IntoIterator<Item = [u32; 3]>) -> Bounds {
        // Combining per-axis maxima would invent grids that never occur.
        let mut bounds = Bounds::default();
        for grid in grids {
            if !valid_grid(grid) || grid.contains(&0) {
                continue;
            }
            bounds.groups = bounds.groups.max(grid.into_iter().product());
            if let Some(parent) = &self.parent {
                bounds.fanout = bounds.fanout.max(parent.capacity(grid));
            }
        }
        bounds
    }

    pub(super) fn upload_bounds(&self) -> Bounds {
        Bounds {
            groups: GROUP_LIMIT,
            fanout: self.parent.as_ref().map_or(0, |p| p.capacity([65535; 3])),
        }
    }
}

impl GraphicsPipeline {
    pub(super) fn shape(&self, renderer: &impl Renderer, bounds: Option<Bounds>) -> Result<Shape> {
        let mesh = self.mesh.as_ref().ok_or(Error::INVALID_ARGUMENT)?;
        let mut limit = self.device.buffer_limit().min(128 << 20);
        if bounds.is_none() || mesh.parent.is_some() {
            limit = limit.min(renderer.indirect_mesh_buffer_limit());
        }
        let slots = mesh.capacity(limit)?;
        let n = bounds.as_ref().map_or(65535, |b| b.groups.clamp(1, 65535));
        let Some(parent) = &mesh.parent else {
            return Ok(Shape {
                groups: n.min(slots),
                children: n.min(slots),
                batches: 1,
                resident: false,
            });
        };
        let fanout = match bounds {
            Some(b) => Some(b.fanout),
            None => parent.indirect_capacity(),
        };
        let available = (limit / u64::from(parent.stride)) as u32;
        if available == 0 {
            return Err(Error::UNSUPPORTED);
        }
        // Avoid provisioning a full child grid per parent when the
        // amplification shader is the only source of live dimensions.
        if mesh.resident.is_some() && fanout.is_none_or(|n| n >= 65535 || n > slots) {
            return Ok(Shape {
                groups: n.min(available),
                children: 0,
                batches: 0,
                resident: true,
            });
        }
        let fanout = fanout.ok_or(Error::UNSUPPORTED)?;
        let groups = n.min(available).min((slots / fanout.max(1)).max(1));
        if groups == 0 {
            return Err(Error::UNSUPPORTED);
        }
        let total = groups * fanout;
        Ok(Shape {
            groups,
            children: total.min(slots),
            batches: total.div_ceil(slots),
            resident: false,
        })
    }
}

struct Parents<'a> {
    program: &'a dxbc::Amplification,
    slots: Slots<'a>,
    payload: BufferMemory,
    ids: BufferMemory,
    arguments: BufferMemory,
}

pub(super) struct Window<'a> {
    mesh: &'a Producer,
    slots: Slots<'a>,
    shape: Shape,
    parents: Option<Parents<'a>>,
    output: Option<Output>,
    reused: bool,
}

impl<'a> Window<'a> {
    pub(super) fn new(
        mesh: &'a Producer,
        shape: Shape,
        views: Option<&'a StageViews>,
    ) -> Result<Self> {
        let parents = if let Some(program) = &mesh.parent {
            Some(Parents {
                program,
                slots: Slots::new(views.and_then(|v| v[5].as_deref()), &program.compute)?,
                payload: BufferMemory::zeroed(program.stride * shape.groups),
                ids: BufferMemory::zeroed(16 * shape.children.max(1)),
                arguments: BufferMemory::zeroed(16),
            })
        } else {
            None
        };
        let output = (!shape.resident).then(|| Output::new(mesh, shape.children.max(1)));
        Ok(Self {
            mesh,
            slots: Slots::new(views.and_then(|v| v[6].as_deref()), &mesh.shader)?,
            shape,
            parents,
            output,
            reused: false,
        })
    }

    pub(super) fn encode(
        &mut self,
        renderer: &mut impl Renderer,
        graphics: &Graphics<'_>,
        params: &BufferMemory,
        groups: modern::DispatchGroups<'_>,
        queries: &Active,
    ) -> Result<()> {
        if let Some(parent) = &mut self.parents {
            if self.reused && self.shape.resident {
                // A zero-sized or predicated dispatch cannot publish its live count.
                // Every executing parent initializes its own grid before guest code.
                renderer.clear_modern_buffer(&parent.payload, 12..16, 0, None)?;
            }
            dispatch(
                renderer,
                &parent.program.compute,
                params,
                groups,
                ([], [&parent.payload]),
                queries,
                (&queries.amplification, &mut parent.slots),
            )?;
            if self.shape.resident {
                self.reused = true;
                let live = match groups {
                    modern::DispatchGroups::Direct([n, _, _]) => n,
                    // The GPU clamps this upper bound to the published count.
                    modern::DispatchGroups::Indirect { .. } => self.shape.groups,
                };
                return graphics.encode_draw(
                    renderer,
                    &Draw {
                        indexed: false,
                        range: 0..live,
                        instances: 0..1,
                        base_vertex: 0,
                    },
                    None,
                    queries,
                    Some(Generated {
                        pipeline: self.mesh.resident.as_ref().ok_or(Error::UNSUPPORTED)?,
                        data: &parent.payload,
                        indices: None,
                        stride: parent.program.stride,
                    }),
                );
            }
        }
        let output = self.output.as_ref().ok_or(Error::UNSUPPORTED)?;
        for batch in 0..self.shape.batches {
            if self.reused {
                output.reset(renderer)?;
            }
            let arguments = if let Some(parent) = &self.parents {
                renderer.plan_mesh_children(&modern::MeshChildren {
                    parents: &parent.payload,
                    stride: parent.program.stride,
                    parent_grid: params,
                    first: batch * self.shape.children,
                    children: &parent.ids,
                    arguments: &parent.arguments,
                })?;
                dispatch(
                    renderer,
                    &self.mesh.shader,
                    &parent.arguments,
                    modern::DispatchGroups::Indirect {
                        buffer: &parent.arguments,
                        offset: 0,
                    },
                    ([&parent.payload, &parent.ids], output.buffers()),
                    queries,
                    (&queries.mesh, &mut self.slots),
                )?;
                &parent.arguments
            } else {
                dispatch(
                    renderer,
                    &self.mesh.shader,
                    params,
                    groups,
                    ([], output.buffers()),
                    queries,
                    (&queries.mesh, &mut self.slots),
                )?;
                params
            };
            if let Some(layout) = self.mesh.expansion {
                renderer.expand_mesh_primitives(layout, output.buffers(), arguments)?;
            }
            graphics.retire(renderer, queries, output, arguments, self.shape.children)?;
            self.reused = true;
        }
        Ok(())
    }
}
