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

pub use crate::graphics::modern::stages::StreamOutputElement;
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
    modern::stages::layout(stage, elements, strides, rasterized_stream)
        .map_err(|_| Error::INVALID_ARGUMENT)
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
