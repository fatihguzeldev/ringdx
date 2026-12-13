use super::*;
use crate::graphics::Rect;

fn rectangles(h: &impl Host, image: &api::Attachment, count: u32, base: u64) -> Result<Rc<[Rect]>> {
    let rects = read_rectangles(h, count, base)?;
    let [width, height] = image.extent();
    if rects.iter().any(|r| r.right > width || r.bottom > height) {
        return Err(Error::INVALID_ARGUMENT);
    }
    Ok(rects.into())
}

pub(in crate::direct3d11::abi::d3d12) fn read_rectangles(
    h: &impl Host,
    count: u32,
    base: u64,
) -> Result<Vec<Rect>> {
    if count == 0 {
        return Ok(Vec::new());
    }
    let size = (count as usize)
        .checked_mul(16)
        .ok_or(Error::INVALID_ARGUMENT)?;
    let raw = memory::read_vec(h, base, size)?;
    let mut rects = Vec::new();
    rects
        .try_reserve_exact(count as usize)
        .map_err(|_| Error::OUT_OF_MEMORY)?;
    for chunk in raw.chunks_exact(16) {
        let edge = |off| memory::at_u32(chunk, off);
        let rect = Rect {
            left: edge(0),
            top: edge(4),
            right: edge(8),
            bottom: edge(12),
        };
        if rect.left > rect.right || rect.top > rect.bottom {
            return Err(Error::INVALID_ARGUMENT);
        }
        rects.push(rect);
    }
    Ok(rects)
}

impl Process {
    pub(in crate::direct3d11::abi::d3d12) fn resolve12(
        &self,
        h: &impl Host,
        list: &mut api::CommandList,
        slot: u32,
        a: Arguments<'_>,
    ) -> Result<()> {
        use crate::graphics::modern::ResolveMode;
        let texture = |address| match self.explicit_object(h, address, Interface::Resource12)? {
            Object::Texture(t) => Ok(t),
            _ => Err(Error::INVALID_ARGUMENT),
        };
        if slot == 19 {
            return Ok(list.resolve_typed(
                (&texture(a[0])?, a.u32(1)),
                (&texture(a[2])?, a.u32(3)),
                a.u32(4),
                None,
            )?);
        }
        let region = if a[6] == 0 {
            None
        } else {
            let raw = memory::read::<16>(h, a[6])?;
            Some(Rect {
                left: memory::at_u32(&raw, 0),
                top: memory::at_u32(&raw, 4),
                right: memory::at_u32(&raw, 8),
                bottom: memory::at_u32(&raw, 12),
            })
        };
        let mode = match a.u32(8) {
            0 => ResolveMode::Decompress,
            1 => ResolveMode::Min,
            2 => ResolveMode::Max,
            3 => ResolveMode::Average,
            4 | 5 if slot == 64 && a.u32(7) == 62 => {
                let encode = a.u32(8) == 4;
                let (opaque, bytes) = if encode { (0, 4) } else { (4, 0) };
                let Object::Feedback(map) =
                    self.explicit_object(h, a[opaque], Interface::Resource12)?
                else {
                    return Err(Error::INVALID_ARGUMENT);
                };
                let resource = self.explicit_object(h, a[bytes], Interface::Resource12)?;
                let decoded = match &resource {
                    Object::Buffer(b) => api::Decoded::Buffer(b),
                    Object::Texture(t) => api::Decoded::Texture(t),
                    _ => return Err(Error::INVALID_ARGUMENT),
                };
                return Ok(list.transcode_feedback(
                    &map,
                    decoded,
                    api::FeedbackRegion {
                        map_index: a.u32(opaque + 1),
                        decoded_index: a.u32(bytes + 1),
                        source: region,
                        origin: [a.u32(2), a.u32(3)],
                        encode,
                    },
                )?);
            }
            _ => return Err(Error::INVALID_ARGUMENT),
        };
        Ok(list.resolve_typed(
            (&texture(a[0])?, a.u32(1)),
            (&texture(a[4])?, a.u32(5)),
            a.u32(7),
            Some(([a.u32(2), a.u32(3)], region, mode)),
        )?)
    }

    pub(in crate::direct3d11::abi::d3d12) fn output_merger12(
        &self,
        h: &impl Host,
        list: &mut api::CommandList,
        slot: u32,
        a: Arguments<'_>,
    ) -> Result<()> {
        match slot {
            46 => {
                let count = a.u32(0);
                if count > 8 {
                    return Err(Error::INVALID_ARGUMENT);
                }
                let colors = if count == 0 {
                    Vec::new()
                } else if a.u32(2) != 0 {
                    self.render_target_range12(memory::pointer(h, a[1])?, count)?
                } else {
                    memory::pointers(h, a[1], count)?
                        .map(|p| self.render_target12(p?))
                        .collect::<Result<Vec<_>>>()?
                };
                let depth = (a[3] != 0)
                    .then(|| self.depth_target12(memory::pointer(h, a[3])?))
                    .transpose()?;
                list.set_attachments(colors, depth);
            }
            47 => {
                let bits = a.u32(1);
                if !matches!(bits, 1..=3) {
                    return Err(Error::INVALID_ARGUMENT);
                }
                let target = self.depth_target12(a[0])?;
                let rects = rectangles(h, &target, a.u32(4), a[5])?;
                if bits & target.read_only.bits() != 0 {
                    return Err(Error::INVALID_ARGUMENT);
                }
                for plane in target.textures() {
                    list.clear_depth_stencil_rects(
                        plane,
                        (bits & 1 != 0).then(|| f32::from_bits(a.u32(2))),
                        (bits & 2 != 0).then(|| a.u32(3) as u8),
                        rects.clone(),
                    );
                }
            }
            48 => {
                let target = self.render_target12(a[0])?;
                let bytes = memory::read::<16>(h, a[1])?;
                let rects = rectangles(h, &target, a.u32(2), a[3])?;
                list.clear_attachment(
                    &target,
                    std::array::from_fn(|i| f32::from_bits(memory::at_u32(&bytes, i * 4))),
                    rects,
                );
            }
            _ => return Err(Error::UNSUPPORTED),
        }
        Ok(())
    }
}
