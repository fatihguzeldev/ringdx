use super::{Access, DirectDraw, Error, Lock, Surface, next_id};
use crate::graphics::PixelFormat;

pub(super) struct RegisteredDc {
    pub tag: u64,
    pub image: u64,
    pub surface: std::rc::Weak<super::surface::Record>,
}

/// An active GDI mapping. The host supplies its DC handle and draws into the
/// native pitched pixel span. Releasing the DC commits the write once.
pub struct DcLease {
    owner: DirectDraw,
    handle: u64,
    tag: u64,
    lock: Option<Lock>,
}
impl Surface {
    pub fn acquire_dc(&self, handle: u64) -> Result<DcLease, Error> {
        if handle == 0 {
            return Err(Error::InvalidParams);
        }
        let owner = self.creator();
        if owner.surface_from_dc(handle).is_ok() {
            return Err(Error::SurfaceBusy);
        }
        let format = self.descriptor().format;
        if format.is_depth() {
            return Err(Error::InvalidFormat);
        }
        if format == PixelFormat::Index8
            && self.palette().is_err()
            && owner.display_mode().bits != 8
        {
            return Err(Error::NoPalette);
        }
        let image = self.backing_image()?.id();
        let lock = self.map_pixels(None, Access::ReadWrite)?;
        self.record_texture_call(|a| a.dcs = a.dcs.wrapping_add(1));
        let tag = next_id();
        owner.inner.dcs.borrow_mut().insert(
            handle,
            RegisteredDc {
                tag,
                image,
                surface: std::rc::Rc::downgrade(&self.inner),
            },
        );
        Ok(DcLease {
            owner,
            handle,
            tag,
            lock: Some(lock),
        })
    }
}
impl DirectDraw {
    pub fn surface_from_dc(&self, handle: u64) -> Result<Surface, Error> {
        let table = self.inner.dcs.borrow();
        let entry = table.get(&handle).ok_or(Error::NotFound)?;
        let surface = Surface::from_record(
            entry.surface.upgrade().ok_or(Error::NotFound)?,
            self.surface_version(),
        );
        if !surface
            .backing_image()
            .is_ok_and(|i| i.id() == entry.image && i.leased())
        {
            return Err(Error::NotFound);
        }
        Ok(surface)
    }
}
impl DcLease {
    pub fn handle(&self) -> u64 {
        self.handle
    }
    pub fn pixels(&mut self) -> &mut [u8] {
        self.lock
            .as_mut()
            .unwrap()
            .bytes_mut()
            .expect("DC lease is writable")
    }
    pub fn pitch(&self) -> u32 {
        self.lock.as_ref().unwrap().pitch()
    }
    pub fn release(mut self) -> Result<(), Error> {
        self.lock.take().unwrap().unlock()
    }
}
impl Drop for DcLease {
    fn drop(&mut self) {
        let mut map = self.owner.inner.dcs.borrow_mut();
        if map
            .get(&self.handle)
            .is_some_and(|entry| entry.tag == self.tag)
        {
            map.remove(&self.handle);
        }
    }
}
