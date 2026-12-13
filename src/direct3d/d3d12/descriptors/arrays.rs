//! Several SRVs of one resource are served directly. When the table spans
//! multiple resources, gather one byte interval per source immediately before
//! the dispatch, after preceding GPU writes and queue waits.
use super::*;
use crate::graphics::{Renderer, tiled::TileBufferCopy};

pub(super) struct Gather {
    sources: Vec<Buffer>,
    copies: Vec<TileBufferCopy>,
}

impl Gather {
    pub(super) fn validate<'a>(
        &'a self,
        bindings: &Bindings,
        states: &mut GroupStates<'a>,
        read: S,
    ) -> Result<()> {
        for (source, copy) in self.sources.iter().zip(&self.copies) {
            if bindings.writes.iter().flatten().any(|write| {
                write.buffer.id() == source.memory().id()
                    || write
                        .counter
                        .as_ref()
                        .is_some_and(|c| c.id() == source.memory().id())
            }) {
                return Err(Error::UNSUPPORTED);
            }
            // Persistent mappings and GPU copies both address the backing heap.
            states.access_buffer_range(
                source,
                read,
                copy.source_offset..copy.source_offset + copy.size,
            )?;
        }
        Ok(())
    }
}

impl Bindings {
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

impl ShaderTable {
    pub(in crate::direct3d::d3d12) fn bind_array_sources(
        &self,
        slot: u32,
        sources: Vec<(Buffer, Range<u32>)>,
        size: u32,
        format: Option<TypedFormat>,
    ) -> Result<()> {
        let payload = BufferMemory::zeroed(size);
        let mut copies = Vec::new();
        copies
            .try_reserve_exact(sources.len())
            .map_err(|_| Error::OUT_OF_MEMORY)?;
        let mut destination_offset = 0;
        for (source, range) in &sources {
            if !self.0.device.same_device(source.device()) {
                return Err(Error::INVALID_ARGUMENT);
            }
            let size = range.end - range.start;
            copies.push(TileBufferCopy {
                source: source.memory().clone(),
                source_offset: source.offset(range.start, size)?,
                destination: payload.clone(),
                destination_offset,
                size,
                predicates: vec![],
            });
            destination_offset += size;
        }
        self.bind_synthetic_srv(slot, payload, format)?;
        let sources = sources.into_iter().map(|(buffer, _)| buffer).collect();
        let mut current = self.0.views.borrow_mut();
        Rc::make_mut(&mut current)
            .arrays
            .push(Rc::new(Gather { sources, copies }));
        Ok(())
    }
}
