//! Immutable CPAL/COLR v0 snapshots. Store ranges into the shared layer table,
//! rather than expanding potentially overlapping base-glyph ranges.
use super::*;
use paint::{COLR_PAINT_TREE, FeatureLevel};
use read_fonts::TableProvider;
use std::ops::Range;

pub const FOREGROUND: u16 = u16::MAX;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ColorLayer {
    pub glyph: u16,
    /// FOREGROUND uses the caller's brush.
    pub palette_index: u16,
}

#[derive(Default)]
pub(super) struct Colors {
    pub(super) trees: std::cell::RefCell<super::paint::Cache>,
    entries: Vec<[f32; 4]>,
    starts: Vec<usize>,
    count: usize,
    bases: Vec<(u16, Range<usize>)>,
    layers: Vec<ColorLayer>,
    pub(super) formats: std::cell::OnceCell<u32>,
    has_images: bool,
}

impl Colors {
    pub fn read(face: &FontFace) -> Result<Self> {
        #[cfg(test)]
        crate::directwrite::cost::note(|counts| counts.palettes += 1);
        let mut result = Self::default();
        let font = face.font_ref();
        result.has_images = font.svg().is_ok() || font.sbix().is_ok() || font.cbdt().is_ok();
        let Ok(palette) = font.cpal() else {
            return Ok(result);
        };
        result.count = palette.num_palette_entries() as usize;
        let records = palette
            .color_records_array()
            .transpose()
            .map_err(|_| Error::FILE_FORMAT)?
            .unwrap_or_default();
        result.entries = records
            .iter()
            .map(|v| [v.red(), v.green(), v.blue(), v.alpha()].map(|x| x as f32 / 255.))
            .collect();
        for start in palette.color_record_indices() {
            let start = start.get() as usize;
            if start + result.count > result.entries.len() {
                return Err(Error::FILE_FORMAT);
            }
            result.starts.push(start);
        }
        let Ok(colr) = font.colr() else {
            return Ok(result);
        };
        result.has_images |= colr.base_glyph_list().is_some();
        let layers = colr
            .layer_records()
            .transpose()
            .map_err(|_| Error::FILE_FORMAT)?
            .unwrap_or_default();
        for layer in layers {
            let glyph = layer.glyph_id().to_u16();
            let palette_index = layer.palette_index();
            if u32::from(glyph) >= face.metrics().glyph_count
                || palette_index != FOREGROUND && palette_index as usize >= result.count
            {
                return Err(Error::FILE_FORMAT);
            }
            result.layers.push(ColorLayer {
                glyph,
                palette_index,
            });
        }
        let bases = colr
            .base_glyph_records()
            .transpose()
            .map_err(|_| Error::FILE_FORMAT)?
            .unwrap_or_default();
        for base in bases {
            let id = base.glyph_id().to_u16();
            let first = base.first_layer_index() as usize;
            let end = first + base.num_layers() as usize;
            if end > result.layers.len() || result.bases.last().is_some_and(|(prev, _)| *prev >= id)
            {
                return Err(Error::FILE_FORMAT);
            }
            result.bases.push((id, first..end));
        }
        Ok(result)
    }
}

impl FontFace {
    pub fn is_color_font(&self) -> bool {
        self.colors()
            .is_ok_and(|c| c.has_images || !c.bases.is_empty())
    }
    pub fn palette_count(&self) -> u32 {
        self.colors().map_or(0, |c| c.starts.len() as u32)
    }
    pub fn palette_entry_count(&self) -> u32 {
        self.colors().map_or(0, |c| c.count as u32)
    }
    pub fn palette_entries(&self, palette: u32, first: u32, count: u32) -> Result<&[[f32; 4]]> {
        let colors = self.colors()?;
        let start = *colors.starts.get(palette as usize).ok_or(Error::NO_COLOR)?;
        let end = first
            .checked_add(count)
            .filter(|&end| end as usize <= colors.count)
            .ok_or(Error::INVALID_ARGUMENT)?;
        Ok(&colors.entries[start + first as usize..start + end as usize])
    }
    pub fn color_layers(&self, glyph: u16) -> Result<&[ColorLayer]> {
        let colors = self.colors()?;
        let Ok(index) = colors.bases.binary_search_by_key(&glyph, |b| b.0) else {
            return Ok(&[]);
        };
        Ok(&colors.layers[colors.bases[index].1.clone()])
    }
}

#[derive(Clone, Debug)]
pub struct ColorGlyphRun {
    pub run: GlyphRun,
    pub baseline: [f32; 2],
    pub palette_index: u16,
    pub color: Option<[f32; 4]>,
    pub position: usize,
    pub image_format: u32,
}

impl GlyphRun {
    /// Enumerate visual layers in paint order. Monochrome glyphs in a mixed
    /// run keep their foreground paint, offsets and original baseline.
    pub fn color_runs(&self, origin: [f32; 2], palette: u32) -> Result<Vec<ColorGlyphRun>> {
        self.color_runs_with_formats(origin, palette, 1 | 2 | 4, MeasuringMode::Natural)
    }

    pub fn color_runs_with_formats(
        &self,
        origin: [f32; 2],
        palette: u32,
        formats: u32,
        mode: MeasuringMode,
    ) -> Result<Vec<ColorGlyphRun>> {
        self.color_runs_with_paint(origin, palette, formats, mode, FeatureLevel::None)
    }

    pub fn color_runs_with_paint(
        &self,
        origin: [f32; 2],
        palette: u32,
        formats: u32,
        mode: MeasuringMode,
        level: FeatureLevel,
    ) -> Result<Vec<ColorGlyphRun>> {
        if !(self.em_size.is_finite() && self.em_size > 0.)
            || !origin.iter().all(|x| x.is_finite())
            || self.glyphs.iter().any(|g| {
                !g.advance.is_finite()
                    || !g.offset.advance_offset.is_finite()
                    || !g.offset.ascender_offset.is_finite()
                    || u32::from(g.id) >= self.face.metrics().glyph_count
            })
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        let entries = if self.face.palette_count() == 0 && palette == 0 {
            &[][..]
        } else {
            self.face
                .palette_entries(palette, 0, self.face.palette_entry_count())?
        };
        // An outline-only request must not produce a color enumerator.
        let images = formats & 0xf8;
        let paint = formats & COLR_PAINT_TREE != 0 && level != FeatureLevel::None;
        if images == 0 && formats & 4 == 0 && !paint {
            return Err(Error::NO_COLOR);
        }
        let grid = mode.placement_scale()?;
        let mut baseline = origin;
        let mut runs = Vec::new();
        let mut found = false;
        for (position, &glyph) in self.glyphs.iter().enumerate() {
            let legacy = self.face.color_layers(glyph.id)?;
            // A paint run keeps its original glyph. Only the legacy COLR
            // enumerator expands it to one run per layer.
            let tree = paint
                && (!legacy.is_empty()
                    || level == FeatureLevel::ColrV1 && self.face.has_v1_paint(glyph.id));
            let layers = if !tree && formats & 4 != 0 {
                legacy
            } else {
                &[][..]
            };
            let image_format = if tree {
                COLR_PAINT_TREE
            } else if !layers.is_empty() {
                4
            } else if images != 0 {
                let available = images & self.face.glyph_formats(glyph.id, 0, u32::MAX)?;
                if available == 0 {
                    self.face.outline_format()
                } else {
                    1 << available.trailing_zeros()
                }
            } else {
                self.face.outline_format()
            };
            let plain = [ColorLayer {
                glyph: glyph.id,
                palette_index: FOREGROUND,
            }];
            found |= image_format >= 4;
            let layers = if layers.is_empty() {
                &plain[..]
            } else {
                layers
            };
            if layers.len() > 65536 - runs.len() {
                return Err(Error::OUT_OF_MEMORY);
            }
            let aligned = [analysis::align(baseline[0], grid)?, baseline[1]];
            for layer in layers {
                let color = if layer.palette_index == FOREGROUND {
                    None
                } else {
                    Some(entries[layer.palette_index as usize])
                };
                let run = GlyphRun {
                    face: self.face.clone(),
                    em_size: self.em_size,
                    bidi_level: self.bidi_level,
                    sideways: self.sideways,
                    glyphs: vec![Glyph {
                        id: layer.glyph,
                        ..glyph
                    }],
                };
                runs.push(ColorGlyphRun {
                    run,
                    baseline: aligned,
                    palette_index: layer.palette_index,
                    color,
                    position,
                    image_format,
                });
            }
            baseline[0] += if self.bidi_level & 1 == 0 {
                glyph.advance
            } else {
                -glyph.advance
            };
            if !baseline[0].is_finite() {
                return Err(Error::INVALID_ARGUMENT);
            }
        }
        if !found {
            return Err(Error::NO_COLOR);
        }
        Ok(runs)
    }
}

#[test]
fn colr_layers_preserve_foreground_palette_and_original_rtl_positions() {
    let face = FontFace::from_bytes(font_test_data::COLRV0V1, 0).unwrap();
    assert!(face.is_color_font());
    assert!(face.palette_count() > 0);
    assert!(face.palette_entry_count() > 0);
    assert_eq!(
        face.palette_entries(0, u32::MAX, 2),
        Err(Error::INVALID_ARGUMENT)
    );
    assert_eq!(
        face.palette_entries(face.palette_count(), 0, 1),
        Err(Error::NO_COLOR)
    );
    let layers = face.color_layers(168).unwrap();
    assert!(!layers.is_empty());
    let mut run = GlyphRun {
        face: face.clone(),
        em_size: 20.,
        bidi_level: 1,
        sideways: false,
        glyphs: vec![
            Glyph {
                id: 168,
                advance: 16.,
                ..Default::default()
            },
            Glyph::default(),
        ],
    };
    let colors = run.color_runs([20., 10.], 0).unwrap();
    assert_eq!(colors.len(), layers.len() + 1);
    for (c, layer) in colors.iter().zip(layers) {
        assert_eq!(c.baseline, [20., 10.]);
        assert_eq!(c.run.glyphs[0].id, layer.glyph);
        if let Some(color) = c.color {
            assert_eq!(
                color,
                face.palette_entries(0, c.palette_index as u32, 1).unwrap()[0]
            );
        }
    }
    assert_eq!(colors.last().unwrap().baseline, [4., 10.]);
    assert_eq!(colors.last().unwrap().color, None);
    run.glyphs.remove(0);
    assert_eq!(run.color_runs([0.; 2], 0).unwrap_err(), Error::NO_COLOR);
}

#[test]
fn paint_translation_respects_feature_level_and_keeps_unexpanded_base_glyphs() {
    let face = FontFace::from_bytes(font_test_data::COLRV0V1, 0).unwrap();
    assert_ne!(face.glyph_image_formats() & COLR_PAINT_TREE, 0);
    assert_eq!(
        face.glyph_formats(148, 0, u32::MAX).unwrap() & (COLR_PAINT_TREE | 4),
        COLR_PAINT_TREE
    );
    let run = GlyphRun {
        face,
        em_size: 16.,
        bidi_level: 0,
        sideways: false,
        glyphs: [148, 168]
            .map(|id| Glyph {
                id,
                advance: 11.,
                ..Default::default()
            })
            .into(),
    };
    let translate = |level| {
        run.color_runs_with_paint(
            [10., 7.],
            0,
            COLR_PAINT_TREE | 4,
            MeasuringMode::Natural,
            level,
        )
        .unwrap()
    };
    let both = translate(FeatureLevel::ColrV1);
    assert_eq!(both.len(), 2);
    assert!(both.iter().all(|r| r.image_format == COLR_PAINT_TREE));
    assert_eq!(both[0].run.glyphs[0].id, 148);
    assert_eq!(both[1].run.glyphs[0].id, 168);
    assert_eq!(both[1].baseline, [21., 7.]);
    let v0 = translate(FeatureLevel::ColrV0);
    assert_eq!(v0[0].image_format, run.face.outline_format());
    assert_eq!(v0[1].image_format, COLR_PAINT_TREE);
    let legacy = translate(FeatureLevel::None);
    assert!(legacy.len() > 2);
    assert_eq!(legacy[1].image_format, 4);
    assert_eq!(
        run.color_runs_with_formats([0.; 2], 0, COLR_PAINT_TREE, MeasuringMode::Natural)
            .unwrap_err(),
        Error::NO_COLOR
    );
}
