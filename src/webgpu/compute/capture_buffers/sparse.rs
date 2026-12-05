use super::{Copy, Renderer, Result};
use crate::graphics::{
    RenderError,
    tiled::{TILE_BYTES, TileMemory},
};
use crate::webgpu::tiled::{
    TileGuard, TileGuards,
    directory::{Directory, Edit},
};
use std::collections::HashMap;

pub(super) const ADDRESS_FLAG: u32 = 1 << 31;
const TILE_WIDTH: u64 = TILE_BYTES as u64;

pub(super) struct View<'a> {
    pub(super) tiles: &'a TileMemory,
    pub(super) buffer: u64,
    pub(super) offset: u64,
    pub(super) size: u64,
    pub(super) slot: usize,
    pub(super) bounds: [u32; 4],
}

pub(super) struct Table {
    pub(super) directory: Directory,
    pub(super) offset: u64,
}

pub(super) fn capture(
    renderer: &mut Renderer,
    views: &[View<'_>],
    bytes: &mut u64,
    copies: &mut Vec<Copy>,
    bounds: &mut [[u32; 4]],
) -> Result<Table> {
    let mut table_words = 0usize;
    let mut tables = HashMap::new();
    let mut windows = Vec::new();
    for view in views {
        let start = (view.offset / TILE_WIDTH) as u32;
        let end = (view.offset + view.size).div_ceil(TILE_WIDTH) as u32;
        let key = (view.buffer, start, end);
        let offset = *tables.entry(key).or_insert_with(|| {
            let offset = table_words;
            table_words += (end - start) as usize;
            windows.push((view.tiles, start..end, offset));
            offset
        });
        let table_address = *bytes / 4 + offset as u64;
        if table_address >= u64::from(ADDRESS_FLAG) {
            return Err(RenderError::Unsupported);
        }
        let mut range = view.bounds;
        range[0] = ADDRESS_FLAG | table_address as u32;
        range[2] |= ((view.offset % TILE_WIDTH) as u32 / 4) << 8;
        bounds[view.slot] = range;
    }
    let table_offset = *bytes;
    let mut table = Vec::new();
    table
        .try_reserve_exact(table_words)
        .map_err(|_| RenderError::OutOfMemory)?;
    table.resize(table_words, 0u32);
    *bytes += table_words as u64 * 4;
    let mut physical = HashMap::new();
    let mut conditional = Vec::new();
    let mut guards = TileGuards::default();
    for (tiles, window, table_base) in windows {
        for tile in tiles.mapped_indices(window.clone()) {
            let entry = table_base + (tile - window.start) as usize;
            for access in tiles.accesses(tile) {
                let Some(memory) = access.memory else {
                    continue;
                };
                let guard = guards.evaluate(renderer, access.predicates.iter())?;
                if matches!(guard, TileGuard::Skip) {
                    continue;
                }
                let word = match physical.get(&memory.id()) {
                    Some(&word) => word,
                    None => {
                        if *bytes + TILE_WIDTH > u64::from(ADDRESS_FLAG) * 4 {
                            return Err(RenderError::Unsupported);
                        }
                        let word = (*bytes / 4) as u32;
                        copies
                            .try_reserve(1)
                            .map_err(|_| RenderError::OutOfMemory)?;
                        copies.push(Copy {
                            source: renderer.realize_buffer_memory(&memory)?,
                            offset: 0,
                            destination: *bytes,
                            size: TILE_WIDTH,
                        });
                        *bytes += TILE_WIDTH;
                        physical.insert(memory.id(), word);
                        word
                    }
                };
                if let TileGuard::Test(predicate) = guard {
                    conditional
                        .try_reserve(1)
                        .map_err(|_| RenderError::OutOfMemory)?;
                    conditional.push(Edit {
                        word: u32::try_from(entry).map_err(|_| RenderError::Unsupported)?,
                        value: word,
                        predicate,
                    });
                } else {
                    table[entry] = word;
                }
            }
        }
    }
    Ok(Table {
        directory: Directory::prepare(renderer, &table, conditional)?,
        offset: table_offset,
    })
}
