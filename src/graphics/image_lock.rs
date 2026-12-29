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
        if self.is_offered() {
            return Err(ImageError::Busy);
        }
        let layout = self.region_layout(r)?;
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
        let start = layout.offset;
        let len = if full {
            self.storage_len()
        } else {
            (layout.rows - 1) * self.pitch() as usize + layout.row_bytes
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
    pub(crate) fn commit(self) -> Result<(), ImageError> {
        let rect = self.rect;
        self.commit_rect(rect)
    }

    pub(crate) fn commit_rect(mut self, rect: Rect) -> Result<(), ImageError> {
        let image = &self.image;
        if rect.left < self.rect.left
            || rect.top < self.rect.top
            || rect.right > self.rect.right
            || rect.bottom > self.rect.bottom
        {
            return Err(ImageError::InvalidLayout);
        }
        let mapped = image.region_layout(self.rect)?;
        let layout = image.region_layout(rect)?;
        let offset = layout.offset - mapped.offset;
        let mut dst = image
            .0
            .bytes
            .try_borrow_mut()
            .map_err(|_| ImageError::Busy)?;
        image.publish_caller(rect, &self.bytes[offset..])?;
        // A whole-image lease owns a complete shadow, even when the caller
        // reports only part of it dirty. The previous storage may be absent
        // after a GPU write followed by a discard lock.
        if self.rect == image.bounds() {
            *dst = std::mem::take(&mut self.bytes);
        } else {
            let pitch = image.pitch() as usize;
            let width = layout.row_bytes;
            let start = layout.offset;
            for y in 0..layout.rows {
                let source = offset + y * pitch;
                let target = start + y * pitch;
                dst[target..target + width].copy_from_slice(&self.bytes[source..source + width]);
            }
        }
        image.cpu_write(rect);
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
