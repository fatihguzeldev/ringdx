use super::*;
use crate::graphics::Image;

struct CopyLevel {
    source: Image,
    dest: Image,
    rect: Rect,
    point: [u32; 2],
}

pub(super) type ColorKeys = [Option<(u32, u32)>; 2];

fn surface_keys(surface: &Surface) -> ColorKeys {
    [surface.color_key(true).ok(), surface.color_key(false).ok()]
}

pub(super) struct Load {
    levels: Vec<CopyLevel>,
    next: usize,
    source: Surface,
    dest: Surface,
    keys: ColorKeys,
}

impl Load {
    pub fn plan(
        dest: &Surface,
        source: &Surface,
        rect: Option<Rect>,
        mut point: [u32; 2],
    ) -> Result<Self> {
        let s = source.descriptor();
        let d = dest.descriptor();
        let mut region = rect.unwrap_or(Rect {
            left: 0,
            top: 0,
            right: s.width,
            bottom: s.height,
        });
        let fits = |r: Rect, p: [u32; 2], w: u32, h: u32| {
            r.left < r.right
                && r.top < r.bottom
                && r.right <= w
                && r.bottom <= h
                && p[0].checked_add(r.right - r.left).is_some_and(|x| x <= w)
                && p[1].checked_add(r.bottom - r.top).is_some_and(|y| y <= h)
        };
        if !source.same_device(dest)
            || !fits(region, point, s.width, s.height)
            || d.format != s.format
        {
            return Err(Direct3dError::INVALID_PARAMETERS);
        }
        let mut levels = Vec::new();
        for level in 0..s.mip_levels {
            if levels.len() == d.mip_levels as usize {
                break;
            }
            let src = source.mip_level(level)?.texture_image()?;
            let dst = dest.mip_level(levels.len() as u32)?.texture_image()?;
            if src.width() == dst.width() && src.height() == dst.height() {
                // Odd sizes saturate to one at the end of a mip chain.
                region.right = region.right.min(src.width());
                region.bottom = region.bottom.min(src.height());
                if !fits(region, point, src.width(), src.height()) {
                    return Err(Direct3dError::INVALID_PARAMETERS);
                }
                levels.push(CopyLevel {
                    source: src,
                    dest: dst,
                    rect: region,
                    point,
                });
            }
            point = point.map(|x| x / 2);
            region = Rect {
                left: region.left / 2,
                top: region.top / 2,
                right: region.right.div_ceil(2),
                bottom: region.bottom.div_ceil(2),
            };
        }
        if levels.len() != d.mip_levels as usize {
            return Err(Direct3dError::INVALID_PARAMETERS);
        }
        Ok(Self {
            source: source.clone(),
            dest: dest.clone(),
            keys: surface_keys(source),
            levels,
            next: 0,
        })
    }

    pub fn plan_keys(&mut self, keys: &mut BTreeMap<u64, ColorKeys>) {
        if let Some(source) = keys.get(&self.source.id()) {
            self.keys = *source;
        }
        let dest = keys
            .entry(self.dest.id())
            .or_insert_with(|| surface_keys(&self.dest));
        for (dest, source) in dest.iter_mut().zip(self.keys) {
            if source.is_some() {
                *dest = source;
            }
        }
    }

    pub fn issue(&mut self, r: &mut impl Renderer) -> Result<()> {
        while let Some(l) = self.levels.get(self.next) {
            match r.copy_rect(&l.source, l.rect, &l.dest, l.point[0], l.point[1]) {
                Ok(()) => (),
                Err(RenderError::Unsupported) => l.copy_cpu()?,
                Err(e) => return Err(e.into()),
            }
            self.next += 1;
        }
        if let (Ok(from), Ok(to)) = (self.source.palette(), self.dest.palette()) {
            let entries = from.snapshot();
            if entries.len() == to.snapshot().len() {
                to.set_entries(0, &entries)?;
            }
        }
        for (source, key) in [true, false].into_iter().zip(self.keys) {
            if let Some(key) = key {
                self.dest.set_color_key(source, Some(key))?;
            }
        }
        Ok(())
    }
}
impl CopyLevel {
    fn copy_cpu(&self) -> Result<()> {
        let r = self.rect;
        let bpp = self.source.format().bytes_per_pixel() as usize;
        let len = (r.right - r.left) as usize * bpp;
        let pitch = self.source.pitch() as usize;
        let row_count = (r.bottom - r.top) as usize;
        let failure = |_| Direct3dError::from(RenderError::WouldBlock);
        let mut data = Vec::new();
        data.try_reserve_exact(len * row_count)
            .map_err(|_| Direct3dError::OUT_OF_MEMORY)?;
        self.source
            .try_read(|bytes| {
                for y in r.top as usize..r.bottom as usize {
                    let offset = y * pitch + r.left as usize * bpp;
                    data.extend_from_slice(&bytes[offset..offset + len]);
                }
            })
            .map_err(failure)?;
        self.dest
            .try_write(|bytes| {
                for (y, row) in data.chunks_exact(len).enumerate() {
                    let at = (self.point[1] as usize + y) * self.dest.pitch() as usize
                        + self.point[0] as usize * bpp;
                    bytes[at..at + len].copy_from_slice(row);
                }
            })
            .map_err(failure)?;
        Ok(())
    }
}
impl Device {
    /// The exact native backing needed by a keyed draw that returned WASSTILLDRAWING.
    /// Read it back through the renderer, then retry the draw or execute buffer.
    pub fn take_texture_readback(&mut self) -> Option<Image> {
        self.texture_readback.take()
    }

    pub(super) fn prune_color_keys(&mut self) {
        for (key, surface) in self
            .color_keys
            .get_mut()
            .iter_mut()
            .zip(&self.state.textures)
        {
            if let Some(cached) = key
                && !surface
                    .as_ref()
                    .and_then(|s| s.backing_image().ok())
                    .is_some_and(|image| image.id() == cached.source)
            {
                *key = None;
            }
        }
    }

    pub fn load(
        &self,
        r: &mut impl Renderer,
        dest: &Surface,
        point: Option<[u32; 2]>,
        src: &Surface,
        region: Option<Rect>,
        flags: u32,
    ) -> Result<()> {
        self.at_least(Version::V7)?;
        if src.is_mip_sublevel() || dest.is_mip_sublevel() {
            return Err(Direct3dError::INVALID_PARAMETERS);
        }
        self.check_texture(dest)?;
        self.check_texture(src)?;
        let point = point.unwrap_or([0, 0]);
        match (src.cube_face_kind(), dest.cube_face_kind()) {
            (None, None) => Load::plan(dest, src, region, point)?.issue(r),
            (Some(_), Some(_)) => {
                // Validate every source face and mip subset before the first copy.
                let mut copies = Vec::new();
                for (face, source) in src.cube_faces() {
                    let target = dest
                        .cube_face(face)
                        .map_err(|_| Direct3dError::INVALID_PARAMETERS)?;
                    let copy = Load::plan(&target, &source, region, point)?;
                    if face.caps() & flags != 0 {
                        copies.push(copy);
                    }
                }
                for mut copy in copies {
                    copy.issue(r)?;
                }
                Ok(())
            }
            _ => Err(Direct3dError::INVALID_PARAMETERS),
        }
    }
    pub fn preload(&self, r: &mut impl Renderer, texture: &Surface) -> Result<()> {
        self.at_least(Version::V7)?;
        self.check_texture(texture)?;
        let mut images = Vec::new();
        let mut collect = |face: &Surface| -> Result<()> {
            for n in face.lod().unwrap_or(0)..face.descriptor().mip_levels {
                images.push(face.mip_level(n)?.texture_image()?);
            }
            Ok(())
        };
        if texture.cube_face_kind().is_some() {
            for (_, face) in texture.cube_faces() {
                collect(&face)?;
            }
        } else {
            collect(texture)?;
        }
        for image in images {
            r.preload(&image)?;
        }
        Ok(())
    }
    pub fn evict_managed_textures(&self, r: &mut impl Renderer) -> Result<()> {
        self.at_least(Version::V3)?;
        let mut result = Ok(());
        self.target.creator().enumerate_surfaces(|s| {
            if s.descriptor().managed && !s.is_lost() {
                result = s
                    .texture_image()
                    .map_err(Direct3dError::from)
                    .and_then(|image| r.evict(&image).map_err(Direct3dError::from));
            }
            result.is_ok()
        });
        result
    }
}

/// The key is compared with the native source word, before palette or RGBA
/// conversion. Keep the resulting coverage independent of the texel's alpha.
pub(super) struct ColorKey {
    source: u64,
    range: (u32, u32),
    coverage: RefCell<Option<(u64, Image)>>,
}
impl ColorKey {
    pub fn for_source(slot: &mut Option<Rc<Self>>, image: &Image, range: (u32, u32)) -> Rc<Self> {
        if let Some(key) = slot
            && key.source == image.id()
            && key.range == range
        {
            return key.clone();
        }
        let key = Rc::new(Self {
            source: image.id(),
            range,
            coverage: RefCell::default(),
        });
        *slot = Some(key.clone());
        key
    }

    pub fn resolve(&self, source: &Image, readback: &mut Option<Image>) -> Result<Image> {
        let mut cache = self.coverage.borrow_mut();
        if let Some((revision, mask)) = &*cache
            && *revision == source.revision()
        {
            return Ok(mask.clone());
        }
        if !source.cpu_is_current() {
            *readback = Some(source.clone());
            return Err(RenderError::WouldBlock.into());
        }
        if source.leased() {
            return Err(RenderError::WouldBlock.into());
        }
        let mask = match &*cache {
            Some((_, image)) => image.clone(),
            None => Image::new(source.width(), source.height(), PixelFormat::Argb8888)
                .map_err(|_| Direct3dError::OUT_OF_MEMORY)?,
        };
        let bytes = source.format().bytes_per_pixel() as usize;
        let range = self.range.0..=self.range.1;
        source
            .try_read(|src| {
                mask.try_write(|dest| {
                    for (row, out) in src
                        .chunks_exact(source.pitch() as usize)
                        .zip(dest.chunks_exact_mut(mask.pitch() as usize))
                    {
                        for (pixel, out) in row
                            .chunks_exact(bytes)
                            .zip(out.chunks_exact_mut(4))
                            .take(source.width() as usize)
                        {
                            let mut native = [0; 4];
                            native[..bytes].copy_from_slice(pixel);
                            out.fill(if range.contains(&u32::from_le_bytes(native)) {
                                0
                            } else {
                                255
                            });
                        }
                    }
                })
            })
            .map_err(|_| Direct3dError::from(RenderError::WouldBlock))?
            .map_err(|_| Direct3dError::from(RenderError::WouldBlock))?;
        *cache = Some((source.revision(), mask.clone()));
        Ok(mask)
    }
}
