use super::*;
use dw::NumberSubstitution as Method;
use icu_properties::{CodePointMapData, props::GeneralCategory};
use std::sync::OnceLock;

// GetGlyphPlacements receives the original text and GetGlyphs' per-character
// properties, without a substitution object. Preserve substituted digits as
// bounded indices in DWRITE_SHAPING_TEXT_PROPERTIES' 13 engine-owned bits.
fn decimals() -> &'static [u16] {
    static VALUES: OnceLock<Vec<u16>> = OnceLock::new();
    VALUES.get_or_init(|| {
        CodePointMapData::<GeneralCategory>::new()
            .iter_ranges_for_value(GeneralCategory::DecimalNumber)
            .flatten()
            .take_while(|&c| c <= u32::from(u16::MAX))
            .map(|c| c as u16)
            .collect()
    })
}
fn european(unit: u16) -> bool {
    (48..=57).contains(&unit)
}

impl Process {
    pub(in super::super) fn create_substitution(
        &mut self,
        host: &mut impl Host,
        a: Arguments<'_>,
    ) -> Result<u64> {
        let method = a.u32(0);
        if method > 4 {
            return Err(Error::INVALID_ARGUMENT);
        }
        let locale = if a[1] == 0 && method == 2 {
            String::new()
        } else {
            fonts::name(host, a[1])?
        };
        if locale.is_empty() && method != 2 {
            return Err(Error::INVALID_ARGUMENT);
        }
        let choice = match method {
            0 => host
                .dwrite_digit_preferences(&locale, a.u32(2) != 0)?
                .unwrap_or_else(|| {
                    if matches!(
                        locale
                            .split(['-', '_'])
                            .next()
                            .unwrap_or("")
                            .to_ascii_lowercase()
                            .as_str(),
                        "ar" | "fa" | "ur"
                    ) {
                        Method::Contextual
                    } else {
                        Method::National
                    }
                }),
            1 => Method::Contextual,
            2 => Method::None,
            3 | 4 => Method::National,
            _ => unreachable!(),
        };
        if let Method::User(digits) = choice
            && digits.iter().any(|v| decimals().binary_search(v).is_err())
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        self.canvas_output(host, a[3], Canvas::Numbers(choice, locale))
    }
    pub(super) fn substitute_digits(
        &self,
        host: &impl Host,
        address: u64,
        text: &mut [u16],
        rtl: bool,
    ) -> Result<Vec<u16>> {
        let choice = self.canvas_value(host, address, I::WriteNumberSubstitution)?;
        let Canvas::Numbers(method, locale) = choice.as_ref() else {
            return Err(Error::INVALID_ARGUMENT);
        };
        let mut labels = text.to_vec();
        method.apply(text, locale, rtl)?;
        for (label, &unit) in labels.iter_mut().zip(text.iter()) {
            *label = if *label == unit {
                0
            } else {
                let i = decimals()
                    .binary_search(&unit)
                    .map_err(|_| Error::INVALID_ARGUMENT)?;
                if i >= 8191 {
                    return Err(Error::INVALID_ARGUMENT);
                }
                ((i + 1) as u16) << 3
            }
        }
        Ok(labels)
    }
}

pub(super) fn restore(host: &impl Host, address: u64, text: &mut [u16]) -> Result<()> {
    if !text.iter().copied().any(european) {
        return host.validate_read(address, text.len() * 2);
    }
    let props = layout::utf16(host, address, text.len() as u32)?;
    for (unit, index) in text.iter_mut().zip(props.into_iter().map(|p| p >> 3)) {
        if index != 0 {
            if !european(*unit) {
                return Err(Error::INVALID_ARGUMENT);
            }
            *unit = *decimals()
                .get(index as usize - 1)
                .ok_or(Error::INVALID_ARGUMENT)?;
        }
    }
    Ok(())
}
