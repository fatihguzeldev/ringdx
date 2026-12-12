use super::{
    Buffer, CommandList, Device, Error, HeapType, QueueType, ResourceState as S, Result,
    commands::Command, state::GroupStates,
};
use crate::{
    dxgi,
    graphics::{CountedIndirect, Renderer, modern::BufferMemory},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IndirectOperation {
    Dispatch,
}

impl IndirectOperation {
    fn width(self) -> u32 {
        match self {
            Self::Dispatch => 12,
        }
    }

    fn supports(self, kind: QueueType) -> bool {
        match self {
            Self::Dispatch => matches!(kind, QueueType::Compute | QueueType::Direct),
        }
    }
}

#[derive(Clone)]
pub struct CommandSignature {
    device: dxgi::Device,
    operation: IndirectOperation,
    stride: u32,
}

impl Device {
    pub fn create_command_signature(
        &self,
        operation: IndirectOperation,
        stride: u32,
        node_mask: u32,
    ) -> Result<CommandSignature> {
        self.check_live()?;
        if stride < operation.width() || !stride.is_multiple_of(4) || node_mask > 1 {
            return Err(Error::INVALID_ARGUMENT);
        }
        Ok(CommandSignature {
            device: self.dxgi_device().clone(),
            operation,
            stride,
        })
    }
}

pub(super) struct Indirect {
    pub operation: IndirectOperation,
    stride: u32,
    max: u32,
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
        let check = |buffer: &Buffer, start: u32, size: u32| {
            if !buffer.device().same_device(self.device())
                || !start.is_multiple_of(4)
                || buffer.heap_type() == HeapType::Readback
            {
                return Err(Error::INVALID_ARGUMENT);
            }
            buffer.offset(start, size)
        };
        self.record((|| {
            if !signature.device.same_device(self.device())
                || !signature.operation.supports(self.kind())
                || self.kind() == QueueType::Bundle && count.is_some()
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
            Ok(Command::Indirect(Indirect {
                operation: signature.operation,
                stride: signature.stride,
                max,
                args: args.clone(),
                offset,
                count,
            }))
        })());
    }
}

impl Indirect {
    pub(super) fn validate<'a>(&'a self, states: &mut GroupStates<'a>) -> Result<()> {
        states.access(self.args.tracking(), S::INDIRECT_ARGUMENT)?;
        if let Some((count, _)) = &self.count {
            states.access(count.tracking(), S::INDIRECT_ARGUMENT)?;
        }
        Ok(())
    }

    pub(super) fn encode<R: Renderer>(
        &self,
        renderer: &mut R,
        mut consume: impl FnMut(&mut R, &BufferMemory, u32) -> Result<()>,
    ) -> Result<()> {
        let source = self.args.memory();
        let Some((counter, count_offset)) = &self.count else {
            for i in 0..self.max {
                consume(renderer, source, self.offset + i * self.stride)?;
            }
            return Ok(());
        };

        // Limit a single strided binding to 64 MiB while retaining the full command range.
        let width = self.operation.width();
        let window = (1 + ((64 << 20) - width) / self.stride).min(256);
        let mut first = 0;
        while first < self.max {
            let records = (self.max - first).min(window);
            let packed = renderer.normalize_indirect(CountedIndirect {
                source,
                offset: self.offset + first * self.stride,
                stride: self.stride,
                count: counter.memory(),
                count_offset: *count_offset,
                first,
                records,
                width,
            })?;
            for index in 0..records {
                consume(renderer, &packed, index * width)?;
            }
            first += records;
        }
        Ok(())
    }
}
