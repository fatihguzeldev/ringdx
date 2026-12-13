//! A placed texture has its own resource state. Identically described aliases
//! at the same offset inherit the same physical planes, including queued writes.
use super::super::{feedback, state::alias};
use super::{Device, Error, ResourceState, Result, Texture, layout::Layout};
use crate::graphics::{AllocationCharge, Image, modern::Sampling};
use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
    rc::{Rc, Weak},
};

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Key {
    offset: u64,
    shape: Layout,
    sampling: Sampling,
    flags: u32,
}

type Registry = RefCell<BTreeMap<Key, Weak<Planes>>>;

pub struct TextureHeap {
    device: super::super::device::Owner,
    size: u64,
    charge: Rc<AllocationCharge>,
    aliases: Rc<alias::Heap>,
    registry: Rc<Registry>,
    feedback: feedback::Placements,
    tiles: super::super::tiled::HeapTiles,
    alignment: u64,
    flags: u32,
}

pub(in crate::direct3d::d3d12) struct Planes {
    key: Key,
    registry: Rc<Registry>,
    images: RefCell<Vec<(Image, Option<super::DepthPositions>)>>,
    pub(super) heap_flags: u32,
}

impl Drop for Planes {
    fn drop(&mut self) {
        self.registry.borrow_mut().remove(&self.key);
    }
}

pub(super) struct Placement<'a> {
    pub range: Rc<alias::Placement>,
    pub planes: Rc<Planes>,
    pub(super) charge: &'a Rc<AllocationCharge>,
    next: Cell<usize>,
}

impl Placement<'_> {
    pub(super) fn image(
        &self,
        allocate: impl FnOnce() -> Result<(Image, Option<super::DepthPositions>)>,
    ) -> Result<(Image, Option<super::DepthPositions>)> {
        let index = self.next.get();
        self.next.set(index + 1);
        let mut images = self.planes.images.borrow_mut();
        if let Some(image) = images.get(index) {
            return Ok(image.clone());
        }
        images.try_reserve(1).map_err(|_| Error::OUT_OF_MEMORY)?;
        let image = allocate()?;
        image.0.set_shared_charge(self.charge);
        images.push(image.clone());
        Ok(image)
    }
}

impl TextureHeap {
    pub(crate) fn residency(&self) -> &Rc<AllocationCharge> {
        &self.charge
    }

    pub(crate) fn validate(size: u64, alignment: u64, flags: u32) -> Result<()> {
        if size == 0
            || !matches!(alignment, 65536 | 4194304)
            || !size.is_multiple_of(alignment)
            || flags & 4 == 0
            || flags & 0xc0 == 0xc0
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        if flags & !(0xc4 | super::super::CREATE_NOT_RESIDENT) != 0 {
            return Err(Error::UNSUPPORTED);
        }
        Ok(())
    }

    pub fn new(d: &Device, size: u64, alignment: u64, flags: u32) -> Result<Self> {
        d.check_live()?;
        Self::validate(size, alignment, flags)?;
        let charge = d.heap_charge(size, flags)?;
        Ok(Self {
            device: d.owner(),
            size,
            charge,
            aliases: Rc::default(),
            registry: Rc::default(),
            feedback: Default::default(),
            tiles: Default::default(),
            alignment,
            flags,
        })
    }

    pub(in crate::direct3d::d3d12) fn tile_pool(
        &self,
        device: &Device,
    ) -> Result<crate::graphics::tiled::TilePool> {
        if !self.device.same_device(device.dxgi_device()) {
            return Err(Error::INVALID_ARGUMENT);
        }
        if !self.registry.borrow().is_empty() || !self.feedback.empty() {
            return Err(Error::UNSUPPORTED);
        }
        self.tiles.pool(self.size, &self.charge, self.flags)
    }

    pub(crate) fn place_feedback(
        &self,
        d: &Device,
        offset: u64,
        desc: feedback::Description,
        state: ResourceState,
    ) -> Result<feedback::Map> {
        let (size, alignment) = desc.allocation();
        self.validate_placement(d, offset, size, alignment, desc.flags)?;
        let storage = self.feedback.get(offset, desc, &self.charge);
        d.feedback(
            desc,
            state,
            self.flags,
            storage,
            self.charge.clone(),
            Some(self.aliases.place(offset, size)),
        )
    }

    fn validate_placement(
        &self,
        d: &Device,
        offset: u64,
        size: u64,
        alignment: u64,
        flags: u32,
    ) -> Result<()> {
        let denied = if flags & 3 != 0 { 0x40 } else { 0x80 };
        if !self.device.same_device(d.dxgi_device())
            || self.flags & denied != 0
            || alignment > self.alignment
            || !offset.is_multiple_of(alignment)
            || offset.checked_add(size).is_none_or(|end| end > self.size)
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        self.tiles.prepare_placement()
    }

    /// Place a single-sample Texture2D with one mip, using the heap's category.
    pub fn place_2d(
        &self,
        d: &Device,
        offset: u64,
        [width, height]: [u32; 2],
        format: crate::graphics::PixelFormat,
        flags: u32,
        initial: ResourceState,
    ) -> Result<Texture> {
        let shape = Layout {
            dimension: 3,
            width,
            height,
            layers: 1,
            mips: 1,
            format: crate::graphics::modern::dxgi_format(format).ok_or(Error::UNSUPPORTED)?,
        };
        self.place(d, offset, shape, Sampling::SINGLE, flags, initial)
    }

    pub(crate) fn place(
        &self,
        d: &Device,
        offset: u64,
        shape: Layout,
        sampling: Sampling,
        flags: u32,
        initial: ResourceState,
    ) -> Result<Texture> {
        let (size, alignment) = shape
            .allocation(sampling.count, 0)
            .ok_or(Error::INVALID_ARGUMENT)?;
        let shape = shape.normalized().ok_or(Error::INVALID_ARGUMENT)?;
        self.validate_placement(d, offset, size, alignment, flags)?;
        let key = Key {
            offset,
            shape,
            sampling,
            flags,
        };
        let mut registry = self.registry.borrow_mut();
        let slot = registry.entry(key).or_default();
        let planes = slot.upgrade().unwrap_or_else(|| {
            let planes = Rc::new(Planes {
                key,
                registry: self.registry.clone(),
                heap_flags: self.flags,
                images: RefCell::default(),
            });
            *slot = Rc::downgrade(&planes);
            planes
        });
        drop(registry);
        let placement = Placement {
            range: self.aliases.place(offset, size),
            planes,
            charge: &self.charge,
            next: Cell::new(0),
        };
        d.allocate_texture(
            shape,
            sampling,
            flags,
            initial,
            super::Allocation::Placed(&placement),
        )
    }
}
