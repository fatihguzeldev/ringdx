//! CPU descriptor addresses belong to a process. Descriptors are non-owning.
//! A recorded command resolves its resource immediately and keeps the backing.
use super::super::InterfaceRef;
use super::*;
use std::{
    cell::RefCell,
    collections::{BTreeMap, HashMap},
    rc::Weak,
};

const RTV: u32 = 2;
const DSV: u32 = 3;
const STEP: u64 = 32;
type Heap = Child<Descriptors>;

#[derive(Default)]
pub(super) struct Handles {
    next: u64,
    heaps: BTreeMap<u64, Weak<Heap>>,
}

pub(in crate::direct3d11::abi) struct Descriptors {
    start: u64,
    count: u32,
    desc: [u8; 16],
    views: RefCell<HashMap<u32, InterfaceRef>>,
}

impl Bindings {
    pub(in crate::direct3d11::abi) fn release_heap(&mut self, heap: &Heap) {
        self.handles.heaps.remove(&heap.value.start);
    }

    #[cfg(test)]
    pub(in crate::direct3d11::abi) fn descriptor_heap_count(&self) -> usize {
        self.handles.heaps.len()
    }
}

impl Handles {
    fn resolve(&self, address: u64) -> Result<(Rc<Heap>, u32)> {
        let (&base, weak) = self
            .heaps
            .range(..=address)
            .next_back()
            .ok_or(Error::INVALID_ARGUMENT)?;
        let heap = weak.upgrade().ok_or(Error::INVALID_ARGUMENT)?;
        let off = address - base;
        if !off.is_multiple_of(STEP) || off / STEP >= u64::from(heap.value.count) {
            return Err(Error::INVALID_ARGUMENT);
        }
        Ok((heap, (off / STEP) as u32))
    }
}

impl Process {
    pub(super) fn descriptors12(
        &mut self,
        h: &mut impl Host,
        d: api::Device,
        slot: u32,
        a: Arguments<'_>,
    ) -> Result<u64> {
        match slot {
            14 => {
                let desc = memory::read::<16>(h, a[0])?;
                let n = memory::at_u32(&desc, 4);
                if n == 0 || memory::at_u32(&desc, 12) > 1 {
                    return Err(Error::INVALID_ARGUMENT);
                }
                if !matches!(memory::at_u32(&desc, 0), RTV | DSV) || memory::at_u32(&desc, 8) != 0 {
                    return Err(Error::UNSUPPORTED);
                }
                let start = self.explicit.handles.next.max(0x10000);
                let end = start
                    .checked_add(u64::from(n) * STEP)
                    .ok_or(Error::OUT_OF_MEMORY)?;
                if memory::pointer_bytes(h) == 4 && end > 1 << 32 {
                    return Err(Error::OUT_OF_MEMORY);
                }
                let heap = Child::new(
                    d,
                    Descriptors {
                        desc,
                        start,
                        count: n,
                        views: Default::default(),
                    },
                );
                let result = self.publish12(h, a[1], a[2], Object::Descriptors(heap.clone()))?;
                if result == 0 {
                    let handles = &mut self.explicit.handles;
                    handles.next = end;
                    handles.heaps.insert(start, Rc::downgrade(&heap));
                }
                Ok(result)
            }
            15 if matches!(a.u32(0), RTV | DSV) => Ok(STEP),
            20 | 21 => {
                let depth = slot == 21;
                let (heap, index) = self.explicit.handles.resolve(a[2])?;
                if !heap.device.same_object(&d)
                    || heap.value.kind() != if depth { DSV } else { RTV }
                {
                    return Err(Error::INVALID_ARGUMENT);
                }
                let Object::Texture(t) = self.explicit_object(h, a[0], Interface::Resource12)?
                else {
                    return Err(Error::INVALID_ARGUMENT);
                };
                if !t.dxgi_device().same_device(d.dxgi_device())
                    || t.flags() & (if depth { 2 } else { 1 }) == 0
                {
                    return Err(Error::INVALID_ARGUMENT);
                }
                if a[1] != 0 {
                    let raw = memory::read::<16>(h, a[1])?;
                    let word = |i| memory::at_u32(&raw, i);
                    let ms = t.sample_count() > 1;
                    let dimension = match (depth, ms) {
                        (false, false) => 4,
                        (false, true) => 6,
                        (true, false) => 3,
                        (true, true) => 5,
                    };
                    if word(0) != 0 && word(0) != t.dxgi_format()
                        || word(4) != dimension
                        || (depth || !ms) && word(8) != 0
                        || !ms && word(12) != 0
                    {
                        return Err(Error::UNSUPPORTED);
                    }
                }
                let mut views = heap.value.views.borrow_mut();
                views.try_reserve(1).map_err(|_| Error::OUT_OF_MEMORY)?;
                views.insert(index, h.interface(a[0])?);
                Ok(0)
            }
            _ => Err(Error::UNSUPPORTED),
        }
    }

    pub(in crate::direct3d11::abi) fn render_target12(&self, p: u64) -> Result<api::Texture> {
        self.attachment12(p, RTV)
    }

    pub(super) fn depth_target12(&self, p: u64) -> Result<api::Texture> {
        self.attachment12(p, DSV)
    }

    pub(super) fn render_target_range12(
        &self,
        start: u64,
        count: u32,
    ) -> Result<Vec<api::Texture>> {
        let (heap, index) = self.explicit.handles.resolve(start)?;
        if count > 8 || count > heap.value.count - index || heap.value.kind() != RTV {
            return Err(Error::INVALID_ARGUMENT);
        }
        (index..index + count)
            .map(|i| self.attachment_at12(&heap.value, i))
            .collect()
    }

    fn attachment12(&self, p: u64, kind: u32) -> Result<api::Texture> {
        let (heap, index) = self.explicit.handles.resolve(p)?;
        if heap.value.kind() != kind {
            return Err(Error::INVALID_ARGUMENT);
        }
        self.attachment_at12(&heap.value, index)
    }

    fn attachment_at12(&self, heap: &Descriptors, index: u32) -> Result<api::Texture> {
        let reference = *heap
            .views
            .borrow()
            .get(&index)
            .ok_or(Error::INVALID_ARGUMENT)?;
        let Public::D3d12(Object::Texture(target)) = self.object(reference)? else {
            return Err(Error::INVALID_ARGUMENT);
        };
        Ok(target.clone())
    }
}

impl Descriptors {
    fn kind(&self) -> u32 {
        memory::at_u32(&self.desc, 0)
    }

    pub(super) fn get(&self, h: &mut impl Host, slot: u32, out: u64) -> Result<u64> {
        match slot {
            8 => memory::bytes(h, out, &self.desc)?,
            9 => memory::bytes(
                h,
                out,
                &self.start.to_le_bytes()[..memory::pointer_bytes(h)],
            )?,
            10 => memory::bytes(h, out, &[0; 8])?,
            _ => return Err(Error::UNSUPPORTED),
        };
        Ok(out)
    }
}
