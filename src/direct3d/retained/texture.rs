use super::*;
use crate::directdraw::{DirectDraw, SurfaceDesc};
use crate::graphics::{PixelFormat, Renderer};

pub type Texture = Object<TextureData>;
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pixels {
    pub width: u32,
    pub height: u32,
    pub argb: Vec<u32>,
}
impl Pixels {
    fn count(width: u32, height: u32) -> Result<usize> {
        if width == 0 || height == 0 {
            return Err(Error::BAD_VALUE);
        }
        width
            .checked_mul(height)
            .filter(|n| *n <= u32::MAX / 4)
            .map(|n| n as usize)
            .ok_or(Error::BAD_VALUE)
    }
    fn validate(&self) -> Result<()> {
        if self.argb.len() != Self::count(self.width, self.height)? {
            return Err(Error::BAD_VALUE);
        }
        Ok(())
    }
    fn write(&self, surface: &Surface) -> Result<()> {
        self.validate()?;
        let image = surface.texture_image()?;
        if (image.width(), image.height()) != (self.width, self.height)
            || !matches!(
                image.format(),
                PixelFormat::Argb8888 | PixelFormat::Xrgb8888
            )
        {
            return Err(Error::BAD_VALUE);
        }
        let mut lock = surface.lock(None, crate::directdraw::Access::DiscardWrite)?;
        let data = lock.bytes_mut()?;
        for (row, src) in data
            .chunks_mut(image.pitch() as usize)
            .zip(self.argb.chunks(self.width as usize))
        {
            for (dst, p) in row.chunks_exact_mut(4).zip(src) {
                dst.copy_from_slice(&p.to_le_bytes())
            }
        }
        lock.unlock()?;
        Ok(())
    }
    fn read(surface: &Surface) -> Result<Self> {
        let image = surface.read_image()?;
        if !matches!(
            image.format(),
            PixelFormat::Argb8888 | PixelFormat::Xrgb8888
        ) {
            return Err(Error::BAD_VALUE);
        }
        let (width, height) = (image.width(), image.height());
        let mut argb = Vec::new();
        argb.try_reserve(Self::count(width, height)?)?;
        let lock = surface.lock(None, crate::directdraw::Access::Read)?;
        let data = lock.bytes();
        for row in data.chunks(image.pitch() as usize).take(height as usize) {
            argb.extend(
                row.chunks_exact(4)
                    .take(width as usize)
                    .map(|v| u32::from_le_bytes(v.try_into().unwrap())),
            )
        }
        lock.unlock()?;
        Ok(Self {
            width,
            height,
            argb,
        })
    }
    fn downsample(&self, key: Option<u32>) -> Result<Self> {
        let (width, height) = ((self.width / 2).max(1), (self.height / 2).max(1));
        let mut argb = Vec::new();
        argb.try_reserve(Self::count(width, height)?)?;
        for y in 0..height {
            for x in 0..width {
                let mut sums = [0u32; 4];
                let mut count = 0;
                for j in y * 2..((y + 1) * 2).min(self.height) {
                    for i in x * 2..((x + 1) * 2).min(self.width) {
                        let p = self.argb[(j * self.width + i) as usize];
                        if key == Some(p) {
                            continue;
                        }
                        for (sum, value) in sums.iter_mut().zip(p.to_le_bytes()) {
                            *sum += u32::from(value)
                        }
                        count += 1;
                    }
                }
                argb.push(if count == 0 {
                    key.unwrap_or_default()
                } else {
                    u32::from_le_bytes(sums.map(|s| ((s + count / 2) / count) as u8))
                });
            }
        }
        Ok(Self {
            width,
            height,
            argb,
        })
    }
}
pub type Downsample<'a> = dyn FnMut(&Pixels, &mut [u32]) -> Result<()> + 'a;
pub struct TextureData {
    source: Option<Pixels>,
    surface: Option<Surface>,
    original: bool,
    cache: bool,
    key: Option<u32>,
    mips: Vec<(u64, u64)>,
}
impl Factory {
    pub fn create_texture(&self, pixels: Pixels) -> Result<Texture> {
        pixels.validate()?;
        self.object(
            Class::Texture,
            TextureData {
                source: Some(pixels),
                surface: None,
                original: false,
                cache: true,
                key: None,
                mips: vec![],
            },
        )
    }
    pub fn texture_from_surface(&self, surface: &Surface) -> Result<Texture> {
        surface.texture_image()?;
        self.object(
            Class::Texture,
            TextureData {
                source: None,
                surface: Some(surface.clone()),
                original: true,
                cache: true,
                key: None,
                mips: vec![],
            },
        )
    }
}
impl Texture {
    pub fn original_surface(&self) -> Result<Surface> {
        let d = self.data();
        d.surface
            .clone()
            .filter(|_| d.original)
            .ok_or(Error::NOT_CREATED_FROM_DDS)
    }
    pub fn pixels(&self) -> Result<Pixels> {
        let d = self.data();
        if let Some(surface) = &d.surface {
            Pixels::read(surface)
        } else {
            d.source.clone().ok_or(Error::BAD_OBJECT)
        }
    }
    pub fn resolve_surface(&self, dd: &DirectDraw) -> Result<Surface> {
        if let Some(s) = &self.data().surface {
            s.texture_image()?;
            return Ok(s.clone());
        }
        let mut d = self.edit();
        let source = d.source.as_ref().ok_or(Error::BAD_OBJECT)?;
        let mut desc = SurfaceDesc::texture(source.width, source.height, PixelFormat::Argb8888);
        desc.mip_levels = 32 - source.width.max(source.height).leading_zeros();
        let surface = dd.create_surface(desc)?;
        source.write(&surface)?;
        d.surface = Some(surface.clone());
        d.source = None;
        Ok(surface)
    }
    pub fn set_pixels(&self, pixels: Pixels) -> Result<()> {
        pixels.validate()?;
        let mut d = self.edit();
        if let Some(s) = &d.surface {
            pixels.write(s)?
        } else {
            d.source = Some(pixels)
        }
        d.mips.clear();
        self.touch();
        Ok(())
    }
    pub fn set_cache(&self, enabled: bool) {
        let mut d = self.edit();
        d.cache = enabled;
        if !enabled {
            d.mips.clear()
        }
        self.touch()
    }
    pub fn set_color_key(&self, key: Option<u32>) {
        let mut d = self.edit();
        d.key = key;
        d.mips.clear();
        self.touch()
    }
    pub fn generate_mips(
        &self,
        dd: &DirectDraw,
        r: &mut impl Renderer,
        mut callback: Option<&mut Downsample<'_>>,
    ) -> Result<u32> {
        let base = self.resolve_surface(dd)?;
        let levels = (0..base.descriptor().mip_levels)
            .map(|i| base.mip_level(i))
            .collect::<std::result::Result<Vec<_>, _>>()?;
        let revisions = || {
            levels
                .iter()
                .map(|s| {
                    let i = s.texture_image()?;
                    Ok((i.id(), i.revision()))
                })
                .collect::<Result<Vec<_>>>()
        };
        let start = revisions()?;
        let key = self.data().key;
        if callback.is_none() && self.data().cache && self.data().mips == start {
            return Ok(0);
        }
        let age = self.age();
        let gpu = callback.is_none()
            && key.is_none()
            && matches!(
                base.descriptor().format,
                PixelFormat::Argb8888 | PixelFormat::Xrgb8888
            )
            && base.descriptor().width.is_power_of_two()
            && base.descriptor().height.is_power_of_two();
        if gpu {
            for pair in levels.windows(2) {
                r.generate_mip(&pair[0].texture_image()?, None, &pair[1].texture_image()?)
                    .map_err(Direct3dError::from)?
            }
        } else {
            let mut staged = vec![Pixels::read(&base)?];
            for _ in 1..levels.len() {
                let prev = staged.last().unwrap();
                let mut pixels = prev.downsample(key)?;
                if let Some(cb) = callback.as_mut() {
                    cb(prev, &mut pixels.argb)?;
                    if age != self.age() {
                        return Err(Error::BAD_OBJECT);
                    }
                }
                staged.push(pixels);
            }
            if start != revisions()? {
                return Err(Error::BAD_OBJECT);
            }
            for (p, s) in staged.iter().zip(&levels).skip(1) {
                p.write(s)?
            }
        }
        self.edit().mips = if callback.is_none() {
            revisions()?
        } else {
            vec![]
        };
        self.touch();
        Ok((levels.len() - 1) as u32)
    }
}
