//! Read volatile entries once per acceptance. Each descriptor contributes
//! (first element, count) to a GPU table, with zero count for null views.
use super::*;
use crate::{graphics::modern::BufferMemory, shaders::dxbc::BufferArray};
use std::collections::HashMap;

#[derive(Default)]
struct Sources {
    addresses: HashMap<u64, usize>,
    buffers: Vec<(Buffer, Range<u32>)>,
    indices: Vec<u32>,
}

impl Sources {
    fn add(&mut self, index: usize, len: usize, buffer: Buffer, range: Range<u32>) -> Result<()> {
        let key = buffer.gpu_virtual_address();
        let id = if self
            .buffers
            .first()
            .is_some_and(|(first, _)| buffer.same_object(first))
        {
            0
        } else if let Some(&id) = self.addresses.get(&key) {
            if !buffer.same_object(&self.buffers[id].0) {
                return Err(Error::UNSUPPORTED);
            }
            id
        } else {
            let id = self.buffers.len();
            self.addresses
                .try_reserve(1)
                .map_err(|_| Error::OUT_OF_MEMORY)?;
            self.buffers
                .try_reserve(1)
                .map_err(|_| Error::OUT_OF_MEMORY)?;
            self.addresses.insert(key, id);
            self.buffers.push((buffer, range.clone()));
            id
        };
        let span = &mut self.buffers[id].1;
        span.start = span.start.min(range.start);
        span.end = span.end.max(range.end);
        if id != 0 {
            if self.indices.is_empty() {
                self.indices
                    .try_reserve_exact(len)
                    .map_err(|_| Error::OUT_OF_MEMORY)?;
                self.indices.resize(len, 0);
            }
            self.indices[index] = id as u32;
        }
        Ok(())
    }

    fn bind(self, table: &ShaderTable, array: BufferArray, records: &mut [u8]) -> Result<()> {
        let slot = array.slot + 1;
        let stride = array.element_bytes();
        if self.buffers.is_empty() {
            return table.write_srv(slot, None);
        }
        if let [(buffer, range)] = self.buffers.as_slice() {
            // Do not capture an unused upload prefix when every view starts
            // late in a large persistent mapping.
            if range.start != 0 {
                let base = range.start / stride;
                for row in records.chunks_exact_mut(8) {
                    if row[4..] != [0; 4] {
                        let first = u32::from_le_bytes(row[..4].try_into().unwrap());
                        row[..4].copy_from_slice(&(first - base).to_le_bytes());
                    }
                }
            }
            return table.write_srv(slot, Some((buffer, range.clone())));
        }
        let mut starts = Vec::new();
        starts
            .try_reserve_exact(self.buffers.len())
            .map_err(|_| Error::OUT_OF_MEMORY)?;
        let mut bytes = 0u32;
        for (_, range) in &self.buffers {
            starts.push(bytes / stride);
            bytes = bytes
                .checked_add(range.end - range.start)
                .ok_or(Error::UNSUPPORTED)?;
        }
        for (row, &id) in records.chunks_exact_mut(8).zip(&self.indices) {
            if row[4..] == [0; 4] {
                continue;
            }
            let i = id as usize;
            let first = u32::from_le_bytes(row[..4].try_into().unwrap());
            let index = first - self.buffers[i].1.start / stride + starts[i];
            row[..4].copy_from_slice(&index.to_le_bytes());
        }
        table.bind_array_sources(slot, self.buffers, bytes)
    }
}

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
        let size = span.len().max(1) * 8;
        let mut bytes = Vec::new();
        bytes
            .try_reserve_exact(size)
            .map_err(|_| Error::OUT_OF_MEMORY)?;
        bytes.resize(size, 0);
        let mut sources = Sources::default();
        for (i, entry) in span.iter().enumerate() {
            let Some(entry) = entry else {
                continue;
            };
            if entry.file() != File::Srv {
                continue;
            }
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
            let Some(buffer) = resource else {
                continue;
            };
            if *mapping != ComponentMapping::default() {
                return Err(Error::UNSUPPORTED);
            }
            sources.add(i, span.len(), buffer.upgrade()?, range.clone())?;
            let first = range.start / stride;
            let count = (range.end - range.start) / stride;
            bytes[i * 8..i * 8 + 4].copy_from_slice(&first.to_le_bytes());
            bytes[i * 8 + 4..i * 8 + 8].copy_from_slice(&count.to_le_bytes());
        }
        sources.bind(table, array, &mut bytes)?;
        table.bind_synthetic_srv(array.slot, BufferMemory::new(bytes.into()))
    }
}
