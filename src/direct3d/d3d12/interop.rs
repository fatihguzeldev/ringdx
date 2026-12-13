//! Resource identity and ownership shared with the translation layers.
use super::{
    Buffer, CommandQueue, Device, Error, Fence, HeapType, QueueType, ResourceState, Result,
    Texture,
    state::{Class, Tracking},
    texture::Color,
};
use crate::{
    dxgi,
    graphics::{Image, PixelFormat, modern::BufferMemory},
};
use std::rc::Rc;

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
        Ok(Texture {
            storage: None,
            color: Rc::new(Color {
                sample_pattern: Default::default(),
                device: self.owner(),
                planes: None,
                committed_heap_flags: 0,
                image,
                tracking: Tracking::new(
                    Class::Texture {
                        flags: 1,
                        multisampled: false,
                    },
                    ResourceState::COMMON,
                )?,
            }),
            lease: None,
        })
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

    pub(crate) fn state(&self) -> ResourceState {
        self.tracking().state()
    }
}

impl Texture {
    // Placed resources can inherit pixels without sharing ownership or barriers.
    pub(crate) fn placed_identity(&self) -> Option<usize> {
        self.color
            .tracking
            .placement
            .as_ref()
            .map(|_| Rc::as_ptr(&self.color) as usize)
    }

    pub(crate) fn interop_image(&self) -> &Image {
        &self.color.image
    }

    pub(crate) fn supports_shader_input(&self) -> bool {
        self.flags() & 8 == 0
    }

    pub(crate) fn direct_queue(&self) -> Option<&CommandQueue> {
        self.lease.as_ref()?.direct_queue()
    }
}

impl Buffer {
    pub(crate) fn interop_memory(&self) -> Result<&BufferMemory> {
        if self.heap_type() != HeapType::Default || self.is_placed() {
            return Err(Error::UNSUPPORTED);
        }
        Ok(self.memory())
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
        self.tracking().ownership().checkout.is_some()
    }

    pub(crate) fn accessible(&self) -> bool {
        !self.checked_out() && self.tracking().check_resident().is_ok()
    }

    pub(crate) fn check_access(&self) -> Result<()> {
        self.device().check_live()?;
        if !self.accessible() {
            return Err(Error::INVALID_CALL);
        }
        Ok(())
    }

    pub(crate) fn checkout(&self, queue: &CommandQueue) -> Result<()> {
        self.check_queue(queue)?;
        self.check_access()?;
        let tracking = self.tracking();
        if !tracking.can_transfer(ResourceState::COMMON) {
            return Err(Error::INVALID_ARGUMENT);
        }
        let mut owner = tracking.ownership();
        owner.checkout = Some(queue.lane_id());
        tracking.transfer(owner, ResourceState::COMMON);
        Ok(())
    }

    /// A failed guest publication never gave the caller a usable checkout.
    /// Existing work on the destination lane predates this transfer.
    pub(crate) fn rollback_checkout(&self) {
        let tracking = self.tracking();
        let mut owner = tracking.ownership();
        if owner.checkout.take().is_some()
            && tracking.can_transfer(ResourceState::COMMON)
            && tracking.state() == ResourceState::COMMON
        {
            tracking.transfer(owner, ResourceState::COMMON);
        }
    }

    pub(crate) fn return_underlying(
        &self,
        owner_queue: &CommandQueue,
        waits: &[(&Fence, u64)],
    ) -> Result<()> {
        self.check_queue(owner_queue)?;
        let tracking = self.tracking();
        let mut owner = tracking.ownership();
        let lane = owner.checkout.take().ok_or(Error::INVALID_CALL)?;
        // A queue wait can keep accepted command lists from acquiring their
        // resources yet. Keep the checkout live until those lists are submitted.
        if owner_queue.device().queues().pending_commands(lane) {
            return Err(Error::WAS_STILL_DRAWING);
        }
        if self.state() != ResourceState::COMMON || !tracking.can_transfer(ResourceState::COMMON) {
            return Err(Error::INVALID_CALL);
        }
        owner_queue.accept_return(waits, || tracking.transfer(owner, ResourceState::COMMON))
    }
}

impl Resource {
    /// Validate the whole incoming set before publishing its first lease.
    pub(crate) fn validate_aliases<'a>(resources: impl Iterator<Item = &'a Self>) -> Result<()> {
        let mut ranges = super::state::alias::AliasChanges::default();
        for resource in resources {
            if let Some(placement) = &resource.tracking().placement {
                ranges.access(placement)?;
            }
        }
        Ok(())
    }

    pub(crate) fn validate_acquire(
        &self,
        domain: u64,
        input: ResourceState,
        output: ResourceState,
    ) -> Result<()> {
        self.check_access()?;
        let tracking = self.tracking();
        // A wrapper does not participate in D3D12 tile mapping submissions.
        // It cannot pin the pools backing an acquired sparse resource.
        if tracking.tiles.is_some() {
            return Err(Error::UNSUPPORTED);
        }
        if !tracking.can_transfer(input) || !tracking.allows(output) {
            return Err(Error::INVALID_ARGUMENT);
        }
        if tracking.ownership().acquired.is_some_and(|id| id != domain) {
            return Err(Error::INVALID_CALL);
        }
        Ok(())
    }

    // Returning an existing lease only publishes ownership at Flush, with
    // no new access to the backing. Eviction need not strand the lease.
    pub(crate) fn validate_release(&self, domain: u64, output: ResourceState) -> Result<()> {
        self.device().check_live()?;
        if !self.is_acquired_by(domain)
            || self.checked_out()
            || !self.tracking().can_transfer(output)
        {
            return Err(Error::INVALID_CALL);
        }
        Ok(())
    }

    pub(crate) fn is_acquired_by(&self, domain: u64) -> bool {
        self.tracking().ownership().acquired == Some(domain)
    }

    // The translation layer preflights the complete batch before committing it.
    pub(crate) fn acquire(&self, domain: u64, input: ResourceState) {
        let tracking = self.tracking();
        let mut owner = tracking.ownership();
        owner.acquired = Some(domain);
        tracking.transfer(owner, input);
    }

    pub(crate) fn release(&self, domain: u64, output: ResourceState) {
        if self.is_acquired_by(domain) {
            self.tracking().transfer(Default::default(), output);
        }
    }

    /// A retiring translation layer cannot leave a live swap-chain index checked out.
    pub(crate) fn cancel_checkout(&self) {
        self.tracking().cancel_checkout();
    }
}
