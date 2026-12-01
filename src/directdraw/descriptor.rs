use super::{DirectDraw, DisplayMode, Error, Role, Surface, SurfaceDesc, Version};
use crate::graphics::PixelFormat;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PointerWidth {
    Bits32,
    Bits64,
}

struct Layout {
    size: usize,
    pixel: usize,
    extended: bool,
}

impl Layout {
    fn new(version: Version, pointers: PointerWidth) -> Self {
        let extended = version >= Version::V4;
        let (size, pixel) = match (pointers, extended) {
            (PointerWidth::Bits32, false) => (108, 72),
            (PointerWidth::Bits32, true) => (124, 72),
            (PointerWidth::Bits64, false) => (120, 80),
            (PointerWidth::Bits64, true) => (136, 80),
        };
        Self {
            size,
            pixel,
            extended,
        }
    }
    fn checked<'a>(&self, bytes: &'a [u8]) -> Result<&'a [u8], Error> {
        let span = bytes.get(..self.size).ok_or(Error::InvalidParams)?;
        if word(span, 0) != self.size as u32 {
            return Err(Error::InvalidParams);
        }
        Ok(span)
    }
}

fn word(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap())
}
fn put(bytes: &mut [u8], at: usize, n: u32) {
    bytes[at..at + 4].copy_from_slice(&n.to_le_bytes());
}

const CAPS: u32 = 1;
const HEIGHT: u32 = 2;
const WIDTH: u32 = 4;
const PITCH: u32 = 8;
const BACKS: u32 = 0x20;
const LEGACY_Z: u32 = 0x40;
const FORMAT: u32 = 0x1000;
const DEST_KEY: u32 = 0x4000;
const SRC_KEY: u32 = 0x10000;
const MIPS: u32 = 0x20000;

const BACK: u32 = 4;
const COMPLEX: u32 = 8;
const FLIP: u32 = 16;
const OFFSCREEN: u32 = 0x40;
const OVERLAY: u32 = 0x80;
const PRIMARY: u32 = 0x200;
const SYSTEM: u32 = 0x800;
const TEXTURE: u32 = 0x1000;
const DEVICE: u32 = 0x2000;
const VIDEO: u32 = 0x4000;
const ZBUFFER: u32 = 0x20000;
const MIPMAP: u32 = 0x400000;
const MANAGE: u32 = 0x10;
const D3D_MANAGE: u32 = 0x20000;

// Flags, bit count and the four DDPIXELFORMAT union words starting at dwRBitMask.
fn format_words(format: PixelFormat) -> [u32; 6] {
    match format {
        PixelFormat::Index8 => [0x60, 8, 0, 0, 0, 0],
        PixelFormat::Rgb555 => [0x40, 16, 0x7c00, 0x03e0, 0x001f, 0],
        PixelFormat::Rgb565 => [0x40, 16, 0xf800, 0x07e0, 0x001f, 0],
        PixelFormat::Bgr24 => [0x40, 24, 0xff0000, 0xff00, 0xff, 0],
        PixelFormat::Xrgb8888 => [0x40, 32, 0xff0000, 0xff00, 0xff, 0],
        PixelFormat::Argb8888 => [0x41, 32, 0xff0000, 0xff00, 0xff, 0xff000000],
        PixelFormat::Z16 => [0x400, 16, 0, 0xffff, 0, 0],
        PixelFormat::Z24S8 => [0x4400, 32, 8, 0xffffff00, 0xff, 0],
    }
}
fn decode_format(bytes: &[u8]) -> Result<PixelFormat, Error> {
    if word(bytes, 0) != 32 {
        return Err(Error::InvalidFormat);
    }
    let flags = word(bytes, 4);
    let mut fields = [
        flags,
        word(bytes, 12),
        word(bytes, 16),
        word(bytes, 20),
        word(bytes, 24),
        word(bytes, 28),
    ];
    if flags == 0x20 || flags == 0x60 {
        return (fields[1] == 8)
            .then_some(PixelFormat::Index8)
            .ok_or(Error::InvalidFormat);
    }
    if flags == 0x400 && fields[1] == 16 && (fields[3] == 0 || fields[3] == 0xffff) {
        return Ok(PixelFormat::Z16);
    }
    if flags == 0x40 {
        fields[5] = 0;
    }
    [
        PixelFormat::Rgb555,
        PixelFormat::Rgb565,
        PixelFormat::Bgr24,
        PixelFormat::Xrgb8888,
        PixelFormat::Argb8888,
        PixelFormat::Z24S8,
    ]
    .into_iter()
    .find(|&f| format_words(f) == fields)
    .ok_or(Error::InvalidFormat)
}

struct Creation {
    desc: SurfaceDesc,
    src_key: Option<(u32, u32)>,
    dest_key: Option<(u32, u32)>,
}

impl Creation {
    fn decode(layout: Layout, bytes: &[u8], mode: DisplayMode) -> Result<Self, Error> {
        let data = layout.checked(bytes)?;
        let flags = word(data, 4);
        if flags & CAPS == 0 || (flags & (MIPS | LEGACY_Z)).count_ones() > 1 {
            return Err(Error::InvalidParams);
        }
        if flags
            & !(CAPS
                | HEIGHT
                | WIDTH
                | PITCH
                | BACKS
                | LEGACY_Z
                | FORMAT
                | DEST_KEY
                | SRC_KEY
                | MIPS)
            != 0
        {
            return Err(Error::Unsupported);
        }
        let caps = word(data, layout.pixel + 32);
        let caps2 = if layout.extended {
            word(data, layout.pixel + 36)
        } else {
            0
        };
        if caps
            & !(BACK
                | COMPLEX
                | FLIP
                | OFFSCREEN
                | OVERLAY
                | PRIMARY
                | SYSTEM
                | TEXTURE
                | DEVICE
                | VIDEO
                | ZBUFFER
                | MIPMAP)
            != 0
            || caps2 & !(MANAGE | D3D_MANAGE) != 0
            || layout.extended
                && (word(data, layout.pixel + 40) != 0 || word(data, layout.pixel + 44) != 0)
        {
            return Err(Error::Unsupported);
        }
        if caps & (SYSTEM | VIDEO) == SYSTEM | VIDEO
            || (caps & (PRIMARY | BACK | OVERLAY | TEXTURE | OFFSCREEN | ZBUFFER)).count_ones() > 1
        {
            return Err(Error::InvalidCaps);
        }
        let role = match caps & (PRIMARY | BACK | OVERLAY | TEXTURE | ZBUFFER) {
            PRIMARY => Role::Primary,
            BACK => Role::BackBuffer,
            OVERLAY => Role::Overlay,
            TEXTURE => Role::Texture,
            ZBUFFER => Role::Depth,
            _ => Role::Offscreen,
        };
        let dims = flags & (WIDTH | HEIGHT);
        if role == Role::Primary && dims != 0 || role != Role::Primary && dims != (WIDTH | HEIGHT) {
            return Err(Error::InvalidParams);
        }
        let (width, height) = if role == Role::Primary {
            (mode.width, mode.height)
        } else {
            (word(data, 12), word(data, 8))
        };
        let format = if flags & LEGACY_Z != 0 {
            if layout.extended || flags & FORMAT != 0 || role != Role::Depth {
                return Err(Error::InvalidParams);
            }
            match word(data, 24) {
                16 => PixelFormat::Z16,
                _ => return Err(Error::InvalidFormat),
            }
        } else if flags & FORMAT != 0 {
            decode_format(&data[layout.pixel..])?
        } else {
            match mode.bits {
                8 => PixelFormat::Index8,
                16 => PixelFormat::Rgb565,
                32 => PixelFormat::Xrgb8888,
                _ => return Err(Error::InvalidFormat),
            }
        };
        let back_buffers = if flags & BACKS != 0 {
            word(data, 20)
        } else {
            0
        };
        if (caps & FLIP != 0) != (back_buffers != 0)
            || back_buffers != 0 && caps & COMPLEX == 0
            || flags & MIPS != 0 && caps & MIPMAP == 0
        {
            return Err(Error::InvalidCaps);
        }
        let mip_levels = if flags & MIPS != 0 {
            word(data, 24)
        } else if caps & (COMPLEX | MIPMAP) == COMPLEX | MIPMAP {
            u32::BITS - width.max(height).leading_zeros()
        } else {
            1
        };
        let pitch = if flags & PITCH != 0 {
            let n = word(data, 16);
            if (n as i32) <= 0 {
                return Err(Error::InvalidParams);
            }
            Some(n)
        } else {
            None
        };
        let key = |flag, offset| {
            if flags & flag == 0 {
                return Ok(None);
            }
            let pair = (word(data, offset), word(data, offset + 4));
            if pair.0 > pair.1 {
                return Err(Error::InvalidParams);
            }
            Ok(Some(pair))
        };
        Ok(Self {
            desc: SurfaceDesc {
                width,
                height,
                format,
                pitch,
                role,
                render_target: caps & DEVICE != 0,
                system_memory: caps & SYSTEM != 0,
                managed: caps2 != 0,
                back_buffers,
                mip_levels,
            },
            src_key: key(SRC_KEY, layout.pixel - 8)?,
            dest_key: key(DEST_KEY, layout.pixel - 24)?,
        })
    }
}

impl DirectDraw {
    pub fn create_surface_from_bytes(
        &self,
        pointers: PointerWidth,
        bytes: &[u8],
    ) -> Result<Surface, Error> {
        let creation = Creation::decode(
            Layout::new(self.version(), pointers),
            bytes,
            self.display_mode(),
        )?;
        let surface = self.create_surface(creation.desc)?;
        surface.set_color_key(true, creation.src_key)?;
        surface.set_color_key(false, creation.dest_key)?;
        Ok(surface)
    }
}

impl Surface {
    /// Write only this view's structure. The caller supplies dwSize.
    pub fn write_descriptor(&self, pointers: PointerWidth, bytes: &mut [u8]) -> Result<(), Error> {
        let layout = Layout::new(self.version(), pointers);
        layout.checked(bytes)?;
        let desc = self.descriptor();
        let pitch = desc.checked_pitch()?;
        let data = &mut bytes[..layout.size];
        data.fill(0);
        let mut flags = CAPS | HEIGHT | WIDTH | PITCH | FORMAT;
        let mut caps = match desc.role {
            Role::Primary => PRIMARY,
            Role::Offscreen => OFFSCREEN,
            Role::Texture => TEXTURE,
            Role::BackBuffer => BACK,
            Role::Depth => ZBUFFER,
            Role::Overlay => OVERLAY,
        };
        caps |= if desc.system_memory { SYSTEM } else { VIDEO };
        if desc.render_target {
            caps |= DEVICE;
        }
        if desc.back_buffers != 0 {
            caps |= FLIP | COMPLEX;
            flags |= BACKS;
            put(data, 20, desc.back_buffers);
        }
        if desc.mip_levels > 1 {
            caps |= COMPLEX | MIPMAP;
            flags |= MIPS;
            put(data, 24, desc.mip_levels);
        }
        put(data, 0, layout.size as u32);
        put(data, 8, desc.height);
        put(data, 12, desc.width);
        put(data, 16, pitch);
        put(data, layout.pixel, 32);
        let fields = format_words(desc.format);
        for (offset, v) in [4, 12, 16, 20, 24, 28].into_iter().zip(fields) {
            put(data, layout.pixel + offset, v);
        }
        put(data, layout.pixel + 32, caps);
        if layout.extended && desc.managed {
            put(data, layout.pixel + 36, MANAGE);
        }
        for (source, flag, offset) in [
            (true, SRC_KEY, layout.pixel - 8),
            (false, DEST_KEY, layout.pixel - 24),
        ] {
            if let Ok((lo, hi)) = self.color_key(source) {
                flags |= flag;
                put(data, offset, lo);
                put(data, offset + 4, hi);
            }
        }
        put(data, 4, flags);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::directdraw::CooperativeLevel;
    #[test]
    fn descriptor_views_respect_native_field_offsets_and_preserve_guards() {
        let dd = DirectDraw::new(Version::V7);
        dd.set_cooperative_level(CooperativeLevel::Normal { window: None })
            .unwrap();
        let s = dd
            .create_surface(SurfaceDesc::offscreen(13, 7, PixelFormat::Rgb565))
            .unwrap();
        for (p, v, len, pixel) in [
            (PointerWidth::Bits32, Version::V1, 108, 72),
            (PointerWidth::Bits32, Version::V4, 124, 72),
            (PointerWidth::Bits64, Version::V2, 120, 80),
            (PointerWidth::Bits64, Version::V7, 136, 80),
        ] {
            let mut bytes = vec![0xdd; len + 8];
            put(&mut bytes, 0, len as u32);
            s.query_interface(v)
                .write_descriptor(p, &mut bytes)
                .unwrap();
            assert_eq!(&bytes[len..], &[0xdd; 8]);
            assert_eq!(word(&bytes, pixel + 16), 0xf800);
            let owner = dd.query_interface(v);
            let result = owner.create_surface_from_bytes(p, &bytes).unwrap();
            assert_eq!(result.descriptor().format, PixelFormat::Rgb565);
            assert_eq!(result.descriptor().pitch, Some(28));
            put(&mut bytes, 4, CAPS | HEIGHT | WIDTH | MIPS | LEGACY_Z);
            assert!(matches!(
                owner.create_surface_from_bytes(p, &bytes),
                Err(Error::InvalidParams)
            ));
        }
    }
}
