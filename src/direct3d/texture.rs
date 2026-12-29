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

#[derive(Clone, Copy)]
struct MipCopy {
    source_level: u32,
    rect: Rect,
    point: [u32; 2],
}
impl MipCopy {
    fn layout(
        dest: &Surface,
        source: &Surface,
        rect: Option<Rect>,
        mut point: [u32; 2],
    ) -> Result<Vec<Self>> {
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
                && p[0]
                    .checked_add(r.right - r.left)
                    .is_some_and(|end| end <= w)
                && p[1]
                    .checked_add(r.bottom - r.top)
                    .is_some_and(|end| end <= h)
        };
        if !source.same_device(dest)
            || s.format != d.format
            || !fits(region, point, s.width, s.height)
        {
            return Err(Direct3dError::INVALID_PARAMETERS);
        }
        let mut levels = Vec::new();
        for n in 0..s.mip_levels {
            let width = (s.width >> n).max(1);
            let height = (s.height >> n).max(1);
            let next = levels.len() as u32;
            if (width, height) == ((d.width >> next).max(1), (d.height >> next).max(1)) {
                region.right = region.right.min(width);
                region.bottom = region.bottom.min(height);
                if !fits(region, point, width, height) {
                    return Err(Direct3dError::INVALID_PARAMETERS);
                }
                levels.push(Self {
                    source_level: n,
                    rect: region,
                    point,
                });
                if levels.len() as u32 == d.mip_levels {
                    return Ok(levels);
                }
            }
            point = point.map(|v| v / 2);
            region = Rect {
                left: region.left / 2,
                top: region.top / 2,
                right: region.right.div_ceil(2),
                bottom: region.bottom.div_ceil(2),
            };
        }
        Err(Direct3dError::INVALID_PARAMETERS)
    }
}
impl Load {
    pub fn plan(
        dest: &Surface,
        source: &Surface,
        rect: Option<Rect>,
        point: [u32; 2],
    ) -> Result<Self> {
        let load = Self::capture(dest, source, &MipCopy::layout(dest, source, rect, point)?)?;
        load.check_access()?;
        Ok(load)
    }
    fn capture(dest: &Surface, source: &Surface, layout: &[MipCopy]) -> Result<Self> {
        let mut levels = Vec::with_capacity(layout.len());
        for (dest_level, part) in layout.iter().enumerate() {
            levels.push(CopyLevel {
                source: source.mip_level(part.source_level)?.backing_image()?,
                dest: dest.mip_level(dest_level as u32)?.backing_image()?,
                rect: part.rect,
                point: part.point,
            });
        }
        Ok(Self {
            source: source.clone(),
            dest: dest.clone(),
            keys: surface_keys(source),
            levels,
            next: 0,
        })
    }
    fn check_access(&self) -> Result<()> {
        if self.levels[self.next..]
            .iter()
            .any(|l| l.source.leased() || l.dest.leased())
        {
            return Err(directdraw::Error::SurfaceBusy.into());
        }
        Ok(())
    }
    fn same_request(&self, other: &Self) -> bool {
        self.source.id() == other.source.id()
            && self.dest.id() == other.dest.id()
            && self.levels.len() == other.levels.len()
            && self.levels.iter().zip(&other.levels).all(|(a, b)| {
                a.source.id() == b.source.id()
                    && a.dest.id() == b.dest.id()
                    && a.rect == b.rect
                    && a.point == b.point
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
pub(super) struct PendingTransfers<T> {
    items: Vec<T>,
    next: usize,
}
impl<T> PendingTransfers<T> {
    fn run(
        slot: &RefCell<Option<Self>>,
        requested: Vec<T>,
        same: impl Fn(&T, &T) -> bool,
        validate: impl Fn(&T) -> Result<()>,
        mut issue: impl FnMut(&mut T) -> Result<()>,
    ) -> Result<()> {
        let mut saved = slot
            .try_borrow_mut()
            .map_err(|_| Direct3dError::from(RenderError::WouldBlock))?;
        // A replacement must validate before superseding the saved cursor.
        let previous = saved.as_ref().filter(|batch| {
            batch.items.len() == requested.len()
                && batch.items.iter().zip(&requested).all(|(a, b)| same(a, b))
        });
        let remaining = previous.map_or(requested.as_slice(), |batch| &batch.items[batch.next..]);
        for item in remaining {
            validate(item)?;
        }
        if previous.is_none() {
            *saved = Some(Self {
                items: requested,
                next: 0,
            });
        }
        let batch = saved.as_mut().unwrap();
        while let Some(item) = batch.items.get_mut(batch.next) {
            if let Err(error) = issue(item) {
                if error != Direct3dError::from(RenderError::WouldBlock) {
                    *saved = None;
                }
                return Err(error);
            }
            batch.next += 1;
        }
        *saved = None;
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
        for texture in [dest, src] {
            self.check_load_texture(texture)?;
        }
        let layout = MipCopy::layout(dest, src, region, point.unwrap_or([0, 0]))?;
        let mut copies = Vec::new();
        match (src.cube_face_kind(), dest.cube_face_kind()) {
            (None, None) => copies.push(Load::capture(dest, src, &layout)?),
            (Some(_), Some(_)) => {
                // All faces in each cube share its descriptor. Check the face subset
                // independently of storage, then capture only selected subresources.
                for (face, source) in src.cube_faces() {
                    let target = dest
                        .cube_face(face)
                        .map_err(|_| Direct3dError::INVALID_PARAMETERS)?;
                    if flags & face.caps() != 0 {
                        copies.push(Load::capture(&target, &source, &layout)?);
                    }
                }
            }
            _ => return Err(Direct3dError::INVALID_PARAMETERS),
        }
        let stats = self.target.texture_stats();
        let faces = copies.len() as u32;
        PendingTransfers::run(
            &self.suspended_load,
            copies,
            Load::same_request,
            Load::check_access,
            |copy| copy.issue(r),
        )?;
        if let Some(stats) = stats {
            let texels = layout.iter().fold(0u32, |sum, level| {
                let r = level.rect;
                sum.wrapping_add((r.right - r.left).wrapping_mul(r.bottom - r.top))
            });
            let bytes = texels
                .wrapping_mul(faces)
                .wrapping_mul(src.descriptor().format.bytes_per_pixel());
            stats.record(|a| {
                a.loads = a.loads.wrapping_add(1);
                a.loaded_bytes = a.loaded_bytes.wrapping_add(bytes);
            });
        }
        Ok(())
    }
    fn check_load_texture(&self, texture: &Surface) -> Result<()> {
        if !self.target.same_device(texture) {
            return Err(Direct3dError::INVALID_PARAMETERS);
        }
        if texture.descriptor().role != directdraw::Role::Texture {
            return Err(directdraw::Error::InvalidCaps.into());
        }
        Ok(())
    }
    pub fn preload(&self, r: &mut impl Renderer, texture: &Surface) -> Result<()> {
        self.at_least(Version::V7)?;
        self.check_load_texture(texture)?;
        let texture = texture.texture_root();
        let mut images = Vec::new();
        let mut collect = |face: &Surface| -> Result<()> {
            for n in face.lod().unwrap_or(0)..face.descriptor().mip_levels {
                let image = face.mip_level(n)?.backing_image()?;
                images.push((image.revision(), image));
            }
            Ok(())
        };
        if texture.cube_face_kind().is_some() {
            for (_, face) in texture.cube_faces() {
                collect(&face)?;
            }
        } else {
            collect(&texture)?;
        }
        PendingTransfers::run(
            &self.suspended_preload,
            images,
            |(ra, a), (rb, b)| a.id() == b.id() && ra == rb,
            |(_, img)| {
                if img.leased() {
                    Err(directdraw::Error::SurfaceBusy.into())
                } else {
                    Ok(())
                }
            },
            |(_, img)| r.preload(img).map_err(Into::into),
        )?;
        if texture.descriptor().managed
            && let Some(stats) = self.target.texture_stats()
        {
            stats.record(|a| a.preloads = a.preloads.wrapping_add(1));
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

    levels: RefCell<BTreeMap<u64, KeyedLevel>>,
}
struct KeyedLevel {
    revision: u64,
    palette: Option<(u64, u64)>,
    blend: bool,
    owner: crate::graphics::WeakImage,
    range: Option<(u32, u32)>,
    image: Image,
}
impl ColorKey {
    pub fn for_source(slot: &mut Option<Rc<Self>>, image: &Image) -> Rc<Self> {
        if let Some(key) = slot
            && key.source == image.id()
        {
            return key.clone();
        }
        let key = Rc::new(Self {
            source: image.id(),
            levels: RefCell::default(),
        });
        *slot = Some(key.clone());
        key
    }

    pub fn resolve(
        &self,
        source: &Image,
        palette: Option<&Image>,
        range: Option<(u32, u32)>,
        blend: bool,
        readback: &mut Option<Image>,
    ) -> Result<Image> {
        if source.leased() || palette.is_some_and(Image::leased) {
            return Err(RenderError::WouldBlock.into());
        }
        let mut cache = self.levels.borrow_mut();
        let palette = palette.filter(|_| blend);
        let stamp = palette.map(|p| (p.id(), p.revision()));
        let prior = cache.get(&source.id());
        if let Some(level) = prior
            && level.revision == source.revision()
            && level.palette == stamp
            && level.range == range
            && level.blend == blend
        {
            return Ok(level.image.clone());
        }
        if range.is_some() && !source.cpu_is_current() {
            *readback = Some(source.clone());
            return Err(RenderError::WouldBlock.into());
        }
        let busy = |_| Direct3dError::from(RenderError::WouldBlock);
        let output = match prior {
            Some(level) => level.image.clone(),
            None => Image::new(source.width(), source.height(), PixelFormat::Argb8888)
                .map_err(|_| Direct3dError::OUT_OF_MEMORY)?,
        };
        let colors = palette
            .map(|p| p.try_read(|bytes| bytes.to_vec()).map_err(busy))
            .transpose()?;
        let bytes = source.format().bytes_per_pixel() as usize;
        if let Some((lo, hi)) = range {
            let selected = lo..=hi;
            source
                .try_read(|src| {
                    output
                        .try_write(|dest| -> Result<()> {
                            for (row, out) in src
                                .chunks_exact(source.pitch() as usize)
                                .zip(dest.chunks_exact_mut(output.pitch() as usize))
                            {
                                for (pixel, out) in row
                                    .chunks_exact(bytes)
                                    .zip(out.chunks_exact_mut(4))
                                    .take(source.width() as usize)
                                {
                                    let mut native = [0; 4];
                                    native[..bytes].copy_from_slice(pixel);
                                    if selected.contains(&u32::from_le_bytes(native)) {
                                        out.fill(0);
                                    } else if blend {
                                        let color = source
                                            .format()
                                            .bgra(pixel, colors.as_deref().unwrap_or_default())
                                            .ok_or(Direct3dError::INVALID_PARAMETERS)?;
                                        out.copy_from_slice(&color);
                                    } else {
                                        out.fill(255);
                                    }
                                }
                            }
                            Ok(())
                        })
                        .map_err(busy)?
                })
                .map_err(busy)??;
        } else {
            output.try_write(|pixels| pixels.fill(255)).map_err(busy)?;
        }
        cache.retain(|_, level| level.owner.upgrade().is_some());
        cache.insert(
            source.id(),
            KeyedLevel {
                revision: source.revision(),
                palette: stamp,
                blend,
                range,
                owner: source.downgrade(),
                image: output.clone(),
            },
        );
        Ok(output)
    }
}
