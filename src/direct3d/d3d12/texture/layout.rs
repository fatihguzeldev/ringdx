//! Adapter-independent row packing. The last row has no trailing padding and
//! the base offset is added to each placement, never to the reported length.
use crate::graphics::modern::pixel_format;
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
    pub(crate) fn depth_format(self) -> u32 {
        match self.format {
            19 => 20,
            39 => 40,
            44 => 45,
            53 => 55,
            value => value,
        }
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
        if end > shape.count() {
            return None;
        }
        let format = shape.format;
        let (block, block_height) = if shape.dimension == 1 {
            (1, 1)
        } else {
            let pixel = pixel_format(format)?;
            (
                pixel.block_extent(),
                if matches!(pixel, crate::graphics::PixelFormat::Compressed(_)) {
                    4
                } else {
                    1
                },
            )
        };
        let mut total = 0u64;
        let mut layouts = Vec::with_capacity(count as usize);
        for index in first..end {
            let [w, h, d] = shape.extent(index);
            let width = w.next_multiple_of(block);
            let height = h.next_multiple_of(block_height);
            let rows = height / block_height;
            let row_size = if shape.dimension == 1 {
                width
            } else {
                pixel_format(format)?.row_bytes(width)?
            };
            let row_pitch = row_size.checked_next_multiple_of(256)?;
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
