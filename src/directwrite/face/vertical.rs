//! Nominal vertical forms are one-to-one substitutions from the 'vert'
//! feature. Script-dependent contextual shaping stays in the text analyzer.
use super::*;
use read_fonts::{
    ReadError,
    tables::{
        gsub::{SingleSubst, SubstitutionSubtables},
        layout::{CoverageTable, SelectedFeatureVariations},
    },
    types::GlyphId,
};

fn coverage<'a>(table: &SingleSubst<'a>) -> Result<CoverageTable<'a>> {
    use SingleSubst::*;
    Ok(match table {
        Format1(t) => t.coverage()?,
        Format2(t) => t.coverage()?,
        Format3(t) => t.coverage()?,
        Format4(t) => t.coverage()?,
    })
}
fn substitute(table: &SingleSubst<'_>, glyph: u16, index: usize) -> Result<u16> {
    use SingleSubst::*;
    let id = match table {
        Format1(t) => return Ok(glyph.wrapping_add_signed(t.delta_glyph_id())),
        Format2(t) => t
            .substitute_glyph_ids()
            .get(index)
            .ok_or(Error::FILE_FORMAT)?
            .get()
            .to_u32(),
        Format3(t) => (i32::from(glyph) + t.delta_glyph_id().to_i32()) as u32 & 0xffffff,
        Format4(t) => t
            .substitute_glyph_ids()
            .get(index)
            .ok_or(Error::FILE_FORMAT)?
            .get()
            .to_u32(),
    };
    id.try_into().map_err(|_| Error::FILE_FORMAT)
}

impl FontFace {
    fn vertical_map(&self) -> Result<Option<&[u16]>> {
        self.0
            .vertical
            .get_or_init(|| self.read_vertical_map())
            .as_ref()
            .map(|v| v.as_deref())
            .map_err(|e| *e)
    }

    fn read_vertical_map(&self) -> Result<Option<Vec<u16>>> {
        let font = self.font_ref();
        let gsub = match font.gsub() {
            Ok(t) => t,
            Err(ReadError::TableIsMissing(_)) => return Ok(None),
            Err(e) => return Err(e.into()),
        };
        let features = gsub.feature_list()?;
        let vert = Tag::new(b"vert");
        let mut selected = features
            .feature_records()
            .iter()
            .enumerate()
            .filter(|(_, r)| r.feature_tag() == vert)
            .peekable();
        if selected.peek().is_none() {
            return Ok(None);
        }
        let alternate = if let Some(index) =
            SelectedFeatureVariations::new(&font, self.shaper().normalized_coords()).gsub
        {
            let vars = gsub.feature_variations().ok_or(Error::FILE_FORMAT)??;
            vars.feature_variation_records()[index as usize]
                .feature_table_substitution(vars.offset_data())
                .transpose()?
        } else {
            None
        };
        let mut indices = Vec::new();
        for (index, record) in selected {
            let alt = alternate.as_ref().and_then(|t| {
                let records = t.substitutions();
                let i = records
                    .binary_search_by_key(&index, |r| r.feature_index() as usize)
                    .ok()?;
                Some(records[i].alternate_feature_with_tag(t.offset_data(), vert))
            });
            let feature = alt.unwrap_or_else(|| record.feature(features.offset_data()))?;
            let entries = feature.lookup_list_indices();
            if indices.len() + entries.len() > 65536 {
                return Err(Error::FILE_FORMAT);
            }
            indices.extend(entries.iter().map(|v| v.get()));
        }
        indices.sort_unstable();
        indices.dedup();
        let lookups = gsub.lookup_list()?;
        let count = self.metrics().glyph_count;
        let mut map: Vec<_> = (0..count).map(|g| g as u16).collect();
        let mut previous = vec![0; map.len()];
        let mut work = 8usize * 1024 * 1024;
        for i in indices {
            let SubstitutionSubtables::Single(tables) =
                lookups.lookups().get(i as usize)?.subtables()?
            else {
                continue;
            };
            work = work
                .checked_sub(map.len() * tables.len().max(1))
                .ok_or(Error::OUT_OF_MEMORY)?;
            previous.copy_from_slice(&map);
            // The first matching subtable wins, and no lookup recurses into
            // its own substituted glyphs.
            for i in (0..tables.len()).rev() {
                let table = tables.get(i)?;
                let coverage = coverage(&table)?;
                for (&glyph, dst) in previous.iter().zip(&mut map) {
                    if let Some(index) = coverage.get(GlyphId::new(glyph.into())) {
                        let id = substitute(&table, glyph, index as usize)?;
                        if u32::from(id) >= count {
                            return Err(Error::FILE_FORMAT);
                        }
                        *dst = id;
                    }
                }
            }
        }
        Ok(Some(map))
    }
    pub fn has_vertical_glyph_variants(&self) -> bool {
        matches!(self.vertical_map(), Ok(Some(_)))
    }
    pub fn vertical_glyph_variants(&self, ids: &[u16], out: &mut [u16]) -> Result<()> {
        self.validate_glyphs(ids, out.len())?;
        let map = self.vertical_map()?;
        for (&glyph, dst) in ids.iter().zip(out) {
            *dst = map.map_or(glyph, |m| m[glyph as usize]);
        }
        Ok(())
    }
}
