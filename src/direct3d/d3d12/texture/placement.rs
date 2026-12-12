//! Dedicated texture heaps. The last physical image, including any retained by
//! queued work or interop, releases the range. Live aliasing needs backend support.
use super::{Device, Error, ResourceState, Result, Texture, layout::Layout};
use crate::graphics::{ImageHeap, ImagePlacement};
use std::rc::Rc;

pub(crate) struct TextureHeap {
    device: super::super::device::Owner,
    heap: Rc<ImageHeap>,
    alignment: u64,
    flags: u32,
}

pub(super) struct Placement {
    pub lease: Rc<ImagePlacement>,
    pub flags: u32,
}

impl TextureHeap {
    pub(crate) fn validate(size: u64, alignment: u64, flags: u32) -> Result<()> {
        if size == 0
            || !matches!(alignment, 65536 | 4194304)
            || !size.is_multiple_of(alignment)
            || flags & 4 == 0
            || flags & 0xc0 == 0xc0
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        if flags & !0xc4 != 0 {
            return Err(Error::UNSUPPORTED);
        }
        Ok(())
    }

    pub(crate) fn new(d: &Device, size: u64, alignment: u64, flags: u32) -> Result<Self> {
        d.check_live()?;
        Self::validate(size, alignment, flags)?;
        let charge = d.dxgi_device().adapter().charge(d.process(), size)?;
        Ok(Self {
            device: d.owner(),
            heap: ImageHeap::new(charge),
            alignment,
            flags,
        })
    }

    pub(crate) fn place(
        &self,
        d: &Device,
        offset: u64,
        shape: Layout,
        samples: u32,
        flags: u32,
        initial: ResourceState,
    ) -> Result<Texture> {
        let (size, alignment) = shape
            .allocation(samples, 0)
            .ok_or(Error::INVALID_ARGUMENT)?;
        let denied = if flags & 3 != 0 { 0x40 } else { 0x80 };
        if !self.device.same_device(d.dxgi_device())
            || self.flags & denied != 0
            || alignment > self.alignment
            || !offset.is_multiple_of(alignment)
            || offset
                .checked_add(size)
                .is_none_or(|end| end > self.heap.size())
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        let placement = Placement {
            lease: self.heap.reserve(offset, size).ok_or(Error::UNSUPPORTED)?,
            flags: self.flags,
        };
        d.allocate_texture(shape, samples, flags, initial, Some(&placement))
    }
}
