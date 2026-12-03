use super::{CubeFace, DirectDraw, DisplayMode, Error, Role, Surface, SurfaceDesc, Version};
use crate::graphics::{Image, PixelFormat};

use crate::graphics::PointerWidth;

#[derive(Clone, Copy)]
pub(super) struct Layout {
    pub(super) size: usize,
    pub(super) pixel: usize,
    pub(super) extended: bool,
}

impl Layout {
    pub(super) fn new(version: Version, pointers: PointerWidth) -> Self {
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
    pub(super) fn checked<'a>(&self, bytes: &'a [u8]) -> Result<&'a [u8], Error> {
        let span = bytes.get(..self.size).ok_or(Error::InvalidParams)?;
        if word(span, 0) != self.size as u32 {
            return Err(Error::InvalidParams);
        }
        Ok(span)
    }
}

pub(super) fn word(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap())
}
pub(super) fn put(bytes: &mut [u8], at: usize, n: u32) {
    bytes[at..at + 4].copy_from_slice(&n.to_le_bytes());
}

pub(super) const CAPS: u32 = 1;
pub(super) const HEIGHT: u32 = 2;
pub(super) const WIDTH: u32 = 4;
pub(super) const PITCH: u32 = 8;
pub(super) const BACKS: u32 = 0x20;
pub(super) const LEGACY_Z: u32 = 0x40;
pub(super) const LPSURFACE: u32 = 0x800;
pub(super) const FORMAT: u32 = 0x1000;
pub(super) const DEST_KEY: u32 = 0x4000;
pub(super) const SRC_KEY: u32 = 0x10000;
pub(super) const MIPS: u32 = 0x20000;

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
pub(super) const MANAGE: u32 = 0x10;
const D3D_MANAGE: u32 = 0x20000;
const CUBEMAP: u32 = 0x200;
const MIP_SUBLEVEL: u32 = 0x10000;

// Flags, bit count and the four DDPIXELFORMAT union words starting at dwRBitMask.
fn format_words(format: PixelFormat) -> [u32; 6] {
    match format {
        PixelFormat::Index8 => [0x60, 8, 0, 0, 0, 0],
        PixelFormat::Rgb555 => [0x40, 16, 0x7c00, 0x03e0, 0x001f, 0],
        PixelFormat::Rgb565 => [0x40, 16, 0xf800, 0x07e0, 0x001f, 0],
        PixelFormat::Bgr24 => [0x40, 24, 0xff0000, 0xff00, 0xff, 0],
        PixelFormat::Xrgb8888 => [0x40, 32, 0xff0000, 0xff00, 0xff, 0],
        PixelFormat::Abgr8888 => [0x41, 32, 0xff, 0xff00, 0xff0000, 0xff000000],
        PixelFormat::Argb8888 => [0x41, 32, 0xff0000, 0xff00, 0xff, 0xff000000],
        PixelFormat::V8U8 => [0x80000, 16, 0x00ff, 0xff00, 0, 0],
        PixelFormat::L6V5U5 => [0xc0000, 16, 0x001f, 0x03e0, 0xfc00, 0],
        PixelFormat::Z32Lockable => [0x400, 32, 0, u32::MAX, 0, 0],
        PixelFormat::Z32FloatLockable | PixelFormat::Stencil8Lockable => [0; 6], // No DirectDraw surface profile exposes these D3D9 formats.
        PixelFormat::Z16 | PixelFormat::Z16Lockable => [0x400, 16, 0, 0xffff, 0, 0],
        PixelFormat::Z24S8 => [0x4400, 32, 8, 0xffffff00, 0xff, 0],
        PixelFormat::Xrgb8888Srgb
        | PixelFormat::Argb8888Srgb
        | PixelFormat::Abgr8888Srgb
        | PixelFormat::Rg8Unorm
        | PixelFormat::R8Unorm
        | PixelFormat::A8Unorm
        | PixelFormat::Compressed(_)
        | PixelFormat::PackedRgb(_)
        | PixelFormat::Typed(_)
        | PixelFormat::Video(_)
        | PixelFormat::Z32Float
        | PixelFormat::Z32FloatS8 => [0; 6],
    }
}
pub(super) fn write_format(data: &mut [u8], at: usize, format: PixelFormat) {
    put(data, at, 32);
    for (offset, value) in [4, 12, 16, 20, 24, 28]
        .into_iter()
        .zip(format_words(format))
    {
        put(data, at + offset, value);
    }
}
pub(super) fn decode_format(bytes: &[u8]) -> Result<PixelFormat, Error> {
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
        PixelFormat::V8U8,
        PixelFormat::L6V5U5,
    ]
    .into_iter()
    .find(|&f| format_words(f) == fields)
    .ok_or(Error::InvalidFormat)
}

struct Creation {
    managed_caps: u32,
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
                | LPSURFACE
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
            || caps2 & !(MANAGE | D3D_MANAGE | CUBEMAP | CubeFace::ALL_CAPS | MIP_SUBLEVEL) != 0
            || layout.extended
                && (word(data, layout.pixel + 40) != 0 || word(data, layout.pixel + 44) != 0)
        {
            return Err(Error::Unsupported);
        }
        if caps & (SYSTEM | VIDEO) == SYSTEM | VIDEO
            || caps2 & (MANAGE | D3D_MANAGE) != 0 && caps & (SYSTEM | VIDEO) != 0
            || (caps & (PRIMARY | BACK | OVERLAY | TEXTURE | OFFSCREEN | ZBUFFER)).count_ones() > 1
        {
            return Err(Error::InvalidCaps);
        }
        let face_bits = caps2 & CubeFace::ALL_CAPS;
        let cube_faces = if caps2 & CUBEMAP != 0 {
            if face_bits == 0 {
                return Err(Error::InvalidParams);
            }
            if caps & (TEXTURE | COMPLEX) != TEXTURE | COMPLEX {
                return Err(Error::InvalidCaps);
            }
            Some(face_bits)
        } else {
            if face_bits != 0 {
                return Err(Error::InvalidCaps);
            }
            None
        };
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
            managed_caps: caps2 & (MANAGE | D3D_MANAGE),
            desc: SurfaceDesc {
                width,
                height,
                format,
                pitch,
                role,
                render_target: caps & DEVICE != 0,
                system_memory: caps & SYSTEM != 0,
                managed: caps2 & (MANAGE | D3D_MANAGE) != 0,
                cube_faces,
                back_buffers,
                mip_levels,
            },
            src_key: key(SRC_KEY, layout.pixel - 8)?,
            dest_key: key(DEST_KEY, layout.pixel - 24)?,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SurfaceMemory {
    pub address: u64,
    pub byte_len: usize,
    pub width: u32,
    pub height: u32,
    pub format: PixelFormat,
    pub pitch: u32,
}
impl SurfaceMemory {
    fn decode(pointers: PointerWidth, bytes: &[u8], desc: SurfaceDesc) -> Result<Self, Error> {
        let (address, max) = match pointers {
            PointerWidth::Bits32 => (u64::from(word(bytes, 36)), u64::from(u32::MAX)),
            PointerWidth::Bits64 => (
                u64::from_le_bytes(bytes[40..48].try_into().unwrap()),
                u64::MAX,
            ),
        };
        let pitch = desc.checked_pitch()?;
        let len = u64::from(pitch) * u64::from(desc.height);
        if address == 0 || len == 0 || len - 1 > max - address {
            return Err(Error::InvalidParams);
        }
        Ok(Self {
            address,
            byte_len: len.try_into().map_err(|_| Error::InvalidParams)?,
            width: desc.width,
            height: desc.height,
            format: desc.format,
            pitch,
        })
    }
    fn resolve(self, map: impl FnOnce(Self) -> Result<Image, Error>) -> Result<Image, Error> {
        let image = map(self)?;
        if image.width() != self.width
            || image.height() != self.height
            || image.format() != self.format
            || image.pitch() != self.pitch
        {
            return Err(Error::InvalidParams);
        }
        if image.leased() {
            return Err(Error::SurfaceBusy);
        }
        Ok(image)
    }
}

impl DirectDraw {
    pub fn create_surface_from_bytes(
        &self,
        pointers: PointerWidth,
        bytes: &[u8],
    ) -> Result<Surface, Error> {
        self.create_surface_with_memory(pointers, bytes, |_| Err(Error::InvalidParams))
    }

    /// The host resolves application-allocated pixels in the calling process.
    pub fn create_surface_with_memory(
        &self,
        pointers: PointerWidth,
        bytes: &[u8],
        map: impl FnOnce(SurfaceMemory) -> Result<Image, Error>,
    ) -> Result<Surface, Error> {
        let layout = Layout::new(self.version(), pointers);
        let creation = Creation::decode(layout, bytes, self.display_mode())?;
        let request = if word(bytes, 4) & LPSURFACE != 0 {
            let desc = creation.desc;
            if !desc.system_memory
                || desc.back_buffers != 0
                || desc.mip_levels != 1
                || desc.cube_faces.is_some()
                || !matches!(desc.role, Role::Offscreen | Role::Texture)
            {
                return Err(Error::InvalidCaps);
            }
            Some(SurfaceMemory::decode(pointers, bytes, desc)?)
        } else {
            None
        };
        let image = request.map(|request| request.resolve(map)).transpose()?;
        let surface = Surface::create_with_image(self, creation.desc, image)?;
        surface.set_managed_caps(creation.managed_caps);
        surface.inner.mapped_address.set(request.map(|r| r.address));
        surface.set_color_key(true, creation.src_key)?;
        surface.set_color_key(false, creation.dest_key)?;
        Ok(surface)
    }
}

impl Surface {
    pub fn set_descriptor_memory(
        &self,
        pointers: PointerWidth,
        bytes: &[u8],
        flags: u32,
        map: impl FnOnce(SurfaceMemory) -> Result<Image, Error>,
    ) -> Result<(), Error> {
        if flags != 0 || self.version() < Version::V3 {
            return Err(Error::InvalidParams);
        }
        let layout = Layout::new(self.version(), pointers);
        let data = layout.checked(bytes)?;
        let fields = word(data, 4);
        if fields & LPSURFACE == 0 || fields & !(LPSURFACE | PITCH | FORMAT | WIDTH | HEIGHT) != 0 {
            return Err(Error::InvalidParams);
        }
        let mut desc = self.descriptor();
        if !desc.system_memory
            || !matches!(desc.role, Role::Offscreen | Role::Texture)
            || desc.mip_levels != 1
            || desc.cube_faces.is_some()
        {
            return Err(Error::InvalidCaps);
        }
        if fields & WIDTH != 0 && word(data, 12) != desc.width
            || fields & HEIGHT != 0 && word(data, 8) != desc.height
        {
            return Err(Error::InvalidParams);
        }
        if fields & FORMAT != 0 {
            desc.format = decode_format(&data[layout.pixel..])?;
        }
        if fields & PITCH != 0 {
            let n = word(data, 16);
            if n as i32 <= 0 {
                return Err(Error::InvalidParams);
            }
            desc.pitch = Some(n);
        }
        let original = self.idle_image()?;
        let request = SurfaceMemory::decode(pointers, data, desc)?;
        let image = request.resolve(map)?;
        if self.backing_image()?.id() != original.id() {
            return Err(Error::SurfaceBusy);
        }
        self.set_surface_image(image)?;
        self.inner.mapped_address.set(Some(request.address));
        Ok(())
    }
    fn native_caps(&self) -> [u32; 4] {
        let desc = self.descriptor();
        let mut caps = match desc.role {
            Role::Primary => PRIMARY,
            Role::Offscreen => OFFSCREEN,
            Role::Texture => TEXTURE,
            Role::BackBuffer if self.is_first_back_buffer() => BACK,
            Role::BackBuffer => 0,
            Role::Depth => ZBUFFER,
            Role::Overlay => OVERLAY,
        };
        caps |= if desc.system_memory || desc.managed {
            SYSTEM
        } else {
            VIDEO
        };
        if desc.render_target {
            caps |= DEVICE;
        }
        if desc.role == Role::BackBuffer {
            caps |= FLIP | COMPLEX;
        }
        if desc.back_buffers != 0 {
            caps |= FLIP | COMPLEX | 0x20; // DDSCAPS_FRONTBUFFER
        }
        if desc.cube_faces.is_some() {
            caps |= COMPLEX;
        }
        if self.is_mip_sublevel() {
            caps |= MIPMAP | COMPLEX;
        }
        if desc.mip_levels > 1 {
            caps |= COMPLEX | MIPMAP;
        }
        let caps2 = self.managed_caps()
            | if self.is_mip_sublevel() {
                MIP_SUBLEVEL
            } else {
                0
            }
            | desc.cube_faces.map_or(0, |f| CUBEMAP | f);
        [caps, caps2, 0, 0]
    }
    /// Return the one directly attached surface covering the requested DDSCAPS/DDSCAPS2 flags.
    pub fn attached_surface(&self, caps: &[u8]) -> Result<Surface, Error> {
        let count = if self.version() >= Version::V4 { 4 } else { 1 };
        if caps.len() < count * 4 {
            return Err(Error::InvalidParams);
        }
        let mut found = None;
        self.enumerate_attachments(|surface| {
            if surface
                .native_caps()
                .iter()
                .take(count)
                .enumerate()
                .all(|(i, native)| word(caps, i * 4) & !native == 0)
            {
                if found.is_some() {
                    found = None;
                    return false;
                }
                found = Some(surface);
            }
            true
        })?;
        found.ok_or(Error::NotFound)
    }
    pub fn write_pixel_format(&self, bytes: &mut [u8]) -> Result<(), Error> {
        let out = bytes.get_mut(..32).ok_or(Error::InvalidParams)?;
        if word(out, 0) != 32 {
            return Err(Error::InvalidParams);
        }
        out.fill(0);
        write_format(out, 0, self.descriptor().format);
        Ok(())
    }
    /// Write only this view's structure. The caller supplies dwSize.
    pub fn write_descriptor(&self, pointers: PointerWidth, bytes: &mut [u8]) -> Result<(), Error> {
        let layout = Layout::new(self.version(), pointers);
        layout.checked(bytes)?;
        let desc = self.descriptor();
        let pitch = desc.checked_pitch()?;
        if pointers == PointerWidth::Bits32
            && self
                .inner
                .mapped_address
                .get()
                .is_some_and(|p| p > u64::from(u32::MAX))
        {
            return Err(Error::InvalidParams);
        }
        let data = &mut bytes[..layout.size];
        data.fill(0);
        let mut flags = CAPS | HEIGHT | WIDTH | PITCH | FORMAT;
        if desc.back_buffers != 0 {
            flags |= BACKS;
            put(data, 20, desc.back_buffers);
        }
        if desc.mip_levels > 1 || self.is_mip_sublevel() {
            flags |= MIPS;
            put(data, 24, desc.mip_levels);
        }
        put(data, 0, layout.size as u32);
        put(data, 8, desc.height);
        put(data, 12, desc.width);
        put(data, 16, pitch);
        write_format(data, layout.pixel, desc.format);
        let [caps, caps2, _, _] = self.native_caps();
        put(data, layout.pixel + 32, caps);
        if layout.extended {
            put(data, layout.pixel + 36, caps2);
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
        if let Some(address) = self.inner.mapped_address.get() {
            match pointers {
                PointerWidth::Bits32 => {
                    put(data, 36, address as u32);
                }
                PointerWidth::Bits64 => data[40..48].copy_from_slice(&address.to_le_bytes()),
            }
            flags |= LPSURFACE;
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
    fn caller_memory_follows_its_view_and_relocation_preserves_the_previous_allocation() {
        let dd = DirectDraw::new(Version::V7);
        dd.set_cooperative_level(CooperativeLevel::Normal { window: None })
            .unwrap();
        let mut desc = [0u8; 136];
        for (at, val) in [
            (0, 136),
            (4, CAPS | WIDTH | HEIGHT | PITCH | LPSURFACE),
            (8, 2),
            (12, 3),
            (16, 16),
            (112, SYSTEM | OFFSCREEN),
        ] {
            put(&mut desc, at, val);
        }
        let base = 0x1_1234_0000u64;
        desc[40..48].copy_from_slice(&base.to_le_bytes());
        let original = Image::with_pitch(3, 2, PixelFormat::Xrgb8888, 16).unwrap();
        let s = dd
            .create_surface_with_memory(PointerWidth::Bits64, &desc, |span| {
                assert_eq!((span.address, span.byte_len), (base, 32));
                Ok(original.clone())
            })
            .unwrap();
        let alias = dd.duplicate_surface(&s).unwrap();
        let replacement = Image::with_pitch(3, 2, PixelFormat::Xrgb8888, 16).unwrap();
        put(&mut desc, 4, LPSURFACE);
        desc[40..48].copy_from_slice(&(base + 32).to_le_bytes());
        s.set_descriptor_memory(PointerWidth::Bits64, &desc, 0, |_| Ok(replacement.clone()))
            .unwrap();
        assert_eq!(s.read_image().unwrap().id(), replacement.id());
        assert_eq!(alias.read_image().unwrap().id(), original.id());
        alias
            .write_descriptor(PointerWidth::Bits64, &mut desc)
            .unwrap();
        assert_eq!(u64::from_le_bytes(desc[40..48].try_into().unwrap()), base);
        put(&mut desc, 4, LPSURFACE);
        desc[40..48].copy_from_slice(&u64::MAX.to_le_bytes());
        assert!(matches!(
            s.set_descriptor_memory(PointerWidth::Bits64, &desc, 0, |_| unreachable!()),
            Err(Error::InvalidParams)
        ));
        assert_eq!(s.read_image().unwrap().id(), replacement.id());
    }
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
            let mut format = [0xdd; 36];
            assert_eq!(s.write_pixel_format(&mut format), Err(Error::InvalidParams));
            assert_eq!(format, [0xdd; 36]);
            put(&mut format, 0, 32);
            s.query_interface(v)
                .write_pixel_format(&mut format)
                .unwrap();
            assert_eq!(&format[..32], &bytes[pixel..pixel + 32]);
            assert_eq!(&format[32..], &[0xdd; 4]);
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
