//! Repeated borrows of one immutable table share a read-only mapping. Each
//! caller receives an independent cookie scoped to the exact COM face.
use super::*;
use std::collections::HashMap;

#[derive(Default)]
pub(in super::super) struct Tables {
    next: u32,
    faces: HashMap<u64, Borrows>,
    detached: Vec<HashMap<u32, View>>,
}

#[derive(Default)]
struct Borrows {
    contexts: HashMap<u32, u32>,
    tags: HashMap<u32, View>,
}

#[derive(Clone, Copy)]
struct View {
    address: u64,
    size: u32,
    refs: u32,
}

fn publish(host: &mut impl Host, a: Arguments<'_>, view: Option<View>, cookie: u32) -> Result<u64> {
    let p = memory::pointer_bytes(host);
    let (address, size) = view.map_or((0, 0), |v| (v.address, v.size));
    let address = address.to_le_bytes();
    let cookie = u64::from(cookie).to_le_bytes();
    analysis::publish(
        host,
        [
            (a[1], &address[..p]),
            (a[2], &size.to_le_bytes()),
            (a[3], &cookie[..p]),
            (a[4], &u32::from(view.is_some()).to_le_bytes()),
        ],
    )
}

impl Tables {
    // COM release also runs through private data and color enumerators. Defer
    // the host callbacks until the chain of internal releases has unwound.
    pub(in super::super) fn detach(&mut self, id: u64) {
        if let Some(state) = self.faces.remove(&id) {
            self.detached.push(state.tags);
        }
    }
    pub(in super::super) fn pending(&self) -> bool {
        !self.detached.is_empty()
    }
    pub(in super::super) fn release_pending(&mut self, host: &mut impl Host) {
        for tags in self.detached.drain(..) {
            for view in tags.into_values() {
                host.release_mapping(view.address);
            }
        }
    }
    pub(in super::super) fn retire(&mut self, host: &mut impl Host) {
        for tags in self
            .detached
            .drain(..)
            .chain(self.faces.drain().map(|(_, s)| s.tags))
        {
            for view in tags.into_values() {
                host.release_mapping(view.address);
            }
        }
    }

    pub(super) fn borrow(
        &mut self,
        host: &mut impl Host,
        id: u64,
        face: &dw::FontFace,
        a: Arguments<'_>,
    ) -> Result<u64> {
        let tag = a.u32(0);
        if let Some(state) = self.faces.get_mut(&id)
            && let Some(view) = state.tags.get_mut(&tag)
        {
            let cookie = self.next.checked_add(1).ok_or(Error::OUT_OF_MEMORY)?;
            state
                .contexts
                .try_reserve(1)
                .map_err(|_| Error::OUT_OF_MEMORY)?;
            publish(host, a, Some(*view), cookie)?;
            self.next = cookie;
            state.contexts.insert(cookie, tag);
            // The number of live references cannot exceed the last cookie.
            view.refs += 1;
            return Ok(0);
        }
        let Some(bytes) = face.table(tag.to_le_bytes()) else {
            return publish(host, a, None, 0);
        };
        let cookie = self.next.checked_add(1).ok_or(Error::OUT_OF_MEMORY)?;
        self.faces
            .try_reserve(1)
            .map_err(|_| Error::OUT_OF_MEMORY)?;
        self.detached
            .try_reserve(self.faces.len() + 1)
            .map_err(|_| Error::OUT_OF_MEMORY)?;
        let mut fresh = Borrows::default();
        let state = self.faces.get_mut(&id).unwrap_or(&mut fresh);
        state
            .tags
            .try_reserve(1)
            .map_err(|_| Error::OUT_OF_MEMORY)?;
        state
            .contexts
            .try_reserve(1)
            .map_err(|_| Error::OUT_OF_MEMORY)?;
        let bytes = bytes.as_ref();
        let size = u32::try_from(bytes.len()).map_err(|_| Error::OUT_OF_MEMORY)?;
        let address = host.allocate_mapping(bytes, false)?;
        let view = View {
            address,
            size,
            refs: 1,
        };
        if let Err(e) = memory::span(host, address, bytes.len())
            .and_then(|_| publish(host, a, Some(view), cookie))
        {
            host.release_mapping(address);
            return Err(e);
        }
        self.next = cookie;
        state.contexts.insert(cookie, tag);
        state.tags.insert(tag, view);
        if !fresh.tags.is_empty() {
            self.faces.insert(id, fresh);
        }
        Ok(0)
    }

    pub(super) fn release(&mut self, host: &mut impl Host, id: u64, cookie: u64) {
        let Some(state) = self.faces.get_mut(&id) else {
            return;
        };
        let Ok(key) = u32::try_from(cookie) else {
            return;
        };
        let Some(tag) = state.contexts.remove(&key) else {
            return;
        };
        let view = state.tags.get_mut(&tag).unwrap();
        view.refs -= 1;
        if view.refs == 0 {
            let address = view.address;
            state.tags.remove(&tag);
            if state.tags.is_empty() {
                self.faces.remove(&id);
            }
            host.release_mapping(address);
        }
    }
}
