//! The GPU loads live dimensions and counts for device-owned records.
//! Exact words can reduce scratch and window counts. Otherwise plan for
//! the legal grid limit and issue zero groups in unused windows.
use super::*;
use crate::direct3d::d3d12::{
    indirect::{Indirect, Projection},
    queries::Active,
};

const RECORD_BYTES: u32 = 32;

fn grid_size(grid: [u32; 3]) -> u32 {
    if valid_grid(grid) {
        grid.into_iter().product()
    } else {
        0
    }
}

fn record_windows(grid: Option<[u32; 3]>, capacity: u32) -> u32 {
    grid.map_or(GROUP_LIMIT, grid_size).div_ceil(capacity)
}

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
        roots: &[Projection<'_>],
    ) -> Result<()> {
        let count = cmd.mesh_record_count();
        if count == Some(0) {
            return Ok(());
        }
        let mut grids = cmd.uploaded_mesh();
        // A proven device count limits the schedule, but the GPU still
        // checks that count at the original record ordinal.
        if cmd.mesh_uploads().1
            && count.is_some()
            && let Some(grids) = grids.as_mut()
        {
            // Match the GPU normalizer: out-of-contract grids do no work.
            for (i, groups) in grids.enumerate() {
                if grid_size(groups) == 0 {
                    continue;
                }
                cmd.transfer_roots(renderer, roots, i as u32, false)?;
                self.mesh(renderer, groups, queries)?;
                cmd.transfer_roots(renderer, roots, i as u32, true)?;
            }
            return Ok(());
        }
        let records = count.unwrap_or(cmd.max);
        // Preserve record ordinals, including empty grids. The live count
        // stays on the GPU, but a single shared window fits all captured grids.
        let pipeline = self.pipeline.ok_or(Error::INVALID_ARGUMENT)?;
        let mesh = pipeline.mesh.as_ref().ok_or(Error::INVALID_ARGUMENT)?;
        let bounds = grids.clone().map(|grids| mesh.bounds(grids));
        #[cfg(any(test, target_arch = "wasm32"))]
        let bounds = bounds.or_else(|| {
            // Stop at the first unproved word. A fully known copy can use
            // scratch sized for its largest record instead of the profile limit.
            let groups = (0..records).try_fold(0, |max, i| {
                Some(max.max(grid_size(cmd.known_mesh_grid(i)?)))
            })?;
            let mut bounds = mesh.upload_bounds();
            bounds.groups = groups;
            Some(bounds)
        });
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
            // Scratch covers the largest record, but a copied grid may need
            // fewer windows even when another record is completely opaque.
            let grid = grids.as_mut().and_then(Iterator::next);
            #[cfg(any(test, target_arch = "wasm32"))]
            let grid = grid.or_else(|| cmd.known_mesh_grid(first));
            let windows = record_windows(grid, capacity);
            if windows == 0 {
                continue;
            }
            let record = CountedIndirect {
                offset: stream.offset + first * stream.stride,
                first,
                records: 1,
                ..stream
            };
            // Keep the original count and ordinal. Every window of this
            // record sees the same root values, including UAV updates.
            cmd.transfer_roots(renderer, roots, first, false)?;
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
            cmd.transfer_roots(renderer, roots, first, true)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_unknown_mesh_record_does_not_expand_its_neighbors() {
        let records = [
            Some([2, 3, 4]),
            None,
            Some([0, 5, 4]),
            Some([65536, 1, 1]),
            Some([65535, 65, 1]),
            Some([65, 1, 1]),
        ];
        assert_eq!(
            records.map(|g| record_windows(g, 64)),
            [1, 65536, 0, 0, 0, 2]
        );
    }
}
