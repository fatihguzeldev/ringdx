use super::*;
use api::enhanced::{Barrier, Scope};

impl Process {
    pub(super) fn enhanced_barriers12(
        &self,
        h: &impl Host,
        list: &mut api::CommandList,
        slot: u32,
        a: Arguments<'_>,
    ) -> Result<()> {
        let width = memory::pointer_bytes(h);
        let read = |address, count: u32, stride: usize| {
            if count == 0 {
                return Ok(Vec::new());
            }
            let len = stride
                .checked_mul(count as usize)
                .ok_or(Error::INVALID_ARGUMENT)?;
            memory::read_vec(h, address, len)
        };
        let mut batch = api::Barriers::default();
        for group in read(a[1], a.u32(0), 8 + width)?.chunks_exact(8 + width) {
            let ty = memory::at_u32(group, 0);
            let count = memory::at_u32(group, 4);
            let base = memory::at_pointer(h, group, 8);
            let stride = match ty {
                0 => 16,
                1 => (52 + width).next_multiple_of(width),
                2 => 40, // UINT64 Offset and Size have eight-byte alignment on x86 too.
                _ => return Err(Error::INVALID_ARGUMENT),
            };
            for raw in read(base, count, stride)?.chunks_exact(stride) {
                let word = |i| memory::at_u32(raw, i);
                let scope = |i| Scope {
                    sync: word(i),
                    access: word(8 + i),
                };
                let mut barrier = Barrier {
                    before: scope(0),
                    after: scope(4),
                    layout: [0; 2],
                    discard: false,
                };
                match ty {
                    0 => batch.global(barrier)?,
                    1 => {
                        barrier.layout = [word(16), word(20)];
                        let resource = self.resource_handle12(h, memory::at_pointer(h, raw, 24))?;
                        let range = std::array::from_fn(|i| word(24 + width + i * 4));
                        barrier.discard = match word(48 + width) {
                            0 => false,
                            1 => true,
                            _ => return Err(Error::INVALID_ARGUMENT),
                        };
                        batch.texture(resource, range, barrier)?;
                    }
                    _ => {
                        let b = self.buffer12(h, memory::at_pointer(h, raw, 16))?;
                        let offset = u64::from_le_bytes(raw[24..32].try_into().unwrap());
                        let size = u64::from_le_bytes(raw[32..40].try_into().unwrap());
                        if offset != 0 || size != u64::MAX && size != u64::from(b.size()) {
                            return Err(Error::INVALID_ARGUMENT);
                        }
                        batch.buffer(b, barrier)?;
                    }
                }
            }
        }
        match slot {
            86 => list.wait_barrier(batch, &self.fence_thresholds12(h, a[3], a[4], a.u32(2))?)?,
            87 => {
                let Object::Fence(fence) = self.explicit_object(h, a[2], Interface::Fence12)?
                else {
                    return Err(Error::INVALID_ARGUMENT);
                };
                list.signal_barrier(batch, &fence, a[3])?;
            }
            _ => list.barrier_groups(batch),
        }
        Ok(())
    }
}
