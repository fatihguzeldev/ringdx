use super::{
    Buffer, BufferBind, Device, Error, ImmediateContext, Result, context::Bindings,
    resources::BufferStorage,
};
use crate::graphics::modern;
use std::rc::Rc;

pub const STREAM_OUTPUT_APPEND: u32 = u32::MAX;

pub(super) fn format_supported(dxgi: u32) -> bool {
    matches!(dxgi, 2..=4 | 6..=8 | 16..=18 | 41..=43)
}

#[derive(Clone, Copy)]
pub struct StreamOutputElement<'a> {
    pub semantic: Option<&'a str>,
    pub semantic_index: u32,
    pub first_component: u8,
    pub components: u8,
    pub output_slot: u8,
}

#[derive(Clone, Copy)]
pub struct StreamOutputTarget<'a> {
    pub buffer: &'a Buffer,
    pub offset: u32,
}

pub(super) type Targets = [Option<(Rc<BufferStorage>, u32)>; 4];

pub(super) fn layout<'a>(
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
        return Err(Error::INVALID_ARGUMENT);
    }
    let mut offsets = [0; 4];
    let mut written = [[0u8; 32]; 4];
    let mut slots: [Option<modern::StreamOutputSlot>; 4] = Default::default();
    let mut totals = [0; 4];
    for (stream, element) in elements {
        let signature = stage
            .stream_outputs(stream)
            .ok_or(Error::INVALID_ARGUMENT)?;
        let slot = element.output_slot as usize;
        let components = u32::from(element.components);
        let start = u32::from(element.first_component);
        if slot >= 4
            || !strides.is_empty() && slot >= strides.len()
            || components == 0
            || start + components > 4
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        let offset = offsets[slot];
        offsets[slot] += components * 4;
        totals[usize::from(stream)] += components;
        if offsets[slot] > strides.get(slot).copied().unwrap_or(512).min(512)
            || totals[usize::from(stream)] > 128
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        let slot = slots[slot].get_or_insert_with(|| modern::StreamOutputSlot {
            stream,
            stride: strides.get(slot).copied().unwrap_or_default(),
            components: Vec::new(),
        });
        if slot.stream != stream {
            return Err(Error::INVALID_ARGUMENT);
        }
        if let Some(semantic) = element.semantic {
            let output = signature
                .iter()
                .find(|output| {
                    output.semantic_index == element.semantic_index
                        && output.semantic.eq_ignore_ascii_case(semantic)
                        && start + components <= output.mask.count_ones()
                })
                .ok_or(Error::INVALID_ARGUMENT)?;
            let start = output.mask.trailing_zeros() + start;
            let mask = ((1 << components) - 1) << start;
            if mask & !u32::from(output.mask) != 0 {
                return Err(Error::INVALID_ARGUMENT);
            }
            let previous = &mut written[usize::from(stream)][output.location as usize];
            if u32::from(*previous) & mask != 0 {
                return Err(Error::INVALID_ARGUMENT);
            }
            *previous |= mask as u8;
            slot.components.extend(
                (0..components)
                    .map(|index| [output.location * 4 + start + index, offset / 4 + index]),
            );
        }
    }
    if slots.iter().all(Option::is_none) && stage.shader().is_none() {
        return Err(Error::INVALID_ARGUMENT);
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

impl Device {
    pub(super) fn prepare_stream_output_targets(
        &self,
        requested: &[Option<StreamOutputTarget<'_>>],
    ) -> Result<Targets> {
        self.dxgi_device().check_live()?;
        if requested.len() > 4 {
            return Err(Error::INVALID_ARGUMENT);
        }
        let mut targets: Targets = Default::default();
        for (slot, target) in requested.iter().copied().enumerate() {
            let Some(target) = target else {
                continue;
            };
            if !self.same_object(&target.buffer.0)
                || !target
                    .buffer
                    .desc()
                    .bind
                    .contains(BufferBind::STREAM_OUTPUT)
                || (target.offset != STREAM_OUTPUT_APPEND
                    && (!target.offset.is_multiple_of(4)
                        || target.offset > target.buffer.desc().byte_width))
                || requested[..slot]
                    .iter()
                    .flatten()
                    .any(|other| other.buffer.same_object(target.buffer))
            {
                return Err(Error::INVALID_ARGUMENT);
            }
            if target.buffer.1.is_offered() {
                return Err(Error::INVALID_CALL);
            }
            targets[slot] = Some((target.buffer.1.clone(), target.offset));
        }
        Ok(targets)
    }
}

pub(super) fn cursor_contents(offset: u32) -> Rc<[u8]> {
    let mut cursor = [0; modern::STREAM_OUTPUT_CURSOR_BYTES as usize];
    cursor[..4].copy_from_slice(&offset.to_le_bytes());
    Rc::from(cursor)
}

pub(super) fn reset_offsets(targets: &Targets) {
    for (resource, offset) in targets.iter().flatten() {
        if *offset != STREAM_OUTPUT_APPEND {
            resource
                .stream_cursor
                .as_ref()
                .unwrap()
                .replace_cpu_contents(cursor_contents(*offset));
        }
    }
}

pub(super) fn bind_targets(bindings: &mut Bindings, targets: &Targets) {
    for (resource, _) in targets.iter().flatten() {
        bindings.unbind_input_buffer(resource);
        bindings.unbind_buffer_attachments(resource);
        bindings.compute.unbind_buffer(resource);
        bindings.om.unbind_buffer(resource);
    }
    bindings.stream_outputs =
        std::array::from_fn(|slot| targets[slot].as_ref().map(|(resource, _)| resource.clone()));
    bindings.discard_prepared();
}

impl ImmediateContext {
    pub fn set_stream_output_targets(
        &self,
        targets: &[Option<StreamOutputTarget<'_>>],
    ) -> Result<()> {
        let targets = self.0.prepare_stream_output_targets(targets)?;
        reset_offsets(&targets);
        bind_targets(&mut self.context_state().bindings.borrow_mut(), &targets);
        Ok(())
    }

    pub fn stream_output_targets(&self) -> [Option<Buffer>; 4] {
        let bindings = self.context_state().bindings.borrow();
        std::array::from_fn(|slot| {
            bindings.stream_outputs[slot]
                .as_ref()
                .map(|resource| Buffer(self.0.clone(), resource.clone()))
        })
    }
}
