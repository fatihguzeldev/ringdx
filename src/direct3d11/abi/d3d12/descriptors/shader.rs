use super::*;
use api::root::{self, Descriptor};

fn wide(bytes: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(bytes[at..at + 8].try_into().unwrap())
}

impl Process {
    pub(super) fn shader_descriptor12(
        &self,
        h: &impl Host,
        d: &api::Device,
        slot: u32,
        a: Arguments<'_>,
    ) -> Result<u64> {
        let (handle, value) = match slot {
            17 => {
                let descriptor = if a[0] == 0 {
                    Descriptor::constant(None)?
                } else {
                    let raw = memory::read::<12>(h, a[0])?;
                    let (buffer, offset) = d.buffer_address(wide(&raw, 0))?;
                    Descriptor::constant(Some((&buffer, offset, memory::at_u32(&raw, 8))))?
                };
                (a[1], descriptor)
            }
            18 => (a[2], self.resource_descriptor12(h, d, a[0], a[1], false)?),
            19 => {
                if a[1] != 0 {
                    return Err(Error::UNSUPPORTED);
                }
                (a[3], self.resource_descriptor12(h, d, a[0], a[2], true)?)
            }
            22 => (
                a[1],
                Descriptor::sampler(root::sampler(&memory::read::<52>(h, a[0])?, false)?),
            ),
            _ => return Err(Error::INVALID_ARGUMENT),
        };
        let (heap, index) = self.explicit.handles.resolve(handle)?;
        if !heap.device.same_object(d) {
            return Err(Error::INVALID_ARGUMENT);
        }
        heap.value.shader()?.write(index, Rc::new(value))?;
        Ok(0)
    }

    fn resource_descriptor12(
        &self,
        h: &impl Host,
        d: &api::Device,
        resource: u64,
        address: u64,
        write: bool,
    ) -> Result<Descriptor> {
        let obj = (resource != 0)
            .then(|| self.explicit_object(h, resource, Interface::Resource12))
            .transpose()?;
        let (texture, buffer) = match &obj {
            Some(Object::Buffer(b)) if b.device().same_device(d.dxgi_device()) => (None, Some(b)),
            Some(Object::Texture(t)) if t.dxgi_device().same_device(d.dxgi_device()) => {
                (Some(t), None)
            }
            None => (None, None),
            _ => return Err(Error::INVALID_ARGUMENT),
        };
        if address == 0 {
            if texture.is_none() {
                return Err(Error::INVALID_ARGUMENT);
            }
            return Ok(Descriptor::texture(texture, write)?);
        }
        let raw = memory::read::<36>(h, address)?;
        let word = |offset| memory::at_u32(&raw, offset);
        let dimension = word(4);
        let format = word(0);
        if !write && word(8) != 0x1688 {
            return Err(Error::UNSUPPORTED);
        }
        let start = if write { 8 } else { 16 };
        if dimension == 1 {
            if texture.is_some() || word(32) > 1 || write && wide(&raw, 24) != 0 {
                return Err(Error::INVALID_ARGUMENT);
            }
            return Ok(Descriptor::buffer(
                buffer,
                write,
                wide(&raw, start),
                word(start + 8),
                word(start + 12),
                format,
                word(32) != 0,
            )?);
        }
        if buffer.is_some()
            || texture.is_some_and(|t| format != 0 && format != t.dxgi_format())
            || texture.is_none() && format == 0
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        match dimension {
            4 if word(start) == 0
                && if write {
                    word(start + 4) == 0
                } else {
                    matches!(word(start + 4), 1 | u32::MAX)
                        && word(start + 8) == 0
                        && word(start + 12) == 0
                } => {}
            6 if !write => {}
            _ => return Err(Error::UNSUPPORTED),
        }
        if texture.is_some_and(|t| (t.sample_count() > 1) != (dimension == 6)) {
            return Err(Error::INVALID_ARGUMENT);
        }
        Ok(Descriptor::texture(texture, write)?)
    }

    pub(in crate::direct3d11::abi::d3d12) fn bind_tables12(
        &self,
        h: &impl Host,
        d: &api::Device,
        state: &mut root::State,
        kind: api::QueueType,
        slot: u32,
        a: Arguments<'_>,
    ) -> Result<()> {
        use api::QueueType::{Bundle, Compute, Direct};
        if !matches!(
            (slot, kind),
            (28, Direct | Compute | Bundle) | (31, Compute | Direct) | (32, Direct | Bundle)
        ) {
            return Err(Error::INVALID_ARGUMENT);
        }
        if slot == 28 {
            let mut heaps = [None, None];
            if a.u32(0) > 2 {
                return Err(Error::INVALID_ARGUMENT);
            }
            for ptr in memory::pointers(h, a[1], a.u32(0))? {
                let Object::Descriptors(heap) =
                    self.explicit_object(h, ptr?, Interface::DescriptorHeap12)?
                else {
                    return Err(Error::INVALID_ARGUMENT);
                };
                if !heap.device.same_object(d) || !heap.value.visible() {
                    return Err(Error::INVALID_ARGUMENT);
                }
                if heaps[heap.value.kind() as usize]
                    .replace(heap.value.shader()?.clone())
                    .is_some()
                {
                    return Err(Error::INVALID_ARGUMENT);
                }
            }
            state.set_heaps(heaps);
        } else {
            let address = a[1].checked_sub(GPU_TAG).ok_or(Error::INVALID_ARGUMENT)?;
            let (heap, index) = self.explicit.handles.resolve(address)?;
            if !heap.device.same_object(d) || !heap.value.visible() {
                return Err(Error::INVALID_ARGUMENT);
            }
            state.table(
                slot == 32,
                a.u32(0),
                heap.value.shader()?.clone(),
                heap.value.kind() == 1,
                index,
            )?;
        }
        Ok(())
    }
}
