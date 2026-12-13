//! D3D12 heap properties and hidden structure returns. The allocation lives
//! with its placed resources when the guest releases ID3D12Heap.
use super::*;
use api::{HeapType, texture::TextureHeap};

enum Backing {
    Buffers(api::BufferHeap),
    Textures(TextureHeap),
}

pub(in crate::direct3d11::abi) struct Heap {
    desc: [u8; 48],
    backing: Backing,
}

impl Heap {
    pub(super) fn tiles(&self) -> api::TileHeap<'_> {
        match &self.backing {
            Backing::Buffers(heap) => api::TileHeap::Buffers(heap),
            Backing::Textures(heap) => api::TileHeap::Textures(heap),
        }
    }

    pub(super) fn description(&self, h: &mut impl Host, out: u64) -> Result<u64> {
        memory::bytes(h, out, &self.desc)?;
        Ok(out)
    }
}

pub(super) fn properties(raw: &[u8]) -> Result<HeapType> {
    let p = |at| memory::at_u32(raw, at);
    if p(12) > 1 || p(16) > 1 || p(4) != 0 || p(8) != 0 {
        return Err(Error::INVALID_ARGUMENT);
    }
    match p(0) {
        1 => Ok(HeapType::Default),
        2 => Ok(HeapType::Upload),
        3 => Ok(HeapType::Readback),
        4 | 5 => Err(Error::UNSUPPORTED),
        _ => Err(Error::INVALID_ARGUMENT),
    }
}

fn size(desc: &[u8]) -> Option<(u64, u64)> {
    let at = |i| memory::at_u32(desc, i);
    let shape = resource::layout(desc);
    if at(12) != 0 || at(20) != 0 {
        return None;
    }
    if let Some(map) = resource::feedback(desc).ok()? {
        return Some(map.allocation());
    }
    if shape.dimension == 1 {
        if !buffer(desc) {
            return None;
        }
    } else if at(44) != 0
        || at(48) & !(15 | 32) != 0
        || at(48) & 3 == 3
        || at(48) & 32 != 0 && (at(36) != 1 || at(48) & 2 != 0)
    {
        return None;
    }
    shape.allocation(resource::sampling(desc).ok()?.count, u64::from(at(8)))
}

pub(super) fn buffer(desc: &[u8]) -> bool {
    let at = |i| memory::at_u32(desc, i);
    at(0) == 1
        && at(24) == 1
        && at(28) == 0x10001
        && at(32) == 0
        && at(36) == 1
        && at(40) == 0
        && at(44) == 1
        && at(48) & !5 == 0
}

pub(super) fn allocation(h: &mut impl Host, slot: u32, a: Arguments<'_>) -> Result<u64> {
    memory::validate_output(h, a[0], 16)?;
    let mut count = a.u32(2) as usize;
    let mut ptr = a[3];
    let stride = if slot == 68 { 64 } else { 56 };
    let details = if slot == 25 { 0 } else { a[4] };
    let mut records = Vec::new();
    let span = count.checked_mul(stride).ok_or(Error::INVALID_ARGUMENT)?;
    let mut total = 0u64;
    let mut alignment = 65536u64;
    if count == 0 || a.u32(1) > 1 {
        total = u64::MAX;
    } else {
        memory::span(h, ptr, span)?;
        h.validate_read(ptr, span)?;
        if details != 0 {
            let len = count.checked_mul(24).ok_or(Error::INVALID_ARGUMENT)?;
            memory::validate_output(h, details, len)?;
            records
                .try_reserve_exact(len)
                .map_err(|_| Error::OUT_OF_MEMORY)?;
        }
        let mut block = [0; 64 * 16];
        'batch: while count > 0 {
            let n = count.min(16);
            let chunk = &mut block[..n * stride];
            h.read(ptr, chunk)?;
            for desc in chunk.chunks_exact(stride) {
                let Some((bytes, align)) = size(desc) else {
                    total = u64::MAX;
                    break 'batch;
                };
                alignment = alignment.max(align);
                let Some(end) = total
                    .checked_next_multiple_of(align)
                    .and_then(|v| v.checked_add(bytes))
                else {
                    total = u64::MAX;
                    break 'batch;
                };
                if details != 0 {
                    for value in [end - bytes, align, bytes] {
                        records.extend_from_slice(&value.to_le_bytes());
                    }
                }
                total = end;
            }
            count -= n;
            if count != 0 {
                ptr += chunk.len() as u64;
            }
        }
    }
    let size = total
        .checked_next_multiple_of(alignment)
        .unwrap_or(u64::MAX);
    let mut bytes = [0; 16];
    bytes[..8].copy_from_slice(&size.to_le_bytes());
    bytes[8..].copy_from_slice(&alignment.to_le_bytes());
    if details != 0 && size != u64::MAX {
        use super::super::{Value, Write};
        h.publish(&[
            Write {
                address: details,
                value: Value::Bytes(&records),
            },
            Write {
                address: a[0],
                value: Value::Bytes(&bytes),
            },
        ])?;
    } else {
        memory::bytes(h, a[0], &bytes)?;
    }
    Ok(a[0])
}

pub(super) fn custom(h: &mut impl Host, a: Arguments<'_>) -> Result<u64> {
    let kind = a.u32(2);
    if a.u32(1) > 1 || !matches!(kind, 1..=3) {
        return Err(Error::INVALID_ARGUMENT);
    }
    // The explicit device's architecture query exposes a non-UMA adapter.
    let mut bytes = [0; 20];
    bytes[0] = 4;
    bytes[4] = kind as u8;
    bytes[8] = if kind == 1 { 2 } else { 1 };
    bytes[12] = 1;
    bytes[16] = 1;
    memory::bytes(h, a[0], &bytes)?;
    Ok(a[0])
}

impl Process {
    pub(super) fn change_residency12(
        &self,
        host: &impl Host,
        device: &api::Device,
        a: Arguments<'_>,
        slot: u32,
    ) -> Result<u64> {
        use crate::graphics::{RenderError, ResidencyBatch};
        device.check_live()?;
        let completion = if slot == 50 {
            if a.u32(0) & !1 != 0 {
                return Err(Error::INVALID_ARGUMENT);
            }
            let Object::Fence(fence) = self.explicit_object(host, a[3], Interface::Fence12)? else {
                return Err(Error::INVALID_ARGUMENT);
            };
            if !device.same_object(fence.device()) {
                return Err(Error::INVALID_ARGUMENT);
            }
            Some(fence)
        } else {
            None
        };
        let i = usize::from(completion.is_some());
        let mut batch = ResidencyBatch::default();
        let mut priorities = Vec::new();
        for (index, pointer) in memory::pointers(host, a[i + 1], a.u32(i))?.enumerate() {
            let priority = if slot == 46 {
                let addr = a[2]
                    .checked_add(index as u64 * 4)
                    .ok_or(Error::INVALID_ARGUMENT)?;
                Some(u32::from_le_bytes(memory::read(host, addr)?))
            } else {
                None
            };
            let mut collect = |charge: &Rc<crate::graphics::AllocationCharge>| {
                if let Some(value) = priority {
                    priorities
                        .try_reserve(1)
                        .map_err(|_| api::Error::OUT_OF_MEMORY)?;
                    priorities.push((charge.clone(), value));
                } else {
                    batch.add(charge).ok_or(api::Error::OUT_OF_MEMORY)?;
                }
                Ok(())
            };
            let object = self.explicit_object(host, pointer?, Interface::Pageable12)?;
            if !device.same_object(&object.parent(&self.explicit.devices)?) {
                return Err(Error::INVALID_ARGUMENT);
            }
            let charge = match &object {
                Object::Buffer(buffer) => buffer.committed_charge()?,
                Object::Feedback(map) => map.residency()?,
                Object::Texture(texture) => {
                    texture.visit_charges(collect)?;
                    continue;
                }
                Object::Heap(heap) => match &heap.value.backing {
                    Backing::Textures(heap) => heap.residency(),
                    Backing::Buffers(heap) => heap.residency()?,
                },
                Object::Descriptors(heap) => &heap.value.charge,
                Object::QueryHeap(heap) => heap.value.residency(),
                _ => return Err(Error::INVALID_ARGUMENT),
            };
            collect(charge)?;
        }
        if slot == 46 {
            for (charge, priority) in priorities {
                charge.set_priority(priority);
            }
            return Ok(0);
        }
        batch.apply(slot != 35).map_err(|e| match e {
            RenderError::OutOfMemory => Error::OUT_OF_MEMORY,
            _ => Error::INVALID_ARGUMENT,
        })?;
        // Logical eviction retains the backing. There are no delayed uploads
        // after budget admission, even when the caller requests a fence.
        if let Some(fence) = completion {
            fence.signal(a[4])?;
        }
        Ok(0)
    }

    pub(super) fn create_heap12(
        &mut self,
        h: &mut impl Host,
        d: api::Device,
        a: Arguments<'_>,
    ) -> Result<u64> {
        d.check_live()?;
        let mut raw = memory::read::<48>(h, a[0])?;
        let kind = properties(&raw[8..])?;
        let flags = memory::at_u32(&raw, 40);
        let alignment = match u64::from_le_bytes(raw[32..40].try_into().unwrap()) {
            0 | 65536 => 65536u64,
            4194304 => 4194304,
            _ => return Err(Error::INVALID_ARGUMENT),
        };
        let bytes = u64::from_le_bytes(raw[..8].try_into().unwrap())
            .checked_next_multiple_of(alignment)
            .ok_or(Error::OUT_OF_MEMORY)?;
        if !Interface::Heap12.derives(memory::iid(h, a[1])?) {
            return Err(NO_INTERFACE);
        }
        if a[2] != 0 {
            memory::validate_output(h, a[2], memory::pointer_bytes(h))?;
        }
        let backing = if flags & 4 != 0 {
            if kind != HeapType::Default {
                return Err(Error::INVALID_ARGUMENT);
            }
            if a[2] == 0 {
                TextureHeap::validate(bytes, alignment, flags)?;
                return Ok(1);
            }
            Backing::Textures(TextureHeap::new(&d, bytes, alignment, flags)?)
        } else {
            let size = u32::try_from(bytes).map_err(|_| Error::OUT_OF_MEMORY)?;
            if a[2] == 0 {
                d.validate_buffer_heap(size, flags)?;
                return Ok(1);
            }
            Backing::Buffers(d.create_buffer_heap_with_flags(kind, size, flags)?)
        };
        raw[..8].copy_from_slice(&bytes.to_le_bytes());
        raw[20..24].copy_from_slice(&1u32.to_le_bytes());
        raw[24..28].copy_from_slice(&1u32.to_le_bytes());
        raw[28..32].fill(0);
        raw[32..40].copy_from_slice(&alignment.to_le_bytes());
        raw[44..].fill(0);
        self.publish12(
            h,
            a[1],
            a[2],
            Object::Heap(Child::new(d, Heap { desc: raw, backing })),
        )
    }

    pub(super) fn placed_resource12(
        &mut self,
        h: &mut impl Host,
        d: &api::Device,
        a: Arguments<'_>,
        creation: resource::Creation,
    ) -> Result<u64> {
        let Object::Heap(heap) = self.explicit_object(h, a[0], Interface::Heap12)? else {
            return Err(Error::INVALID_ARGUMENT);
        };
        if !heap.device.same_object(d) {
            return Err(Error::INVALID_ARGUMENT);
        }
        let desc = resource::read_desc(h, a[2], creation != resource::Creation::Legacy)?;
        let at = |i| memory::at_u32(&desc, i);
        let (bytes, alignment) = size(&desc).ok_or(Error::INVALID_ARGUMENT)?;
        if !Interface::Resource12_2.derives(memory::iid(h, a[5])?) {
            return Err(NO_INTERFACE);
        }
        if a[6] != 0 {
            memory::validate_output(h, a[6], memory::pointer_bytes(h))?;
        }
        let kind = match &heap.value.backing {
            Backing::Buffers(heap) => heap.kind(),
            Backing::Textures(_) => HeapType::Default,
        };
        let initial = creation.state(a.u32(3), kind);
        let view = match (&heap.value.backing, at(0)) {
            (Backing::Buffers(backing), 1) => {
                let offset = u32::try_from(a[1]).map_err(|_| Error::INVALID_ARGUMENT)?;
                if a[4] != 0
                    || !a[1].is_multiple_of(alignment)
                    || a[1] + bytes > u64::from(backing.size())
                {
                    return Err(Error::INVALID_ARGUMENT);
                }
                Object::Buffer(d.create_placed_buffer_view(
                    backing,
                    offset,
                    at(16),
                    initial,
                    at(48),
                )?)
            }
            (Backing::Textures(backing), 2..=4) => {
                resource::validate_clear(h, &desc, a[4])?;
                if let Some(map) = resource::feedback(&desc)? {
                    Object::Feedback(backing.place_feedback(d, a[1], map, initial)?)
                } else {
                    Object::Texture(backing.place(
                        d,
                        a[1],
                        resource::layout(&desc),
                        resource::sampling(&desc)?,
                        at(48),
                        initial,
                    )?)
                }
            }
            (Backing::Buffers(_), 2..=4) => return Err(Error::UNSUPPORTED),
            _ => return Err(Error::INVALID_ARGUMENT),
        };
        creation.initialize(a.u32(3), &view)?;
        self.publish12(h, a[5], a[6], view)
    }
}
