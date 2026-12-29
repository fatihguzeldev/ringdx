use super::{
    Buffer, CommandList, Device, Error, HeapType, QueueType, ResourceState as S, Result,
    commands::Command, state::GroupStates,
};
use crate::graphics::{CountedIndirect, Renderer, modern::BufferMemory};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IndirectOperation {
    Dispatch,
    DispatchMesh,
    Draw,
    DrawIndexed,
}

impl IndirectOperation {
    fn width(self) -> u32 {
        match self {
            Self::Dispatch | Self::DispatchMesh => 12,
            Self::Draw => 16,
            Self::DrawIndexed => 20,
        }
    }

    fn supports(self, kind: QueueType) -> bool {
        match self {
            Self::Dispatch => matches!(kind, QueueType::Compute | QueueType::Direct),
            Self::Draw | Self::DrawIndexed | Self::DispatchMesh => {
                matches!(kind, QueueType::Direct | QueueType::Bundle)
            }
        }
    }
}

mod inputs;
use super::root;
pub(super) use inputs::{AddressTable, Projection};
use std::rc::Rc;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IndirectInput {
    Vertex(u32),
    Index,
}

impl IndirectInput {
    pub(super) fn slot(self) -> usize {
        match self {
            Self::Vertex(i) => i as usize,
            Self::Index => 32,
        }
    }
}

#[derive(Clone)]
pub struct CommandSignature {
    device: super::device::Owner,
    operation: IndirectOperation,
    inputs: Rc<[IndirectInput]>,
    pub(crate) layout: Option<Rc<root::Layout>>,
    stride: u32,
}

impl Device {
    pub fn create_command_signature(
        &self,
        operation: IndirectOperation,
        stride: u32,
        node_mask: u32,
    ) -> Result<CommandSignature> {
        self.create_input_signature(&[], operation, stride, node_mask)
    }

    /// View descriptors are tightly packed, independently of the guest pointer width.
    pub fn create_input_signature(
        &self,
        inputs: &[IndirectInput],
        operation: IndirectOperation,
        stride: u32,
        node_mask: u32,
    ) -> Result<CommandSignature> {
        self.check_live()?;
        if inputs.len() > 33
            || stride < operation.width() + 16 * inputs.len() as u32
            || !stride.is_multiple_of(4)
            || node_mask > 1
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        let mut seen = [false; 33];
        for &input in inputs {
            let valid = match input {
                IndirectInput::Vertex(i) => {
                    i < 32
                        && matches!(
                            operation,
                            IndirectOperation::Draw | IndirectOperation::DrawIndexed
                        )
                }
                IndirectInput::Index => operation == IndirectOperation::DrawIndexed,
            };
            if !valid || std::mem::replace(&mut seen[input.slot()], true) {
                return Err(Error::INVALID_ARGUMENT);
            }
        }
        Ok(CommandSignature {
            layout: None,
            inputs: inputs.into(),
            device: self.owner(),
            operation,
            stride,
        })
    }
    pub(crate) fn create_mixed_signature(
        &self,
        inputs: &[IndirectInput],
        layout: root::Layout,
        operation: IndirectOperation,
        stride: u32,
        mask: u32,
    ) -> Result<CommandSignature> {
        let mut sig = self.create_input_signature(inputs, operation, stride, mask)?;
        if layout.width + operation.width() > stride {
            return Err(Error::INVALID_ARGUMENT);
        }
        sig.layout = Some(Rc::new(layout));
        Ok(sig)
    }
}

#[derive(Clone)]
pub(super) struct Indirect {
    pub(super) roots: Option<Rc<root::Pending>>,
    pub(super) prefix: u32,
    pub operation: IndirectOperation,
    pub(super) inputs: Rc<[IndirectInput]>,
    stride: u32,
    pub(super) max: u32,
    args: Buffer,
    offset: u32,
    count: Option<(Buffer, u32)>,
}

impl CommandList {
    pub fn execute_indirect(
        &mut self,
        signature: &CommandSignature,
        max: u32,
        args: &Buffer,
        offset: u32,
        count: Option<(&Buffer, u32)>,
    ) {
        self.execute_bound(signature, max, args, offset, count, None);
    }

    pub(crate) fn execute_bound(
        &mut self,
        signature: &CommandSignature,
        max: u32,
        args: &Buffer,
        offset: u32,
        count: Option<(&Buffer, u32)>,
        state: Option<&mut root::State>,
    ) {
        let command = (|| {
            let check = |buffer: &Buffer, start: u32, size: u32| {
                if !buffer.device().same_device(self.device())
                    || !start.is_multiple_of(4)
                    || buffer.heap_type() == HeapType::Readback
                {
                    return Err(Error::INVALID_ARGUMENT);
                }
                buffer.offset(start, size)
            };
            if !signature.device.same_device(self.device())
                || !signature.operation.supports(self.kind())
                || self.kind() == QueueType::Bundle
                    && (count.is_some()
                        || !signature.inputs.is_empty()
                        || signature.layout.is_some())
            {
                return Err(Error::INVALID_ARGUMENT);
            }
            let size = max
                .checked_mul(signature.stride)
                .ok_or(Error::INVALID_ARGUMENT)?;
            let offset = check(args, offset, size)?;
            let count = match count {
                Some((buffer, start)) => Some((buffer.clone(), check(buffer, start, 4)?)),
                None => None,
            };
            // D3D12 has no indirect-argument creation flag. Opt in only
            // allocations actually used as dense mesh argument streams.
            #[cfg(any(test, target_arch = "wasm32"))]
            if signature.operation == IndirectOperation::DispatchMesh && max != 0 {
                for buffer in std::iter::once(args).chain(count.as_ref().map(|(buffer, _)| buffer))
                {
                    if buffer.heap_type() == HeapType::Default
                        && buffer.memory().tiled_resource().is_none()
                    {
                        buffer.memory().track_indirect_words();
                    }
                }
            }
            let mut prefix = 0;
            let roots = if let Some(layout) = &signature.layout {
                let state = state.ok_or(Error::INVALID_ARGUMENT)?;
                prefix = layout.width;
                Some(Rc::new(state.indirect(
                    layout,
                    signature.operation,
                    max,
                    count.is_some(),
                )?))
            } else {
                if let Some(state) = state {
                    if state.mesh_stage()
                        != (signature.operation == IndirectOperation::DispatchMesh)
                    {
                        return Err(Error::INVALID_ARGUMENT);
                    }
                    state.bind(self, signature.operation != IndirectOperation::Dispatch)?;
                }
                None
            };
            Ok(Command::Indirect(Indirect {
                roots,
                prefix,
                operation: signature.operation,
                inputs: signature.inputs.clone(),
                stride: signature.stride,
                max,
                args: args.clone(),
                offset,
                count,
            }))
        })();
        self.record(command);
    }
}

fn word(bytes: &[u8], offset: u32) -> u32 {
    let start = offset as usize;
    u32::from_le_bytes(bytes[start..start + 4].try_into().unwrap())
}

impl Indirect {
    pub(super) fn validate<'a>(&'a self, states: &mut GroupStates<'a>) -> Result<()> {
        states.access_buffer_range(
            &self.args,
            S::INDIRECT_ARGUMENT,
            self.offset..self.offset + self.stride * self.max,
        )?;
        if let Some((count, offset)) = &self.count {
            states.access_buffer_range(count, S::INDIRECT_ARGUMENT, *offset..offset + 4)?;
        }
        Ok(())
    }

    // Only uploads are immutable GPU inputs after mapping capture. Even when
    // the arguments are GPU-owned, the count can eliminate unused records.
    pub(super) fn mesh_record_count(&self) -> Option<u32> {
        let memory = self.args.memory();
        if self.max == 0 || (memory.tiled_resource().is_none() && memory.is_initial_zero()) {
            return Some(0);
        }
        let Some((count, offset)) = &self.count else {
            return Some(self.max);
        };
        if count.heap_type() != HeapType::Upload {
            #[cfg(any(test, target_arch = "wasm32"))]
            if count.memory().tiled_resource().is_none() {
                let mut value = [0];
                if count.memory().read_known_words(*offset, &mut value) {
                    return Some(value[0].min(self.max));
                }
            }
            return None;
        }
        if count.memory().is_initial_zero() {
            return Some(0);
        }
        let bytes = count.memory().cpu_contents()?;
        Some(word(&bytes, *offset).min(self.max))
    }

    pub(super) fn mesh_uploads(&self) -> (bool, bool) {
        (
            self.args.heap_type() == HeapType::Upload,
            self.count
                .as_ref()
                .is_none_or(|(b, _)| b.heap_type() == HeapType::Upload),
        )
    }

    pub(super) fn uploaded_mesh(&self) -> Option<impl Iterator<Item = [u32; 3]> + Clone> {
        if self.args.heap_type() != HeapType::Upload {
            return None;
        }
        // A GPU count still gates each record. The captured grids are upper
        // bounds on the work that its corresponding record can generate.
        let count = self.mesh_record_count().unwrap_or(self.max);
        let args = self.args.memory().cpu_contents()?;
        // Recording checked the full range, including padding and placed offsets.
        Some((0..count).map(move |i| {
            let start = self.offset + self.prefix + i * self.stride;
            [start, start + 4, start + 8].map(|at| word(&args, at))
        }))
    }

    // This is a scheduling bound only. The GPU still loads the live
    // arguments and count. Never consult sparse backing or infer unknown words.
    #[cfg(any(test, target_arch = "wasm32"))]
    pub(super) fn known_mesh_grid(&self, record: u32) -> Option<[u32; 3]> {
        let memory = self.args.memory();
        if record >= self.max || memory.tiled_resource().is_some() {
            return None;
        }
        let mut grid = [0; 3];
        memory
            .read_known_words(self.offset + self.prefix + self.stride * record, &mut grid)
            .then_some(grid)
    }

    pub(super) fn counted(&self) -> Option<CountedIndirect<'_>> {
        let (counter, offset) = self.count.as_ref()?;
        (self.max != 0).then(|| self.span(counter.memory(), *offset))
    }

    pub(super) fn span<'a>(
        &'a self,
        count: &'a BufferMemory,
        count_offset: u32,
    ) -> CountedIndirect<'a> {
        CountedIndirect {
            source: self.args.memory(),
            offset: self.offset + self.prefix,
            stride: self.stride,
            count,
            count_offset,
            first: 0,
            records: self.max,
            width: self.operation.width(),
        }
    }

    pub(super) fn encode<R: Renderer>(
        &self,
        renderer: &mut R,
        mut consume: impl FnMut(&mut R, &BufferMemory, u32) -> Result<()>,
    ) -> Result<()> {
        if let Some(span) = self.counted() {
            if span.records != 1 {
                return Err(Error::UNSUPPORTED);
            }
            let packed = renderer.normalize_indirect(span)?;
            consume(renderer, &packed, 0)?;
        } else {
            for i in 0..self.max {
                consume(
                    renderer,
                    self.args.memory(),
                    self.offset + self.prefix + i * self.stride,
                )?;
            }
        }
        Ok(())
    }
}
