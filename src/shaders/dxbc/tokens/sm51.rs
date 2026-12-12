//! SM5.1 IDs name a range, not a register. Allocate compact backend slots
//! independently per stage/file and retain the native location for PSO linking.
use super::{
    CUSTOM_DATA, MAX_CONSTANT_SLOTS, MAX_INSTRUCTIONS, ShaderError, instruction_length,
    raw::{extended_end, operand_end},
};
use crate::shaders::dxbc::{UAV_SLOTS, container::Parts};
use std::{borrow::Cow, collections::BTreeMap};

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(crate) enum File {
    Cbv,
    Srv,
    Uav,
    Sampler,
}

impl File {
    fn operand(token: u32) -> Option<Self> {
        Some(match (token >> 12) & 255 {
            6 => Self::Sampler,
            7 => Self::Srv,
            8 => Self::Cbv,
            30 => Self::Uav,
            _ => return None,
        })
    }
    fn limit(self) -> usize {
        match self {
            Self::Cbv => MAX_CONSTANT_SLOTS,
            Self::Srv => 128,
            Self::Uav => UAV_SLOTS,
            Self::Sampler => 16,
        }
    }
}

#[derive(Default)]
pub(crate) struct Registers([Vec<(u32, u32)>; 4]);

impl Registers {
    pub(crate) fn location(&self, file: File, slot: u32) -> (u32, u32) {
        self.0[file as usize]
            .get(slot as usize)
            .copied()
            .unwrap_or((slot, 0))
    }
}

struct Range<'a> {
    file: File,
    space: u32,
    low: u32,
    high: u32,
    declaration: &'a [u32],
    insert: usize,
    used: BTreeMap<u32, u32>,
    dynamic: bool,
}

impl Range<'_> {
    fn emit(&self, slot: u32, output: &mut Vec<u32>) {
        let d = self.declaration;
        let length = d.len() - 3;
        let dimensions = if self.file == File::Cbv { 2 } else { 1 };
        output.extend([
            (d[0] & 0x00ff_ffff) | (length as u32) << 24,
            (d[1] & 0x000f_ffff) | dimensions << 20,
            slot,
        ]);
        output.extend_from_slice(&d[5..d.len() - 1]);
    }

    fn index(
        &mut self,
        registers: &mut Registers,
        index: u32,
        at: usize,
    ) -> Result<u32, ShaderError> {
        if index < self.low || index > self.high {
            return Err(ShaderError::invalid(
                at,
                "DXBC register outside declared range",
            ));
        }
        if let Some(slot) = self.used.get(&index) {
            return Ok(*slot);
        }
        let slots = &mut registers.0[self.file as usize];
        if slots.len() == self.file.limit() {
            return Err(ShaderError::unsupported(at, "DXBC register file capacity"));
        }
        let slot = slots.len() as u32;
        slots.push((index, self.space));
        self.used.insert(index, slot);
        Ok(slot)
    }
}

pub(crate) fn registers(bytes: &[u8]) -> Result<(Cow<'_, [u8]>, Registers), ShaderError> {
    let parts = Parts::parse(bytes)?;
    let Some((chunk, tag)) = parts.program else {
        return Err(ShaderError::unsupported(0, "no tokenized DXBC program"));
    };
    if tag == b"DXIL" {
        let words = super::super::dxil::translate(&parts, chunk)?;
        let (lowered, registers) = lower(&words, chunk.offset)?;
        return Ok((
            Cow::Owned(parts.with_specialized_program(bytes, &lowered)?),
            registers,
        ));
    }
    let version = chunk.word(0)?;
    if version & 0xffff != 0x51 {
        return Ok((Cow::Borrowed(bytes), Registers::default()));
    }
    if chunk.bytes.len() > MAX_INSTRUCTIONS * 16 * 4 || parts.class_linkage()?.is_some() {
        return Err(ShaderError::unsupported(
            chunk.offset,
            "SM5.1 program size or class linkage",
        ));
    }
    if chunk.word(4)? as usize != chunk.bytes.len() / 4 || !chunk.bytes.len().is_multiple_of(4) {
        return Err(ShaderError::invalid(chunk.offset, "SM5.1 program length"));
    }
    let words = chunk
        .bytes
        .chunks_exact(4)
        .map(|b| u32::from_le_bytes(b.try_into().unwrap()))
        .collect::<Vec<_>>();
    let (lowered, registers) = lower(&words, chunk.offset)?;
    Ok((
        Cow::Owned(parts.with_specialized_program(bytes, &lowered)?),
        registers,
    ))
}

fn lower(words: &[u32], offset: usize) -> Result<(Vec<u32>, Registers), ShaderError> {
    let mut registers = Registers::default();
    let mut ranges = Vec::<Range>::new();
    let mut ids = BTreeMap::new();
    let mut body = vec![words[0] - 1, 0];
    let mut cursor = 2;
    while cursor < words.len() {
        let at = offset + 4 * cursor;
        let invalid = || ShaderError::invalid(at, "malformed SM5.1 descriptor operand");
        let length = instruction_length(words, cursor).ok_or_else(invalid)?;
        let packet = &words[cursor..cursor + length];
        cursor += length;
        let opcode = packet[0] & 2047;
        let declaration = match opcode {
            88 | 162 => Some((File::Srv, 7)),
            161 => Some((File::Srv, 6)),
            89 => Some((File::Cbv, 7)),
            90 => Some((File::Sampler, 6)),
            156 | 158 => Some((File::Uav, 7)),
            157 => Some((File::Uav, 6)),
            _ => None,
        };
        if let Some((file, len)) = declaration {
            if length != len
                || packet[0] >> 31 != 0
                || packet[1] >> 20 != 3
                || File::operand(packet[1]) != Some(file)
            {
                return Err(invalid());
            }
            let (id, low, high, space) = (packet[2], packet[3], packet[4], packet[len - 1]);
            if low > high
                || space >= 0xffff_fff0
                || ids.insert((file, id), ranges.len()).is_some()
                || ranges
                    .iter()
                    .any(|r| r.file == file && r.space == space && r.low <= high && low <= r.high)
            {
                return Err(invalid());
            }
            if ranges.len() >= 256 {
                return Err(ShaderError::unsupported(at, "SM5.1 descriptor range count"));
            }
            ranges.push(Range {
                file,
                space,
                low,
                high,
                declaration: packet,
                insert: body.len(),
                used: BTreeMap::new(),
                dynamic: false,
            });
            continue;
        }
        if matches!(opcode,CUSTOM_DATA | 91..=106 | 113..=116 | 143..=155 | 159..=160 | 206) {
            body.extend_from_slice(packet);
            continue;
        }
        let start = body.len();
        let mut pos = extended_end(packet, 0).ok_or_else(invalid)?;
        body.extend_from_slice(&packet[..pos]);
        while pos < length {
            let end = operand_end(packet, pos).ok_or_else(invalid)?;
            let token = packet[pos];
            if let Some(file) = File::operand(token) {
                let dim = if file == File::Cbv { 3 } else { 2 };
                if token >> 20 & 3 != dim
                    || token >> 22 & 7 != 0
                    || dim == 2 && token >> 28 & 7 != 0
                {
                    return Err(invalid());
                }
                let first = extended_end(packet, pos).ok_or_else(invalid)?;
                let id = *packet.get(first).ok_or_else(invalid)?;
                let range = &mut ranges[*ids.get(&(file, id)).ok_or_else(invalid)?];
                let mode = (token >> 25) & 7;
                let mut operand = (token & 0x000f_ffff)
                    | (dim - 1) << 20
                    | ((token >> 25) & 63) << 22
                    | (token & 0x8000_0000);
                let index = match mode {
                    0 => range.index(&mut registers, packet[first + 1], at)?,
                    2 | 3 if matches!(file, File::Srv | File::Sampler | File::Cbv) => {
                        if range.high - range.low >= file.limit() as u32 || range.high == u32::MAX {
                            return Err(ShaderError::unsupported(
                                at,
                                "unbounded dynamic SM5.1 descriptor index",
                            ));
                        }
                        range.dynamic = true;
                        for index in range.low..=range.high {
                            range.index(&mut registers, index, at)?;
                        }
                        operand |= 1 << 22;
                        let base = if mode == 2 { 0 } else { packet[first + 1] };
                        base.wrapping_sub(range.low)
                            .wrapping_add(range.used[&range.low])
                    }
                    _ => return Err(ShaderError::unsupported(at, "SM5.1 descriptor index mode")),
                };
                body.push(operand);
                body.extend_from_slice(&packet[pos + 1..first]);
                body.push(index);
                body.extend_from_slice(&packet[first + if mode == 2 { 1 } else { 2 }..end]);
            } else {
                body.extend_from_slice(&packet[pos..end]);
            }
            pos = end;
        }
        body[start] = (body[start] & 0x80ff_ffff) | ((body.len() - start) as u32) << 24;
    }
    let mut result = Vec::with_capacity(body.len());
    let mut pos = 0;
    for range in &mut ranges {
        // A dense declaration is only required for dynamically selected arrays.
        if range.used.is_empty() {
            range.index(&mut registers, range.low, offset)?;
        }
        if range.dynamic
            && !range
                .used
                .values()
                .copied()
                .eq((range.used[&range.low]..).take(range.used.len()))
        {
            return Err(ShaderError::unsupported(
                offset,
                "non-contiguous dynamic SM5.1 register range",
            ));
        }
        result.extend_from_slice(&body[pos..range.insert]);
        for &slot in range.used.values() {
            range.emit(slot, &mut result);
        }
        pos = range.insert;
    }
    result.extend_from_slice(&body[pos..]);
    result[1] = result.len() as u32;
    Ok((result, registers))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sparse_register_spaces_and_absolute_range_checks() {
        #[rustfmt::skip]
        let mut program=[
            0x0005_0051,19,
            0x0700_009e,0x0031_e000,91,200,250,4,9,
            0x0900_00a8,0x0021_e012,91,205,0x0002_000a,0x0000_4001,0,0x0010_000a,0,
            0x0100_003e,
        ];
        let (out, slots) = lower(&program, 0).unwrap();
        assert_eq!(out[0], 0x0005_0050);
        assert_eq!(
            &out[2..9],
            &[0x0400_009e, 0x0011_e000, 0, 4, 0x0800_00a8, 0x0011_e012, 0]
        );
        assert_eq!(slots.location(File::Uav, 0), (205, 9));
        for index in [199, 251] {
            program[12] = index;
            assert!(lower(&program, 0).is_err());
        }
        program[6] = u32::MAX;
        assert_eq!(
            lower(&program, 0).unwrap().1.location(File::Uav, 0),
            (251, 9)
        );
        program[11] = 9;
        assert!(lower(&program, 0).is_err());
    }
}
