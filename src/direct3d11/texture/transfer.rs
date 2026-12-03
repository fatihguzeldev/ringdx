use super::{
    ColorFamily, Error, FeatureLevel, ImmediateContext, Result, ShaderResourceView, Texture2D,
    TextureBind, TextureUsage, image_error,
};
use crate::graphics::{Image, PixelFormat, Rect, Renderer, compressed, modern::TextureMutation};

impl ImmediateContext {
    pub fn generate_mips(
        &self,
        renderer: &mut impl Renderer,
        view: &ShaderResourceView,
    ) -> Result<()> {
        self.0.dxgi_device().check_renderer(renderer)?;
        if !self.0.same_object(&view.0) {
            return Err(Error::INVALID_ARGUMENT);
        }
        let Some(resource) = view.1.allocation() else {
            return Ok(());
        };
        if !resource.desc.bind.contains(TextureBind::RENDER_TARGET)
            || resource.guest_generate_mips == Some(false)
        {
            return Ok(());
        }
        if view.mip_levels() == 1 {
            return Ok(());
        }
        let format = view.1.levels()[0].format();
        if matches!(format, PixelFormat::Typed(_))
            && self.0.2.formats.texture_roles(format)
                & crate::direct3d11::queries::FORMAT_MIP_AUTOGEN
                == 0
        {
            return Ok(());
        }
        resource.check_keyed_access(self.0.context_state(), true)?;
        let predicate = self.active_predication()?;
        let mut generate = |source, adjacent, dest| {
            let result = if let Some(predicate) = &predicate {
                renderer.mutate_texture_predicated(
                    TextureMutation::GenerateMip {
                        source,
                        adjacent,
                        dest,
                    },
                    predicate,
                )
            } else {
                renderer.generate_mip(source, adjacent, dest)
            };
            result.map_err(|error| self.0.render_error(error))
        };
        let layer_count = view.1.array_size() as usize;
        let levels = view.1.levels();
        if view.dimension() == crate::graphics::modern::TextureDimension::D3 {
            let mut source_offset = 0;
            let mut source_depth = layer_count;
            for _ in 1..view.mip_levels() {
                let dest_offset = source_offset + source_depth;
                let dest_depth = (source_depth / 2).max(1);
                for slice in 0..dest_depth {
                    let z = (slice as f32 + 0.5) * source_depth as f32 / dest_depth as f32 - 0.5;
                    let lower = z.floor() as usize;
                    let upper = (lower + 1).min(source_depth - 1);
                    let adjacent = (lower != upper && z.fract() != 0.)
                        .then(|| (&levels[source_offset + upper], z.fract()));
                    generate(
                        &levels[source_offset + lower],
                        adjacent,
                        &levels[dest_offset + slice],
                    )?;
                }
                source_offset = dest_offset;
                source_depth = dest_depth;
            }
        } else {
            for (source, dest) in levels.iter().zip(levels.iter().skip(layer_count)) {
                generate(source, None, dest)?;
            }
        }
        Ok(())
    }

    pub fn copy_texture_2d(
        &self,
        renderer: &mut impl Renderer,
        dest: &Texture2D,
        source: &Texture2D,
    ) -> Result<()> {
        self.check_copy(renderer, dest, source)?;
        if dest.same_object(source)
            || source.sample_count() > 1 && dest.sample_pattern() != source.sample_pattern()
            || !compressed::integer_copy_pair(source.format(), dest.format())
                && dest.dimensions() != source.dimensions()
            || dest.desc().mip_levels != source.desc().mip_levels
            || dest.storage.levels().len() != source.storage.levels().len()
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        for (dst, src) in dest.storage.levels().iter().zip(source.storage.levels()) {
            validate_whole_copy(dst, src)?;
        }
        for (dst, src) in dest.storage.levels().iter().zip(source.storage.levels()) {
            self.copy_image(renderer, dst, src, src.bounds(), [0, 0])?;
        }
        Ok(())
    }

    pub fn copy_texture_region(
        &self,
        renderer: &mut impl Renderer,
        (dest, dest_mip, origin): (&Texture2D, u32, [u32; 2]),
        (source, source_mip, region): (&Texture2D, u32, Option<Rect>),
    ) -> Result<()> {
        self.copy_texture_region_at_layer(
            renderer,
            (dest, dest_mip, 0, origin),
            (source, source_mip, 0, region),
        )
    }

    pub fn copy_texture_region_at_layer(
        &self,
        renderer: &mut impl Renderer,
        dest: (&Texture2D, u32, u32, [u32; 2]),
        source: (&Texture2D, u32, u32, Option<Rect>),
    ) -> Result<()> {
        self.copy_texture_region_at_layer_impl(renderer, dest, source, false)
    }

    pub(in crate::direct3d11) fn copy_texture_region_at_layer_impl(
        &self,
        renderer: &mut impl Renderer,
        (dest, dest_mip, dest_layer, origin): (&Texture2D, u32, u32, [u32; 2]),
        (source, source_mip, source_layer, region): (&Texture2D, u32, u32, Option<Rect>),
        allow_overlap: bool,
    ) -> Result<()> {
        self.check_copy(renderer, dest, source)?;
        if let PixelFormat::Video(format) = source.format() {
            let (super::TextureStorage::Owned(dest), super::TextureStorage::Owned(source)) =
                (&dest.storage, &source.storage)
            else {
                return Err(Error::INVALID_ARGUMENT);
            };
            let source_bounds = Rect {
                left: 0,
                top: 0,
                right: (source.desc.width >> source_mip.min(31)).max(1),
                bottom: (source.desc.height >> source_mip.min(31)).max(1),
            };
            let region = region.unwrap_or(source_bounds);
            if source_mip >= source.desc.mip_levels
                || dest_mip >= dest.desc.mip_levels
                || source_layer >= source.layers
                || dest_layer >= dest.layers
                || region.right > source_bounds.right
                || region.bottom > source_bounds.bottom
            {
                return Err(Error::INVALID_ARGUMENT);
            }
            if region.left >= region.right || region.top >= region.bottom {
                return Ok(());
            }
            let mut copy = [None, None];
            for (index, operation) in copy.iter_mut().enumerate().take(format.plane_count()) {
                let plane = format.plane(index).unwrap();
                let [x, y] = origin;
                if !x.is_multiple_of(plane.horizontal_divisor)
                    || !y.is_multiple_of(plane.vertical_divisor)
                {
                    return Err(Error::INVALID_ARGUMENT);
                }
                let origin = [x / plane.horizontal_divisor, y / plane.vertical_divisor];
                let region = plane.rectangle(region).ok_or(Error::INVALID_ARGUMENT)?;
                let to = &dest
                    .video_plane_images(index, dest_mip, dest_layer..dest_layer + 1)
                    .unwrap()[0];
                let from = &source
                    .video_plane_images(index, source_mip, source_layer..source_layer + 1)
                    .unwrap()[0];
                validate_copy(to, from, region, origin, allow_overlap)?;
                *operation = Some((to, from, region, origin));
            }
            for (to, from, rect, origin) in copy.into_iter().flatten() {
                self.copy_image(renderer, to, from, rect, origin)?;
            }
            return Ok(());
        }
        if source.sample_count() > 1 && dest.sample_pattern() != source.sample_pattern() {
            return Err(Error::INVALID_ARGUMENT);
        }
        let source = source
            .storage
            .subresource(source_mip, source_layer)
            .ok_or(Error::INVALID_ARGUMENT)?;
        let dest = dest
            .storage
            .subresource(dest_mip, dest_layer)
            .ok_or(Error::INVALID_ARGUMENT)?;
        if (source.sample_count() != 1 || source.format().is_depth() || dest.format().is_depth())
            && region.is_some()
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        let region = region.unwrap_or_else(|| source.bounds());
        if region.left >= region.right || region.top >= region.bottom {
            return Ok(());
        }
        validate_copy(dest, source, region, origin, allow_overlap)?;
        self.copy_image(renderer, dest, source, region, origin)
    }

    pub fn resolve_texture_2d(
        &self,
        renderer: &mut impl Renderer,
        dest: (&Texture2D, u32, u32),
        source: (&Texture2D, u32, u32),
    ) -> Result<()> {
        self.resolve_texture_2d_format(renderer, dest, source, dest.0.format())
    }

    pub fn resolve_texture_2d_format(
        &self,
        renderer: &mut impl Renderer,
        (dest, dest_mip, dest_layer): (&Texture2D, u32, u32),
        (source, source_mip, source_layer): (&Texture2D, u32, u32),
        format: PixelFormat,
    ) -> Result<()> {
        self.check_copy(renderer, dest, source)?;
        if dest.desc().usage != TextureUsage::Default
            || dest.sample_count() != 1
            || source.sample_count() == 1
            || source.format().is_depth()
            || [source, dest].into_iter().any(|texture| {
                if texture.storage.color_family().is_some() {
                    !ColorFamily::copy_compatible(texture.format(), format)
                } else {
                    texture.format() != format
                }
            })
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        let source = source
            .storage
            .subresource(source_mip, source_layer)
            .ok_or(Error::INVALID_ARGUMENT)?;
        let dest = dest
            .storage
            .subresource(dest_mip, dest_layer)
            .ok_or(Error::INVALID_ARGUMENT)?;
        if source.bounds() != dest.bounds() || source.leased() || dest.leased() {
            return Err(Error::INVALID_ARGUMENT);
        }
        if self.0.2.formats.texture_roles(format)
            & crate::direct3d11::queries::FORMAT_MULTISAMPLE_RESOLVE
            == 0
        {
            return Err(Error::UNSUPPORTED);
        }
        let from = (source.format() != format)
            .then(|| source.reinterpret(format).map_err(image_error))
            .transpose()?;
        let to = (dest.format() != format)
            .then(|| dest.reinterpret(format).map_err(image_error))
            .transpose()?;
        let source = from.as_ref().unwrap_or(source);
        let dest = to.as_ref().unwrap_or(dest);
        if let Some(predicate) = self.active_predication()? {
            return renderer
                .mutate_texture_predicated(TextureMutation::Resolve { source, dest }, &predicate)
                .map_err(|error| self.0.render_error(error));
        }
        renderer
            .resolve_color(source, dest)
            .map_err(|error| self.0.render_error(error))
    }

    pub(super) fn copy_image(
        &self,
        renderer: &mut impl Renderer,
        dest: &Image,
        source: &Image,
        region: Rect,
        [x, y]: [u32; 2],
    ) -> Result<()> {
        let depth_color = source.format().depth_color_compatible(dest.format());
        let compressed_cast = compressed::integer_copy_pair(source.format(), dest.format());
        let alias = (source.sample_count() == 1
            && source.format() != dest.format()
            && !depth_color
            && !compressed_cast)
            .then(|| source.reinterpret(dest.format()).map_err(image_error))
            .transpose()?;
        let source = alias.as_ref().unwrap_or(source);
        let same_plane = source.id() == dest.id();
        if same_plane && [region.left, region.top] == [x, y] {
            return Ok(());
        }
        if let Some(predicate) = self.active_predication()? {
            return renderer
                .mutate_texture_predicated(
                    TextureMutation::Copy {
                        source,
                        region,
                        dest,
                        origin: [x, y],
                    },
                    &predicate,
                )
                .map_err(|error| self.0.render_error(error));
        }
        if (matches!(
            source.format(),
            PixelFormat::Compressed(_) | PixelFormat::PackedRgb(_) | PixelFormat::Typed(_)
        ) || depth_color)
            && !same_plane
            && source.cpu_is_current()
            && dest.cpu_is_current()
        {
            // CPU-current planes can copy native bytes without staging through the GPU.
            let to = if compressed_cast {
                compressed::integer_copy_dest(source, region, dest, [x, y]).map_err(image_error)?
            } else {
                copy_region(region, [x, y])
            };
            let src = source.region_layout(region).map_err(image_error)?;
            let dst = dest.region_layout(to).map_err(image_error)?;
            return source
                .try_read(|bytes| {
                    dest.write_region(to, |output| {
                        for row in 0..src.rows {
                            let from = src.offset + row * source.pitch() as usize;
                            let to = dst.offset + row * dest.pitch() as usize;
                            output[to..to + src.row_bytes]
                                .copy_from_slice(&bytes[from..from + src.row_bytes]);
                        }
                    })
                })
                .map_err(image_error)?
                .map_err(image_error);
        }
        renderer
            .copy_rect(source, region, dest, x, y)
            .map_err(|error| self.0.render_error(error))
    }

    fn check_copy(
        &self,
        renderer: &impl Renderer,
        dest: &Texture2D,
        source: &Texture2D,
    ) -> Result<()> {
        self.0.dxgi_device().check_renderer(renderer)?;
        if !self.0.same_object(&dest.device)
            || !self.0.same_object(&source.device)
            || dest.desc().usage == TextureUsage::Immutable
            || !dest.is_writable() && !matches!(dest.storage, super::TextureStorage::Owned(_))
            || !texture_formats_copy_compatible(
                self.0.feature_level(),
                source.format(),
                dest.format(),
            )
            || dest.is_one_dimensional() != source.is_one_dimensional()
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        if self
            .0
            .feature_level()
            .is_some_and(|level| level <= FeatureLevel::Level9_3)
            && matches!(dest.desc().usage, TextureUsage::Staging(_))
            && source.desc().bind == TextureBind::SHADER_RESOURCE
        {
            return Err(Error::UNSUPPORTED);
        }
        dest.check_keyed_access(true)?;
        source.check_keyed_access(false)?;
        Ok(())
    }
}

pub(super) fn texture_formats_copy_compatible(
    level: Option<FeatureLevel>,
    source: PixelFormat,
    dest: PixelFormat,
) -> bool {
    use crate::graphics::TypedFormat::{R32Sint, R32Uint, Rgb9E5Float};
    use PixelFormat::Typed;
    ColorFamily::copy_compatible(source, dest)
        || level.is_none_or(|level| level >= FeatureLevel::Level10_1)
            && (compressed::integer_copy_pair(source, dest)
                || matches!(
                    (source, dest),
                    (Typed(Rgb9E5Float), Typed(R32Uint | R32Sint))
                        | (Typed(R32Uint | R32Sint), Typed(Rgb9E5Float))
                ))
}

pub(super) fn validate_whole_copy(dest: &Image, source: &Image) -> Result<()> {
    if compressed::integer_copy_pair(source.format(), dest.format())
        && !compressed::whole_integer_copy_matches(source, dest)
    {
        return Err(Error::INVALID_ARGUMENT);
    }
    validate_copy(dest, source, source.bounds(), [0, 0], false)
}

pub(super) fn validate_copy(
    dest: &Image,
    source: &Image,
    region: Rect,
    [x, y]: [u32; 2],
    allow_overlap: bool,
) -> Result<()> {
    let compressed_cast = compressed::integer_copy_pair(source.format(), dest.format());
    if !allow_overlap && source.id() == dest.id()
        || source.sample_count() != dest.sample_count()
        || region.right > source.width()
        || region.bottom > source.height()
        || !compressed_cast
            && (x
                .checked_add(region.right - region.left)
                .is_none_or(|right| right > dest.width())
                || y.checked_add(region.bottom - region.top)
                    .is_none_or(|bottom| bottom > dest.height()))
        || (source.format().is_depth() || dest.format().is_depth() || source.sample_count() != 1)
            && (region != source.bounds() || region != dest.bounds() || x != 0 || y != 0)
    {
        return Err(Error::INVALID_ARGUMENT);
    }
    if compressed_cast {
        compressed::integer_copy_dest(source, region, dest, [x, y]).map_err(image_error)?;
    } else if matches!(
        source.format(),
        PixelFormat::Compressed(_) | PixelFormat::PackedRgb(_) | PixelFormat::Typed(_)
    ) {
        source.region_layout(region).map_err(image_error)?;
        dest.region_layout(copy_region(region, [x, y]))
            .map_err(image_error)?;
    }
    if source.leased() || dest.leased() {
        return Err(Error::INVALID_CALL);
    }
    Ok(())
}

fn copy_region(source: Rect, [left, top]: [u32; 2]) -> Rect {
    Rect {
        left,
        top,
        right: left + (source.right - source.left),
        bottom: top + (source.bottom - source.top),
    }
}
