use super::{
    Buffer, BufferKind, Device, Error, LockFlags, Pool, Result, Usage, Version,
    resources::BufferLock,
};
use crate::graphics::{Image, PixelFormat, Rect};
use std::{
    cell::RefCell,
    rc::{Rc, Weak},
};
#[derive(Clone, Debug)]
struct SampleCache {
    image_revision: u64,
    version: Weak<[u8]>,
    kernel: [u8; 2],
    image: Image,
}

#[derive(Clone, Debug)]
pub struct MonoSurface {
    pub(super) backing: Buffer,
    cache: Rc<RefCell<Option<SampleCache>>>,
    width: u32,
    height: u32,
    pitch: usize,
    texture: bool,
}

pub(super) struct SharedMono {
    data: Rc<super::resources::BufferData>,
    cache: Rc<RefCell<Option<SampleCache>>>,
}
impl SharedMono {
    pub(super) fn open(
        &self,
        handle: super::resources::Handle,
        width: u32,
        height: u32,
        texture: bool,
    ) -> MonoSurface {
        let buffer = Buffer {
            handle: handle.reference(true),
            data: self.data.clone(),
        };
        MonoSurface::from_buffer(buffer, width, height, texture, self.cache.clone())
    }
}

#[repr(u32)]
#[derive(Clone, Copy)]
pub enum ComposeOp {
    Copy = 1,
    Or,
    And,
    Neg,
}

impl MonoSurface {
    fn from_buffer(
        backing: Buffer,
        width: u32,
        height: u32,
        texture: bool,
        cache: Rc<RefCell<Option<SampleCache>>>,
    ) -> Self {
        Self {
            backing,
            width,
            height,
            texture,
            pitch: width.div_ceil(32) as usize * 4,
            cache,
        }
    }
    pub(super) fn shared(&self) -> SharedMono {
        SharedMono {
            data: self.backing.data.clone(),
            cache: self.cache.clone(),
        }
    }
    pub(super) fn resident(&self, renderer: &impl crate::graphics::Renderer) -> bool {
        self.cache.borrow().as_ref().is_some_and(|c| {
            c.version
                .upgrade()
                .is_some_and(|v| self.backing.matches(&v))
                && renderer.image_resident(&c.image)
        })
    }
    pub fn dimensions(&self) -> [u32; 2] {
        [self.width, self.height]
    }
    pub fn is_texture(&self) -> bool {
        self.texture
    }
    pub fn pitch(&self) -> usize {
        self.pitch
    }
    pub fn lock(&self, flags: LockFlags) -> Result<BufferLock> {
        self.backing.lock(0, 0, flags)
    }
    fn rect(&self) -> Rect {
        Rect {
            left: 0,
            top: 0,
            right: self.width,
            bottom: self.height,
        }
    }

    fn bit(&self, bytes: &[u8], x: u32, y: u32) -> bool {
        bytes[y as usize * self.pitch + (x / 8) as usize] & (0x80 >> (x % 8)) != 0
    }
}

impl Device {
    pub fn create_mono_surface(
        &mut self,
        width: u32,
        height: u32,
        pool: Pool,
        text_api: bool,
        texture: bool,
    ) -> Result<MonoSurface> {
        if self.version() != Version::D3d9Ex
            || !matches!(pool, Pool::Default | Pool::SystemMemory)
            || !(1..=8192).contains(&width)
            || !(1..=8192).contains(&height)
        {
            return Err(Error::INVALID_CALL);
        }
        if self.factory().limits().texture_2d < 8192 {
            return Err(Error::NOT_AVAILABLE);
        }
        let pitch = width.div_ceil(32) as usize * 4;
        let usage = Usage(if text_api { Usage::TEXT_API } else { 0 });
        let backing =
            self.create_buffer(BufferKind::Vertex, pitch * height as usize, usage, pool)?;
        Ok(MonoSurface::from_buffer(
            backing,
            width,
            height,
            texture,
            Default::default(),
        ))
    }

    pub fn set_convolution_mono_kernel(
        &mut self,
        width: u32,
        height: u32,
        rows: Option<&[f32]>,
        columns: Option<&[f32]>,
    ) -> Result<()> {
        self.live()?;
        if self.version() != Version::D3d9Ex
            || !(1..=7).contains(&width)
            || !(1..=7).contains(&height)
            || rows.is_some()
            || columns.is_some()
        {
            return Err(Error::INVALID_CALL);
        }
        self.set_mono_kernel([width as u8, height as u8]);
        Ok(())
    }

    /// Snapshot a legal pixel texture. The native lock layout stays one bit per texel.
    pub fn resolve_mono_texture(&self, surface: &MonoSurface, convolution: bool) -> Result<Image> {
        self.live()?;
        self.validate(surface.backing.life())?;
        if !surface.texture
            || surface.backing.pool() != Pool::Default
            || convolution && surface.backing.usage().contains(Usage::TEXT_API)
        {
            return Err(Error::INVALID_CALL);
        }
        let bytes = surface.backing.snapshot()?;
        let [kw, kh] = if convolution {
            self.state.mono_kernel
        } else {
            [1, 1]
        };
        let version = Rc::downgrade(&bytes);
        if let Some(cache) = surface.cache.borrow().as_ref()
            && cache.kernel == [kw, kh]
            && cache.version.ptr_eq(&version)
            && cache.image_revision == cache.image.revision()
        {
            return Ok(cache.image.clone());
        }
        let image = Image::new(surface.width, surface.height, PixelFormat::Argb8888)?;
        let pitch = image.pitch() as usize;
        // Maintain vertical column sums and slide a horizontal window across each output row.
        // Outside samples are zero, and the divisor remains the full kernel area.
        let mut columns = vec![0i16; surface.width as usize];
        let update = |cols: &mut [i16], y: i32, sign: i16| {
            if (0..surface.height as i32).contains(&y) {
                for (x, col) in cols.iter_mut().enumerate() {
                    *col += sign * i16::from(surface.bit(&bytes, x as u32, y as u32));
                }
            }
        };
        let y_origin = -i32::from(kh) / 2;
        for y in y_origin..y_origin + i32::from(kh) {
            update(&mut columns, y, 1);
        }
        let divisor = i16::from(kw) * i16::from(kh);
        image.try_write(|out| {
            for y in 0..surface.height as i32 {
                let origin = -i32::from(kw) / 2;
                let right = origin + i32::from(kw);
                let mut sum: i16 = columns.iter().take(right as usize).sum();
                for (x, pixel) in out[y as usize * pitch..][..surface.width as usize * 4]
                    .chunks_exact_mut(4)
                    .enumerate()
                {
                    let left = x as i32 + origin;
                    pixel.fill(((sum * 255 + divisor / 2) / divisor) as u8);
                    if left >= 0 {
                        sum -= columns[left as usize];
                    }
                    if let Some(col) = columns.get((x as i32 + right) as usize) {
                        sum += *col;
                    }
                }
                update(&mut columns, y + y_origin, -1);
                update(&mut columns, y + y_origin + i32::from(kh), 1);
            }
        })?;
        *surface.cache.borrow_mut() = Some(SampleCache {
            image_revision: image.revision(),
            version,
            kernel: [kw, kh],
            image: image.clone(),
        });
        Ok(image)
    }

    fn text_descriptors(&self, buffer: &Buffer) -> Result<Rc<[u8]>> {
        self.validate(buffer.life())?;
        if buffer.pool() != Pool::Default
            || buffer.kind() != BufferKind::Vertex
            || !buffer.usage().contains(Usage::TEXT_API)
        {
            return Err(Error::INVALID_CALL);
        }
        buffer.snapshot()
    }

    #[allow(clippy::too_many_arguments)]
    pub fn compose_rects(
        &self,
        source: &MonoSurface,
        dest: &MonoSurface,
        source_rects: &Buffer,
        count: u32,
        dest_rects: &Buffer,
        op: ComposeOp,
        offset: [i32; 2],
    ) -> Result<()> {
        self.live()?;
        self.validate(source.backing.life())?;
        self.validate(dest.backing.life())?;
        if self.version() != Version::D3d9Ex
            || Rc::ptr_eq(&source.backing.data, &dest.backing.data)
            || source.backing.pool() != Pool::Default
            || !source.backing.usage().contains(Usage::TEXT_API)
            || !dest.texture
            || dest.backing.is_locked()
            || count > u16::MAX.into()
        {
            return Err(Error::INVALID_CALL);
        }
        let src = source.backing.snapshot()?;
        let sources = self.text_descriptors(source_rects)?;
        let destinations = self.text_descriptors(dest_rects)?;
        let descriptors = destinations
            .get(..count as usize * 8)
            .ok_or(Error::INVALID_CALL)?;
        let glyph = |d: &[u8]| -> Result<([u32; 4], [i64; 2])> {
            let word = |data: &[u8], i: usize| u16::from_le_bytes([data[i * 2], data[i * 2 + 1]]);
            let start = usize::from(word(d, 0)) * 8;
            let r = sources.get(start..start + 8).ok_or(Error::INVALID_CALL)?;
            let [x, y, w, h] = [0, 1, 2, 3].map(|i| u32::from(word(r, i)));
            if x + w > source.width || y + h > source.height {
                return Err(Error::INVALID_CALL);
            }
            let xy = [0, 1].map(|i| i64::from(word(d, i + 2) as i16) + i64::from(offset[i]));
            Ok(([x, y, w, h], xy))
        };
        // Validate even the last glyph before opening the destination for writing.
        for d in descriptors.chunks_exact(8) {
            glyph(d)?;
        }
        if descriptors.is_empty() {
            return Ok(());
        }
        let mut write = dest.backing.lock_storage(0, 0, LockFlags(0))?;
        let output = write.bytes_mut()?;
        for d in descriptors.chunks_exact(8) {
            let ([sx, sy, w, h], [dx, dy]) = glyph(d)?;
            for y in dy.max(0)..(dy + i64::from(h)).min(i64::from(dest.height)) {
                for x in dx.max(0)..(dx + i64::from(w)).min(i64::from(dest.width)) {
                    let bit = source.bit(&src, sx + (x - dx) as u32, sy + (y - dy) as u32);
                    let mask = 0x80 >> (x % 8);
                    let byte = &mut output[y as usize * dest.pitch + x as usize / 8];
                    let old = *byte & mask != 0;
                    let new = match op {
                        ComposeOp::Copy => bit,
                        ComposeOp::Or => bit | old,
                        ComposeOp::And => bit & old,
                        ComposeOp::Neg => (!bit) & old,
                    };
                    *byte = (*byte & !mask) | if new { mask } else { 0 };
                }
            }
        }
        write.unlock()
    }

    pub fn update_mono_texture(&self, source: &MonoSurface, dest: &MonoSurface) -> Result<()> {
        if !source.texture || !dest.texture || source.rect() != dest.rect() {
            return Err(Error::INVALID_CALL);
        }
        self.update_mono_surface(source, None, dest, [0, 0])
    }

    pub fn update_mono_surface(
        &self,
        source: &MonoSurface,
        region: Option<Rect>,
        dest: &MonoSurface,
        origin: [u32; 2],
    ) -> Result<()> {
        self.live()?;
        self.validate(source.backing.life())?;
        self.validate(dest.backing.life())?;
        let r = region.unwrap_or_else(|| source.rect());
        if source.backing.pool() != Pool::SystemMemory
            || dest.backing.pool() != Pool::Default
            || r.left >= r.right
            || r.top >= r.bottom
            || r.right > source.width
            || r.bottom > source.height
            || origin[0] > dest.width
            || origin[1] > dest.height
            || r.right - r.left > dest.width - origin[0]
            || r.bottom - r.top > dest.height - origin[1]
        {
            return Err(Error::INVALID_CALL);
        }
        let src = source.backing.snapshot()?;
        let mut lock = dest.backing.lock_storage(0, 0, LockFlags(0))?;
        let dst = lock.bytes_mut()?;
        let width = r.right - r.left;
        for row in 0..(r.bottom - r.top) {
            let line = &mut dst[(origin[1] + row) as usize * dest.pitch..];
            let mut x = 0;
            if (r.left | origin[0]) & 7 == 0 {
                let n = (width / 8) as usize;
                let at = (r.top + row) as usize * source.pitch + (r.left / 8) as usize;
                let start = (origin[0] / 8) as usize;
                line[start..start + n].copy_from_slice(&src[at..at + n]);
                x = n as u32 * 8;
            }
            for dx in x..width {
                let target = origin[0] + dx;
                let mask = 0x80 >> (target % 8);
                let byte = &mut line[(target / 8) as usize];
                if source.bit(&src, r.left + dx, r.top + row) {
                    *byte |= mask;
                } else {
                    *byte &= !mask;
                }
            }
        }
        lock.unlock()
    }
    pub fn color_fill_mono(
        &self,
        surface: &MonoSurface,
        rect: Option<Rect>,
        white: bool,
    ) -> Result<()> {
        self.live()?;
        self.validate(surface.backing.life())?;
        let r = rect.unwrap_or_else(|| surface.rect());
        if r.left > r.right
            || r.top > r.bottom
            || r.right > surface.width
            || r.bottom > surface.height
        {
            return Err(Error::INVALID_CALL);
        }
        let mut lock = surface.backing.lock_storage(0, 0, LockFlags(0))?;
        let data = lock.bytes_mut()?;
        for y in r.top..r.bottom {
            for x in r.left..r.right {
                let byte = &mut data[y as usize * surface.pitch + x as usize / 8];
                let mask = 0x80 >> (x % 8);
                if white {
                    *byte |= mask;
                } else {
                    *byte &= !mask;
                }
            }
        }
        lock.unlock()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::direct3d::programmed::{Factory, PresentationParameters};
    #[test]
    fn glyph_composition_clips_before_writing_and_reads_the_previous_destination() {
        let mut dev = Factory::new(Version::D3d9Ex)
            .create_device(
                1,
                1,
                PresentationParameters::windowed(8, 8, PixelFormat::Xrgb8888),
            )
            .unwrap();
        let src = dev
            .create_mono_surface(9, 1, Pool::Default, true, false)
            .unwrap();
        let dst = dev
            .create_mono_surface(9, 1, Pool::Default, false, true)
            .unwrap();
        let mut lock = src.lock(LockFlags(0)).unwrap();
        lock.bytes_mut().unwrap()[0] = 0b1011_0000;
        lock.unlock().unwrap();
        let descriptor = |dev: &mut Device, words: [u16; 4]| {
            let b = dev
                .create_buffer(BufferKind::Vertex, 8, Usage(Usage::TEXT_API), Pool::Default)
                .unwrap();
            let mut l = b.lock(0, 0, LockFlags(0)).unwrap();
            for (out, w) in l.bytes_mut().unwrap().chunks_exact_mut(2).zip(words) {
                out.copy_from_slice(&w.to_le_bytes());
            }
            l.unlock().unwrap();
            b
        };
        let s = descriptor(&mut dev, [0, 0, 4, 1]);
        let d = descriptor(&mut dev, [0, 0, u16::MAX, 0]); // signed X = -1
        dev.compose_rects(&src, &dst, &s, 1, &d, ComposeOp::Copy, [0, 0])
            .unwrap();
        assert_eq!(dst.backing.snapshot().unwrap()[0], 0b0110_0000);
        dev.set_convolution_mono_kernel(3, 1, None, None).unwrap();
        let state = dev
            .create_state_block(crate::direct3d::programmed::StateBlockKind::Pixel)
            .unwrap();
        dev.set_convolution_mono_kernel(1, 1, None, None).unwrap();
        dev.apply_state_block(&state).unwrap();
        let filtered = dev.resolve_mono_texture(&dst, true).unwrap();
        assert_eq!(
            filtered.try_read(|p| [p[0], p[4], p[8], p[12]]).unwrap(),
            [85, 170, 170, 85]
        );
        dev.compose_rects(&src, &dst, &s, 1, &d, ComposeOp::Neg, [0, 0])
            .unwrap();
        assert_eq!(dst.backing.snapshot().unwrap()[0], 0);
        assert_eq!(
            dev.compose_rects(&src, &dst, &s, 2, &d, ComposeOp::Copy, [0, 0]),
            Err(Error::INVALID_CALL)
        );
        assert_eq!(dst.backing.snapshot().unwrap()[0], 0);
        let both = dev
            .create_mono_surface(9, 1, Pool::Default, true, true)
            .unwrap();
        assert_eq!(
            dev.compose_rects(&both, &both, &s, 1, &d, ComposeOp::Copy, [0, 0]),
            Err(Error::INVALID_CALL)
        );
        for kernel in [1, 3] {
            dev.set_convolution_mono_kernel(kernel, 1, None, None)
                .unwrap();
            let mut l = dst.lock(LockFlags(0)).unwrap();
            l.bytes_mut().unwrap()[0] = 0b0101_0001;
            l.unlock().unwrap();
            // The clipped source selects the low three bits of 1011.
            dev.compose_rects(&src, &dst, &s, 1, &d, ComposeOp::Or, [0, 0])
                .unwrap();
            assert_eq!(dst.backing.snapshot().unwrap()[0], 0b0111_0001);
            dev.compose_rects(&src, &dst, &s, 1, &d, ComposeOp::And, [0, 0])
                .unwrap();
            assert_eq!(dst.backing.snapshot().unwrap()[0], 0b0111_0001);
            dev.color_fill_mono(&dst, None, true).unwrap();
            dev.compose_rects(&src, &dst, &s, 1, &d, ComposeOp::And, [0, 0])
                .unwrap();
            assert_eq!(dst.backing.snapshot().unwrap()[0], 0b0111_1111);
        }
        let held = dst.lock(LockFlags(0)).unwrap();
        assert_eq!(
            dev.compose_rects(&src, &dst, &s, 1, &d, ComposeOp::Or, [0, 0]),
            Err(Error::INVALID_CALL)
        );
        drop(held);
    }
    #[test]
    fn a1_admission_matches_extent_usage_and_sampler_rules() {
        use crate::direct3d::programmed::{
            DeviceLimits, SdkProfile, SharedResources, Surface9, SurfaceFormatEx,
        };
        for max in [4096, 8192] {
            let factory = Factory::with_limits(
                SdkProfile::D3d9Ex,
                Default::default(),
                DeviceLimits {
                    texture_2d: max,
                    ..Default::default()
                },
            );
            let mut d = factory
                .create_device(
                    1,
                    1,
                    PresentationParameters::windowed(8, 8, PixelFormat::Xrgb8888),
                )
                .unwrap();
            let check = |usage| {
                factory.check_device_format(0, 1, PixelFormat::Xrgb8888, Usage(usage), 3, 118)
            };
            let mut registry = SharedResources::new();
            let desc = SurfaceFormatEx {
                width: 2048,
                height: 8192,
                format: 118,
                usage: Usage(0),
            };
            let created =
                d.create_offscreen_plain_surface_ex(&mut registry, desc, Pool::Default, None);
            if max < 8192 {
                assert_eq!(check(0), Err(Error::NOT_AVAILABLE));
                assert!(matches!(created, Err(Error::NOT_AVAILABLE)));
                continue;
            }
            assert_eq!(check(0), Ok(()));
            let Surface9::Mono(mask) = created.unwrap() else {
                panic!("missing A1 surface")
            };
            assert_eq!(mask.dimensions(), [2048, 8192]);
            assert_eq!(mask.pitch(), 256);
            assert_eq!(mask.backing.snapshot().unwrap().len(), 2 * 1024 * 1024);
            for usage in [
                0x400,
                0x10000,
                0x40000,
                0x100000,
                0x200000,
                Usage::RENDER_TARGET,
            ] {
                assert_eq!(check(usage), Err(Error::NOT_AVAILABLE));
                assert!(matches!(
                    d.create_offscreen_plain_surface_ex(
                        &mut registry,
                        SurfaceFormatEx {
                            usage: Usage(usage),
                            ..desc
                        },
                        Pool::Default,
                        None
                    ),
                    Err(Error::INVALID_CALL)
                ));
            }
            assert!(matches!(
                d.create_render_target_ex(&mut registry, desc, 4, 0, false, None),
                Err(Error::NOT_AVAILABLE)
            ));
            let tex = d
                .create_mono_surface(2048, 8192, Pool::Default, false, true)
                .unwrap();
            assert_eq!(
                d.set_mono_texture(257, Some(&tex)),
                Err(Error::INVALID_CALL)
            );
            d.set_mono_texture(0, Some(&tex)).unwrap();
            assert_eq!(d.validate_device(), Ok(1));
            for key in [7, 11] {
                d.set_sampler_state(0, key, 1).unwrap();
                assert_eq!(d.validate_device(), Err(Error::UNSUPPORTED_TEXTURE_FILTER));
                d.set_sampler_state(0, key, 0).unwrap();
                assert_eq!(d.validate_device(), Ok(1));
            }
        }
    }
    #[test]
    fn packed_updates_preserve_bits_beside_an_unaligned_rectangle() {
        let mut d = Factory::new(Version::D3d9Ex)
            .create_device(
                1,
                1,
                PresentationParameters::windowed(8, 2, PixelFormat::Argb8888),
            )
            .unwrap();
        let src = d
            .create_mono_surface(12, 1, Pool::SystemMemory, false, true)
            .unwrap();
        let dst = d
            .create_mono_surface(12, 1, Pool::Default, false, true)
            .unwrap();
        let mut map = src.lock(LockFlags(0)).unwrap();
        map.bytes_mut().unwrap()[..2].copy_from_slice(&[0xa5, 0xf0]);
        map.unlock().unwrap();
        d.update_mono_texture(&src, &dst).unwrap();
        d.update_mono_surface(
            &src,
            Some(Rect {
                left: 4,
                top: 0,
                right: 10,
                bottom: 1,
            }),
            &dst,
            [1, 0],
        )
        .unwrap();
        assert_eq!(&dst.backing.snapshot().unwrap()[..2], &[0xaf, 0xf0]);
    }
}
