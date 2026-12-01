use std::{collections::BTreeMap, ops::Range, sync::Arc};

pub const MAX_EXECUTE_BYTES: usize = 16 * 1024 * 1024;
pub const MAX_EXECUTE_VERTICES: u32 = u16::MAX as u32;
const LEGACY_VERTEX_SIZE: usize = 32;
const MAX_RECORDS: usize = 262_144;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ExecuteStatus {
    pub flags: u32,
    pub status: u32,
    pub extent: [i32; 4],
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ExecuteData {
    pub vertex_offset: u32,
    pub vertex_count: u32,
    pub instruction_offset: u32,
    pub instruction_length: u32,

    pub homogeneous_vertex_offset: u32,

    pub status: ExecuteStatus,
}

impl ExecuteData {
    fn vertex_range(self, size: usize) -> Option<Range<usize>> {
        if self.vertex_count > MAX_EXECUTE_VERTICES {
            return None;
        }
        let bytes = (self.vertex_count as usize).checked_mul(LEGACY_VERTEX_SIZE)?;
        checked_range(self.vertex_offset, bytes, size)
    }

    fn instruction_range(self, size: usize) -> Option<Range<usize>> {
        let range = checked_range(
            self.instruction_offset,
            self.instruction_length as usize,
            size,
        )?;
        (range.len() >= 4).then_some(range)
    }

    pub(super) fn validate(self, size: usize) -> Result<(), ExecuteFault> {
        let vertices = self
            .vertex_range(size)
            .ok_or_else(|| fault(self.vertex_offset))?;
        let instructions = self
            .instruction_range(size)
            .ok_or_else(|| fault(self.instruction_offset))?;
        if !vertices.is_empty()
            && vertices.start < instructions.end
            && instructions.start < vertices.end
        {
            return Err(fault(self.instruction_offset));
        }
        if self.status.flags & !3 != 0 {
            return Err(fault(self.instruction_offset));
        }
        if self.homogeneous_vertex_offset != 0 {
            let byte_count = self.vertex_count as usize * 16;
            checked_range(self.homogeneous_vertex_offset, byte_count, size)
                .ok_or_else(|| fault(self.homogeneous_vertex_offset))?;
        }
        Ok(())
    }
}

fn checked_range(offset: u32, length: usize, size: usize) -> Option<Range<usize>> {
    let start = offset as usize;
    let end = start.checked_add(length)?;
    (start.is_multiple_of(4) && end <= size).then_some(start..end)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ExecuteFault {
    pub offset: u32,
}

fn fault(offset: u32) -> ExecuteFault {
    ExecuteFault { offset }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Operation {
    Point {
        first: u16,
        count: u16,
    },
    Line([u16; 2]),
    Triangle {
        indices: [u16; 3],
        flags: u16,
    },
    MatrixLoad {
        destination: u32,
        source: u32,
    },
    MatrixMultiply {
        destination: u32,
        left: u32,
        right: u32,
    },
    SetTransform {
        state: u32,
        matrix: u32,
    },
    SetLight {
        state: u32,
        value: u32,
    },
    SetRender {
        state: u32,
        value: u32,
    },
    ProcessVertices {
        flags: u32,
        first: u16,
        destination: u16,
        count: u32,
    },
    LoadTexture {
        destination: u32,
        source: u32,
    },
    Exit,
    Branch {
        mask: u32,
        value: u32,
        negate: bool,
        target: Option<usize>,
    },
    Span {
        first: u16,
        count: u16,
    },
    SetStatus(ExecuteStatus),
}

#[derive(Clone, Debug)]
pub(super) struct Instruction {
    pub offset: u32,
    pub operations: Vec<Operation>,
}

#[derive(Clone, Debug)]
pub(super) struct ExecutePlan {
    pub instructions: Vec<Instruction>,
    pub vertices: Range<usize>,
}

fn decode(bytes: &[u8], data: ExecuteData) -> Result<Arc<ExecutePlan>, ExecuteFault> {
    if bytes.len() > MAX_EXECUTE_BYTES {
        return Err(fault(data.instruction_offset));
    }
    data.validate(bytes.len())?;
    let vertices = data
        .vertex_range(bytes.len())
        .ok_or_else(|| fault(data.vertex_offset))?;
    let instructions = data
        .instruction_range(bytes.len())
        .ok_or_else(|| fault(data.instruction_offset))?;
    let packet = &bytes[instructions.clone()];
    let failure = |offset: usize| fault(offset as u32);
    let mut plan = Vec::new();
    let mut boundaries = BTreeMap::new();
    let mut cursor = 0;
    let mut total = 0;
    while cursor < packet.len() {
        let at = cursor;
        let header = packet.get(cursor..cursor + 4).ok_or_else(|| failure(at))?;
        let opcode = header[0];
        let record_size = usize::from(header[1]);
        let count = usize::from(word(header, 2));
        let expected = match opcode {
            1 | 2 | 13 => 4,
            3 | 4 | 6..=8 | 10 => 8,
            5 => 12,
            9 | 12 => 16,
            11 => 0,
            14 => 24,
            _ => return Err(failure(at)),
        };
        if record_size != expected || opcode == 11 && count != 0 {
            return Err(failure(at));
        }
        cursor += 4;
        let end = cursor + record_size * count;
        let records = packet.get(cursor..end).ok_or_else(|| failure(at))?;
        total += count.max(1);
        if total > MAX_RECORDS {
            return Err(failure(at));
        }
        let mut operations = Vec::with_capacity(count.max(usize::from(opcode == 11)));
        if opcode == 11 {
            operations.push(Operation::Exit);
        } else {
            for (index, record) in records.chunks_exact(record_size).enumerate() {
                operations.push(
                    decode_operand(opcode, record, data.vertex_count, at, end)
                        .ok_or_else(|| failure(cursor + index * record_size))?,
                );
            }
        }
        boundaries.insert(at, plan.len());
        plan.push(Instruction {
            offset: at as u32,
            operations,
        });
        cursor = end;
        if opcode == 11 && packet[cursor..].iter().all(|&byte| byte == 0) {
            break;
        }
    }
    if !matches!(
        plan.last().and_then(|entry| entry.operations.first()),
        Some(Operation::Exit)
    ) {
        return Err(failure(cursor));
    }
    for entry in &mut plan {
        for operation in &mut entry.operations {
            if let Operation::Branch {
                target: Some(target),
                ..
            } = operation
            {
                *target = *boundaries.get(target).ok_or_else(|| fault(entry.offset))?;
            }
        }
    }
    Ok(Arc::new(ExecutePlan {
        instructions: plan,
        vertices,
    }))
}

fn decode_operand(
    opcode: u8,
    record: &[u8],
    vertices: u32,
    instruction: usize,
    instruction_end: usize,
) -> Option<Operation> {
    let index = |offset| word(record, offset);
    let value = |offset| dword(record, offset);
    let in_range = |first: u16, count: u32| {
        u32::from(first)
            .checked_add(count)
            .is_some_and(|end| end <= vertices)
    };
    Some(match opcode {
        1 | 13 => {
            let count = index(0);
            let first = index(2);
            if !in_range(first, u32::from(count)) {
                return None;
            }
            if opcode == 1 {
                Operation::Point { first, count }
            } else {
                Operation::Span { first, count }
            }
        }
        2 if in_range(index(0), 1) && in_range(index(2), 1) => {
            Operation::Line([index(0), index(2)])
        }
        3 if [0, 2, 4]
            .into_iter()
            .all(|offset| in_range(index(offset), 1))
            && index(6) & !0x71f == 0 =>
        {
            Operation::Triangle {
                indices: [index(0), index(2), index(4)],
                flags: index(6),
            }
        }
        4 => Operation::MatrixLoad {
            destination: value(0),
            source: value(4),
        },
        5 => Operation::MatrixMultiply {
            destination: value(0),
            left: value(4),
            right: value(8),
        },
        6 if (1..=3).contains(&value(0)) => Operation::SetTransform {
            state: value(0),
            matrix: value(4),
        },
        7 if (1..=8).contains(&value(0)) => Operation::SetLight {
            state: value(0),
            value: value(4),
        },
        8 if (1..=152).contains(&value(0)) => Operation::SetRender {
            state: value(0),
            value: value(4),
        },
        9 if in_range(index(4), value(8))
            && in_range(index(6), value(8))
            && value(0) & !0x1f == 0
            && value(0) & 7 <= 2
            && value(12) == 0 =>
        {
            Operation::ProcessVertices {
                flags: value(0),
                first: index(4),
                destination: index(6),
                count: value(8),
            }
        }
        10 => Operation::LoadTexture {
            destination: value(0),
            source: value(4),
        },
        12 => {
            let displacement = value(12) as usize;
            let target = if displacement == 0 {
                None
            } else {
                let target = instruction.checked_add(displacement)?;
                if target < instruction_end || !target.is_multiple_of(4) {
                    return None;
                }
                Some(target)
            };
            Operation::Branch {
                mask: value(0),
                value: value(4),
                negate: value(8) != 0,
                target,
            }
        }
        14 if value(0) & !3 == 0 => Operation::SetStatus(ExecuteStatus {
            flags: value(0),
            status: value(4),
            extent: [
                value(8) as i32,
                value(12) as i32,
                value(16) as i32,
                value(20) as i32,
            ],
        }),
        _ => return None,
    })
}

fn word(bytes: &[u8], offset: usize) -> u16 {
    u16::from_le_bytes([bytes[offset], bytes[offset + 1]])
}

fn dword(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes([
        bytes[offset],
        bytes[offset + 1],
        bytes[offset + 2],
        bytes[offset + 3],
    ])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn branch_must_land_on_a_header_and_ranges_are_checked() {
        let mut bytes = [
            12, 16, 1, 0, 1, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 20, 0, 0, 0, 11, 0, 0, 0,
        ];
        let mut desc = ExecuteData {
            instruction_length: bytes.len() as u32,
            ..ExecuteData::default()
        };
        let plan = decode(&bytes, desc).unwrap();
        assert_eq!(
            plan.instructions[0].operations,
            [Operation::Branch {
                mask: 1,
                value: 1,
                negate: false,
                target: Some(1)
            },]
        );
        bytes[16] = 16;
        assert_eq!(decode(&bytes, desc).unwrap_err().offset, 4);
        bytes[16] = 20;
        desc.vertex_count = 1;
        assert_eq!(decode(&bytes, desc).unwrap_err().offset, 0);
    }

    #[test]
    fn failed_operand_reports_its_first_packet_offset() {
        let bytes = [2, 4, 1, 0, 0, 0, 0, 0, 11, 0, 0, 0];
        let desc = ExecuteData {
            instruction_length: bytes.len() as u32,
            ..ExecuteData::default()
        };
        assert_eq!(decode(&bytes, desc).unwrap_err().offset, 4);
    }
}

use super::draw::{Packet, transform_for};
use super::vertex::{InputVertex, VertexFormat};
use super::{
    Device, Direct3dError as E, FVF_LVERTEX, FVF_TLVERTEX, FVF_VERTEX, Matrix, Primitive,
    ViewportObject,
};
use crate::graphics::{Cull, Rect, Renderer};
use std::cell::OnceCell;

pub struct ExecuteBuffer {
    bytes: Vec<u8>,
    data: ExecuteData,
    locked: bool,
    plan: OnceCell<Arc<ExecutePlan>>,
    pending: Option<(u32, u32, Execution)>,
}
impl ExecuteBuffer {
    pub fn new(size: usize) -> super::Result<Self> {
        if size == 0 || size > MAX_EXECUTE_BYTES {
            return Err(E::INVALID_PARAMETERS);
        }
        let mut bytes = Vec::new();
        bytes
            .try_reserve_exact(size)
            .map_err(|_| E::OUT_OF_MEMORY)?;
        bytes.resize(size, 0);
        Ok(Self {
            bytes,
            data: ExecuteData::default(),
            locked: false,
            plan: OnceCell::new(),
            pending: None,
        })
    }
    pub fn lock(&mut self) -> super::Result<&mut [u8]> {
        if self.locked {
            return Err(E::EXECUTE_LOCKED);
        }
        self.locked = true;
        self.plan.take();
        self.pending = None;
        Ok(&mut self.bytes)
    }
    pub fn unlock(&mut self) -> super::Result<()> {
        if !self.locked {
            return Err(E::EXECUTE_NOT_LOCKED);
        }
        self.locked = false;
        Ok(())
    }
    pub fn set_data(&mut self, data: ExecuteData) -> super::Result<()> {
        if self.locked {
            return Err(E::EXECUTE_LOCKED);
        }
        data.validate(self.bytes.len())
            .map_err(|_| E::INVALID_PARAMETERS)?;
        self.data = data;
        self.plan.take();
        self.pending = None;
        Ok(())
    }
    pub fn data(&self) -> ExecuteData {
        self.data
    }
    fn decoded(&self) -> Result<Arc<ExecutePlan>, ExecuteFault> {
        if self.locked {
            return Err(fault(self.data.instruction_offset));
        }
        if let Some(plan) = self.plan.get() {
            return Ok(plan.clone());
        }
        let plan = decode(&self.bytes, self.data)?;
        let _ = self.plan.set(plan.clone());
        Ok(plan)
    }
    pub fn validate(&self) -> Result<(), ExecuteFault> {
        self.decoded().map(|_| ())
    }
    pub fn optimize(&self) -> Result<(), ExecuteFault> {
        self.validate()
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PickRecord {
    pub opcode: u8,
    pub instruction_offset: u32,
    pub depth: f32,
}
enum Work {
    Draw(Packet),
    Load(super::texture::Load),
}
struct Execution {
    work: Vec<Work>,
    next: usize,
    writes: std::collections::BTreeSet<super::Key>,
    picks: Vec<PickRecord>,
    status: ExecuteStatus,
    processed: u64,
    values: super::Values,
    matrices: BTreeMap<u32, Matrix>,
}
impl Device {
    pub fn execute(
        &mut self,
        r: &mut impl Renderer,
        buffer: &mut ExecuteBuffer,
        viewport: &ViewportObject,
    ) -> super::Result<()> {
        if !self.scene {
            return Err(E::NOT_IN_SCENE);
        }
        let mut run = match buffer.pending.take() {
            Some((dev, vp, run)) if (dev, vp) == (self.id, viewport.id) => run,
            Some(other) => {
                buffer.pending = Some(other);
                return Err(E::INVALID_PARAMETERS);
            }
            None => self.plan_execute(buffer, viewport, None)?,
        };
        while let Some(w) = run.work.get_mut(run.next) {
            let result = match w {
                Work::Draw(packet) => self.finish_packet(r, packet),
                Work::Load(load) => load.issue(r),
            };
            if let Err(e) = result {
                if e == E::from(crate::graphics::RenderError::WouldBlock) {
                    buffer.pending = Some((self.id, viewport.id, run));
                }
                return Err(e);
            }
            run.next += 1;
        }
        for k in run.writes {
            self.state.copy_key(&run.values, k);
        }
        for (key, m) in run.matrices {
            if let Some(slot) = self.matrices.get_mut(&key) {
                *slot = m;
            }
        }
        self.stats.processed_vertices += run.processed;
        buffer.data.status = run.status;
        Ok(())
    }
    pub fn pick(
        &mut self,
        buffer: &ExecuteBuffer,
        viewport: &ViewportObject,
        rect: Rect,
    ) -> super::Result<Vec<PickRecord>> {
        if rect.left >= rect.right || rect.top >= rect.bottom {
            return Err(E::INVALID_PARAMETERS);
        }
        self.picks = self.plan_execute(buffer, viewport, Some(rect))?.picks;
        Ok(self.picks.clone())
    }
    pub fn pick_record_count(&self) -> usize {
        self.picks.len()
    }
    pub fn get_pick_records(&self, records: &mut [PickRecord]) -> super::Result<usize> {
        let n = self.picks.len();
        if records.len() < n {
            return Err(E::INVALID_PARAMETERS);
        }
        records[..n].copy_from_slice(&self.picks);
        Ok(n)
    }
    fn plan_execute(
        &mut self,
        buffer: &ExecuteBuffer,
        vp: &ViewportObject,
        pick: Option<Rect>,
    ) -> super::Result<Execution> {
        if buffer.locked {
            return Err(E::EXECUTE_LOCKED);
        }
        if vp.data.borrow().owner != Some(self.id) {
            return Err(E::INVALID_VIEWPORT);
        }
        if self.recording.is_some() || self.pending.is_some() {
            return Err(E::IN_BEGIN);
        }
        let plan = buffer.decoded().map_err(|_| E::EXECUTE_FAILED)?;
        let original = self.state.clone();
        let original_matrices = self.matrices.clone();
        let mut status = buffer.data.status;
        let mut output = vec![None; buffer.data.vertex_count as usize];
        let bytes = &buffer.bytes[plan.vertices.clone()];
        let target = self.target.render_image()?;
        let mut work = Vec::new();
        let mut picks = Vec::new();
        let mut processed = 0;
        // Validate and plan state changes and work before issuing any GPU commands.
        self.execute_writes = Some(Default::default());
        let outcome = (|| -> super::Result<()> {
            let mut pc = 0;
            'stream: while let Some(instruction) = plan.instructions.get(pc) {
                pc += 1;
                for (i, op) in instruction.operations.iter().enumerate() {
                    match *op {
                        Operation::Exit => break 'stream,
                        Operation::Branch {
                            mask,
                            value,
                            negate,
                            target,
                        } if (status.status & mask == value) != negate => {
                            if let Some(next) = target {
                                pc = next;
                                continue 'stream;
                            }
                        }
                        Operation::Branch { .. } => {}
                        Operation::SetStatus(s) => {
                            status.flags |= s.flags;
                            if s.flags & 1 != 0 {
                                status.status = s.status
                            }
                            if s.flags & 2 != 0 {
                                status.extent = s.extent
                            }
                        }
                        Operation::MatrixLoad {
                            destination,
                            source,
                        } => self.update_matrix(destination, self.matrix_value(source)?)?,
                        Operation::MatrixMultiply {
                            destination,
                            left,
                            right,
                        } => self.update_matrix(
                            destination,
                            super::transform::multiply(
                                self.matrix_value(left)?,
                                self.matrix_value(right)?,
                            ),
                        )?,
                        Operation::SetTransform { state, matrix } => {
                            self.set_transform(state, self.matrix_value(matrix)?)?
                        }
                        Operation::SetRender { state, value } => {
                            self.set_render_state(state, value)?
                        }
                        Operation::SetLight { state, value } => {
                            self.set_light_state(state, value)?
                        }
                        Operation::LoadTexture {
                            destination,
                            source,
                        } => {
                            let d = self
                                .textures
                                .get(&destination)
                                .ok_or(E::INVALID_PARAMETERS)?;
                            let s = self.textures.get(&source).ok_or(E::INVALID_PARAMETERS)?;
                            let (di, si) = (d.texture_image()?, s.texture_image()?);
                            if di.width() != si.width()
                                || di.height() != si.height()
                                || di.format() != si.format()
                            {
                                return Err(E::INVALID_PARAMETERS);
                            }
                            work.push(Work::Load(super::texture::Load::plan(d, s, None, [0, 0])?));
                        }
                        Operation::ProcessVertices {
                            flags,
                            first,
                            destination,
                            count,
                        } => {
                            let kind = match flags & 7 {
                                0 => FVF_VERTEX,
                                1 => FVF_LVERTEX,
                                _ => FVF_TLVERTEX,
                            };
                            let fmt = VertexFormat::new(kind)?;
                            let lights = self.lights_for(&self.state, Some(vp));
                            let mut transform =
                                transform_for(&self.state, vp.get(), &lights, &target);
                            transform.lighting = flags & 7 == 0;
                            let mut extent: Option<[i32; 4]> = None;
                            let mut union = 0;
                            let mut intersection = 0xfff;
                            for n in 0..count as usize {
                                let idx = usize::from(destination) + n;
                                let at = (usize::from(first) + n) * 32;
                                let p = transform.process(fmt.decode_one(&bytes[at..at + 32])?)?;
                                let mut v = p.transformed()?;
                                if flags & 0x10 != 0
                                    && let Some(old) = output[idx]
                                {
                                    let old: InputVertex = old;
                                    v.diffuse = old.diffuse;
                                    v.specular = old.specular;
                                }
                                if flags & 8 != 0 {
                                    let d = super::draw::clip_distances(
                                        &self.state,
                                        &p,
                                        vp.get(),
                                        kind == FVF_TLVERTEX,
                                    );
                                    let mask = super::draw::clip_mask(&d);
                                    union |= mask;
                                    intersection &= mask;
                                    let [x, y, ..] = v.position;
                                    let val = [
                                        x.floor() as i32,
                                        y.floor() as i32,
                                        x.ceil() as i32,
                                        y.ceil() as i32,
                                    ];
                                    extent = Some(extent.map_or(val, |e| {
                                        [
                                            e[0].min(val[0]),
                                            e[1].min(val[1]),
                                            e[2].max(val[2]),
                                            e[3].max(val[3]),
                                        ]
                                    }));
                                }
                                output[idx] = Some(v);
                            }
                            if let Some(e) = extent {
                                status.flags |= 3;
                                status.status =
                                    (status.status & !0x00ff_ffff) | union | intersection << 12;
                                status.extent = e
                            }
                            processed += u64::from(count);
                        }
                        Operation::Point { .. }
                        | Operation::Line(_)
                        | Operation::Triangle { .. }
                        | Operation::Span { .. } => {
                            let (primitive, ids, opcode, stride) = match *op {
                                Operation::Point { first, count } => (
                                    Primitive::Points,
                                    (u32::from(first)..u32::from(first) + u32::from(count))
                                        .map(|v| v as u16)
                                        .collect::<Vec<_>>(),
                                    1,
                                    4,
                                ),
                                Operation::Line(v) => (Primitive::Lines, v.to_vec(), 2, 4),
                                Operation::Triangle { indices, .. } => {
                                    (Primitive::Triangles, indices.to_vec(), 3, 8)
                                }
                                Operation::Span { .. } => return Err(E::UNSUPPORTED),
                                _ => unreachable!(),
                            };
                            let fmt = VertexFormat::new(FVF_TLVERTEX)?;
                            let verts = ids
                                .iter()
                                .map(|&idx| {
                                    let n = usize::from(idx);
                                    if let Some(v) = output[n] {
                                        Ok(v)
                                    } else {
                                        fmt.decode_one(&bytes[n * 32..n * 32 + 32])
                                    }
                                })
                                .collect::<super::Result<Vec<_>>>()?;
                            let packet = self.prepare(
                                &self.state,
                                vp.get(),
                                Some(vp),
                                primitive,
                                verts.iter().copied().map(Ok),
                                None,
                            )?;
                            if let Some(rect) = pick {
                                if let Some(depth) = pick_depth(&packet, rect) {
                                    picks.push(PickRecord {
                                        opcode,
                                        instruction_offset: instruction.offset
                                            + 4
                                            + i as u32 * stride,
                                        depth,
                                    });
                                }
                            } else {
                                work.push(Work::Draw(packet))
                            }
                        }
                    }
                }
            }
            Ok(())
        })();
        let values = std::mem::replace(&mut self.state, original);
        let mut matrices = std::mem::replace(&mut self.matrices, original_matrices);
        matrices.retain(|k, m| self.matrices.get(k) != Some(m));
        let writes = self.execute_writes.take().unwrap();
        outcome?;
        Ok(Execution {
            next: 0,
            writes,
            work,
            picks,
            status,
            processed,
            values,
            matrices,
        })
    }
}
// The pick rectangle clips the projected footprint, so a triangle can hit even
// when every original vertex lies outside it.
fn pick_depth(p: &Packet, rect: Rect) -> Option<f32> {
    let screen = |i: u32| {
        let [x, y, z, w] = p.vertices[i as usize].clip_position;
        [
            ((x / w + 1.) * p.target.width() as f32 - 1.) * 0.5,
            ((1. - y / w) * p.target.height() as f32 - 1.) * 0.5,
            z / w,
        ]
    };
    let arity = match p.primitive {
        Primitive::Points => 1,
        Primitive::Lines => 2,
        _ => 3,
    };
    let mut closest: Option<f32> = None;
    for ids in p.indices.chunks_exact(arity) {
        let mut v: Vec<_> = ids.iter().map(|&i| screen(i)).collect();
        if arity == 3 {
            let [a, b, c] = [v[0], v[1], v[2]];
            let winding = (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0]);
            if winding == 0.
                || matches!(
                    (p.state.cull, winding > 0.),
                    (Cull::Clockwise, true) | (Cull::CounterClockwise, false)
                )
            {
                continue;
            }
        }
        for (axis, limit, sign) in [
            (0, rect.left as f32, 1.),
            (1, rect.top as f32, 1.),
            (0, rect.right as f32, -1.),
            (1, rect.bottom as f32, -1.),
        ] {
            let input = std::mem::take(&mut v);
            let Some(&last) = input.last() else { break };
            let mut a = last;
            for b in input {
                let (x, y) = ((a[axis] - limit) * sign, (b[axis] - limit) * sign);
                if (x < 0.) != (y < 0.) {
                    let t = x / (x - y);
                    v.push(std::array::from_fn(|i| a[i] + t * (b[i] - a[i])))
                }
                if y >= 0. {
                    v.push(b)
                }
                a = b;
            }
        }
        if let Some(z) = v.iter().map(|v| v[2]).reduce(f32::min) {
            closest = Some(closest.map_or(z, |x| x.min(z)))
        }
    }
    closest
}
