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
        let words = (end - first) as usize + 1;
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
                    entry: entry + 1 + (tile - first) as usize,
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

    fn size(&self) -> u64 {
        self.table.len() as u64 * 4 + self.pages.len() as u64 * u64::from(TILE_BYTES)
    }

    fn page_offset(&self, page: usize) -> u64 {
        self.table.len() as u64 * 4 + page as u64 * u64::from(TILE_BYTES)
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
            let value = candidate
                .page
                .map_or(0, |page| (self.page_offset(page) / 4) as u32);
            match guards.evaluate(renderer, candidate.predicates.iter())? {
                TileGuard::Skip => {}
                TileGuard::Always => table[candidate.entry] = value,
                TileGuard::Test(predicate) => {
                    edits.try_reserve(1).map_err(|_| RenderError::OutOfMemory)?;
                    edits.push(Edit {
                        word: candidate.entry as u32,
                        value,
                        predicate,
                    });
                }
            }
        }
        copies
            .try_reserve(self.pages.len())
            .map_err(|_| RenderError::OutOfMemory)?;
        for (index, page) in self.pages.iter().enumerate() {
            copies.push((
                renderer.realize_buffer_memory(page)?,
                Region {
                    bank: 0,
                    start: self.page_offset(index),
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
                if sparse.size() > limit {
                    return Err(RenderError::Unsupported);
                }
                result.size[0] = sparse.size();
                result.layout.tiled |= 1 << slot;
                result.slots[slot] = Some(Region {
                    bank: 0,
                    start: 0,
                    offset: 0,
                    bytes: 0,
                    bounds,
                    bounds_index,
                });
            } else {
                if bytes > limit {
                    return Err(RenderError::Unsupported);
                }
                spans.try_reserve(1).map_err(|_| RenderError::OutOfMemory)?;
                spans.push((slot, offset, bytes, bounds, bounds_index));
            }
        }
        spans.sort_unstable_by_key(|&(slot, _, bytes, _, _)| (std::cmp::Reverse(bytes), slot));
        for (slot, offset, bytes, mut bounds, bounds_index) in spans {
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
            result.layout.banks[slot] = bank as u8;
            bounds[0] += (start / 4) as u32;
            result.slots[slot] = Some(Region {
                bank,
                start,
                offset,
                bytes,
                bounds,
                bounds_index,
            });
        }
        result.layout.count = result.size.len() as u8;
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
