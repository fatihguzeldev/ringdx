//! D3D12 owns the filled-size word in guest-addressable GPU memory. The shared
//! renderer uses a private overflow latch next to it, never in guest storage.
use super::*;
use modern::{STREAM_OUTPUT_CURSOR_BYTES, StreamOutputBuffer, StreamOutputLayout};

pub(in crate::direct3d::d3d12) struct Target {
    data: Buffer,
    offset: u32,
    size: u32,
    count: Buffer,
    word: u32,
}

impl Target {
    fn ranges(&self) -> [(u64, Range<u32>); 2] {
        [
            (
                self.data.memory().id(),
                self.offset..self.offset + self.size,
            ),
            (self.count.memory().id(), self.word..self.word + 4),
        ]
    }

    fn prepare(&self, gpu: &mut impl Renderer) -> Result<StreamOutputBuffer> {
        let cursor = BufferMemory::zeroed(STREAM_OUTPUT_CURSOR_BYTES);
        gpu.copy_modern_buffer(self.count.memory(), self.word, &cursor, 0, 4)?;
        // Only a whole dense resource can be captured into directly. Snapshot
        // other views so the bytes outside the GPU append range survive.
        let memory = if self.size == self.data.memory().size()
            && self.data.memory().tiled_resource().is_none()
        {
            self.data.memory().clone()
        } else {
            let view = BufferMemory::zeroed(self.size);
            gpu.copy_modern_buffer(self.data.memory(), self.offset, &view, 0, self.size)?;
            view
        };
        Ok(StreamOutputBuffer { memory, cursor })
    }

    fn finish(&self, gpu: &mut impl Renderer, output: &StreamOutputBuffer) -> Result<()> {
        if output.memory.id() != self.data.memory().id() {
            gpu.copy_modern_buffer(
                &output.memory,
                0,
                self.data.memory(),
                self.offset,
                self.size,
            )?;
        }
        gpu.copy_modern_buffer(&output.cursor, 0, self.count.memory(), self.word, 4)?;
        Ok(())
    }
}

impl CommandList {
    pub fn set_stream_output(
        &mut self,
        slot: u32,
        data: &Buffer,
        offset: u32,
        size: u32,
        count: &Buffer,
        word: u32,
    ) {
        self.record((|| {
            if self.kind() != QueueType::Direct
                || slot >= 4
                || size == 0
                || !(offset | size | word).is_multiple_of(4)
                || [data, count].into_iter().any(|b| {
                    !self.device().same_device(b.device()) || b.heap_type() != HeapType::Default
                })
            {
                return Err(Error::INVALID_ARGUMENT);
            }
            Ok(Command::Graphics(Binding::Stream(
                slot,
                Some(Target {
                    data: data.clone(),
                    offset: data.offset(offset, size)?,
                    size,
                    count: count.clone(),
                    word: count.offset(word, 4)?,
                }),
            )))
        })());
    }

    pub fn unbind_stream_output(&mut self, slot: u32) {
        self.record(if self.kind() == QueueType::Direct && slot < 4 {
            Ok(Command::Graphics(Binding::Stream(slot, None)))
        } else {
            Err(Error::INVALID_ARGUMENT)
        });
    }
}

type Prepared = [Option<StreamOutputBuffer>; 4];

impl<'a> Graphics<'a> {
    pub(super) fn validate_output(
        &self,
        layout: &StreamOutputLayout,
        states: &mut GroupStates<'a>,
    ) -> Result<()> {
        let mut ranges = [const { (0, 0..0) }; 8];
        let mut used = 0;
        for (slot, target) in layout.slots.iter().zip(self.streams) {
            let (Some(_), Some(target)) = (slot, target) else {
                continue;
            };
            for (id, range) in target.ranges() {
                if ranges[..used].iter().any(|(other, prev)| {
                    id == *other && prev.start < range.end && range.start < prev.end
                }) {
                    return Err(Error::INVALID_ARGUMENT);
                }
                ranges[used] = (id, range);
                used += 1;
            }
            states.access_buffer(&target.data, S::STREAM_OUT)?;
            states.access_buffer(&target.count, S::STREAM_OUT)?;
        }
        Ok(())
    }

    pub(super) fn prepare_output(
        &self,
        gpu: &mut impl Renderer,
        layout: Option<&StreamOutputLayout>,
    ) -> Result<Prepared> {
        let mut outputs = Prepared::default();
        if let Some(layout) = layout {
            for (i, target) in self.streams.iter().enumerate() {
                if layout.slots[i].is_some() {
                    outputs[i] = target.map(|v| v.prepare(gpu)).transpose()?;
                }
            }
        }
        Ok(outputs)
    }

    pub(super) fn finish_output(&self, gpu: &mut impl Renderer, outputs: &Prepared) -> Result<()> {
        for (target, output) in self.streams.iter().zip(outputs) {
            if let (Some(t), Some(o)) = (target, output) {
                t.finish(gpu, o)?;
            }
        }
        Ok(())
    }
}
