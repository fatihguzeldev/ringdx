use super::*;
use crate::graphics::{Rect, VideoField, VideoTransform};

pub(in crate::direct3d11::abi) struct Processor {
    node: u32,
    input: [u32; 28],
    output: [u32; 11],
}

fn words<const N: usize>(data: &[u8]) -> [u32; N] {
    std::array::from_fn(|i| memory::at_u32(data, 4 * i))
}
fn rgb(format: u32, color: u32) -> bool {
    matches!(format, 28 | 87) && color == 0
}
fn rate(i: &[u32], o: &[u32]) -> bool {
    !i.contains(&0)
        && !o.contains(&0)
        && u64::from(i[0]) * u64::from(o[1]) == u64::from(i[1]) * u64::from(o[0])
}
fn feature(host: &mut impl Host, limit: u32, kind: u32, address: u64, size: u32) -> Result<u64> {
    // CheckFeatureSupport uses the guest's ABI, including the output
    // list pointers. Only the documented output fields may be cleared.
    let pointer = memory::pointer_bytes(host) as u32;
    let (expected, output) = match kind {
        0 => (64, 52),           // decode support, configuration flags and tier
        1 => (8 + pointer, 8),   // profiles
        2 => (32 + pointer, 32), // output formats
        3 => (88, 64),           // decode conversion and scale range
        5 => (608, 56),
        6 | 10 | 29 | 30 => (8, 4),
        7 => (44, 36),
        11 | 28 => (32, 28), // format count, protected decode
        18 => (44, 32),      // histogram components, bins and precision
        19 => (16, 4),
        20 => (32, 8),      // motion estimation
        33 | 35 => (12, 8), // encoder codec, resolution ratio count
        38 => (16, 12),     // encoder rate control
        _ => return Err(Error::UNSUPPORTED),
    };
    if size != expected {
        return Err(Error::INVALID_ARGUMENT);
    }
    let mut data = memory::read_vec(host, address, size as usize)?;
    if memory::at_u32(&data, 0) != 0 {
        return Err(Error::INVALID_ARGUMENT);
    }
    if matches!(kind, 1 | 2) {
        // The corresponding count is zero. Never follow an output
        // pointer for an empty list, or overwrite the caller's pointer.
        return if memory::at_u32(&data, output - 4) == 0 {
            Ok(0)
        } else {
            Err(Error::INVALID_ARGUMENT)
        };
    }
    if matches!(kind, 33 | 35 | 38) && memory::at_u32(&data, 4) > 2
        || kind == 38 && memory::at_u32(&data, 8) > 4
    {
        return Err(Error::INVALID_ARGUMENT);
    }
    data[output..].fill(0);
    match kind {
        5 => {
            let f = words::<14>(&data);
            if (1..=limit).contains(&f[1])
                && (1..=limit).contains(&f[2])
                && rgb(f[3], f[4])
                && rgb(f[9], f[10])
                && f[5] <= 2
                && f[6] | f[11] == 0
                && rate(&f[7..9], &f[12..14])
            {
                // Supported, scale range and features. The bob filter uses
                // only the current field, with no past or future references.
                data[56..88].copy_from_slice(
                    [1, limit, limit, 1, 1, 0, 0x20, 1]
                        .map(u32::to_le_bytes)
                        .as_flattened(),
                );
            }
        }
        6 => data[4..].copy_from_slice(&1u32.to_le_bytes()),
        7 => {
            let f = words::<9>(&data);
            if f[1] > 1 || f[2] | f[8] != 0 || f[3] & !0x20 != 0 || !rate(&f[4..6], &f[6..8]) {
                return Err(Error::UNSUPPORTED);
            }
        }
        19 => data[4..].copy_from_slice([0u32, 1, 0].map(u32::to_le_bytes).as_flattened()),
        // The whole-unit worker cannot grant DXVA references, encoder
        // picture control, motion estimation or protected resources.
        _ => {}
    }
    memory::bytes(host, address, &data)
}

impl Processor {
    pub(super) fn get(&self, h: &mut impl Host, slot: u32, a: Arguments<'_>) -> Result<u64> {
        match slot {
            8 => Ok(self.node.into()),
            9 => Ok(1),
            10 if a.u32(0) == 1 => {
                memory::bytes(h, a[1], self.input.map(u32::to_le_bytes).as_flattened())
            }
            11 => {
                memory::bytes(h, a[0], self.output.map(u32::to_le_bytes).as_flattened())?;
                Ok(a[0])
            }
            _ => Err(Error::INVALID_ARGUMENT),
        }
    }
}

impl Process {
    pub(in crate::direct3d11::abi) fn video_device12(
        &mut self,
        h: &mut impl Host,
        d: api::Device,
        slot: u32,
        a: Arguments<'_>,
    ) -> Result<u64> {
        a.count(
            usize::from(
                Interface::VideoDevice12
                    .signature(slot)
                    .ok_or(NO_INTERFACE)?
                    .args,
            ) - 1,
        )?;
        d.dxgi_device().check_live()?;
        if slot == 3 {
            return feature(h, d.texture_limit(), a.u32(0), a[1], a.u32(2));
        }
        if slot != 6 || a.u32(2) != 1 {
            return Err(Error::UNSUPPORTED);
        }
        let node = a.u32(0);
        let output = words::<11>(&memory::read::<44>(h, a[1])?);
        let input = words::<28>(&memory::read::<112>(h, a[3])?);
        let range = |r: &[u32]| {
            r[2] > 0
                && r[3] > 0
                && r[0] >= r[2]
                && r[1] >= r[3]
                && r[0].max(r[1]) <= d.texture_limit()
        };
        if node > 1
            || !range(&input[8..12])
            || !range(&input[12..16])
            || !output[4..8].iter().all(|v| f32::from_bits(*v).is_finite())
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        if !rgb(input[0], input[1])
            || !rgb(output[0], output[1])
            || output[2] | output[10] != 0
            || !rate(&input[6..8], &output[8..10])
            || input[16..19] != [0; 3]
            || input[19] > 2
            || input[20] != u32::from(input[19] != 0)
            || input[22] != 0
            || input[25..] != [0; 3]
        {
            return Err(Error::UNSUPPORTED);
        }
        self.publish12(
            h,
            a[4],
            a[5],
            Object::Processor(Child::new(
                d,
                Processor {
                    node,
                    input,
                    output,
                },
            )),
        )
    }

    pub(super) fn process_frames12(
        &self,
        h: &impl Host,
        d: &api::Device,
        list: &mut api::CommandList,
        a: Arguments<'_>,
    ) -> Result<()> {
        if a.u32(2) != 1 {
            return Err(Error::UNSUPPORTED);
        }
        let Object::Processor(p) = self.explicit_object(h, a[0], Interface::VideoProcessor12)?
        else {
            return Err(Error::INVALID_ARGUMENT);
        };
        if !d.same_object(&p.device) {
            return Err(Error::INVALID_ARGUMENT);
        }
        let w = memory::pointer_bytes(h);
        // Each reference set has two counts aligned to pointer width,
        // each followed by two pointers. Two stereo records precede the transform.
        let offset = 16 * w;
        let input = memory::read_vec(h, a[3], offset + 184)?;
        let output = memory::read_vec(h, a[1], 4 * w + 16)?;
        let part = |data: &[u8]| -> Result<api::Texture> {
            let Object::Texture(t) =
                self.explicit_object(h, memory::at_pointer(h, data, 0), Interface::Resource12)?
            else {
                return Err(Error::INVALID_ARGUMENT);
            };
            Ok(t.subresource(memory::at_u32(data, w))?)
        };
        let src = part(&input)?;
        let dst = part(&output)?;
        let args = &input[offset..];
        let word = |at| memory::at_u32(args, at);
        let desc = p.value.input;
        if src.dxgi_format() != desc[0] || dst.dxgi_format() != p.value.output[0] {
            return Err(Error::INVALID_ARGUMENT);
        }
        if memory::at_u32(&input, 2 * w) | memory::at_u32(&input, 5 * w) != 0
            || memory::at_pointer(h, &input, 8 * w) != 0
            || memory::at_pointer(h, &output, 2 * w) != 0
            || word(32) | word(36) | word(40) != 0
            || word(176) != 0 && desc[21] == 0
        {
            return Err(Error::UNSUPPORTED);
        }
        let rect = |[left, top, right, bottom]: [u32; 4]| Rect {
            left,
            top,
            right,
            bottom,
        };
        let source = rect(words(args));
        let destination = rect(words(&args[16..]));
        let [width, height] = dst.extent();
        if words::<4>(&output[4 * w..]) != [0, 0, width, height] {
            return Err(Error::UNSUPPORTED);
        }
        for (rect, range) in [(source, &desc[8..12]), (destination, &desc[12..16])] {
            if !(range[2]..=range[0]).contains(&rect.right.saturating_sub(rect.left))
                || !(range[3]..=range[1]).contains(&rect.bottom.saturating_sub(rect.top))
            {
                return Err(Error::INVALID_ARGUMENT);
            }
        }
        let field = if desc[19] == 0 {
            VideoField::Progressive
        } else if (word(44) & 1) == desc[19] - 1 {
            VideoField::Top
        } else {
            VideoField::Bottom
        };
        let transform = VideoTransform {
            source,
            destination,
            field,
            frame: word(44).into(),
            bt709: false,
            limited: false,
            background: std::array::from_fn(|n| f32::from_bits(p.value.output[4 + n])),
            alpha: if word(176) != 0 {
                f32::from_bits(word(180))
            } else {
                1.
            },
        };
        list.process_video(&src, &dst, transform);
        Ok(())
    }
}
