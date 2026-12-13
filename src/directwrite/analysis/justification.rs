//! Justification is a line operation. Shaping identifies eligible clusters,
//! the line chooses widths, then a run inserts any necessary elongation glyphs.
use super::*;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[repr(u8)]
pub enum Class {
    #[default]
    None = 0,
    ArabicSpace = 1,
    Character = 2,
    Space = 4,
    Kashida = 8,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct Opportunity {
    pub expansion_min: f32,
    pub expansion_max: f32,
    pub compression_max: f32,
    pub expansion_priority: u8,
    pub compression_priority: u8,
    pub residual_expansion: bool,
    pub residual_compression: bool,
    pub leading: bool,
    pub trailing: bool,
}

impl Opportunity {
    pub fn offset(self, delta: f32) -> f32 {
        match (self.leading, self.trailing) {
            (true, true) => delta * 0.5,
            (true, false) => delta,
            _ => 0.,
        }
    }
    pub fn cluster(
        class: Class,
        script: ScriptProperties,
        em: f32,
        elongation: Option<Glyph>,
        last: bool,
    ) -> Self {
        let trailing = Self {
            trailing: true,
            ..Default::default()
        };
        match (class, elongation) {
            (Class::Space | Class::ArabicSpace, _) => Self {
                expansion_max: em * 0.5,
                compression_max: em * 0.2,
                expansion_priority: 1,
                compression_priority: 1,
                residual_expansion: true,
                residual_compression: true,
                ..trailing
            },
            (Class::Kashida, Some(extra)) if !last && script.cursive => {
                let min = extra.advance;
                Self {
                    expansion_min: min,
                    expansion_max: em.max(min),
                    expansion_priority: 2,
                    residual_expansion: true,
                    ..trailing
                }
            }
            (Class::Character, _) if !last && script.discrete => {
                let priority = if script.block { 1 } else { 3 };
                Self {
                    expansion_max: em * 0.125,
                    compression_max: em * 0.05,
                    expansion_priority: priority,
                    compression_priority: priority,
                    residual_expansion: script.block,
                    ..trailing
                }
            }
            _ => Self::default(),
        }
    }

    fn valid(self) -> bool {
        self.expansion_min >= 0.
            && self.expansion_min.is_finite()
            && self.expansion_max >= self.expansion_min
            && self.compression_max >= 0.
    }
}

impl TextAnalyzer {
    pub fn elongation(
        &self,
        face: Option<&FontFace>,
        script: Script,
        em_size: f32,
    ) -> Result<Option<Glyph>> {
        if !em_size.is_finite() || em_size <= 0. {
            return Err(Error::INVALID_ARGUMENT);
        }
        let Some(face) = face else { return Ok(None) };
        let Some(c) = Self::script_properties(script).justification else {
            return Ok(None);
        };
        if face.glyph_index(c) == 0 {
            return Ok(None);
        }
        let shaped = self.shape(
            face,
            c.encode_utf16(&mut [0; 2]),
            RunOptions {
                locale: "und",
                script,
                bidi_level: 1,
                em_size,
                typography: &Default::default(),
                measuring_mode: MeasuringMode::Natural,
            },
        )?;
        Ok(match shaped.run.glyphs.as_slice() {
            [g] if g.id != 0 && g.advance > 0. && g.advance.is_finite() => Some(*g),
            _ => None,
        })
    }
}

struct Slot {
    index: usize,
    priority: u8,
    capacity: f64,
}

// Sort once by priority and available width. Saturating the smallest limits
// first permits an equal share for the remaining entries in one linear pass.
pub fn distribute(target: f32, advances: &[f32], ops: &[Opportunity]) -> Result<Vec<f32>> {
    if !target.is_finite()
        || target < 0.
        || advances.len() != ops.len()
        || advances.iter().any(|v| !v.is_finite())
        || ops.iter().any(|o| !o.valid())
    {
        return Err(Error::INVALID_ARGUMENT);
    }
    let delta = f64::from(target) - advances.iter().map(|&v| f64::from(v)).sum::<f64>();
    let mut output = Vec::new();
    output
        .try_reserve_exact(advances.len())
        .map_err(|_| Error::OUT_OF_MEMORY)?;
    if delta == 0. {
        output.extend_from_slice(advances);
        return Ok(output);
    }
    let mut widths = Vec::new();
    widths
        .try_reserve_exact(advances.len())
        .map_err(|_| Error::OUT_OF_MEMORY)?;
    widths.extend(advances.iter().copied().map(f64::from));
    let mut last = None;
    let expand = delta > 0.;
    let mut remaining = delta.abs();
    let mut slots = Vec::new();
    slots
        .try_reserve_exact(ops.len())
        .map_err(|_| Error::OUT_OF_MEMORY)?;
    for residual in [false, true] {
        slots.clear();
        for (i, o) in ops.iter().enumerate() {
            if !(o.leading || o.trailing) {
                continue;
            }
            let priority = if expand {
                o.expansion_priority
            } else {
                o.compression_priority
            };
            let allowed = if expand {
                o.residual_expansion
            } else {
                o.residual_compression
            };
            if (residual && !allowed) || (!residual && priority == 0) {
                continue;
            }
            let capacity = match (expand, residual) {
                (true, false) => f64::from(o.expansion_max),
                (true, true) => f64::INFINITY,
                (false, false) => f64::from(o.compression_max).min(widths[i]),
                (false, true) => widths[i],
            };
            if capacity > 0. {
                slots.push(Slot {
                    index: i,
                    priority: if residual { 1 } else { priority },
                    capacity,
                })
            }
        }
        slots.sort_unstable_by_key(|s| (s.priority, s.index));
        for group in slots.chunk_by_mut(|a, b| a.priority == b.priority) {
            // A kashida has a non-zero minimum. Admit whole insertions in
            // logical order before distributing width among admitted slots.
            let mut count = 0;
            for i in 0..group.len() {
                let slot = &mut group[i];
                let j = slot.index;
                if expand {
                    let applied = widths[j] - f64::from(advances[j]);
                    let min = (f64::from(ops[j].expansion_min) - applied).max(0.);
                    if min > remaining {
                        continue;
                    }
                    widths[j] += min;
                    slot.capacity -= min;
                    remaining -= min;
                }
                if slot.capacity > 0. {
                    group.swap(i, count);
                    count += 1;
                }
            }
            let active = &mut group[..count];
            active.sort_unstable_by(|a, b| {
                a.capacity
                    .total_cmp(&b.capacity)
                    .then(a.index.cmp(&b.index))
            });
            for (i, slot) in active.iter().enumerate() {
                let amount = (remaining / (count - i) as f64).min(slot.capacity);
                widths[slot.index] += if expand { amount } else { -amount };
                if amount < slot.capacity {
                    last = Some(last.map_or(slot.index, |j: usize| j.max(slot.index)))
                }
                remaining -= amount;
            }
            if remaining <= 0. {
                break;
            }
        }
        if remaining <= 0. {
            break;
        }
    }
    output.extend(widths.into_iter().map(|v| v as f32));
    // Keep floating-point rounding error on the last eligible input slot,
    // never on a fixed glyph or the end of a different cluster.
    if let Some(i) = last
        && remaining == 0.
    {
        let correction = f64::from(target) - output.iter().map(|&v| f64::from(v)).sum::<f64>();
        let corrected = (f64::from(output[i]) + correction) as f32;
        if corrected >= 0. {
            output[i] = corrected;
        }
    }
    if output.iter().any(|v| !v.is_finite()) {
        return Err(Error::INVALID_ARGUMENT);
    }
    Ok(output)
}

// Elongation happens at the safe boundary following this glyph cluster.
// Subtract the inserted widths from the expanded advance to preserve the pen.
pub fn insert_count(class: Class, extension: Option<Glyph>, delta: f32) -> Result<u32> {
    if class != Class::Kashida {
        return Ok(0);
    }
    let Some(g) = extension else { return Ok(0) };
    let ratio = f64::from(delta) / f64::from(g.advance);
    if !ratio.is_finite() || ratio >= u32::MAX.into() {
        return Err(Error::INVALID_ARGUMENT);
    }
    Ok((ratio + 1e-6).floor() as u32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn allocation_obeys_priority_minimum_saturation_and_residual_edges() {
        let first = Opportunity {
            trailing: true,
            expansion_max: 1.,
            compression_max: 2.,
            expansion_priority: 1,
            compression_priority: 1,
            ..Default::default()
        };
        let second = Opportunity {
            expansion_max: 4.,
            ..first
        };
        let extra = Opportunity {
            expansion_min: 3.,
            expansion_max: 4.,
            expansion_priority: 2,
            compression_priority: 2,
            leading: true,
            ..first
        };
        let ops = [first, second, extra];
        let widths = [10.; 3];
        assert_eq!(distribute(30., &widths, &ops).unwrap(), widths);
        assert_eq!(distribute(34., &widths, &ops).unwrap(), [11., 13., 10.]);
        assert_eq!(distribute(37., &widths, &ops).unwrap(), [11., 14., 10.]);
        assert_eq!(distribute(39., &widths, &ops).unwrap(), [11., 14., 14.]);
        assert_eq!(distribute(25., &widths, &ops).unwrap(), [8., 8., 9.]);
        let residual = Opportunity {
            residual_expansion: true,
            residual_compression: true,
            ..second
        };
        assert_eq!(
            distribute(42., &widths, &[first, residual, extra]).unwrap(),
            [11., 17., 14.]
        );
        assert_eq!(
            distribute(22., &widths, &[first, residual, extra]).unwrap(),
            [8., 6., 8.]
        );
        assert_eq!(extra.offset(4.), 2.);
        assert_eq!(
            distribute(f32::NAN, &widths, &ops),
            Err(Error::INVALID_ARGUMENT)
        );
        assert_eq!(
            distribute(20., &widths, &ops[..1]),
            Err(Error::INVALID_ARGUMENT)
        );
    }

    #[test]
    fn natural_shaping_marks_only_safe_boundaries_and_preserves_combining_clusters() {
        let face = FontFace::from_bytes(font_test_data::AHEM, 0).unwrap();
        let analyzer = TextAnalyzer::default();
        let shape = |text: &str| {
            analyzer
                .shape(
                    &face,
                    &text.encode_utf16().collect::<Vec<_>>(),
                    RunOptions {
                        locale: "ar",
                        script: Script::Arabic,
                        bidi_level: 1,
                        em_size: 12.,
                        typography: &Default::default(),
                        measuring_mode: MeasuringMode::Natural,
                    },
                )
                .unwrap()
        };
        let joined = shape("بب");
        assert!(
            joined
                .properties
                .iter()
                .any(|g| g.justification == Class::Kashida)
        );
        let separated = shape("اب");
        assert!(
            !separated
                .properties
                .iter()
                .any(|g| g.justification == Class::Kashida)
        );
        assert!(
            analyzer
                .elongation(Some(&face), Script::Arabic, 12.)
                .unwrap()
                .is_none()
        );
        let glyph = Some(Glyph {
            id: 3,
            advance: 4.,
            ..Default::default()
        });
        assert_eq!(insert_count(Class::Kashida, glyph, 10.).unwrap(), 2);
        assert_eq!(insert_count(Class::Character, glyph, 10.).unwrap(), 0);
    }
}
