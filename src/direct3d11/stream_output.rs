use super::{
    Buffer, BufferBind, Device, Error, ImmediateContext, Result, context::Bindings,
    resources::BufferStorage,
};
use crate::{graphics::modern, shaders::dxbc};
use std::rc::Rc;

pub const STREAM_OUTPUT_APPEND: u32 = u32::MAX;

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

pub(super) fn layout(
    signature: &[dxbc::Input],
    elements: &[StreamOutputElement<'_>],
    strides: &[u32],
    rasterized: bool,
) -> Result<modern::StreamOutputLayout> {
    if elements.is_empty()
        || elements.len() > 128
        || strides.is_empty()
        || strides.len() > 4
        || strides
            .iter()
            .any(|stride| *stride > 2048 || !stride.is_multiple_of(4))
    {
        return Err(Error::INVALID_ARGUMENT);
    }
    let mut offsets = [0; 4];
    let mut written = [0u8; 32];
    let mut slots: [Option<modern::StreamOutputSlot>; 4] = Default::default();
    let mut total = 0;
    for element in elements {
        let slot = element.output_slot as usize;
        let components = u32::from(element.components);
        let start = u32::from(element.first_component);
        if slot >= strides.len() || components == 0 || start + components > 4 {
            return Err(Error::INVALID_ARGUMENT);
        }
        let offset = offsets[slot];
        offsets[slot] += components * 4;
        total += components;
        if offsets[slot] > strides[slot].min(512) || total > 128 {
            return Err(Error::INVALID_ARGUMENT);
        }
        let slot = slots[slot].get_or_insert_with(|| modern::StreamOutputSlot {
            stride: strides[slot],
            components: Vec::new(),
        });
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
            let previous = &mut written[output.location as usize];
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
    Ok(modern::StreamOutputLayout { slots, rasterized })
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
            targets[slot] = Some((target.buffer.1.clone(), target.offset));
        }
        Ok(targets)
    }
}

pub(super) fn reset_offsets(targets: &Targets) {
    for (resource, offset) in targets.iter().flatten() {
        if *offset != STREAM_OUTPUT_APPEND {
            resource
                .stream_cursor
                .as_ref()
                .unwrap()
                .replace_cpu_contents(Rc::from(offset.to_le_bytes()));
        }
    }
}

pub(super) fn bind_targets(bindings: &mut Bindings, targets: &Targets) {
    for (resource, _) in targets.iter().flatten() {
        bindings.unbind_input_buffer(resource);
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
