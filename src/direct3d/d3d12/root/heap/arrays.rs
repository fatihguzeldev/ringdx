//! Read volatile entries once per acceptance. Each descriptor contributes
//! (first, count) to a GPU table, with zero count for null views. Only
//! tables with differing live layouts add a third word per descriptor.
use super::*;
use crate::{
    graphics::modern::BufferMemory,
    shaders::dxbc::{BufferArray, ComponentType, StorageKind},
};
use std::collections::HashMap;

#[derive(Default)]
struct Sources {
    addresses: HashMap<u64, usize>,
    buffers: Vec<(Buffer, Range<u32>)>,
    indices: Vec<u32>,
    format: Option<TypedFormat>,
    mapping: Option<ComponentMapping>,
    mixed: bool,
}

// Bits 13..15 are free in the regular buffer view layout. Keep the codec
// and channel routing at the same offsets as WebGPU's storage bounds.
fn layout(format: Option<TypedFormat>, mapping: ComponentMapping) -> u32 {
    let channels = u32::from(mapping.bits() ^ ComponentMapping::default().bits()) << 16;
    let Some(format) = format else {
        return channels;
    };
    let texel = format.buffer_view().unwrap();
    channels | texel.lanes << 13 | texel.buffer_layout(format.bytes_per_pixel())
}

impl Sources {
    // Upgrade once, in place, only after seeing a second live layout. Existing
    // rows share the first format, so no second descriptor walk is needed.
    fn promote(&mut self, records: &mut Vec<u8>, index: usize) -> Result<()> {
        let len = records.len() / 8;
        records
            .try_reserve_exact(len * 4)
            .map_err(|_| Error::OUT_OF_MEMORY)?;
        records.resize(len * 12, 0);
        let old = layout(self.format, self.mapping.unwrap()).to_le_bytes();
        let scale = self.format.map_or(1, TypedFormat::bytes_per_pixel);
        for i in (0..index).rev() {
            let first = u32::from_le_bytes(records[i * 8..i * 8 + 4].try_into().unwrap());
            let count = u32::from_le_bytes(records[i * 8 + 4..i * 8 + 8].try_into().unwrap());
            let row = &mut records[i * 12..i * 12 + 12];
            row[..4].copy_from_slice(&(first * scale).to_le_bytes());
            row[4..8].copy_from_slice(&count.to_le_bytes());
            row[8..].copy_from_slice(if count != 0 { &old } else { &[0; 4] });
        }
        self.mixed = true;
        self.mapping = Some(ComponentMapping::default());
        Ok(())
    }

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

    fn bind(mut self, table: &ShaderTable, array: BufferArray, records: &mut [u8]) -> Result<()> {
        let slot = array.slot + 1;
        // The payload occupies a private, initially unbound slot in
        // this snapshot. All-null arrays need only their zero-count rows.
        if self.buffers.is_empty() {
            return Ok(());
        }
        let row_size = if self.mixed { 12 } else { 8 };
        let stride = match array.kind {
            StorageKind::Typed { component, .. } if self.mixed => {
                // Bind a byte-addressed view of the original component class.
                // CPU validation still checks every row's true layout.
                self.format = Some(match component {
                    ComponentType::Float => TypedFormat::R8Unorm,
                    ComponentType::Sint => TypedFormat::R8Sint,
                    ComponentType::Uint => TypedFormat::R8Uint,
                });
                1
            }
            StorageKind::Raw => 4,
            StorageKind::Feedback { .. } => return Err(Error::INVALID_ARGUMENT),
            StorageKind::Structured { stride } => stride,
            StorageKind::Typed { .. } => self
                .format
                .ok_or(Error::INVALID_ARGUMENT)?
                .bytes_per_pixel(),
        };
        if let [(buffer, range)] = self.buffers.as_slice() {
            // Do not capture an unused upload prefix when every view starts
            // late in a large persistent mapping.
            if range.start != 0 {
                let base = range.start / stride;
                for row in records.chunks_exact_mut(row_size) {
                    if row[4..8] != [0; 4] {
                        let first = u32::from_le_bytes(row[..4].try_into().unwrap());
                        row[..4].copy_from_slice(&(first - base).to_le_bytes());
                    }
                }
            }
            return table.bind_buffer_descriptor(
                slot,
                self.mapping,
                if matches!(array.kind, StorageKind::Structured { .. }) {
                    stride
                } else {
                    0
                },
                self.format,
                Some((buffer, range.clone())),
                None,
            );
        }
        // A direct view above keeps its page map. Gathering several sources
        // into a dense payload would make missing tiles appear resident.
        if array.residency
            && self
                .buffers
                .iter()
                .any(|(buffer, _)| buffer.memory().tiled_resource().is_some())
        {
            return Err(Error::UNSUPPORTED);
        }
        let mut starts = Vec::new();
        starts
            .try_reserve_exact(self.buffers.len())
            .map_err(|_| Error::OUT_OF_MEMORY)?;
        let mut bytes = 0u32;
        for (buffer, range) in &mut self.buffers {
            // Subword typed views can start or end inside a GPU copy word.
            // Expand the transfer only within this resource. The original
            // element counts still bound every indexed load and BUFINFO.
            if stride < 4 {
                range.start &= !3;
                range.end = range
                    .end
                    .checked_next_multiple_of(4)
                    .filter(|end| *end <= buffer.size())
                    .ok_or(Error::UNSUPPORTED)?;
            }
            starts.push(bytes / stride);
            bytes = bytes
                .checked_add(range.end - range.start)
                .ok_or(Error::UNSUPPORTED)?;
        }
        for (row, &id) in records.chunks_exact_mut(row_size).zip(&self.indices) {
            if row[4..8] == [0; 4] {
                continue;
            }
            let i = id as usize;
            let first = u32::from_le_bytes(row[..4].try_into().unwrap());
            let index = first - self.buffers[i].1.start / stride + starts[i];
            row[..4].copy_from_slice(&index.to_le_bytes());
        }
        table.bind_array_sources(
            slot,
            self.buffers,
            bytes,
            self.format,
            self.mapping.unwrap_or_default(),
        )
    }
}

impl Heap {
    pub(super) fn bind_array(
        &self,
        table: &ShaderTable,
        start: u32,
        array: BufferArray,
        live: u32,
    ) -> Result<()> {
        let entries = self.entries.borrow();
        let span = entries
            .get(start as usize..(start + live) as usize)
            .ok_or(Error::INVALID_ARGUMENT)?;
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
                format,
                ..
            } = &entry.0
            else {
                return Err(Error::INVALID_ARGUMENT);
            };
            let stride = match (array.kind, *format) {
                (StorageKind::Raw, None) if *actual == 0 => 4,
                (StorageKind::Structured { stride }, None) if *actual == stride => stride,
                (StorageKind::Typed { component, .. }, Some(format))
                    if format
                        .buffer_view()
                        .is_some_and(|v| v.component == component) =>
                {
                    format.bytes_per_pixel()
                }
                _ => return Err(Error::INVALID_ARGUMENT),
            };
            let Some(buffer) = resource else {
                continue;
            };
            let buffer = buffer.upgrade()?;
            if array.payload {
                if !sources.mixed {
                    if sources.mapping.is_none() {
                        sources.mapping = Some(*mapping);
                        sources.format = *format;
                    } else if sources.mapping != Some(*mapping) || sources.format != *format {
                        sources.promote(&mut bytes, i)?;
                    }
                }
                sources.add(i, span.len(), buffer, range.clone())?;
            }
            let first = if sources.mixed && format.is_some() {
                range.start
            } else {
                range.start / stride
            };
            let count = (range.end - range.start) / stride;
            let size = if sources.mixed { 12 } else { 8 };
            let row = &mut bytes[i * size..(i + 1) * size];
            row[..4].copy_from_slice(&first.to_le_bytes());
            row[4..8].copy_from_slice(&count.to_le_bytes());
            if sources.mixed {
                row[8..].copy_from_slice(&layout(*format, *mapping).to_le_bytes());
            }
        }
        let metadata = sources.mixed.then_some(TypedFormat::Rgb32Uint);
        sources.bind(table, array, &mut bytes)?;
        table.bind_synthetic_srv(
            array.slot,
            BufferMemory::new(bytes.into()),
            metadata,
            ComponentMapping::default(),
        )
    }
}
