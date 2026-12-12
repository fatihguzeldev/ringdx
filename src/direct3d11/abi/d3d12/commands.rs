use super::*;
use api::{IndirectOperation, ResourceState, Transition};
use std::cell::RefCell;

pub(in crate::direct3d11::abi) struct Child<T> {
    pub(super) device: api::Device,
    pub(super) value: T,
}
impl<T> Child<T> {
    pub(super) fn new(device: api::Device, value: T) -> Rc<Self> {
        Rc::new(Self { device, value })
    }
}

fn narrow(n: u64) -> Result<u32> {
    n.try_into().map_err(|_| Error::INVALID_ARGUMENT)
}

pub(super) fn pointers(
    host: &impl Host,
    address: u64,
    n: u32,
) -> Result<impl Iterator<Item = Result<u64>> + '_> {
    let size = memory::pointer_bytes(host);
    let len = size
        .checked_mul(n as usize)
        .ok_or(Error::INVALID_ARGUMENT)?;
    if len != 0 {
        memory::span(host, address, len)?;
        host.validate_read(address, len)?;
    }
    Ok((0..n).map(move |i| memory::pointer(host, address + u64::from(i) * size as u64)))
}

enum Barrier {
    Transition(Object, ResourceState, ResourceState, Transition),
    Alias(api::Buffer, api::Buffer),
}

impl Process {
    fn buffer12(&self, h: &impl Host, p: u64) -> Result<api::Buffer> {
        match self.explicit_object(h, p, Interface::Resource12)? {
            Object::Buffer(b) => Ok(b),
            _ => Err(Error::INVALID_ARGUMENT),
        }
    }

    fn allocator12(&self, h: &impl Host, p: u64) -> Result<Rc<Child<api::CommandAllocator>>> {
        match self.explicit_object(h, p, Interface::CommandAllocator12)? {
            Object::Allocator(a) => Ok(a),
            _ => Err(Error::INVALID_ARGUMENT),
        }
    }

    pub(super) fn create_commands(
        &mut self,
        h: &mut impl Host,
        d: api::Device,
        slot: u32,
        a: Arguments<'_>,
    ) -> Result<u64> {
        let (object, index) = match slot {
            9 => {
                let allocator = d.create_command_allocator(kind(a.u32(0))?)?;
                (Object::Allocator(Child::new(d, allocator)), 1)
            }
            12 => {
                let allocator = self.allocator12(h, a[2])?;
                if kind(a.u32(1))? != allocator.value.kind() {
                    return Err(Error::INVALID_ARGUMENT);
                }
                if a[3] != 0 {
                    return Err(Error::UNSUPPORTED);
                }
                let list = d.create_command_list(a.u32(0), &allocator.value)?;
                (Object::List(Child::new(d, RefCell::new(list))), 4)
            }
            41 => {
                if a[1] != 0 {
                    return Err(Error::UNSUPPORTED);
                }
                let width = memory::pointer_bytes(h);
                let desc = memory::read_vec(h, a[0], if width == 8 { 24 } else { 16 })?;
                if memory::at_u32(&desc, 4) != 1 {
                    return Err(Error::UNSUPPORTED);
                }
                let arg = memory::read::<16>(h, memory::at_pointer(h, &desc, 8))?;
                let op = match memory::at_u32(&arg, 0) {
                    0 => IndirectOperation::Draw,
                    1 => IndirectOperation::DrawIndexed,
                    2 => IndirectOperation::Dispatch,
                    _ => return Err(Error::UNSUPPORTED),
                };
                let signature = d.create_command_signature(
                    op,
                    memory::at_u32(&desc, 0),
                    memory::at_u32(&desc, 8 + width),
                )?;
                (Object::Signature(Child::new(d, signature)), 2)
            }
            _ => return Err(Error::UNSUPPORTED),
        };
        if a[index + 1] == 0 {
            return Err(super::super::POINTER);
        }
        self.publish12(h, a[index], a[index + 1], object)
    }

    pub(super) fn execute_lists(
        &self,
        h: &impl Host,
        renderer: &mut impl Renderer,
        q: &api::CommandQueue,
        a: Arguments<'_>,
    ) -> Result<u64> {
        let pointers = pointers(h, a[1], a.u32(0))?;
        let mut held = Vec::new();
        held.try_reserve_exact(a.u32(0) as usize)
            .map_err(|_| Error::OUT_OF_MEMORY)?;
        for ptr in pointers {
            let Object::List(list) = self.explicit_object(h, ptr?, Interface::CommandList12)?
            else {
                return Err(Error::INVALID_ARGUMENT);
            };
            held.push(list);
        }
        let guards = held
            .iter()
            .map(|l| l.value.try_borrow().map_err(|_| Error::INVALID_CALL))
            .collect::<Result<Vec<_>>>()?;
        let lists: Vec<_> = guards.iter().map(|g| &**g).collect();
        q.execute_command_lists(&lists)?;
        drop(guards);
        q.device().submit(renderer)?;
        Ok(0)
    }

    pub(super) fn command_list12(
        &self,
        h: &impl Host,
        list: &Child<RefCell<api::CommandList>>,
        slot: u32,
        a: Arguments<'_>,
    ) -> Result<u64> {
        let mut list = list
            .value
            .try_borrow_mut()
            .map_err(|_| Error::INVALID_CALL)?;
        match slot {
            8 => return Ok(kind_id(list.kind()).into()),
            9 => list.close()?,
            10 => {
                if a[1] != 0 {
                    return Err(Error::UNSUPPORTED);
                }
                list.reset(&self.allocator12(h, a[0])?.value)?;
            }
            12 => list.draw_instanced(interval(a.u32(2), a.u32(0))?, interval(a.u32(3), a.u32(1))?),
            13 => list.draw_indexed_instanced(
                interval(a.u32(2), a.u32(0))?,
                interval(a.u32(4), a.u32(1))?,
                a.u32(3) as i32,
            ),
            14 => list.dispatch([a.u32(0), a.u32(1), a.u32(2)]),
            15 => list.copy_buffer_region(
                &self.buffer12(h, a[0])?,
                narrow(a[1])?,
                &self.buffer12(h, a[2])?,
                narrow(a[3])?,
                narrow(a[4])?,
            ),
            17 => {
                let dst = self.buffer12(h, a[0])?;
                let src = self.buffer12(h, a[1])?;
                if dst.size() != src.size() {
                    return Err(Error::INVALID_ARGUMENT);
                }
                list.copy_buffer_region(&dst, 0, &src, 0, src.size());
            }
            26 => self.record_barriers(h, &mut list, a.u32(0), a[1])?,
            27 => {
                let Object::List(bundle) =
                    self.explicit_object(h, a[0], Interface::GraphicsCommandList12)?
                else {
                    return Err(Error::INVALID_ARGUMENT);
                };
                let bundle = bundle.value.try_borrow().map_err(|_| Error::INVALID_CALL)?;
                list.execute_bundle(&bundle);
            }
            46 => {
                if a.u32(0) != 1 || a[3] != 0 {
                    return Err(Error::UNSUPPORTED);
                }
                list.set_render_target(&self.render_target12(memory::pointer(h, a[1])?)?);
            }
            48 => {
                if a.u32(2) != 0 {
                    return Err(Error::UNSUPPORTED);
                }
                let target = self.render_target12(a[0])?;
                let bytes = memory::read::<16>(h, a[1])?;
                list.clear_render_target(
                    &target,
                    std::array::from_fn(|i| f32::from_bits(memory::at_u32(&bytes, i * 4))),
                );
            }
            59 => {
                let Object::Signature(sig) =
                    self.explicit_object(h, a[0], Interface::CommandSignature12)?
                else {
                    return Err(Error::INVALID_ARGUMENT);
                };
                let args = self.buffer12(h, a[2])?;
                let count = if a[4] == 0 {
                    None
                } else {
                    Some((self.buffer12(h, a[4])?, narrow(a[5])?))
                };
                list.execute_indirect(
                    &sig.value,
                    a.u32(1),
                    &args,
                    narrow(a[3])?,
                    count.as_ref().map(|(b, n)| (b, *n)),
                );
            }
            _ => return Err(Error::UNSUPPORTED),
        }
        Ok(0)
    }

    fn record_barriers(
        &self,
        h: &impl Host,
        list: &mut api::CommandList,
        n: u32,
        base: u64,
    ) -> Result<()> {
        if n == 0 {
            return Ok(());
        }
        let width = memory::pointer_bytes(h);
        let stride: usize = if width == 8 { 32 } else { 24 };
        let len = stride
            .checked_mul(n as usize)
            .ok_or(Error::INVALID_ARGUMENT)?;
        let bytes = memory::read_vec(h, base, len)?;
        let mut batch = Vec::new();
        batch
            .try_reserve_exact(n as usize)
            .map_err(|_| Error::OUT_OF_MEMORY)?;
        for raw in bytes.chunks_exact(stride) {
            let word = |i| memory::at_u32(raw, i);
            let ptr = |i| memory::at_pointer(h, raw, i);
            let transition = match word(4) {
                0 => Transition::Full,
                1 => Transition::Begin,
                2 => Transition::End,
                _ => return Err(Error::INVALID_ARGUMENT),
            };
            batch.push(match word(0) {
                0 => {
                    if !matches!(word(8 + width), 0 | u32::MAX) {
                        return Err(Error::INVALID_ARGUMENT);
                    }
                    let resource = self.explicit_object(h, ptr(8), Interface::Resource12)?;
                    Barrier::Transition(
                        resource,
                        ResourceState(word(12 + width)),
                        ResourceState(word(16 + width)),
                        transition,
                    )
                }
                1 if transition == Transition::Full => {
                    Barrier::Alias(self.buffer12(h, ptr(8))?, self.buffer12(h, ptr(8 + width))?)
                }
                _ => return Err(Error::UNSUPPORTED),
            });
        }
        for barrier in batch {
            match barrier {
                Barrier::Transition(Object::Buffer(b), from, to, flag) => {
                    list.transition_buffer(&b, from, to, flag)
                }
                Barrier::Transition(Object::Texture(t), from, to, flag) => {
                    list.transition_texture(&t, from, to, flag)
                }
                Barrier::Alias(before, after) => list.aliasing_barrier(&before, &after),
                _ => return Err(Error::INVALID_ARGUMENT),
            }
        }
        Ok(())
    }
}
fn interval(first: u32, count: u32) -> Result<std::ops::Range<u32>> {
    Ok(first..first.checked_add(count).ok_or(Error::INVALID_ARGUMENT)?)
}
