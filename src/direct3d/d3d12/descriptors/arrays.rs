//! Several SRVs of one resource are served directly. When the table spans
//! multiple resources, gather their captured ranges immediately before the
//! dispatch, after preceding GPU writes and queue waits.
use super::*;
use crate::graphics::{Renderer, tiled::TileBufferCopy};

mod sparse;

pub(super) struct Gather {
    sources: Vec<(Buffer, Range<u32>)>,
    aliases: Vec<sparse::Alias>,
    copies: Vec<TileBufferCopy>,
}

impl Gather {
    pub(super) fn validate<'a>(
        &'a self,
        bindings: &Bindings,
        states: &mut GroupStates<'a>,
        read: S,
    ) -> Result<()> {
        for (source, range) in &self.sources {
            // The dispatch binds a private copy. Only the actual source
            // interval conflicts with writes, including ranged UAV counters
            // whose view IDs differ from the underlying allocation.
            let overlaps = |memory: &BufferMemory, offset: u32, size: u32| {
                let (heap, base) = memory.view_source().unwrap_or((memory, 0));
                heap.id() == source.memory().id()
                    && base + offset < range.end
                    && range.start < base + offset + size
            };
            if bindings.writes.iter().flatten().any(|write| {
                overlaps(&write.buffer, write.offset, write.size)
                    || write
                        .counter
                        .as_ref()
                        .is_some_and(|c| overlaps(c, 0, c.size()))
            }) {
                return Err(Error::UNSUPPORTED);
            }
            // Persistent mappings and GPU copies both address the backing heap.
            states.access_buffer_range(source, read, range.clone())?;
        }
        // Queue waits and preceding mappings have now resolved. No data
        // copy can preserve a null page.
        for alias in &self.aliases {
            alias.project()?;
        }
        Ok(())
    }
}

impl Bindings {
    // WebGPU treats the entire allocation as writable, even when a placed
    // SRV uses a disjoint interval. Copy only those reads, immediately before
    // each draw or dispatch. Keep the original Retained::Buffer entries for
    // state, lifetime and counter checks. Overlaps still fail validation.
    pub(in crate::direct3d::d3d12) fn isolate_reads(
        self: &Rc<Self>,
        uavs: &Self,
    ) -> Result<Rc<Self>> {
        let mut result = self.clone();
        if self.reads.is_empty() || uavs.writes.is_empty() {
            return Ok(result);
        }
        let mut copies = Vec::new();
        for (&(_, slot), view) in self
            .resources
            .range((Register::Resource, 0)..(Register::Unordered, 0))
        {
            let Retained::Buffer(source, range) = view else {
                continue;
            };
            if !source.is_placed() {
                continue;
            }
            let Some(write) = uavs
                .writes
                .iter()
                .flatten()
                .find(|w| w.buffer.id() == source.memory().id())
            else {
                continue;
            };
            if write.offset < range.end && range.start < write.offset + write.size {
                continue;
            }
            let start = range.start & !3;
            let end = range
                .end
                .checked_next_multiple_of(4)
                .filter(|&end| end <= source.memory().size())
                .ok_or(Error::UNSUPPORTED)?;
            let read = Rc::make_mut(&mut result).reads[slot as usize]
                .as_mut()
                .ok_or(Error::INVALID_ARGUMENT)?;
            let size = end - start;
            read.buffer = BufferMemory::zeroed(size);
            read.offset = range.start - start;
            copies.push(TileBufferCopy {
                source: source.memory().clone(),
                source_offset: start,
                destination: read.buffer.clone(),
                destination_offset: 0,
                size,
                predicates: vec![],
            });
        }
        if !copies.is_empty() {
            Rc::make_mut(&mut result).arrays.push(Rc::new(Gather {
                sources: Vec::new(),
                aliases: Vec::new(),
                copies,
            }));
        }
        Ok(result)
    }

    pub(in crate::direct3d::d3d12) fn gather_arrays(
        &self,
        renderer: &mut impl Renderer,
    ) -> Result<()> {
        for array in &self.arrays {
            for batch in array.copies.chunk_by(|a, b| {
                a.source.tiled_resource().is_some() == b.source.tiled_resource().is_some()
            }) {
                if batch[0].source.tiled_resource().is_some() {
                    for copy in batch {
                        renderer.copy_modern_buffer(
                            &copy.source,
                            copy.source_offset,
                            &copy.destination,
                            copy.destination_offset,
                            copy.size,
                        )?;
                    }
                } else {
                    // The physical batch API checks ranges and emits a single
                    // encoder for the materialized sources, regardless of count.
                    renderer.copy_tile_buffers(batch, None)?;
                }
            }
        }
        Ok(())
    }
}

// The descriptor metadata and payload allocation are immutable for the
// submission. Retain sources in every stage for state validation.
pub(in crate::direct3d::d3d12) struct ArrayView {
    metadata: StorageView,
    payload: Option<Payload>,
}

struct Payload {
    buffer: Option<StorageView>,
    texture: Option<TextureView>,
    source: Retained,
}

impl ShaderTable {
    pub(in crate::direct3d::d3d12) fn array_view(&self, slot: u32, has_payload: bool) -> ArrayView {
        let views = self.0.views.borrow();
        ArrayView {
            metadata: views.reads[slot as usize].as_ref().unwrap().clone(),
            // Sampler rows occupy only one SRV. The adjacent slot may belong
            // to an unrelated binding in either shader.
            payload: views
                .resources
                .get(&(Register::Resource, slot + 1))
                .filter(|_| has_payload)
                .map(|source| Payload {
                    buffer: views.reads.get(slot as usize + 1).cloned().flatten(),
                    texture: views.textures.get(slot as usize + 1).cloned().flatten(),
                    source: source.clone(),
                }),
        }
    }

    pub(in crate::direct3d::d3d12) fn share_array(
        &self,
        slot: u32,
        array: &ArrayView,
        first_stage: bool,
    ) -> Result<()> {
        self.update(Register::Resource, slot, None, |views| {
            set(&mut views.reads, slot, Some(array.metadata.clone()))
        })?;
        let Some(payload) = &array.payload else {
            return Ok(());
        };
        self.update(
            Register::Resource,
            slot + 1,
            Some(payload.source.clone()),
            |views| {
                if first_stage && let Retained::Gather(gather) = &payload.source {
                    views.arrays.push(gather.clone());
                }
                if let Some(texture) = &payload.texture {
                    set(&mut views.textures, slot + 1, Some(texture.clone()))
                } else {
                    set(&mut views.reads, slot + 1, payload.buffer.clone())
                }
            },
        )
    }

    pub(in crate::direct3d::d3d12) fn gather_limit(&self) -> u64 {
        self.0.device.buffer_limit().min(u64::from(u32::MAX))
    }

    pub(in crate::direct3d::d3d12) fn bind_array_sources(
        &self,
        slot: u32,
        mut sources: Vec<(Buffer, Range<u32>)>,
        stride: u32,
        tiled: bool,
        format: Option<TypedFormat>,
        mapping: ComponentMapping,
    ) -> Result<Vec<[u32; 2]>> {
        let mut starts = Vec::new();
        starts
            .try_reserve_exact(sources.len())
            .map_err(|_| Error::OUT_OF_MEMORY)?;
        // Paged raw and structured views address whole words. Keep the
        // same checked 32-bit bounds as the shader, including its end.
        let unit = if tiled && format.is_none() { 4 } else { 1 };
        let mut length = 0u32;
        for (source, range) in &mut sources {
            if !self.0.device.same_device(source.device()) {
                return Err(Error::INVALID_ARGUMENT);
            }
            if tiled && source.memory().tiled_resource().is_some() {
                starts.push([range.start / stride, 0]);
                continue;
            }
            // Subword typed views can start or end inside a GPU copy word.
            // Only the transfer expands. Logical counts remain unchanged.
            if stride < 4 {
                range.start &= !3;
                range.end = range
                    .end
                    .checked_next_multiple_of(4)
                    .filter(|end| *end <= source.size())
                    .ok_or(Error::UNSUPPORTED)?;
            }
            starts.push([range.start / stride, length / (stride / unit)]);
            length = length
                .checked_add((range.end - range.start) / unit)
                .ok_or(Error::UNSUPPORTED)?;
        }
        let payload = if tiled {
            sparse::payload(&self.0.device, &sources, &mut starts, stride, unit, length)?
        } else {
            BufferMemory::zeroed(length)
        };
        let mut aliases = Vec::new();
        let mut copies = Vec::new();
        if !tiled {
            copies
                .try_reserve_exact(sources.len())
                .map_err(|_| Error::OUT_OF_MEMORY)?;
        }
        for ((source, range), [_, first]) in sources.iter_mut().zip(&starts) {
            let size = range.end - range.start;
            let start = source.offset(range.start, size)?;
            *range = start..start + size;
            if let Some(to) = payload.tiled_resource() {
                let destination_offset = u64::from(*first) * u64::from(stride);
                if let Some(from) = source.memory().tiled_resource() {
                    aliases.try_reserve(1).map_err(|_| Error::OUT_OF_MEMORY)?;
                    aliases.push(sparse::Alias::new(
                        from,
                        to,
                        range.clone(),
                        destination_offset,
                    ));
                } else {
                    sparse::append_dense(
                        &mut copies,
                        source.memory(),
                        range.clone(),
                        to,
                        destination_offset,
                    )?;
                }
            } else {
                copies.push(TileBufferCopy {
                    source: source.memory().clone(),
                    source_offset: start,
                    destination: payload.clone(),
                    destination_offset: first * stride,
                    size,
                    predicates: vec![],
                });
            }
        }
        self.bind_synthetic_srv(slot, payload, format, mapping)?;
        let gather = Rc::new(Gather {
            sources,
            aliases,
            copies,
        });
        self.update(
            Register::Resource,
            slot,
            Some(Retained::Gather(gather.clone())),
            |views| {
                views.arrays.push(gather);
                Ok(())
            },
        )?;
        Ok(starts)
    }
}
