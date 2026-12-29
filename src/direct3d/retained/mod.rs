//! Direct3D Retained Mode. The host owns guest addresses, vtables and callbacks.
//! All interface generations share these objects and their Immediate Mode targets.
pub mod abi;
mod animation;
mod frame;
mod progressive;
pub use progressive::*;
pub mod xfile;
pub use animation::*;
mod scene;
pub use scene::*;
mod render;
pub use render::*;
mod pick;
pub use pick::*;
mod mesh;
pub use mesh::*;
mod texture;
use crate::directdraw::Surface;
pub use texture::*;
mod interface;
use super::transform::{dot, inverse_normal, multiply, normalize, transform};
use super::{Direct3dError, IDENTITY, Matrix};
pub use frame::*;
pub use interface::*;
use std::any::Any;
use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::rc::{Rc, Weak};

pub type Result<T> = std::result::Result<T, Error>;
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub struct Error(pub u32);
impl Error {
    const fn rm(code: u32) -> Self {
        Self(0x88760000 | code)
    }
    pub const BAD_OBJECT: Self = Self::rm(781);
    pub const BAD_TYPE: Self = Self::rm(782);
    pub const BAD_ALLOC: Self = Self::rm(783);
    pub const FACE_USED: Self = Self::rm(784);
    pub const NOT_FOUND: Self = Self::rm(785);
    pub const NOT_DONE_YET: Self = Self::rm(786);
    pub const FILE_NOT_FOUND: Self = Self::rm(787);
    pub const BAD_FILE: Self = Self::rm(788);
    pub const BAD_DEVICE: Self = Self::rm(789);
    pub const BAD_VALUE: Self = Self::rm(790);
    pub const PENDING: Self = Self::rm(796);
    pub const NOT_ENOUGH_DATA: Self = Self::rm(797);
    pub const REQUEST_TOO_LARGE: Self = Self::rm(798);
    pub const REQUEST_TOO_SMALL: Self = Self::rm(799);
    pub const LOAD_ABORTED: Self = Self::rm(801);
    pub const NO_INTERNET: Self = Self::rm(802);
    pub const BOX_NOT_SET: Self = Self::rm(804);
    pub const BAD_PM_DATA: Self = Self::rm(805);
    pub const CLIENT_NOT_REGISTERED: Self = Self::rm(806);
    pub const NOT_CREATED_FROM_DDS: Self = Self::rm(807);
    pub const NO_SUCH_KEY: Self = Self::rm(808);
    pub const INCOMPATIBLE_KEY: Self = Self::rm(809);
    pub const ELEMENT_IN_USE: Self = Self::rm(810);
    pub const TEXTURE_FORMAT_NOT_FOUND: Self = Self::rm(811);
    pub const NO_INTERFACE: Self = Self(0x80004002);
}
impl From<Direct3dError> for Error {
    fn from(e: Direct3dError) -> Self {
        Self(e.0)
    }
}
impl From<crate::directdraw::Error> for Error {
    fn from(e: crate::directdraw::Error) -> Self {
        Self(e.hresult() as u32)
    }
}
impl From<std::collections::TryReserveError> for Error {
    fn from(_: std::collections::TryReserveError) -> Self {
        Self::BAD_ALLOC
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ObjectId(pub u32);
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Client(pub u32);

fn token() -> Result<u32> {
    super::token().map_err(|_| Error::BAD_ALLOC)
}

#[derive(Clone)]
pub struct Factory {
    session: Rc<Session>,
    version: Version,
}

type ObjectEntry = (Weak<Meta>, Weak<dyn Any>);

struct Session {
    id: ObjectId,
    options: Cell<u32>,
    clients: RefCell<BTreeMap<Client, u128>>,
    objects: RefCell<BTreeMap<ObjectId, ObjectEntry>>,
    revision: Cell<u64>,
}
impl Session {
    fn revision(&self) -> u64 {
        let r = self.revision.get() + 1;
        self.revision.set(r);
        r
    }
}

/// Decoded d3drm.dll!Direct3DRMCreate. No guest addresses are dereferenced here.
pub fn direct3drm_create() -> Result<Factory> {
    Ok(Factory {
        session: Rc::new(Session {
            id: ObjectId(token()?),
            options: Cell::new(1),
            clients: Default::default(),
            objects: Default::default(),
            revision: Cell::new(0),
        }),
        version: Version::V1,
    })
}
pub use direct3drm_create as Direct3DRMCreate;

impl Factory {
    pub fn id(&self) -> ObjectId {
        self.session.id
    }
    pub fn version(&self) -> Version {
        self.version
    }
    pub fn query_interface(&self, iid: u128) -> Result<Self> {
        let version = Version::from_iid(Class::Factory, iid)?;
        Ok(Self {
            session: self.session.clone(),
            version,
        })
    }
    pub fn options(&self) -> u32 {
        self.session.options.get()
    }
    pub fn set_options(&self, options: u32) -> Result<()> {
        if !matches!(options, 1 | 2) {
            return Err(Error::BAD_VALUE);
        }
        self.session.options.set(options);
        Ok(())
    }
    pub fn register_client(&self, guid: u128) -> Result<Client> {
        let client = Client(token()?);
        self.session.clients.borrow_mut().insert(client, guid);
        Ok(client)
    }
    pub fn client_guid(&self, client: Client) -> Result<u128> {
        self.session
            .clients
            .borrow()
            .get(&client)
            .copied()
            .ok_or(Error::CLIENT_NOT_REGISTERED)
    }
    pub fn unregister_client(&self, client: Client) -> Result<()> {
        self.session
            .clients
            .borrow_mut()
            .remove(&client)
            .ok_or(Error::CLIENT_NOT_REGISTERED)?;
        for (meta, _) in self.session.objects.borrow().values() {
            if let Some(m) = meta.upgrade()
                && m.data.borrow_mut().remove(&client).is_some()
            {
                m.touch()
            }
        }
        Ok(())
    }
    fn owns<T>(&self, obj: &Object<T>) -> Result<()> {
        if Rc::ptr_eq(&self.session, &obj.0.meta.session) {
            Ok(())
        } else {
            Err(Error::BAD_OBJECT)
        }
    }
    fn object<T: 'static>(&self, class: Class, value: T) -> Result<Object<T>> {
        self.object_with_id(class, |_| value)
    }
    fn object_with_id<T: 'static>(
        &self,
        class: Class,
        make: impl FnOnce(ObjectId) -> T,
    ) -> Result<Object<T>> {
        let id = ObjectId(token()?);
        let value = make(id);
        let meta = Rc::new(Meta {
            id,
            class,
            session: self.session.clone(),
            name: Default::default(),
            app: Cell::new(0),
            age: Cell::new(0),
            data: Default::default(),
            destroy: Default::default(),
        });
        let entry = Rc::new(Entry {
            meta: meta.clone(),
            value: RefCell::new(value),
        });
        let any: Rc<dyn Any> = entry.clone();
        self.session
            .objects
            .borrow_mut()
            .insert(id, (Rc::downgrade(&meta), Rc::downgrade(&any)));
        Ok(Object(entry, self.version.for_class(class)))
    }
    /// Tokens are never reused. A stale id cannot alias a replacement or another session.
    pub fn resolve<T: 'static>(&self, id: ObjectId) -> Result<Object<T>> {
        let entry = self
            .session
            .objects
            .borrow()
            .get(&id)
            .and_then(|(_, e)| e.upgrade())
            .and_then(|e| e.downcast::<Entry<T>>().ok())
            .ok_or(Error::BAD_OBJECT)?;
        let version = self.version.for_class(entry.meta.class);
        Ok(Object(entry, version))
    }
    pub fn named(&self, name: &str) -> Result<ObjectId> {
        self.session
            .objects
            .borrow()
            .iter()
            .find_map(|(id, (meta, _))| (*meta.upgrade()?.name.borrow() == name).then_some(*id))
            .ok_or(Error::NOT_FOUND)
    }
    pub fn objects<T: 'static>(&self) -> Vec<Object<T>> {
        let ids: Vec<_> = self.session.objects.borrow().keys().copied().collect();
        ids.into_iter()
            .filter_map(|id| self.resolve(id).ok())
            .collect()
    }
}

type Destroy = Box<dyn FnOnce(ObjectId, u32)>;
struct Meta {
    session: Rc<Session>,
    id: ObjectId,
    class: Class,
    name: RefCell<String>,
    app: Cell<u32>,
    age: Cell<u32>,
    data: RefCell<BTreeMap<Client, u64>>,
    destroy: RefCell<Vec<(u32, Destroy)>>,
}
impl Meta {
    fn on_destroy(&self, f: impl FnOnce(ObjectId, u32) + 'static) -> Result<u32> {
        let id = token()?;
        let mut callbacks = self.destroy.borrow_mut();
        callbacks.try_reserve(1)?;
        callbacks.push((id, Box::new(f)));
        Ok(id)
    }
    fn remove_destroy_callback(&self, id: u32) -> Result<()> {
        let mut callbacks = self.destroy.borrow_mut();
        let index = callbacks
            .iter()
            .position(|(key, _)| *key == id)
            .ok_or(Error::NOT_FOUND)?;
        let old = callbacks.remove(index);
        drop(callbacks);
        drop(old);
        Ok(())
    }

    fn touch(&self) {
        self.age.set(self.age.get().wrapping_add(1))
    }
}
struct Entry<T> {
    meta: Rc<Meta>,
    value: RefCell<T>,
}
impl<T> Drop for Entry<T> {
    fn drop(&mut self) {
        let meta = &self.meta;
        meta.session.objects.borrow_mut().remove(&meta.id);
        let callbacks = meta.destroy.take();
        for (_, f) in callbacks {
            f(meta.id, meta.app.get())
        }
    }
}
pub struct Object<T>(Rc<Entry<T>>, Version);
impl<T> Clone for Object<T> {
    fn clone(&self) -> Self {
        Self(self.0.clone(), self.1)
    }
}
impl<T> std::fmt::Debug for Object<T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("Object")
            .field(&self.class())
            .field(&self.id())
            .field(&self.1)
            .finish()
    }
}
impl<T> PartialEq for Object<T> {
    fn eq(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.0, &other.0)
    }
}
impl<T> Eq for Object<T> {}
impl<T> Object<T> {
    pub fn id(&self) -> ObjectId {
        self.0.meta.id
    }
    pub fn class(&self) -> Class {
        self.0.meta.class
    }
    pub fn version(&self) -> Version {
        self.1
    }
    pub fn query_interface(&self, iid: u128) -> Result<Self> {
        Ok(Self(self.0.clone(), Version::from_iid(self.class(), iid)?))
    }
    pub fn ref_count(&self) -> usize {
        Rc::strong_count(&self.0)
    }
    pub fn age(&self) -> u32 {
        self.0.meta.age.get()
    }
    pub fn name(&self) -> String {
        self.0.meta.name.borrow().clone()
    }
    pub fn set_name(&self, name: &str) -> Result<()> {
        if name.contains('\0') {
            return Err(Error::BAD_VALUE);
        }
        *self.0.meta.name.borrow_mut() = name.to_owned();
        self.touch();
        Ok(())
    }
    pub fn app_data(&self) -> u32 {
        self.0.meta.app.get()
    }
    pub fn set_app_data(&self, data: u32) {
        self.0.meta.app.set(data);
        self.touch()
    }
    pub fn client_data(&self, client: Client) -> Result<u64> {
        self.factory().client_guid(client)?;
        Ok(self.0.meta.data.borrow().get(&client).copied().unwrap_or(0))
    }
    /// Plain client data is an opaque cookie, even for a 64-bit guest.
    pub fn set_client_data(&self, client: Client, cookie: u64, flags: u32) -> Result<()> {
        self.factory().client_guid(client)?;
        if flags != 0 {
            return Err(Error::BAD_VALUE);
        }
        self.0.meta.data.borrow_mut().insert(client, cookie);
        self.touch();
        Ok(())
    }
    pub fn on_destroy(&self, f: impl FnOnce(ObjectId, u32) + 'static) -> Result<u32> {
        self.0.meta.on_destroy(f)
    }
    pub fn remove_destroy_callback(&self, id: u32) -> Result<()> {
        self.0.meta.remove_destroy_callback(id)
    }
    fn factory(&self) -> Factory {
        Factory {
            session: self.0.meta.session.clone(),
            version: self.1,
        }
    }
    fn touch(&self) {
        self.0.meta.touch()
    }
    fn data(&self) -> std::cell::Ref<'_, T> {
        self.0.value.borrow()
    }
    fn edit(&self) -> std::cell::RefMut<'_, T> {
        self.0.value.borrow_mut()
    }
}
#[cfg(test)]
mod tests;
