use crate::direct3d::Primitive;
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
    pub draw_run: Option<DrawRun>,
}

// A purely structural remap stays valid when processed vertices or device
// matrices change. Per-record operations remain available to picking.
#[derive(Clone, Debug)]
pub(super) struct DrawRun {
    pub primitive: Primitive,
    pub sources: Vec<u16>,
    pub indices: Vec<u16>,
}

impl DrawRun {
    pub(super) fn new(ops: &[Operation], mapping: &mut [u16]) -> Option<Self> {
        let primitive = match ops.first()? {
            Operation::Triangle { .. } => Primitive::Triangles,
            Operation::Line(_) => Primitive::Lines,
            Operation::Point { .. } => Primitive::Points,
            _ => return None,
        };
        let mut run = Self {
            primitive,
            sources: Vec::new(),
            indices: Vec::new(),
        };
        let mut valid = true;
        for op in ops {
            match op {
                Operation::Triangle { indices, flags } if !(1..30).contains(&(flags & 31)) => {
                    indices.iter().for_each(|&id| run.push(id, mapping))
                }
                Operation::Line(indices) => indices.iter().for_each(|&id| run.push(id, mapping)),
                Operation::Point { first, count } => {
                    for id in u32::from(*first)..u32::from(*first) + u32::from(*count) {
                        run.push(id as u16, mapping);
                    }
                }
                _ => {
                    valid = false;
                    break;
                }
            }
        }
        for &id in &run.sources {
            mapping[usize::from(id)] = u16::MAX;
        }
        valid.then_some(run)
    }
    fn push(&mut self, id: u16, mapping: &mut [u16]) {
        let index = &mut mapping[usize::from(id)];
        if *index == u16::MAX {
            *index = self.sources.len() as u16;
            self.sources.push(id);
        }
        self.indices.push(*index);
    }
}
#[derive(Clone, Debug)]
pub(super) struct ExecutePlan {
    pub instructions: Vec<Instruction>,
    pub vertices: Range<usize>,
}

pub(super) fn decode(bytes: &[u8], data: ExecuteData) -> Result<Arc<ExecutePlan>, ExecuteFault> {
    scan(bytes, data, Err)
}

pub(super) fn scan(
    bytes: &[u8],
    data: ExecuteData,
    mut report: impl FnMut(ExecuteFault) -> Result<(), ExecuteFault>,
) -> Result<Arc<ExecutePlan>, ExecuteFault> {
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
    let mut vertex_map = Vec::new();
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
            _ => usize::MAX,
        };
        cursor += 4;
        let end = cursor + record_size * count;
        let records = packet.get(cursor..end).ok_or_else(|| failure(at))?;
        total += count.max(1);
        if total > MAX_RECORDS {
            return Err(failure(at));
        }
        if record_size != expected || opcode == 11 && count != 0 {
            report(failure(at))?;
            cursor = end;
            continue;
        }
        let mut operations = Vec::with_capacity(count.max(usize::from(opcode == 11)));
        if opcode == 11 {
            operations.push(Operation::Exit);
        } else {
            for (index, record) in records.chunks_exact(record_size).enumerate() {
                match decode_operand(opcode, record, data.vertex_count, at, end) {
                    Some(op) => operations.push(op),
                    None => report(failure(cursor + index * record_size))?,
                }
            }
        }
        boundaries.insert(at, plan.len());
        let draw_run = if matches!(opcode, 2 | 3) && operations.len() > 1 {
            vertex_map.resize(data.vertex_count as usize, u16::MAX);
            DrawRun::new(&operations, &mut vertex_map)
        } else {
            None
        };
        plan.push(Instruction {
            draw_run,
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
        report(failure(cursor))?;
    }
    for entry in &mut plan {
        for operation in &mut entry.operations {
            if let Operation::Branch {
                target: Some(target),
                ..
            } = operation
            {
                match boundaries.get(target) {
                    Some(&index) => *target = index,
                    None => report(fault(entry.offset))?,
                }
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
