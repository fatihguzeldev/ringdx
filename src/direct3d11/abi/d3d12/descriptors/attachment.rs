//! RTV and DSV descriptors keep an unowned resource identity and a checked
//! mip/layer range. OM and clear commands resolve the range at recording time.
use super::*;

#[derive(Clone)]
pub(super) enum View {
    Texture(api::AttachmentRange),
    Buffer(api::BufferTargetRange),
}

pub(super) fn buffer_view(
    h: &impl Host,
    d: &api::Device,
    b: &api::Buffer,
    address: u64,
) -> Result<View> {
    use crate::graphics::TypedFormat;
    if address == 0 {
        return Err(Error::INVALID_ARGUMENT);
    }
    let raw = memory::read::<24>(h, address)?;
    // FirstElement is a UINT64, even for a 32-bit caller.
    if memory::at_u32(&raw, 4) != 1 || memory::at_u32(&raw, 12) != 0 {
        return Err(Error::INVALID_ARGUMENT);
    }
    let format = TypedFormat::buffer_format(memory::at_u32(&raw, 0)).ok_or(Error::UNSUPPORTED)?;
    let first = memory::at_u32(&raw, 8);
    let end = first
        .checked_add(memory::at_u32(&raw, 16))
        .ok_or(Error::INVALID_ARGUMENT)?;
    Ok(View::Buffer(d.buffer_target_range(
        b,
        format,
        first..end,
    )?))
}

pub(super) fn range(
    h: &impl Host,
    t: &api::Texture,
    address: u64,
    depth: bool,
) -> Result<api::AttachmentRange> {
    if address == 0 {
        if t.dxgi_format() != t.attachment_format() {
            return Err(Error::INVALID_ARGUMENT);
        }
        return Ok(t.attachment_range(0, 0, u32::MAX, 0)?);
    }
    let raw = memory::read::<24>(h, address)?;
    let word = |n: usize| memory::at_u32(&raw, n * 4);
    let format = word(0);
    if (if format == 0 { t.dxgi_format() } else { format }) != t.attachment_format() {
        return Err(Error::UNSUPPORTED);
    }
    let (dimension, start, flags) = if depth {
        if !matches!(word(1), 1..=6) {
            return Err(Error::INVALID_ARGUMENT);
        }
        (word(1) + 1, 3, word(2))
    } else {
        (word(1), 2, 0)
    };
    let shape = t.layout();
    let ms = t.sample_count() > 1;
    let (mip, layer, count) = match dimension {
        2 if shape.dimension == 2 && shape.layers == 1 => (word(start), 0, 1),
        3 if shape.dimension == 2 => (word(start), word(start + 1), word(start + 2)),
        4 if shape.dimension == 3
            && shape.layers == 1
            && !ms
            && (depth || word(start + 1) == 0) =>
        {
            (word(start), 0, 1)
        }
        5 if shape.dimension == 3 && !ms && (depth || word(start + 3) == 0) => {
            (word(start), word(start + 1), word(start + 2))
        }
        6 if ms && shape.layers == 1 => (0, 0, 1),
        7 if ms => (0, word(start), word(start + 1)),
        8 if shape.dimension == 4 => (word(start), word(start + 1), word(start + 2)),
        _ => return Err(Error::INVALID_ARGUMENT),
    };
    Ok(t.attachment_range(mip, layer, count, flags)?)
}
