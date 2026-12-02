use super::{ClassBinding, ClassLinkage, program::Packet};
use crate::shaders::{
    ShaderError,
    dxbc::tokens::{
        Op,
        raw::{extended_end, operand_end},
    },
};
use std::collections::BTreeMap;

#[derive(Clone, Copy)]
pub(super) struct MemberRange {
    pub file: u32,
    pub start: u32,
    pub count: u32,
}

#[derive(Clone, Copy, Default)]
struct Fact {
    value: Option<u32>,
    member: Option<MemberRange>,
}

#[derive(Clone, Default)]
pub(super) struct KnownTemps(BTreeMap<u32, [Fact; 4]>);

impl KnownTemps {
    pub(super) fn assume(&mut self, operand: &[u32], value: u32) {
        if let Some((register, lane)) = scalar_temp(operand) {
            self.0.entry(register).or_default()[lane].value = Some(value);
        }
    }

    pub(super) fn clear(&mut self) {
        self.0.clear();
    }

    fn fact(&self, operand: &[u32]) -> Option<Fact> {
        let (register, lane) = scalar_temp(operand)?;
        Some(self.0.get(&register)?[lane])
    }

    pub(super) fn scalar(&self, operand: &[u32]) -> Option<u32> {
        self.fact(operand)?.value
    }

    pub(super) fn observe(&mut self, words: &[u32], members: [Option<MemberRange>; 4]) {
        let opcode = words[0] & 2047;
        let Some(count) = Op::destination_count(opcode) else {
            self.clear();
            return;
        };
        let Some(mut start) = extended_end(words, 0) else {
            return;
        };
        for _ in 0..count {
            let Some(end) = operand_end(words, start) else {
                self.clear();
                return;
            };
            let token = words[start];
            if token & 0x7fff_ff0f == 0x0010_0002 {
                let slot = words[end - 1];
                let values = if token >> 31 == 0 {
                    self.result(words, opcode, end, members)
                } else {
                    [Fact::default(); 4]
                };
                self.record_write(slot, (token >> 4) & 15, values);
            }
            start = end;
        }
    }

    fn result(
        &self,
        words: &[u32],
        opcode: u32,
        end: usize,
        members: [Option<MemberRange>; 4],
    ) -> [Fact; 4] {
        match (opcode, words[0] & 0x00ff_f800) {
            (54, 0) => self.values(&words[end..], members),
            (30, 0) if let Some(second) = operand_end(words, end) => {
                let left = self.values(&words[end..second], [None; 4]);
                let right = self.values(&words[second..], [None; 4]);
                std::array::from_fn(|lane| {
                    let (left, right) = (left[lane], right[lane]);
                    Fact {
                        value: left.value.zip(right.value).map(|(a, b)| a.wrapping_add(b)),
                        member: match (left.member, right.member) {
                            (Some(member), None) | (None, Some(member)) => Some(member),
                            _ => None,
                        },
                    }
                })
            }
            _ => [Fact::default(); 4],
        }
    }

    fn record_write(&mut self, slot: u32, mask: u32, values: [Fact; 4]) {
        let target = if values.iter().any(|fact| fact.is_known()) {
            self.0.entry(slot).or_default()
        } else if let Some(target) = self.0.get_mut(&slot) {
            target
        } else {
            return;
        };
        for (lane, value) in values.into_iter().enumerate() {
            if mask & (1 << lane) != 0 {
                target[lane] = value;
            }
        }
        if !target.iter().any(|fact| fact.is_known()) {
            self.0.remove(&slot);
        }
    }

    fn values(&self, operand: &[u32], members: [Option<MemberRange>; 4]) -> [Fact; 4] {
        let none = [Fact::default(); 4];
        let Some(&token) = operand.first() else {
            return none;
        };
        if token >> 31 != 0 {
            return none;
        }
        let values = match *operand {
            [0x4001, value] => {
                return [Fact {
                    value: Some(value),
                    member: None,
                }; 4];
            }
            [_, x, y, z, w] if token & 0xffff_f000 == 0x4000 => {
                let values = [x, y, z, w];
                std::array::from_fn(|lane| Fact {
                    value: Some(values[lane]),
                    member: members[lane],
                })
            }
            [_, register] if token & 0xffff_f000 == 0x0010_0000 => {
                self.0.get(&register).copied().unwrap_or_default()
            }
            _ => return none,
        };
        match (token >> 2) & 3 {
            0 => values,
            1 => std::array::from_fn(|i| values[((token >> (4 + 2 * i)) & 3) as usize]),
            2 => [values[((token >> 4) & 3) as usize]; 4],
            _ => none,
        }
    }
}

impl Fact {
    fn is_known(self) -> bool {
        self.value.is_some() || self.member.is_some()
    }
}

pub(super) struct MemberSwitch<'a> {
    pub selection: &'a [u32],
    pub base: u32,
    pub range: MemberRange,
    pub destination: &'a [u32],
}

pub(super) fn member_switch<'a>(
    packet: Packet<'a>,
    temps: &KnownTemps,
) -> Option<MemberSwitch<'a>> {
    if !matches!(packet.opcode(), 45 | 46 | 61 | 69..=74 | 108 | 109 | 121 | 126..=128) {
        return None;
    }
    let destination = extended_end(packet.words, 0)?;
    let mut start = operand_end(packet.words, destination)?;
    let destination = &packet.words[destination..start];
    while start < packet.words.len() {
        let end = operand_end(packet.words, start)?;
        let operand = &packet.words[start..end];
        let token = operand[0];
        let file = (token >> 12) & 255;
        let dimensions = (token >> 20) & 3;
        let kind = (token >> 22) & 7;
        start = end;
        if !matches!(file, 6 | 7) || dimensions != 1 || !matches!(kind, 2 | 3) {
            continue;
        }
        let index = extended_end(operand, 0)?;
        let (base, selection) = if kind == 3 {
            (*operand.get(index)?, operand.get(index + 1..)?)
        } else {
            (0, operand.get(index..)?)
        };
        if let Some(Fact {
            value: None,
            member: Some(range),
        }) = temps.fact(selection)
            && range.file == file
        {
            return Some(MemberSwitch {
                selection,
                base,
                range,
                destination,
            });
        }
    }
    None
}

fn scalar_temp(operand: &[u32]) -> Option<(u32, usize)> {
    let &[token, register] = operand else {
        return None;
    };
    (token & !0x30 == 0x0010_000a).then_some((register, ((token >> 4) & 3) as usize))
}

pub(super) fn immediate_index(
    words: &[u32],
    representation: u32,
    temps: &KnownTemps,
) -> Option<u32> {
    match (representation, words) {
        (0, &[value]) => Some(value),
        (2, words) => temps.scalar(words),
        (3, &[base, ref words @ ..]) => Some(base.wrapping_add(temps.scalar(words)?)),
        _ => None,
    }
}

#[derive(Default)]
pub(super) struct ResourceDecls {
    constants: BTreeMap<u32, (u32, bool)>,
    class_constant_slots: bool,
    old_constants: BTreeMap<u32, usize>,
    old_temps: Vec<usize>,
    resources: BTreeMap<u32, Option<(u32, u32)>>,
    samplers: BTreeMap<u32, Option<bool>>,
}

impl ResourceDecls {
    fn runtime_class_constants(
        &mut self,
        linkage: &ClassLinkage,
        bindings: &[ClassBinding],
    ) -> bool {
        if self.class_constant_slots {
            return true;
        }
        for binding in bindings {
            let count = linkage.types[binding.type_id as usize].constants;
            if count == 0 {
                continue;
            }
            let offsets = binding.offsets;
            let entry = self.constants.entry(offsets.constant_buffer).or_default();
            entry.0 = entry.0.max(offsets.constant_vector + count);
            entry.1 = true;
            self.class_constant_slots = true;
        }
        self.class_constant_slots
    }

    pub(super) fn declaration(&mut self, packet: Packet<'_>, offset: usize) {
        match *packet.words {
            [0x0200_0068, _] => self.old_temps.push(offset),
            [_, 0x0020_8e46, slot, _] if packet.opcode() == 89 => {
                self.old_constants.insert(slot, offset);
            }
            [_, 0x0010_7000, slot, ..] if matches!(packet.opcode(), 88 | 161 | 162) => {
                self.resources.insert(slot, None);
            }
            [_, 0x0010_6000, slot] if packet.opcode() == 90 => {
                self.samplers.insert(slot, None);
            }
            _ => {}
        }
    }

    pub(super) fn rewrite(
        &mut self,
        packet: Packet<'_>,
        operand: &[u32],
        temps: &KnownTemps,
        class_offsets: Option<(&ClassLinkage, &[ClassBinding])>,
        output: &mut Vec<u32>,
    ) -> Result<(), ShaderError> {
        let token = operand[0];
        let dimensions = (token >> 20) & 3;
        let file = (token >> 12) & 255;
        let representation = (token >> 22) & 7;
        if representation == 0 || !matches!((file, dimensions), (6 | 7, 1) | (8, 2)) {
            output.extend_from_slice(operand);
            return Ok(());
        }
        let start = extended_end(operand, 0).unwrap();
        let first = start + usize::from(representation == 3);
        let end = match representation {
            2 | 3 => operand_end(operand, first),
            _ => None,
        }
        .ok_or_else(|| packet.invalid("invalid DXBC class resource index"))?;
        let Some(slot) = immediate_index(&operand[start..end], representation, temps) else {
            // Both class and global ranges keep their runtime selection for the shared parser.
            if (file == 8
                && class_offsets.is_some_and(|(linkage, bindings)| {
                    self.runtime_class_constants(linkage, bindings)
                }))
                || (representation == 3 && self.declared(file, operand[start]))
            {
                output.extend_from_slice(operand);
                return Ok(());
            }
            return Err(ShaderError::unsupported(
                packet.offset,
                "unresolved DXBC class resource slot",
            ));
        };
        let mut replacement = token & !0x01c0_0000;
        if file == 8 && slot < 14 {
            let representation = (token >> 25) & 7;
            let register = immediate_index(&operand[end..], representation, temps);
            let registers = match register {
                Some(register) if register < 4096 => register + 1,
                Some(_) => return Err(packet.invalid("DXBC class constant vector is out of range")),
                None => 4096,
            };
            let entry = self.constants.entry(slot).or_default();
            entry.0 = entry.0.max(registers);
            entry.1 |= register.is_none();
            if register.is_some() {
                replacement &= !0x0e00_0000;
            }
            output.push(replacement);
            output.extend_from_slice(&operand[1..start]);
            output.push(slot);
            if let Some(register) = register {
                output.push(register);
            } else {
                output.extend_from_slice(&operand[end..]);
            }
            return Ok(());
        }
        if file == 6 && slot < 16 {
            let comparison = matches!(packet.opcode(), 70 | 71 | 126 | 128);
            match self.samplers.entry(slot).or_insert(Some(comparison)) {
                Some(previous) if *previous != comparison => {
                    return Err(packet.invalid("conflicting DXBC class sampler use"));
                }
                _ => {}
            }
        } else if file == 7 && slot < 128 {
            if !matches!(self.resources.get(&slot), Some(None)) {
                let header = extended_end(packet.words, 0).unwrap();
                let extensions = &packet.words[1..header];
                let dimension = extensions
                    .iter()
                    .find(|&&word| word & 63 == 2)
                    .map(|word| (word >> 6) & 31);
                let format = extensions
                    .iter()
                    .find(|&&word| word & 63 == 3)
                    .map(|word| (word >> 6) & 65535);
                let shape = dimension.zip(format).ok_or_else(|| {
                    packet.invalid("DXBC class texture missing extended resource type")
                })?;
                if self.resources.entry(slot).or_insert(Some(shape)) != &Some(shape) {
                    return Err(packet.invalid("conflicting DXBC class texture types"));
                }
            }
        } else {
            return Err(packet.invalid("DXBC class binding exceeds resource slots"));
        }
        output.push(replacement);
        output.extend_from_slice(&operand[1..start]);
        output.push(slot);
        Ok(())
    }

    fn declared(&self, file: u32, slot: u32) -> bool {
        match file {
            6 => matches!(self.samplers.get(&slot), Some(None)),
            7 => matches!(self.resources.get(&slot), Some(None)),
            8 => self.old_constants.contains_key(&slot),
            _ => false,
        }
    }

    pub(super) fn add_missing(self, words: &mut Vec<u32>, required_temps: u32) {
        let mut declarations = Vec::new();
        if required_temps != 0 {
            if self.old_temps.is_empty() {
                declarations.extend([0x0200_0068, required_temps]);
            }
            for offset in self.old_temps {
                words[offset + 1] = required_temps;
            }
        }
        for (slot, (registers, dynamic)) in self.constants {
            let flags = u32::from(dynamic) << 11;
            if let Some(offset) = self.old_constants.get(&slot).copied() {
                words[offset] |= flags;
                if words[offset + 3] != 0 {
                    words[offset + 3] = words[offset + 3].max(registers);
                }
            } else {
                declarations.extend([0x0400_0059 | flags, 0x0020_8e46, slot, registers]);
            }
        }
        for (slot, shape) in self.resources {
            if let Some((dimension, format)) = shape {
                declarations.extend([0x0400_0058 | (dimension << 11), 0x0010_7000, slot, format]);
            }
        }
        for (slot, comparison) in self.samplers {
            if let Some(comparison) = comparison {
                declarations.extend([
                    0x0300_005a | (u32::from(comparison) << 11),
                    0x0010_6000,
                    slot,
                ]);
            }
        }
        // Hull shaders introduce global declarations with hs_decls.
        let start = 2 + usize::from(words.get(2).is_some_and(|token| token & 2047 == 113));
        words.splice(start..start, declarations);
    }
}
