//! Glyph-image handles keep the immutable font snapshot and exact byte range.
use super::*;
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

impl FontFace {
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
        // Preserve opaque compressed strike bytes even when the format has no
        // browser raster path. Only project formats the caller requested.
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
                .min_by_key(|(size, _, _)| size.abs_diff(ppem));
            if let Some((size, data, format)) = strike {
                return image(
                    format,
                    size,
                    [0; 2],
                    [
                        data.origin_offset_x() as f32,
                        -(data.origin_offset_y() as f32),
                    ],
                    data.data(),
                );
            }
        }
        Err(Error::NO_COLOR)
    }
}
impl GlyphImage {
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
                let mut out = Vec::with_capacity(count * 4);
                for pixel in pixels.chunks_exact(info.color_type.samples()) {
                    let [r, g, b, a] = match *pixel {
                        [v] => [v, v, v, 255],
                        [v, a] => [v, v, v, a],
                        [r, g, b] => [r, g, b, 255],
                        [r, g, b, a] => [r, g, b, a],
                        _ => return Err(Error::FILE_FORMAT),
                    };
                    out.extend([r, g, b].map(|v| ((v as u16 * a as u16 + 127) / 255) as u8));
                    out.push(a);
                }
                Ok(out)
            }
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
