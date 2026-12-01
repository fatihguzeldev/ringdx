use super::*;
use crate::graphics::{Image, PixelFormat, Rect, RenderError, Renderer};

fn full(s: &Surface) -> Rect {
    Rect {
        left: 0,
        top: 0,
        right: s.image.width(),
        bottom: s.image.height(),
    }
}
fn bounds(s: &Surface, r: Rect) -> bool {
    r.left < r.right
        && r.top < r.bottom
        && r.right <= s.image.width()
        && r.bottom <= s.image.height()
}
impl Device {
    fn checked_copy(&self, from: &Surface, rect: Rect, to: &Surface, xy: [u32; 2]) -> Result<Rect> {
        self.live()?;
        self.validate(from.life())?;
        self.validate(to.life())?;
        if from.image.id() == to.image.id()
            || from.image.format() != to.image.format()
            || !bounds(from, rect)
            || from.image.leased()
            || to.image.leased()
        {
            return Err(Error::INVALID_CALL);
        }
        let out = Rect {
            left: xy[0],
            top: xy[1],
            right: xy[0]
                .checked_add(rect.right - rect.left)
                .ok_or(Error::INVALID_CALL)?,
            bottom: xy[1]
                .checked_add(rect.bottom - rect.top)
                .ok_or(Error::INVALID_CALL)?,
        };
        if !bounds(to, out) {
            return Err(Error::INVALID_CALL);
        }
        Ok(out)
    }
    fn copy_surface(
        &self,
        r: &mut impl Renderer,
        from: &Surface,
        rect: Rect,
        to: &Surface,
        xy: [u32; 2],
    ) -> Result<()> {
        let out = self.checked_copy(from, rect, to, xy)?;
        if to.pool() == Pool::Default {
            match r.copy_rect(&from.image, rect, &to.image, xy[0], xy[1]) {
                Ok(()) => return Ok(()),
                Err(RenderError::Unsupported) => {}
                Err(e) => return Err(e.into()),
            }
        }
        let bpp = from.image.format().bytes_per_pixel() as usize;
        from.image.try_read(|source| {
            to.image.write_region(out, |dest| {
                for y in 0..(rect.bottom - rect.top) as usize {
                    let src = (rect.top as usize + y) * from.image.pitch() as usize
                        + rect.left as usize * bpp;
                    let dst = (out.top as usize + y) * to.image.pitch() as usize
                        + out.left as usize * bpp;
                    let len = (rect.right - rect.left) as usize * bpp;
                    dest[dst..dst + len].copy_from_slice(&source[src..src + len])
                }
            })
        })??;
        Ok(())
    }
    pub fn update_surface(
        &self,
        r: &mut impl Renderer,
        from: &Surface,
        rect: Option<Rect>,
        to: &Surface,
        origin: [u32; 2],
    ) -> Result<()> {
        if self.version == Version::D3d8
            || from.pool() != Pool::SystemMemory
            || to.pool() != Pool::Default
            || from.image.format().is_depth()
        {
            return Err(Error::INVALID_CALL);
        }
        self.copy_surface(r, from, rect.unwrap_or_else(|| full(from)), to, origin)
    }
    pub fn copy_rects(
        &self,
        r: &mut impl Renderer,
        from: &Surface,
        to: &Surface,
        regions: &[(Rect, [u32; 2])],
    ) -> Result<()> {
        if self.version != Version::D3d8
            || to.pool() != Pool::Default
            || from.image.format().is_depth()
        {
            return Err(Error::INVALID_CALL);
        }
        if regions.is_empty() {
            return self.copy_surface(r, from, full(from), to, [0, 0]);
        }
        for (rect, xy) in regions {
            self.checked_copy(from, *rect, to, *xy)?;
        }
        for (rect, xy) in regions {
            self.copy_surface(r, from, *rect, to, *xy)?;
        }
        Ok(())
    }
    pub fn update_texture(
        &self,
        r: &mut impl Renderer,
        from: &Texture,
        to: &Texture,
    ) -> Result<()> {
        self.validate(from.life())?;
        self.validate(to.life())?;
        if from.pool() != Pool::SystemMemory
            || to.pool() != Pool::Default
            || from.kind != to.kind
            || from.levels.len() < to.levels.len()
        {
            return Err(Error::INVALID_CALL);
        }
        let offset = from.levels.len() - to.levels.len();
        for (sources, dests) in from.levels[offset..].iter().zip(to.levels.iter()) {
            if sources.len() != dests.len() {
                return Err(Error::INVALID_CALL);
            }
            for (s, d) in sources.iter().zip(dests) {
                if s.image.width() != d.image.width() || s.image.height() != d.image.height() {
                    return Err(Error::INVALID_CALL);
                }
                self.checked_copy(s, full(s), d, [0, 0])?;
            }
        }
        for (sources, dests) in from.levels[offset..].iter().zip(to.levels.iter()) {
            for (s, d) in sources.iter().zip(dests) {
                self.copy_surface(r, s, full(s), d, [0, 0])?;
            }
        }
        Ok(())
    }
    pub async fn get_render_target_data(
        &self,
        r: &mut impl Renderer,
        from: &Surface,
        to: &Surface,
    ) -> Result<()> {
        if self.version == Version::D3d8
            || !from.usage.contains(Usage::RENDER_TARGET)
            || to.pool() != Pool::SystemMemory
            || from.image.width() != to.image.width()
            || from.image.height() != to.image.height()
        {
            return Err(Error::INVALID_CALL);
        }
        self.checked_copy(from, full(from), to, [0, 0])?;
        self.synchronize_copy(r, &from.image, to).await
    }

    /// The host supplies the compositor's retained image of this logical output.
    /// In windowed mode this covers the desktop, including pixels outside the client area.
    pub async fn get_front_buffer_data(
        &self,
        renderer: &mut impl Renderer,
        display: &Image,
        to: &Surface,
    ) -> Result<()> {
        self.live()?;
        self.validate(to.life())?;
        if to.pool() != Pool::SystemMemory
            || to.image.format() != PixelFormat::Argb8888
            || to.image.width() != display.width()
            || to.image.height() != display.height()
            || display.id() == to.image.id()
            || display.leased()
            || to.image.leased()
            || display.format().is_depth()
            || display.format().is_bump()
            || display.format() == PixelFormat::Index8
        {
            return Err(Error::INVALID_CALL);
        }
        self.synchronize_copy(renderer, display, to).await
    }

    async fn synchronize_copy(
        &self,
        renderer: &mut impl Renderer,
        source: &Image,
        to: &Surface,
    ) -> Result<()> {
        let expected = (source.revision(), to.image.revision());
        if !source.cpu_is_current() {
            renderer.synchronize_image(source).await?;
        }
        self.live()?;
        if (source.revision(), to.image.revision()) != expected
            || source.leased()
            || to.image.leased()
        {
            return Err(Error::WAS_STILL_DRAWING);
        }
        let format = source.format();
        let width = source.width() as usize;
        let bpp = format.bytes_per_pixel() as usize;
        source.try_read(|bytes| {
            to.image.try_write(|out| {
                for (row, dst) in bytes
                    .chunks_exact(source.pitch() as usize)
                    .zip(out.chunks_exact_mut(to.image.pitch() as usize))
                {
                    if format == to.image.format() {
                        dst[..width * bpp].copy_from_slice(&row[..width * bpp]);
                    } else {
                        for (pixel, bgra) in row
                            .chunks_exact(bpp)
                            .take(width)
                            .zip(dst.chunks_exact_mut(4))
                        {
                            // The caller admitted only native RGB formats.
                            bgra.copy_from_slice(&format.bgra(pixel, &[]).unwrap());
                        }
                    }
                }
            })
        })??;
        Ok(())
    }
}
