use super::{Image, ImageError, PixelFormat, Rect};
use std::cell::Cell;

/// Pins the exact caller allocation until Drop. Each operation resolves its current
/// view (including after guest memory growth). A failed write must publish no bytes.
pub trait CallerImageMemory {
    /// Changes on every external write or mapping change, including revocation.
    fn revision(&self) -> u64;
    fn read(&self, destination: &mut [u8]) -> Result<(), ImageError>;
    /// Write each row at offset + row * pitch. The source has the same pitch,
    /// with row_bytes useful bytes per row, including the last row.
    fn write_rows(
        &self,
        offset: usize,
        pitch: usize,
        row_bytes: usize,
        rows: &[u8],
    ) -> Result<(), ImageError>;
}

pub(super) struct CallerBacking {
    lease: Box<dyn CallerImageMemory>,
    observed: Cell<u64>,
    cached: Cell<Option<u64>>,
    external: Cell<u64>,
}

impl Image {
    pub fn from_caller_memory(
        width: u32,
        height: u32,
        format: PixelFormat,
        pitch: u32,
        lease: Box<dyn CallerImageMemory>,
    ) -> Result<Self, ImageError> {
        Self::byte_len(width, height, format, pitch)?;
        let observed = Cell::new(lease.revision());
        let mut image = Self::from_parts(width, height, format, pitch, Vec::new(), None)?;
        std::rc::Rc::get_mut(&mut image.0).unwrap().caller = Some(Box::new(CallerBacking {
            lease,
            observed,
            external: Cell::new(0),
            cached: Cell::new(None),
        }));
        Ok(image)
    }

    fn observe_caller(&self, backing: &CallerBacking) {
        let stamp = backing.lease.revision();
        if backing.observed.replace(stamp) != stamp {
            backing.cached.set(None);
            self.0.cpu_current.set(true);
            self.cpu_write(self.bounds());
            backing.external.set(self.0.revision.get());
        }
    }

    pub(crate) fn caller_change(&self) -> u64 {
        if let Some(backing) = &self.0.caller {
            self.observe_caller(backing);
            backing.external.get()
        } else {
            0
        }
    }

    pub(super) fn refresh_caller(&self, backing: &CallerBacking) -> Result<(), ImageError> {
        self.observe_caller(backing);
        let stamp = backing.observed.get();
        if backing.cached.get() != Some(stamp) {
            let mut bytes = self
                .0
                .bytes
                .try_borrow_mut()
                .map_err(|_| ImageError::Busy)?;
            if bytes.is_empty() {
                let len = self.storage_len();
                bytes
                    .try_reserve_exact(len)
                    .map_err(|_| ImageError::OutOfMemory)?;
                bytes.resize(len, 0);
            }
            backing.lease.read(&mut bytes)?;
            if backing.lease.revision() != stamp {
                return Err(ImageError::Busy);
            }
            backing.cached.set(Some(stamp));
        }
        Ok(())
    }

    /// The slice starts at the first pixel of the region. Padding in a
    /// partial mapping belongs to other pixels and must never be written.
    pub(super) fn publish_caller(&self, rect: Rect, bytes: &[u8]) -> Result<(), ImageError> {
        if let Some(backing) = &self.0.caller {
            self.observe_caller(backing);
            let pitch = self.pitch() as usize;
            let bpp = self.format().bytes_per_pixel() as usize;
            let offset = rect.top as usize * pitch + rect.left as usize * bpp;
            let row = if rect == self.bounds() {
                pitch
            } else {
                (rect.right - rect.left) as usize * bpp
            };
            let len = (rect.bottom - rect.top - 1) as usize * pitch + row;
            backing.cached.set(None);
            backing
                .lease
                .write_rows(offset, pitch, row, &bytes[..len])?;
            backing.observed.set(backing.lease.revision());
        }
        Ok(())
    }
}
