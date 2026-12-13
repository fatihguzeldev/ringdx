//! Glyph-image handles keep the immutable font snapshot and exact byte range.
use super::*;
mod compressed;
use read_fonts::{TableProvider, types::GlyphId};
use skrifa::{
    MetadataProvider,
    bitmap::{BitmapData, Origin},
    instance::Size,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u32)]
pub enum GlyphImageFormat {
    Svg = 8,
    Png = 16,
    Jpeg = 32,
    Tiff = 64,
    PremultipliedBgra = 128,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct GlyphImageId {
    pub face: u64,
    pub glyph: u16,
    pub format: GlyphImageFormat,
    pub ppem: u32,
}

pub struct GlyphImage {
    pub id: GlyphImageId,
    pub size: [u32; 2],
    /// Position of the top-left pixel relative to the horizontal baseline.
    pub offset: [f32; 2],
    data: FontFragment,
}

fn sbix_format(tag: [u8; 4]) -> u32 {
    match &tag {
        b"png " => GlyphImageFormat::Png as u32,
        b"jpg " => GlyphImageFormat::Jpeg as u32,
        b"tiff" => GlyphImageFormat::Tiff as u32,
        _ => 0,
    }
}

impl FontFace {
    pub(super) fn outline_format(&self) -> u32 {
        if self.format() == OutlineGlyphFormat::Glyf {
            1
        } else {
            2
        }
    }

    /// Inspect table directories and strike headers, never decompress pixels.
    pub fn glyph_image_formats(&self) -> u32 {
        let Ok(colors) = self.colors() else {
            return self.outline_format();
        };
        *colors.formats.get_or_init(|| {
            let font = self.font_ref();
            let mut formats = self.outline_format();
            if let Ok(table) = font.colr() {
                if table.num_base_glyph_records() != 0 {
                    formats |= 4;
                }
                if self.paint_feature_level(paint::COLR_PAINT_TREE) != paint::FeatureLevel::None {
                    formats |= paint::COLR_PAINT_TREE;
                }
            }
            if font.svg().is_ok() {
                formats |= 8;
            }
            if let Ok(sbix) = font.sbix() {
                // A malformed strike directory may reference the same offset
                // repeatedly. Bound the work to one traversal of the font.
                let count = self.metrics().glyph_count;
                let limit = self.bytes().len() / (4 * (count as usize + 1));
                for strike in sbix.strikes().iter().take(limit).flatten() {
                    for id in 0..count {
                        if let Ok(Some(data)) = strike.glyph_data(GlyphId::new(id)) {
                            formats |= sbix_format(data.graphic_type().to_be_bytes());
                        }
                    }
                }
            }
            if let Ok(cblc) = font.cblc() {
                for bitmap in cblc.bitmap_sizes() {
                    if bitmap.bit_depth() == 32 {
                        formats |= 16;
                    }
                }
            }
            formats
        })
    }

    pub fn glyph_formats(&self, glyph: u16, first: u32, last: u32) -> Result<u32> {
        if first > last {
            return Err(Error::INVALID_ARGUMENT);
        }
        if glyph as u32 >= self.metrics().glyph_count {
            return Ok(0);
        }
        let id = GlyphId::new(glyph.into());
        let font = self.font_ref();
        let mut formats = if font.outline_glyphs().get(id).is_some() {
            self.outline_format()
        } else {
            0
        };
        if !self.color_layers(glyph)?.is_empty() {
            formats |= 4 | paint::COLR_PAINT_TREE;
        } else if self.has_v1_paint(glyph) {
            formats |= paint::COLR_PAINT_TREE;
        }
        if font.svg().ok().and_then(|s| s.glyph_data(id)).is_some() {
            formats |= 8;
        }
        let range = first..=last;
        if let Ok(sbix) = font.sbix() {
            for strike in sbix.strikes().iter().flatten() {
                if range.contains(&u32::from(strike.ppem()))
                    && let Ok(Some(data)) = strike.glyph_data(id)
                {
                    formats |= sbix_format(data.graphic_type().to_be_bytes());
                }
            }
        } else {
            for strike in font.bitmap_strikes().iter() {
                if range.contains(&(strike.ppem() as u32))
                    && let Some(bitmap) = strike.get(id)
                {
                    formats |= match bitmap.data {
                        BitmapData::Png(_) => 16,
                        BitmapData::Bgra(_) => 128,
                        BitmapData::Mask(_) => 0,
                    };
                }
            }
        }
        Ok(formats)
    }

    pub fn glyph_image(&self, glyph: u16, ppem: u32, formats: u32) -> Result<GlyphImage> {
        if ppem == 0 || glyph as u32 >= self.metrics().glyph_count {
            return Err(Error::INVALID_ARGUMENT);
        }
        let font = self.font_ref();
        let id = GlyphId::new(glyph.into());
        let image = |format: GlyphImageFormat, ppem, size, offset, data: &[u8]| {
            if formats & format as u32 == 0 || data.is_empty() {
                return Err(Error::NO_COLOR);
            }
            let address = (data.as_ptr() as usize)
                .checked_sub(self.bytes().as_ptr() as usize)
                .ok_or(Error::FILE_FORMAT)?;
            Ok(GlyphImage {
                id: GlyphImageId {
                    face: self.identity(),
                    glyph,
                    format,
                    ppem,
                },
                size,
                offset,
                data: self.file().fragment(address as u64, data.len() as u64)?,
            })
        };
        use GlyphImageFormat as F;
        if formats & F::Svg as u32 != 0
            && let Some(data) = font.svg().ok().and_then(|s| s.glyph_data(id))
        {
            return image(F::Svg, ppem, [0; 2], [0.; 2], data);
        }
        if let Some(bitmap) = font
            .bitmap_strikes()
            .glyph_for_size(Size::new(ppem as f32), id)
        {
            let (format, data) = match bitmap.data {
                BitmapData::Bgra(bytes) => (F::PremultipliedBgra, bytes),
                BitmapData::Png(bytes) => (F::Png, bytes),
                BitmapData::Mask(_) => return Err(Error::NO_COLOR),
            };
            let scale = bitmap.ppem_y / self.metrics().units_per_em as f32;
            let bottom = if matches!(bitmap.placement_origin, Origin::BottomLeft) {
                bitmap.height as f32
            } else {
                0.
            };
            let offset = [
                bitmap.bearing_x * scale + bitmap.inner_bearing_x,
                -bitmap.bearing_y * scale - bitmap.inner_bearing_y - bottom,
            ];
            if bitmap.ppem_y == 0. || bitmap.width == 0 || bitmap.height == 0 {
                return Err(Error::FILE_FORMAT);
            }
            if formats & format as u32 != 0 {
                return image(
                    format,
                    bitmap.ppem_y as u32,
                    [bitmap.width, bitmap.height],
                    offset,
                    data,
                );
            }
        }
        if formats & (F::Jpeg as u32 | F::Tiff as u32) != 0
            && let Ok(sbix) = font.sbix()
        {
            let strike = sbix
                .strikes()
                .iter()
                .flatten()
                .filter_map(|s| {
                    let data = s.glyph_data(id).ok()??;
                    let format = match &data.graphic_type().to_be_bytes() {
                        b"jpg " => F::Jpeg,
                        b"tiff" => F::Tiff,
                        _ => return None,
                    };
                    (formats & format as u32 != 0).then_some((s.ppem() as u32, data, format))
                })
                .min_by_key(|(size, _, _)| (*size < ppem, size.abs_diff(ppem)));
            if let Some((size, data, format)) = strike {
                let dimensions = compressed::dimensions(format, data.data())?;
                if size == 0 || dimensions.contains(&0) {
                    return Err(Error::FILE_FORMAT);
                }
                let h = font.glyph_metrics(Size::unscaled(), self.location());
                let scale = size as f32 / self.metrics().units_per_em as f32;
                let left = h.left_side_bearing(id).unwrap_or_default() * scale;
                let bottom = h.bounds(id).unwrap_or_default().y_min * scale;
                return image(
                    format,
                    size,
                    dimensions,
                    [
                        left + data.origin_offset_x() as f32,
                        -bottom - data.origin_offset_y() as f32 - dimensions[1] as f32,
                    ],
                    data.data(),
                );
            }
        }
        Err(Error::NO_COLOR)
    }
}
impl GlyphImage {
    /// Each image is an immutable span in this face's file. SVG glyphs can
    /// share a document, so key on the actual payload instead of the glyph.
    pub fn data_id(&self) -> u32 {
        self.data.offset()
    }

    pub fn origins(&self, face: &FontFace) -> Result<[[i32; 2]; 4]> {
        if face.identity() != self.id.face {
            return Err(Error::INVALID_ARGUMENT);
        }
        let mut metric = DesignMetrics::default();
        face.glyph_metrics(
            &[self.id.glyph],
            MetricGrid::default(),
            std::slice::from_mut(&mut metric),
        )?;
        let scale = self.id.ppem as f32 / face.metrics().units_per_em as f32;
        let [x, y] = self.offset.map(|v| -v);
        let mid = x + 0.5 * metric.width as f32 * scale;
        let top = y - metric.origin_y as f32 * scale;
        Ok([
            [x, y],
            [x + metric.width as f32 * scale, y],
            [mid, top],
            [mid, top + metric.height as f32 * scale],
        ]
        .map(|p| p.map(|v| v.round() as i32)))
    }

    pub fn bytes(&self) -> &[u8] {
        self.data.as_ref()
    }
    pub fn decode_premultiplied_rgba(&self) -> Result<Vec<u8>> {
        let [width, height] = self.size;
        let count = (width as usize)
            .checked_mul(height as usize)
            .filter(|&n| n <= 16 * 1024 * 1024)
            .ok_or(Error::OUT_OF_MEMORY)?;
        match self.id.format {
            GlyphImageFormat::PremultipliedBgra => {
                if self.bytes().len() != count * 4 {
                    return Err(Error::FILE_FORMAT);
                }
                let mut data = self.bytes().to_vec();
                for p in data.chunks_exact_mut(4) {
                    p.swap(0, 2);
                }
                Ok(data)
            }
            GlyphImageFormat::Png => {
                let mut decoder = png::Decoder::new(std::io::Cursor::new(self.bytes()));
                decoder.set_ignore_text_chunk(true);
                decoder.set_ignore_iccp_chunk(true);
                decoder.set_transformations(png::Transformations::normalize_to_color8());
                let mut reader = decoder.read_info().map_err(|_| Error::FILE_FORMAT)?;
                if reader.info().size() != (width, height) {
                    return Err(Error::FILE_FORMAT);
                }
                let len = reader
                    .output_buffer_size()
                    .filter(|&len| len <= count * 4)
                    .ok_or(Error::OUT_OF_MEMORY)?;
                let mut pixels = vec![0; len];
                let info = reader
                    .next_frame(&mut pixels)
                    .map_err(|_| Error::FILE_FORMAT)?;
                if info.width != width || info.height != height {
                    return Err(Error::FILE_FORMAT);
                }
                Ok(compressed::rgba(&pixels, info.color_type.samples(), false))
            }
            GlyphImageFormat::Jpeg => compressed::decode_jpeg(self.bytes(), count),
            GlyphImageFormat::Tiff => compressed::decode_tiff(self.bytes(), count),
            _ => Err(Error::NOT_IMPLEMENTED),
        }
    }
}

#[test]
fn sbix_handle_pins_strike_bytes_and_decodes_only_the_requested_shape() {
    let face = FontFace::from_bytes(font_test_data::NOTO_HANDWRITING_SBIX, 0).unwrap();
    let image = face
        .glyph_image(7, 80, GlyphImageFormat::Png as u32)
        .unwrap();
    assert_ne!(face.glyph_image_formats() & 16, 0);
    assert_ne!(face.glyph_formats(7, 109, 109).unwrap() & 16, 0);
    assert_eq!(face.glyph_formats(7, 70, 100).unwrap() & 16, 0);
    assert_eq!(face.glyph_formats(u16::MAX, 0, 109).unwrap(), 0);
    assert_eq!(
        image.origins(&face).unwrap()[0],
        [-4, image.size[1] as i32 - 27]
    );
    drop(face);
    assert_eq!(image.id.ppem, 109);
    assert_eq!(image.offset, [4., 27. - image.size[1] as f32]);
    assert!(image.bytes().starts_with(b"\x89PNG"));
    let pixels = image.decode_premultiplied_rgba().unwrap();
    assert_eq!(pixels.len(), (image.size[0] * image.size[1] * 4) as usize);
    assert!(pixels.chunks_exact(4).any(|c| c[3] > 0));
    assert!(
        pixels
            .chunks_exact(4)
            .all(|c| c[..3].iter().all(|v| *v <= c[3]))
    );
}
