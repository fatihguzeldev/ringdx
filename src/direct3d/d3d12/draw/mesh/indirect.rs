//! The CPU only knows the maximum legal grid. A GPU pass uses the live
//! dimensions and count to populate flat windows; inactive windows dispatch
//! zero groups and consume zero indexed records.
use super::*;
use crate::direct3d::d3d12::{indirect::Indirect, queries::Active};

const GROUP_LIMIT: u32 = 1 << 22;
const RECORD_BYTES: u32 = 32;

impl GraphicsPipeline {
    fn indirect_capacity(&self, renderer: &impl Renderer) -> Result<u32> {
        let mesh = self.mesh.as_ref().ok_or(Error::INVALID_ARGUMENT)?;
        if mesh.parent.is_some() {
            return Err(Error::UNSUPPORTED);
        }
        let limit = self
            .device
            .buffer_limit()
            .min(renderer.indirect_mesh_buffer_limit())
            .min(128 << 20);
        let capacity = mesh.capacity(limit)?;
        if u64::from(GROUP_LIMIT.div_ceil(capacity) * RECORD_BYTES) > limit {
            return Err(Error::UNSUPPORTED);
        }
        Ok(capacity)
    }
}

impl<'a> Graphics<'a> {
    pub(in crate::direct3d::d3d12) fn validate_indirect_mesh(
        &self,
        states: &mut GroupStates<'a>,
        renderer: &impl Renderer,
        empty: bool,
        queries: &Active,
    ) -> Result<()> {
        let pipeline = self.pipeline.ok_or(Error::INVALID_ARGUMENT)?;
        pipeline.indirect_capacity(renderer)?;
        self.validate_outputs(pipeline, states, empty, queries)
    }

    pub(in crate::direct3d::d3d12) fn indirect_mesh(
        &self,
        renderer: &mut impl Renderer,
        cmd: &Indirect,
        queries: &Active,
    ) -> Result<()> {
        if cmd.max == 0 {
            return Ok(());
        }
        let pipeline = self.pipeline.ok_or(Error::INVALID_ARGUMENT)?;
        let mesh = pipeline.mesh.as_ref().ok_or(Error::INVALID_ARGUMENT)?;
        let capacity = pipeline.indirect_capacity(renderer)?;
        let output = Output::new(mesh, capacity);
        let params = BufferMemory::zeroed(RECORD_BYTES);
        let implicit = BufferMemory::new(cmd.max.to_le_bytes().into());
        let stream = cmd.counted().unwrap_or_else(|| cmd.span(&implicit, 0));
        for first in 0..stream.records {
            let record = CountedIndirect {
                offset: stream.offset + first * stream.stride,
                first,
                records: 1,
                ..stream
            };
            let plan = renderer.plan_indirect_mesh(record, capacity)?;
            for window in 0..GROUP_LIMIT.div_ceil(capacity) {
                if first != 0 || window != 0 {
                    output.reset(renderer)?;
                }
                renderer.copy_modern_buffer(
                    &plan,
                    window * RECORD_BYTES,
                    &params,
                    0,
                    RECORD_BYTES,
                )?;
                dispatch(
                    renderer,
                    &mesh.shader,
                    &params,
                    modern::DispatchGroups::Indirect {
                        buffer: &params,
                        offset: 16,
                    },
                    output.buffers(),
                    queries,
                )?;
                self.retire(renderer, queries, &output, &params, capacity)?;
            }
        }
        Ok(())
    }
}
