//! Adapter placement sizes use GPU storage, not row-padded upload footprints.
use super::{super::texture::layout::Layout, PLACEMENT_ALIGNMENT};
use crate::graphics::modern::pixel_format;

impl Layout {
    pub(crate) fn allocation(self, samples: u32, requested: u64) -> Option<(u64, u64)> {
        let shape = self.normalized()?;
        let alignment = match samples {
            1 => u64::from(PLACEMENT_ALIGNMENT),
            2 | 4 | 8 | 16 if shape.dimension == 3 && shape.mips == 1 => 4 * 1024 * 1024,
            _ => return None,
        };
        if requested != 0 && requested != alignment {
            return None;
        }
        let size = if shape.dimension == 1 {
            u64::from(shape.width)
        } else {
            let pixel = pixel_format(shape.depth_format())?;
            let mut bytes = 0u64;
            for mip in 0..shape.mips {
                let [w, h, _] = shape.extent(mip);
                let plane = u64::from(pixel.row_bytes(w)?) * u64::from(pixel.rows(h));
                bytes = bytes.checked_add(plane.checked_mul(u64::from(shape.depth(mip)))?)?;
            }
            bytes.checked_mul(u64::from(samples))?
        };
        Some((size.checked_next_multiple_of(alignment)?, alignment))
    }
}
