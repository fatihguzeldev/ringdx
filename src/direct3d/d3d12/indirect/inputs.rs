//! One address table per execution, not per potential draw. Capture identity at
//! submission, resolve state in list order, and copy live bytes on the GPU.
use super::super::{
    draw::{Graphics, IndirectDraw},
    queries::Active,
};
use super::*;

const HEADER: u32 = 35;
const ENTRY: u32 = 5;

pub(in crate::direct3d::d3d12) struct AddressTable<'a> {
    buffers: Vec<(&'a Buffer, u32)>,
    bytes: u32,
}

impl Indirect {
    pub(in crate::direct3d::d3d12) fn prepare_inputs<'a>(
        &self,
        live: &'a [Buffer],
        states: &mut GroupStates<'a>,
        limit: u64,
    ) -> Result<AddressTable<'a>> {
        let mut buffers = Vec::new();
        let mut bytes = u64::from(HEADER * 4) + u64::from(self.max) * u64::from(self.stride);
        if self.max != 0 {
            for buffer in live {
                let rights = states.indirect_inputs(buffer)?;
                if rights == 0 {
                    continue;
                }
                bytes += u64::from(ENTRY * 4) + u64::from(buffer.size()).next_multiple_of(4);
                // The arguments can also be a live IA view after promotion.
                // In that case bind the one captured allocation for both uses.
                if buffer.same_object(&self.args) {
                    bytes -= u64::from(self.max) * u64::from(self.stride);
                }
                buffers.push((buffer, rights));
            }
            if bytes > limit.min(u64::from(u32::MAX)) {
                return Err(Error::UNSUPPORTED);
            }
        }
        Ok(AddressTable {
            buffers,
            bytes: bytes as u32,
        })
    }

    pub(in crate::direct3d::d3d12) fn draw_inputs(
        &self,
        gpu: &mut impl Renderer,
        graphics: &Graphics<'_>,
        queries: &Active,
        table: AddressTable<'_>,
    ) -> Result<()> {
        if self.max == 0 {
            return Ok(());
        }
        // Must agree with addressed.wgsl. Zero denotes an inherited slot.
        let n = table.buffers.len() as u32;
        let mut header = [0u32; HEADER as usize];
        for (i, input) in self.inputs.iter().enumerate() {
            header[input.slot()] = 1 + i as u32 * 4;
        }
        header[33] = self.inputs.len() as u32 * 4;
        header[34] = n;
        let mut words = header.to_vec();
        let mut offset = (HEADER + n * ENTRY) * 4;
        let packed = BufferMemory::zeroed(table.bytes);
        let mut records = None;
        for (buffer, rights) in table.buffers {
            let addr = buffer.gpu_virtual_address();
            words.extend([
                addr as u32,
                (addr >> 32) as u32,
                buffer.size(),
                offset / 4,
                rights,
            ]);
            let start = buffer.offset(0, buffer.size())?;
            if buffer.same_object(&self.args) {
                records = Some(offset + (self.offset - start));
            }
            gpu.copy_modern_buffer(buffer.memory(), start, &packed, offset, buffer.size())?;
            offset += buffer.size().next_multiple_of(4);
        }
        let metadata = BufferMemory::new(words.into_iter().flat_map(u32::to_le_bytes).collect());
        gpu.copy_modern_buffer(&metadata, 0, &packed, 0, metadata.size())?;
        let offset = if let Some(start) = records {
            start
        } else {
            gpu.copy_modern_buffer(
                self.args.memory(),
                self.offset,
                &packed,
                offset,
                self.stride * self.max,
            )?;
            offset
        };
        let implicit = BufferMemory::new(self.max.to_le_bytes().into());
        let span = CountedIndirect {
            source: &packed,
            offset,
            ..self.counted().unwrap_or_else(|| self.span(&implicit, 0))
        };
        graphics.indirect(
            gpu,
            self.operation == IndirectOperation::DrawIndexed,
            IndirectDraw::Addressed(span),
            queries,
        )
    }
}
