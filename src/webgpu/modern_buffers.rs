use super::{
    Renderer, Result,
    predication::Arguments,
    readback::MapTransfer,
    tiled::{TileGuard, TileGuards},
};
use crate::graphics::{
    BlitCompletion, RenderError,
    modern::{BufferMemory, Predicate, WeakBufferMemory},
    tiled::{TILE_BYTES, TileAccesses, TileBufferCopy},
};
use std::collections::HashMap;
use wgpu::util::DeviceExt;

#[derive(Default)]
pub(super) struct Buffers {
    entries: HashMap<u64, Resident>,
    readbacks: HashMap<u64, (WeakBufferMemory, u64, MapTransfer)>,
    copy: Option<wgpu::ComputePipeline>,
    clear: Option<wgpu::ComputePipeline>,
    clear_edges: Option<wgpu::ComputePipeline>,
    zero_tile: Option<BufferMemory>,
}

struct Resident {
    owner: WeakBufferMemory,
    revision: u64,
    buffer: wgpu::Buffer,
}

struct PageCopy<'a> {
    copy: &'a TileBufferCopy,
    source: wgpu::Buffer,
    destination: wgpu::Buffer,
    guard: TileGuard,
}

impl Renderer {
    pub(super) fn has_buffer_memory(&self, memory: &BufferMemory) -> bool {
        self.modern_buffers
            .entries
            .get(&memory.id())
            .is_some_and(|entry| entry.revision == memory.revision())
    }

    pub(super) fn adopt_buffer_memory(
        &mut self,
        buffer: wgpu::Buffer,
        size: u32,
    ) -> Result<BufferMemory> {
        self.reserve_buffer_slot()?;
        let memory = BufferMemory::device_allocation(size);
        self.modern_buffers.entries.insert(
            memory.id(),
            Resident {
                owner: memory.downgrade(),
                revision: memory.revision(),
                buffer,
            },
        );
        Ok(memory)
    }

    pub(super) fn realize_buffer_memory(&mut self, memory: &BufferMemory) -> Result<wgpu::Buffer> {
        if memory.is_offered() {
            return Err(RenderError::InvalidCall);
        }
        self.prepare_buffer_memory(memory)
    }

    fn prepare_buffer_memory(&mut self, memory: &BufferMemory) -> Result<wgpu::Buffer> {
        self.live()?;
        let previous = self.modern_buffers.entries.get(&memory.id());
        if let Some(previous) = previous
            && previous.revision == memory.revision()
        {
            return Ok(previous.buffer.clone());
        }
        let bytes = memory.cpu_contents();
        let size = u64::from(memory.size()).next_multiple_of(wgpu::COPY_BUFFER_ALIGNMENT);
        if size > self.limits.max_buffer_size {
            return Err(RenderError::Unsupported);
        }

        let buffer = if let Some(previous) = previous {
            let bytes = bytes.ok_or(RenderError::WouldBlock)?;
            let buffer = previous.buffer.clone();
            // Older render commands can still refer to this backing.
            self.flush()?;
            write_buffer(&self.queue, &buffer, &bytes);
            buffer
        } else {
            self.reserve_buffer_slot()?;
            let usage = wgpu::BufferUsages::STORAGE
                | wgpu::BufferUsages::COPY_SRC
                | wgpu::BufferUsages::COPY_DST
                | wgpu::BufferUsages::VERTEX
                | wgpu::BufferUsages::INDEX
                | wgpu::BufferUsages::UNIFORM
                | wgpu::BufferUsages::INDIRECT;
            if let Some(bytes) = bytes {
                self.device
                    .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                        label: Some("Direct3D resource buffer"),
                        contents: &bytes,
                        usage,
                    })
            } else if memory.is_initial_zero() {
                self.device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some(if memory.is_physical_tile() {
                        "Direct3D physical tile page"
                    } else {
                        "Direct3D zero-initialized buffer"
                    }),
                    size,
                    usage,
                    mapped_at_creation: false,
                })
            } else {
                return Err(RenderError::WouldBlock);
            }
        };
        self.modern_buffers.entries.insert(
            memory.id(),
            Resident {
                owner: memory.downgrade(),
                revision: memory.revision(),
                buffer: buffer.clone(),
            },
        );
        Ok(buffer)
    }

    fn reserve_buffer_slot(&mut self) -> Result<()> {
        if self.modern_buffers.entries.len() == self.modern_buffers.entries.capacity() {
            self.modern.prune_ranged_uniform_bindings();
            self.modern_buffers
                .entries
                .retain(|_, item| item.owner.is_live());
            self.modern_buffers
                .entries
                .try_reserve(1)
                .map_err(|_| RenderError::OutOfMemory)?;
        }
        Ok(())
    }

    pub(super) fn evict_offered_buffer(
        &mut self,
        memory: &BufferMemory,
        cursor: Option<&BufferMemory>,
    ) -> Result<()> {
        self.live()?;
        self.flush()?;
        for memory in std::iter::once(memory).chain(cursor) {
            if let Some(resident) = self.modern_buffers.entries.remove(&memory.id()) {
                self.modern.evict_uniform_buffer(memory, &resident.buffer);
            }
        }
        Ok(())
    }

    pub(super) async fn prepare_offered_buffer(
        &mut self,
        memory: &BufferMemory,
        cursor: Option<&BufferMemory>,
    ) -> Result<()> {
        use super::browser_errors::ScopeDevice;
        use wasm_bindgen::JsCast;
        use wasm_bindgen_futures::JsFuture;
        self.live()?;
        if !memory.is_offered() {
            return Err(RenderError::InvalidCall);
        }
        let device = self
            .device
            .as_webgpu()
            .ok_or(RenderError::Unsupported)?
            .clone();
        let scope = device.unchecked_ref::<ScopeDevice>();
        scope.push_error_scope("validation");
        scope.push_error_scope("out-of-memory");
        let allocation = std::iter::once(memory)
            .chain(cursor)
            .try_for_each(|item| self.prepare_buffer_memory(item).map(drop));
        let memory_scope = JsFuture::from(scope.pop_error_scope());
        let validation = JsFuture::from(scope.pop_error_scope());
        let allocation_status = async {
            allocation?;
            let exhausted = memory_scope.await.map_err(|_| RenderError::Unsupported)?;
            let validation = validation.await.map_err(|_| RenderError::Unsupported)?;
            if exhausted.into_option().is_some() {
                return Err(RenderError::OutOfMemory);
            }
            if validation.into_option().is_some() {
                return Err(RenderError::Unsupported);
            }
            self.live()
        }
        .await;
        if allocation_status.is_err() {
            let _ = self.evict_offered_buffer(memory, cursor);
        }
        allocation_status
    }

    pub(super) fn mark_buffer_memory_written(&mut self, memory: &BufferMemory) {
        let (memory, _) = memory.view_source().unwrap_or((memory, 0));
        self.set_buffer_revision(memory, memory.mark_gpu_write());
    }

    fn set_buffer_revision(&mut self, memory: &BufferMemory, revision: u64) {
        self.modern_buffers
            .entries
            .get_mut(&memory.id())
            .unwrap()
            .revision = revision;
    }

    pub(super) fn mark_buffer_words_written(
        &mut self,
        memory: &BufferMemory,
        words: impl IntoIterator<Item = (u32, u32)>,
    ) {
        self.set_buffer_revision(memory, memory.mark_gpu_word_writes(words));
    }

    pub(super) fn clear_buffer_memory(
        &mut self,
        memory: &BufferMemory,
        range: std::ops::Range<u32>,
        pattern: &[u32],
        predicate: Option<&Predicate>,
    ) -> Result<()> {
        if !(1..=4).contains(&pattern.len())
            || range.start >= range.end
            || range.end > memory.size()
            || pattern.len() != 1 && !(range.start | range.end).is_multiple_of(4)
        {
            return Err(RenderError::InvalidCall);
        }
        if let Some(ready) = predicate.and_then(Predicate::known_passes)
            && !ready?
        {
            return Ok(());
        }
        if let Some(tiles) = memory.tiled_resource() {
            self.flush()?;
            let mut encoder = self
                .device
                .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                    label: Some("Direct3D clear tiled buffer"),
                });
            let mut written = HashMap::new();
            let mut offset = range.start;
            let mut guards = TileGuards::default();
            while offset < range.end {
                let start = offset % TILE_BYTES;
                let size = (TILE_BYTES - start).min(range.end - offset);
                for access in tiles.accesses(offset / TILE_BYTES) {
                    let Some(page) = access.memory else {
                        continue;
                    };
                    let guard =
                        guards.evaluate(self, predicate.into_iter().chain(&access.predicates))?;
                    if matches!(guard, TileGuard::Skip) {
                        continue;
                    }
                    let buffer = self.realize_buffer_memory(&page)?;
                    let mut words = [0; 4];
                    words[..pattern.len()].copy_from_slice(pattern);
                    let phase = ((offset & !3) - (range.start & !3)) as usize / 4 % pattern.len();
                    words[..pattern.len()].rotate_left(phase);
                    self.encode_buffer_clear(
                        &mut encoder,
                        &buffer,
                        start..start + size,
                        &words[..pattern.len()],
                        guard.predicate(),
                    )?;
                    written.insert(page.id(), page);
                }
                offset += size;
            }
            if !written.is_empty() {
                self.queue.submit([encoder.finish()]);
                for page in written.values() {
                    self.mark_buffer_memory_written(page);
                }
            }
            return Ok(());
        }
        let target = self.realize_buffer_memory(memory)?;
        self.flush()?;
        let mut encoder = self.device.create_command_encoder(&Default::default());
        self.encode_buffer_clear(&mut encoder, &target, range, pattern, predicate)?;
        self.queue.submit([encoder.finish()]);
        self.mark_buffer_memory_written(memory);
        Ok(())
    }

    pub(super) fn encode_buffer_clear(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        target: &wgpu::Buffer,
        range: std::ops::Range<u32>,
        pattern: &[u32],
        predicate: Option<&Predicate>,
    ) -> Result<()> {
        let alignment = u64::from(self.limits.min_storage_buffer_offset_alignment);
        let storage = self.limits.max_storage_buffer_binding_size;
        let grid = self.limits.max_compute_workgroups_per_dimension;
        let first_word = u64::from(range.start & !3);
        let mut start = first_word;
        let end = u64::from(range.end).next_multiple_of(4);
        while start < end {
            let base = start / alignment * alignment;
            let first = start - base;
            let size = (end - start).min(storage.saturating_sub(first) & !3);
            if size == 0 {
                return Err(RenderError::Unsupported);
            }
            let words = (size / 4) as u32;
            let groups = words.div_ceil(64);
            let x = groups.min(grid);
            let y = groups.div_ceil(x);
            if y > grid {
                return Err(RenderError::Unsupported);
            }
            let guarded = predicate
                .map(|predicate| self.guard_arguments(predicate, Arguments::Direct(&[x, y, 1])))
                .transpose()?;
            let leading = if start == first_word {
                u32::MAX << ((range.start & 3) * 8)
            } else {
                u32::MAX
            };
            let trailing = match range.end & 3 {
                bytes if start + size == end && bytes != 0 => u32::MAX >> ((4 - bytes) * 8),
                _ => u32::MAX,
            };
            let edges = leading != u32::MAX || trailing != u32::MAX;
            let (cache, entry) = if edges {
                (&mut self.modern_buffers.clear_edges, "clear_buffer_edges")
            } else {
                (&mut self.modern_buffers.clear, "clear_buffer")
            };
            let pipeline = cache.get_or_insert_with(|| {
                let module = self
                    .device
                    .create_shader_module(wgpu::include_wgsl!("modern_buffer_clear.wgsl"));
                self.device
                    .create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                        label: Some("Direct3D unordered buffer clear"),
                        layout: None,
                        module: &module,
                        entry_point: Some(entry),
                        compilation_options: Default::default(),
                        cache: None,
                    })
            });
            let mut values = [0; 4];
            values[..pattern.len()].copy_from_slice(pattern);
            let phase = ((start - first_word) / 4 % pattern.len() as u64) as usize;
            values[..pattern.len()].rotate_left(phase);
            if edges {
                values[1] = leading;
                values[2] = trailing;
            }
            let params = self
                .device
                .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some("Direct3D unordered buffer clear range"),
                    contents: bytemuck::bytes_of(&[
                        [(first / 4) as u32, words, x * 64, pattern.len() as u32],
                        values,
                    ]),
                    usage: wgpu::BufferUsages::UNIFORM,
                });
            let group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("Direct3D unordered buffer clear resources"),
                layout: &pipeline.get_bind_group_layout(0),
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                            buffer: target,
                            offset: base,
                            size: std::num::NonZeroU64::new(first + size),
                        }),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: params.as_entire_binding(),
                    },
                ],
            });
            {
                let mut pass = encoder.begin_compute_pass(&Default::default());
                pass.set_pipeline(pipeline);
                pass.set_bind_group(0, &group, &[]);
                if let Some(guarded) = guarded {
                    pass.dispatch_workgroups_indirect(&guarded, 0);
                } else {
                    pass.dispatch_workgroups(x, y, 1);
                }
            }
            start += size;
        }
        Ok(())
    }

    pub(super) fn copy_buffer_memory(
        &mut self,
        source: &BufferMemory,
        source_offset: u32,
        dest: &BufferMemory,
        dest_offset: u32,
        size: u32,
        predicate: Option<&Predicate>,
    ) -> Result<()> {
        if source.id() == dest.id()
            || source_offset
                .checked_add(size)
                .is_none_or(|end| end > source.size())
            || dest_offset
                .checked_add(size)
                .is_none_or(|end| end > dest.size())
        {
            return Err(RenderError::InvalidCall);
        }
        if size == 0 {
            return Ok(());
        }
        if source.tiled_resource().is_some() || dest.tiled_resource().is_some() {
            return self.copy_tiled_buffer_range(
                (source, source_offset),
                (dest, dest_offset),
                size,
                predicate,
            );
        }
        let source_buffer = self.realize_buffer_memory(source)?;
        let dest_buffer = self.realize_buffer_memory(dest)?;
        self.flush()?;
        let mut encoder = self.device.create_command_encoder(&Default::default());
        let aligned_copy = predicate.is_none()
            && (source_offset | dest_offset | size)
                .is_multiple_of(wgpu::COPY_BUFFER_ALIGNMENT as u32);
        if aligned_copy {
            encoder.copy_buffer_to_buffer(
                &source_buffer,
                source_offset.into(),
                &dest_buffer,
                dest_offset.into(),
                u64::from(size),
            );
        } else {
            self.encode_unaligned_buffer_copy(
                &mut encoder,
                (&source_buffer, source_offset),
                (&dest_buffer, dest_offset),
                size,
                predicate,
            )?;
        }
        self.queue.submit([encoder.finish()]);
        if aligned_copy && dest.tracks_indirect_words() {
            let revision = dest.mark_gpu_word_copy(source, source_offset, dest_offset, size);
            self.set_buffer_revision(dest, revision);
        } else {
            self.mark_buffer_memory_written(dest);
        }
        Ok(())
    }

    fn copy_tiled_buffer_range(
        &mut self,
        (source, source_start): (&BufferMemory, u32),
        (destination, destination_start): (&BufferMemory, u32),
        size: u32,
        predicate: Option<&Predicate>,
    ) -> Result<()> {
        let copies = self.tiled_buffer_copies(
            (source, source_start),
            (destination, destination_start),
            size,
        )?;
        self.copy_backing_page_buffers(&copies, predicate)
    }

    pub(super) fn encode_tiled_buffer_range(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        [source, destination]: [(&BufferMemory, u32); 2],
        size: u32,
        predicate: Option<&Predicate>,
        written: &mut HashMap<u64, BufferMemory>,
    ) -> Result<()> {
        let copies = self.tiled_buffer_copies(source, destination, size)?;
        let prepared = self.prepare_page_copies(&copies, predicate)?;
        self.encode_page_copies(encoder, &prepared, written)
    }

    fn tiled_buffer_copies(
        &mut self,
        (source, source_start): (&BufferMemory, u32),
        (destination, destination_start): (&BufferMemory, u32),
        size: u32,
    ) -> Result<Vec<TileBufferCopy>> {
        let mut copies = Vec::new();
        let zero = self
            .modern_buffers
            .zero_tile
            .get_or_insert_with(|| BufferMemory::zeroed(TILE_BYTES))
            .clone();
        let mut copied = 0;
        while copied < size {
            let from = source_start + copied;
            let to = destination_start + copied;
            let mut bytes = size - copied;
            let accesses = |memory: &BufferMemory, offset: u32, bytes: &mut u32| {
                if let Some(tiles) = memory.tiled_resource() {
                    let in_tile = offset % TILE_BYTES;
                    *bytes = (*bytes).min(TILE_BYTES - in_tile);
                    (tiles.accesses(offset / TILE_BYTES), in_tile)
                } else {
                    (TileAccesses::Single(Some(memory.clone())), offset)
                }
            };
            let (input, source_offset) = accesses(source, from, &mut bytes);
            let (output, destination_offset) = accesses(destination, to, &mut bytes);
            for destination in output {
                let Some(memory) = destination.memory else {
                    continue;
                };
                copies
                    .try_reserve(input.len())
                    .map_err(|_| RenderError::OutOfMemory)?;
                for source in input.iter() {
                    copies.push(TileBufferCopy {
                        source: source.memory.cloned().unwrap_or_else(|| zero.clone()),
                        destination: memory.clone(),
                        source_offset,
                        destination_offset,
                        size: bytes,
                        predicates: source
                            .predicates
                            .iter()
                            .chain(&destination.predicates)
                            .cloned()
                            .collect(),
                    });
                }
            }
            copied += bytes;
        }
        Ok(copies)
    }

    pub(super) fn gather_tiled_buffer(
        &mut self,
        source: &BufferMemory,
        offset: u32,
        size: u32,
    ) -> Result<BufferMemory> {
        let tiled = source.tiled_resource().ok_or(RenderError::InvalidCall)?;
        let end = offset
            .checked_add(size)
            .filter(|&end| end <= source.size() && size != 0)
            .ok_or(RenderError::InvalidCall)?;
        let snapshot = BufferMemory::zeroed(size);
        let mut copies = Vec::new();
        for tile in tiled.mapped_indices(offset / TILE_BYTES..end.div_ceil(TILE_BYTES)) {
            let tile_start = tile * TILE_BYTES;
            let start = tile_start.max(offset);
            let end = end.min(tile_start.saturating_add(TILE_BYTES));
            let accesses = tiled.accesses(tile);
            copies
                .try_reserve(accesses.len())
                .map_err(|_| RenderError::OutOfMemory)?;
            for access in accesses {
                if let Some(page) = access.memory {
                    copies.push(TileBufferCopy {
                        source: page,
                        destination: snapshot.clone(),
                        source_offset: start - tile_start,
                        destination_offset: start - offset,
                        size: end - start,
                        predicates: access.predicates,
                    });
                }
            }
        }
        self.copy_backing_page_buffers(&copies, None)?;
        Ok(snapshot)
    }

    pub(super) fn copy_backing_page_buffers(
        &mut self,
        copies: &[TileBufferCopy],
        predicate: Option<&Predicate>,
    ) -> Result<()> {
        let prepared = self.prepare_page_copies(copies, predicate)?;
        if prepared.is_empty() {
            return Ok(());
        }
        self.flush()?;
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("Direct3D tiled buffer transfer"),
            });
        let mut written = HashMap::new();
        self.encode_page_copies(&mut encoder, &prepared, &mut written)?;
        self.queue.submit([encoder.finish()]);
        for memory in written.values() {
            self.mark_buffer_memory_written(memory);
        }
        Ok(())
    }

    fn prepare_page_copies<'a>(
        &mut self,
        copies: &'a [TileBufferCopy],
        predicate: Option<&Predicate>,
    ) -> Result<Vec<PageCopy<'a>>> {
        if copies.is_empty()
            || matches!(predicate.and_then(Predicate::known_passes), Some(Ok(false)))
        {
            return Ok(Vec::new());
        }
        if let Some(check) = predicate.and_then(Predicate::known_passes) {
            check?;
        }
        let mut prepared = Vec::new();
        let mut guards = TileGuards::default();
        prepared
            .try_reserve_exact(copies.len())
            .map_err(|_| RenderError::OutOfMemory)?;
        for copy in copies {
            if copy
                .source_offset
                .checked_add(copy.size)
                .is_none_or(|end| end > copy.source.size())
                || copy
                    .destination_offset
                    .checked_add(copy.size)
                    .is_none_or(|end| end > copy.destination.size())
                || copy.source.tiled_resource().is_some()
                || copy.destination.tiled_resource().is_some()
            {
                return Err(RenderError::InvalidCall);
            }
            if copy.size != 0
                && (copy.source.id() != copy.destination.id()
                    || copy.source_offset != copy.destination_offset)
            {
                let guard = guards.evaluate(self, predicate.into_iter().chain(&copy.predicates))?;
                if matches!(guard, TileGuard::Skip) {
                    continue;
                }
                let source = self.realize_buffer_memory(&copy.source)?;
                let destination = self.realize_buffer_memory(&copy.destination)?;
                prepared.push(PageCopy {
                    copy,
                    source,
                    destination,
                    guard,
                });
            }
        }
        Ok(prepared)
    }

    fn encode_page_copies(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        prepared: &[PageCopy<'_>],
        written: &mut HashMap<u64, BufferMemory>,
    ) -> Result<()> {
        written
            .try_reserve(prepared.len())
            .map_err(|_| RenderError::OutOfMemory)?;
        let mut scratch = None;
        for PageCopy {
            copy,
            source,
            destination,
            guard,
        } in prepared
        {
            let predicate = guard.predicate();
            let mut input = (source, copy.source_offset);
            if copy.source.id() == copy.destination.id() {
                let scratch = scratch.get_or_insert_with(|| {
                    let size = prepared
                        .iter()
                        .filter(|entry| entry.copy.source.id() == entry.copy.destination.id())
                        .map(|entry| entry.copy.size)
                        .max()
                        .unwrap();
                    self.device.create_buffer(&wgpu::BufferDescriptor {
                        label: Some("Direct3D overlapping physical tile copy"),
                        size: u64::from(size).next_multiple_of(4),
                        usage: wgpu::BufferUsages::STORAGE
                            | wgpu::BufferUsages::COPY_SRC
                            | wgpu::BufferUsages::COPY_DST,
                        mapped_at_creation: false,
                    })
                });
                if (copy.source_offset | copy.size).is_multiple_of(4) {
                    encoder.copy_buffer_to_buffer(
                        source,
                        u64::from(copy.source_offset),
                        scratch,
                        0,
                        u64::from(copy.size),
                    );
                } else {
                    self.encode_unaligned_buffer_copy(
                        encoder,
                        input,
                        (scratch, 0),
                        copy.size,
                        None,
                    )?;
                }
                input = (scratch, 0);
            }
            if predicate.is_none()
                && (input.1 | copy.destination_offset | copy.size).is_multiple_of(4)
            {
                encoder.copy_buffer_to_buffer(
                    input.0,
                    u64::from(input.1),
                    destination,
                    u64::from(copy.destination_offset),
                    u64::from(copy.size),
                );
            } else {
                self.encode_unaligned_buffer_copy(
                    encoder,
                    input,
                    (destination, copy.destination_offset),
                    copy.size,
                    predicate,
                )?;
            }
            written
                .entry(copy.destination.id())
                .or_insert_with(|| copy.destination.clone());
        }
        Ok(())
    }

    pub(super) fn encode_unaligned_buffer_copy(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        (source, source_offset): (&wgpu::Buffer, u32),
        (dest, dest_offset): (&wgpu::Buffer, u32),
        size: u32,
        predicate: Option<&Predicate>,
    ) -> Result<()> {
        const THREADS: u32 = 64;
        if source.size().max(dest.size()) > self.limits.max_storage_buffer_binding_size
            || self.limits.max_storage_buffers_per_shader_stage < 2
        {
            return Err(RenderError::Unsupported);
        }
        let words = (u64::from(size) + u64::from(dest_offset % 4)).div_ceil(4) as u32;
        let groups = words.div_ceil(THREADS);
        let limit = self.limits.max_compute_workgroups_per_dimension;
        let x = groups.min(limit);
        let y = groups.div_ceil(x);
        if y > limit {
            return Err(RenderError::Unsupported);
        }
        let guarded = predicate
            .map(|predicate| self.guard_arguments(predicate, Arguments::Direct(&[x, y, 1])))
            .transpose()?;
        let pipeline = self.modern_buffers.copy.get_or_insert_with(|| {
            let module = self
                .device
                .create_shader_module(wgpu::include_wgsl!("modern_buffers.wgsl"));
            self.device
                .create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                    label: Some("Direct3D byte-range buffer copy"),
                    layout: None,
                    module: &module,
                    entry_point: Some("copy_bytes"),
                    compilation_options: Default::default(),
                    cache: None,
                })
        });
        let params = self
            .device
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("Direct3D byte-range copy parameters"),
                contents: bytemuck::bytes_of(&[
                    source_offset,
                    dest_offset,
                    size,
                    words,
                    x * THREADS,
                    0,
                    0,
                    0,
                ]),
                usage: wgpu::BufferUsages::UNIFORM,
            });
        let group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Direct3D byte-range buffer copy"),
            layout: &pipeline.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: source.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: dest.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: params.as_entire_binding(),
                },
            ],
        });
        let mut pass = encoder.begin_compute_pass(&Default::default());
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, &group, &[]);
        if let Some(guarded) = guarded {
            pass.dispatch_workgroups_indirect(&guarded, 0);
        } else {
            pass.dispatch_workgroups(x, y, 1);
        }
        Ok(())
    }

    pub(super) async fn read_buffer_memory(&mut self, memory: &BufferMemory) -> Result<()> {
        self.live()?;
        if memory.cpu_contents().is_some() {
            self.modern_buffers.readbacks.remove(&memory.id());
            return Ok(());
        }
        let (revision, mut readback) = self.buffer_readback(memory)?;
        readback.wait(&self.device_loss).await?;
        self.finish_buffer_readback(memory, revision, readback)
    }

    pub(super) fn poll_buffer_readback(&mut self, memory: &BufferMemory) -> Result<()> {
        self.live()?;
        if memory.cpu_contents().is_some() {
            self.modern_buffers.readbacks.remove(&memory.id());
            return Ok(());
        }
        let (revision, mut readback) = self.buffer_readback(memory)?;
        if !readback.poll()? {
            if self.modern_buffers.readbacks.len() == self.modern_buffers.readbacks.capacity() {
                self.prune_buffer_readbacks();
                self.modern_buffers
                    .readbacks
                    .try_reserve(1)
                    .map_err(|_| RenderError::OutOfMemory)?;
            }
            self.modern_buffers
                .readbacks
                .insert(memory.id(), (memory.downgrade(), revision, readback));
            return Err(RenderError::WouldBlock);
        }
        self.finish_buffer_readback(memory, revision, readback)
    }

    pub(super) fn prune_buffer_readbacks(&mut self) {
        self.modern_buffers
            .readbacks
            .retain(|_, (owner, revision, _)| {
                owner
                    .upgrade()
                    .is_some_and(|memory| memory.revision() == *revision)
            });
    }

    fn buffer_readback(&mut self, memory: &BufferMemory) -> Result<(u64, MapTransfer)> {
        if let Some((_, revision, readback)) = self.modern_buffers.readbacks.remove(&memory.id())
            && revision == memory.revision()
        {
            return Ok((revision, readback));
        }
        self.queue_buffer_readback(memory, 0, memory.size())
    }

    fn finish_buffer_readback(
        &mut self,
        memory: &BufferMemory,
        revision: u64,
        transfer: MapTransfer,
    ) -> Result<()> {
        let bytes = self.decode_buffer_readback(memory, revision, memory.size(), transfer)?;
        if !memory.accept_readback(revision, bytes) {
            return Err(RenderError::WouldBlock);
        }
        Ok(())
    }

    pub(super) async fn read_buffer_region(
        &mut self,
        memory: &BufferMemory,
        offset: u32,
        size: u32,
    ) -> Result<std::rc::Rc<[u8]>> {
        let (revision, mut transfer) = self.queue_buffer_readback(memory, offset, size)?;
        transfer.wait(&self.device_loss).await?;
        self.decode_buffer_readback(memory, revision, size, transfer)
    }

    pub(super) fn publish_buffer_bytes(
        &mut self,
        memory: &BufferMemory,
        range: std::ops::Range<u32>,
        after: Option<BlitCompletion>,
        publish: impl FnOnce(Result<&[u8]>) + 'static,
    ) -> Result<BlitCompletion> {
        if range.is_empty() {
            return Err(RenderError::InvalidCall);
        }
        let base = range.start & !3;
        let bytes = (range.start - base) as usize..(range.end - base) as usize;
        // Each mapped copy is an ordered observation, even if a newer GPU write
        // supersedes this revision before the staging buffer becomes readable.
        let (_, mut transfer) = self.queue_buffer_readback(memory, base, range.end - base)?;
        let loss = self.device_loss.clone();
        let done = BlitCompletion::default();
        let receipt = done.clone();
        self.stats.readbacks += 1;
        wasm_bindgen_futures::spawn_local(async move {
            let mut publish = Some(publish);
            let result = async {
                if let Some(previous) = after {
                    loss.while_live(previous.wait()).await?;
                }
                transfer.wait(&loss).await?;
                transfer.read(|staging| {
                    publish.take().unwrap()(Ok(&staging[bytes]));
                    Ok(())
                })
            }
            .await;
            if let Err(error) = result {
                publish.unwrap()(Err(error));
            }
            done.complete();
        });
        Ok(receipt)
    }

    fn queue_buffer_readback(
        &mut self,
        memory: &BufferMemory,
        offset: u32,
        size: u32,
    ) -> Result<(u64, MapTransfer)> {
        if size == 0
            || !offset.is_multiple_of(4)
            || offset
                .checked_add(size)
                .is_none_or(|end| end > memory.size())
        {
            return Err(RenderError::InvalidCall);
        }
        let source = self.realize_buffer_memory(memory)?;
        self.flush()?;
        let revision = memory.revision();
        let copy_size = u64::from(size).next_multiple_of(wgpu::COPY_BUFFER_ALIGNMENT);
        let staging = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Direct3D buffer staging readback"),
            size: copy_size,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = self.device.create_command_encoder(&Default::default());
        encoder.copy_buffer_to_buffer(&source, u64::from(offset), &staging, 0, copy_size);
        self.queue.submit([encoder.finish()]);

        Ok((revision, MapTransfer::new(staging)))
    }

    fn decode_buffer_readback(
        &mut self,
        memory: &BufferMemory,
        revision: u64,
        size: u32,
        transfer: MapTransfer,
    ) -> Result<std::rc::Rc<[u8]>> {
        self.live()?;
        if memory.revision() != revision {
            return Err(RenderError::WouldBlock);
        }
        let data = transfer.read(|bytes| Ok(std::rc::Rc::from(&bytes[..size as usize])))?;
        self.stats.readbacks += 1;
        Ok(data)
    }
}

fn write_buffer(queue: &crate::webgpu::Queue, buffer: &wgpu::Buffer, bytes: &[u8]) {
    let whole = bytes.len() & !3;
    if whole != 0 {
        queue.write_buffer(buffer, 0, &bytes[..whole]);
    }
    if whole != bytes.len() {
        let mut tail = [0; 4];
        tail[..bytes.len() - whole].copy_from_slice(&bytes[whole..]);
        queue.write_buffer(buffer, whole as u64, &tail);
    }
}
