use super::*;

const STATIC: u32 = 2;
const POINT: u32 = 4;
const BILINEAR: u32 = 8;
const NONE: u32 = 32;
const PIXELS: u32 = 64;
const PALETTE: u32 = 128;
const INVALIDATE: u32 = 256;

impl Pixels {
    fn scratch(dd: &DirectDraw, width: u32, height: u32) -> Result<Surface> {
        Ok(dd.create_surface(SurfaceDesc::texture(width, height, PixelFormat::Argb8888))?)
    }

    // Guest code sees genuine DirectDraw surfaces. Neither aliases a published
    // level, so a failed callback or a held reference cannot mutate that level.
    pub(super) fn custom_mip(&self, dd: &DirectDraw, cb: &TextureDownsample) -> Result<Self> {
        let src = Self::scratch(dd, self.width, self.height)?;
        self.write(&src)?;
        let dst = Self::scratch(dd, (self.width / 2).max(1), (self.height / 2).max(1))?;
        cb(
            &src.query_interface(crate::directdraw::Version::V1),
            &dst.query_interface(crate::directdraw::Version::V1),
        )?;
        Self::read(&dst)
    }

    pub(super) fn patch(&mut self, source: &Self, rects: &[Rect]) -> Result<()> {
        source.validate()?;
        if (source.width, source.height) != (self.width, self.height) {
            return Err(Error::BAD_VALUE);
        }
        if rects.is_empty() {
            self.argb.copy_from_slice(&source.argb);
        }
        for rect in rects {
            for y in rect.top..rect.bottom {
                let row = y * self.width;
                let span = (row + rect.left) as usize..(row + rect.right) as usize;
                self.argb[span.clone()].copy_from_slice(&source.argb[span]);
            }
        }
        Ok(())
    }
}

impl Texture {
    pub(in crate::direct3d::retained) fn reset(
        &self,
        pixels: Option<Pixels>,
        surface: Option<Surface>,
    ) -> Result<()> {
        if let Some(s) = &surface {
            s.texture_image()?;
        } else {
            pixels.as_ref().ok_or(Error::BAD_OBJECT)?.validate()?;
        }
        let mut state = self.edit();
        state.original = surface.is_some();
        state.source = pixels;
        state.surface = surface;
        state.derived = None;
        state.invalid = None;
        state.mips.clear();
        self.touch();
        Ok(())
    }

    pub fn set_cache_options(&self, importance: i32, options: u32) -> Result<()> {
        if options & !63 != 0
            || (options & (POINT | BILINEAR | NONE)).count_ones() > 1
            || options & NONE != 0 && options & 16 != 0
        {
            return Err(crate::directdraw::Error::InvalidParams.into());
        }
        let mut state = self.edit();
        if (state.options ^ options) & POINT != 0 {
            state.mips.clear();
        }
        state.importance = importance;
        state.options = options;
        self.touch();
        Ok(())
    }

    pub fn cache_options(&self) -> (i32, u32) {
        let state = self.data();
        (state.importance, state.options)
    }

    pub fn set_validation_callback(&self, callback: Option<TextureValidation>) {
        let old = std::mem::replace(&mut self.edit().validation, callback);
        self.touch();
        drop(old);
    }

    pub fn set_downsample_callback(&self, callback: Option<TextureDownsample>) {
        let mut state = self.edit();
        let old = std::mem::replace(&mut state.downsample, callback);
        state.mips.clear();
        self.touch();
        drop(state);
        drop(old);
    }

    pub fn changed(&self, flags: u32, rects: Vec<Rect>, source: Option<&Pixels>) -> Result<()> {
        let state = self.data();
        let (width, height) = if let Some(s) = &state.surface {
            (s.descriptor().width, s.descriptor().height)
        } else {
            let p = state.source.as_ref().ok_or(Error::BAD_OBJECT)?;
            (p.width, p.height)
        };
        if state.options & STATIC != 0
            || flags & !(PIXELS | PALETTE | INVALIDATE) != 0
            || !rects.is_empty() && flags & (PIXELS | INVALIDATE) == 0
            || rects.iter().any(|r| {
                r.left >= r.right || r.top >= r.bottom || r.right > width || r.bottom > height
            })
        {
            return Err(crate::directdraw::Error::InvalidParams.into());
        }
        drop(state);
        if flags == 0 {
            return Ok(());
        }
        if flags & INVALIDATE != 0 {
            let mut state = self.edit();
            if let Some(old) = &mut state.invalid {
                if old.rects.is_empty() || rects.is_empty() {
                    old.rects.clear();
                } else {
                    old.rects.try_reserve(rects.len())?;
                    old.rects.extend(rects);
                }
                old.flags |= flags;
            } else {
                state.invalid = Some(Invalid { flags, rects });
            }
        } else if let Some(src) = source {
            let mut pixels = self.pixels()?;
            pixels.patch(src, &rects)?;
            self.set_pixels(pixels)?;
            return Ok(());
        }
        self.edit().mips.clear();
        self.touch();
        Ok(())
    }

    pub(in crate::direct3d::retained) fn creator(&self) -> Option<DirectDraw> {
        self.data().surface.as_ref().map(Surface::creator)
    }

    pub(in crate::direct3d::retained) fn refresh_mips(&self, r: &mut impl Renderer) -> Result<()> {
        if self.data().generated
            && self.data().invalid.is_none()
            && let Some(dd) = self.creator()
        {
            self.generate_mips(&dd, r, None)?;
        }
        Ok(())
    }

    pub(in crate::direct3d::retained) fn sample_surface(
        &self,
        dd: &DirectDraw,
        r: &mut impl Renderer,
    ) -> Result<Surface> {
        let state = self.data();
        let mipmaps = state.generated;
        // DirectDraw locks advance the primary image independently of Changed.
        // For a private mip chain the primary revision follows the sampled levels.
        let stale = if mipmaps && let Some(primary) = &state.surface {
            let stamp = if state.derived.is_some() {
                state.mips.last()
            } else {
                state.mips.first()
            };
            let image = primary.texture_image()?;
            stamp != Some(&(image.id(), image.revision()))
        } else {
            mipmaps
        };
        let refresh = state.invalid.is_some() || stale;
        drop(state);
        if refresh {
            self.update(dd, r, mipmaps, None)?;
        }
        if let Some(s) = &self.data().derived {
            return Ok(s.clone());
        }
        self.resolve_surface(dd)
    }
}
