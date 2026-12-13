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
            71 => {
                let Object::Feedback(map) = self.explicit_object(h, a[1], Interface::Resource12)?
                else {
                    return Err(Error::INVALID_ARGUMENT);
                };
                if !map.device().same_device(d.dxgi_device()) {
                    return Err(Error::INVALID_ARGUMENT);
                }
                let paired = if a[0] == 0 {
                    None
                } else {
                    let Object::Texture(texture) =
                        self.explicit_object(h, a[0], Interface::Resource12)?
                    else {
                        return Err(Error::INVALID_ARGUMENT);
                    };
                    Some(texture)
                };
                (a[2], Descriptor::feedback(&map, paired.as_ref())?)
            }
            17 => {
                let descriptor = if a[0] == 0 {
                    Descriptor::constant(None)?
                } else {
                    let raw = memory::read::<12>(h, a[0])?;
                    let size = memory::at_u32(&raw, 8);
                    let (buffer, offset) = d.buffer_view_at(wide(&raw, 0), size, false)?;
                    Descriptor::constant(Some((&buffer, offset, size)))?
                };
                (a[1], descriptor)
            }
            18 => (
                a[2],
                self.resource_descriptor12(h, d, a[0], a[1], false, 0)?,
            ),
            19 => (
                a[3],
                self.resource_descriptor12(h, d, a[0], a[2], true, a[1])?,
            ),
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
        counter: u64,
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
        if counter != 0 && buffer.is_none() {
            return Err(Error::INVALID_ARGUMENT);
        }
        if address == 0 {
            let texture = texture.ok_or(Error::INVALID_ARGUMENT)?;
            if texture.format().is_depth() || texture.dxgi_format() != texture.attachment_format() {
                return Err(Error::INVALID_ARGUMENT);
            }
            return Ok(Descriptor::texture(texture, write)?);
        }
        let raw = memory::read::<36>(h, address)?;
        let word = |offset| memory::at_u32(&raw, offset);
        let dimension = word(4);
        let format = word(0);
        use crate::graphics::modern::ComponentMapping;
        let components = if write {
            ComponentMapping::default()
        } else {
            ComponentMapping::new(word(8)).ok_or(Error::INVALID_ARGUMENT)?
        };
        let start = if write { 8 } else { 16 };
        if dimension == 1 {
            if texture.is_some() || word(32) > 1 || write && counter == 0 && wide(&raw, 24) != 0 {
                return Err(Error::INVALID_ARGUMENT);
            }
            let descriptor = Descriptor::buffer(
                buffer,
                (!write).then_some(components),
                wide(&raw, start),
                word(start + 8),
                word(start + 12),
                format,
                word(32) != 0,
            )?;
            if counter == 0 {
                return Ok(descriptor);
            }
            let Object::Buffer(word) = self.explicit_object(h, counter, Interface::Resource12)?
            else {
                return Err(Error::INVALID_ARGUMENT);
            };
            return Ok(descriptor.with_counter(&word, wide(&raw, 24))?);
        }
        if buffer.is_some() || texture.is_none() && format == 0 {
            return Err(Error::INVALID_ARGUMENT);
        }
        use crate::graphics::modern::TextureAspect;
        use crate::shaders::dxbc::TextureDimension as Dim;
        let dimension = match dimension {
            2 => Dim::D1,
            3 => Dim::D1Array,
            4 => Dim::D2,
            5 => Dim::D2Array,
            6 => Dim::D2Ms,
            7 => Dim::D2MsArray,
            8 => Dim::D3,
            9 => Dim::Cube,
            10 => Dim::CubeArray,
            _ => return Err(Error::UNSUPPORTED),
        };
        let Some(texture) = texture else {
            return Ok(Descriptor::null_texture(write, dimension, format)?);
        };
        let aspect = texture.aspect(format)?;
        let format = if aspect == TextureAspect::Color {
            texture.view_format(format)?
        } else {
            texture.format()
        };
        let plane = u32::from(aspect == TextureAspect::Stencil);
        if write {
            let (layer, layers) = match dimension {
                Dim::D1 => (0, 1),
                Dim::D2 if word(12) == 0 => (0, 1),
                Dim::D1Array | Dim::D3 => (word(12), word(16)),
                Dim::D2Array if word(20) == 0 => (word(12), word(16)),
                _ => return Err(Error::UNSUPPORTED),
            };
            let range = api::texture::SampleRange {
                format,
                components,
                dimension,
                aspect,
                mip: word(8),
                levels: 1,
                layer,
                layers,
                min_lod: 0.,
            };
            return Ok(Descriptor::texture_view(texture, true, range)?);
        }
        let (layer, layers, min_lod) = match dimension {
            Dim::D1 => (0, 1, word(24)),
            Dim::D3 => (0, u32::MAX, word(24)),
            Dim::D2 if word(24) == plane => (0, 1, word(28)),
            Dim::D1Array => (word(24), word(28), word(32)),
            Dim::D2Array if word(32) == plane => (
                word(24),
                word(28),
                u32::from_le_bytes(memory::read(
                    h,
                    address.checked_add(36).ok_or(Error::INVALID_ARGUMENT)?,
                )?),
            ),
            Dim::D2Ms => (0, 1, 0),
            Dim::D2MsArray => (word(16), word(20), 0),
            Dim::Cube => (0, 6, word(24)),
            Dim::CubeArray => (
                word(24),
                word(28).checked_mul(6).ok_or(Error::INVALID_ARGUMENT)?,
                word(32),
            ),
            _ => return Err(Error::UNSUPPORTED),
        };
        let (mip, levels) = if dimension.is_multisampled() {
            (0, 1)
        } else {
            (word(16), word(20))
        };
        let range = api::texture::SampleRange {
            format,
            components,
            dimension,
            aspect,
            mip,
            levels,
            layer,
            layers,
            min_lod: f32::from_bits(min_lod),
        };
        Ok(Descriptor::texture_view(texture, false, range)?)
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
            state.set_heaps(kind, heaps)?;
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

impl Process {
    pub(in crate::direct3d11::abi::d3d12) fn clear_uav12(
        &self,
        h: &impl Host,
        list: &mut api::CommandList,
        state: &root::State,
        float: bool,
        a: Arguments<'_>,
    ) -> Result<()> {
        let address = a[0].checked_sub(GPU_TAG).ok_or(Error::INVALID_ARGUMENT)?;
        let (gpu, index) = self.explicit.handles.resolve(address)?;
        let (cpu, source) = self.explicit.handles.resolve(a[1])?;
        if cpu.value.visible() || !gpu.value.visible() || !gpu.device.same_object(&cpu.device) {
            return Err(Error::INVALID_ARGUMENT);
        }
        let heap = gpu.value.charge.clone();
        let gpu = state.current_uav(gpu.value.shader()?, index)?;
        let cpu = cpu.value.shader()?.read(source)?;
        let resource = self.explicit_object(h, a[2], Interface::Resource12)?;
        let target = match &resource {
            Object::Feedback(m) => root::UavResource::Feedback(m),
            Object::Buffer(b) => root::UavResource::Buffer(b),
            Object::Texture(t) => root::UavResource::Texture(t),
            _ => return Err(Error::INVALID_ARGUMENT),
        };
        let values = memory::read::<16>(h, a[3])?;
        let mut rects = Vec::new();
        let count = a.u32(4) as usize;
        if count > 0 {
            let len = count.checked_mul(16).ok_or(Error::INVALID_ARGUMENT)?;
            let bytes = memory::read_vec(h, a[5], len)?;
            rects
                .try_reserve_exact(count)
                .map_err(|_| Error::OUT_OF_MEMORY)?;
            for r in bytes.chunks_exact(16) {
                rects.push(crate::graphics::Rect {
                    left: memory::at_u32(r, 0),
                    top: memory::at_u32(r, 4),
                    right: memory::at_u32(r, 8),
                    bottom: memory::at_u32(r, 12),
                });
            }
        }
        Ok(list.clear_uav(
            [&cpu, &gpu],
            heap,
            target,
            std::array::from_fn(|i| memory::at_u32(&values, i * 4)),
            float,
            rects,
        )?)
    }
}
