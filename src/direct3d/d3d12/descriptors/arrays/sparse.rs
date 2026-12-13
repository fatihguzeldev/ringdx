//! A status-bearing buffer table uses a dense prefix for copied ranges and
//! aliases the original reserved pages in the rest of its virtual address space.
use super::*;
use crate::graphics::tiled::{
    TILE_BYTES, TileClass, TileCoordinate, TileIndices, TileLayout, TileMemory, TilePool,
    TileRange, TileRangeKind, TileRegion, TileUsage,
};

fn pages(memory: &TileMemory, first: u32, tiles: u32) -> Result<TileIndices> {
    memory
        .layout()
        .region(
            TileCoordinate {
                x: first,
                ..Default::default()
            },
            TileRegion {
                tiles,
                box_size: None,
            },
            true,
        )
        .ok_or(Error::INVALID_ARGUMENT)
}

pub(super) fn project(copy: &TileBufferCopy, from: &TileMemory, to: &TileMemory) -> Result<()> {
    let start = copy.source_offset / TILE_BYTES;
    let count = (copy.source_offset + copy.size).div_ceil(TILE_BYTES) - start;
    to.copy_mappings(
        pages(to, copy.destination_offset / TILE_BYTES, count)?,
        from,
        pages(from, start, count)?,
        None,
    )?;
    Ok(())
}

// An alias needs the same intra-page offset. Its relocation must also be a
// multiple of the element stride, including strides that do not divide 64 KiB.
fn alias_start(size: u32, source: u32, stride: u32) -> Result<u32> {
    let period = stride >> stride.trailing_zeros();
    let page = size.div_ceil(TILE_BYTES);
    let phase = (source / TILE_BYTES % period + period - page % period) % period;
    let base = (page + phase)
        .checked_mul(TILE_BYTES)
        .ok_or(Error::UNSUPPORTED)?;
    Ok(base + source % TILE_BYTES)
}

pub(super) fn payload(
    device: &Owner,
    sources: &[(Buffer, Range<u32>)],
    starts: &mut [[u32; 2]],
    stride: u32,
    dense: u32,
) -> Result<BufferMemory> {
    let mut size = dense;
    for ((source, range), row) in sources.iter().zip(starts) {
        if source.memory().tiled_resource().is_none() {
            continue;
        }
        let start = alias_start(size, range.start, stride)?;
        row[1] = start / stride;
        size = start
            .checked_add(range.end - range.start)
            .ok_or(Error::UNSUPPORTED)?;
    }
    if u64::from(size) > device.buffer_limit() {
        return Err(Error::UNSUPPORTED);
    }
    let memory = TileMemory::reserved(
        TileLayout::buffer(size).ok_or(Error::INVALID_ARGUMENT)?,
        TileClass::Buffer,
    );
    if dense != 0 {
        let count = dense.div_ceil(TILE_BYTES);
        let bytes = u64::from(count) * u64::from(TILE_BYTES);
        let charge = device.adapter().charge(device.process(), bytes)?;
        let pool = TilePool::with_lease(
            bytes,
            Some(Rc::new(charge)),
            TileUsage {
                buffers: true,
                textures: false,
                attachments: false,
            },
        )
        .ok_or(Error::UNSUPPORTED)?;
        let range = TileRange {
            count,
            kind: TileRangeKind::Sequential { first_tile: 0 },
        };
        memory.update(Some(&pool), vec![pages(&memory, 0, count)?], &[range], None)?;
    }
    Ok(BufferMemory::with_tiled_resource(size, memory, false))
}

#[test]
fn page_aliases_preserve_structured_element_boundaries() {
    for stride in [1, 4, 12, 20, 2044, 2048] {
        for size in [0, 1, TILE_BYTES, 3 * TILE_BYTES + 1] {
            for source in [0, TILE_BYTES, 2 * TILE_BYTES] {
                let source = source.next_multiple_of(stride);
                let start = alias_start(size, source, stride).unwrap();
                assert!(start / TILE_BYTES >= size.div_ceil(TILE_BYTES));
                assert_eq!(start % TILE_BYTES, source % TILE_BYTES);
                assert_eq!(start % stride, 0);
            }
        }
    }
    assert_eq!(alias_start(u32::MAX, 0, 12), Err(Error::UNSUPPORTED));
}
