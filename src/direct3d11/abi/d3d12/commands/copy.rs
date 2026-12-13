use super::*;
use crate::graphics::{
    BufferImageCopy, PixelFormat, Rect,
    modern::{ColorFamily, TextureAspect},
};

enum Location {
    Texture(api::Texture, u32, TextureAspect),
    Linear {
        buffer: api::Buffer,
        offset: u32,
        pitch: u32,
        extent: [u32; 3],
        format: PixelFormat,
        dxgi: u32,
    },
}
impl Location {
    fn extent(&self) -> [u32; 3] {
        match self {
            Self::Texture(t, i, _) => t.layout().extent(*i),
            Self::Linear { extent, .. } => *extent,
        }
    }
}

fn full([right, bottom]: [u32; 2]) -> Rect {
    Rect {
        left: 0,
        top: 0,
        right,
        bottom,
    }
}

impl Process {
    fn location12(&self, h: &impl Host, p: u64) -> Result<Location> {
        let width = memory::pointer_bytes(h);
        let start = if width == 8 { 16 } else { 8 };
        let desc = memory::read_vec(h, p, start + 32)?;
        let value = |i| memory::at_u32(&desc, start + i);
        let obj =
            self.explicit_object(h, memory::at_pointer(h, &desc, 0), Interface::Resource12)?;
        match (obj, memory::at_u32(&desc, width)) {
            (Object::Texture(t), 0) => {
                let (index, aspect) = t.plane_index(value(0))?;
                Ok(Location::Texture(t, index, aspect))
            }
            (Object::Buffer(buffer), 1) if value(4) == 0 => {
                let (format, offset, pitch) = (value(8), value(0), value(24));
                let [w, height, depth] = [value(12), value(16), value(20)];
                let pixel =
                    api::texture::layout::storage_format(format).ok_or(Error::UNSUPPORTED)?;
                let bytes = pixel.row_bytes(w).ok_or(Error::INVALID_ARGUMENT)?;
                let rows = u64::from(pixel.rows(height)) * u64::from(depth);
                // The final row has no trailing padding. Check the entire extent
                // before expanding into slice records, even for a partial box.
                let end = rows
                    .checked_sub(1)
                    .and_then(|n| n.checked_mul(u64::from(pitch)))
                    .and_then(|n| n.checked_add(u64::from(offset) + u64::from(bytes)));
                if bytes == 0
                    || pitch < bytes
                    || !offset.is_multiple_of(512)
                    || !pitch.is_multiple_of(256)
                    || end.is_none_or(|v| v > u64::from(buffer.size()))
                {
                    return Err(Error::INVALID_ARGUMENT);
                }
                Ok(Location::Linear {
                    buffer,
                    offset,
                    pitch,
                    extent: [w, height, depth],
                    format: pixel,
                    dxgi: format,
                })
            }
            _ => Err(Error::INVALID_ARGUMENT),
        }
    }
    pub(super) fn copy12(
        &self,
        h: &impl Host,
        list: &mut api::CommandList,
        slot: u32,
        a: Arguments<'_>,
    ) -> Result<()> {
        if slot == 17 {
            let resource = |p| self.explicit_object(h, p, Interface::Resource12);
            match (resource(a[0])?, resource(a[1])?) {
                (Object::Feedback(dst), Object::Feedback(src)) => list.copy_feedback(&dst, &src),
                (Object::Buffer(dst), Object::Buffer(src)) if dst.size() == src.size() => {
                    list.copy_buffer_region(&dst, 0, &src, 0, src.size())
                }
                (Object::Texture(dst), Object::Texture(src))
                    if dst.layout().same_shape(src.layout()) =>
                {
                    for i in 0..src.subresource_count() {
                        for z in 0..src.layout().extent(i)[2] {
                            let from = src.slice(i, z)?;
                            list.copy_texture_region(
                                &dst.slice(i, z)?,
                                [0, 0],
                                &from,
                                full(from.extent()),
                            );
                        }
                    }
                }
                _ => return Err(Error::INVALID_ARGUMENT),
            }
            return Ok(());
        }
        let dst = self.location12(h, a[0])?;
        let src = self.location12(h, a[4])?;
        let [sw, sh, sd] = src.extent();
        let [dw, dh, dd] = dst.extent();
        let (region, front, back) = if a[5] == 0 {
            (full([sw, sh]), 0, sd)
        } else {
            let bytes = memory::read::<24>(h, a[5])?;
            let word = |i| memory::at_u32(&bytes, i);
            if word(8) >= word(20) || word(0) >= word(12) || word(4) >= word(16) {
                return Ok(());
            }
            (
                Rect {
                    left: word(0),
                    top: word(4),
                    right: word(12),
                    bottom: word(16),
                },
                word(8),
                word(20),
            )
        };
        let [x, y, z] = [a.u32(1), a.u32(2), a.u32(3)];
        let width = region.right - region.left;
        let height = region.bottom - region.top;
        let depth = back - front;
        if region.right > sw
            || region.bottom > sh
            || back > sd
            || x.checked_add(width).is_none_or(|v| v > dw)
            || y.checked_add(height).is_none_or(|v| v > dh)
            || z.checked_add(depth).is_none_or(|v| v > dd)
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        let to_image = matches!(dst, Location::Texture(..));
        match (dst, src) {
            (Location::Texture(dst, di, to), Location::Texture(src, si, from)) => {
                if from != to || src.sample_count() != dst.sample_count() {
                    return Err(Error::INVALID_ARGUMENT);
                }
                if from != TextureAspect::Color
                    && (src.format().has_stencil()
                        || a[5] != 0
                        || [x, y] != [0, 0]
                        || sw != dw
                        || sh != dh)
                {
                    list.copy_depth_stencil_plane(
                        &dst.subresource(di)?,
                        [x, y],
                        &src.subresource(si)?,
                        region,
                        from,
                    );
                    return Ok(());
                }
                if src.sample_count() != 1 && a[5] != 0 {
                    return Err(Error::INVALID_ARGUMENT);
                }
                // A volume mip spans multiple physical images. Check the
                // whole box before decomposing it into slice pairs.
                if depth > 1
                    && di == si
                    && dst.same_object(&src)
                    && front.abs_diff(z) < depth
                    && region.left.abs_diff(x) < width
                    && region.top.abs_diff(y) < height
                {
                    return Err(Error::INVALID_ARGUMENT);
                }
                for i in 0..depth {
                    list.copy_texture_region(
                        &dst.slice(di, z + i)?,
                        [x, y],
                        &src.slice(si, front + i)?,
                        region,
                    );
                }
            }
            (
                Location::Texture(texture, index, aspect),
                Location::Linear {
                    buffer,
                    offset,
                    pitch,
                    extent,
                    format,
                    dxgi,
                },
            )
            | (
                Location::Linear {
                    buffer,
                    offset,
                    pitch,
                    extent,
                    format,
                    dxgi,
                },
                Location::Texture(texture, index, aspect),
            ) => {
                if aspect != TextureAspect::Color {
                    let valid = matches!(
                        (texture.format(), aspect, dxgi),
                        (PixelFormat::Z16, TextureAspect::Depth, 53 | 55)
                            | (PixelFormat::Z32Float, TextureAspect::Depth, 39 | 40)
                            | (
                                PixelFormat::Z24S8 | PixelFormat::Z32FloatS8,
                                TextureAspect::Depth,
                                39
                            )
                            | (
                                PixelFormat::Z24S8 | PixelFormat::Z32FloatS8,
                                TextureAspect::Stencil,
                                60
                            )
                    );
                    if !valid || [x, y, z] != [0; 3] || a[5] != 0 || [sw, sh, sd] != [dw, dh, dd] {
                        return Err(Error::INVALID_ARGUMENT);
                    }
                    list.copy_buffer_plane(
                        &buffer,
                        &texture.subresource(index)?,
                        BufferImageCopy {
                            offset,
                            pitch,
                            region,
                            to_image,
                        },
                        aspect,
                    );
                    return Ok(());
                }
                let ([bx, by, bz], image_z) = if to_image {
                    ([region.left, region.top, front], z)
                } else {
                    ([x, y, z], front)
                };
                let pixel = texture.format();
                if format.is_depth() || !ColorFamily::copy_compatible(format, pixel) {
                    return Err(Error::INVALID_ARGUMENT);
                }
                let size = pixel.block_extent();
                if !bx.is_multiple_of(size)
                    || matches!(pixel, crate::graphics::PixelFormat::Compressed(_))
                        && !by.is_multiple_of(4)
                {
                    return Err(Error::INVALID_ARGUMENT);
                }
                let region = if to_image {
                    Rect {
                        left: x,
                        top: y,
                        right: x + width,
                        bottom: y + height,
                    }
                } else {
                    region
                };
                // Slice offsets use the full footprint's block-row count, not
                // the copied rectangle or the dimensions of the texture.
                let slice_rows = pixel.rows(extent[1]);
                for i in 0..depth {
                    let row = (bz + i) * slice_rows + pixel.rows(by);
                    let at = offset + row * pitch + (bx / size) * pixel.block_bytes();
                    list.copy_buffer_texture(
                        &buffer,
                        &texture.slice(index, image_z + i)?,
                        BufferImageCopy {
                            offset: at,
                            pitch,
                            region,
                            to_image,
                        },
                    );
                }
            }
            _ => return Err(Error::INVALID_ARGUMENT),
        }
        Ok(())
    }
}
