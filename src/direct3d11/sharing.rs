use super::{
    DepthTextureFormat, Device, Error, Image, Result, SamplePattern, Texture2D, Texture2DDesc,
    TextureStorage, TextureUsage,
};
use crate::{
    direct3d::programmed::{SharedToken, new_shared_token},
    graphics::{DeviceLoss, modern::TextureDimension},
};
use std::{
    cell::RefCell,
    collections::HashMap,
    rc::{Rc, Weak},
};

#[derive(Clone, Default)]
pub struct SharedTextures(Rc<RefCell<HashMap<SharedToken, Weak<SharedTexture>>>>);

pub(super) struct SharedTexture {
    pub(super) desc: Texture2DDesc,
    pub(super) image: Image,
    pub(super) family: Option<super::texture::ColorFamily>,
    pub(super) depth: Option<DepthTextureFormat>,
    pub(super) sample_pattern: SamplePattern,
    token: SharedToken,
    adapter: u64,
    backend: Option<DeviceLoss>,
}

impl SharedTextures {
    pub fn export(&self, texture: &mut Texture2D) -> Result<()> {
        self.check_or_export(texture, true)
    }

    pub(super) fn validate_export(&self, texture: &mut Texture2D) -> Result<()> {
        self.check_or_export(texture, false)
    }

    #[cfg(test)]
    pub(super) fn registered_handles(&self) -> usize {
        self.0.borrow().len()
    }

    fn check_or_export(&self, texture: &mut Texture2D, export: bool) -> Result<()> {
        let device = texture.device.dxgi_device();
        device.check_live()?;
        if texture.dimension() != TextureDimension::D2 {
            return Err(Error::INVALID_ARGUMENT);
        }
        let depth = texture.typeless_depth_format();
        let TextureStorage::Owned(allocation) = &mut texture.storage else {
            return Err(Error::INVALID_ARGUMENT);
        };
        let allocation = Rc::get_mut(allocation).ok_or(Error::INVALID_ARGUMENT)?;
        if allocation.levels.len() != 1
            || allocation.levels[0].sample_count() != 1
            || allocation.desc.usage != TextureUsage::Default
            || allocation.shared.is_some()
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        if !export {
            return Ok(());
        }
        let mut registry = self.0.borrow_mut();
        if registry.len() == registry.capacity() {
            registry.retain(|_, entry| entry.strong_count() != 0);
        }
        registry.try_reserve(1).map_err(|_| Error::OUT_OF_MEMORY)?;
        let token = new_shared_token().map_err(|_| Error::OUT_OF_MEMORY)?;
        let shared = Rc::new(SharedTexture {
            desc: allocation.desc,
            image: allocation.levels[0].clone(),
            family: allocation.typeless_color,
            depth,
            sample_pattern: allocation.sample_pattern,
            token,
            adapter: device.adapter().desc().luid,
            backend: device.backend().cloned(),
        });
        registry.insert(token, Rc::downgrade(&shared));
        allocation.shared = Some(shared);
        Ok(())
    }

    pub fn open(&self, device: &Device, token: SharedToken) -> Result<Option<Texture2D>> {
        let Some(shared) = self.0.borrow().get(&token).and_then(Weak::upgrade) else {
            return Ok(None);
        };
        let dxgi = device.dxgi_device();
        if dxgi.adapter().desc().luid != shared.adapter {
            return Err(Error::INVALID_ARGUMENT);
        }
        dxgi.check_backend(shared.backend.as_ref())?;
        Ok(Some(device.adopt_shared_texture(shared)))
    }
}

impl Texture2D {
    pub fn shared_token(&self) -> Option<SharedToken> {
        match &self.storage {
            TextureStorage::Owned(allocation) => {
                allocation.shared.as_ref().map(|shared| shared.token)
            }
            TextureStorage::Shared(lease) => Some(lease.token()),
            TextureStorage::BackBuffer(_) => None,
        }
    }
}
