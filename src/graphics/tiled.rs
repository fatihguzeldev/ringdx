use super::{PixelFormat, modern::TextureDimension};

mod mapping;
#[cfg(any(test, target_arch = "wasm32"))]
mod plane;
#[cfg(target_arch = "wasm32")]
pub(crate) use mapping::TileAccesses;
pub(crate) use mapping::{TileBindings, TileClass, TileMemory, TilePool, TileUsage};
pub use mapping::{TileRange, TileRangeKind};

pub const TILE_BYTES: u32 = 64 * 1024;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct TileCoordinate {
    pub x: u32,
    pub y: u32,
    pub z: u32,
    pub subresource: u32,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TileRegion {
    pub tiles: u32,
    pub box_size: Option<[u32; 3]>,
}

pub struct TileBufferCopy {
    pub source: super::modern::BufferMemory,
    pub destination: super::modern::BufferMemory,
    pub source_offset: u32,
    pub destination_offset: u32,
    pub size: u32,
    pub predicates: Vec<super::modern::Predicate>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SubresourceTiling {
    pub size: [u32; 3],
    pub first_tile: u32,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PackedMips {
    pub standard_mips: u32,
    pub packed_mips: u32,
    pub tiles_per_slice: u32,
    pub first_tile: u32,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Level {
    extent: [u32; 3],
    size: [u32; 3],
    first_tile: u32,
    packed_byte_offset: Option<u32>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TileLayout {
    shape: [u32; 3],
    levels: Box<[Level]>,
    layers: u32,
    tiles_per_layer: u32,
    packed: PackedMips,
    block_extent: u32,
    element_bytes: u32,
    volume: bool,
}

#[derive(Clone)]
pub(crate) struct TileImage {
    pub(crate) memory: TileMemory,
    pub(crate) subresource: u32,
    pub(crate) z: u32,
}

impl TileLayout {
    pub fn buffer(length: u32) -> Option<Self> {
        Self::buffer_elements(length, 1)
    }

    pub(crate) fn word_buffer(words: u32) -> Option<Self> {
        Self::buffer_elements(words, 4)
    }

    fn buffer_elements(length: u32, element_bytes: u32) -> Option<Self> {
        if length == 0 {
            return None;
        }
        let per_tile = TILE_BYTES / element_bytes;
        let tile_count = length.div_ceil(per_tile);
        Some(Self {
            shape: [per_tile, 1, 1],
            levels: Box::new([Level {
                extent: [length, 1, 1],
                size: [tile_count, 1, 1],
                first_tile: 0,
                packed_byte_offset: None,
            }]),
            layers: 1,
            tiles_per_layer: tile_count,
            packed: PackedMips {
                standard_mips: 1,
                packed_mips: 0,
                tiles_per_slice: 0,
                first_tile: 0,
            },
            block_extent: 1,
            element_bytes,
            volume: false,
        })
    }

    pub fn texture(
        extent: [u32; 3],
        mip_levels: u32,
        layers: u32,
        dimension: TextureDimension,
        format: PixelFormat,
        samples: u32,
    ) -> Option<Self> {
        Self::texture_with_mip_alignment(
            extent, mip_levels, layers, dimension, format, samples, false,
        )
    }

    pub(crate) fn texture_with_mip_alignment(
        extent: [u32; 3],
        mip_levels: u32,
        layers: u32,
        dimension: TextureDimension,
        format: PixelFormat,
        samples: u32,
        tile_aligned_mips: bool,
    ) -> Option<Self> {
        let volume = dimension == TextureDimension::D3;
        if extent.contains(&0)
            || layers == 0
            || mip_levels == 0
            || mip_levels > u32::BITS - extent.into_iter().max()?.leading_zeros()
            || volume && layers != 1
            || !volume && extent[2] != 1
            || matches!(dimension, TextureDimension::D1 | TextureDimension::D1Array)
        {
            return None;
        }
        let shape = tile_shape(format, samples, volume)?;
        let block_extent = format.block_extent();
        let element_bytes = format.block_bytes() * samples;
        let mut levels = Vec::new();
        levels.try_reserve_exact(mip_levels as usize).ok()?;
        let mut tiles_per_layer = 0u32;
        let mut packed_bytes = 0u32;
        let mut standard_mips = 0;
        for mip in 0..mip_levels {
            let extent = extent.map(|component| (component >> mip).max(1));
            let size = std::array::from_fn(|i| extent[i].div_ceil(shape[i]));
            let standard = mip == standard_mips
                && (0..3).all(|i| {
                    extent[i] >= shape[i]
                        && (!tile_aligned_mips || extent[i].is_multiple_of(shape[i]))
                });
            let first_tile = tiles_per_layer;
            let packed_byte_offset = if standard {
                tiles_per_layer = tiles_per_layer.checked_add(product(size)?)?;
                standard_mips += 1;
                None
            } else {
                let offset = packed_bytes;
                let blocks = [
                    extent[0].div_ceil(block_extent),
                    extent[1].div_ceil(block_extent),
                    extent[2],
                ];
                packed_bytes = offset.checked_add(product(blocks)?.checked_mul(element_bytes)?)?;
                Some(offset)
            };
            levels.push(Level {
                extent,
                size,
                first_tile,
                packed_byte_offset,
            });
        }
        let tiles_per_slice = packed_bytes.div_ceil(TILE_BYTES);
        let packed = PackedMips {
            standard_mips,
            packed_mips: mip_levels - standard_mips,
            tiles_per_slice,
            first_tile: if tiles_per_slice == 0 {
                0
            } else {
                tiles_per_layer
            },
        };
        tiles_per_layer = tiles_per_layer.checked_add(tiles_per_slice)?;
        tiles_per_layer.checked_mul(layers)?;
        mip_levels.checked_mul(layers)?;
        Some(Self {
            shape,
            levels: levels.into_boxed_slice(),
            layers,
            tiles_per_layer,
            packed,
            block_extent,
            element_bytes,
            volume,
        })
    }

    pub fn total_tiles(&self) -> u32 {
        self.tiles_per_layer * self.layers
    }

    pub fn tile_shape(&self) -> [u32; 3] {
        if self.packed.standard_mips == 0 {
            [0; 3]
        } else {
            self.shape
        }
    }

    pub fn packed_mips(&self) -> PackedMips {
        self.packed
    }

    pub fn subresource_count(&self) -> u32 {
        self.levels.len() as u32 * self.layers
    }

    pub fn subresource_tiling(&self, subresource: u32) -> Option<SubresourceTiling> {
        let (layer, level) = self.level(subresource)?;
        Some(if level.packed_byte_offset.is_some() {
            SubresourceTiling {
                size: [0; 3],
                first_tile: u32::MAX,
            }
        } else {
            SubresourceTiling {
                size: level.size,
                first_tile: layer * self.tiles_per_layer + level.first_tile,
            }
        })
    }

    pub fn region(
        &self,
        start: TileCoordinate,
        region: TileRegion,
        allow_packed: bool,
    ) -> Option<TileIndices> {
        let (layer, level) = self.level(start.subresource)?;
        let packed = level.packed_byte_offset.is_some();
        let size = if packed {
            [self.packed.tiles_per_slice, 1, 1]
        } else {
            level.size
        };
        let origin = [start.x, start.y, start.z];
        if (0..3).any(|i| origin[i] >= size[i]) || packed && !allow_packed {
            return None;
        }
        let base = layer * self.tiles_per_layer + level.first_tile;
        let first = base + index(origin, size);
        let Some(extent) = region.box_size else {
            let end = first.checked_add(region.tiles)?;
            if region.tiles == 0 || end > self.total_tiles() {
                return None;
            }
            if !allow_packed && self.packed.tiles_per_slice != 0 {
                let next_packed = layer * self.tiles_per_layer + self.packed.first_tile;
                if end > next_packed {
                    return None;
                }
            }
            return Some(TileIndices {
                first,
                next: 0,
                count: region.tiles,
                width: region.tiles,
                height: 1,
                row_stride: 0,
                plane_stride: 0,
            });
        };
        let bound_depth = if self.volume {
            size[2]
        } else {
            self.layers - layer
        };
        if packed
            || extent.contains(&0)
            || origin[0].checked_add(extent[0])? > size[0]
            || origin[1].checked_add(extent[1])? > size[1]
            || origin[2].checked_add(extent[2])? > bound_depth
        {
            return None;
        }
        Some(TileIndices {
            first,
            next: 0,
            count: product(extent)?,
            width: extent[0],
            height: extent[1],
            row_stride: size[0],
            plane_stride: if self.volume {
                size[0] * size[1]
            } else {
                self.tiles_per_layer
            },
        })
    }

    /// Resolve a byte in a texture element or a linear buffer into its canonical page offset.
    pub fn address(&self, subresource: u32, xyz: [u32; 3]) -> Option<(u32, u32)> {
        let (layer, level) = self.level(subresource)?;
        if (0..3).any(|i| xyz[i] >= level.extent[i]) {
            return None;
        }
        let base = layer * self.tiles_per_layer + level.first_tile;
        let block = [self.block_extent, self.block_extent, 1];
        if let Some(offset) = level.packed_byte_offset {
            let size = std::array::from_fn(|i| level.extent[i].div_ceil(block[i]));
            let xyz = std::array::from_fn(|i| xyz[i] / block[i]);
            let byte = offset + index(xyz, size) * self.element_bytes;
            return Some((base + byte / TILE_BYTES, byte % TILE_BYTES));
        }
        let tile = std::array::from_fn(|i| xyz[i] / self.shape[i]);
        let within = std::array::from_fn(|i| (xyz[i] % self.shape[i]) / block[i]);
        let shape = std::array::from_fn(|i| self.shape[i] / block[i]);
        Some((
            base + index(tile, level.size),
            index(within, shape) * self.element_bytes,
        ))
    }

    #[cfg(target_arch = "wasm32")]
    pub(crate) fn row_span(&self, subresource: u32, xyz: [u32; 3]) -> Option<(u32, u32, u32)> {
        let (_, level) = self.level(subresource)?;
        let (tile, offset) = self.address(subresource, xyz)?;
        let texels = if level.packed_byte_offset.is_some() {
            (TILE_BYTES - offset) / self.element_bytes * self.block_extent
        } else {
            self.shape[0] - xyz[0] % self.shape[0]
        };
        Some((tile, offset, texels.min(level.extent[0] - xyz[0])))
    }

    fn level(&self, subresource: u32) -> Option<(u32, Level)> {
        let mips = self.levels.len() as u32;
        let layer = subresource / mips;
        (layer < self.layers).then(|| (layer, self.levels[(subresource % mips) as usize]))
    }
}

#[derive(Clone, Debug)]
pub struct TileIndices {
    first: u32,
    next: u32,
    count: u32,
    width: u32,
    height: u32,
    row_stride: u32,
    plane_stride: u32,
}

impl TileIndices {
    fn position_of(&self, tile: u32) -> Option<usize> {
        let offset = tile.checked_sub(self.first)?;
        let index = if let Some(plane) = offset.checked_div(self.plane_stride) {
            let row_offset = offset % self.plane_stride;
            let row = row_offset / self.row_stride;
            let column = row_offset % self.row_stride;
            let plane_tiles = self.width * self.height;
            if plane >= self.count / plane_tiles || row >= self.height || column >= self.width {
                return None;
            }
            plane * plane_tiles + row * self.width + column
        } else {
            offset
        };
        index
            .checked_sub(self.next)
            .filter(|_| index < self.count)
            .map(|index| index as usize)
    }
}

impl Iterator for TileIndices {
    type Item = u32;

    fn next(&mut self) -> Option<u32> {
        self.nth(0)
    }

    fn nth(&mut self, n: usize) -> Option<u32> {
        if n >= (self.count - self.next) as usize {
            self.next = self.count;
            return None;
        }
        self.next += n as u32;
        let x = self.next % self.width;
        let row = self.next / self.width;
        let y = row % self.height;
        let z = row / self.height;
        self.next += 1;
        Some(self.first + x + y * self.row_stride + z * self.plane_stride)
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        let remaining = (self.count - self.next) as usize;
        (remaining, Some(remaining))
    }
}

impl ExactSizeIterator for TileIndices {}

pub(crate) fn tile_shape(format: PixelFormat, samples: u32, volume: bool) -> Option<[u32; 3]> {
    if samples != 1 && (samples != 4 || volume || format.block_extent() != 1) {
        return None;
    }
    let mut shape = match (volume, format.block_extent(), format.block_bytes()) {
        (false, 1, 1) => [256, 256, 1],
        (false, 1, 2) => [256, 128, 1],
        (false, 1, 4) => [128, 128, 1],
        (false, 1, 8) => [128, 64, 1],
        (false, 1, 16) if samples == 1 => [64, 64, 1],
        (false, 4, 8) => [512, 256, 1],
        (false, 4, 16) => [256, 256, 1],
        (true, 1, 1) => [64, 32, 32],
        (true, 1, 2) => [32, 32, 32],
        (true, 1, 4) => [32, 32, 16],
        (true, 1, 8) => [32, 16, 16],
        (true, 1, 16) => [16, 16, 16],
        (true, 4, 8) => [128, 64, 16],
        (true, 4, 16) => [64, 64, 16],
        _ => return None,
    };
    if samples == 4 {
        shape[0] /= 2;
        shape[1] /= 2;
    }
    Some(shape)
}

fn product([x, y, z]: [u32; 3]) -> Option<u32> {
    x.checked_mul(y)?.checked_mul(z)
}

fn index([x, y, z]: [u32; 3], [width, height, _]: [u32; 3]) -> u32 {
    (z * height + y) * width + x
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graphics::CompressedFormat;

    #[test]
    fn one_tile_contains_exactly_64_kib_for_each_supported_2d_and_3d_shape() {
        for (format, shape_2d, shape_3d) in [
            (PixelFormat::R8Unorm, [256, 256, 1], [64, 32, 32]),
            (PixelFormat::Rg8Unorm, [256, 128, 1], [32, 32, 32]),
            (PixelFormat::Abgr8888, [128, 128, 1], [32, 32, 16]),
            (PixelFormat::Z32FloatS8, [128, 64, 1], [32, 16, 16]),
            (
                PixelFormat::Compressed(CompressedFormat::Bc1Unorm),
                [512, 256, 1],
                [128, 64, 16],
            ),
            (
                PixelFormat::Compressed(CompressedFormat::Bc3Unorm),
                [256, 256, 1],
                [64, 64, 16],
            ),
        ] {
            for (volume, expected) in [(false, shape_2d), (true, shape_3d)] {
                for samples in [1, 4] {
                    if samples == 4 && (volume || format.block_extent() != 1) {
                        assert_eq!(tile_shape(format, samples, volume), None);
                        continue;
                    }
                    let mut expected = expected;
                    if samples == 4 {
                        expected[0] /= 2;
                        expected[1] /= 2;
                    }
                    let shape = tile_shape(format, samples, volume).unwrap();
                    assert_eq!(shape, expected);
                    assert_eq!(
                        product(shape).unwrap() / format.block_extent().pow(2)
                            * format.block_bytes()
                            * samples,
                        TILE_BYTES,
                    );
                }
            }
        }
    }

    #[test]
    fn tier_one_can_pack_the_first_partial_mip() {
        let layout = |strict| {
            TileLayout::texture_with_mip_alignment(
                [384, 256, 1],
                3,
                1,
                TextureDimension::D2,
                PixelFormat::Abgr8888,
                1,
                strict,
            )
            .unwrap()
        };
        let tier1 = layout(true);
        let tier2 = layout(false);
        assert_eq!(tier1.packed_mips().standard_mips, 1);
        assert_eq!(tier1.subresource_tiling(1).unwrap().first_tile, u32::MAX);
        assert_eq!(tier2.packed_mips().standard_mips, 2);
        assert_eq!(tier2.subresource_tiling(1).unwrap().size, [2, 1, 1]);
    }

    #[test]
    fn array_boxes_advance_a_slice_and_linear_regions_cross_mips() {
        let layout = TileLayout::texture(
            [256, 128, 1],
            2,
            2,
            TextureDimension::D2Array,
            PixelFormat::Abgr8888,
            1,
        )
        .unwrap();
        assert_eq!(layout.total_tiles(), 6);
        assert_eq!(
            layout.packed_mips(),
            PackedMips {
                standard_mips: 1,
                packed_mips: 1,
                tiles_per_slice: 1,
                first_tile: 2,
            }
        );
        assert_eq!(layout.subresource_tiling(3).unwrap().first_tile, u32::MAX);
        let start = TileCoordinate {
            x: 1,
            ..Default::default()
        };
        let box_region = TileRegion {
            tiles: 0,
            box_size: Some([1, 1, 2]),
        };
        assert_eq!(
            layout
                .region(start, box_region, false)
                .unwrap()
                .collect::<Vec<_>>(),
            [1, 4]
        );
        let linear = TileRegion {
            tiles: 3,
            box_size: None,
        };
        assert_eq!(
            layout
                .region(start, linear, true)
                .unwrap()
                .collect::<Vec<_>>(),
            [1, 2, 3]
        );
        assert!(layout.region(start, linear, false).is_none());
        assert_eq!(layout.address(2, [130, 4, 0]), Some((4, (4 * 128 + 2) * 4)));
        assert_eq!(layout.address(3, [4, 3, 0]), Some((5, (3 * 128 + 4) * 4)));
    }

    #[test]
    fn volume_tile_offsets_include_z_and_a_shared_mip_tail() {
        let layout = TileLayout::texture(
            [64, 32, 32],
            3,
            1,
            TextureDimension::D3,
            PixelFormat::Abgr8888,
            1,
        )
        .unwrap();
        assert_eq!(layout.tile_shape(), [32, 32, 16]);
        assert_eq!(layout.address(0, [32, 0, 16]), Some((3, 0)));
        assert_eq!(layout.address(1, [0, 0, 0]), Some((4, 0)));
        assert_eq!(layout.address(2, [0, 0, 0]), Some((4, 32 * 16 * 16 * 4)));
        assert_eq!(layout.total_tiles(), 5);
        let buffer = TileLayout::buffer(TILE_BYTES + 1).unwrap();
        assert_eq!(buffer.address(0, [TILE_BYTES, 0, 0]), Some((1, 0)));
    }
}
