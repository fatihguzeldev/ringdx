//! The face pair API exposes only legacy 'kern' adjustments. The shaping
//! engine chooses between GPOS and legacy kerning independently.
use super::*;
use read_fonts::{
    ReadError,
    tables::kern::{Kern, Subtable, SubtableKind},
    types::GlyphId,
};

impl FontFace {
    fn pair_tables(&self) -> Result<impl Iterator<Item = Result<(bool, SubtableKind<'_>)>>> {
        let kern = match self.font_ref().kern() {
            Ok(Kern::Aat(t)) if t.n_tables() > u16::MAX as u32 => return Err(Error::FILE_FORMAT),
            Ok(kern) => Some(kern),
            Err(ReadError::TableIsMissing(_)) => None,
            Err(e) => return Err(e.into()),
        };
        Ok(kern
            .into_iter()
            .flat_map(|t| t.subtables())
            .filter_map(|table| {
                let table = match table {
                    Ok(t) => t,
                    Err(e) => return Some(Err(e.into())),
                };
                if table.is_vertical()
                    || table.is_cross_stream()
                    || table.is_variable()
                    || table.is_state_machine()
                {
                    return None;
                }
                let replace = match &table {
                    Subtable::Ot(t) if t.coverage() & 2 != 0 => return None, // minimum distances
                    Subtable::Ot(t) => t.coverage() & 8 != 0,
                    Subtable::Aat(_) => false,
                };
                match table.kind() {
                    Ok(SubtableKind::Format0(t)) if t.pairs().is_empty() => None,
                    Ok(sub) => Some(Ok((replace, sub))),
                    Err(ReadError::InvalidFormat(_)) => None,
                    Err(e) => Some(Err(e.into())),
                }
            }))
    }

    fn pair_count(&self) -> Result<usize> {
        *self.0.pair_tables.get_or_init(|| {
            self.pair_tables()?.try_fold(0usize, |n, table| {
                table?;
                Ok(n + 1)
            })
        })
    }

    pub fn has_kerning_pairs(&self) -> bool {
        matches!(self.pair_count(), Ok(1..))
    }

    pub fn kerning_pair_adjustments(&self, ids: &[u16], out: &mut [i32]) -> Result<()> {
        self.validate_glyphs(ids, out.len())?;
        let count = self.pair_count()?;
        if count.saturating_mul(ids.len()) > 8 * 1024 * 1024 {
            return Err(Error::OUT_OF_MEMORY);
        }
        let out = &mut out[..ids.len()];
        out.fill(0);
        if count == 0 || ids.len() < 2 {
            return Ok(());
        }
        for table in self.pair_tables()? {
            let (replace, table) = table?;
            for (pair, slot) in ids.windows(2).zip(&mut *out) {
                let left = GlyphId::new(pair[0].into());
                let right = GlyphId::new(pair[1].into());
                let value = match &table {
                    SubtableKind::Format0(t) => t.kerning(left, right),
                    SubtableKind::Format2(t) => t.kerning(left, right),
                    SubtableKind::Format3(t) => t.kerning(left, right),
                    SubtableKind::Format1(_) => None,
                };
                if let Some(v) = value {
                    *slot = if replace { v } else { *slot + v };
                }
            }
        }
        Ok(())
    }
}
