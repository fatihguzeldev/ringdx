//! Batched region copies can run in any order. A destination must be
//! disjoint from every other read and write in the call.
use super::{Buffer, CommandList, Error, QueueType, Result};

pub(crate) struct BufferRegion {
    pub destination: (Buffer, u32),
    pub source: (Buffer, u32),
    pub size: u32,
}

impl CommandList {
    // Queue and pass restrictions apply even to zero-sized operations.
    pub(crate) fn validate_batch(&self, copy: bool) -> Result<()> {
        if self.pass.is_some()
            || self.edges.waiting()
            || self.kind() == QueueType::Bundle
            || self.kind() == QueueType::Copy && !copy
        {
            Err(Error::INVALID_ARGUMENT)
        } else {
            Ok(())
        }
    }

    pub(crate) fn copy_buffer_regions(&mut self, regions: &[BufferRegion]) -> Result<()> {
        let mut spans = Vec::new();
        spans
            .try_reserve_exact(regions.len().saturating_mul(2))
            .map_err(|_| Error::OUT_OF_MEMORY)?;
        for region in regions {
            for ((buffer, offset), write) in [(&region.destination, true), (&region.source, false)]
            {
                if !self.device().same_device(buffer.device()) {
                    return Err(Error::INVALID_ARGUMENT);
                }
                buffer.offset(*offset, region.size)?;
                if region.size != 0 {
                    let start = buffer.gpu_virtual_address() + u64::from(*offset);
                    spans.push((start, start + u64::from(region.size), write));
                }
            }
        }
        spans.sort_unstable();
        let (mut any_end, mut write_end) = (0, 0);
        for (start, end, write) in spans {
            if start < write_end || write && start < any_end {
                return Err(Error::INVALID_ARGUMENT);
            }
            if write {
                write_end = end;
            }
            any_end = any_end.max(end);
        }
        for region in regions {
            let (dst, x) = &region.destination;
            let (src, y) = &region.source;
            self.copy_buffer_region(dst, *x, src, *y, region.size);
        }
        Ok(())
    }
}
