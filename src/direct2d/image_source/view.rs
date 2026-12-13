use super::*;
use crate::direct2d::{
    brush::Ink,
    target::{empty, intersection as intersect},
};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ImageTransform {
    /// D2D1_ORIENTATION, from 1 (identity) through 8 (clockwise 90).
    pub orientation: u32,
    pub scale: Point,
    /// Preserved for GetProperties. DrawImage supplies its own filter.
    pub interpolation_mode: u32,
    pub disable_dpi_scale: bool,
}

impl Default for ImageTransform {
    fn default() -> Self {
        Self {
            orientation: 1,
            scale: [1.; 2],
            interpolation_mode: 1,
            disable_dpi_scale: false,
        }
    }
}

#[derive(Clone)]
pub struct ImageView {
    source: ImageSource,
    properties: ImageTransform,
    matrix: Matrix,
}

impl ImageSource {
    pub fn view(&self) -> ImageView {
        ImageView {
            source: self.clone(),
            properties: ImageTransform::default(),
            matrix: Matrix::IDENTITY,
        }
    }
}

impl Device {
    pub fn create_transformed_image_source(
        &self,
        source: &ImageSource,
        properties: ImageTransform,
    ) -> Result<ImageView> {
        self.validate(source.device())?;
        let [w, h] = source.pixel_size().map(|v| v as f32);
        let orientation = match properties.orientation {
            1 => Matrix::IDENTITY,
            2 => Matrix([-1., 0., 0., 1., w, 0.]),
            3 => Matrix([-1., 0., 0., -1., w, h]),
            4 => Matrix([1., 0., 0., -1., 0., h]),
            5 => Matrix([0., 1., 1., 0., 0., 0.]),
            6 => Matrix([0., -1., 1., 0., 0., w]),
            7 => Matrix([0., -1., -1., 0., h, w]),
            8 => Matrix([0., 1., -1., 0., h, 0.]),
            _ => return Err(Error::INVALID_ARGUMENT),
        };
        let matrix = orientation.then(Matrix::scale(properties.scale));
        if !valid_dpi(properties.scale)
            || properties.interpolation_mode > 5
            || !matrix
                .bounds([0., 0., w, h])
                .into_iter()
                .all(f32::is_finite)
            || matrix.inverse().is_none()
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        Ok(ImageView {
            source: source.clone(),
            properties,
            matrix,
        })
    }
}

impl ImageView {
    pub fn source(&self) -> &ImageSource {
        &self.source
    }
    pub fn properties(&self) -> ImageTransform {
        self.properties
    }
    fn local(&self, target: &RenderTarget) -> Result<(Matrix, Rect)> {
        target.device().validate(self.source.device())?;
        let mut matrix = self.matrix;
        if self.properties.disable_dpi_scale {
            matrix = matrix.then(
                target
                    .unit_scale()
                    .inverse()
                    .ok_or(Error::INVALID_ARGUMENT)?,
            );
        }
        let bounds = matrix.bounds(self.source.0.info.bounds().map(|v| v as f32));
        Ok((matrix, bounds))
    }
    pub fn bounds(&self, target: &RenderTarget) -> Result<Rect> {
        Ok(self.local(target)?.1)
    }
}

impl RenderTarget {
    pub fn draw_image_source(
        &mut self,
        image: &ImageView,
        offset: Point,
        source: Option<Rect>,
        mode: Interpolation,
    ) {
        if self.capture(|| Command::ImageSource(image.clone(), offset, source, mode))
            || !self.active()
        {
            return;
        }
        if let Err(e) = self.emit_source(image, offset, source, mode) {
            self.fail(e);
        }
    }
    fn emit_source(
        &mut self,
        image: &ImageView,
        offset: Point,
        source: Option<Rect>,
        mode: Interpolation,
    ) -> Result<()> {
        let (local, bounds) = image.local(self)?;
        let requested = source.unwrap_or(bounds);
        if !offset.into_iter().chain(requested).all(f32::is_finite) {
            return Err(Error::INVALID_ARGUMENT);
        }
        let cropped = intersect(requested, bounds);
        if empty(cropped) || empty(self.clip) {
            return Ok(());
        }
        let position = Matrix::translation([offset[0] - requested[0], offset[1] - requested[1]]);
        let world = local.then(position).then(self.transform());
        let Some(inverse) = world.inverse() else {
            return Ok(());
        };
        let rect = local
            .inverse()
            .ok_or(Error::INVALID_ARGUMENT)?
            .bounds(cropped);
        let visible = intersect(rect, inverse.bounds(self.clip));
        if empty(visible) {
            return Ok(());
        }
        let radius = if mode == Interpolation::Linear {
            0.5
        } else {
            0.
        };
        let [l, t, r, b] = visible;
        let sample = intersect(rect, [l - radius, t - radius, r + radius, b + radius]);
        let [l, t, r, b] = sample;
        let pixels = [
            l.floor() as u32,
            t.floor() as u32,
            r.ceil() as u32,
            b.ceil() as u32,
        ];
        let Some(area) = intersection(pixels, image.source.0.info.bounds()) else {
            return Ok(());
        };
        let tiles = image.source.samples(area, mode)?;
        let video = if let Origin::Dxgi {
            properties,
            chroma: Some(planes),
        } = &image.source.0.origin
        {
            Some((properties, planes))
        } else {
            None
        };
        let inputs = tiles.iter().map(|(_, tile)| &tile.bitmap).chain(
            video
                .into_iter()
                .flat_map(|(_, planes)| std::iter::once(&planes.cb).chain(&planes.cr)),
        );
        for bitmap in inputs.clone() {
            self.validate_source(bitmap)?;
        }
        for bitmap in inputs {
            self.retain_bitmap(bitmap)?;
        }
        let split = tiles.len() > 1;
        for (owner, tile) in tiles {
            let bitmap = &tile.bitmap;
            let mut ink = Ink {
                source: Some(bitmap.image().clone()),
                coords: std::array::from_fn(|i| rect[i] - tile.area[i % 2] as f32),
                color: [1.; 4],
                mode: mode.paint(bitmap.alpha_mode()),
            };
            if split {
                // Keep one outer coverage rectangle and give every internal
                // seam a single half-open owner, even under affine transforms.
                ink.mode |= crate::graphics::overlay::SPLIT_IMAGE;
                ink.color = intersect(rect, owner.map(|v| v as f32));
            }
            if let Some(mut quad) = self.projection().pack(rect, [0.; 2], world, &ink) {
                if split {
                    let [l, t, r, b] = world.bounds(ink.color);
                    let [x, y] = self.projection().origin;
                    quad.bounds = intersect(
                        quad.bounds,
                        [l - x - 1., t - y - 1., r - x + 1., b - y + 1.],
                    );
                    if empty(quad.bounds) {
                        continue;
                    }
                }
                if let Some((properties, planes)) = video {
                    quad.color = [
                        properties.color_space as f32,
                        u32::from(properties.low_quality_primary_conversion) as f32,
                        u32::from(planes.cr.is_some()) as f32,
                        0.,
                    ];
                    self.append_planes(
                        &[quad],
                        ink.source,
                        None,
                        Some(planes.images()),
                        self.state.blend,
                    );
                } else {
                    self.append_instances(&[quad], ink.source, None, self.state.blend);
                }
            }
        }
        Ok(())
    }
}

impl ImageSource {
    // Nearest samples can always use the original tile. Linear filtering
    // needs neighboring texels when the viewport spans disjoint textures.
    fn samples(&self, area: Area, mode: Interpolation) -> Result<Samples> {
        self.0.populate(area)?;
        let mut cache = self.0.active()?;
        let visible = cache
            .tiles
            .iter()
            .filter(|tile| intersection(tile.area, area).is_some());
        let mut tiles: Vec<_> = visible.map(|tile| (tile.area, tile.clone())).collect();
        if tiles.len() < 2 || mode == Interpolation::Nearest {
            return Ok(tiles);
        }
        if let Some((bounds, prepared)) = &cache.filtered
            && *bounds == area
        {
            return Ok(prepared.clone());
        }
        let size = self
            .device()
            .maximum_bitmap_size()
            .checked_sub(2)
            .filter(|&n| n != 0)
            .ok_or(Error::UNSUPPORTED)?;
        tiles.clear();
        let [l, t, r, b] = area;
        let mut bytes = 0u64;
        for y in (t..b).step_by(size as usize) {
            for x in (l..r).step_by(size as usize) {
                let u = x.saturating_add(size).min(r);
                let v = y.saturating_add(size).min(b);
                let padded = [
                    x.saturating_sub(1).max(l),
                    y.saturating_sub(1).max(t),
                    u.saturating_add(1).min(r),
                    v.saturating_add(1).min(b),
                ];
                let joined = self.0.allocate(padded)?;
                bytes +=
                    u64::from(joined.bitmap.image().pitch()) * u64::from(padded[3] - padded[1]);
                if bytes > self.device().maximum_texture_memory() || tiles.len() >= MAX_TILES {
                    return Err(Error::OUT_OF_MEMORY);
                }
                for tile in &cache.tiles {
                    if let Some(rect) = intersection(tile.area, padded) {
                        tile.copy_into(&joined, rect)?;
                    }
                }
                tiles.push(([x, y, u, v], joined));
            }
        }
        cache.filtered = Some((area, tiles.clone()));
        Ok(tiles)
    }
}
