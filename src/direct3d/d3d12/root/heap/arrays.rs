//! Read volatile entries once per acceptance. Each descriptor contributes
//! (first element, count) to a GPU table, with zero count for null views.
use super::*;
use crate::{graphics::modern::BufferMemory, shaders::dxbc::BufferArray};

impl Heap {
    pub(super) fn bind_array(
        &self,
        table: &ShaderTable,
        start: u32,
        array: BufferArray,
    ) -> Result<()> {
        let live = self
            .extent(File::Srv)
            .saturating_sub(start)
            .min(array.count);
        let entries = self.entries.borrow();
        let span = entries
            .get(start as usize..(start + live) as usize)
            .ok_or(Error::INVALID_ARGUMENT)?;
        let stride = array.element_bytes();
        let mut bytes = Vec::new();
        bytes
            .try_reserve_exact(span.len().max(1) * 8)
            .map_err(|_| Error::OUT_OF_MEMORY)?;
        let mut source: Option<Buffer> = None;
        let mut end = 0;
        for entry in span {
            let mut first = 0;
            let mut count = 0;
            if let Some(entry) = entry
                && entry.file() == File::Srv
            {
                let View::Buffer {
                    read_mapping: Some(mapping),
                    resource,
                    range,
                    stride: actual,
                    format: None,
                    ..
                } = &entry.0
                else {
                    return Err(Error::INVALID_ARGUMENT);
                };
                if *actual != array.stride {
                    return Err(Error::INVALID_ARGUMENT);
                }
                if *mapping != ComponentMapping::default() {
                    return Err(Error::UNSUPPORTED);
                }
                if let Some(buffer) = resource {
                    let buffer = buffer.upgrade()?;
                    if let Some(previous) = &source {
                        if !buffer.same_object(previous) {
                            return Err(Error::UNSUPPORTED);
                        }
                    } else {
                        source = Some(buffer);
                    }
                    end = end.max(range.end);
                    first = range.start / stride;
                    count = (range.end - range.start) / stride;
                }
            }
            bytes.extend_from_slice(&first.to_le_bytes());
            bytes.extend_from_slice(&count.to_le_bytes());
        }
        if bytes.is_empty() {
            bytes.resize(8, 0);
        }
        table.write_srv(
            array.slot + 1,
            source.as_ref().map(|buffer| (buffer, 0..end)),
        )?;
        table.bind_synthetic_srv(array.slot, BufferMemory::new(bytes.into()))
    }
}
