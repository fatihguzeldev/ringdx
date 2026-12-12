//! A host resolves virtual GDI handles. A bitmap target is a scoped mutable
//! borrow of the DIB, so no guest byte addresses outlive the operation.
use super::{Error, FontFace, GlyphRun, RasterSettings, Result, TextureType};

pub trait GdiHost {
    fn font_from_dc(&self, _dc: u64) -> Result<FontFace> {
        Err(Error::NOT_IMPLEMENTED)
    }
    fn bitmap_from_dc(&mut self, _dc: u64) -> Result<BitmapRenderTarget<'_>> {
        Err(Error::NOT_IMPLEMENTED)
    }
}

pub struct BitmapRenderTarget<'a> {
    bytes: &'a mut [u8],
    pitch: usize,
    size: [i32; 2],
    bottom_up: bool,
}
impl<'a> BitmapRenderTarget<'a> {
    /// A 32-bit BGRX DIB. The fourth byte and row padding belong to GDI.
    pub fn new(bytes: &'a mut [u8], size: [i32; 2], pitch: usize, bottom_up: bool) -> Result<Self> {
        let [w, h] = size;
        if w < 0
            || h < 0
            || (w as usize).checked_mul(4).is_none_or(|n| n > pitch)
            || pitch
                .checked_mul(h as usize)
                .is_none_or(|n| n > bytes.len())
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        Ok(Self {
            bytes,
            pitch,
            size,
            bottom_up,
        })
    }
    pub fn size(&self) -> [i32; 2] {
        self.size
    }
    pub fn draw_glyph_run(
        &mut self,
        origin: [f32; 2],
        run: &GlyphRun,
        settings: RasterSettings,
        color_ref: u32,
    ) -> Result<[i32; 4]> {
        let analysis = run.analyze(origin, settings)?;
        let [l, t, r, b] = analysis.bounds();
        let [w, h] = self.size;
        let [l, t, r, b] = [l.max(0), t.max(0), r.min(w), b.min(h)];
        if l >= r || t >= b {
            return Ok([0; 4]);
        }
        let rect = [l, t, r, b];
        let alpha = analysis.render(rect)?;
        let channels = if settings.texture == TextureType::ClearType {
            3
        } else {
            1
        };
        let rgb = color_ref.to_le_bytes();
        for y in t..b {
            let row = if self.bottom_up { h - y - 1 } else { y } as usize;
            let begin = self.pitch * row + l as usize * 4;
            let count = (r - l) as usize;
            let dest = &mut self.bytes[begin..begin + 4 * count];
            let a = &alpha[(y - t) as usize * count * channels..];
            for (pixel, coverage) in dest.chunks_exact_mut(4).zip(a.chunks_exact(channels)) {
                for c in 0..3 {
                    let a = u32::from(coverage[c.min(channels - 1)]);
                    let v = u32::from(pixel[2 - c]) * (255 - a) + a * u32::from(rgb[c]);
                    pixel[2 - c] = ((v + 127) / 255) as u8;
                }
            }
        }
        Ok(rect)
    }
}
#[test]
fn dib_raster_clips_to_visible_colors_and_preserves_pitch_and_x() {
    use super::{Glyph, TextureType};
    let face = FontFace::from_bytes(font_test_data::VAZIRMATN_VAR, 0).unwrap();
    let id = face.glyph_index('A');
    let run = GlyphRun {
        face,
        em_size: 16.,
        bidi_level: 0,
        sideways: false,
        glyphs: vec![Glyph {
            id,
            ..Default::default()
        }],
    };
    let mut bytes = vec![33; 48 * 12];
    assert!(BitmapRenderTarget::new(&mut bytes, [12, 12], 45, false).is_err());
    let mut target = BitmapRenderTarget::new(&mut bytes, [10, 12], 48, true).unwrap();
    let rect = target
        .draw_glyph_run(
            [-1., 12.],
            &run,
            RasterSettings {
                texture: TextureType::Aliased,
                ..Default::default()
            },
            255,
        )
        .unwrap();
    assert_eq!(rect[0], 0);
    assert!(bytes.chunks_exact(4).any(|b| b == [0, 0, 255, 33]));
    assert!(bytes.chunks_exact(48).all(|row| row[40..] == [33; 8]));
}
