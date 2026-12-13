//! Sparse immutable pixel tiles. Draw packets retain their own bitmap references
//! so trimming or replacing the source cannot rewrite already submitted pixels.
use super::*;
use crate::graphics::{VideoFormat, overlay::Chroma};
use std::cell::{RefCell, RefMut};

mod view;
pub use view::{ImageTransform, ImageView};

type Area = [u32; 4];
type Samples = Vec<(Area, Tile)>;
const MAX_TILES: usize = 4096;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImageLoading {
    Eager,
    ReleaseSource,
    OnDemand,
}

#[derive(Clone)]
pub struct ImageSource(Rc<Storage>);

struct Storage {
    device: Device,
    info: WicDescription,
    origin: Origin,
    cache: RefCell<Cache>,
}

enum Origin {
    Wic {
        decoder: Rc<dyn WicSource>,
        alpha_override: Option<AlphaMode>,
        lazy: bool,
    },
    Released,
    Dxgi {
        properties: DxgiImageProperties,
        chroma: Option<Chroma<Bitmap>>,
    },
}

impl Chroma<Bitmap> {
    fn images(&self) -> Chroma {
        match self {
            Self::Interleaved(uv) => Chroma::Interleaved(uv.image().clone()),
            Self::Separate(u, v) => Chroma::Separate(u.image().clone(), v.image().clone()),
            Self::Ayuv => Chroma::Ayuv,
            Self::Yuy2 => Chroma::Yuy2,
        }
    }
}

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct DxgiImageProperties {
    pub color_space: u32,
    pub low_quality_primary_conversion: bool,
}

#[derive(Default)]
struct Cache {
    generation: u64,
    tiles: Vec<Tile>,
    filtered: Option<(Area, Samples)>,
    // None = active. Some = offered, with the actual discard result.
    offered: Option<bool>,
}

#[derive(Clone)]
pub(super) struct Tile {
    pub area: Area,
    pub bitmap: Bitmap,
}

fn intersection([l, t, r, b]: Area, [x, y, u, v]: Area) -> Option<Area> {
    let rect = [l.max(x), t.max(y), r.min(u), b.min(v)];
    (rect[0] < rect[2] && rect[1] < rect[3]).then_some(rect)
}

fn subtract([l, t, r, b]: Area, [x, y, u, v]: Area) -> impl Iterator<Item = Area> {
    [[l, t, r, y], [l, v, r, b], [l, y, x, v], [u, y, r, v]]
        .into_iter()
        .filter(|[l, t, r, b]| l < r && t < b)
}

impl Device {
    /// A DXGI view follows the original surface through producer updates.
    /// The reader lease is acquired at draw time along with the other inputs.
    pub fn create_image_source_from_dxgi(
        &self,
        surfaces: &[Bitmap],
        properties: DxgiImageProperties,
    ) -> Result<ImageSource> {
        let [bitmap, rest @ ..] = surfaces else {
            return Err(Error::INVALID_ARGUMENT);
        };
        for surface in surfaces {
            self.validate(surface.device())?;
            if surface.options() & Bitmap::CANNOT_DRAW != 0 || surface.surface().is_none() {
                return Err(Error::INVALID_ARGUMENT);
            }
        }
        let chroma = match (properties.color_space, rest) {
            (0, []) if bitmap.alpha_mode().supported(bitmap.pixel_format()) => None,
            (5, []) if bitmap.video_format() == Some(VideoFormat::Ayuv) => Some(Chroma::Ayuv),
            (5..=11, []) if bitmap.video_format() == Some(VideoFormat::Yuy2) => Some(Chroma::Yuy2),
            (5..=11, [uv]) => Some(Chroma::Interleaved(uv.clone())),
            (5..=11, [u, v]) => Some(Chroma::Separate(u.clone(), v.clone())),
            _ => return Err(Error::UNSUPPORTED_PIXEL_FORMAT),
        };
        if chroma
            .as_ref()
            .is_some_and(|planes| !planes.images().valid_for(bitmap.image(), None))
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        let mut size = bitmap.pixel_size();
        if matches!(chroma, Some(Chroma::Yuy2)) {
            size[0] = size[0].checked_mul(2).ok_or(Error::INVALID_ARGUMENT)?;
        }
        let info = WicDescription {
            size,
            format: bitmap.pixel_format(),
            alpha: bitmap.alpha_mode(),
        };
        Ok(ImageSource(Rc::new(Storage {
            device: self.clone(),
            info,
            origin: Origin::Dxgi { properties, chroma },
            cache: RefCell::new(Cache {
                tiles: vec![Tile {
                    area: info.bounds(),
                    bitmap: bitmap.clone(),
                }],
                ..Default::default()
            }),
        })))
    }

    pub fn create_image_source_from_wic(
        &self,
        source: Rc<dyn WicSource>,
        loading: ImageLoading,
        alpha: Option<AlphaMode>,
    ) -> Result<ImageSource> {
        let generation = source.generation();
        let mut info = source.description()?;
        info.alpha = alpha.unwrap_or(info.alpha);
        info.validate()?;
        if info.alpha == AlphaMode::Straight {
            return Err(Error::UNSUPPORTED_PIXEL_FORMAT);
        }
        if source.generation() != generation {
            return Err(Error::WRONG_STATE);
        }
        let mut storage = Storage {
            device: self.clone(),
            info,
            origin: Origin::Wic {
                decoder: source,
                alpha_override: alpha,
                lazy: loading == ImageLoading::OnDemand,
            },
            cache: RefCell::new(Cache {
                generation,
                ..Default::default()
            }),
        };
        if loading != ImageLoading::OnDemand {
            storage.populate(info.bounds())?;
        }
        if loading == ImageLoading::ReleaseSource {
            storage.origin = Origin::Released;
        }
        Ok(ImageSource(Rc::new(storage)))
    }
}

impl Tile {
    fn copy_into(&self, dst: &Tile, [l, t, r, b]: Area) -> Result<()> {
        let image = self.bitmap.image();
        let pitch = image.pitch();
        let start = (t - self.area[1]) as usize * pitch as usize
            + (l - self.area[0]) as usize * self.bitmap.pixel_format().bytes_per_pixel() as usize;
        let [x, y, ..] = dst.area;
        image.try_read(|bytes| {
            dst.bitmap
                .copy_from_memory([l - x, t - y, r - x, b - y], &bytes[start..], pitch)
        })?
    }
}

impl Storage {
    fn allocate(&self, area: Area) -> Result<Tile> {
        let [l, t, r, b] = area;
        Ok(Tile {
            area,
            bitmap: self.device.create_bitmap(
                [r - l, b - t],
                self.info.format,
                self.info.alpha,
                [96.; 2],
                None,
            )?,
        })
    }
    fn active(&self) -> Result<RefMut<'_, Cache>> {
        // A decoder may synchronously reenter the host. Never let it alter
        // a cache while another operation is producing its next generation.
        let cache = self
            .cache
            .try_borrow_mut()
            .map_err(|_| Error::WRONG_STATE)?;
        if cache.offered.is_some() {
            return Err(Error::WRONG_STATE);
        }
        Ok(cache)
    }
    fn populate(&self, area: Area) -> Result<()> {
        let mut cache = self.active()?;
        let Origin::Wic {
            decoder: source,
            alpha_override,
            ..
        } = &self.origin
        else {
            return Ok(());
        };
        let generation = source.generation();
        let current = generation == cache.generation;
        if !current {
            let mut info = source.description()?;
            info.alpha = alpha_override.unwrap_or(info.alpha);
            if info != self.info {
                return Err(Error::WRONG_STATE);
            }
        }
        let tiles: &[Tile] = if current { &cache.tiles } else { &[] };
        let mut missing = vec![area];
        for tile in tiles {
            let mut i = missing.len();
            while i > 0 {
                i -= 1;
                if let Some(overlap) = intersection(missing[i], tile.area) {
                    let part = missing.swap_remove(i);
                    missing.extend(subtract(part, overlap));
                    if missing.len() > MAX_TILES {
                        return Err(Error::OUT_OF_MEMORY);
                    }
                }
            }
            if missing.is_empty() {
                return Ok(());
            }
        }

        // Bound metadata, work and bytes before asking the decoder to read.
        // A source can be much larger than a texture or the available memory.
        let limit = self.device.maximum_bitmap_size();
        if limit == 0 {
            return Err(Error::UNSUPPORTED);
        }
        let mut bytes = tiles
            .iter()
            .map(|t| u64::from(t.bitmap.image().pitch()) * u64::from(t.area[3] - t.area[1]))
            .sum::<u64>();
        let mut pending = Vec::new();
        for [l, t, r, b] in missing {
            let mut y = t;
            while y < b {
                let v = y.saturating_add(limit).min(b);
                let mut x = l;
                while x < r {
                    let u = x.saturating_add(limit).min(r);
                    let pitch = (u64::from(u - x) * u64::from(self.info.format.bytes_per_pixel()))
                        .next_multiple_of(4);
                    bytes = bytes.saturating_add(pitch.saturating_mul(u64::from(v - y)));
                    if bytes > self.device.maximum_texture_memory()
                        || pending.len() + tiles.len() >= MAX_TILES
                    {
                        return Err(Error::OUT_OF_MEMORY);
                    }
                    pending.push([x, y, u, v]);
                    x = u;
                }
                y = v;
            }
        }
        let mut decoded = Vec::with_capacity(pending.len());
        for rect in pending {
            let tile = self.allocate(rect)?;
            tile.bitmap
                .populate_wic(source.as_ref(), rect, generation)?;
            decoded.push(tile);
        }
        if !current {
            cache.tiles.clear();
            cache.filtered = None;
            cache.generation = generation;
        }
        cache.tiles.extend(decoded);
        Ok(())
    }
}

impl ImageSource {
    pub fn wic_source(&self) -> Option<&Rc<dyn WicSource>> {
        match &self.0.origin {
            Origin::Wic { decoder, .. } => Some(decoder),
            _ => None,
        }
    }
    pub fn dxgi_properties(&self) -> Option<DxgiImageProperties> {
        match self.0.origin {
            Origin::Dxgi { properties, .. } => Some(properties),
            _ => None,
        }
    }
    pub fn device(&self) -> &Device {
        &self.0.device
    }
    pub fn pixel_size(&self) -> [u32; 2] {
        self.0.info.size
    }

    fn region(&self, area: Area) -> Result<Option<Area>> {
        if !matches!(self.0.origin, Origin::Wic { lazy: true, .. }) {
            return Err(Error::UNSUPPORTED);
        }
        if area[0] > area[2] || area[1] > area[3] {
            return Err(Error::INVALID_ARGUMENT);
        }
        Ok(intersection(area, self.0.info.bounds()))
    }

    pub fn ensure_cached(&self, area: Option<Area>) -> Result<()> {
        if let Some(area) = self.region(area.unwrap_or(self.0.info.bounds()))? {
            self.0.populate(area)?;
        }
        Ok(())
    }

    pub fn trim_cache(&self, area: Option<Area>) -> Result<()> {
        let region = self.region(area.unwrap_or([0; 4]))?;
        let mut cache = self.0.active()?;
        let mut retained = Vec::new();
        if let Some(region) = region {
            for tile in &cache.tiles {
                let Some(keep) = intersection(tile.area, region) else {
                    continue;
                };
                if keep == tile.area {
                    retained.push(tile.clone());
                } else {
                    let part = self.0.allocate(keep)?;
                    tile.copy_into(&part, keep)?;
                    retained.push(part);
                }
            }
        }
        cache.filtered = None;
        cache.tiles = retained;
        Ok(())
    }

    pub fn offer_resources(&self) -> Result<()> {
        let mut cache = self.0.active()?;
        // Only discard reconstructible content. Released sources keep their
        // resident tiles and report that their pixels survived the offer.
        let discard = self.wic_source().is_some() && !cache.tiles.is_empty();
        if discard {
            cache.filtered = None;
            cache.tiles.clear();
        }
        cache.offered = Some(discard);
        Ok(())
    }
    pub fn try_reclaim_resources(&self) -> Result<bool> {
        let mut cache = self
            .0
            .cache
            .try_borrow_mut()
            .map_err(|_| Error::WRONG_STATE)?;
        cache.offered.take().ok_or(Error::WRONG_STATE)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{direct2d::tests::setup, graphics::PixelFormat};

    #[derive(Default)]
    struct Decoder {
        reads: RefCell<Vec<Area>>,
        generation: Cell<u64>,
        straight: Cell<bool>,
        invalidate: Cell<Option<usize>>,
    }
    impl WicSource for Decoder {
        fn generation(&self) -> u64 {
            self.generation.get()
        }
        fn description(&self) -> Result<WicDescription> {
            Ok(WicDescription {
                size: [65536, 65536],
                format: PixelFormat::A8Unorm,
                alpha: if self.straight.get() {
                    AlphaMode::Straight
                } else {
                    AlphaMode::Premultiplied
                },
            })
        }
        fn copy_pixels(&self, area: Area, pitch: u32, data: &mut [u8]) -> Result<()> {
            self.reads.borrow_mut().push(area);
            let [l, t, r, b] = area;
            for y in t..b {
                for x in l..r {
                    data[((y - t) * pitch + x - l) as usize] = (x + y) as u8;
                }
            }
            if self.invalidate.get() == Some(self.reads.borrow().len()) {
                self.generation.set(self.generation.get() + 1);
            }
            Ok(())
        }
    }
    #[test]
    fn sparse_cache_decodes_only_holes_and_trims_to_exact_pixel_rows() {
        let (_, d, _) = setup();
        let source = Rc::new(Decoder::default());
        let image = d
            .create_image_source_from_wic(source.clone(), ImageLoading::OnDemand, None)
            .unwrap();
        assert_eq!(image.ensure_cached(None), Err(Error::OUT_OF_MEMORY));
        assert!(source.reads.borrow().is_empty());
        image.ensure_cached(Some([20000, 4, 20005, 9])).unwrap();
        image.ensure_cached(Some([20002, 5, 20007, 8])).unwrap();
        image.ensure_cached(Some([20001, 6, 20007, 7])).unwrap();
        assert_eq!(
            &*source.reads.borrow(),
            &[[20000, 4, 20005, 9], [20005, 5, 20007, 8]]
        );
        let queued = image.0.cache.borrow().tiles[0].clone();
        image.trim_cache(Some([20001, 5, 20004, 7])).unwrap();
        let part = image.0.cache.borrow().tiles[0].clone();
        assert_eq!(image.0.cache.borrow().tiles.len(), 1);
        assert_eq!(part.area, [20001, 5, 20004, 7]);
        assert_eq!(part.bitmap.pixel_size(), [3, 2]);
        assert_eq!(
            part.bitmap.image().try_read(<[u8]>::to_vec).unwrap(),
            [38, 39, 40, 0, 39, 40, 41, 0]
        );
        assert_eq!(queued.bitmap.pixel_size(), [5, 5]);
        assert_ne!(part.bitmap.storage_id(), queued.bitmap.storage_id());
        image.trim_cache(None).unwrap();
        assert!(image.0.cache.borrow().tiles.is_empty());
    }
    #[test]
    fn changed_inherited_alpha_rejects_pixels_unless_the_caller_overrode_it() {
        let (_, d, _) = setup();
        let source = Rc::new(Decoder::default());
        let create = |mode| {
            d.create_image_source_from_wic(source.clone(), ImageLoading::OnDemand, mode)
                .unwrap()
        };
        let inherited = create(None);
        let explicit = create(Some(AlphaMode::Premultiplied));
        source.generation.set(1);
        source.straight.set(true);
        let area = Some([0, 0, 1, 1]);
        assert_eq!(inherited.ensure_cached(area), Err(Error::WRONG_STATE));
        assert!(source.reads.borrow().is_empty());
        explicit.ensure_cached(area).unwrap();
        assert_eq!(source.reads.borrow().len(), 1);
    }
    #[test]
    fn stale_multi_rectangle_decode_keeps_the_last_complete_generation() {
        let (_, d, _) = setup();
        let source = Rc::new(Decoder::default());
        let image = d
            .create_image_source_from_wic(source.clone(), ImageLoading::OnDemand, None)
            .unwrap();
        image.ensure_cached(Some([2, 2, 4, 4])).unwrap();
        source.invalidate.set(Some(3));
        assert_eq!(
            image.ensure_cached(Some([0, 0, 6, 6])),
            Err(Error::WRONG_STATE)
        );
        assert_eq!(image.0.cache.borrow().tiles.len(), 1);
        assert_eq!(image.0.cache.borrow().generation, 0);
        image.ensure_cached(Some([2, 2, 4, 4])).unwrap();
        assert_eq!(image.0.cache.borrow().generation, 1);
        assert_eq!(source.reads.borrow().len(), 4);
        image.offer_resources().unwrap();
        assert_eq!(
            image.ensure_cached(Some([2, 2, 4, 4])),
            Err(Error::WRONG_STATE)
        );
        assert!(image.try_reclaim_resources().unwrap());
        image.ensure_cached(Some([2, 2, 4, 4])).unwrap();
        assert_eq!(source.reads.borrow().len(), 5);
    }

    #[test]
    fn replay_decodes_only_the_rotated_clipped_view_and_reuses_the_sampled_textures() {
        let (mut gpu, d, mut target) = setup();
        let source = Rc::new(Decoder::default());
        let image = d
            .create_image_source_from_wic(source.clone(), ImageLoading::OnDemand, None)
            .unwrap();
        let view = d
            .create_transformed_image_source(
                &image,
                ImageTransform {
                    orientation: 8,
                    scale: [2., 3.],
                    ..Default::default()
                },
            )
            .unwrap();
        let list = Rc::new(d.create_command_list());
        let mut recorder = d.create_device_context();
        recorder.set_command_target(&list).unwrap();
        recorder.begin_draw();
        recorder.draw_image_source(
            &view,
            [2., 3.],
            Some([100., 30., 200., 180.]),
            Interpolation::Nearest,
        );
        recorder.end_draw(&mut gpu).unwrap();
        list.close().unwrap();
        assert!(source.reads.borrow().is_empty());
        target.begin_draw();
        target.push_axis_aligned_clip([6., 9., 16., 21.], Antialias::Aliased);
        target.draw_commands(&list, [0.; 2], None);
        target.pop_axis_aligned_clip();
        target.end_draw(&mut gpu).unwrap();
        assert_eq!(&*source.reads.borrow(), &[[12, 65479, 16, 65484]]);
        let frame = gpu.frames.last().unwrap();
        assert_eq!(frame.quads[0].bounds, [6., 9., 16., 21.]);
        assert_eq!(frame.quads[0].params[2], 1.);
        let bitmap = frame.spans[0].source.as_ref().unwrap();
        assert_eq!([bitmap.width(), bitmap.height()], [4, 5]);
        image.trim_cache(None).unwrap();
        assert_eq!(bitmap.try_read(|v| v[0]).unwrap(), (12 + 65479) as u8);
    }

    #[test]
    fn adjacent_tiles_keep_single_ownership_and_reuse_linear_filter_borders() {
        let (mut gpu, d, mut target) = setup();
        let source = Rc::new(Decoder::default());
        let image = d
            .create_image_source_from_wic(source.clone(), ImageLoading::OnDemand, None)
            .unwrap();
        image.ensure_cached(Some([0, 0, 2, 5])).unwrap();
        target.begin_draw();
        for mode in [
            Interpolation::Nearest,
            Interpolation::Linear,
            Interpolation::Linear,
        ] {
            target.draw_image_source(&image.view(), [0.; 2], Some([0., 0., 5., 5.]), mode);
        }
        target.end_draw(&mut gpu).unwrap();
        assert_eq!(&*source.reads.borrow(), &[[0, 0, 2, 5], [2, 0, 5, 5]]);
        let frame = gpu.frames.last().unwrap();
        assert_eq!(frame.quads.len(), 4);
        assert_eq!(frame.quads[0].color, [0., 0., 2., 5.]);
        assert_eq!(frame.quads[1].color, [2., 0., 5., 5.]);
        assert_eq!(frame.quads[1].params[2], 4097.);
        assert_eq!(frame.spans.len(), 3);
        assert_eq!(frame.spans[2].instances, 2..4);
        let joined = frame.spans[2].source.as_ref().unwrap();
        assert_eq!(
            joined.try_read(|v| v[..5].to_vec()).unwrap(),
            [0, 1, 2, 3, 4]
        );
    }
}
