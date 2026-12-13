//! Read only strike dimensions at selection. The rendering consumer pays
//! for pixel decode after checking its own texture and allocation limits.
use super::{Error, GlyphImageFormat as Format, Result};
use std::io::Cursor;
use tiff::{
    ColorType,
    decoder::{Decoder, DecodingResult, Limits},
    tags::Tag,
};
use zune_jpeg::{
    JpegDecoder,
    zune_core::{bytestream::ZCursor, colorspace::ColorSpace, options::DecoderOptions},
};

fn jpeg(data: &[u8]) -> JpegDecoder<ZCursor<&[u8]>> {
    let options = DecoderOptions::default().jpeg_set_out_colorspace(ColorSpace::RGBA);
    JpegDecoder::new_with_options(ZCursor::new(data), options)
}

fn tiff(data: &[u8]) -> Result<Decoder<Cursor<&[u8]>>> {
    let mut limits = Limits::default();
    limits.decoding_buffer_size = 64 * 1024 * 1024;
    limits.intermediate_buffer_size = limits.decoding_buffer_size;
    let decoder = Decoder::new(Cursor::new(data)).map_err(|_| Error::FILE_FORMAT)?;
    Ok(decoder.with_limits(limits))
}

pub(super) fn dimensions(format: Format, data: &[u8]) -> Result<[u32; 2]> {
    match format {
        Format::Jpeg => {
            let mut d = jpeg(data);
            d.decode_headers().map_err(|_| Error::FILE_FORMAT)?;
            let (w, h) = d.dimensions().ok_or(Error::FILE_FORMAT)?;
            Ok([w as u32, h as u32])
        }
        Format::Tiff => {
            let (w, h) = tiff(data)?.dimensions().map_err(|_| Error::FILE_FORMAT)?;
            Ok([w, h])
        }
        _ => Err(Error::INVALID_ARGUMENT),
    }
}
pub(super) fn decode_jpeg(data: &[u8], count: usize) -> Result<Vec<u8>> {
    let mut decoder = jpeg(data);
    decoder.decode_headers().map_err(|_| Error::FILE_FORMAT)?;
    if decoder.output_buffer_size() != Some(count * 4) {
        return Err(Error::FILE_FORMAT);
    }
    decoder.decode().map_err(|_| Error::FILE_FORMAT)
}
pub(super) fn decode_tiff(data: &[u8], count: usize) -> Result<Vec<u8>> {
    let mut decoder = tiff(data)?;
    let color = decoder.colortype().map_err(|_| Error::FILE_FORMAT)?;
    if !matches!(
        color,
        ColorType::Gray(8 | 16)
            | ColorType::GrayA(8 | 16)
            | ColorType::RGB(8 | 16)
            | ColorType::RGBA(8 | 16)
    ) {
        return Err(Error::NOT_IMPLEMENTED);
    }
    let associated = decoder
        .find_tag_unsigned::<u16>(Tag::ExtraSamples)
        .map_err(|_| Error::FILE_FORMAT)?
        == Some(1);
    let pixels = match decoder.read_image().map_err(|_| Error::FILE_FORMAT)? {
        DecodingResult::U8(v) => v,
        DecodingResult::U16(v) => v
            .into_iter()
            .map(|s| ((s as u32 + 128) / 257) as u8)
            .collect(),
        _ => return Err(Error::FILE_FORMAT),
    };
    let channels = color.num_samples() as usize;
    if pixels.len() != count * channels {
        return Err(Error::FILE_FORMAT);
    }
    Ok(rgba(&pixels, channels, associated))
}

pub(super) fn rgba(pixels: &[u8], channels: usize, associated: bool) -> Vec<u8> {
    let mut out = Vec::with_capacity(pixels.len() / channels * 4);
    for pixel in pixels.chunks_exact(channels) {
        let [r, g, b, a] = match *pixel {
            [v] => [v, v, v, 255],
            [v, a] => [v, v, v, a],
            [r, g, b] => [r, g, b, 255],
            [r, g, b, a] => [r, g, b, a],
            _ => unreachable!(),
        };
        out.extend([r, g, b].map(|v| {
            if associated {
                v.min(a)
            } else {
                ((v as u16 * a as u16 + 127) / 255) as u8
            }
        }));
        out.push(a);
    }
    out
}

#[test]
fn jpeg_and_tiff_strikes_preserve_encoding_until_render_and_share_png_placement() {
    use super::FontFace;
    use tiff::encoder::{TiffEncoder, colortype::RGBA8};
    let mut output = Cursor::new(Vec::new());
    TiffEncoder::new(&mut output)
        .unwrap()
        .write_image::<RGBA8>(1, 1, &[255, 0, 0, 128])
        .unwrap();
    let jpeg = include_bytes!("../../../tests/support/red-1x1.jpg");
    let bytes = font_test_data::NOTO_HANDWRITING_SBIX;
    let png = FontFace::from_bytes(bytes, 0)
        .unwrap()
        .glyph_image(7, 80, 16)
        .unwrap();
    let offset = png.data_id() as usize;
    for (tag, format, data) in [
        (b"jpg ", Format::Jpeg, &jpeg[..]),
        (b"tiff", Format::Tiff, &output.get_ref()[..]),
    ] {
        let mut font = bytes.to_vec();
        font[offset - 4..offset].copy_from_slice(tag);
        assert!(data.len() <= png.bytes().len());
        font[offset..offset + data.len()].copy_from_slice(data);
        let face = FontFace::from_bytes(font, 0).unwrap();
        let image = face.glyph_image(7, 80, format as u32).unwrap();
        assert_eq!(image.size, [1, 1]);
        assert_eq!(image.offset, [4., 26.]);
        assert_eq!(&image.bytes()[..data.len()], data);
        let pixels = image.decode_premultiplied_rgba().unwrap();
        if format == Format::Tiff {
            assert_eq!(pixels, [128, 0, 0, 128]);
        } else {
            assert!(pixels[0] >= 253 && pixels[1] <= 2 && pixels[2] <= 2 && pixels[3] == 255);
        }
    }
}

#[test]
fn truncated_headers_and_oversize_strikes_fail_before_decoding_pixels() {
    use super::{FontFace, FontFile, GlyphImage, GlyphImageId};
    use tiff::encoder::{TiffEncoder, colortype::RGB8};
    let mut output = Cursor::new(Vec::new());
    TiffEncoder::new(&mut output)
        .unwrap()
        .write_image::<RGB8>(1, 1, &[0; 3])
        .unwrap();
    let mut jpeg = include_bytes!("../../../tests/support/red-1x1.jpg").to_vec();
    let sof = jpeg.windows(2).position(|b| b == [0xff, 0xc0]).unwrap();
    jpeg[sof + 5..sof + 9].copy_from_slice(&[32, 0, 32, 0]);
    let mut tiff = output.into_inner();
    let ifd = u32::from_ne_bytes(tiff[4..8].try_into().unwrap()) as usize;
    for entry in tiff[ifd + 2..].chunks_exact_mut(12) {
        let tag = u16::from_ne_bytes(entry[..2].try_into().unwrap());
        if tag == 256 || tag == 257 {
            entry[8..12].copy_from_slice(&8192u32.to_ne_bytes());
        }
    }
    let face = FontFace::from_bytes(font_test_data::AHEM, 0).unwrap();
    for (format, data) in [(Format::Jpeg, jpeg), (Format::Tiff, tiff)] {
        assert_eq!(dimensions(format, &data[..12]), Err(Error::FILE_FORMAT));
        let size = dimensions(format, &data).unwrap();
        assert_eq!(size, [8192, 8192]);
        let len = data.len();
        let image = GlyphImage {
            id: GlyphImageId {
                face: face.identity(),
                glyph: 7,
                format,
                ppem: 10,
            },
            offset: [0.; 2],
            size,
            data: FontFile::new(data, 0).fragment(0, len as u64).unwrap(),
        };
        assert_eq!(image.decode_premultiplied_rgba(), Err(Error::OUT_OF_MEMORY));
    }
}
