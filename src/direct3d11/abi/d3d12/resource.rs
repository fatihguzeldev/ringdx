use super::*;
use crate::direct3d11::abi::BufferMapping12;
use api::{HeapType, ResourceState};
use std::ops::Range;

pub(super) struct ActiveMap {
    grant: BufferMapping12,
    maps: Vec<api::MappedBuffer>,
}

impl Bindings {
    pub(in crate::direct3d11::abi) fn release_resource(&mut self, id: u64) {
        self.maps.remove(&id);
    }
}

fn range(host: &impl Host, address: u64, size: u32) -> Result<Option<Range<u32>>> {
    if address == 0 {
        return Ok(None);
    }
    let width = memory::pointer_bytes(host);
    memory::span(host, address, 2 * width)?;
    let start = memory::pointer(host, address)?;
    let end = memory::pointer(host, address + width as u64)?;
    if end <= start {
        return Ok(Some(0..0));
    }
    if end > u64::from(size) {
        return Err(Error::INVALID_ARGUMENT);
    }
    Ok(Some(start as u32..end as u32))
}

pub(super) fn sampling(desc: &[u8]) -> Result<crate::graphics::modern::Sampling> {
    use crate::graphics::modern::{SamplePattern, Sampling};
    let quality = memory::at_u32(desc, 40);
    if quality != 0 && memory::at_u32(desc, 0) != 3 {
        return Err(Error::INVALID_ARGUMENT);
    }
    Ok(Sampling {
        count: memory::at_u32(desc, 36),
        pattern: SamplePattern::from_quality(quality).ok_or(Error::UNSUPPORTED)?,
    })
}

fn heap_type(kind: HeapType) -> u32 {
    match kind {
        HeapType::Default => 1,
        HeapType::Upload => 2,
        HeapType::Readback => 3,
    }
}

pub(super) fn read_desc(h: &impl Host, address: u64, extended: bool) -> Result<[u8; 64]> {
    if extended {
        return memory::read(h, address);
    }
    let mut desc = [0; 64];
    desc[..52].copy_from_slice(&memory::read::<52>(h, address)?);
    Ok(desc)
}

pub(super) fn feedback(desc: &[u8]) -> Result<Option<api::feedback::Description>> {
    let at = |i| memory::at_u32(desc, i);
    let region = if desc.len() == 64 {
        [at(52), at(56), at(60)]
    } else {
        [0; 3]
    };
    if !matches!(at(32), api::feedback::MIN_MIP | api::feedback::REGION_USED) {
        return if region == [0; 3] {
            Ok(None)
        } else {
            Err(Error::INVALID_ARGUMENT)
        };
    }
    if at(12) != 0 || at(20) != 0 || at(36) != 1 || at(40) != 0 || at(44) != 0 {
        return Err(Error::INVALID_ARGUMENT);
    }
    Ok(Some(api::feedback::Description::new(
        layout(desc),
        region,
        at(48),
        u64::from(at(8)),
    )?))
}

fn description(obj: &Object) -> Result<[u8; 64]> {
    let mut desc = [0; 64];
    let (dimension, width, height, format, layout, flags): (u32, u32, u32, u32, u32, u32) =
        match obj {
            Object::Buffer(b) => (1, b.size(), 1, 0, 1, b.flags()),
            Object::Feedback(map) => {
                let d = map.description();
                desc[8..16].copy_from_slice(&d.alignment.to_le_bytes());
                for (part, n) in desc[52..].chunks_exact_mut(4).zip(d.region) {
                    part.copy_from_slice(&n.to_le_bytes());
                }
                (3, d.shape.width, d.shape.height, d.shape.format, 0, d.flags)
            }
            Object::Texture(t) => {
                let [w, h] = t.extent();
                desc[40..44].copy_from_slice(&(t.sample_pattern() as u32).to_le_bytes());
                let layout = if api::Reserved::Texture(t).layout().is_ok() {
                    2
                } else {
                    0
                };
                (
                    t.layout().dimension,
                    w,
                    h,
                    t.dxgi_format(),
                    layout,
                    t.flags(),
                )
            }
            _ => return Err(NO_INTERFACE),
        };
    for (offset, value) in [
        (0, dimension),
        (16, width),
        (24, height),
        (
            28,
            match obj {
                Object::Texture(t) => t.layout().layers | t.layout().mips << 16,
                Object::Feedback(m) => {
                    m.description().shape.layers | m.description().shape.mips << 16
                }
                _ => 0x10001,
            },
        ),
        (32, format),
        (
            36,
            if let Object::Texture(t) = obj {
                t.sample_count()
            } else {
                1
            },
        ),
        (44, layout),
        (48, flags),
    ] {
        desc[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
    }
    Ok(desc)
}

pub(super) fn validate_clear(host: &impl Host, desc: &[u8], address: u64) -> Result<()> {
    let at = |offset| memory::at_u32(desc, offset);
    if address != 0 {
        // The optimized clear value is a hint, not initial pixel data.
        let clear = memory::read::<20>(host, address)?;
        let format = memory::at_u32(&clear, 0);
        let valid = if at(48) & 2 != 0 {
            layout(desc).depth_format() == format
        } else if let Some(family) = crate::graphics::modern::ColorFamily::from_dxgi(at(32)) {
            family.typed_view(format).is_some()
        } else {
            at(32) == format
        };
        if at(48) & 3 == 0 || !valid {
            return Err(Error::INVALID_ARGUMENT);
        }
    }
    Ok(())
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Creation {
    Legacy,
    Extended,
    Enhanced,
}

impl Creation {
    pub(super) fn state(self, raw: u32, kind: HeapType) -> ResourceState {
        if self != Self::Enhanced {
            return ResourceState(raw);
        }
        match kind {
            HeapType::Default => ResourceState::COMMON,
            HeapType::Upload => ResourceState::GENERIC_READ,
            HeapType::Readback => ResourceState::COPY_DEST,
        }
    }

    // Install the layout on every new plane before any guest reference or
    // validation-only success is published. Buffers have no texture layout.
    pub(super) fn initialize(self, raw: u32, object: &Object) -> Result<()> {
        if self == Self::Enhanced {
            match object {
                Object::Buffer(_) if raw == api::enhanced::UNDEFINED => (),
                Object::Texture(t) => t.initial_layout(raw)?,
                Object::Feedback(m) => m.initial_layout(raw)?,
                _ => return Err(Error::INVALID_ARGUMENT),
            }
        }
        Ok(())
    }
}

impl Process {
    pub(super) fn committed_resource(
        &mut self,
        host: &mut impl Host,
        device: &api::Device,
        a: Arguments<'_>,
        creation: Creation,
    ) -> Result<u64> {
        let heap = memory::read::<20>(host, a[0])?;
        let desc = read_desc(host, a[2], creation != Creation::Legacy)?;
        let map = feedback(&desc)?;
        let at = |offset| memory::at_u32(&desc, offset);
        let kind = heap::properties(&heap)?;
        if map.is_none() && a.u32(1) & !api::CREATE_NOT_RESIDENT != 0
            || !matches!((at(8), at(36)), (0, _) | (65536, 1) | (4194304, 2..))
            || at(12) != 0
        {
            return Err(Error::UNSUPPORTED);
        }
        if at(20) != 0 || at(16) == 0 || at(24) == 0 {
            return Err(Error::INVALID_ARGUMENT);
        }
        let initial = creation.state(a.u32(3), kind);
        if a[6] != 0 {
            memory::validate_output(host, a[6], memory::pointer_bytes(host))?;
        }
        if !Interface::Resource12_2.derives(memory::iid(host, a[5])?) {
            return Err(NO_INTERFACE);
        }
        let obj = if let Some(map) = map {
            if kind != HeapType::Default || a[4] != 0 {
                return Err(Error::INVALID_ARGUMENT);
            }
            Object::Feedback(device.create_feedback(map, a.u32(1), initial)?)
        } else {
            match at(0) {
                1 if a[4] == 0 && heap::buffer(&desc) => Object::Buffer(
                    device.committed_buffer_with_flags(kind, at(16), initial, at(48), a.u32(1))?,
                ),
                2..=4 if kind == HeapType::Default && at(44) == 0 => {
                    validate_clear(host, &desc, a[4])?;
                    Object::Texture(device.committed_texture_with_flags(
                        layout(&desc),
                        sampling(&desc)?,
                        at(48),
                        initial,
                        a.u32(1),
                    )?)
                }
                _ => return Err(Error::UNSUPPORTED),
            }
        };
        creation.initialize(a.u32(3), &obj)?;
        self.publish12(host, a[5], a[6], obj)
    }

    pub(super) async fn resource12(
        &mut self,
        host: &mut impl Host,
        renderer: &mut impl Renderer,
        id: u64,
        obj: Object,
        slot: u32,
        a: Arguments<'_>,
    ) -> Result<u64> {
        match slot {
            8 | 9 => {
                let Object::Buffer(buffer) = obj else {
                    return Err(Error::INVALID_ARGUMENT);
                };
                if a.u32(0) != 0 || buffer.heap_type() == HeapType::Default {
                    return Err(Error::INVALID_ARGUMENT);
                }
                let range = range(host, a[1], buffer.size())?;
                let maps = &mut self.explicit.maps;
                if slot == 9 {
                    let active = maps.get_mut(&id).ok_or(Error::INVALID_CALL)?;
                    active
                        .maps
                        .last()
                        .ok_or(Error::INVALID_CALL)?
                        .unmap(range)?;
                    active.maps.pop();
                    if active.maps.is_empty() {
                        maps.remove(&id);
                    }
                    return Ok(0);
                }
                let n = memory::pointer_bytes(host);
                if a[2] != 0 {
                    memory::validate_output(host, a[2], n)?;
                }
                maps.try_reserve(1).map_err(|_| Error::OUT_OF_MEMORY)?;
                let upload = buffer.heap_type() == HeapType::Upload;
                let mut fresh = None;
                let (active, range) = if let Some(active) = maps.get_mut(&id) {
                    (active, if upload { Some(0..0) } else { range })
                } else {
                    let grant = host.d3d12_buffer_mapping(buffer.size(), upload)?;
                    memory::span(host, grant.address, buffer.size() as usize)?;
                    fresh = Some(ActiveMap {
                        grant,
                        maps: Vec::new(),
                    });
                    (fresh.as_mut().unwrap(), range)
                };
                active
                    .maps
                    .try_reserve(1)
                    .map_err(|_| Error::OUT_OF_MEMORY)?;
                let map = buffer
                    .map(renderer, range, active.grant.lease.clone())
                    .await?;
                if a[2] != 0 {
                    memory::bytes(host, a[2], &active.grant.address.to_le_bytes()[..n])?;
                }
                active.maps.push(map);
                if let Some(new) = fresh {
                    maps.insert(id, new);
                }
                Ok(0)
            }
            10 | 16 => {
                let mut desc = description(&obj)?;
                let length = if slot == 10 {
                    desc[52..56].fill(0);
                    56
                } else {
                    64
                };
                memory::bytes(host, a[0], &desc[..length])?;
                Ok(a[0])
            }
            11 => Ok(match obj {
                Object::Buffer(b) => b.gpu_virtual_address(),
                _ => 0,
            }),
            14 => {
                if !matches!(obj, Object::Feedback(_)) && obj.tile_resource()?.layout().is_ok() {
                    return Err(Error::INVALID_ARGUMENT);
                }
                let (kind, flags) = match obj {
                    Object::Buffer(b) => (b.heap_type(), b.heap_flags()),
                    Object::Texture(t) => (HeapType::Default, t.heap_flags()),
                    Object::Feedback(m) => (HeapType::Default, m.heap_flags()),
                    _ => (HeapType::Default, 0),
                };
                let mut props = [0u8; 20];
                props[..4].copy_from_slice(&heap_type(kind).to_le_bytes());
                props[12] = 1;
                props[16] = 1;
                let flags = flags.to_le_bytes();
                let writes = [(a[0], props.as_slice()), (a[1], flags.as_slice())];
                let valid = writes
                    .iter()
                    .filter(|(addr, _)| *addr != 0)
                    .map(|(address, data)| super::super::Write {
                        address: *address,
                        value: super::super::Value::Bytes(data),
                    })
                    .collect::<Vec<_>>();
                host.publish(&valid)?;
                Ok(0)
            }
            _ => Err(Error::UNSUPPORTED),
        }
    }
}

pub(super) fn layout(desc: &[u8]) -> api::texture::layout::Layout {
    let word = |i| memory::at_u32(desc, i);
    api::texture::layout::Layout {
        dimension: word(0),
        width: word(16),
        height: word(24),
        layers: word(28) & 65535,
        mips: word(28) >> 16,
        format: word(32),
    }
}

pub(super) fn footprints(h: &mut impl Host, a: Arguments<'_>, extended: bool) -> Result<u64> {
    let desc = read_desc(h, a[0], extended)?;
    let result = if matches!(feedback(&desc), Ok(None))
        && memory::at_u32(&desc, 20) == 0
        && memory::at_u32(&desc, 36) == 1
    {
        layout(&desc).footprints(a.u32(1), a.u32(2), a[3])
    } else {
        None
    };
    if a[7] != 0 {
        memory::validate_output(h, a[7], 8)?;
    }
    let Some((layouts, total)) = result else {
        if a[7] != 0 {
            memory::bytes(h, a[7], &u64::MAX.to_le_bytes())?;
        }
        return Ok(0);
    };
    for (ptr, stride) in [(a[4], 32), (a[5], 4), (a[6], 8)] {
        if ptr != 0 {
            memory::validate_output(h, ptr, layouts.len() * stride)?;
        }
    }
    for (i, f) in layouts.into_iter().enumerate() {
        let i = i as u64;
        if a[4] != 0 {
            let [w, hgt, d] = f.extent;
            let mut bytes = [0; 28];
            bytes[..8].copy_from_slice(&f.offset.to_le_bytes());
            for (chunk, n) in bytes[8..]
                .chunks_exact_mut(4)
                .zip([f.format, w, hgt, d, f.row_pitch])
            {
                chunk.copy_from_slice(&n.to_le_bytes());
            }
            memory::bytes(h, a[4] + i * 32, &bytes)?;
        }
        if a[5] != 0 {
            memory::bytes(h, a[5] + i * 4, &f.rows.to_le_bytes())?;
        }
        if a[6] != 0 {
            memory::bytes(h, a[6] + i * 8, &u64::from(f.row_size).to_le_bytes())?;
        }
    }
    if a[7] != 0 {
        memory::bytes(h, a[7], &total.to_le_bytes())?;
    }
    Ok(0)
}
