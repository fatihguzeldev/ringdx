//! Decode complete guest arrays before recording any copies. Once captured,
//! the ordinary copy path owns subresource validation and queue ordering.
use super::*;

fn storage<T>(n: u32) -> Result<Vec<T>> {
    let mut v = Vec::new();
    v.try_reserve_exact(n as usize)
        .map_err(|_| Error::OUT_OF_MEMORY)?;
    Ok(v)
}

fn array(h: &impl Host, p: u64, n: u32, stride: usize) -> Result<Vec<u8>> {
    let size = stride
        .checked_mul(n as usize)
        .ok_or(Error::INVALID_ARGUMENT)?;
    memory::read_vec(h, p, size)
}

impl Process {
    pub(in crate::direct3d11::abi::d3d12::commands) fn batch_copy12(
        &self,
        h: &impl Host,
        list: &mut api::CommandList,
        slot: u32,
        a: Arguments<'_>,
    ) -> Result<()> {
        let n = a.u32(0);
        if n == 0 || slot <= 90 {
            list.validate_batch(slot <= 90)?;
        }
        if n == 0 {
            return Ok(());
        }
        match slot {
            88 => {
                let dst = memory::pointers(h, a[1], n)?;
                let src = memory::pointers(h, a[3], n)?;
                let x = array(h, a[2], n, 8)?;
                let y = array(h, a[4], n, 8)?;
                let sizes = array(h, a[5], n, 8)?;
                let mut regions = storage(n)?;
                for (i, (d, s)) in dst.zip(src).enumerate() {
                    let get = |values: &[u8]| {
                        narrow(u64::from_le_bytes(values[i * 8..][..8].try_into().unwrap()))
                    };
                    regions.push(api::BufferRegion {
                        destination: (self.buffer12(h, d?)?, get(&x)?),
                        source: (self.buffer12(h, s?)?, get(&y)?),
                        size: get(&sizes)?,
                    });
                }
                list.copy_buffer_regions(&regions)?;
            }
            89 => self.texture_batch12(h, list, a[1], n)?,
            90 => {
                let dst = memory::pointers(h, a[1], n)?;
                let src = memory::pointers(h, a[2], n)?;
                let mut pairs = storage(n)?;
                for (d, s) in dst.zip(src) {
                    let get = |p| self.explicit_object(h, p, Interface::Resource12);
                    pairs.push((get(d?)?, get(s?)?));
                }
                for (d, s) in pairs {
                    copy_resource(list, d, s)?;
                }
            }
            96 => {
                let width = memory::pointer_bytes(h);
                let stride = 2 * width + 24;
                let data = array(h, a[1], n, stride)?;
                let mut clears = storage(n)?;
                for desc in data.chunks_exact(stride) {
                    let Object::Texture(texture) = self.explicit_object(
                        h,
                        memory::at_pointer(h, desc, 0),
                        Interface::Resource12,
                    )?
                    else {
                        return Err(Error::INVALID_ARGUMENT);
                    };
                    let word = |at| memory::at_u32(desc, width + at);
                    clears.push(api::TextureClear {
                        texture,
                        index: word(0),
                        value: std::array::from_fn(|i| word(4 + 4 * i)),
                        format: word(20),
                        region: source_box(h, memory::at_pointer(h, desc, width + 24))?,
                    });
                }
                list.clear_texture_subresources(clears)?;
            }
            97 => {
                // UINT64 Offset aligns the descriptor to eight bytes in both ABIs.
                let data = array(h, a[1], n, 48)?;
                let mut fills = storage(n)?;
                for desc in data.chunks_exact(48) {
                    let word = |at| memory::at_u32(desc, at);
                    fills.push(api::Fill {
                        buffer: self.buffer12(h, memory::at_pointer(h, desc, 0))?,
                        offset: narrow(u64::from_le_bytes(desc[8..16].try_into().unwrap()))?,
                        value: std::array::from_fn(|i| word(16 + 4 * i)),
                        format: word(32),
                        width: word(36),
                        count: word(40),
                    });
                }
                list.fill_buffers(fills)?;
            }
            _ => unreachable!(),
        }
        Ok(())
    }

    fn texture_batch12(
        &self,
        h: &impl Host,
        list: &mut api::CommandList,
        p: u64,
        n: u32,
    ) -> Result<()> {
        let width = memory::pointer_bytes(h);
        // The union and its placed footprint have 8-byte alignment on x86.
        let footprint = (2 * width + 4).next_multiple_of(8);
        let stride = 16 + footprint + 32;
        let region_stride = 12usize.next_multiple_of(width) + width;
        let descriptors = array(h, p, n, stride)?;
        let mut copies = storage(n)?;
        for desc in descriptors.chunks_exact(stride) {
            let data = &desc[16..];
            let ptr = |at| memory::at_pointer(h, data, at);
            let texture = |at, index| self.decode_location12(h, ptr(at), 0, &data[index..]);
            let (d, s) = match memory::at_u32(desc, 0) {
                0 => (texture(0, width)?, texture(width * 2, width * 3)?),
                kind @ (1 | 2) => {
                    let buffer = self.decode_location12(h, ptr(0), 1, &data[footprint..])?;
                    let image = texture(width, 2 * width)?;
                    if kind == 1 {
                        (image, buffer)
                    } else {
                        (buffer, image)
                    }
                }
                _ => return Err(Error::INVALID_ARGUMENT),
            };
            let count = memory::at_u32(desc, 4);
            let mut regions = storage(count.max(1))?;
            if count == 0 {
                regions.push(([0; 3], None));
            } else {
                let raw = array(h, memory::at_pointer(h, desc, 8), count, region_stride)?;
                for r in raw.chunks_exact(region_stride) {
                    let xyz = std::array::from_fn(|i| memory::at_u32(r, i * 4));
                    let source = source_box(h, memory::at_pointer(h, r, region_stride - width))?;
                    regions.push((xyz, source));
                }
            }
            copies.push((d, s, regions));
        }
        for (dst, src, regions) in copies {
            for (offset, source) in regions {
                copy_texture(list, &dst, &src, offset, source)?;
            }
        }
        Ok(())
    }
}
