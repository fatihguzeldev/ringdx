use super::*;
use crate::graphics::{Clear, Rect as GpuRect, RenderError, Renderer, SourceKeyBlit};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RasterOp {
    #[default]
    Copy,
    Fill(u32),
    Black,
    White,
    /// The eight ROP3 truth-table entries, indexed by (pattern, source, destination).
    Rop3 {
        table: u8,
        pattern: u32,
    },
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Blit {
    pub op: RasterOp,
    pub source_key: bool,
    pub destination_key: bool,
    pub mirror_x: bool,
    pub mirror_y: bool,
}
impl RasterOp {
    fn fill_value(self) -> Option<u32> {
        match self {
            Self::Fill(v) => Some(v),
            Self::Black => Some(0),
            Self::White => Some(u32::MAX),
            _ => None,
        }
    }
    fn needs_source(self) -> bool {
        match self {
            Self::Copy => true,
            Self::Rop3 { table, .. } => ((table ^ (table >> 2)) & 0x33) != 0,
            _ => false,
        }
    }
    fn apply(self, src: u32, dst: u32) -> u32 {
        match self {
            Self::Copy => src,
            Self::Fill(v) => v,
            Self::Black => 0,
            Self::White => u32::MAX,
            Self::Rop3 { table, pattern } => {
                let mut result = 0;
                for index in 0..8 {
                    if table & (1 << index) != 0 {
                        let p = if index & 4 != 0 { pattern } else { !pattern };
                        let s = if index & 2 != 0 { src } else { !src };
                        let d = if index & 1 != 0 { dst } else { !dst };
                        result |= p & s & d;
                    }
                }
                result
            }
        }
    }
}
pub(super) fn raw(bytes: &[u8], offset: usize, bpp: usize) -> u32 {
    let mut value = [0; 4];
    value[..bpp].copy_from_slice(&bytes[offset..offset + bpp]);
    u32::from_le_bytes(value)
}
pub(super) fn unpack(value: u32, f: PixelFormat, palette: Option<(&[PaletteEntry], bool)>) -> u32 {
    let expand = |v: u32, max: u32| (v * 255 + max / 2) / max;
    match f {
        PixelFormat::Rgb555 => {
            0xff000000
                | expand((value >> 10) & 31, 31) << 16
                | expand((value >> 5) & 31, 31) << 8
                | expand(value & 31, 31)
        }
        PixelFormat::Rgb565 => {
            0xff000000
                | expand((value >> 11) & 31, 31) << 16
                | expand((value >> 5) & 63, 63) << 8
                | expand(value & 31, 31)
        }
        PixelFormat::Index8 => {
            let (entries, alpha) = palette.unwrap_or_default();
            let entry = entries.get(value as usize).copied().unwrap_or_default();
            u32::from_le_bytes(entry.color(alpha))
        }
        PixelFormat::Bgr24 | PixelFormat::Xrgb8888 => value | 0xff000000,
        _ => value,
    }
}
fn pack(value: u32, f: PixelFormat) -> u32 {
    let bits = |shift: u32, mask: u32| (((value >> shift) & 255) * mask + 127) / 255;
    match f {
        PixelFormat::Rgb555 => bits(16, 31) << 10 | bits(8, 31) << 5 | bits(0, 31),
        PixelFormat::Rgb565 => bits(16, 31) << 11 | bits(8, 63) << 5 | bits(0, 31),
        PixelFormat::Xrgb8888 | PixelFormat::Bgr24 => value & 0xffffff,
        _ => value,
    }
}
fn keyed(value: u32, key: Option<(u32, u32)>) -> bool {
    key.is_some_and(|(min, max)| value >= min && value <= max)
}
fn size(rect: Rect) -> (u64, u64) {
    (
        (i64::from(rect.right) - i64::from(rect.left)) as u64,
        (i64::from(rect.bottom) - i64::from(rect.top)) as u64,
    )
}

fn gpu_rect(rect: Rect) -> GpuRect {
    GpuRect {
        left: rect.left as u32,
        top: rect.top as u32,
        right: rect.right as u32,
        bottom: rect.bottom as u32,
    }
}

impl From<RenderError> for Error {
    fn from(error: RenderError) -> Self {
        match error {
            RenderError::InvalidCall => Self::InvalidParams,
            RenderError::Unsupported => Self::Unsupported,
            RenderError::DeviceLost => Self::SurfaceLost,
            RenderError::OutOfMemory => Self::OutOfVideoMemory,
            RenderError::WouldBlock => Self::WasStillDrawing,
        }
    }
}

impl Surface {
    pub fn blt_batch(&self, _batch: Option<&[u8]>, _count: u32, _flags: u32) -> Result<(), Error> {
        Err(Error::Unsupported)
    }
    fn checked_copy_rects(
        &self,
        dst: Rect,
        source: &Surface,
        src: Rect,
    ) -> Result<(Image, Image), Error> {
        if !self.same_device(source) {
            return Err(Error::InvalidObject);
        }
        let dst_image = self.idle_image()?;
        let src_image = source.idle_image()?;
        if !dst.inside(Rect::full(&dst_image)) || !src.inside(Rect::full(&src_image)) {
            return Err(Error::InvalidRect);
        }
        if size(src) != size(dst) || src_image.format() != dst_image.format() {
            return Err(Error::Unsupported);
        }
        Ok((dst_image, src_image))
    }
    /// Encode an equal-format, unscaled copy through a backend that can access both images.
    /// The encoder must preserve original source pixels for overlapping aliases.
    pub fn copy_with<E>(
        &self,
        dst: Rect,
        source: &Surface,
        src: Rect,
        encode: impl FnOnce(&Image, Rect, &Image, Rect) -> Result<(), E>,
    ) -> Result<Result<(), E>, Error> {
        let (dest, from) = self.checked_copy_rects(dst, source, src)?;
        if self.inner.clipper.borrow().is_some() {
            return Err(Error::Unsupported);
        }
        Ok(encode(&from, src, &dest, dst))
    }
    pub fn blt_fast(
        &self,
        x: i32,
        y: i32,
        source: &Surface,
        src: Option<Rect>,
        src_key: bool,
        dst_key: bool,
    ) -> Result<(), Error> {
        self.fast(None, [x, y], source, src, src_key, dst_key)
    }
    pub fn blt_fast_with_renderer(
        &self,
        renderer: &mut impl Renderer,
        position: [i32; 2],
        source: &Surface,
        src: Option<Rect>,
        flags: u32,
    ) -> Result<(), Error> {
        if flags & !0x33 != 0 || flags & 0x30 == 0x30 {
            return Err(Error::InvalidParams);
        }
        self.fast(
            Some(renderer),
            position,
            source,
            src,
            flags & 1 != 0,
            flags & 2 != 0,
        )
    }
    fn fast(
        &self,
        renderer: Option<&mut dyn Renderer>,
        [x, y]: [i32; 2],
        source: &Surface,
        src: Option<Rect>,
        src_key: bool,
        dst_key: bool,
    ) -> Result<(), Error> {
        if self.inner.clipper.borrow().is_some() {
            return Err(Error::CantClip);
        }
        let from = source.idle_image()?;
        let src = src.unwrap_or_else(|| Rect::full(&from));
        if !src.inside(Rect::full(&from)) {
            return Err(Error::InvalidRect);
        }
        let dst = Rect::new(
            x,
            y,
            x.checked_add(src.right - src.left)
                .ok_or(Error::InvalidRect)?,
            y.checked_add(src.bottom - src.top)
                .ok_or(Error::InvalidRect)?,
        );
        self.blit(
            renderer,
            Some(dst),
            Some(source),
            Some(src),
            Blit {
                source_key: src_key,
                destination_key: dst_key,
                ..Blit::default()
            },
        )
    }
    pub fn blt(
        &self,
        dst: Option<Rect>,
        source: Option<&Surface>,
        src: Option<Rect>,
        options: Blit,
    ) -> Result<(), Error> {
        self.blit(None, dst, source, src, options)
    }
    /// Submit GPU copies through the active renderer. Packed pixel effects use
    /// native bytes and report the backing to synchronize if the CPU copy is stale.
    pub fn blt_with_renderer(
        &self,
        renderer: &mut impl Renderer,
        dst: Option<Rect>,
        source: Option<&Surface>,
        src: Option<Rect>,
        options: Blit,
    ) -> Result<(), Error> {
        self.blit(Some(renderer), dst, source, src, options)
    }

    fn blit(
        &self,
        renderer: Option<&mut dyn Renderer>,
        dst: Option<Rect>,
        source: Option<&Surface>,
        src: Option<Rect>,
        options: Blit,
    ) -> Result<(), Error> {
        self.check_flip_access()?;
        if let Some(surface) = source {
            surface.check_flip_access()?;
        }
        let dest = self.idle_image()?;
        let dst = dst.unwrap_or_else(|| Rect::full(&dest));
        if !dst.valid() {
            return Err(Error::InvalidRect);
        }
        if source.is_some_and(|s| !self.same_device(s)) {
            return Err(Error::InvalidObject);
        }
        let source = match source {
            Some(s) => Some((s, s.idle_image()?)),
            None if options.op.needs_source() || options.source_key || src.is_some() => {
                return Err(Error::InvalidParams);
            }
            None => None,
        };
        let from = source.as_ref().map(|(_, image)| image);
        let src = src.or_else(|| from.map(Rect::full)).unwrap_or(dst);
        if from.is_some_and(|i| !src.inside(Rect::full(i))) {
            return Err(Error::InvalidRect);
        }
        if from.is_some_and(|i| {
            i.format() != dest.format()
                && (dest.format() == PixelFormat::Index8
                    || depth_format(i.format())
                    || depth_format(dest.format()))
        }) {
            return Err(Error::InvalidFormat);
        }
        let clipper = self.inner.clipper.borrow().clone();
        if clipper.is_none() && !dst.inside(Rect::full(&dest)) {
            return Err(Error::InvalidRect);
        }
        let Some(area) = dst.intersection(Rect::full(&dest)) else {
            return Ok(());
        };
        let clips = clipper.map(|c| c.clip_list(Some(area))).transpose()?;
        if clips.as_ref().is_some_and(Vec::is_empty) {
            return Ok(());
        }
        let source_key = if options.source_key {
            Some(
                source
                    .as_ref()
                    .ok_or(Error::InvalidParams)?
                    .0
                    .color_key(true)?,
            )
        } else {
            None
        };
        let destination_key = if options.destination_key {
            Some(self.color_key(false)?)
        } else {
            None
        };
        let palette = if from.is_some_and(|i| {
            i.format() == PixelFormat::Index8 && dest.format() != PixelFormat::Index8
        }) {
            Some(source.as_ref().unwrap().0.palette()?)
        } else {
            None
        };
        if let Some(r) = renderer
            && !self.descriptor().system_memory
        {
            // A single copy preserves command atomicity. For a fragmented region
            // an aliased early write could destroy a later rectangle's source.
            let copy_area = match clips.as_deref() {
                None => Some(area),
                Some([r]) => Some(*r),
                _ => None,
            };
            let submitted = if let (Some(from), Some(c)) = (from, copy_area)
                && options == Blit::default()
                && from.format() == dest.format()
                && size(src) == size(dst)
                // GPU color views normalize the unused X bits. Preserve the
                // exact native words supplied by a CPU writer.
                && !(from.cpu_is_current() && matches!(from.format(), PixelFormat::Rgb555 | PixelFormat::Xrgb8888))
            {
                let sx = src.left + (c.left - dst.left);
                let sy = src.top + (c.top - dst.top);
                let original = Rect::new(sx, sy, sx + (c.right - c.left), sy + (c.bottom - c.top));
                r.copy_rect(from, gpu_rect(original), &dest, c.left as u32, c.top as u32)
            } else if let (Some(from), Some(key)) = (from, source_key)
                && dest.format() == PixelFormat::Argb8888
                && from.format() == dest.format()
                && (!dest.cpu_is_current() || !from.cpu_is_current())
                && from.id() != dest.id()
                && options.op == RasterOp::Copy
                && !options.destination_key
                && !options.mirror_x
                && !options.mirror_y
            {
                let regions: Vec<_> = clips
                    .as_deref()
                    .unwrap_or(std::slice::from_ref(&area))
                    .iter()
                    .copied()
                    .map(gpu_rect)
                    .collect();
                r.blit_source_key(SourceKeyBlit {
                    source: from,
                    source_rect: gpu_rect(src),
                    destination: &dest,
                    destination_rect: [dst.left, dst.top, dst.right, dst.bottom],
                    clips: &regions,
                    key,
                })
            } else if (from.is_some_and(|i| !i.cpu_is_current()) || !dest.cpu_is_current())
                && (options.op.fill_value().is_none()
                    || destination_key.is_some()
                    || source_key.is_some()
                    || matches!(dest.format(), PixelFormat::Xrgb8888 | PixelFormat::Rgb555))
                && dest.format() != PixelFormat::Index8
                && !depth_format(dest.format())
            {
                let (table, pattern) = match options.op {
                    RasterOp::Copy => (0xcc, 0),
                    RasterOp::Rop3 { table, pattern } => (table, pattern),
                    op => (0xf0, op.fill_value().unwrap()),
                };
                let regions: Vec<_> = clips
                    .as_deref()
                    .unwrap_or(std::slice::from_ref(&area))
                    .iter()
                    .copied()
                    .map(gpu_rect)
                    .collect();
                r.blit_native(crate::graphics::NativeBlit {
                    source: from,
                    palette: palette.as_ref().map(Palette::image),
                    source_rect: if from.is_some() {
                        gpu_rect(src)
                    } else {
                        GpuRect {
                            left: 0,
                            top: 0,
                            right: 1,
                            bottom: 1,
                        }
                    },
                    destination: &dest,
                    destination_rect: [dst.left, dst.top, dst.right, dst.bottom],
                    clips: &regions,
                    source_key,
                    destination_key,
                    table,
                    pattern,
                    mirror: [options.mirror_x, options.mirror_y],
                })
            } else {
                Err(RenderError::Unsupported)
            };
            match submitted {
                Ok(()) => {
                    let fence = r.blit_completion()?;
                    self.set_blt_completion(fence.clone());
                    if let Some((s, _)) = &source {
                        s.set_blt_completion(fence);
                    }
                    return Ok(());
                }
                Err(RenderError::Unsupported) => (),
                Err(e) => return Err(e.into()),
            }
            if let Some(fill) = options.op.fill_value()
                && !dest.cpu_is_current()
                && source_key.is_none()
                && destination_key.is_none()
                && matches!(
                    dest.format(),
                    PixelFormat::Argb8888 | PixelFormat::Rgb565 | PixelFormat::Bgr24
                )
            {
                let native = unpack(fill, dest.format(), None);
                let color = [16, 8, 0, 24].map(|shift| ((native >> shift) & 255u32) as f32 / 255.);
                let rects = clips.as_deref().unwrap_or(std::slice::from_ref(&area));
                let regions: Vec<_> = rects.iter().copied().map(gpu_rect).collect();
                let regions = if rects == [Rect::full(&dest)] {
                    &[][..]
                } else {
                    &regions
                };
                match r.clear(Clear {
                    target: &dest,
                    depth: None,
                    rects: regions,
                    color: Some(color),
                    z: None,
                    stencil: None,
                }) {
                    Err(RenderError::Unsupported) => (),
                    Ok(()) => {
                        self.set_blt_completion(r.blit_completion()?);
                        return Ok(());
                    }
                    Err(e) => return Err(e.into()),
                }
            }
        }
        if !dest.cpu_is_current() {
            // When every byte is being replaced, stale destination pixels
            // cannot affect the result. Padding is outside the blit rectangle.
            if clips.is_none()
                && area == Rect::full(&dest)
                && dst == area
                && source_key.is_none()
                && destination_key.is_none()
                && dest.width() * dest.format().bytes_per_pixel() == dest.pitch()
            {
                if let Some(image) = from
                    && options == Blit::default()
                    && image.format() == dest.format()
                    && src == Rect::full(image)
                    && size(src) == size(dst)
                    && image.pitch() == dest.pitch()
                {
                    return image
                        .try_read(|bytes| {
                            dest.replace_bytes(bytes).map_err(|e| image_error(&dest, e))
                        })
                        .map_err(|e| image_error(image, e))?;
                }
                if let Some(value) = options.op.fill_value() {
                    let pixel = value.to_le_bytes();
                    let bpp = dest.format().bytes_per_pixel() as usize;
                    let len = dest.height() as usize * dest.pitch() as usize;
                    let mut replacement = Vec::new();
                    replacement
                        .try_reserve_exact(len)
                        .map_err(|_| Error::OutOfVideoMemory)?;
                    replacement.resize(len, 0);
                    for p in replacement.chunks_exact_mut(bpp) {
                        p.copy_from_slice(&pixel[..bpp]);
                    }
                    return dest
                        .replace_bytes(&replacement)
                        .map_err(|e| image_error(&dest, e));
                }
            }
            return Err(Error::ReadbackRequired(dest.id()));
        }
        if let Some(image) = from {
            if !image.cpu_is_current() {
                return Err(Error::ReadbackRequired(image.id()));
            }
            if options == Blit::default()
                && clips.is_none()
                && size(src) == size(dst)
                && image.format() == dest.format()
            {
                return Self::copy_rows(&dest, dst, image, src);
            }
        }
        let dest_bpp = dest.format().bytes_per_pixel() as usize;
        let source_bpp = from.map_or(0, |i| i.format().bytes_per_pixel() as usize);
        let row_bytes = (src.right as i64 - src.left as i64) as usize * source_bpp;
        let source_pitch = from.map_or(0, |i| i.pitch() as usize);
        let same = from.is_some_and(|i| i.id() == dest.id());
        let snapshot = if same {
            let rows = (src.bottom - src.top) as usize;
            let mut bytes = Vec::new();
            bytes
                .try_reserve_exact(row_bytes * rows)
                .map_err(|_| Error::OutOfVideoMemory)?;
            let from = from.unwrap();
            from.try_read(|data| {
                for y in src.top..src.bottom {
                    let start = y as usize * source_pitch + src.left as usize * source_bpp;
                    bytes.extend_from_slice(&data[start..start + row_bytes]);
                }
            })
            .map_err(|e| image_error(from, e))?;
            Some(bytes)
        } else {
            None
        };
        let palette = palette.as_ref().map(|p| (p.snapshot(), p.has_alpha()));
        let apply = |source_data: &[u8]| {
            let (w, h) = size(dst);
            let (sw, sh) = size(src);
            dest.write_region(gpu_rect(area), |data| {
                for y in area.top..area.bottom {
                    for x in area.left..area.right {
                        if clips.as_ref().is_some_and(|v| {
                            !v.iter()
                                .any(|r| x >= r.left && x < r.right && y >= r.top && y < r.bottom)
                        }) {
                            continue;
                        }
                        let offset = y as usize * dest.pitch() as usize + x as usize * dest_bpp;
                        let old = raw(data, offset, dest_bpp);
                        if destination_key.is_some() && !keyed(old, destination_key) {
                            continue;
                        }
                        let mut color = 0;
                        if let Some(image) = from {
                            let mut sx = (i64::from(x) - i64::from(dst.left)) as u64 * sw / w;
                            let mut sy = (i64::from(y) - i64::from(dst.top)) as u64 * sh / h;
                            if options.mirror_x {
                                sx = sw - 1 - sx
                            }
                            if options.mirror_y {
                                sy = sh - 1 - sy
                            }
                            let addr = if same {
                                sy as usize * row_bytes + sx as usize * source_bpp
                            } else {
                                (src.top as usize + sy as usize) * source_pitch
                                    + (src.left as usize + sx as usize) * source_bpp
                            };
                            color = raw(source_data, addr, source_bpp);
                            if keyed(color, source_key) {
                                continue;
                            }
                            if image.format() != dest.format() {
                                color = pack(
                                    unpack(
                                        color,
                                        image.format(),
                                        palette
                                            .as_ref()
                                            .map(|(entries, alpha)| (&**entries, *alpha)),
                                    ),
                                    dest.format(),
                                );
                            }
                        }
                        let v = options.op.apply(color, old).to_le_bytes();
                        data[offset..offset + dest_bpp].copy_from_slice(&v[..dest_bpp]);
                    }
                }
            })
            .map_err(|e| image_error(&dest, e))
        };
        if let Some(bytes) = snapshot {
            apply(&bytes)
        } else if let Some(image) = from {
            image.try_read(apply).map_err(|e| image_error(image, e))?
        } else {
            apply(&[])
        }
    }
    fn copy_rows(dest: &Image, dst: Rect, source: &Image, src: Rect) -> Result<(), Error> {
        let bpp = dest.format().bytes_per_pixel() as usize;
        let width = (dst.right - dst.left) as usize * bpp;
        let rows = (dst.bottom - dst.top) as usize;
        let dst_at =
            |row: usize| (dst.top as usize + row) * dest.pitch() as usize + dst.left as usize * bpp;
        let src_at = |row: usize| {
            (src.top as usize + row) * source.pitch() as usize + src.left as usize * bpp
        };
        if dest.id() == source.id() {
            dest.write_region(gpu_rect(dst), |bytes| {
                for n in 0..rows {
                    let row = if dst.top > src.top { rows - 1 - n } else { n };
                    let start = src_at(row);
                    bytes.copy_within(start..start + width, dst_at(row));
                }
            })
            .map_err(|e| image_error(dest, e))
        } else {
            source
                .try_read(|from| {
                    dest.write_region(gpu_rect(dst), |to| {
                        for row in 0..rows {
                            let s = src_at(row);
                            let d = dst_at(row);
                            to[d..d + width].copy_from_slice(&from[s..s + width]);
                        }
                    })
                    .map_err(|e| image_error(dest, e))
                })
                .map_err(|e| image_error(source, e))?
        }
    }
}
