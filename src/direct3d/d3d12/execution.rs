use super::{
    CommandList, Device, Error, QueueType, ResourceState as S, Result,
    commands::{Command, Stream},
    state::GroupStates,
};
use crate::graphics::{Clear, Renderer, modern::BufferMemory};
use std::rc::Rc;

pub(super) struct Group {
    streams: Vec<Rc<Stream>>,
    kind: QueueType,
}

impl Group {
    pub(super) fn accept(device: &Device, kind: QueueType, lists: &[&CommandList]) -> Result<Self> {
        device.check_live()?;
        if kind == QueueType::Bundle {
            return Err(Error::INVALID_ARGUMENT);
        }
        let mut streams = Vec::new();
        streams
            .try_reserve_exact(lists.len())
            .map_err(|_| Error::OUT_OF_MEMORY)?;
        for list in lists {
            streams.push(list.stream(device.dxgi_device(), kind)?);
        }
        Ok(Self { streams, kind })
    }

    pub(super) fn execute(&self, renderer: &mut impl Renderer) -> Result<()> {
        let mut states = GroupStates::default();
        for stream in &self.streams {
            for command in &stream.commands {
                command.validate(&mut states, self.kind)?;
            }
        }
        for stream in &self.streams {
            for command in &stream.commands {
                command.encode(renderer)?;
            }
        }
        states.publish(self.kind);
        Ok(())
    }
}

impl Command {
    fn validate<'a>(&'a self, states: &mut GroupStates<'a>, kind: QueueType) -> Result<()> {
        match self {
            Self::Barrier(resource, before, after, transition) => {
                states.transition(resource.tracking(), *before, *after, *transition, kind)
            }
            Self::Clear(target, _) => states.access(&target.tracking, S::RENDER_TARGET),
            Self::Copy {
                source,
                destination,
                ..
            } => {
                states.access(source.tracking(), S::COPY_SOURCE)?;
                states.access(destination.tracking(), S::COPY_DEST)
            }
        }
    }

    fn encode(&self, renderer: &mut impl Renderer) -> Result<()> {
        match self {
            Self::Barrier(..) => {}
            Self::Clear(target, color) => renderer.clear(Clear {
                target: &target.image,
                depth: None,
                rects: &[],
                color: Some(*color),
                z: None,
                stencil: None,
            })?,
            Self::Copy {
                source,
                source_offset,
                destination,
                destination_offset,
                size,
            } => {
                let src = source.memory();
                let dst = destination.memory();
                if *size != 0 && src.id() == dst.id() {
                    // WebGPU forbids copying between two ranges of one buffer.
                    let temporary = BufferMemory::zeroed(*size);
                    renderer.copy_modern_buffer(src, *source_offset, &temporary, 0, *size)?;
                    renderer.copy_modern_buffer(&temporary, 0, dst, *destination_offset, *size)?;
                } else if *size != 0 {
                    renderer.copy_modern_buffer(
                        src,
                        *source_offset,
                        dst,
                        *destination_offset,
                        *size,
                    )?;
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
#[path = "execution_tests.rs"]
mod tests;
