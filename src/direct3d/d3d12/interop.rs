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
