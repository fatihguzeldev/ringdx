//! For GPU-owned arguments only the legal grid limit is known. A GPU pass uses the live
//! dimensions and count to populate flat windows; inactive windows dispatch
//! zero groups and consume zero indexed records.
use super::*;
use crate::direct3d::d3d12::{indirect::Indirect, queries::Active};

const GROUP_LIMIT: u32 = 1 << 22;
const RECORD_BYTES: u32 = 32;

impl GraphicsPipeline {
    fn indirect_shape(&self, renderer: &impl Renderer) -> Result<window::Shape> {
        let shape = self.shape(renderer, None)?;
        let limit = self
            .device
            .buffer_limit()
            .min(renderer.indirect_mesh_buffer_limit());
        if u64::from(GROUP_LIMIT.div_ceil(shape.groups) * RECORD_BYTES) > limit {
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
        empty: bool,
        predicated: bool,
    ) -> Result<()> {
        let pipeline = self.pipeline.ok_or(Error::INVALID_ARGUMENT)?;
        pipeline.indirect_shape(renderer)?;
        self.validate_outputs(pipeline, states, empty, predicated)
    }

    pub(in crate::direct3d::d3d12) fn indirect_mesh(
        &self,
        renderer: &mut impl Renderer,
        cmd: &Indirect,
        queries: &Active,
    ) -> Result<()> {
        if let Some(grids) = cmd.uploaded_mesh() {
            // Match the GPU normalizer: out-of-contract grids do no work.
            for groups in grids.filter(|&g| valid_grid(g)) {
                self.mesh(renderer, groups, queries)?;
            }
            return Ok(());
        }
        let records = cmd.mesh_record_count().unwrap_or(cmd.max);
        if records == 0 {
            return Ok(());
        }
        let pipeline = self.pipeline.ok_or(Error::INVALID_ARGUMENT)?;
        let mesh = pipeline.mesh.as_ref().ok_or(Error::INVALID_ARGUMENT)?;
        let shape = pipeline.indirect_shape(renderer)?;
        let capacity = shape.groups;
        let mut scratch = Window::new(mesh, shape, self.views)?;
        let params = BufferMemory::zeroed(RECORD_BYTES);
        let implicit = BufferMemory::new(cmd.max.to_le_bytes().into());
        let stream = cmd.counted().unwrap_or_else(|| cmd.span(&implicit, 0));
        for first in 0..records {
            let record = CountedIndirect {
                offset: stream.offset + first * stream.stride,
                first,
                records: 1,
                ..stream
            };
            let plan = renderer.plan_indirect_mesh(record, capacity)?;
            for window in 0..GROUP_LIMIT.div_ceil(capacity) {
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
