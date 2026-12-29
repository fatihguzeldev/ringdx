use super::{Renderer, Result, storage_range_at_alignment};
use crate::webgpu::tiled::{
    TileGuard, TileGuards,
    directory::{Directory, Edit},
};
use crate::{
    graphics::{
        RenderError,
        modern::{BufferMemory, Predicate, StorageView},
        tiled::TILE_BYTES,
    },
    shaders::dxbc::{PackedUavs, StorageUse, UAV_SLOTS},
};
use std::collections::HashMap;

#[derive(Clone, Copy)]
pub(in crate::webgpu) enum Owner {
    Compute,
    Graphics,
}

pub(in crate::webgpu) struct WritablePlan {
    pub layout: PackedUavs,
    size: Vec<u64>,
    slots: [Option<Region>; UAV_SLOTS],
    sparse: Option<Sparse>,
}

#[derive(Default)]
struct Sparse {
    table: Vec<u32>,
    pages: Vec<BufferMemory>,
    page_indices: HashMap<u64, usize>,
    placements: Vec<(usize, u64)>,
    candidates: Vec<Candidate>,
}

struct Candidate {
    entry: usize,
    page: Option<usize>,
    predicates: Vec<Predicate>,
}

#[derive(Clone, Copy)]
struct Region {
    bank: usize,
    start: u64,
    offset: u64,
    bytes: u64,
    bounds: [u32; 4],
    bounds_index: usize,
}

impl Sparse {
    fn add(&mut self, view: &StorageView, offset: u64, bytes: u64) -> Result<u32> {
        let page_bytes = u64::from(TILE_BYTES);
        let first = (offset / page_bytes) as u32;
        let end = (offset + bytes).div_ceil(page_bytes) as u32;
        let entry = self.table.len();
        let words = (end - first) as usize * 2 + 1;
        self.table
            .try_reserve(words)
            .map_err(|_| RenderError::OutOfMemory)?;
        self.table.resize(entry + words, 0);
        self.table[entry] = ((offset % page_bytes) / 4) as u32;
        let tiles = view
            .buffer
            .tiled_resource()
            .ok_or(RenderError::InvalidCall)?;
        for tile in tiles.mapped_indices(first..end) {
            for access in tiles.accesses(tile) {
                if access.memory.is_none() && access.predicates.is_empty() {
                    continue;
                }
                let mut relevant = true;
                for predicate in &access.predicates {
                    if let Some(passes) = predicate.known_passes()
                        && !passes?
                    {
                        relevant = false;
                        break;
                    }
                }
                if !relevant {
                    continue;
                }
                let page = access
                    .memory
                    .map(|memory| self.page_index(memory))
                    .transpose()?;
                self.candidates
                    .try_reserve(1)
                    .map_err(|_| RenderError::OutOfMemory)?;
                self.candidates.push(Candidate {
                    entry: entry + 1 + (tile - first) as usize * 2,
                    page,
                    predicates: access.predicates,
                });
            }
        }
        u32::try_from(entry).map_err(|_| RenderError::Unsupported)
    }

    fn page_index(&mut self, memory: BufferMemory) -> Result<usize> {
        if let Some(&page) = self.page_indices.get(&memory.id()) {
            return Ok(page);
        }
        self.page_indices
            .try_reserve(1)
            .map_err(|_| RenderError::OutOfMemory)?;
        self.pages
            .try_reserve(1)
            .map_err(|_| RenderError::OutOfMemory)?;
        let page = self.pages.len();
        self.page_indices.insert(memory.id(), page);
        self.pages.push(memory);
        Ok(page)
    }

    fn place(&mut self, limit: u64, available: usize) -> Result<Vec<u64>> {
        let directory_bytes = self.table.len() as u64 * 4;
        if directory_bytes > limit {
            return Err(RenderError::Unsupported);
        }
        let mut sizes = vec![directory_bytes];
        let bytes = u64::from(TILE_BYTES);
        self.placements
            .try_reserve_exact(self.pages.len())
            .map_err(|_| RenderError::OutOfMemory)?;
        for _ in &self.pages {
            let end = sizes.last_mut().unwrap();
            let placement = if *end + bytes <= limit {
                *end += bytes;
                sizes.len() - 1
            } else {
                if sizes.len() == available || bytes > limit {
                    return Err(RenderError::Unsupported);
                }
                sizes.push(bytes);
                sizes.len() - 1
            };
            self.placements.push((placement, sizes[placement] - bytes));
        }
        Ok(sizes)
    }

    fn bind(
        &self,
        renderer: &mut Renderer,
        copies: &mut Vec<(wgpu::Buffer, Region)>,
    ) -> Result<Directory> {
        let mut table = Vec::new();
        table
            .try_reserve_exact(self.table.len())
            .map_err(|_| RenderError::OutOfMemory)?;
        table.extend_from_slice(&self.table);
        let mut edits = Vec::new();
        let mut guards = TileGuards::default();
        for candidate in &self.candidates {
            let location = candidate.page.map_or([0; 2], |page| {
                let (bank, offset) = self.placements[page];
                [bank as u32 + 1, (offset / 4) as u32]
            });
            match guards.evaluate(renderer, candidate.predicates.iter())? {
                TileGuard::Skip => {}
                TileGuard::Always => {
                    table[candidate.entry..candidate.entry + 2].copy_from_slice(&location)
                }
                TileGuard::Test(predicate) => {
                    edits.try_reserve(2).map_err(|_| RenderError::OutOfMemory)?;
                    edits.push(Edit {
                        word: candidate.entry as u32,
                        value: location[0],
                        predicate: predicate.clone(),
                    });
                    edits.push(Edit {
                        word: candidate.entry as u32 + 1,
                        value: location[1],
                        predicate,
                    });
                }
            }
        }
        copies
            .try_reserve(self.pages.len())
            .map_err(|_| RenderError::OutOfMemory)?;
        for (page, &(bank, start)) in self.pages.iter().zip(&self.placements) {
            copies.push((
                renderer.realize_buffer_memory(page)?,
                Region {
                    bank,
                    start,
                    offset: 0,
                    bytes: u64::from(TILE_BYTES),
                    bounds: [0; 4],
                    bounds_index: 0,
                },
            ));
        }
        Directory::prepare(renderer, &table, edits)
    }
}

// WebGPU cannot bind one writable buffer more than once with overlapping
// ranges. Stage those views together, including unaligned, disjoint views
// whose physical binding ranges might otherwise overlap after alignment.
pub(in crate::webgpu) fn shared_storage(
    writes: impl Iterator<Item = StorageUse>,
    views: &[Option<StorageView>],
) -> bool {
    let mut ids = [0; UAV_SLOTS];
    let active = writes.filter_map(|u| views.get(u.slot as usize)?.as_ref());
    for (n, view) in active.enumerate() {
        if ids[..n].contains(&view.buffer.id()) {
            return true;
        }
        ids[n] = view.buffer.id();
    }
    false
}

impl WritablePlan {
    pub fn prepare(
        writes: impl Iterator<Item = StorageUse>,
        views: &[Option<StorageView>],
        limits: &wgpu::Limits,
        available: u32,
    ) -> Result<Self> {
        let mut writes = writes.peekable();
        if writes.peek().is_none() {
            return Ok(Self {
                layout: PackedUavs {
                    banks: [0; UAV_SLOTS],
                    count: 0,
                    tiled: 0,
                    tiled_banks: 0,
                },
                size: Vec::new(),
                slots: [None; UAV_SLOTS],
                sparse: None,
            });
        }
        let available = available as usize;
        if available == 0 {
            return Err(RenderError::Unsupported);
        }
        let limit = limits
            .max_storage_buffer_binding_size
            .min(limits.max_buffer_size)
            .min(u64::from(u32::MAX) * 4);
        let mut spans = Vec::new();
        let mut result = Self {
            layout: PackedUavs {
                banks: [0; UAV_SLOTS],
                count: 1,
                tiled: 0,
                tiled_banks: 0,
            },
            size: vec![0],
            slots: [None; UAV_SLOTS],
            sparse: None,
        };
        for usage in writes {
            let slot = usage.slot as usize;
            let Some(view) = views.get(slot).and_then(Option::as_ref) else {
                continue;
            };
            let (offset, bytes, mut bounds) = storage_range_at_alignment(view, usage.access, 4)?;
            let bounds_index = usage.bounds_index() as usize;
            if view.buffer.tiled_resource().is_some() {
                let sparse = result.sparse.get_or_insert_with(Sparse::default);
                bounds[0] = sparse.add(view, offset, bytes)?;
                result.layout.tiled |= 1 << slot;
            } else {
                spans.try_reserve(1).map_err(|_| RenderError::OutOfMemory)?;
                spans.push(crate::webgpu::uav_budget::WritableSpan {
                    slot,
                    memory: view.buffer.id(),
                    offset,
                    bytes,
                });
            }
            result.slots[slot] = Some(Region {
                bank: 0,
                start: 0,
                offset,
                bytes: 0,
                bounds,
                bounds_index,
            });
        }
        if let Some(sparse) = &mut result.sparse {
            result.size = sparse.place(limit, available)?;
            result.layout.tiled_banks =
                u8::try_from(result.size.len()).map_err(|_| RenderError::Unsupported)?;
        }
        for (group, bytes) in crate::webgpu::uav_budget::writable_ranges(&mut spans, limit)? {
            let best = result
                .size
                .iter()
                .enumerate()
                .filter(|(_, end)| **end <= limit - bytes)
                .max_by_key(|(_, end)| **end);
            let (bank, start) = if let Some((index, end)) = best {
                (index, *end)
            } else if result.size.len() < available {
                let index = result.size.len();
                result.size.push(0);
                (index, 0)
            } else {
                return Err(RenderError::Unsupported);
            };
            result.size[bank] = start + bytes;
            let owner = spans[group.start];
            for view in &spans[group] {
                result.layout.banks[view.slot] = bank as u8;
                let region = result.slots[view.slot].as_mut().unwrap();
                region.bank = bank;
                region.start = start + (view.offset - owner.offset);
                region.bounds[0] += (region.start / 4) as u32;
                // Keep each descriptor's own bounds and format. Only the
                // earliest view transfers the union of overlapping bytes.
                if view.slot == owner.slot {
                    region.bytes = bytes;
                }
            }
        }
        result.layout.count =
            u8::try_from(result.size.len()).map_err(|_| RenderError::Unsupported)?;
        Ok(result)
    }

    pub(super) fn transfer_bytes(&self) -> u64 {
        // Every occupied byte is gathered before execution and scattered back.
        self.size.iter().sum::<u64>() * 2
    }

    pub fn bind(
        &self,
        renderer: &mut Renderer,
        owner: Owner,
        views: &[Option<StorageView>],
        bounds: &mut [[u32; 4]],
    ) -> Result<Arena> {
        let mut buffers = Vec::new();
        let limit = renderer
            .limits
            .max_storage_buffer_binding_size
            .min(renderer.limits.max_buffer_size);
        for (index, &size) in self.size.iter().enumerate() {
            let size = size.max(4);
            let scratch = match owner {
                Owner::Compute => &mut renderer.compute.writable_scratch,
                Owner::Graphics => &mut renderer.software.writable_scratch,
            };
            if scratch.len() <= index {
                scratch.push(None);
            }
            let cached = &mut scratch[index];
            if cached.as_ref().is_none_or(|buffer| buffer.size() < size) {
                *cached = Some(renderer.device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("Direct3D writable buffer arena"),
                    size: size.next_power_of_two().min(limit & !3),
                    usage: wgpu::BufferUsages::STORAGE
                        | wgpu::BufferUsages::COPY_SRC
                        | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                }));
            }
            let buffer = cached.as_ref().unwrap().clone();
            buffers.push((buffer, size));
        }
        let mut copies = Vec::new();
        for (slot, region) in self.slots.iter().enumerate() {
            if let Some(region) = region {
                bounds[region.bounds_index] = region.bounds;
                if region.bytes != 0 {
                    let buffer =
                        renderer.realize_buffer_memory(&views[slot].as_ref().unwrap().buffer)?;
                    copies.push((buffer, *region));
                }
            }
        }
        let directory = self
            .sparse
            .as_ref()
            .map(|sparse| sparse.bind(renderer, &mut copies))
            .transpose()?;
        Ok(Arena {
            buffers,
            copies,
            directory,
            sparse_pages: self
                .sparse
                .as_ref()
                .map_or_else(Vec::new, |sparse| sparse.pages.clone()),
        })
    }
}

pub(in crate::webgpu) struct Arena {
    buffers: Vec<(wgpu::Buffer, u64)>,
    copies: Vec<(wgpu::Buffer, Region)>,
    directory: Option<Directory>,
    sparse_pages: Vec<BufferMemory>,
}

impl Arena {
    pub fn banks(&self) -> &[(wgpu::Buffer, u64)] {
        &self.buffers
    }

    pub fn mark_sparse_written(&self, renderer: &mut Renderer) {
        for page in &self.sparse_pages {
            renderer.mark_buffer_memory_written(page);
        }
    }

    pub fn copy(&self, encoder: &mut wgpu::CommandEncoder, gather: bool) {
        if gather && let Some(directory) = &self.directory {
            directory.gather(encoder, &self.buffers[0].0, 0);
        }
        for (resource, region) in &self.copies {
            let arena = &self.buffers[region.bank].0;
            let (src, src_offset, dst, dst_offset) = if gather {
                (resource, region.offset, arena, region.start)
            } else {
                (arena, region.start, resource, region.offset)
            };
            encoder.copy_buffer_to_buffer(src, src_offset, dst, dst_offset, region.bytes);
        }
    }
}
