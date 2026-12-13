//! For GPU-owned arguments only the legal grid limit is known. A GPU pass uses the live
//! dimensions and count to populate flat windows; inactive windows dispatch
//! zero groups and consume zero indexed records.
use super::*;
use crate::direct3d::d3d12::{indirect::Indirect, queries::Active};

const RECORD_BYTES: u32 = 32;

impl GraphicsPipeline {
    fn indirect_shape(
        &self,
        renderer: &impl Renderer,
        bounds: Option<window::Bounds>,
    ) -> Result<window::Shape> {
        let groups = bounds.as_ref().map_or(GROUP_LIMIT, |b| b.groups);
        let shape = self.shape(renderer, bounds)?;
        let limit = self
            .device
            .buffer_limit()
            .min(renderer.indirect_mesh_buffer_limit());
        if u64::from(groups.div_ceil(shape.groups) * RECORD_BYTES) > limit {
            return Err(Error::UNSUPPORTED);
        }
        Ok(shape)
    }
}

impl<'a> Graphics<'a> {
    pub(in crate::direct3d::d3d12) fn validate_indirect_mesh(
        &self,
        states: &mut GroupStates<'a>,
        renderer: &impl Renderer,
        cmd: &Indirect,
        predicated: bool,
    ) -> Result<()> {
        let pipeline = self.pipeline.ok_or(Error::INVALID_ARGUMENT)?;
        // Mapped bytes are not captured until all commands have validated.
        // Bound the scratch layout on every legal axis without reading them.
        let mesh = pipeline.mesh.as_ref().ok_or(Error::INVALID_ARGUMENT)?;
        match cmd.mesh_uploads() {
            (true, true) => pipeline.shape(renderer, Some(mesh.upload_bounds()))?,
            (uploaded, _) => {
                pipeline.indirect_shape(renderer, uploaded.then(|| mesh.upload_bounds()))?
            }
        };
        self.validate_outputs(pipeline, states, cmd.max == 0, predicated)
    }

    pub(in crate::direct3d::d3d12) fn indirect_mesh(
        &self,
        renderer: &mut impl Renderer,
        cmd: &Indirect,
        queries: &Active,
    ) -> Result<()> {
        let count = cmd.mesh_record_count();
        if count == Some(0) {
            return Ok(());
        }
        let mut grids = cmd.uploaded_mesh();
        if count.is_some()
            && let Some(grids) = grids.as_mut()
        {
            // Match the GPU normalizer: out-of-contract grids do no work.
            for groups in grids.filter(|&g| valid_grid(g)) {
                self.mesh(renderer, groups, queries)?;
            }
            return Ok(());
        }
        let records = count.unwrap_or(cmd.max);
        // Preserve record ordinals, including empty grids. The live count
        // stays on the GPU, but a single shared window fits all captured grids.
        let pipeline = self.pipeline.ok_or(Error::INVALID_ARGUMENT)?;
        let mesh = pipeline.mesh.as_ref().ok_or(Error::INVALID_ARGUMENT)?;
        let bounds = grids.clone().map(|grids| mesh.bounds(grids));
        if bounds.as_ref().is_some_and(|b| b.groups == 0) {
            return Ok(());
        }
        let shape = pipeline.indirect_shape(renderer, bounds)?;
        let capacity = shape.groups;
        let mut scratch = Window::new(mesh, shape, self.views)?;
        let params = BufferMemory::zeroed(RECORD_BYTES);
        let implicit = BufferMemory::new(cmd.max.to_le_bytes().into());
        let stream = cmd.counted().unwrap_or_else(|| cmd.span(&implicit, 0));
        for first in 0..records {
            let total = if let Some(grids) = grids.as_mut() {
                let grid = grids.next().ok_or(Error::INVALID_ARGUMENT)?;
                if !valid_grid(grid) || grid.contains(&0) {
                    continue;
                }
                grid.into_iter().product::<u32>()
            } else {
                GROUP_LIMIT
            };
            let record = CountedIndirect {
                offset: stream.offset + first * stream.stride,
                first,
                records: 1,
                ..stream
            };
            let windows = total.div_ceil(capacity);
            let plan = renderer.plan_indirect_mesh(record, capacity, windows)?;
            for window in 0..windows {
                renderer.copy_modern_buffer(
                    &plan,
                    window * RECORD_BYTES,
                    &params,
                    0,
                    RECORD_BYTES,
                )?;
                scratch.encode(
                    renderer,
                    self,
                    &params,
                    modern::DispatchGroups::Indirect {
                        buffer: &params,
                        offset: 16,
                    },
                    queries,
                )?;
            }
        }
        Ok(())
    }
}
