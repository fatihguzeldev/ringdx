//! Resource identity and ownership shared with the translation layers.
use super::{
    Buffer, CommandQueue, Device, Error, Fence, HeapType, QueueType, ResourceState, Result,
    Texture, state::Tracking,
};
use crate::{
    dxgi,
    graphics::{
        BlitCompletion, Image, PixelFormat,
        modern::{BufferMemory, Sampling, dxgi_format},
        tiled::TileBindings,
    },
};
use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    rc::Rc,
};

/// Sparse draws can outlive the wrapper and a subsequent remap. Pin each
/// distinct set of physical heaps once per submission, including old mappings.
#[derive(Default)]
pub(crate) struct WrappedTiles(RefCell<HashMap<usize, TileBindings>>);

impl WrappedTiles {
    pub(crate) fn track(&self, resource: &Resource) -> Result<()> {
        if let Some(memory) = &resource.tracking().tiles
            && let Some(pins) = memory.pin()?
        {
            let mut held = self.0.borrow_mut();
            if !held.contains_key(&pins.id()) {
                held.try_reserve(1).map_err(|_| Error::OUT_OF_MEMORY)?;
                held.insert(pins.id(), pins);
            }
        }
        Ok(())
    }

    pub(crate) fn submit(&self, device: &Device, marker: Option<&BlitCompletion>) {
        let held = self.0.take();
        if !held.is_empty()
            && let Some(marker) = marker
        {
            device.hold_until_retired(marker.clone(), held);
        }
    }
}

#[derive(Clone)]
pub(crate) enum Resource {
    Buffer(Buffer),
    Texture(Texture),
}

impl Device {
    /// Bind an existing single-subresource image. Its existing allocation owns the charge.
    pub(crate) fn import_interop_texture(&self, image: Image) -> Result<Texture> {
        self.check_live()?;
        if !matches!(
            image.format(),
            PixelFormat::Abgr8888 | PixelFormat::Argb8888
        ) || image.width().max(image.height()) > self.texture_limit()
        {
            return Err(Error::UNSUPPORTED);
        }
        self.import_interop_images(
            super::texture::layout::Layout {
                dimension: 3,
                width: image.width(),
                height: image.height(),
                mips: 1,
                layers: 1,
                format: dxgi_format(image.format()).ok_or(Error::UNSUPPORTED)?,
            },
            Sampling {
                count: image.sample_count(),
                ..Sampling::SINGLE
            },
            1,
            &[image],
        )
    }
}

impl Resource {
    pub(crate) fn device(&self) -> &dxgi::Device {
        match self {
            Self::Buffer(buffer) => buffer.device(),
            Self::Texture(texture) => &texture.color.device,
        }
    }

    fn tracking(&self) -> &Tracking {
        match self {
            Self::Buffer(buffer) => buffer.tracking(),
            Self::Texture(texture) => &texture.color.tracking,
        }
    }

    fn trackers(&self) -> impl Iterator<Item = &Tracking> {
        let (buffer, planes) = match self {
            Self::Buffer(b) => (Some(b.tracking()), &[][..]),
            Self::Texture(texture) => (None, texture.planes()),
        };
        buffer
            .into_iter()
            .chain(planes.iter().flat_map(|p| p.trackers()))
    }

    // Placed resources share backing bytes, but have distinct ownership.
    pub(crate) fn placed_identity(&self) -> Option<usize> {
        let tracker = self.tracking();
        tracker
            .placement
            .as_ref()
            .map(|_| std::ptr::from_ref(tracker) as usize)
    }
}

impl Texture {
    pub(crate) fn keyed_state(&self, requested: bool) -> Result<Option<Rc<dxgi::KeyedState>>> {
        let mut slot = self.color.keyed.borrow_mut();
        if let Some(state) = slot.upgrade() {
            return if requested {
                Ok(Some(state))
            } else {
                Err(Error::INVALID_ARGUMENT)
            };
        }
        if !requested {
            return Ok(None);
        }
        let state = Rc::new(dxgi::KeyedState::new(Some(
            self.color.device.loss().clone(),
        )));
        *slot = Rc::downgrade(&state);
        Ok(Some(state))
    }

    pub(crate) fn interop_image(&self) -> &Image {
        &self.color.image
    }

    /// D3D11 and D3D12 store 2D layers in the same mip-major order.
    pub(crate) fn interop_images(&self) -> impl ExactSizeIterator<Item = &Image> {
        self.planes().iter().map(|plane| &plane.image)
    }

    pub(crate) fn direct_queue(&self) -> Option<&CommandQueue> {
        self.lease.as_ref()?.direct_queue()
    }
}

impl Buffer {
    pub(crate) fn interop_memory(&self) -> Result<&BufferMemory> {
        if self.heap_type() != HeapType::Default {
            return Err(Error::UNSUPPORTED);
        }
        Ok(self.memory())
    }

    pub(crate) fn interop_range(&self) -> Result<(&BufferMemory, u32)> {
        Ok((self.interop_memory()?, self.offset(0, self.size())?))
    }
}

impl Resource {
    fn check_queue(&self, queue: &CommandQueue) -> Result<()> {
        self.device().check_live()?;
        if queue.kind() != QueueType::Direct
            || !self.device().same_device(queue.device().dxgi_device())
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        Ok(())
    }

    pub(crate) fn checked_out(&self) -> bool {
        self.trackers().any(|t| t.ownership().checkout.is_some())
    }

    pub(crate) fn accessible(&self) -> bool {
        self.trackers()
            .all(|t| t.ownership().checkout.is_none() && t.check_resident().is_ok())
    }

    pub(crate) fn check_access(&self) -> Result<()> {
        self.device().check_live()?;
        if !self.accessible() {
            return Err(Error::INVALID_CALL);
        }
        if let Some(tiles) = &self.tracking().tiles {
            tiles.pin()?;
        }
        Ok(())
    }

    pub(crate) fn checkout(&self, queue: &CommandQueue) -> Result<()> {
        self.check_queue(queue)?;
        self.check_access()?;
        if self
            .trackers()
            .any(|t| !t.can_transfer(ResourceState::COMMON))
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        self.set_checkout(Some(queue.lane_id()));
        Ok(())
    }

    fn set_checkout(&self, lane: Option<u64>) {
        for tracker in self.trackers() {
            let mut owner = tracker.ownership();
            owner.checkout = lane;
            tracker.transfer(owner, ResourceState::COMMON);
        }
    }

    fn can_return(&self, lane: u64) -> bool {
        self.trackers().all(|t| {
            t.ownership().checkout == Some(lane)
                && t.can_transfer(ResourceState::COMMON)
                && t.state() == ResourceState::COMMON
        })
    }

    /// A failed guest publication never gave the caller a usable checkout.
    /// Existing work on the destination lane predates this transfer.
    pub(crate) fn rollback_checkout(&self) {
        if let Some(lane) = self.tracking().ownership().checkout
            && self.can_return(lane)
        {
            self.set_checkout(None);
        }
    }

    pub(crate) fn return_underlying(
        &self,
        owner_queue: &CommandQueue,
        waits: &[(&Fence, u64)],
    ) -> Result<()> {
        self.check_queue(owner_queue)?;
        let lane = self
            .tracking()
            .ownership()
            .checkout
            .ok_or(Error::INVALID_CALL)?;
        // A queue wait can keep accepted command lists from acquiring their
        // resources yet. Keep the checkout live until those lists are submitted.
        if owner_queue.device().queues().pending_commands(lane) {
            return Err(Error::WAS_STILL_DRAWING);
        }
        if !self.can_return(lane) {
            return Err(Error::INVALID_CALL);
        }
        owner_queue.accept_return(waits, || self.set_checkout(None))
    }
}

impl Resource {
    /// Validate the whole incoming set before publishing its first lease.
    pub(crate) fn validate_aliases<'a>(resources: impl Iterator<Item = &'a Self>) -> Result<()> {
        let mut ranges = super::state::alias::AliasChanges::default();
        let mut planes = HashSet::new();
        for resource in resources {
            // A stand-alone mip and the whole texture can have different
            // wrapper keys but still transfer the same ownership tracker.
            if let Self::Texture(texture) = resource {
                let images = texture.planes();
                planes
                    .try_reserve(images.len())
                    .map_err(|_| Error::OUT_OF_MEMORY)?;
                if images.iter().any(|image| !planes.insert(Rc::as_ptr(image))) {
                    return Err(Error::INVALID_ARGUMENT);
                }
            }
            if let Some(placement) = &resource.tracking().placement {
                ranges.access(placement)?;
            }
        }
        Ok(())
    }

    pub(crate) fn validate_states(
        &self,
        input: ResourceState,
        output: ResourceState,
    ) -> Result<()> {
        self.check_access()?;
        if self
            .trackers()
            .any(|t| !t.can_transfer(input) || !t.allows(output))
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        Ok(())
    }

    pub(crate) fn validate_acquire(
        &self,
        domain: u64,
        input: ResourceState,
        output: ResourceState,
    ) -> Result<()> {
        self.validate_states(input, output)?;
        if self
            .trackers()
            .any(|t| t.ownership().acquired.is_some_and(|id| id != domain))
        {
            return Err(Error::INVALID_CALL);
        }
        Ok(())
    }

    // Returning an existing lease only publishes ownership at Flush, with
    // no new access to the backing. Eviction need not strand the lease.
    pub(crate) fn validate_release(&self, domain: u64, output: ResourceState) -> Result<()> {
        self.device().check_live()?;
        if self.trackers().any(|t| {
            let owner = t.ownership();
            owner.acquired != Some(domain) || owner.checkout.is_some() || !t.can_transfer(output)
        }) {
            return Err(Error::INVALID_CALL);
        }
        Ok(())
    }

    pub(crate) fn is_acquired_by(&self, domain: u64) -> bool {
        self.trackers()
            .all(|t| t.ownership().acquired == Some(domain))
    }

    // The translation layer preflights the complete batch before committing it.
    pub(crate) fn acquire(&self, domain: u64, input: ResourceState) {
        for tracking in self.trackers() {
            let mut owner = tracking.ownership();
            owner.acquired = Some(domain);
            tracking.transfer(owner, input);
        }
    }

    pub(crate) fn release(&self, domain: u64, output: ResourceState) {
        if self.is_acquired_by(domain) {
            for tracking in self.trackers() {
                tracking.transfer(Default::default(), output);
            }
        }
    }

    /// A retiring translation layer cannot leave a live swap-chain index checked out.
    pub(crate) fn cancel_checkout(&self) {
        for tracking in self.trackers() {
            tracking.cancel_checkout();
        }
    }
}
