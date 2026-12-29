use super::{
    DepthTextureFormat, Device, Error, FeatureLevel, Image, Result, SamplePattern, Texture2D,
    Texture2DDesc, TextureBind, TextureStorage, TextureUsage, context::ContextState,
    texture::clone_images,
};
use crate::{
    direct3d::programmed::{SharedToken, new_shared_token},
    dxgi::{self, KeyedOwner, KeyedState, KeyedWait},
    graphics::{DeviceLoss, Renderer, modern::TextureDimension},
};
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    future::Future,
    rc::{Rc, Weak},
};

mod nt;
pub use nt::{SharedResourceAccess, SharedResourceHandle};

pub(super) const RESTRICTED_CONTENT: u32 = 0x1000;
pub(super) const SHARED_RESOURCE_RESTRICTIONS: u32 = 0x2000 | 0x4000;

pub(super) const EXTENDED_SHARED_TEXTURE_FORMATS: &[u32] = &[
    1, 2, 3, 4, 9, 10, 11, 12, 13, 14, 24, 25, 27, 28, 29, 30, 31, 32, 39, 41, 42, 43, 53, 54, 56,
    57, 58, 59, 60, 61, 62, 63, 64, 65, 87, 88, 90, 91, 92, 93, 100, 101, 102, 103, 104, 105, 107,
    108, 109, 110,
];

pub(super) fn shareable_dxgi_format(format: u32) -> bool {
    // The FL11.1 format table additionally admits these formats on eligible Texture2Ds.
    EXTENDED_SHARED_TEXTURE_FORMATS.contains(&format)
        || matches!(format, 23 | 40 | 49 | 55 | 70..=78 | 89 | 106)
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum ShareKind {
    Legacy,
    Keyed,
    Nt,
}

#[derive(Clone, Copy)]
pub(super) struct ShareRestrictions {
    owner: u64,
    flags: u32,
}

impl ShareRestrictions {
    pub(super) fn from_misc(owner: u64, misc: u32) -> Option<Self> {
        let flags = misc & SHARED_RESOURCE_RESTRICTIONS;
        (flags != 0).then_some(Self { owner, flags })
    }
}

#[derive(Clone, Default)]
pub struct SharedTextures {
    legacy: Rc<RefCell<HashMap<SharedToken, SharedHandle>>>,
    named: nt::Namespace,
    pub(crate) offers: Rc<super::offering::Offers>,
}

struct SharedHandle {
    backing: Weak<SharedTexture>,
    read_only: bool,
}

pub(super) struct SharedTexture {
    pub(super) desc: Texture2DDesc,
    pub(super) images: Vec<Image>,
    pub(super) dimension: TextureDimension,
    pub(super) layers: u32,
    pub(super) family: Option<super::texture::ColorFamily>,
    pub(super) depth: Option<DepthTextureFormat>,
    pub(super) sample_pattern: SamplePattern,
    pub(super) generate_mips: Option<bool>,
    pub(super) resource_clamp: bool,
    pub(super) layout: super::texture::TextureLayout,
    pub(super) gdi_compatible: bool,
    pub(super) keyed: Option<Rc<KeyedState>>,
    adapter: dxgi::Adapter,
    backend: Option<DeviceLoss>,
    nt_exported: Option<Cell<bool>>,
    restrictions: Option<ShareRestrictions>,
}

impl SharedTexture {
    fn check_process(&self, process: Option<u64>) -> Result<()> {
        if self.restrictions.is_some_and(|r| process != Some(r.owner)) {
            return Err(Error(0x8007_0005));
        }
        Ok(())
    }
}

impl SharedTextures {
    pub fn export(&self, texture: &mut Texture2D) -> Result<()> {
        self.check_or_export(texture, ShareKind::Legacy, None, true)
    }

    pub fn export_keyed(&self, texture: &mut Texture2D) -> Result<()> {
        self.check_or_export(texture, ShareKind::Keyed, None, true)
    }

    pub fn enable_nt_sharing(&self, texture: &mut Texture2D) -> Result<()> {
        self.check_or_export(texture, ShareKind::Nt, None, true)
    }

    #[cfg(test)]
    pub(super) fn registered_handles(&self) -> usize {
        self.legacy.borrow().len()
    }

    pub(super) fn check_or_export(
        &self,
        texture: &mut Texture2D,
        kind: ShareKind,
        restrictions: Option<ShareRestrictions>,
        export: bool,
    ) -> Result<()> {
        let device = texture.device.dxgi_device();
        device.check_live()?;
        let keyed = kind != ShareKind::Legacy;
        let nt = kind == ShareKind::Nt;
        let level = texture.device.feature_level();
        let extended = nt || texture.device.supports_extended_resource_sharing();
        let dimension = texture.dimension();
        let layers = texture.array_size();
        if dimension != TextureDimension::D2
            && !(extended && dimension == TextureDimension::D2Array)
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        let depth = texture.typeless_depth_format();
        let TextureStorage::Owned(allocation) = &mut texture.storage else {
            return Err(Error::INVALID_ARGUMENT);
        };
        let allocation = Rc::get_mut(allocation).ok_or(Error::INVALID_ARGUMENT)?;
        let format = depth
            .map(|format| format as u32)
            .or_else(|| allocation.typeless_color.map(|family| family.id))
            .or_else(|| {
                super::queries::TEXTURE_FORMATS
                    .iter()
                    .find_map(|&(raw, format)| (format == allocation.desc.format).then_some(raw))
            })
            .ok_or(Error::INVALID_ARGUMENT)?;
        if !shareable_dxgi_format(format)
            || level.is_some_and(|level| level <= FeatureLevel::Level9_3)
                && matches!(format, 28 | 29)
            || !extended
                && (allocation.desc.mip_levels != 1 || allocation.guest_generate_mips == Some(true))
            || allocation.levels[0].sample_count() != 1
            || allocation.desc.usage != TextureUsage::Default
            || allocation.desc.bind.contains(TextureBind::DEPTH_STENCIL)
            || matches!(
                depth,
                Some(DepthTextureFormat::R24G8Typeless | DepthTextureFormat::R32G8X24Typeless)
            )
            || allocation.guest_resource_clamp
            || allocation.default_cpu_access.is_some()
            || allocation.shared.is_some()
            || keyed && allocation.gdi_compatible
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        if !export {
            return Ok(());
        }
        let mut registry = (!nt).then(|| self.legacy.borrow_mut());
        let token = if let Some(registry) = registry.as_mut() {
            if registry.len() == registry.capacity() {
                registry.retain(|_, entry| entry.backing.strong_count() != 0);
            }
            registry.try_reserve(1).map_err(|_| Error::OUT_OF_MEMORY)?;
            Some(new_shared_token().map_err(|_| Error::OUT_OF_MEMORY)?)
        } else {
            None
        };
        let shared = Rc::new(SharedTexture {
            desc: allocation.desc,
            images: clone_images(&allocation.levels)?,
            dimension,
            layers,
            family: allocation.typeless_color,
            depth,
            sample_pattern: allocation.sample_pattern,
            generate_mips: allocation.guest_generate_mips,
            resource_clamp: allocation.guest_resource_clamp,
            layout: allocation.layout,
            gdi_compatible: allocation.gdi_compatible,
            keyed: keyed.then(|| Rc::new(KeyedState::new(Some(device.loss().clone())))),
            adapter: device.adapter().clone(),
            backend: device.backend().cloned(),
            nt_exported: nt.then(Cell::default),
            restrictions,
        });
        if let Some(keyed) = &shared.keyed {
            texture.device.context_state().track_keyed(keyed)?;
        }
        if let Some((mut registry, token)) = registry.zip(token) {
            registry.insert(
                token,
                SharedHandle {
                    backing: Rc::downgrade(&shared),
                    read_only: false,
                },
            );
        }
        allocation.shared_handle = token;
        allocation.shared = Some(shared);
        Ok(())
    }

    pub fn export_read_only(&self, texture: &Texture2D) -> Result<SharedToken> {
        texture.device.dxgi_device().check_live()?;
        let token = texture.shared_token().ok_or(Error::INVALID_ARGUMENT)?;
        let mut registry = self.legacy.borrow_mut();
        let shared = registry
            .get(&token)
            .filter(|entry| !entry.read_only)
            .and_then(|entry| entry.backing.upgrade())
            .ok_or(Error::INVALID_ARGUMENT)?;
        if registry.len() == registry.capacity() {
            registry.retain(|_, entry| entry.backing.strong_count() != 0);
        }
        registry.try_reserve(1).map_err(|_| Error::OUT_OF_MEMORY)?;
        let token = new_shared_token().map_err(|_| Error::OUT_OF_MEMORY)?;
        registry.insert(
            token,
            SharedHandle {
                backing: Rc::downgrade(&shared),
                read_only: true,
            },
        );
        Ok(token)
    }

    pub fn open(&self, device: &Device, token: SharedToken) -> Result<Option<Texture2D>> {
        self.open_for_process(device, token, None)
    }

    pub(super) fn open_for_process(
        &self,
        device: &Device,
        token: SharedToken,
        process: Option<u64>,
    ) -> Result<Option<Texture2D>> {
        let Some((shared, read_only)) = self.legacy.borrow().get(&token).and_then(|entry| {
            entry
                .backing
                .upgrade()
                .map(|backing| (backing, entry.read_only))
        }) else {
            return Ok(None);
        };
        let dxgi = device.dxgi_device();
        if !dxgi.adapter().same_identity(&shared.adapter) {
            return Err(Error::INVALID_ARGUMENT);
        }
        dxgi.check_backend(shared.backend.as_ref())?;
        shared.check_process(process)?;
        if let Some(keyed) = &shared.keyed {
            device.context_state().track_keyed(keyed)?;
        }
        let access = if read_only {
            SharedResourceAccess::READ
        } else {
            SharedResourceAccess::READ_WRITE
        };
        device
            .adopt_shared_texture(shared, Some(token), access)
            .map(Some)
    }
}

impl Texture2D {
    pub(super) fn shared_restriction_flags(&self) -> u32 {
        match &self.storage {
            TextureStorage::Owned(allocation) => allocation
                .shared
                .as_ref()
                .and_then(|share| share.restrictions)
                .map_or(0, |restrictions| restrictions.flags),
            _ => 0,
        }
    }

    pub fn shares_nt_backing(&self) -> bool {
        matches!(&self.storage, TextureStorage::Owned(allocation)
            if allocation.shared.as_ref().is_some_and(|shared| shared.nt_exported.is_some()))
    }

    pub fn shared_token(&self) -> Option<SharedToken> {
        match &self.storage {
            TextureStorage::Owned(allocation) => allocation.shared_handle,
            TextureStorage::Shared(lease) => Some(lease.token()),
            TextureStorage::BackBuffer(_) => None,
        }
    }

    pub fn keyed_mutex(&self) -> Option<KeyedMutex> {
        let TextureStorage::Owned(allocation) = &self.storage else {
            return None;
        };
        Some(KeyedMutex {
            texture: self.clone(),
            state: allocation.keyed_state()?.clone(),
        })
    }

    pub fn is_shared_read_only(&self) -> bool {
        matches!(&self.storage, TextureStorage::Owned(owned) if !owned.shared_access.writable())
    }

    pub(crate) fn check_keyed_access(&self, writing: bool) -> Result<()> {
        self.storage
            .check_keyed_access(self.device.context_state(), writing)
    }
}

impl TextureStorage {
    pub(super) fn keyed_state(&self) -> Option<&Rc<KeyedState>> {
        match self {
            Self::Owned(allocation) => allocation.keyed_state(),
            _ => None,
        }
    }

    pub(super) fn check_keyed_access(&self, context: &ContextState, writing: bool) -> Result<()> {
        if let Self::Owned(allocation) = self {
            allocation.check_keyed_access(context, writing)?;
        }
        Ok(())
    }
}

impl super::texture::Allocation {
    pub(super) fn keyed_state(&self) -> Option<&Rc<KeyedState>> {
        self.shared
            .as_ref()
            .and_then(|s| s.keyed.as_ref())
            .or_else(|| self.on12.get()?.keyed.as_ref())
    }

    pub(super) fn check_keyed_access(&self, context: &ContextState, writing: bool) -> Result<()> {
        if self.inaccessible() {
            return Err(Error::INVALID_CALL);
        }
        if writing && !self.shared_access.writable() || !writing && !self.shared_access.readable() {
            return Err(Error(0x8007_0005));
        }
        if let Some(keyed) = self.keyed_state()
            && !keyed.allows(context)
        {
            return Err(Error::INVALID_CALL);
        }
        Ok(())
    }
}

#[derive(Clone)]
pub struct KeyedMutex {
    texture: Texture2D,
    state: Rc<KeyedState>,
}

pub struct PendingKeyedAcquire {
    wait: KeyedWait,
    mutex: KeyedMutex,
    key: u64,
}

impl PendingKeyedAcquire {
    pub fn with_deadline(self, deadline: impl Future<Output = ()> + 'static) -> Self {
        self.wait.arm_deadline(deadline);
        self
    }

    pub async fn wait(self) -> dxgi::Result<()> {
        self.wait.wait().await?;
        self.mutex.claim(self.key)
    }
}

impl KeyedMutex {
    fn owner(&self) -> KeyedOwner {
        Rc::<ContextState>::downgrade(&self.texture.device.1)
    }

    pub fn try_acquire(&self, key: u64) -> dxgi::Result<()> {
        self.state.try_acquire(&self.owner(), key)?;
        self.claim(key)
    }

    fn wrapper(&self) -> Option<&super::on12::Wrapped> {
        let TextureStorage::Owned(a) = &self.texture.storage else {
            return None;
        };
        a.on12.get().map(Rc::as_ref)
    }

    fn claim(&self, key: u64) -> dxgi::Result<()> {
        if let Some(wrapper) = self.wrapper()
            && let Err(error) = wrapper.acquire_sync()
        {
            // No work was published. Restore the same key for the next waiter.
            self.state.release(&self.owner(), key, || Ok(()), || {})?;
            return Err(dxgi::Error(error.0));
        }
        Ok(())
    }

    pub fn begin_acquire(&self, key: u64) -> dxgi::Result<Option<PendingKeyedAcquire>> {
        if let Some(wait) = self.state.begin(&self.owner(), key)? {
            Ok(Some(PendingKeyedAcquire {
                wait,
                mutex: self.clone(),
                key,
            }))
        } else {
            self.claim(key)?;
            Ok(None)
        }
    }

    pub async fn acquire(
        &self,
        key: u64,
        deadline: impl Future<Output = ()> + 'static,
    ) -> dxgi::Result<()> {
        match self.begin_acquire(key)? {
            Some(wait) => wait.with_deadline(deadline).wait().await,
            None => Ok(()),
        }
    }

    pub fn release(&self, renderer: &mut impl Renderer, key: u64) -> dxgi::Result<()> {
        let device = &self.texture.device;
        self.state.release(
            &self.owner(),
            key,
            || {
                device.dxgi_device().check_renderer(renderer)?;
                if let Some(wrapper) = self.wrapper() {
                    wrapper.validate_release().map_err(|e| dxgi::Error(e.0))?;
                }
                device
                    .context_state()
                    .queue
                    .ready()
                    .map_err(|error| dxgi::Error(error.0))?;
                // Every alias uses this queue. The submit precedes all work from the next owner.
                renderer
                    .submit_pending()
                    .map_err(|error| device.dxgi_device().render_error(error))
            },
            || {
                if let Some(wrapper) = self.wrapper() {
                    wrapper.release_sync();
                }
                if let TextureStorage::Owned(allocation) = &self.texture.storage {
                    for image in &allocation.levels {
                        device.context_state().unbind_shared_image(image);
                    }
                }
            },
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        direct3d11::TextureData,
        graphics::{Clear, Draw, PixelFormat, RenderError},
    };

    #[derive(Default)]
    struct Backend {
        loss: DeviceLoss,
        submissions: usize,
        generated_mips: Vec<(u64, u64)>,
    }

    impl Renderer for Backend {
        fn device_loss(&self) -> Option<DeviceLoss> {
            Some(self.loss.clone())
        }

        fn draw(&mut self, _: Draw<'_>) -> std::result::Result<(), RenderError> {
            panic!("unexpected legacy draw")
        }

        fn clear(&mut self, clear: Clear<'_>) -> std::result::Result<(), RenderError> {
            let rgba = clear.color.unwrap();
            let pixel = [rgba[2], rgba[1], rgba[0], rgba[3]].map(|value| (value * 255.) as u8);
            clear
                .target
                .try_write(|bytes| bytes.copy_from_slice(&pixel))
                .map_err(|_| RenderError::InvalidCall)
        }

        fn generate_mip(
            &mut self,
            source: &Image,
            adjacent: Option<(&Image, f32)>,
            dest: &Image,
        ) -> std::result::Result<(), RenderError> {
            assert!(adjacent.is_none());
            self.generated_mips.push((source.id(), dest.id()));
            Ok(())
        }

        fn submit_pending(&mut self) -> std::result::Result<(), RenderError> {
            self.submissions += 1;
            Ok(())
        }
    }

    fn setup() -> (Backend, Device, Device, SharedTextures, Texture2D) {
        let backend = Backend::default();
        let factory = dxgi::Factory::new(vec![dxgi::AdapterDesc::new(1)]).unwrap();
        let adapter = factory.enum_adapter(0).unwrap();
        let a = Device::new(adapter.clone(), &backend);
        let b = Device::new(adapter, &backend);
        let registry = SharedTextures::default();
        let desc = Texture2DDesc {
            width: 1,
            height: 1,
            mip_levels: 1,
            format: PixelFormat::Argb8888,
            bind: TextureBind::RENDER_TARGET | TextureBind::SHADER_RESOURCE,
            usage: TextureUsage::Default,
        };
        let data = TextureData {
            bytes: &[0; 4],
            row_pitch: 4,
        };
        let mut texture = a.create_texture_2d(desc, Some(&[data])).unwrap();
        registry.export_keyed(&mut texture).unwrap();
        (backend, a, b, registry, texture)
    }

    #[test]
    fn legacy_handles_do_not_cross_sessions_with_the_same_adapter_and_backend() {
        let (backend, _, consumer, shares, texture) = setup();
        let token = texture.shared_token().unwrap();
        let foreign_factory = dxgi::Factory::new(vec![dxgi::AdapterDesc::new(1)]).unwrap();
        let foreign = Device::new(foreign_factory.enum_adapter(0).unwrap(), &backend);
        assert!(matches!(
            shares.open(&foreign, token),
            Err(Error::INVALID_ARGUMENT)
        ));
        let opened = shares.open(&consumer, token).unwrap().unwrap();
        assert_eq!(opened.image().id(), texture.image().id());
    }

    #[test]
    fn share_creation_distinguishes_eligible_compressed_formats() {
        use crate::graphics::CompressedFormat;

        let (_, creator, _, shares, _) = setup();
        for (format, expected) in [
            (CompressedFormat::Bc1Unorm, Ok(())),
            (CompressedFormat::Bc4Unorm, Err(Error::INVALID_ARGUMENT)),
            (CompressedFormat::Bc7Unorm, Err(Error::INVALID_ARGUMENT)),
        ] {
            let mut texture = creator
                .create_texture_2d(
                    Texture2DDesc {
                        width: 4,
                        height: 4,
                        mip_levels: 1,
                        format: PixelFormat::Compressed(format),
                        bind: TextureBind::SHADER_RESOURCE,
                        usage: TextureUsage::Default,
                    },
                    None,
                )
                .unwrap();
            assert_eq!(shares.enable_nt_sharing(&mut texture), expected);
            assert_eq!(texture.shares_nt_backing(), expected.is_ok());
        }
    }

    #[test]
    fn named_handles_keep_backing_after_resource_release_and_enforce_rights() {
        let (backend, creator, consumer, shares, legacy) = setup();
        let mut texture = creator.create_texture_2d(legacy.desc(), None).unwrap();
        shares.enable_nt_sharing(&mut texture).unwrap();
        let name: Vec<_> = "RingDX test image".encode_utf16().collect();
        let before = shares
            .prepare_resource_handle(&texture, SharedResourceAccess::READ, Some(&name), None)
            .unwrap();
        assert!(
            shares
                .open_resource_handle(&consumer, before.token())
                .is_err()
        );
        drop(before);
        let handle = shares
            .create_resource_handle(&texture, SharedResourceAccess::READ, Some(&name))
            .unwrap();
        let token = handle.token();
        let image = texture.image().id();
        assert!(texture.shared_token().is_none());
        assert!(
            shares
                .create_resource_handle(&texture, SharedResourceAccess::READ, None)
                .is_err()
        );
        assert!(matches!(
            shares.open_resource_by_name(&consumer, &name, SharedResourceAccess::WRITE),
            Err(Error(0x8007_0005))
        ));
        let wrong_registry = dxgi::Factory::new(vec![dxgi::AdapterDesc::new(1)]).unwrap();
        let foreign = Device::new(wrong_registry.enum_adapter(0).unwrap(), &backend);
        assert!(shares.open_resource_handle(&foreign, token).is_err());
        drop(texture);
        let a = shares.open_resource_handle(&consumer, token).unwrap();
        let b = shares
            .open_resource_by_name(&consumer, &name, SharedResourceAccess::READ)
            .unwrap();
        assert_eq!(a.image().id(), image);
        assert_eq!(b.image().id(), image);
        assert!(!a.same_object(&b));
        assert!(a.is_shared_read_only());
        drop(handle);
        assert!(shares.open_resource_handle(&consumer, token).is_err());
        assert!(
            shares
                .open_resource_by_name(&consumer, &name, SharedResourceAccess::READ)
                .is_err()
        );
        assert_eq!(a.image().id(), image);
    }

    #[test]
    fn named_mip_generation_requires_the_key_and_preserves_subresource_order() {
        let (mut backend, creator, consumer, shares, existing) = setup();
        let mut texture = creator
            .create_texture_2d_array(
                Texture2DDesc {
                    width: 2,
                    height: 2,
                    mip_levels: 2,
                    ..existing.desc()
                },
                2,
                None,
            )
            .unwrap();
        shares.enable_nt_sharing(&mut texture).unwrap();
        let name: Vec<_> = "Keyed Mips".encode_utf16().collect();
        let _handle = shares
            .create_resource_handle(&texture, SharedResourceAccess::READ_WRITE, Some(&name))
            .unwrap();
        let opened = shares
            .open_resource_by_name(&consumer, &name, SharedResourceAccess::READ_WRITE)
            .unwrap();
        let readonly = shares
            .open_resource_by_name(&consumer, &name, SharedResourceAccess::READ)
            .unwrap();
        let view = consumer.create_shader_resource_view(&opened, 0, 2).unwrap();
        let readonly_view = consumer
            .create_shader_resource_view(&readonly, 0, 2)
            .unwrap();
        let original_key = texture.keyed_mutex().unwrap();
        let key = opened.keyed_mutex().unwrap();
        let context = consumer.immediate_context();
        original_key.try_acquire(0).unwrap();
        assert_eq!(
            context.generate_mips(&mut backend, &view),
            Err(Error::INVALID_CALL)
        );
        assert!(backend.generated_mips.is_empty());

        original_key.release(&mut backend, 1).unwrap();
        key.try_acquire(1).unwrap();
        context.generate_mips(&mut backend, &readonly_view).unwrap();
        assert!(backend.generated_mips.is_empty());
        context.generate_mips(&mut backend, &view).unwrap();
        let pairs = [0, 1].map(|layer| {
            let id = |mip| texture.storage.subresource(mip, layer).unwrap().id();
            (id(0), id(1))
        });
        assert_eq!(backend.generated_mips, pairs);
        key.release(&mut backend, 0).unwrap();
        assert_eq!(
            context.generate_mips(&mut backend, &view),
            Err(Error::INVALID_CALL)
        );
        assert_eq!(backend.generated_mips, pairs);
    }

    #[test]
    fn release_unbinds_aliased_views_and_seals_before_the_next_owner_draws() {
        let (mut renderer, a, b, registry, texture) = setup();
        let token = texture.shared_token().unwrap();
        let same_device = registry.open(&a, token).unwrap().unwrap();
        let other_device = registry.open(&b, token).unwrap().unwrap();
        let context = a.immediate_context();
        let a_target = a.create_render_target_view(&same_device).unwrap();
        let b_target = b.create_render_target_view(&other_device).unwrap();
        let a_mutex = texture.keyed_mutex().unwrap();
        let b_mutex = other_device.keyed_mutex().unwrap();
        let key = 0xf102_0304_0506_0708;
        assert_eq!(texture.image().id(), other_device.image().id());
        assert_eq!(
            context.clear_render_target_view(&mut renderer, &a_target, [1., 0., 0., 1.]),
            Err(Error::INVALID_CALL)
        );
        a_mutex.try_acquire(0).unwrap();
        context.set_render_target(Some(&a_target)).unwrap();
        context
            .clear_render_target_view(&mut renderer, &a_target, [1., 0., 0., 1.])
            .unwrap();
        assert_eq!(
            b_mutex.release(&mut renderer, key),
            Err(dxgi::Error(0x8000_4005))
        );
        assert!(context.render_target().is_some());
        assert_eq!(renderer.submissions, 0);
        a_mutex.release(&mut renderer, key).unwrap();
        assert!(context.render_target().is_none());
        assert_eq!(renderer.submissions, 1);
        b_mutex.try_acquire(key).unwrap();
        b.immediate_context()
            .clear_render_target_view(&mut renderer, &b_target, [0., 1., 0., 1.])
            .unwrap();
        assert_eq!(
            a_mutex.release(&mut renderer, 0),
            Err(dxgi::Error(0x8000_4005))
        );
        context.draw(&mut renderer, 3, 0).unwrap();
        assert_eq!(
            texture
                .image()
                .try_read(|bytes| <[u8; 4]>::try_from(bytes).unwrap())
                .unwrap(),
            [0, 255, 0, 255]
        );
        b_mutex.release(&mut renderer, 0).unwrap();
    }

    #[test]
    fn replay_checks_current_ownership_and_read_only_rights() {
        let (mut renderer, a, b, registry, texture) = setup();
        let context = a.immediate_context();
        let mut recording = a.create_deferred_context().unwrap();
        recording
            .update_texture_2d(
                &texture,
                0,
                None,
                TextureData {
                    bytes: &[19, 23, 29, 31],
                    row_pitch: 4,
                },
            )
            .unwrap();
        let list = recording.finish_command_list().unwrap();
        let a_mutex = texture.keyed_mutex().unwrap();
        assert_eq!(
            context.execute_command_list(&mut renderer, &list),
            Err(Error::INVALID_CALL)
        );
        a_mutex.try_acquire(0).unwrap();
        context.execute_command_list(&mut renderer, &list).unwrap();
        a_mutex.release(&mut renderer, 17).unwrap();

        let readonly_token = registry.export_read_only(&texture).unwrap();
        let readonly = registry.open(&b, readonly_token).unwrap().unwrap();
        assert!(readonly.is_shared_read_only());
        assert_eq!(readonly.shared_token(), Some(readonly_token));
        assert_eq!(
            registry.export_read_only(&readonly),
            Err(Error::INVALID_ARGUMENT)
        );
        readonly.keyed_mutex().unwrap().try_acquire(17).unwrap();
        let update = TextureData {
            bytes: &[1, 2, 3, 4],
            row_pitch: 4,
        };
        assert_eq!(
            b.immediate_context()
                .update_texture_2d(&mut renderer, &readonly, 0, None, update),
            Err(Error(0x8007_0005))
        );
        assert_eq!(
            readonly
                .image()
                .try_read(|bytes| <[u8; 4]>::try_from(bytes).unwrap())
                .unwrap(),
            [19, 23, 29, 31]
        );
        readonly
            .keyed_mutex()
            .unwrap()
            .release(&mut renderer, 0)
            .unwrap();
    }

    #[test]
    fn nt_shared_deferred_updates_check_handle_rights_and_current_mutex_owner() {
        let (mut renderer, creator, consumer, shares, original) = setup();
        let bytes = [1, 2, 3, 4];

        for access in [SharedResourceAccess::READ, SharedResourceAccess::READ_WRITE] {
            let mut source = creator.create_texture_2d(original.desc(), None).unwrap();
            shares.enable_nt_sharing(&mut source).unwrap();
            let handle = shares
                .create_resource_handle(&source, access, None)
                .unwrap();
            let alias = shares
                .open_resource_handle(&consumer, handle.token())
                .unwrap();
            let mut recording = consumer.create_deferred_context().unwrap();
            recording
                .update_texture_2d(
                    &alias,
                    0,
                    None,
                    TextureData {
                        bytes: &bytes,
                        row_pitch: 4,
                    },
                )
                .unwrap();
            let commands = recording.finish_command_list().unwrap();
            let context = consumer.immediate_context();
            let mutex = alias.keyed_mutex().unwrap();

            if access.writable() {
                assert_eq!(
                    context.execute_command_list(&mut renderer, &commands),
                    Err(Error::INVALID_CALL)
                );
            }
            mutex.try_acquire(0).unwrap();
            let (expected, contents) = if access.writable() {
                (Ok(()), bytes)
            } else {
                (Err(Error(0x8007_0005)), [0; 4])
            };
            assert_eq!(
                context.execute_command_list(&mut renderer, &commands),
                expected
            );
            assert_eq!(
                source
                    .image()
                    .try_read(|data| <[u8; 4]>::try_from(data).unwrap())
                    .unwrap(),
                contents
            );
            mutex.release(&mut renderer, 0).unwrap();
        }
    }

    #[test]
    fn deferred_updates_cannot_write_read_only_capture_backings() {
        let (mut renderer, device, _, _, _) = setup();
        let image = Image::new(1, 1, PixelFormat::Argb8888).unwrap();
        let capture = device.texture_from_capture(image.clone());
        let mut deferred = device.create_deferred_context().unwrap();
        deferred
            .update_texture_2d(
                &capture,
                0,
                None,
                TextureData {
                    bytes: &[1, 2, 3, 4],
                    row_pitch: 4,
                },
            )
            .unwrap();
        let commands = deferred.finish_command_list().unwrap();
        assert_eq!(
            device
                .immediate_context()
                .execute_command_list(&mut renderer, &commands),
            Err(Error(0x8007_0005)),
        );
        assert!(image.try_read(|bytes| bytes == [0; 4]).unwrap());
    }

    #[test]
    fn gdi_eligibility_follows_a_writable_shared_backing() {
        let (_, a, b, registry, original) = setup();
        let mut texture = a.create_texture_2d(original.desc(), None).unwrap();
        let TextureStorage::Owned(allocation) = &mut texture.storage else {
            unreachable!()
        };
        Rc::get_mut(allocation).unwrap().gdi_compatible = true;
        assert_eq!(
            registry.export_keyed(&mut texture),
            Err(Error::INVALID_ARGUMENT)
        );
        registry.export(&mut texture).unwrap();
        let shared = registry
            .open(&b, texture.shared_token().unwrap())
            .unwrap()
            .unwrap();
        let read_only = registry
            .open(&b, registry.export_read_only(&texture).unwrap())
            .unwrap()
            .unwrap();
        assert!(shared.is_gdi_compatible());
        assert!(!read_only.is_gdi_compatible());
    }

    #[test]
    fn pending_acquire_keeps_the_shared_backing_alive_until_canceled() {
        let (_, a, b, registry, texture) = setup();
        let handle = texture.shared_token().unwrap();
        let imported = registry.open(&b, handle).unwrap().unwrap();
        let pending = imported
            .keyed_mutex()
            .unwrap()
            .begin_acquire(1)
            .unwrap()
            .unwrap();
        drop((a, texture, imported));
        assert!(registry.open(&b, handle).unwrap().is_some());
        drop(pending);
        assert!(registry.open(&b, handle).unwrap().is_none());
    }
}
