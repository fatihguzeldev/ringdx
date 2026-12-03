use super::{
    Device, Error, Rc, RefCell, Result, SharedTexture, SharedTextures, SharedToken, Texture2D,
    TextureStorage, dxgi, new_shared_token,
};
use std::collections::HashMap;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SharedResourceAccess(u32);

impl SharedResourceAccess {
    pub const READ: Self = Self(0x8000_0000);
    pub const WRITE: Self = Self(1);
    pub const READ_WRITE: Self = Self(Self::READ.0 | Self::WRITE.0);

    pub fn from_raw(bits: u32) -> Option<Self> {
        (bits != 0 && bits & !Self::READ_WRITE.0 == 0).then_some(Self(bits))
    }

    pub fn readable(self) -> bool {
        self.0 & Self::READ.0 != 0
    }
    pub fn writable(self) -> bool {
        self.0 & Self::WRITE.0 != 0
    }

    fn contains(self, requested: Self) -> bool {
        self.0 & requested.0 == requested.0
    }
}

#[derive(Clone, Default)]
pub(super) struct Namespace(Rc<RefCell<Handles>>);

#[derive(Default)]
struct Handles {
    tokens: HashMap<SharedToken, Share>,
    names: HashMap<Rc<[u16]>, SharedToken>,
}

struct Share {
    backing: Rc<SharedTexture>,
    access: SharedResourceAccess,
    name: Option<Rc<[u16]>>,
    committed: bool,
}

/// Owns the broker entry independently of any resource or interface view.
pub struct SharedResourceHandle {
    owner: Namespace,
    token: SharedToken,
}

impl SharedResourceHandle {
    pub fn token(&self) -> SharedToken {
        self.token
    }

    pub(crate) fn publish(&self) {
        self.owner
            .0
            .borrow_mut()
            .tokens
            .get_mut(&self.token)
            .unwrap()
            .committed = true;
    }
}

impl Drop for SharedResourceHandle {
    fn drop(&mut self) {
        let mut entries = self.owner.0.borrow_mut();
        if let Some(share) = entries.tokens.remove(&self.token) {
            if let Some(name) = share.name {
                entries.names.remove(&name);
            }
            if !share.committed {
                share.backing.nt_exported.as_ref().unwrap().set(false);
            }
        }
    }
}

fn validate_name(name: &[u16]) -> Result<()> {
    if name.is_empty() || name.len() > 260 || name.contains(&0) || name.contains(&(b'\\' as u16)) {
        return Err(Error::INVALID_ARGUMENT);
    }
    Ok(())
}

impl SharedTextures {
    pub fn create_resource_handle(
        &self,
        texture: &Texture2D,
        access: SharedResourceAccess,
        name: Option<&[u16]>,
    ) -> Result<SharedResourceHandle> {
        let handle = self.prepare_resource_handle(texture, access, name, None)?;
        handle.publish();
        Ok(handle)
    }

    pub(crate) fn prepare_resource_handle(
        &self,
        texture: &Texture2D,
        access: SharedResourceAccess,
        name: Option<&[u16]>,
        process: Option<u64>,
    ) -> Result<SharedResourceHandle> {
        texture.device.dxgi_device().check_live()?;
        if let Some(name) = name {
            validate_name(name)?;
        }
        let TextureStorage::Owned(allocation) = &texture.storage else {
            return Err(Error::INVALID_CALL);
        };
        let shared = allocation.shared.as_ref().ok_or(Error::INVALID_CALL)?;
        shared.check_process(process)?;
        let exported = shared.nt_exported.as_ref().ok_or(Error::INVALID_CALL)?;
        if exported.get() {
            return Err(Error::INVALID_CALL);
        }
        let mut entries = self.named.0.borrow_mut();
        if name.is_some_and(|name| entries.names.contains_key(name)) {
            return Err(dxgi::Error::NAME_ALREADY_EXISTS.into());
        }
        entries
            .tokens
            .try_reserve(1)
            .map_err(|_| Error::OUT_OF_MEMORY)?;
        if name.is_some() {
            entries
                .names
                .try_reserve(1)
                .map_err(|_| Error::OUT_OF_MEMORY)?;
        }
        let token = new_shared_token().map_err(|_| Error::OUT_OF_MEMORY)?;
        let name = name.map(Rc::from);
        exported.set(true);
        if let Some(name) = &name {
            entries.names.insert(Rc::clone(name), token);
        }
        entries.tokens.insert(
            token,
            Share {
                backing: Rc::clone(shared),
                access,
                name,
                committed: false,
            },
        );
        Ok(SharedResourceHandle {
            owner: self.named.clone(),
            token,
        })
    }

    pub fn open_resource_handle(&self, device: &Device, token: SharedToken) -> Result<Texture2D> {
        self.open_resource_handle_for_process(device, token, None)
    }

    pub(in crate::direct3d11) fn open_resource_handle_for_process(
        &self,
        device: &Device,
        token: SharedToken,
        process: Option<u64>,
    ) -> Result<Texture2D> {
        let (backing, access) = {
            let entries = self.named.0.borrow();
            let share = entries
                .tokens
                .get(&token)
                .filter(|share| share.committed)
                .ok_or(dxgi::Error::INVALID_HANDLE)?;
            (Rc::clone(&share.backing), share.access)
        };
        Self::open_nt_backing(device, backing, access, process)
    }

    pub fn open_resource_by_name(
        &self,
        device: &Device,
        name: &[u16],
        access: SharedResourceAccess,
    ) -> Result<Texture2D> {
        self.open_resource_by_name_for_process(device, name, access, None)
    }

    pub(in crate::direct3d11) fn open_resource_by_name_for_process(
        &self,
        device: &Device,
        name: &[u16],
        access: SharedResourceAccess,
        process: Option<u64>,
    ) -> Result<Texture2D> {
        validate_name(name)?;
        let backing = {
            let entries = self.named.0.borrow();
            let share = entries
                .names
                .get(name)
                .and_then(|token| entries.tokens.get(token))
                .filter(|share| share.committed)
                .ok_or(dxgi::Error::NOT_FOUND)?;
            if !share.access.contains(access) {
                return Err(Error(0x8007_0005));
            }
            Rc::clone(&share.backing)
        };
        Self::open_nt_backing(device, backing, access, process)
    }

    fn open_nt_backing(
        device: &Device,
        backing: Rc<SharedTexture>,
        access: SharedResourceAccess,
        process: Option<u64>,
    ) -> Result<Texture2D> {
        let dxgi = device.dxgi_device();
        if !dxgi.adapter().same_session(&backing.adapter)
            || dxgi.adapter().desc().luid != backing.adapter.desc().luid
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        dxgi.check_backend(backing.backend.as_ref())?;
        backing.check_process(process)?;
        if let Some(keyed) = &backing.keyed {
            device.context_state().track_keyed(keyed)?;
        }
        device.adopt_shared_texture(backing, None, access)
    }

    pub(crate) fn shared_resource_luid(
        &self,
        factory: &dxgi::Factory,
        token: SharedToken,
        process: u64,
    ) -> Result<u64> {
        let backing = self
            .named
            .0
            .borrow()
            .tokens
            .get(&token)
            .filter(|share| share.committed)
            .map(|share| Rc::clone(&share.backing))
            .or_else(|| {
                self.legacy
                    .borrow()
                    .get(&token)
                    .and_then(|entry| entry.backing.upgrade())
            })
            .ok_or(dxgi::Error::INVALID_HANDLE)?;
        let luid = backing.adapter.desc().luid;
        let local = factory.adapter_with_luid(luid)?;
        if !local.same_session(&backing.adapter) {
            return Err(dxgi::Error::INVALID_HANDLE.into());
        }
        backing.check_process(Some(process))?;
        Ok(luid)
    }
}
