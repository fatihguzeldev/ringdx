use super::{Image, ImageError};
use crate::graphics::Rect;

/// The surface owns this range until commit or drop. Other disjoint ranges can
/// be held concurrently, including through another view of the allocation.
pub(crate) struct ImageMapping {
    image: Image,
    rect: Rect,
    bytes: Vec<u8>,
}

impl Image {
    pub(crate) fn lock_region(&self, r: Rect, discard: bool) -> Result<ImageMapping, ImageError> {
        if r.left >= r.right
            || r.top >= r.bottom
            || r.right > self.width()
            || r.bottom > self.height()
        {
            return Err(ImageError::InvalidLayout);
        }
        let mut regions = self.0.leases.borrow_mut();
        if regions
            .iter()
            .any(|s| s.left < r.right && r.left < s.right && s.top < r.bottom && r.top < s.bottom)
        {
            return Err(ImageError::Busy);
        }
        let full =
            r.left == 0 && r.top == 0 && r.right == self.width() && r.bottom == self.height();
        if !self.cpu_is_current() && !(discard && full) {
            return Err(ImageError::ReadbackRequired);
        }
        // An in-progress native access callback must finish before the new
        // mapping is issued, even for a map that discards previous contents.
        if !discard || !full {
            self.ensure_native_storage()?;
        }
        let data = self
            .0
            .bytes
            .try_borrow_mut()
            .map_err(|_| ImageError::Busy)?;
        let bpp = self.format().bytes_per_pixel() as usize;
        let row = (r.right - r.left) as usize * bpp;
        let start = r.top as usize * self.pitch() as usize + r.left as usize * bpp;
        let len = if full {
            self.storage_len()
        } else {
            (r.bottom - r.top - 1) as usize * self.pitch() as usize + row
        };
        let mut bytes = Vec::new();
        bytes
            .try_reserve_exact(len)
            .map_err(|_| ImageError::OutOfMemory)?;
        if discard {
            bytes.resize(len, 0);
        } else {
            bytes.extend_from_slice(&data[start..start + len]);
        }
        regions
            .try_reserve(1)
            .map_err(|_| ImageError::OutOfMemory)?;
        regions.push(r);
        Ok(ImageMapping {
            image: self.clone(),
            rect: r,
            bytes,
        })
    }
}
impl ImageMapping {
    pub(crate) fn bytes(&self) -> &[u8] {
        &self.bytes
    }
    pub(crate) fn bytes_mut(&mut self) -> &mut [u8] {
        &mut self.bytes
    }
    pub(crate) fn commit(mut self) -> Result<(), ImageError> {
        let image = &self.image;
        let mut dst = image
            .0
            .bytes
            .try_borrow_mut()
            .map_err(|_| ImageError::Busy)?;
        let r = self.rect;
        image.publish_caller(r, &self.bytes)?;
        if r.left == 0 && r.top == 0 && r.right == image.width() && r.bottom == image.height() {
            *dst = std::mem::take(&mut self.bytes);
        } else {
            let pitch = image.pitch() as usize;
            let bpp = image.format().bytes_per_pixel() as usize;
            let width = (r.right - r.left) as usize * bpp;
            let start = r.top as usize * pitch + r.left as usize * bpp;
            for (y, row) in self.bytes.chunks(pitch).enumerate() {
                let offset = start + y * pitch;
                dst[offset..offset + width].copy_from_slice(&row[..width]);
            }
        }
        image.cpu_write(r);
        image.0.cpu_current.set(true);
        Ok(())
    }
}
impl Drop for ImageMapping {
    fn drop(&mut self) {
        let mut leases = self.image.0.leases.borrow_mut();
        let index = leases
            .iter()
            .position(|r| *r == self.rect)
            .expect("mapping must own its native image rectangle");
        leases.swap_remove(index);
    }
}
