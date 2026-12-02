use super::*;
use crate::graphics::{DeviceLoss, Image, PixelFormat};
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
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SharedTextureCreate {
    pub kind: TextureKind,
    pub width: u32,
    pub height: u32,
    pub depth: u32,
    pub levels: u32,
    pub format: PixelFormat,
    pub usage: Usage,
}
impl From<SharedTextureDesc> for SharedTextureCreate {
    fn from(d: SharedTextureDesc) -> Self {
        Self {
            kind: TextureKind::Texture2D,
            width: d.width,
            height: d.height,
            depth: 1,
            levels: 1,
            format: d.format,
            usage: d.usage,
        }
    }
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct BufferCreate {
    pub kind: BufferKind,
    pub bytes: usize,
    pub usage: Usage,
    pub fvf: u32,
    pub pool: Pool,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SurfaceCreate {
    pub width: u32,
    pub height: u32,
    pub format: PixelFormat,
    pub kind: SurfaceKind,
    pub pool: Pool,
    pub samples: u32,
    pub quality: u32,
    pub lockable: bool,
    pub discard: bool,
    pub usage: Usage,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Desc {
    Mono {
        width: u32,
        height: u32,
        texture: bool,
        text_api: bool,
        extended: bool,
    },
    Texture(SharedTextureCreate),
    Buffer(BufferCreate),
    Surface {
        options: SurfaceCreate,
        extended: bool,
    },
}
enum Storage {
    Mono(mono::SharedMono),
    Texture(Vec<Vec<Image>>),
    Surface(Image),
    Buffer(Rc<resources::BufferData>),
}
pub(super) struct SharedBacking {
    pub(super) priority: std::cell::Cell<u32>,
    desc: Desc,
    adapter: [u8; 16],
    backend: Option<DeviceLoss>,
    creator: u64,
    storage: Storage,
}
impl SharedBacking {
    pub(super) fn backend(&self) -> Option<&DeviceLoss> {
        self.backend.as_ref()
    }

    pub(super) fn interop_image(&self) -> Result<Image> {
        if let (Desc::Texture(d), Storage::Texture(levels)) = (&self.desc, &self.storage)
            && d.kind == TextureKind::Texture2D
            && levels.len() == 1
            && d.usage.0 == Usage::RENDER_TARGET
            && d.format == PixelFormat::Abgr8888
        {
            return Ok(levels[0][0].clone());
        }
        Err(Error::NOT_AVAILABLE)
    }
}

/// Submitted GPU work retains allocations; only exposed resource objects keep a token open.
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
        let mut value = 0;
        let view = device.create_shared_texture(self, desc.into(), Some(&mut value))?;
        Ok((view, SharedToken(value)))
    }
    pub fn open_texture(
        &self,
        device: &mut Device,
        token: SharedToken,
        desc: SharedTextureDesc,
    ) -> Result<Texture> {
        self.texture_view(device, token, desc.into())
    }
    fn texture_view(
        &self,
        device: &mut Device,
        token: SharedToken,
        d: SharedTextureCreate,
    ) -> Result<Texture> {
        device.check_texture(
            d.kind,
            [d.width, d.height, d.depth],
            d.format,
            d.usage,
            Pool::Default,
        )?;
        let (h, b) = self.open(device, token, Desc::Texture(d))?;
        let Storage::Texture(images) = &b.storage else {
            return Err(Error::INVALID_CALL);
        };
        let levels = images
            .iter()
            .map(|level| {
                level
                    .iter()
                    .map(|image| Surface {
                        discardable: false,
                        dirty: Default::default(),
                        parent: None,
                        handle: h.reference(false),
                        image: image.clone(),
                        kind: SurfaceKind::Texture,
                        usage: d.usage,
                        lockable: d.usage.contains(Usage::DYNAMIC),
                    })
                    .collect()
            })
            .collect::<Vec<_>>();
        Ok(Texture {
            handle: h.reference(true),
            kind: d.kind,
            usage: d.usage,
            levels: levels.into(),
        })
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
    fn publish(
        &mut self,
        device: &Device,
        desc: Desc,
        storage: Storage,
        life: &resources::Life,
    ) -> Result<SharedToken> {
        let b = Rc::new(SharedBacking {
            priority: std::cell::Cell::new(life.priority.get()),
            desc,
            storage,
            adapter: device
                .factory()
                .adapter_guid(device.creation_parameters().adapter)?,
            backend: device.backend_loss().cloned(),
            creator: device.process_id(),
        });
        if self.tokens.len() == self.tokens.capacity() {
            self.tokens.retain(|_, v| v.strong_count() != 0);
        }
        self.tokens
            .try_reserve(1)
            .map_err(|_| Error::OUT_OF_MEMORY)?;
        let token = SharedToken(new_id()?);
        self.tokens.insert(token, Rc::downgrade(&b));
        life.shared.set(b).map_err(|_| Error::INVALID_CALL)?;
        Ok(token)
    }
    fn open(
        &self,
        device: &mut Device,
        token: SharedToken,
        desc: Desc,
    ) -> Result<(resources::Handle, Rc<SharedBacking>)> {
        if device.version() == Version::D3d8 {
            return Err(Error::INVALID_CALL);
        }
        let b = self.lookup(
            token,
            device
                .factory()
                .adapter_guid(device.creation_parameters().adapter)?,
        )?;
        let same_backend = match (b.backend(), device.backend_loss()) {
            (Some(owner), Some(reader)) => owner.same_device(reader),
            (None, None) => true,
            _ => false,
        };
        if b.desc != desc || !same_backend {
            return Err(Error::INVALID_CALL);
        }
        let h = device.new_handle(Pool::Default)?;
        h.life.can_lock.set(b.creator == device.process_id());
        h.life
            .shared
            .set(b.clone())
            .map_err(|_| Error::INVALID_CALL)?;
        Ok((h, b))
    }
}
impl Device {
    #[allow(clippy::too_many_arguments)]
    pub fn create_mono_with_handle(
        &mut self,
        registry: &mut SharedResources,
        width: u32,
        height: u32,
        pool: Pool,
        text_api: bool,
        texture: bool,
        extended: bool,
        handle: Option<&mut u64>,
    ) -> Result<mono::MonoSurface> {
        if self.version() != Version::D3d9Ex || handle.is_some() && pool != Pool::Default {
            return Err(Error::INVALID_CALL);
        }
        let desc = Desc::Mono {
            width,
            height,
            texture,
            text_api,
            extended,
        };
        if let Some(token) = handle.as_deref()
            && *token != 0
        {
            self.factory().check_device_format(
                self.creation.adapter,
                self.creation.device_type,
                self.factory().display_mode(self.creation.adapter)?.format,
                Usage(if text_api { Usage::TEXT_API } else { 0 }),
                if texture { 3 } else { 1 },
                118,
            )?;
            let (h, backing) = registry.open(self, SharedToken(*token), desc)?;
            let Storage::Mono(shared) = &backing.storage else {
                return Err(Error::INVALID_CALL);
            };
            return Ok(shared.open(h, width, height, texture));
        }
        let m = self.create_mono_surface(width, height, pool, text_api, texture)?;
        if let Some(handle) = handle {
            *handle = registry
                .publish(self, desc, Storage::Mono(m.shared()), m.backing.life())?
                .0;
        }
        Ok(m)
    }
    pub fn create_shared_texture(
        &mut self,
        registry: &mut SharedResources,
        mut d: SharedTextureCreate,
        handle: Option<&mut u64>,
    ) -> Result<Texture> {
        self.factory()
            .limits()
            .check_extent(d.kind, d.width, d.height, d.depth)?;
        if d.levels == 0 {
            d.levels = d.width.max(d.height).max(d.depth).ilog2() + 1;
        }
        if handle.is_some() && self.version() == Version::D3d8 {
            return Err(Error::INVALID_CALL);
        }
        if let Some(token) = handle.as_deref()
            && *token != 0
        {
            return registry.texture_view(self, SharedToken(*token), d);
        }
        let t = self.create_texture(
            d.kind,
            d.width,
            d.height,
            d.depth,
            d.levels,
            d.format,
            d.usage,
            Pool::Default,
        )?;
        if let Some(handle) = handle {
            let images = t
                .levels
                .iter()
                .map(|l| l.iter().map(|s| s.image.clone()).collect())
                .collect();
            *handle = registry
                .publish(self, Desc::Texture(d), Storage::Texture(images), t.life())?
                .0;
        }
        Ok(t)
    }
    pub fn create_buffer_with_handle(
        &mut self,
        registry: &mut SharedResources,
        d: BufferCreate,
        handle: Option<&mut u64>,
    ) -> Result<Buffer> {
        if d.kind != BufferKind::Vertex && d.fvf != 0
            || handle.is_some() && (self.version() == Version::D3d8 || d.pool != Pool::Default)
        {
            return Err(Error::INVALID_CALL);
        }
        if let Some(token) = handle.as_deref()
            && *token != 0
        {
            self.check_buffer(d.kind, d.bytes, d.usage, d.pool)?;
            let (h, b) = registry.open(self, SharedToken(*token), Desc::Buffer(d))?;
            let Storage::Buffer(data) = &b.storage else {
                return Err(Error::INVALID_CALL);
            };
            return Ok(Buffer {
                handle: h.reference(true),
                data: data.clone(),
            });
        }
        let b = if d.kind == BufferKind::Vertex {
            self.create_vertex_buffer(d.bytes, d.usage, d.fvf, d.pool)?
        } else {
            self.create_buffer(d.kind, d.bytes, d.usage, d.pool)?
        };
        if let Some(handle) = handle {
            *handle = registry
                .publish(
                    self,
                    Desc::Buffer(d),
                    Storage::Buffer(b.data.clone()),
                    b.life(),
                )?
                .0;
        }
        Ok(b)
    }
    pub fn create_surface_with_handle(
        &mut self,
        registry: &mut SharedResources,
        d: SurfaceCreate,
        extended: bool,
        handle: Option<&mut u64>,
    ) -> Result<Surface> {
        if extended && self.version() != Version::D3d9Ex
            || handle.is_some() && (self.version() == Version::D3d8 || d.pool != Pool::Default)
            || !extended && d.usage.0 != 0
            || d.usage.0 & !(0x3800 | 0x00800000) != 0
            || d.kind == SurfaceKind::Texture
            || d.discard && d.kind != SurfaceKind::Depth
            || d.quality != 0
            || d.kind == SurfaceKind::Depth && d.lockable
            || d.samples != 0 && (d.kind == SurfaceKind::Plain || handle.is_some() || d.lockable)
        {
            return Err(Error::INVALID_CALL);
        }
        if d.usage.0 & 0x3800 != 0 {
            return Err(Error::NOT_AVAILABLE);
        }
        self.factory()
            .limits()
            .check_extent(TextureKind::Texture2D, d.width, d.height, 1)?;
        let desc = Desc::Surface {
            options: d,
            extended,
        };
        let usage = Usage(match d.kind {
            SurfaceKind::Depth => Usage::DEPTH_STENCIL,
            SurfaceKind::RenderTarget => Usage::RENDER_TARGET,
            _ => 0,
        });
        if let Some(token) = handle.as_deref()
            && *token != 0
        {
            let (h, b) = registry.open(self, SharedToken(*token), desc)?;
            let Storage::Surface(image) = &b.storage else {
                return Err(Error::INVALID_CALL);
            };
            return Ok(Surface {
                discardable: d.discard,
                dirty: Default::default(),
                parent: None,
                handle: h.reference(true),
                image: image.clone(),
                kind: d.kind,
                usage: Usage(usage.0 | d.usage.0),
                lockable: d.lockable || d.kind == SurfaceKind::Plain,
            });
        }
        let mut s = self.create_surface_image(d)?;
        s.usage.0 |= d.usage.0;
        s.discardable = d.discard;
        if let Some(handle) = handle {
            *handle = registry
                .publish(self, desc, Storage::Surface(s.image.clone()), s.life())?
                .0;
        }
        Ok(s)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn imports_obey_the_receiving_devices_limits_and_api_version() {
        let p = PresentationParameters::windowed(2, 2, PixelFormat::Argb8888);
        let mut creator = Factory::new(Version::D3d9Ex)
            .create_device(1, 1, p)
            .unwrap();
        let mut restricted = Factory::with_limits(
            SdkProfile::D3d9,
            Default::default(),
            DeviceLimits {
                texture_2d: 2,
                ..Default::default()
            },
        )
        .create_device(1, 2, p)
        .unwrap();
        let mut registry = SharedResources::new();
        let desc = SharedTextureDesc {
            width: 4,
            height: 4,
            format: PixelFormat::Argb8888,
            usage: Usage(0),
        };
        let (_surface, token) = registry.export_texture(&mut creator, desc).unwrap();
        assert!(matches!(
            registry.open_texture(&mut restricted, token, desc),
            Err(Error::NOT_AVAILABLE)
        ));
        let mut token = 0;
        let desc = BufferCreate {
            kind: BufferKind::Vertex,
            bytes: 8,
            usage: Usage(Usage::TEXT_API),
            fvf: 0,
            pool: Pool::Default,
        };
        let _buffer = creator
            .create_buffer_with_handle(&mut registry, desc, Some(&mut token))
            .unwrap();
        assert!(matches!(
            restricted.create_buffer_with_handle(&mut registry, desc, Some(&mut token)),
            Err(Error::INVALID_CALL)
        ));
    }
    #[test]
    fn shared_mono_views_reuse_sampled_pixels_until_the_packed_bits_change() {
        let factory = Factory::new(Version::D3d9Ex);
        let p = PresentationParameters::windowed(2, 2, PixelFormat::Argb8888);
        let mut a = factory.create_device(1, 1, p).unwrap();
        let mut b = factory.create_device(1, 2, p).unwrap();
        let mut registry = SharedResources::new();
        let mut token = 0;
        let mut open = |d: &mut Device| {
            d.create_mono_with_handle(
                &mut registry,
                9,
                1,
                Pool::Default,
                false,
                true,
                false,
                Some(&mut token),
            )
            .unwrap()
        };
        let owned = open(&mut a);
        let imported = open(&mut b);
        assert!(imported.lock(LockFlags(0)).is_err());
        let old = a.resolve_mono_texture(&owned, false).unwrap();
        assert_eq!(
            old.id(),
            b.resolve_mono_texture(&imported, false).unwrap().id()
        );
        b.color_fill_mono(&imported, None, true).unwrap();
        let new = b.resolve_mono_texture(&imported, false).unwrap();
        assert_ne!(old.id(), new.id());
        assert_eq!(
            new.id(),
            a.resolve_mono_texture(&owned, false).unwrap().id()
        );
        assert!(new.try_read(|v| v[..36].iter().all(|&p| p == 255)).unwrap());
        assert!(old.try_read(|v| v[..36].iter().all(|&p| p == 0)).unwrap());
    }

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
    #[test]
    fn sharing_keeps_the_creation_family_and_creator_lock_rights() {
        let make = |process| {
            Factory::new(Version::D3d9Ex)
                .create_device(
                    1,
                    process,
                    PresentationParameters::windowed(2, 2, PixelFormat::Argb8888),
                )
                .unwrap()
        };
        let (mut a, mut b) = (make(3), make(4));
        let mut registry = SharedResources::new();
        let mut token = 0;
        let d = BufferCreate {
            kind: BufferKind::Index16,
            bytes: 4,
            usage: Usage(Usage::DYNAMIC),
            fvf: 0,
            pool: Pool::Default,
        };
        let buffer = a
            .create_buffer_with_handle(&mut registry, d, Some(&mut token))
            .unwrap();
        let alias = b
            .create_buffer_with_handle(&mut registry, d, Some(&mut token))
            .unwrap();
        assert!(alias.lock(0, 0, LockFlags(0)).is_err());
        let mut lock = buffer.lock(0, 0, LockFlags(0)).unwrap();
        lock.bytes_mut().unwrap().copy_from_slice(&[1, 2, 3, 4]);
        lock.unlock().unwrap();
        assert_eq!(&*alias.snapshot().unwrap(), &[1, 2, 3, 4]);
        let surface = SurfaceCreate {
            width: 2,
            height: 2,
            format: PixelFormat::Argb8888,
            kind: SurfaceKind::RenderTarget,
            pool: Pool::Default,
            samples: 0,
            quality: 0,
            lockable: false,
            discard: false,
            usage: Usage(0),
        };
        assert!(
            b.create_surface_with_handle(&mut registry, surface, true, Some(&mut token))
                .is_err()
        );
        token = 0;
        let rt = a
            .create_surface_with_handle(&mut registry, surface, true, Some(&mut token))
            .unwrap();
        assert!(
            b.create_surface_with_handle(&mut registry, surface, false, Some(&mut token))
                .is_err()
        );
        let rt2 = b
            .create_surface_with_handle(&mut registry, surface, true, Some(&mut token))
            .unwrap();
        assert_eq!(rt.id(), rt2.id());
        token = 0;
        let cube = SharedTextureCreate {
            kind: TextureKind::Cube,
            width: 4,
            height: 4,
            depth: 1,
            levels: 0,
            format: PixelFormat::Argb8888,
            usage: Usage(Usage::DYNAMIC),
        };
        let t = a
            .create_shared_texture(&mut registry, cube, Some(&mut token))
            .unwrap();
        let t2 = b
            .create_shared_texture(&mut registry, cube, Some(&mut token))
            .unwrap();
        assert_eq!(
            t.surface(2, 5).unwrap().id(),
            t2.surface(2, 5).unwrap().id()
        );
    }
}
