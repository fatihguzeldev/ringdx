use super::*;
use crate::graphics::{Image, PixelFormat};
use std::{
    collections::HashMap,
    rc::{Rc, Weak},
};

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct SharedToken(pub u64);
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SharedTextureDesc {
    pub width: u32,
    pub height: u32,
    pub format: PixelFormat,
    pub usage: Usage,
}
#[derive(Debug)]
pub(super) struct SharedBacking {
    pub(super) desc: SharedTextureDesc,
    pub(super) adapter: [u8; 16],
    creator: u64,
    pub(super) image: Image,
}

/// One host sharing namespace for the virtual adapter. Tokens hold no resource reference.
#[derive(Default)]
pub struct SharedResources {
    tokens: HashMap<SharedToken, Weak<SharedBacking>>,
}
impl SharedResources {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn export_texture(
        &mut self,
        device: &mut Device,
        desc: SharedTextureDesc,
    ) -> Result<(Texture, SharedToken)> {
        if device.version() == Version::D3d8
            || !matches!(
                desc.format,
                PixelFormat::Argb8888 | PixelFormat::Xrgb8888 | PixelFormat::Abgr8888
            )
            || desc.usage.0 & !(Usage::RENDER_TARGET | Usage::DYNAMIC) != 0
            || desc.usage.contains(Usage::DYNAMIC) && desc.usage.contains(Usage::RENDER_TARGET)
        {
            return Err(Error::INVALID_CALL);
        }
        device.factory().limits().check_extent(
            TextureKind::Texture2D,
            desc.width,
            desc.height,
            1,
        )?;
        let h = device.new_handle(Pool::Default)?;
        let backing = Rc::new(SharedBacking {
            desc,
            adapter: device
                .factory()
                .adapter_guid(device.creation_parameters().adapter)?,
            creator: device.process_id(),
            image: Image::gpu_surface(desc.width, desc.height, desc.format)?,
        });
        let token = SharedToken(new_id()?);
        if self.tokens.len() == self.tokens.capacity() {
            self.tokens.retain(|_, v| v.strong_count() != 0)
        }
        self.tokens
            .try_reserve(1)
            .map_err(|_| Error::OUT_OF_MEMORY)?;
        self.tokens.insert(token, Rc::downgrade(&backing));
        Ok((Self::view(h, device.process_id(), backing), token))
    }
    pub fn open_texture(
        &self,
        device: &mut Device,
        token: SharedToken,
        desc: SharedTextureDesc,
    ) -> Result<Texture> {
        if device.version() == Version::D3d8 {
            return Err(Error::INVALID_CALL);
        }
        let backing = self.lookup(
            token,
            device
                .factory()
                .adapter_guid(device.creation_parameters().adapter)?,
        )?;
        if backing.desc != desc {
            return Err(Error::INVALID_CALL);
        }
        Ok(Self::view(
            device.new_handle(Pool::Default)?,
            device.process_id(),
            backing,
        ))
    }
    pub(super) fn lookup(
        &self,
        token: SharedToken,
        adapter: [u8; 16],
    ) -> Result<Rc<SharedBacking>> {
        self.tokens
            .get(&token)
            .and_then(Weak::upgrade)
            .filter(|b| b.adapter == adapter)
            .ok_or(Error::INVALID_CALL)
    }
    fn view(h: resources::Handle, process: u64, b: Rc<SharedBacking>) -> Texture {
        let usage = b.desc.usage;
        let surface = Surface {
            handle: h.reference(false),
            image: b.image.clone(),
            kind: SurfaceKind::Texture,
            usage,
            lockable: process == b.creator && usage.contains(Usage::DYNAMIC),
            shared: Some(b),
        };
        Texture {
            handle: h.reference(true),
            kind: TextureKind::Texture2D,
            usage,
            levels: Rc::from([vec![surface]]),
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn tokens_follow_resource_objects_across_clients_and_outlive_neither() {
        let make = |p| {
            Factory::new(Version::D3d9Ex)
                .create_device(
                    1,
                    p,
                    PresentationParameters::windowed(2, 2, PixelFormat::Argb8888),
                )
                .unwrap()
        };
        let (mut a, mut b) = (make(1), make(2));
        let desc = SharedTextureDesc {
            width: 2,
            height: 2,
            format: PixelFormat::Argb8888,
            usage: Usage(Usage::DYNAMIC),
        };
        let mut registry = SharedResources::new();
        let (texture, id) = registry.export_texture(&mut a, desc).unwrap();
        let owner = texture.surface(0, 0).unwrap();
        let mut lock = owner.lock(None, LockFlags(0)).unwrap();
        lock.bytes_mut().unwrap().fill(0xa5);
        lock.unlock().unwrap();
        let alias = registry.open_texture(&mut b, id, desc).unwrap();
        assert!(
            registry
                .open_texture(&mut b, id, SharedTextureDesc { width: 3, ..desc })
                .is_err()
        );
        let imported = alias.surface(0, 0).unwrap();
        assert!(imported.lock(None, LockFlags(0)).is_err());
        let submitted = imported.image().clone();
        assert_eq!(submitted.id(), owner.image().id());
        drop((texture, owner, alias));
        assert!(registry.open_texture(&mut b, id, desc).is_ok());
        drop(imported);
        assert!(registry.open_texture(&mut b, id, desc).is_err());
        assert!(
            submitted
                .try_read(|v| v.iter().all(|&b| b == 0xa5))
                .unwrap()
        );
    }
}
