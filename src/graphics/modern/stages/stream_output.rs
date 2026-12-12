use super::{LinkError, Result, modern};
#[derive(Clone, Copy)]
pub struct StreamOutputElement<'a> {
    pub semantic: Option<&'a str>,
    pub semantic_index: u32,
    pub first_component: u8,
    pub components: u8,
    pub output_slot: u8,
}

pub(crate) fn layout<'a>(
    stage: &modern::GeometryStage,
    elements: impl IntoIterator<Item = (u8, StreamOutputElement<'a>)>,
    strides: &[u32],
    rasterized_stream: Option<u8>,
) -> Result<modern::StreamOutputLayout> {
    if rasterized_stream.is_some_and(|stream| stage.stream_outputs(stream).is_none())
        || strides.len() > 4
        || strides
            .iter()
            .any(|stride| *stride > 2048 || !stride.is_multiple_of(4))
    {
        return Err(LinkError::Signature);
    }
    let mut offsets = [0; 4];
    let mut written = [[0u8; 32]; 4];
    let mut slots: [Option<modern::StreamOutputSlot>; 4] = Default::default();
    let mut totals = [0; 4];
    for (stream, element) in elements {
        let signature = stage.stream_outputs(stream).ok_or(LinkError::Signature)?;
        let slot = element.output_slot as usize;
        let components = u32::from(element.components);
        let start = u32::from(element.first_component);
        if slot >= 4
            || !strides.is_empty() && slot >= strides.len()
            || components == 0
            || start + components > 4
        {
            return Err(LinkError::Signature);
        }
        let offset = offsets[slot];
        offsets[slot] += components * 4;
        totals[usize::from(stream)] += components;
        if offsets[slot] > strides.get(slot).copied().unwrap_or(512).min(512)
            || totals[usize::from(stream)] > 128
        {
            return Err(LinkError::Signature);
        }
        let slot = slots[slot].get_or_insert_with(|| modern::StreamOutputSlot {
            stream,
            stride: strides.get(slot).copied().unwrap_or_default(),
            components: Vec::new(),
        });
        if slot.stream != stream {
            return Err(LinkError::Signature);
        }
        if let Some(semantic) = element.semantic {
            let output = signature
                .iter()
                .find(|output| {
                    output.semantic_index == element.semantic_index
                        && output.semantic.eq_ignore_ascii_case(semantic)
                        && start + components <= output.mask.count_ones()
                })
                .ok_or(LinkError::Signature)?;
            let start = output.mask.trailing_zeros() + start;
            let mask = ((1 << components) - 1) << start;
            if mask & !u32::from(output.mask) != 0 {
                return Err(LinkError::Signature);
            }
            let previous = &mut written[usize::from(stream)][output.location as usize];
            if u32::from(*previous) & mask != 0 {
                return Err(LinkError::Signature);
            }
            *previous |= mask as u8;
            slot.components.extend(
                (0..components)
                    .map(|index| [output.location * 4 + start + index, offset / 4 + index]),
            );
        }
    }
    if slots.iter().all(Option::is_none) && stage.shader().is_none() {
        return Err(LinkError::Signature);
    }
    if strides.is_empty() {
        for (slot, offset) in slots.iter_mut().zip(offsets) {
            if let Some(slot) = slot {
                slot.stride = offset;
            }
        }
    }
    Ok(modern::StreamOutputLayout {
        slots,
        rasterized_stream,
    })
}
