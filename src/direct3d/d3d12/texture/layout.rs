//! Adapter-independent row packing. The last row has no trailing padding and
//! the base offset is added to each placement, never to the reported length.
use crate::graphics::{
    PixelFormat,
    modern::{ColorFamily, pixel_format},
};

/// Typeless storage keeps its DXGI family in public descriptors and footprints.
/// Depth attachments first select their depth/stencil member via depth_format.
pub(crate) fn storage_format(format: u32) -> Option<PixelFormat> {
    pixel_format(format).or_else(|| ColorFamily::from_dxgi(format).map(ColorFamily::storage_format))
}

pub(crate) fn typeless_depth_member(format: u32) -> Option<u32> {
    match format {
        19 => Some(20),
        39 => Some(40),
        44 => Some(45),
        53 => Some(55),
        _ => None,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Layout {
    pub dimension: u32,
    pub width: u32,
    pub height: u32,
    pub layers: u32,
    pub mips: u32,
    pub format: u32,
}

#[derive(Clone, Copy)]
pub(crate) struct Footprint {
    pub offset: u64,
    pub format: u32,
    pub extent: [u32; 3],
    pub row_pitch: u32,
    pub row_size: u32,
    pub rows: u32,
}

impl Layout {
    pub(crate) fn pixel(self, flags: u32) -> Option<PixelFormat> {
        if flags & 2 != 0 {
            pixel_format(self.depth_format())
        } else {
            storage_format(self.format)
        }
    }

    pub(crate) fn same_shape(self, other: Self) -> bool {
        self == Self {
            format: self.format,
            ..other
        }
    }

    pub(crate) fn depth_format(self) -> u32 {
        typeless_depth_member(self.format).unwrap_or(self.format)
    }
    pub fn normalized(mut self) -> Option<Self> {
        let volume = self.dimension == 4;
        if self.layers == 0 || self.width == 0 || self.height == 0 {
            return None;
        }
        if self.dimension == 1 {
            return (self.width < u32::MAX
                && self.height == 1
                && self.layers == 1
                && self.mips == 1
                && self.format == 0)
                .then_some(self);
        }
        let edge = self
            .width
            .max(self.height)
            .max(if volume { self.layers } else { 1 });
        if !(2..=4).contains(&self.dimension)
            || self.dimension == 2 && self.height != 1
            || self.layers > 2048
            || edge > if volume { 2048 } else { 16384 }
        {
            return None;
        }
        let max_mips = edge.ilog2() + 1;
        if self.mips == 0 {
            self.mips = max_mips
        }
        if self.mips > max_mips {
            return None;
        }
        Some(self)
    }
    pub fn count(self) -> u32 {
        if self.dimension == 4 {
            self.mips
        } else {
            self.mips * self.layers
        }
    }
    pub fn extent(self, index: u32) -> [u32; 3] {
        let mip = index % self.mips;
        [
            (self.width >> mip).max(1),
            (self.height >> mip).max(1),
            if self.dimension == 4 {
                (self.layers >> mip).max(1)
            } else {
                1
            },
        ]
    }
    pub fn footprints(self, first: u32, count: u32, base: u64) -> Option<(Vec<Footprint>, u64)> {
        let shape = self.normalized()?;
        let end = first.checked_add(count)?;
        // D24S8 and D32S8 place each depth plane before all stencil planes.
        // Both use 512-byte row pitch alignment, even for the R8 stencil rows.
        let planar = matches!(shape.format, 19 | 20 | 44 | 45);
        let per_plane = shape.count();
        let planes = if planar { 2 } else { 1 };
        if end > per_plane * planes {
            return None;
        }
        let format = if planar { 39 } else { shape.format };
        let pixel = if shape.dimension == 1 {
            None
        } else {
            Some(storage_format(format)?)
        };
        let block = pixel.map_or(1, PixelFormat::block_extent);
        let block_height = if matches!(pixel, Some(PixelFormat::Compressed(_))) {
            4
        } else {
            1
        };
        let mut total = 0u64;
        let mut layouts = Vec::with_capacity(count as usize);
        for index in first..end {
            let [w, h, d] = shape.extent(index);
            let width = w.next_multiple_of(block);
            let height = h.next_multiple_of(block_height);
            let rows = height / block_height;
            let (format, row_size) = if index >= per_plane {
                (60, width)
            } else {
                (
                    format,
                    match pixel {
                        Some(pixel) => pixel.row_bytes(width)?,
                        None => width,
                    },
                )
            };
            let row_pitch = row_size.checked_next_multiple_of(256 * planes)?;
            total = total.checked_next_multiple_of(512)?;
            layouts.push(Footprint {
                offset: base.checked_add(total)?,
                format,
                extent: [width, height, d],
                row_pitch,
                row_size,
                rows,
            });
            total = total.checked_add(
                u64::from(rows * d - 1) * u64::from(row_pitch) + u64::from(row_size),
            )?;
        }
        Some((layouts, total))
    }
}
