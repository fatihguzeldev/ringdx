use super::{TILE_BYTES, TileLayout};
use crate::graphics::Rect;
use std::ops::Range;

pub(crate) struct TilePlane {
    pub(crate) pages: Range<u32>,
    pub(crate) addressing: [u32; 4],
    extent: [u32; 2],
}

impl TileLayout {
    pub(crate) fn tile_plane(&self, subresource: u32, z: u32) -> Option<TilePlane> {
        let (_, level) = self.level(subresource)?;
        let [width, height, depth] = level.extent;
        if z >= depth {
            return None;
        }
        let (first, offset) = self.address(subresource, [0, 0, z])?;
        let block = self.block_extent;
        let (count, addressing) = if level.packed_byte_offset.is_some() {
            let row = width.div_ceil(block) * self.element_bytes;
            let bytes = row * height.div_ceil(block);
            (
                (offset + bytes).div_ceil(TILE_BYTES),
                [row, offset, self.element_bytes, block],
            )
        } else {
            (
                level.size[0] * level.size[1],
                [self.shape[0], self.shape[1], level.size[0], 0],
            )
        };
        Some(TilePlane {
            pages: first..first + count,
            addressing,
            extent: [width, height],
        })
    }
}

impl TilePlane {
    pub(crate) fn page_rectangle(&self, page: u32) -> Option<Rect> {
        if !self.pages.contains(&page) {
            return None;
        }
        let local = page - self.pages.start;
        let [width, height] = self.extent;
        let [x, y, columns, block] = self.addressing;
        if block == 0 {
            let left = local % columns * x;
            let top = local / columns * y;
            return Some(Rect {
                left,
                top,
                right: (left + x).min(width),
                bottom: (top + y).min(height),
            });
        }
        let row_bytes = x;
        let first_byte = y;
        let element_bytes = columns;
        let start =
            (u64::from(local) * u64::from(TILE_BYTES)).saturating_sub(u64::from(first_byte)) as u32;
        let stop = (((u64::from(local) + 1) * u64::from(TILE_BYTES))
            .saturating_sub(u64::from(first_byte)))
        .min(u64::from(row_bytes) * u64::from(height.div_ceil(block))) as u32;
        let top_row = start / row_bytes;
        let bottom_row = (stop - 1) / row_bytes;
        // A packed page can include part of its first and last block rows. The
        // GPU address lookup still masks these edges when fetching a texel.
        let (left, right) = if top_row == bottom_row {
            (
                start % row_bytes / element_bytes * block,
                ((stop - 1) % row_bytes / element_bytes + 1) * block,
            )
        } else {
            (0, width)
        };
        Some(Rect {
            left,
            top: top_row * block,
            right: right.min(width),
            bottom: ((bottom_row + 1) * block).min(height),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graphics::{CompressedFormat, PixelFormat, modern::TextureDimension};

    #[test]
    fn atlas_coordinates_match_canonical_tiles_for_regular_and_tail_planes() {
        for (dimension, extent) in [
            (TextureDimension::D2, [320, 255, 1]),
            (TextureDimension::D3, [65, 66, 39]),
            (TextureDimension::D2, [3000, 1, 1]),
        ] {
            for format in [
                PixelFormat::Abgr8888,
                PixelFormat::Compressed(CompressedFormat::Bc3Unorm),
            ] {
                let layout = TileLayout::texture(extent, 4, 1, dimension, format, 1).unwrap();
                for mip in 0..4 {
                    let [width, height, depth] = extent.map(|n| (n >> mip).max(1));
                    for z in [0, depth - 1] {
                        let plane = layout.tile_plane(mip, z).unwrap();
                        let [a, b, c, d] = plane.addressing;
                        let step = format.block_extent() as usize;
                        for y in (0..height).step_by(step) {
                            for x in (0..width).step_by(step) {
                                let tile = if d == 0 {
                                    y / b * c + x / a
                                } else {
                                    (b + y / d * a + x / d * c) / TILE_BYTES
                                } + plane.pages.start;
                                assert_eq!(layout.address(mip, [x, y, z]).unwrap().0, tile);
                                let rect = plane.page_rectangle(tile).unwrap();
                                assert!(rect.left <= x && x < rect.right);
                                assert!(rect.top <= y && y < rect.bottom);
                            }
                        }
                    }
                }
            }
        }
    }
}
