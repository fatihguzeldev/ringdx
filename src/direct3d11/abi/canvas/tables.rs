//! Identical table and fragment borrows share a read-only mapping. Each
//! release cookie belongs to the exact COM object returning it.
use super::*;
use std::collections::HashMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Key {
    Table(u32),
    Image(dw::GlyphImageId),
    Fragment(u64, u64, u64),
    Reference,
}

#[derive(Default)]
pub(in super::super) struct Tables {
    next: u32,
    owners: HashMap<u64, Borrows>,
    detached: Vec<HashMap<Key, View>>,
}

#[derive(Default)]
struct Borrows {
    contexts: HashMap<u32, Key>,
    views: HashMap<Key, View>,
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
        if let Some(state) = self.owners.remove(&id) {
            self.detached.push(state.views);
        }
    }
    pub(in super::super) fn pending(&self) -> bool {
        !self.detached.is_empty()
    }
    pub(in super::super) fn release_pending(&mut self, host: &mut impl Host) {
        for views in self.detached.drain(..) {
            for view in views.into_values() {
                host.release_mapping(view.address);
            }
        }
    }
    pub(in super::super) fn retire(&mut self, host: &mut impl Host) {
        for views in self
            .detached
            .drain(..)
            .chain(self.owners.drain().map(|(_, s)| s.views))
        {
            for view in views.into_values() {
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
        self.map(
            host,
            id,
            Key::Table(tag),
            || Ok(face.table(tag.to_le_bytes())),
            |host, view, cookie| publish(host, a, view, cookie),
        )
    }

    pub(super) fn image(
        &mut self,
        host: &mut impl Host,
        id: u64,
        face: &dw::FontFace,
        a: Arguments<'_>,
    ) -> Result<u64> {
        let format = a.u32(2);
        if format & 0xf8 == 0 || !format.is_power_of_two() {
            return Err(Error::INVALID_ARGUMENT);
        }
        let p = memory::pointer_bytes(host);
        let size = (p + 52).next_multiple_of(p);
        let mut data = [0; 64];
        let image = match face.glyph_image(a.u32(0) as u16, a.u32(1), format) {
            Ok(image) => image,
            Err(dw::Error::NO_COLOR) => {
                return analysis::publish(host, [(a[3], &data[..size]), (a[4], &data[..p])]);
            }
            Err(e) => return Err(e.into()),
        };
        let origins = image.origins(face)?;
        data[p + 4..p + 8].copy_from_slice(&image.data_id().to_le_bytes());
        data[p + 8..p + 12].copy_from_slice(&image.id.ppem.to_le_bytes());
        data[p + 12..p + 20].copy_from_slice(image.size.map(u32::to_le_bytes).as_flattened());
        for (point, out) in origins.iter().zip(data[p + 20..].chunks_exact_mut(8)) {
            out.copy_from_slice(point.map(i32::to_le_bytes).as_flattened());
        }
        self.map(
            host,
            id,
            Key::Image(image.id),
            || Ok(Some(image.bytes())),
            |host, view, cookie| {
                let view = view.unwrap();
                data[..p].copy_from_slice(&view.address.to_le_bytes()[..p]);
                data[p..p + 4].copy_from_slice(&view.size.to_le_bytes());
                analysis::publish(
                    host,
                    [
                        (a[3], &data[..size]),
                        (a[4], &u64::from(cookie).to_le_bytes()[..p]),
                    ],
                )
            },
        )
    }

    pub(super) fn reference_key(
        &mut self,
        host: &mut impl Host,
        id: u64,
        key: &[u8],
        a: Arguments<'_>,
    ) -> Result<u64> {
        let p = memory::pointer_bytes(host);
        self.map(
            host,
            id,
            Key::Reference,
            || Ok(Some(key)),
            |host, view, _| {
                let v = view.unwrap();
                analysis::publish(
                    host,
                    [
                        (a[0], &v.address.to_le_bytes()[..p]),
                        (a[1], &v.size.to_le_bytes()),
                    ],
                )
            },
        )
    }

    pub(super) fn fragment(
        &mut self,
        host: &mut impl Host,
        id: u64,
        revision: u64,
        read: impl FnOnce() -> dw::Result<dw::FontFragment>,
        a: Arguments<'_>,
    ) -> Result<u64> {
        let p = memory::pointer_bytes(host);
        self.map(
            host,
            id,
            Key::Fragment(revision, a[1], a[2]),
            || Ok(Some(read()?)),
            |host, view, cookie| {
                let v = view.unwrap();
                analysis::publish(
                    host,
                    [
                        (a[0], &v.address.to_le_bytes()[..p]),
                        (a[3], &u64::from(cookie).to_le_bytes()[..p]),
                    ],
                )
            },
        )
    }

    fn map<H: Host, T: AsRef<[u8]>>(
        &mut self,
        host: &mut H,
        id: u64,
        tag: Key,
        read: impl FnOnce() -> Result<Option<T>>,
        publish: impl FnOnce(&mut H, Option<View>, u32) -> Result<u64>,
    ) -> Result<u64> {
        if let Some(state) = self.owners.get_mut(&id)
            && let Some(view) = state.views.get_mut(&tag)
        {
            // A font file owns its key until final Release, without a cookie.
            if tag == Key::Reference {
                return publish(host, Some(*view), 0);
            }
            let cookie = self.next.checked_add(1).ok_or(Error::OUT_OF_MEMORY)?;
            state
                .contexts
                .try_reserve(1)
                .map_err(|_| Error::OUT_OF_MEMORY)?;
            publish(host, Some(*view), cookie)?;
            self.next = cookie;
            state.contexts.insert(cookie, tag);
            // The number of live references cannot exceed the last cookie.
            view.refs += 1;
            return Ok(0);
        }
        let Some(bytes) = read()? else {
            return publish(host, None, 0);
        };
        let cookie = if tag == Key::Reference {
            0
        } else {
            self.next.checked_add(1).ok_or(Error::OUT_OF_MEMORY)?
        };
        self.owners
            .try_reserve(1)
            .map_err(|_| Error::OUT_OF_MEMORY)?;
        self.detached
            .try_reserve(self.owners.len() + 1)
            .map_err(|_| Error::OUT_OF_MEMORY)?;
        let mut fresh = Borrows::default();
        let state = self.owners.get_mut(&id).unwrap_or(&mut fresh);
        state
            .views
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
        if let Err(e) =
            memory::span(host, address, bytes.len()).and_then(|_| publish(host, Some(view), cookie))
        {
            host.release_mapping(address);
            return Err(e);
        }
        if cookie != 0 {
            self.next = cookie;
            state.contexts.insert(cookie, tag);
        }
        state.views.insert(tag, view);
        if !fresh.views.is_empty() {
            self.owners.insert(id, fresh);
        }
        Ok(0)
    }

    pub(super) fn release(&mut self, host: &mut impl Host, id: u64, cookie: u64, image: bool) {
        let Some(state) = self.owners.get_mut(&id) else {
            return;
        };
        let Ok(key) = u32::try_from(cookie) else {
            return;
        };
        let Some(&tag) = state.contexts.get(&key) else {
            return;
        };
        if image != matches!(tag, Key::Image(_)) {
            return;
        }
        state.contexts.remove(&key);
        let view = state.views.get_mut(&tag).unwrap();
        view.refs -= 1;
        if view.refs == 0 {
            let address = view.address;
            state.views.remove(&tag);
            if state.views.is_empty() {
                self.owners.remove(&id);
            }
            host.release_mapping(address);
        }
    }
}
