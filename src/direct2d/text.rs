//! Cache coverage independently of paint. Integer translations reuse masks.
//! A retired page stays alive through the last queued span that samples it.
use super::{brush::Ink, *};
mod color;
use crate::{
    directwrite::{self, Glyph, GlyphMask, GlyphRun, RasterSettings, TextureType},
    graphics::{Image, PixelFormat, TypedFormat},
};
use std::collections::HashMap;

const R8: PixelFormat = PixelFormat::Typed(TypedFormat::R8Unorm);

#[derive(Clone, Copy, Hash, PartialEq, Eq)]
struct Key {
    face: u64,
    id: u16,
    size: u32,
    transform: [u32; 6],
    aliased: bool,
}
#[derive(Clone)]
struct Entry {
    image: Image,
    source: Rect,
    offset: Point,
}

#[derive(Default)]
pub(super) struct Atlas {
    strikes: color::Strikes,
    page: Option<Image>,
    x: u32,
    y: u32,
    bottom: u32,
    cached: HashMap<Key, Option<Entry>>,
    misses: u64,
}

pub(super) fn upload_mask(
    image: &Image,
    [x, y]: [u32; 2],
    [w, h]: [u32; 2],
    alpha: &[u8],
) -> Result<()> {
    if (w as usize).checked_mul(h as usize) != Some(alpha.len()) {
        return Err(Error::INVALID_ARGUMENT);
    }
    let pitch = image.pitch() as usize;
    let offset = y as usize * pitch + x as usize;
    image.write_region(
        crate::graphics::Rect {
            left: x,
            top: y,
            right: x + w,
            bottom: y + h,
        },
        |data| {
            for (i, row) in alpha.chunks_exact(w as usize).enumerate() {
                data[offset + i * pitch..][..row.len()].copy_from_slice(row);
            }
        },
    )?;
    Ok(())
}

impl Atlas {
    fn put(&mut self, mask: GlyphMask, limit: u32) -> Result<Option<Entry>> {
        let (w, h) = (mask.width, mask.height);
        if w == 0 || h == 0 {
            return Ok(None);
        }
        if w > limit || h > limit {
            return Err(Error::UNSUPPORTED);
        }
        let side = 512.min(limit);
        if self.x + w > side {
            self.x = 0;
            self.y = self.bottom;
        }
        if self.page.is_none() || self.y + h > side || w > side {
            self.page = Some(Image::new(side.max(w), side.max(h), R8)?);
            self.x = 0;
            self.y = 0;
            self.bottom = 0;
            self.cached.clear();
        }
        let image = self.page.as_ref().unwrap();
        let (x, y) = (self.x, self.y);
        upload_mask(image, [x, y], [w, h], &mask.alpha)?;
        self.x += w;
        self.bottom = self.bottom.max(y + h);
        Ok(Some(Entry {
            image: image.clone(),
            source: [x, y, x + w, y + h].map(|n| n as f32),
            offset: [mask.left as f32, mask.top as f32],
        }))
    }
    fn glyph(
        &mut self,
        run: &GlyphRun,
        id: u16,
        transform: Matrix,
        aliased: bool,
        limit: u32,
    ) -> Result<Option<Entry>> {
        let key = Key {
            face: run.face.identity(),
            id,
            size: run.em_size.to_bits(),
            transform: transform.0.map(f32::to_bits),
            aliased,
        };
        if let Some(entry) = self.cached.get(&key) {
            return Ok(entry.clone());
        }
        let glyph = GlyphRun {
            face: run.face.clone(),
            em_size: run.em_size,
            bidi_level: 0,
            sideways: false,
            glyphs: vec![Glyph {
                id,
                ..Default::default()
            }],
        };
        let settings = RasterSettings {
            transform: transform.0,
            texture: if aliased {
                TextureType::Aliased
            } else {
                TextureType::Grayscale
            },
            ..Default::default()
        };
        let analysis = glyph.analyze([0.; 2], settings)?;
        let [l, t, r, b] = analysis.bounds();
        if l.abs_diff(r) > limit || t.abs_diff(b) > limit {
            return Err(Error::UNSUPPORTED);
        }
        let mask = analysis.mask()?;
        let entry = self.put(mask, limit)?;
        if self.cached.len() >= 8192 {
            self.cached.clear();
        }
        self.cached.insert(key, entry.clone());
        self.misses += 1;
        Ok(entry)
    }
}
impl RenderTarget {
    pub fn glyph_cache_misses(&self) -> u64 {
        self.glyphs.misses
    }
    pub fn draw_glyph_run(&mut self, [mut x, y]: Point, run: &GlyphRun, brush: &Brush) {
        if !self.active() {
            return;
        }
        if self.state.text_antialias == TextAntialias::ClearType
            && self.state.blend != PrimitiveBlend::SourceOver
        {
            return self.fail(Error::WRONG_STATE);
        }
        if run.sideways {
            return self.fail(Error::UNSUPPORTED);
        }
        let ink = match brush.ink(self.device()) {
            Ok(i) if i.source.is_none() => i,
            Ok(_) => return self.fail(Error::UNSUPPORTED),
            Err(e) => return self.fail(e),
        };
        let transform = self.transform();
        let rtl = run.bidi_level & 1 != 0;
        let limit = self.device().maximum_bitmap_size();
        for glyph in &run.glyphs {
            if rtl {
                x -= glyph.advance;
            }
            let delta = glyph.offset.advance_offset;
            let pos = transform.point([
                x + if rtl { -delta } else { delta },
                y - glyph.offset.ascender_offset,
            ]);
            if !rtl {
                x += glyph.advance;
            }
            if !pos.into_iter().all(f32::is_finite) {
                return self.fail(Error::INVALID_ARGUMENT);
            }
            let [px, py] = pos.map(f32::floor);
            let mut phase = transform;
            phase.0[4] = pos[0] - px;
            phase.0[5] = pos[1] - py;
            let glyph = self.glyphs.glyph(
                run,
                glyph.id,
                phase,
                self.state.text_antialias == TextAntialias::Aliased,
                limit,
            );
            let entry = match glyph {
                Ok(Some(e)) => e,
                Ok(None) => continue,
                Err(e) => return self.fail(e),
            };
            let [l, t, r, b] = entry.source;
            let left = px + entry.offset[0];
            let top = py + entry.offset[1];
            let bounds = [left, top, left + (r - l), top + (b - t)];
            let fill = Ink {
                color: ink.color,
                source: Some(entry.image),
                coords: entry.source,
                mode: 3,
            };
            self.emit(bounds, [0.; 2], Matrix::IDENTITY, fill, self.state.blend);
        }
    }
}

impl From<directwrite::Error> for Error {
    fn from(e: directwrite::Error) -> Self {
        Self(e.0)
    }
}
