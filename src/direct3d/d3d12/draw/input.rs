//! Retain IA views independently of their GPU virtual addresses. Gather sparse
//! pages at execution and isolate bounded tails for out-of-bounds reads.
use super::*;

pub(in crate::direct3d::d3d12) struct View {
    buffer: Buffer,
    start: u32,
    size: u32,
}

impl View {
    fn resolve(&self, gpu: &mut impl Renderer) -> Result<(BufferData, u32)> {
        let memory = self.buffer.memory();
        if self.start + self.size == memory.size() && memory.tiled_resource().is_none() {
            return Ok((BufferData::Device(memory.clone()), self.start));
        }
        let view = BufferMemory::zeroed(self.size);
        gpu.copy_modern_buffer(memory, self.start, &view, 0, self.size)?;
        Ok((BufferData::Device(view), 0))
    }
}

impl CommandList {
    fn input_view(&self, buffer: &Buffer, offset: u32, size: u32) -> Result<View> {
        if !self.graphics()
            || size == 0
            || !self.device().same_device(buffer.device())
            || buffer.heap_type() == HeapType::Readback
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        Ok(View {
            buffer: buffer.clone(),
            start: buffer.offset(offset, size)?,
            size,
        })
    }

    pub fn unbind_vertex_buffer(&mut self, slot: u32) {
        self.record(if self.graphics() && slot < 32 {
            Ok(Command::Graphics(Binding::Vertex(slot, None)))
        } else {
            Err(Error::INVALID_ARGUMENT)
        });
    }

    pub fn unbind_index_buffer(&mut self) {
        self.record(if self.graphics() {
            Ok(Command::Graphics(Binding::Index(None)))
        } else {
            Err(Error::INVALID_ARGUMENT)
        });
    }

    pub fn set_vertex_buffer(&mut self, buffer: &Buffer, offset: u32, stride: u32) {
        self.set_vertex_buffer_view(
            0,
            buffer,
            offset,
            buffer.size().saturating_sub(offset),
            stride,
        );
    }

    pub fn set_vertex_buffer_view(
        &mut self,
        slot: u32,
        buffer: &Buffer,
        offset: u32,
        size: u32,
        stride: u32,
    ) {
        self.record(self.input_view(buffer, offset, size).and_then(|view| {
            if slot >= 32 || stride > 2048 {
                return Err(Error::INVALID_ARGUMENT);
            }
            Ok(Command::Graphics(Binding::Vertex(
                slot,
                Some((view, stride)),
            )))
        }));
    }

    pub fn set_index_buffer(&mut self, buffer: &Buffer, offset: u32, format: IndexWidth) {
        self.set_index_buffer_view(buffer, offset, buffer.size().saturating_sub(offset), format);
    }

    pub fn set_index_buffer_view(
        &mut self,
        buffer: &Buffer,
        offset: u32,
        size: u32,
        format: IndexWidth,
    ) {
        self.record(self.input_view(buffer, offset, size).and_then(|view| {
            let width = if format == IndexWidth::U16 { 2 } else { 4 };
            if !view.start.is_multiple_of(width) {
                return Err(Error::INVALID_ARGUMENT);
            }
            Ok(Command::Graphics(Binding::Index(Some((view, format)))))
        }));
    }
}

impl<'a> Graphics<'a> {
    pub(in crate::direct3d::d3d12) fn reset_indirect_inputs(&mut self) {
        for input in std::mem::take(&mut self.indirect_inputs) {
            match *input {
                super::super::IndirectInput::Index => self.index = None,
                super::super::IndirectInput::Vertex(slot) => self.vertex[slot as usize] = None,
            }
        }
    }

    fn addressed(&self, slot: usize) -> bool {
        self.indirect_inputs
            .iter()
            .any(|input| input.slot() == slot)
    }

    pub(super) fn validate_inputs(
        &self,
        pipeline: &GraphicsPipeline,
        states: &mut GroupStates<'a>,
        indexed: bool,
    ) -> Result<()> {
        for input in pipeline.inputs() {
            if self.addressed(input.slot as usize) {
                continue;
            }
            let (view, _) = self.vertex[input.slot as usize].ok_or(Error::INVALID_ARGUMENT)?;
            states.access_buffer_range(
                &view.buffer,
                S::VERTEX_AND_CONSTANT_BUFFER,
                view.start..view.start + view.size,
            )?;
        }
        if indexed && !self.addressed(32) {
            let (view, format) = self.index.ok_or(Error::INVALID_ARGUMENT)?;
            let raster = pipeline
                .strip
                .as_ref()
                .filter(|_| self.topology.is_some_and(|t| t != pipeline.topology))
                .map_or(&pipeline.pipeline, |s| &s.raster);
            if raster.index_cut
                && pipeline.output.as_ref().and_then(|o| o.strip_cut) != Some(*format)
            {
                return Err(Error::INVALID_ARGUMENT);
            }
            states.access_buffer_range(
                &view.buffer,
                S::INDEX_BUFFER,
                view.start..view.start + view.size,
            )?;
        }
        Ok(())
    }

    pub(super) fn vertex_streams(
        &self,
        pipeline: &GraphicsPipeline,
        gpu: &mut impl Renderer,
    ) -> Result<[Option<VertexStream>; 32]> {
        let mut streams = [const { None }; 32];
        for input in pipeline.inputs() {
            let slot = input.slot as usize;
            let ((data, byte_offset), stride) = if self.addressed(slot) {
                ((BufferData::Device(BufferMemory::zeroed(4)), 0), 0)
            } else {
                let (view, stride) = self.vertex[slot].ok_or(Error::INVALID_ARGUMENT)?;
                (view.resolve(gpu)?, *stride)
            };
            streams[slot] = Some(VertexStream {
                slot: input.slot,
                data,
                byte_offset,
                stride,
                per_instance: input.per_instance,
            });
        }
        Ok(streams)
    }

    pub(super) fn index_stream(&self, gpu: &mut impl Renderer) -> Result<IndexBuffer> {
        if self.addressed(32) {
            return Ok(IndexBuffer {
                data: BufferData::Device(BufferMemory::zeroed(4)),
                byte_offset: 0,
                format: IndexWidth::U32,
            });
        }
        let (view, format) = self.index.ok_or(Error::INVALID_ARGUMENT)?;
        let (data, byte_offset) = view.resolve(gpu)?;
        Ok(IndexBuffer {
            data,
            byte_offset,
            format: *format,
        })
    }
}
