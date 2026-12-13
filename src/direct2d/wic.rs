//! The host owns WIC decoding. Direct2D selects an exact pixel rectangle and
//! gives the source a bounded destination with the bitmap's native row pitch.
use super::*;
use crate::graphics::PixelFormat;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WicDescription {
    pub size: [u32; 2],
    pub format: PixelFormat,
    pub alpha: AlphaMode,
}

pub trait WicSource {
    fn description(&self) -> Result<WicDescription>;
    /// Increment whenever the source's pixels or description change.
    fn generation(&self) -> u64 {
        0
    }
    /// Copy every requested pixel or return an error. Coordinates are
    /// left, top, right and bottom in the original source's pixel grid.
    fn copy_pixels(&self, rect: [u32; 4], stride: u32, destination: &mut [u8]) -> Result<()>;
}

impl WicDescription {
    pub(super) fn bounds(self) -> [u32; 4] {
        [0, 0, self.size[0], self.size[1]]
    }
    pub(super) fn validate(self) -> Result<()> {
        if self.size.contains(&0) {
            return Err(Error::INVALID_ARGUMENT);
        }
        if !self.alpha.supported(self.format) {
            return Err(Error::UNSUPPORTED_PIXEL_FORMAT);
        }
        Ok(())
    }
}

impl Device {
    pub fn create_bitmap_from_wic(
        &self,
        source: &dyn WicSource,
        format: Option<PixelFormat>,
        alpha: Option<AlphaMode>,
        dpi: Point,
    ) -> Result<Bitmap> {
        let generation = source.generation();
        let info = source.description()?;
        info.validate()?;
        if format.is_some_and(|f| f != info.format) {
            return Err(Error::UNSUPPORTED_PIXEL_FORMAT);
        }
        let bitmap = self.create_bitmap(
            info.size,
            info.format,
            alpha.unwrap_or(info.alpha),
            dpi,
            None,
        )?;
        bitmap.populate_wic(source, info.bounds(), generation)?;
        Ok(bitmap)
    }
}

impl Bitmap {
    // Only called on an unpublished bitmap. A failed or stale callback cannot
    // expose partly decoded bytes to a draw, reader or retained cache entry.
    pub(super) fn populate_wic(
        &self,
        source: &dyn WicSource,
        rect: [u32; 4],
        generation: u64,
    ) -> Result<()> {
        let image = self.image();
        image.try_write(|bytes| source.copy_pixels(rect, image.pitch(), bytes))??;
        if source.generation() != generation {
            return Err(Error::WRONG_STATE);
        }
        Ok(())
    }
}
