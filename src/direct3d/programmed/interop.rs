use super::{Result, SharedResources, SharedToken, sharing::SharedBacking};
use crate::graphics::{DeviceLoss, Image};
use std::rc::Rc;

pub(crate) struct SharedTextureLease {
    backing: Rc<SharedBacking>,
    image: Image,
    token: SharedToken,
}

impl SharedTextureLease {
    pub(crate) fn open(
        resources: &SharedResources,
        token: SharedToken,
        adapter: [u8; 16],
    ) -> Result<Self> {
        let backing = resources.lookup(token, adapter)?;
        let image = backing.interop_image()?;
        Ok(Self {
            backing,
            image,
            token,
        })
    }

    pub(crate) fn backend(&self) -> Option<&DeviceLoss> {
        self.backing.backend()
    }

    pub(crate) fn image(&self) -> &Image {
        &self.image
    }

    pub(crate) fn token(&self) -> SharedToken {
        self.token
    }
}
