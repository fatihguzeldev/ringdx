use super::*;
use crate::graphics::{BufferImageCopy, Rect};

enum Location {
    Texture(api::Texture),
    Linear {
        buffer: api::Buffer,
        offset: u32,
        pitch: u32,
        extent: [u32; 2],
        format: u32,
    },
}
impl Location {
    fn extent(&self) -> [u32; 2] {
        match self {
            Self::Texture(t) => t.extent(),
            Self::Linear { extent, .. } => *extent,
        }
    }
    fn format(&self) -> u32 {
        match self {
            Self::Texture(t) => t.dxgi_format(),
            Self::Linear { format, .. } => *format,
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
            (Object::Texture(t), 0) if t.layout().dimension != 4 => {
                Ok(Location::Texture(t.subresource(value(0))?))
            }
            (Object::Texture(_), 0) => Err(Error::UNSUPPORTED),
            (Object::Buffer(buffer), 1) if value(4) == 0 && value(20) == 1 => {
                let (format, offset, pitch) = (value(8), value(0), value(24));
                let [w, height] = [value(12), value(16)];
                let pixel =
                    crate::graphics::modern::pixel_format(format).ok_or(Error::UNSUPPORTED)?;
                let bytes = pixel.row_bytes(w).ok_or(Error::INVALID_ARGUMENT)?;
                if bytes == 0
                    || height == 0
                    || pitch < bytes
                    || !offset.is_multiple_of(512)
                    || !pitch.is_multiple_of(256)
                    || u64::from(pixel.rows(height) - 1) * u64::from(pitch)
                        + u64::from(offset)
                        + u64::from(bytes)
                        > u64::from(buffer.size())
                {
                    return Err(Error::INVALID_ARGUMENT);
                }
                Ok(Location::Linear {
                    buffer,
                    offset,
                    pitch,
                    extent: [w, height],
                    format,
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
                (Object::Buffer(dst), Object::Buffer(src)) if dst.size() == src.size() => {
                    list.copy_buffer_region(&dst, 0, &src, 0, src.size())
                }
                (Object::Texture(dst), Object::Texture(src)) if dst.layout() == src.layout() => {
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
        if a.u32(3) != 0 || dst.format() != src.format() {
            return Err(Error::INVALID_ARGUMENT);
        }
        let region = if a[5] == 0 {
            full(src.extent())
        } else {
            let bytes = memory::read::<24>(h, a[5])?;
            let word = |i| memory::at_u32(&bytes, i);
            if word(8) >= word(20) || word(0) >= word(12) || word(4) >= word(16) {
                return Ok(());
            }
            if word(8) != 0 || word(20) != 1 {
                return Err(Error::INVALID_ARGUMENT);
            }
            Rect {
                left: word(0),
                top: word(4),
                right: word(12),
                bottom: word(16),
            }
        };
        let [x, y] = [a.u32(1), a.u32(2)];
        let width = region.right - region.left;
        let height = region.bottom - region.top;
        if region.right > src.extent()[0]
            || region.bottom > src.extent()[1]
            || x.checked_add(width).is_none_or(|v| v > dst.extent()[0])
            || y.checked_add(height).is_none_or(|v| v > dst.extent()[1])
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        let to_image = matches!(dst, Location::Texture(_));
        match (dst, src) {
            (Location::Texture(dst), Location::Texture(src)) => {
                list.copy_texture_region(&dst, [x, y], &src, region)
            }
            (
                Location::Texture(texture),
                Location::Linear {
                    buffer,
                    offset,
                    pitch,
                    ..
                },
            )
            | (
                Location::Linear {
                    buffer,
                    offset,
                    pitch,
                    ..
                },
                Location::Texture(texture),
            ) => {
                let [bx, by] = if to_image {
                    [region.left, region.top]
                } else {
                    [x, y]
                };
                let pixel = texture.format();
                let size = pixel.block_extent();
                if !bx.is_multiple_of(size)
                    || matches!(pixel, crate::graphics::PixelFormat::Compressed(_))
                        && !by.is_multiple_of(4)
                {
                    return Err(Error::INVALID_ARGUMENT);
                }
                let offset = offset + pixel.rows(by) * pitch + bx / size * pixel.block_bytes();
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
                list.copy_buffer_texture(
                    &buffer,
                    &texture,
                    BufferImageCopy {
                        offset,
                        pitch,
                        region,
                        to_image,
                    },
                );
            }
            _ => return Err(Error::INVALID_ARGUMENT),
        }
        Ok(())
    }
}
