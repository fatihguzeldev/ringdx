//! One address table per execution, not per potential draw. Capture identity at
//! submission, resolve state in list order, and copy live bytes on the GPU.
use super::super::{
    draw::{Graphics, IndirectDraw},
    queries::Active,
};
use super::*;

const HEADER: u32 = 36;
const ENTRY: u32 = 5;

pub(in crate::direct3d::d3d12) struct AddressTable<'a> {
    buffers: Vec<(&'a Buffer, u32)>,
    bytes: u32,
}

impl Indirect {
    pub(in crate::direct3d::d3d12) fn draw_fields(&self) -> Option<&[[u32; 4]]> {
        self.roots.as_ref()?.draw_fields.as_deref()
    }
    pub(in crate::direct3d::d3d12) fn prepare_inputs<'a>(
        &self,
        live: &'a [Buffer],
        states: &mut GroupStates<'a>,
        limit: u64,
        roots: &[Projection<'_>],
    ) -> Result<AddressTable<'a>> {
        let mut buffers = Vec::new();
        let mut bytes = u64::from(HEADER * 4) + u64::from(self.max) * u64::from(self.stride);
        let fields = self.draw_fields().unwrap_or_default();
        bytes += fields.len() as u64 * 16;
        if self.draw_fields().is_some() {
            bytes += roots
                .iter()
                .map(|p| p.buffers.len() as u64 * 16)
                .sum::<u64>();
        }
        let need_views = !self.inputs.is_empty()
            || fields
                .iter()
                .any(|f| f[0] < CountedIndirect::STORAGE_ROOT && f[3] == 0);
        if self.max != 0 {
            for buffer in live.iter().filter(|_| need_views) {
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
        projections: &[Projection<'_>],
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
        let fields = self.draw_fields().unwrap_or_default();
        header[35] = fields.len() as u32;
        let first_field = (HEADER + n * ENTRY) as usize;
        let mut directory = Directory::default();
        directory.words.extend(header);
        directory.words.resize(first_field, 0);
        directory.words.extend(fields.iter().flatten().copied());
        for p in projections {
            let rows = directory.gather(gpu, p, |b| graphics.writes(b))?;
            for (index, field) in fields.iter().enumerate() {
                if field[0] >= CountedIndirect::STORAGE_ROOT && field[1] * 4 == p.transfer.source {
                    let row = first_field + index * 4;
                    directory.words[row + 2..row + 4].copy_from_slice(&rows);
                }
            }
        }
        let mut offset = directory.words.len() as u32 * 4;
        let packed = BufferMemory::zeroed(table.bytes);
        let mut records = None;
        for (row, (buffer, rights)) in directory.words[HEADER as usize..first_field]
            .chunks_exact_mut(ENTRY as usize)
            .zip(table.buffers)
        {
            let addr = buffer.gpu_virtual_address();
            row.copy_from_slice(&[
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
        let metadata = directory.header();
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
        )?;
        directory.scatter(gpu)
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
        let mut directory = 4 + 8 * root.transfers.len() as u64;
        let mut shared = false;
        for transfer in &root.transfers {
            let mut buffers = Vec::new();
            let state = transfer.state;
            if self.draw_fields().is_some()
                && matches!(state, S::COMMON | S::VERTEX_AND_CONSTANT_BUFFER)
            {
                // Graphics constants and CBVs are already in the IA address table.
                continue;
            }
            if transfer.memory.shares_indirect_uavs() && std::mem::replace(&mut shared, true) {
                // Reuse the first descriptor's captured allocation directory.
                result.push(Projection { transfer, buffers });
                continue;
            }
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
                    if root.stream.is_some() {
                        directory += 16;
                        if state == S::VERTEX_AND_CONSTANT_BUFFER {
                            directory += u64::from(buffer.size());
                        }
                        if directory > limit.min(u64::from(u32::MAX)) {
                            return Err(Error::UNSUPPORTED);
                        }
                    }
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
        record: u32,
        write_back: bool,
    ) -> Result<()> {
        for projection in projections {
            let t = projection.transfer;
            if write_back && t.state != S::UNORDERED_ACCESS {
                continue;
            }
            let offset = self.offset + record * self.stride + t.source;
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

impl Indirect {
    // Pack each view class once. Record addresses are resolved in the shader,
    // so the encoded work depends on the live resources, not MaxCommandCount.
    pub(in crate::direct3d::d3d12) fn dispatch_roots(
        &self,
        gpu: &mut impl Renderer,
        projections: &[Projection<'_>],
        compute: &super::super::compute::ComputeBindings,
        layout: &crate::shaders::dxbc::dispatch_roots::Layout,
        queries: &Active,
    ) -> Result<()> {
        let mut resources = Directory::default();
        resources.words.resize(1 + 2 * projections.len(), 0);
        resources.words[0] = self.max;
        for (i, p) in projections.iter().enumerate() {
            if p.transfer.state == S::COMMON {
                continue;
            }
            let rows = resources.gather(gpu, p, |b| compute.writes(b))?;
            resources.words[1 + i * 2..3 + i * 2].copy_from_slice(&rows);
        }
        let words = &mut resources.words;
        let cbvs = std::mem::take(&mut resources.cbvs);
        let mut end = words.len() as u32 * 4;
        for &(index, _, _, size) in &cbvs {
            words[index] = end / 4;
            end += size;
        }
        let directory = BufferMemory::zeroed(end);
        let header = resources.header();
        gpu.copy_modern_buffer(&header, 0, &directory, 0, header.size())?;
        if let Some((count, offset)) = &self.count {
            gpu.copy_modern_buffer(count.memory(), *offset, &directory, 0, 4)?;
        }
        let mut dst = header.size();
        for (_, b, offset, size) in cbvs {
            gpu.copy_modern_buffer(b.memory(), offset, &directory, dst, size)?;
            dst += size;
        }
        let stream = CountedIndirect {
            offset: self.offset,
            ..self.span(&directory, 0)
        };
        compute.dispatch_stream(gpu, stream, Some(layout), queries)?;
        resources.scatter(gpu)
    }
}

// One directory for each command. Each row names a guest address, a length
// and a word offset in the corresponding physical buffer. Keep writable
// aliases in one allocation and scatter the final contents only once.
#[derive(Default)]
struct Directory<'a> {
    words: Vec<u32>,
    cbvs: Vec<(usize, &'a Buffer, u32, u32)>,
    writes: Vec<(&'a BufferMemory, u32, &'a Buffer, u32, u32)>,
    shared: Option<[u32; 2]>,
}

impl<'a> Directory<'a> {
    fn header(&self) -> BufferMemory {
        BufferMemory::new(self.words.iter().flat_map(|w| w.to_le_bytes()).collect())
    }

    fn gather(
        &mut self,
        gpu: &mut impl Renderer,
        p: &Projection<'a>,
        writes: impl Fn(&Buffer) -> bool,
    ) -> Result<[u32; 2]> {
        let t = p.transfer;
        if t.memory.shares_indirect_uavs()
            && let Some(rows) = self.shared
        {
            return Ok(rows);
        }
        let words = &mut self.words;
        let start = words.len() as u32;
        let mut base = 0;
        for &(b, offset) in &p.buffers {
            if writes(b) {
                continue;
            }
            let size = b.size() & !3;
            if size == 0 {
                continue;
            }
            let addr = b.gpu_virtual_address();
            words.extend([addr as u32, (addr >> 32) as u32, size / 4, base / 4]);
            if t.state == S::VERTEX_AND_CONSTANT_BUFFER {
                self.cbvs.push((words.len() - 1, b, offset, size));
            } else {
                gpu.copy_modern_buffer(b.memory(), offset, &t.memory, base, size)?;
                if t.state == S::UNORDERED_ACCESS {
                    self.writes.push((&t.memory, base, b, offset, size));
                }
                base += size;
            }
        }
        let rows = [start, (words.len() as u32 - start) / 4];
        if t.memory.shares_indirect_uavs() {
            self.shared = Some(rows);
        }
        Ok(rows)
    }

    fn scatter(self, gpu: &mut impl Renderer) -> Result<()> {
        for (memory, base, b, offset, size) in self.writes {
            gpu.copy_modern_buffer(memory, base, b.memory(), offset, size)?;
        }
        Ok(())
    }
}
