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
        if from.image.format() != to.image.format() {
            return Err(Error::INVALID_CALL);
        }
        self.checked_regions(from, rect, to, xy)
    }
    fn checked_regions(
        &self,
        from: &Surface,
        rect: Rect,
        to: &Surface,
        xy: [u32; 2],
    ) -> Result<Rect> {
        if !self.emulate_loss() {
            self.live()?;
        }
        self.validate(from.life())?;
        self.validate(to.life())?;
        if from.image.id() == to.image.id()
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
        if self.emulate_loss() {
            return Ok(());
        }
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
    pub async fn update_surface(
        &self,
        r: &mut impl Renderer,
        from: &Surface,
        rect: Option<Rect>,
        to: &Surface,
        origin: [u32; 2],
    ) -> Result<()> {
        let rect = rect.unwrap_or_else(|| full(from));
        if from.image.format().is_depth() || to.image.format().is_depth() {
            let target = self.checked_regions(from, rect, to, origin)?;
            return self.transfer_depth(r, from, rect, to, target).await;
        }
        if self.version == Version::D3d8
            || from.pool() != Pool::SystemMemory
            || to.pool() != Pool::Default
            || from.image.format().is_depth()
        {
            return Err(Error::INVALID_CALL);
        }
        self.copy_surface(r, from, rect, to, origin)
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
        rend: &mut impl Renderer,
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
        for (level, (sources, dests)) in from.levels[offset..]
            .iter()
            .zip(to.levels.iter())
            .enumerate()
        {
            for (slice, (s, d)) in sources.iter().zip(dests).enumerate() {
                if let Some(r) = from.dirty_region(level + offset, slice) {
                    self.copy_surface(rend, s, r, d, [r.left, r.top])?;
                }
            }
        }
        for s in &from.levels[0] {
            s.dirty.clear();
        }
        Ok(())
    }
    pub fn color_fill(
        &self,
        renderer: &mut impl Renderer,
        surface: &Surface,
        rect: Option<Rect>,
        argb: u32,
    ) -> Result<()> {
        self.live()?;
        self.validate(surface.life())?;
        let region = rect.unwrap_or_else(|| full(surface));
        if self.version == Version::D3d8
            || surface.pool() != Pool::Default
            || surface.image.leased()
            || !bounds(surface, region)
            || !(surface.kind() == SurfaceKind::Plain
                || surface.usage.contains(Usage::RENDER_TARGET))
        {
            return Err(Error::INVALID_CALL);
        }
        let [a, r, g, b] = argb.to_be_bytes().map(|v| f32::from(v) / 255.0);
        renderer.clear(crate::graphics::Clear {
            target: surface.image(),
            depth: None,
            rects: &[region],
            color: Some([r, g, b, a]),
            z: None,
            stencil: None,
        })?;
        Ok(())
    }

    pub fn stretch_rect(
        &self,
        renderer: &mut impl Renderer,
        source: &Surface,
        source_rect: Option<Rect>,
        dest: &Surface,
        dest_rect: Option<Rect>,
        filter: u32,
    ) -> Result<()> {
        self.live()?;
        self.validate(source.life())?;
        self.validate(dest.life())?;
        let from = source_rect.unwrap_or_else(|| full(source));
        let to = dest_rect.unwrap_or_else(|| full(dest));
        if self.version == Version::D3d8
            || filter > 2
            || source.pool() != Pool::Default
            || dest.pool() != Pool::Default
            || source.image.id() == dest.image.id()
            || source.image.leased()
            || dest.image.leased()
            || !bounds(source, from)
            || !bounds(dest, to)
        {
            return Err(Error::INVALID_CALL);
        }
        let equal = from.right - from.left == to.right - to.left
            && from.bottom - from.top == to.bottom - to.top;
        if source.image.format().is_depth() || dest.image.format().is_depth() {
            if self.scene
                || source.kind() != SurfaceKind::Depth
                || dest.kind() != SurfaceKind::Depth
                || source.discardable
                || dest.discardable
                || from != full(source)
                || to != full(dest)
                || !equal
                || source.image.format() != dest.image.format()
                || filter != 0
            {
                return Err(Error::INVALID_CALL);
            }
            return self.copy_surface(renderer, source, from, dest, [0, 0]);
        }
        let plain =
            dest.kind() == SurfaceKind::Plain && source.kind() == SurfaceKind::Plain && equal;
        let full_ex_copy = self.version == Version::D3d9Ex
            && equal
            && source.image.format() == dest.image.format()
            && from == full(source)
            && to == full(dest);
        if !plain && !full_ex_copy && !dest.usage.contains(Usage::RENDER_TARGET) {
            return Err(Error::INVALID_CALL);
        }
        if equal && source.image.format() == dest.image.format() {
            return self.copy_surface(renderer, source, from, dest, [to.left, to.top]);
        }
        renderer.stretch_rect(source.image(), from, dest.image(), to, filter == 2)?;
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graphics::{Clear, Draw};

    #[test]
    fn stretch_rect_checks_discardable_depth_and_full_color_copy_exceptions() {
        struct Copies(u32);
        impl Renderer for Copies {
            fn draw(&mut self, _: Draw<'_>) -> std::result::Result<(), RenderError> {
                unreachable!()
            }
            fn clear(&mut self, _: Clear<'_>) -> std::result::Result<(), RenderError> {
                unreachable!()
            }
            fn copy_rect(
                &mut self,
                _: &Image,
                _: Rect,
                _: &Image,
                _: u32,
                _: u32,
            ) -> std::result::Result<(), RenderError> {
                self.0 += 1;
                Ok(())
            }
        }
        let mut p = PresentationParameters::windowed(2, 2, PixelFormat::Argb8888);
        p.auto_depth = Some(PixelFormat::Z24S8);
        p.flags = 2;
        let mut d = Factory::new(Version::D3d9Ex)
            .create_device(1, 1, p)
            .unwrap();
        let implicit = d.depth_stencil().unwrap();
        let mut registry = SharedResources::new();
        let mut make = |discard| {
            d.create_depth_stencil_surface_ex(
                &mut registry,
                SurfaceFormatEx {
                    width: 2,
                    height: 2,
                    format: 75,
                    usage: Usage(0),
                },
                0,
                0,
                discard,
                None,
            )
            .unwrap()
        };
        let a = make(false);
        let b = make(false);
        let explicit = make(true);
        let mut copies = Copies(0);
        assert_eq!(
            d.stretch_rect(&mut copies, &a, None, &implicit, None, 0),
            Err(Error::INVALID_CALL)
        );
        assert_eq!(
            d.stretch_rect(&mut copies, &explicit, None, &b, None, 0),
            Err(Error::INVALID_CALL)
        );
        d.stretch_rect(&mut copies, &a, None, &b, None, 0).unwrap();
        assert_eq!(copies.0, 1);
        let source = d.back_buffer(0).unwrap();
        let texture = d
            .create_texture(
                TextureKind::Texture2D,
                2,
                2,
                1,
                1,
                PixelFormat::Argb8888,
                Usage(0),
                Pool::Default,
            )
            .unwrap();
        let dest = texture.surface(0, 0).unwrap();
        d.stretch_rect(&mut copies, &source, None, &dest, None, 0)
            .unwrap();
        let one = Some(Rect {
            left: 0,
            top: 0,
            right: 1,
            bottom: 1,
        });
        assert_eq!(
            d.stretch_rect(&mut copies, &source, one, &dest, one, 0),
            Err(Error::INVALID_CALL)
        );
        assert_eq!(copies.0, 2);
    }
}
