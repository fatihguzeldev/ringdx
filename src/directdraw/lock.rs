use super::{Error, LockOptions, Rect, Surface, Version, WaitPolicy, image_error};
use crate::graphics::{Image, ImageMapping, Rect as NativeRect};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Access {
    Read,
    Write,
    /// The caller will replace all selected pixels.
    DiscardWrite,
    ReadWrite,
}
pub struct Lock {
    surface: Surface,
    image: Image,
    rect: Rect,
    requested: Option<Rect>,
    guest_address: Option<u64>,
    access: Access,
    mapping: Option<ImageMapping>,
}
impl Surface {
    pub fn lock(&self, rect: Option<Rect>, access: Access) -> Result<Lock, Error> {
        let lock = self.map_pixels(rect, access)?;
        self.record_texture_call(|a| a.locks = a.locks.wrapping_add(1));
        Ok(lock)
    }
    pub(super) fn map_pixels(&self, rect: Option<Rect>, access: Access) -> Result<Lock, Error> {
        self.check_flip_access()?;
        let requested = rect;
        let image = self.backing_image()?;
        let rect = rect.unwrap_or_else(|| Rect::full(&image));
        if !rect.inside(Rect::full(&image)) {
            return Err(Error::InvalidRect);
        }
        let native = NativeRect {
            left: rect.left as u32,
            top: rect.top as u32,
            right: rect.right as u32,
            bottom: rect.bottom as u32,
        };
        let mapping = image
            .lock_region(native, access == Access::DiscardWrite)
            .map_err(|e| image_error(&image, e))?;
        Ok(Lock {
            surface: self.clone(),
            image,
            rect,
            requested,
            guest_address: None,
            access,
            mapping: Some(mapping),
        })
    }
}
impl Lock {
    pub fn rect(&self) -> Rect {
        self.rect
    }
    pub fn pitch(&self) -> u32 {
        self.image.pitch()
    }
    pub fn bytes(&self) -> &[u8] {
        self.mapping.as_ref().map_or(&[], ImageMapping::bytes)
    }
    pub fn bytes_mut(&mut self) -> Result<&mut [u8], Error> {
        if self.mapping.is_none() {
            return Err(Error::NotLocked);
        }
        if self.access == Access::Read {
            return Err(Error::InvalidParams);
        }
        Ok(self.mapping.as_mut().ok_or(Error::NotLocked)?.bytes_mut())
    }
    /// Bind the first guest pixel address returned in the locked descriptor.
    pub fn bind_guest_address(&mut self, address: u64) -> Result<(), Error> {
        if self.mapping.is_none() {
            return Err(Error::NotLocked);
        }
        if address == 0 || self.guest_address.is_some() {
            return Err(Error::InvalidParams);
        }
        self.guest_address = Some(address);
        Ok(())
    }
    pub fn unlock_as(&mut self, surface: &Surface, key: UnlockKey) -> Result<(), Error> {
        if self.mapping.is_none() || self.surface.id() != surface.id() {
            return Err(Error::NotLocked);
        }
        match (surface.version() >= Version::V4, key) {
            (true, UnlockKey::Rect(r)) if r == self.requested => (),
            (true, UnlockKey::Rect(_)) => return Err(Error::InvalidRect),
            (false, UnlockKey::Pointer(p)) if Some(p) == self.guest_address => (),
            _ => return Err(Error::InvalidParams),
        }
        self.finish()
    }
    pub fn unlock(mut self) -> Result<(), Error> {
        self.finish()
    }
    fn finish(&mut self) -> Result<(), Error> {
        let mapping = self.mapping.take().ok_or(Error::NotLocked)?;
        if self.surface.backing_image()?.id() != self.image.id() {
            return Err(Error::SurfaceLost);
        }
        if self.access != Access::Read {
            mapping.commit().map_err(|e| image_error(&self.image, e))?;
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UnlockKey {
    Pointer(u64),
    Rect(Option<Rect>),
}
pub enum LockAttempt {
    Ready(Lock),
    Readback(PendingLock),
    Presentation { serial: u64, wait: WaitPolicy },
}
/// A host parks a waiting guest call or schedules the copy and returns
/// DDERR_WASSTILLDRAWING for a non-waiting call.
pub struct PendingLock {
    surface: Surface,
    pub image: Image,
    rect: Option<Rect>,
    access: Access,
    pub wait: WaitPolicy,
}
impl PendingLock {
    pub fn retry(&self) -> Result<Lock, Error> {
        if self.image.id() != self.surface.backing_image()?.id() {
            return Err(Error::SurfaceLost);
        }
        self.surface.lock(self.rect, self.access)
    }
}
impl Surface {
    pub fn lock_native(
        &self,
        rect: Option<Rect>,
        flags: u32,
        event: u64,
    ) -> Result<LockAttempt, Error> {
        if event != 0 {
            return Err(Error::InvalidParams);
        }
        let options = LockOptions::decode(self.version(), flags)?;
        if let Some(serial) = self.pending_flip() {
            return Ok(LockAttempt::Presentation {
                serial,
                wait: options.wait,
            });
        }
        match self.lock(rect, options.access) {
            Ok(lock) => Ok(LockAttempt::Ready(lock)),
            Err(Error::ReadbackRequired(_)) => Ok(LockAttempt::Readback(PendingLock {
                surface: self.clone(),
                image: self.backing_image()?,
                rect,
                access: options.access,
                wait: options.wait,
            })),
            Err(e) => Err(e),
        }
    }
}
