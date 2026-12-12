//! Resource identity and ownership shared with the translation layers.
use super::{
    Buffer, Device, Error, ResourceState, Result, Texture,
    state::{Class, Tracking},
    texture::Color,
};
use crate::{
    dxgi,
    graphics::{Image, PixelFormat},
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
            color: Rc::new(Color {
                device: self.owner(),
                image,
                tracking: Tracking::new(Class::Color, ResourceState::COMMON)?,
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

use super::{CommandQueue, Fence, QueueType};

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

    pub(crate) fn check_access(&self) -> Result<()> {
        self.device().check_live()?;
        if self.checked_out() {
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

    pub(crate) fn return_underlying(
        &self,
        owner_queue: &CommandQueue,
        waits: &[(&Fence, u64)],
    ) -> Result<()> {
        self.check_queue(owner_queue)?;
        let tracking = self.tracking();
        if !self.checked_out()
            || self.state() != ResourceState::COMMON
            || !tracking.can_transfer(ResourceState::COMMON)
        {
            return Err(Error::INVALID_CALL);
        }
        let mut owner = tracking.ownership();
        owner.checkout = None;
        owner_queue.accept_return(waits, || tracking.transfer(owner, ResourceState::COMMON))
    }
}
