use super::{Error, Result};
use crate::graphics::PointerWidth;
use std::{
    cell::RefCell,
    collections::HashMap,
    rc::{Rc, Weak},
};

/// Guest COM callbacks for the interface pointer supplied to SetPrivateData.
pub trait GuestUnknown {
    fn add_ref(&self);
    fn release(&self);
}
pub enum PrivateValue<'a> {
    Bytes(&'a [u8]),
    Unknown {
        pointer: u64,
        object: Rc<dyn GuestUnknown>,
    },
}

struct Retained(Rc<dyn GuestUnknown>);
impl Drop for Retained {
    fn drop(&mut self) {
        self.0.release();
    }
}
enum Value {
    Bytes(Vec<u8>),
    Unknown {
        pointer: u64,
        size: u32,
        reference: Rc<Retained>,
    },
}

#[derive(Copy, Clone, Hash, Eq, PartialEq)]
pub(super) enum View {
    Resource,
    Surface(u64),
    Volume(usize),
}
#[derive(Default)]
pub(super) struct Store(RefCell<HashMap<(View, [u8; 16]), Value>>);

/// A decoded resource view. It can be used outside the host object-table guard
/// so that guest AddRef/Release can reenter. It expires when the resource dies.
#[derive(Clone)]
pub struct ResourcePrivateData {
    store: Weak<Store>,
    view: View,
}
impl ResourcePrivateData {
    pub(super) fn new(store: &Rc<Store>, view: View) -> Self {
        Self {
            store: Rc::downgrade(store),
            view,
        }
    }

    pub fn set(
        &self,
        key: [u8; 16],
        pointers: PointerWidth,
        flags: u32,
        size: u32,
        value: PrivateValue<'_>,
    ) -> Result<()> {
        let store = self.store.upgrade().ok_or(Error::INVALID_CALL)?;
        let staged = match (flags, value) {
            (0, PrivateValue::Bytes(data)) if data.len() == size as usize => {
                let mut bytes = Vec::new();
                bytes
                    .try_reserve_exact(data.len())
                    .map_err(|_| Error::OUT_OF_MEMORY)?;
                bytes.extend_from_slice(data);
                Value::Bytes(bytes)
            }
            (1, PrivateValue::Unknown { pointer, object })
                if pointer != 0
                    && match pointers {
                        PointerWidth::Bits32 => size == 4 && pointer <= u64::from(u32::MAX),
                        PointerWidth::Bits64 => size == 8,
                    } =>
            {
                object.add_ref();
                Value::Unknown {
                    pointer,
                    size,
                    reference: Rc::new(Retained(object)),
                }
            }
            _ => return Err(Error::INVALID_CALL),
        };
        let old = {
            let mut entries = store.0.borrow_mut();
            if !entries.contains_key(&(self.view, key)) {
                entries.try_reserve(1).map_err(|_| Error::OUT_OF_MEMORY)?;
            }
            entries.insert((self.view, key), staged)
        };
        drop(old);
        Ok(())
    }

    pub fn get(&self, key: [u8; 16], size: Option<&mut u32>, out: Option<&mut [u8]>) -> Result<()> {
        let store = self.store.upgrade().ok_or(Error::INVALID_CALL)?;
        let entries = store.0.borrow();
        let value = entries.get(&(self.view, key)).ok_or(Error::NOT_FOUND)?;
        let size = size.ok_or(Error::INVALID_CALL)?;
        let needed = match value {
            Value::Bytes(b) => b.len() as u32,
            Value::Unknown { size, .. } => *size,
        };
        let Some(out) = out else {
            *size = needed;
            return Ok(());
        };
        if *size < needed {
            *size = needed;
            return Err(Error::MORE_DATA);
        }
        let out = out.get_mut(..needed as usize).ok_or(Error::INVALID_CALL)?;
        match value {
            Value::Bytes(bytes) => out.copy_from_slice(bytes),
            Value::Unknown {
                pointer, reference, ..
            } => {
                let pointer = pointer.to_le_bytes();
                let reference = reference.clone();
                drop(entries);
                reference.0.add_ref();
                out.copy_from_slice(&pointer[..needed as usize]);
            }
        }
        *size = needed;
        Ok(())
    }

    pub fn free(&self, key: [u8; 16]) -> Result<()> {
        let store = self.store.upgrade().ok_or(Error::INVALID_CALL)?;
        let removed = store
            .0
            .borrow_mut()
            .remove(&(self.view, key))
            .ok_or(Error::NOT_FOUND)?;
        drop(removed);
        Ok(())
    }
}
