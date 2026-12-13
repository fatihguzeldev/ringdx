use super::*;
use d2::svg_pod::{Pod, PodType};

pub(super) fn property(
    host: &mut impl Host,
    doc: &Document,
    i: usize,
    set: bool,
    a: Arguments<'_>,
) -> Result<u64> {
    let name = fonts::name(host, a[0])?;
    let kind = PodType::for_property(&name, a.u32(1))?;
    let n = match kind {
        PodType::Color | PodType::ViewBox => 4,
        PodType::Matrix => 6,
        PodType::Aspect => 3,
        PodType::Length => 2,
        _ => 1,
    };
    if a.u32(3) != n * 4 {
        return Err(Error::INVALID_ARGUMENT);
    }
    let value = a[2];
    if set {
        let pod = match kind {
            PodType::Float => Pod::Float(floats::<1>(host, value)?[0]),
            PodType::Color => Pod::Color(floats(host, value)?),
            PodType::ViewBox => Pod::ViewBox(floats(host, value)?),
            PodType::Matrix => Pod::Matrix(d2::Matrix(floats(host, value)?)),
            PodType::Keyword(_) => Pod::Keyword(words::<1>(host, value)?[0]),
            PodType::Aspect => {
                let [defer, align, slice] = words(host, value)?;
                if slice > 1 {
                    return Err(Error::INVALID_ARGUMENT);
                }
                Pod::Aspect {
                    defer: defer != 0,
                    align,
                    slice: slice != 0,
                }
            }
            PodType::Length => {
                let [number, unit] = words(host, value)?;
                if unit > 1 {
                    return Err(Error::INVALID_ARGUMENT);
                }
                Pod::Length(f32::from_bits(number), unit != 0)
            }
        };
        doc.tree
            .borrow_mut()
            .set_presentation_attribute(i, &name, &kind.format(pod)?)?;
        Ok(0)
    } else {
        let tree = doc.tree.borrow();
        let text = tree
            .presentation_attribute(i, &name)
            .ok_or(Error::INVALID_ARGUMENT)?;
        match kind.parse(text)? {
            Pod::Float(n) => memory::bytes(host, value, &n.to_le_bytes()),
            Pod::Color(rgba) | Pod::ViewBox(rgba) => {
                memory::bytes(host, value, rgba.map(f32::to_le_bytes).as_flattened())
            }
            Pod::Keyword(code) => memory::bytes(host, value, &code.to_le_bytes()),
            Pod::Matrix(m) => memory::bytes(host, value, m.0.map(f32::to_le_bytes).as_flattened()),
            Pod::Aspect {
                defer,
                align,
                slice,
            } => memory::bytes(
                host,
                value,
                [defer as u32, align, slice as u32]
                    .map(u32::to_le_bytes)
                    .as_flattened(),
            ),
            Pod::Length(n, percent) => memory::bytes(
                host,
                value,
                [n.to_bits(), percent as u32]
                    .map(u32::to_le_bytes)
                    .as_flattened(),
            ),
        }
    }
}
