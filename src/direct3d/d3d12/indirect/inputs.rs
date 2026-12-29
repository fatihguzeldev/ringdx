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
                let rights = states
                    .indirect_inputs(buffer, S::VERTEX_AND_CONSTANT_BUFFER | S::INDEX_BUFFER)?;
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
            header[input.slot()] = 1 + self
                .roots
                .as_ref()
                .map_or(i as u32 * 4, |r| r.layout.ia[i] / 4);
        }
        header[33] = self
            .roots
            .as_ref()
            .map_or(self.inputs.len() as u32 * 4, |_| self.prefix / 4);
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

pub(in crate::direct3d::d3d12) struct Projection<'a> {
    transfer: &'a root::Transfer,
    buffers: Vec<(&'a Buffer, u32)>,
}

impl Indirect {
    pub(in crate::direct3d::d3d12) fn record_at(&self, i: u32) -> Self {
        Self {
            offset: self.offset + i * self.stride,
            max: 1,
            ..self.clone()
        }
    }

    pub(in crate::direct3d::d3d12) fn prepare_roots<'a>(
        &self,
        root: &'a root::Resolved,
        live: &'a [Buffer],
        states: &mut GroupStates<'a>,
        limit: u64,
    ) -> Result<Vec<Projection<'a>>> {
        if self.max == 0 {
            return Ok(Vec::new());
        }
        let mut result = Vec::new();
        for transfer in &root.transfers {
            let mut buffers = Vec::new();
            let state = transfer.state;
            if state != S::COMMON {
                if u64::from(transfer.bytes) > limit {
                    return Err(Error::UNSUPPORTED);
                }
                let mut end = 0;
                for buffer in live {
                    if state == S::UNORDERED_ACCESS
                        && (!buffer.allows_uav()
                            || buffer.memory().id() == self.args.memory().id()
                            || self
                                .count
                                .as_ref()
                                .is_some_and(|(b, _)| b.memory().id() == buffer.memory().id()))
                    {
                        continue;
                    }
                    if states.indirect_inputs(buffer, state)? != state.0 {
                        continue;
                    }
                    let address = buffer.gpu_virtual_address();
                    // Ambiguous aliases must never pick a winner based on enumeration order.
                    if address < end
                        || buffer.memory().tiled_resource().is_some()
                        || u64::from(buffer.memory().size()) > limit
                    {
                        return Err(Error::UNSUPPORTED);
                    }
                    end = address + u64::from(buffer.size());
                    buffers.push((buffer, buffer.offset(0, buffer.size())?));
                }
            }
            result.push(Projection { transfer, buffers });
        }
        Ok(result)
    }

    pub(in crate::direct3d::d3d12) fn transfer_roots(
        &self,
        gpu: &mut impl Renderer,
        projections: &[Projection<'_>],
        write_back: bool,
    ) -> Result<()> {
        for projection in projections {
            let t = projection.transfer;
            if write_back && t.state != S::UNORDERED_ACCESS {
                continue;
            }
            let offset = self.offset + t.source;
            if t.state == S::COMMON {
                gpu.copy_modern_buffer(
                    self.args.memory(),
                    offset,
                    &t.memory,
                    t.destination,
                    t.bytes,
                )?;
                continue;
            }
            if !write_back {
                gpu.copy_modern_buffer(&BufferMemory::zeroed(t.bytes), 0, &t.memory, 0, t.bytes)?;
            }
            for &(buffer, start) in &projection.buffers {
                gpu.transfer_indirect_view(crate::graphics::IndirectView {
                    args: self.args.memory(),
                    offset,
                    base: buffer.gpu_virtual_address(),
                    buffer: buffer.memory(),
                    start,
                    bytes: buffer.size(),
                    scratch: &t.memory,
                    constant: t.state == S::VERTEX_AND_CONSTANT_BUFFER,
                    write_back,
                })?;
            }
        }
        Ok(())
    }
}
