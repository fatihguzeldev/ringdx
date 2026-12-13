//! CPU descriptor addresses belong to a process. Descriptors are non-owning.
//! Attachments resolve on record, volatile shader descriptors at submission.
mod attachment;
mod copy;
mod shader;
use super::super::InterfaceRef;
use super::*;
use std::{
    cell::RefCell,
    collections::{BTreeMap, HashMap},
    rc::Weak,
};

const GPU_TAG: u64 = 1 << 63;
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
    pub(super) charge: Rc<crate::graphics::AllocationCharge>,
    start: u64,
    count: u32,
    desc: [u8; 16],
    views: RefCell<HashMap<u32, (InterfaceRef, attachment::View)>>,
    shader: Option<Rc<api::root::Heap>>,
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
                let kind = memory::at_u32(&desc, 0);
                let flags = memory::at_u32(&desc, 8);
                if kind > DSV
                    || flags > 1
                    || flags == 1 && (kind >= RTV || n > if kind == 1 { 2048 } else { 1_000_000 })
                {
                    return Err(Error::INVALID_ARGUMENT);
                }
                if n > 1_000_000 {
                    return Err(Error::OUT_OF_MEMORY);
                }
                let charge = Rc::new(
                    d.dxgi_device()
                        .adapter()
                        .charge(d.process(), u64::from(n) * STEP)?,
                );
                let shader = (kind < RTV)
                    .then(|| api::root::Heap::new(kind == 1, n, Some(charge.clone())))
                    .transpose()?;
                let start = self.explicit.handles.next.max(0x10000);
                let end = start
                    .checked_add(u64::from(n) * STEP)
                    .ok_or(Error::OUT_OF_MEMORY)?;
                if end > GPU_TAG || memory::pointer_bytes(h) == 4 && end > 1 << 32 {
                    return Err(Error::OUT_OF_MEMORY);
                }
                let heap = Child::new(
                    d,
                    Descriptors {
                        charge,
                        desc,
                        start,
                        count: n,
                        views: Default::default(),
                        shader,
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
            15 if a.u32(0) <= DSV => Ok(STEP),
            17..=19 | 22 | 71 => self.shader_descriptor12(h, &d, slot, a),
            23 | 24 => self.explicit.handles.copy(h, &d, slot, a),
            20 | 21 => {
                let depth = slot == 21;
                let (heap, index) = self.explicit.handles.resolve(a[2])?;
                if !heap.device.same_object(&d)
                    || heap.value.kind() != if depth { DSV } else { RTV }
                {
                    return Err(Error::INVALID_ARGUMENT);
                }
                // Capture the identity once: the host can recycle a guest pointer
                // between lookups, but this layout is valid only for this resource.
                let (resource, reference) =
                    self.get_with_reference(h, a[0], Interface::Resource12)?;
                let range = match resource {
                    Public::D3d12(Object::Texture(t))
                        if t.dxgi_device().same_device(d.dxgi_device())
                            && t.flags() & (if depth { 2 } else { 1 }) != 0 =>
                    {
                        attachment::View::Texture(attachment::range(h, &t, a[1], depth)?)
                    }
                    Public::D3d12(Object::Buffer(b)) if !depth => {
                        attachment::buffer_view(h, &d, &b, a[1])?
                    }
                    _ => return Err(Error::INVALID_ARGUMENT),
                };
                let mut views = heap.value.views.borrow_mut();
                views.try_reserve(1).map_err(|_| Error::OUT_OF_MEMORY)?;
                views.insert(index, (reference, range));
                Ok(0)
            }
            _ => Err(Error::UNSUPPORTED),
        }
    }

    pub(in crate::direct3d11::abi) fn render_target12(&self, p: u64) -> Result<api::Attachment> {
        self.attachment12(p, RTV)
    }

    pub(super) fn depth_target12(&self, p: u64) -> Result<api::Attachment> {
        self.attachment12(p, DSV)
    }

    pub(super) fn render_target_range12(
        &self,
        start: u64,
        count: u32,
    ) -> Result<Vec<api::Attachment>> {
        let (heap, index) = self.explicit.handles.resolve(start)?;
        if count > 8 || count > heap.value.count - index || heap.value.kind() != RTV {
            return Err(Error::INVALID_ARGUMENT);
        }
        (index..index + count)
            .map(|i| self.attachment_at12(&heap.value, i))
            .collect()
    }

    fn attachment12(&self, p: u64, kind: u32) -> Result<api::Attachment> {
        let (heap, index) = self.explicit.handles.resolve(p)?;
        if heap.value.kind() != kind {
            return Err(Error::INVALID_ARGUMENT);
        }
        self.attachment_at12(&heap.value, index)
    }

    fn attachment_at12(&self, heap: &Descriptors, index: u32) -> Result<api::Attachment> {
        let views = heap.views.borrow();
        let (reference, range) = views.get(&index).ok_or(Error::INVALID_ARGUMENT)?;
        match (self.object(*reference)?, range) {
            (Public::D3d12(Object::Texture(t)), attachment::View::Texture(range)) => {
                Ok(t.attachment(*range)?)
            }
            (Public::D3d12(Object::Buffer(b)), attachment::View::Buffer(range)) => {
                Ok(range.clone().bind(b).into())
            }
            _ => Err(Error::INVALID_ARGUMENT),
        }
    }
}

impl Descriptors {
    fn visible(&self) -> bool {
        memory::at_u32(&self.desc, 8) == 1
    }
    fn shader(&self) -> Result<&Rc<api::root::Heap>> {
        self.shader.as_ref().ok_or(Error::INVALID_ARGUMENT)
    }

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
            10 => memory::bytes(
                h,
                out,
                &(if self.visible() {
                    self.start | GPU_TAG
                } else {
                    0
                })
                .to_le_bytes(),
            )?,
            _ => return Err(Error::UNSUPPORTED),
        };
        Ok(out)
    }
}
