//! Read volatile entries once per acceptance. Each descriptor contributes
//! (first, count) to a GPU table, with zero count for null views. Only
//! tables with differing live layouts add a third word per descriptor.
use super::*;
use crate::{
    graphics::{modern::BufferMemory, tiled::TILE_BYTES},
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

    // Usually one span per resource is cheapest. Under address pressure
    // split spans at holes, preserving overlap and repeated descriptors.
    // Work from the captured rows, without rereading volatile heap entries.
    fn compact(
        &mut self,
        records: &[u8],
        row_size: usize,
        stride: u32,
        residency: bool,
    ) -> Result<()> {
        let mut ranges = Vec::new();
        for (i, row) in records.chunks_exact(row_size).enumerate() {
            let count = u32::from_le_bytes(row[4..8].try_into().unwrap());
            if count == 0 {
                continue;
            }
            let start = u32::from_le_bytes(row[..4].try_into().unwrap()) * stride;
            // Mixed typed rows store a byte base and the per-view stride.
            let width = if self.mixed && self.format.is_some() {
                u32::from(row[8] & 31)
            } else {
                stride
            };
            ranges.try_reserve(1).map_err(|_| Error::OUT_OF_MEMORY)?;
            ranges.push((self.indices[i], start, start + count * width, i as u32));
        }
        ranges.sort_unstable_by_key(|&(id, start, ..)| (id, start));
        let original = std::mem::take(&mut self.buffers);
        let mut previous = None;
        for (id, start, end, index) in ranges {
            let source = &original[id as usize].0;
            // A sparse relocation preserves both the element and tile
            // phase. Shorter gaps cannot free a complete alignment period.
            let alignment = if residency && source.memory().tiled_resource().is_some() {
                TILE_BYTES * (stride >> stride.trailing_zeros())
            } else {
                4
            };
            if previous == Some(id)
                && let Some((_, range)) = self.buffers.last_mut()
                && start.saturating_sub(range.end) < alignment
            {
                range.end = range.end.max(end);
            } else {
                self.buffers
                    .try_reserve(1)
                    .map_err(|_| Error::OUT_OF_MEMORY)?;
                self.buffers.push((source.clone(), start..end));
                previous = Some(id);
            }
            self.indices[index as usize] = self.buffers.len() as u32 - 1;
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
        let transfer_bytes = |range: &Range<u32>| {
            u64::from(range.end).next_multiple_of(4) - u64::from(range.start & !3)
        };
        let mut tiled = false;
        let span_bytes: u64 = self
            .buffers
            .iter()
            .map(|(source, range)| {
                let size = transfer_bytes(range);
                if array.residency && source.memory().tiled_resource().is_some() {
                    tiled = true;
                    // Allow for intra-page placement and stride alignment.
                    size + u64::from(TILE_BYTES)
                        * u64::from(1 + (stride >> stride.trailing_zeros()))
                } else {
                    size
                }
            })
            .sum();
        if span_bytes > table.gather_limit() {
            self.compact(records, row_size, stride, array.residency)?;
            // The remaining views can still exceed one physical buffer.
            // Use the same page directory as status-bearing reserved views.
            // Its virtual byte offsets are checked before allocating pages.
            tiled = tiled
                || self
                    .buffers
                    .iter()
                    .map(|(_, range)| transfer_bytes(range))
                    .sum::<u64>()
                    > table.gather_limit();
        }
        let starts = table.bind_array_sources(
            slot,
            self.buffers,
            stride,
            tiled,
            self.format,
            self.mapping.unwrap_or_default(),
        )?;
        for (row, &id) in records.chunks_exact_mut(row_size).zip(&self.indices) {
            if row[4..8] == [0; 4] {
                continue;
            }
            let i = id as usize;
            let first = u32::from_le_bytes(row[..4].try_into().unwrap());
            let [source, destination] = starts[i];
            let index = first - source + destination;
            row[..4].copy_from_slice(&index.to_le_bytes());
        }
        Ok(())
    }
}

pub(super) fn projected_stride(
    kind: StorageKind,
    stride: u32,
    format: Option<TypedFormat>,
) -> Option<u32> {
    match (kind, format) {
        (StorageKind::Raw, None) if stride == 0 => Some(4),
        (StorageKind::Structured { stride: expected }, None) if stride == expected => Some(stride),
        (StorageKind::Typed { component, .. }, Some(format))
            if format.buffer_view()?.component == component =>
        {
            Some(format.bytes_per_pixel())
        }
        _ => None,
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
            let View::Buffer {
                read_mapping: Some(mapping),
                resource,
                range,
                stride: actual,
                format,
                ..
            } = &entry.0
            else {
                continue;
            };
            let Some(stride) = projected_stride(array.kind, *actual, *format) else {
                continue;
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
