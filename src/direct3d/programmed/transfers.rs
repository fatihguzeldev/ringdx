use super::*;
use crate::graphics::{Rect, RenderError, Renderer};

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
        if from.id() == to.id()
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
    pub fn get_render_target_data(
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
        self.copy_surface(r, from, full(from), to, [0, 0])
    }
}
