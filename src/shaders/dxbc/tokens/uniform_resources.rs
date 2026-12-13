use super::{
    MAX_INSTRUCTIONS, ShaderError, TextureComponent, instruction_length,
    raw::{extended_end, operand_end},
    texture_component,
};
use std::{borrow::Cow, ops::Range};

const MAX_WORDS: usize = MAX_INSTRUCTIONS * 16;

#[derive(Clone, Copy)]
enum Resource {
    Typed {
        dimension: u32,
        component: TextureComponent,
    },
    Raw,
    Structured(u32),
}

#[derive(Default)]
struct Declarations {
    resources: Vec<(u32, Resource)>,
    samplers: Vec<(u32, bool)>,
}

pub(super) struct DynamicOperand<'a> {
    pub(super) words: Range<usize>,
    pub(super) index_header: usize,
    pub(super) relative: &'a [u32],
    pub(super) base: u32,
    /// Sorted (native register, physical slot) pairs.
    pub(super) slots: Vec<(u32, u32)>,
}

struct Dispatch<'a> {
    instruction: &'a [u32],
    operands: Vec<DynamicOperand<'a>>,
    destinations: [&'a [u32]; 2],
    at: usize,
}

pub(super) fn lower(words: &[u32], at: usize) -> Result<Cow<'_, [u32]>, ShaderError> {
    if !words.iter().any(|&token| relative_binding(token)) {
        return Ok(Cow::Borrowed(words));
    }
    let mut declarations = Declarations::default();
    let mut output = None;
    let mut cursor = 0;
    while cursor < words.len() {
        let location = at + cursor * 4;
        let length = instruction_length(words, cursor)
            .ok_or_else(|| ShaderError::invalid(location, "invalid DXBC instruction length"))?;
        let packet = &words[cursor..cursor + length];
        declarations.read(packet, location)?;
        if let Some(dispatch) = declarations.dispatch(packet, location)? {
            let output = output.get_or_insert_with(|| words[..cursor].to_vec());
            dispatch.emit(output, &mut Vec::new())?;
        } else if let Some(output) = &mut output {
            output.extend_from_slice(packet);
        }
        if output.as_ref().is_some_and(|words| words.len() > MAX_WORDS) {
            return Err(ShaderError::unsupported(
                location,
                "DXBC uniform resource expansion exceeds word limit",
            ));
        }
        cursor += length;
    }
    Ok(output.map_or(Cow::Borrowed(words), Cow::Owned))
}

fn relative_binding(token: u32) -> bool {
    matches!((token >> 12) & 255, 6 | 7)
        && (token >> 20) & 3 == 1
        && matches!((token >> 22) & 7, 2 | 3)
}

impl Declarations {
    fn read(&mut self, packet: &[u32], at: usize) -> Result<(), ShaderError> {
        let opcode = packet[0] & 2047;
        match *packet {
            [token, 0x0010_7000, slot, format] if opcode == 88 && slot < 128 => {
                let component = texture_component(format, at)?;
                self.resources.push((
                    slot,
                    Resource::Typed {
                        dimension: (token >> 11) & 31,
                        component,
                    },
                ));
            }
            [_, 0x0010_7000, slot] if opcode == 161 && slot < 128 => {
                self.resources.push((slot, Resource::Raw));
            }
            [_, 0x0010_7000, slot, stride] if opcode == 162 && slot < 128 => {
                self.resources.push((slot, Resource::Structured(stride)));
            }
            [token, 0x0010_6000, slot] if opcode == 90 && slot < 16 && (token >> 11) & 15 <= 1 => {
                self.samplers.push((slot, token & 0x800 != 0));
            }
            _ => {}
        }
        Ok(())
    }

    fn dispatch<'a>(
        &self,
        packet: &'a [u32],
        at: usize,
    ) -> Result<Option<Dispatch<'a>>, ShaderError> {
        let opcode = packet[0] & 2047;
        if !matches!(opcode, 45 | 46 | 61 | 69..=74 | 108..=111 | 121 | 126..=128 | 165 | 167)
            || !packet.iter().any(|&token| relative_binding(token))
        {
            return Ok(None);
        }
        let invalid = || ShaderError::invalid(at, "invalid DXBC uniform resource operand");
        let header = extended_end(packet, 0).ok_or_else(invalid)?;
        let destination_end = operand_end(packet, header).ok_or_else(invalid)?;
        let mut operands = Vec::new();
        let mut files = 0;
        let mut cursor = destination_end;
        while cursor < packet.len() {
            let end = operand_end(packet, cursor).ok_or_else(invalid)?;
            let token = packet[cursor];
            if relative_binding(token) {
                let index_header = extended_end(packet, cursor).ok_or_else(invalid)?;
                let (base, start) = if (token >> 22) & 7 == 3 {
                    (
                        *packet.get(index_header).ok_or_else(invalid)?,
                        index_header + 1,
                    )
                } else {
                    (0, index_header)
                };
                let relative = packet.get(start..end).ok_or_else(invalid)?;
                if !relative_index(relative) {
                    return Err(invalid());
                }
                let file = (token >> 12) & 255;
                if files & (1 << file) != 0 {
                    return Err(invalid());
                }
                files |= 1 << file;
                let slots = if file == 6 {
                    self.sampler_slots(opcode)
                } else {
                    self.resource_slots(opcode, &packet[1..header], at)?
                };
                if slots.is_empty() {
                    return Err(ShaderError::unsupported(
                        at,
                        "DXBC uniform resource has no compatible declared slots",
                    ));
                }
                operands.push(DynamicOperand {
                    words: cursor..end,
                    index_header,
                    relative,
                    base,
                    slots: slots.into_iter().map(|s| (s, s)).collect(),
                });
            }
            cursor = end;
        }
        Ok((!operands.is_empty()).then_some(Dispatch {
            instruction: packet,
            operands,
            destinations: [&packet[header..destination_end], &[]],
            at,
        }))
    }

    fn sampler_slots(&self, opcode: u32) -> Vec<u32> {
        let compare = matches!(opcode, 70 | 71 | 126 | 128);
        let mut slots: Vec<_> = self
            .samplers
            .iter()
            .filter_map(|&(slot, comparison)| (comparison == compare).then_some(slot))
            .collect();
        slots.sort_unstable();
        slots.dedup();
        slots
    }

    fn resource_slots(
        &self,
        opcode: u32,
        extensions: &[u32],
        at: usize,
    ) -> Result<Vec<u32>, ShaderError> {
        let shape = extensions
            .iter()
            .find(|&&token| token & 63 == 2)
            .map(|&token| ((token >> 6) & 31, (token >> 11) & 4095));
        let component = extensions
            .iter()
            .find(|&&token| token & 63 == 3)
            .map(|&token| texture_component((token >> 6) & 65535, at))
            .transpose()?;
        let mut slots = Vec::new();
        for &(slot, resource) in &self.resources {
            let compatible = match (opcode, resource) {
                (121 | 165, Resource::Raw) => shape.is_none_or(|(dimension, _)| dimension == 11),
                (121 | 167, Resource::Structured(stride)) => {
                    shape.is_none_or(|shape| shape == (12, stride))
                }
                (
                    45 | 121,
                    Resource::Typed {
                        dimension: 1,
                        component: data,
                    },
                ) => {
                    shape.is_none_or(|shape| shape == (1, 0))
                        && component.is_none_or(|value| value == data)
                }
                (
                    45 | 46 | 61 | 69..=74 | 108..=111 | 126..=128,
                    Resource::Typed {
                        dimension,
                        component: data,
                    },
                ) => {
                    let multisampled = matches!(dimension, 4 | 9);
                    let sample_kind_matches = match opcode {
                        46 | 110 | 111 => multisampled,
                        61 => true,
                        _ => !multisampled,
                    };
                    dimension != 1
                        && sample_kind_matches
                        && shape.is_some_and(|shape| shape == (dimension, 0))
                        && component.is_none_or(|value| value == data)
                }
                _ => false,
            };
            if compatible {
                slots.push(slot);
            }
        }
        slots.sort_unstable();
        slots.dedup();
        Ok(slots)
    }
}

/// SM5.1 knows the precise range and selector from each declaration.
/// Keep unrelated declarations out of the generated switch, including when
/// both a sampler and a resource use the same index.
pub(super) fn expand_array(
    instruction: &[u32],
    operands: Vec<DynamicOperand<'_>>,
    at: usize,
    output: &mut Vec<u32>,
) -> Result<(), ShaderError> {
    let invalid = || ShaderError::invalid(at, "invalid SM5.1 resource selection");
    let first = extended_end(instruction, 0).ok_or_else(invalid)?;
    let opcode = instruction[0] & 2047;
    let count = match opcode {
        164 | 166 | 168..=177 => 0,
        45 | 46 | 61 | 69..=74 | 108..=111 | 121 | 126..=128 | 163 | 165 | 167 | 178..=189 => 1,
        _ if super::feedback_opcode(opcode).is_some() => 2,
        _ => return Err(invalid()),
    };
    let mut destinations = [&[][..]; 2];
    let mut start = first;
    for destination in &mut destinations[..count] {
        let end = operand_end(instruction, start).ok_or_else(invalid)?;
        if (instruction[start] >> 12) & 255 != 13 {
            *destination = &instruction[start..end];
        }
        start = end;
    }
    if operands.len() > 2 || operands.iter().any(|op| op.relative.is_empty()) {
        return Err(invalid());
    }
    Dispatch {
        instruction,
        operands,
        destinations,
        at,
    }
    .emit(output, &mut Vec::new())
}

fn relative_index(words: &[u32]) -> bool {
    match *words {
        [token, _] => token & !0x30 == 0x0010_000a,
        [token, _, _] => token & !0x30 == 0x0020_300a,
        _ => false,
    }
}

impl<'a> Dispatch<'a> {
    fn emit(
        &self,
        output: &mut Vec<u32>,
        selected: &mut Vec<(&'a [u32], u32)>,
    ) -> Result<(), ShaderError> {
        let value = |operand: &DynamicOperand<'_>| {
            selected
                .iter()
                .find_map(|&(relative, value)| (relative == operand.relative).then_some(value))
        };
        let next = self
            .operands
            .iter()
            .find(|operand| value(operand).is_none());
        let Some(next) = next else {
            // Independent texture and sampler selectors can produce 2048
            // leaves. Patch directly in the bounded output for each one.
            let at = output.len();
            let mut start = 0;
            for operand in &self.operands {
                let slot = operand.base.wrapping_add(value(operand).unwrap());
                let Ok(i) = operand
                    .slots
                    .binary_search_by_key(&slot, |&(logical, _)| logical)
                else {
                    output.truncate(at);
                    return self.emit_default(output);
                };
                let slot = operand.slots[i].1;
                let token = output.len() + operand.words.start - start;
                self.append(output, &self.instruction[start..operand.index_header])?;
                output[token] &= !0x01c0_0000;
                self.append(output, &[slot])?;
                start = operand.words.end;
            }
            self.append(output, &self.instruction[start..])?;
            output[at] = (output[at] & 0x80ff_ffff) | ((output.len() - at) as u32) << 24;
            return Ok(());
        };
        self.append(output, &[0x4c | ((1 + next.relative.len()) as u32) << 24])?;
        self.append(output, next.relative)?;
        for &(slot, _) in &next.slots {
            let value = slot.wrapping_sub(next.base);
            self.append(output, &[0x0300_0006, 0x4001, value])?;
            selected.push((next.relative, value));
            self.emit(output, selected)?;
            selected.pop();
            self.append(output, &[0x0100_0002])?;
        }
        self.append(output, &[0x0100_000a])?;
        self.emit_default(output)?;
        self.append(output, &[0x0100_0002, 0x0100_0017])
    }

    fn emit_default(&self, output: &mut Vec<u32>) -> Result<(), ShaderError> {
        // A missing selector produces zero data and an unmapped status.
        // Stores and explicitly null destinations have no register to write.
        for (destination, value) in self.destinations.into_iter().zip([0, u32::MAX]) {
            if !destination.is_empty() {
                self.append(output, &[54 | ((3 + destination.len()) as u32) << 24])?;
                self.append(output, destination)?;
                self.append(output, &[0x4001, value])?;
            }
        }
        Ok(())
    }

    fn append(&self, output: &mut Vec<u32>, words: &[u32]) -> Result<(), ShaderError> {
        if output.len() + words.len() > MAX_WORDS {
            return Err(ShaderError::unsupported(
                self.at,
                "DXBC uniform resource expansion exceeds word limit",
            ));
        }
        output.extend_from_slice(words);
        Ok(())
    }
}

#[test]
fn shared_selector_discards_partial_operands_on_an_unmapped_second_slot() {
    let relative = &[0x0010_000a, 0];
    let mut dispatch = Dispatch {
        instruction: &[
            0x0900_0045,
            0x0090_7000,
            2,
            relative[0],
            relative[1],
            0x0090_6000,
            3,
            relative[0],
            relative[1],
        ],
        operands: vec![
            DynamicOperand {
                words: 1..5,
                index_header: 2,
                relative,
                base: 2,
                slots: vec![(2, 10)],
            },
            DynamicOperand {
                words: 5..9,
                index_header: 6,
                relative,
                base: 3,
                slots: vec![(4, 11)],
            },
        ],
        destinations: [&[]; 2],
        at: 0,
    };
    let mut out = vec![0xface];
    let mut selected = vec![(&relative[..], 0)];
    dispatch.emit(&mut out, &mut selected).unwrap();
    assert_eq!(out, [0xface]);
    dispatch.operands[1].base = 4;
    dispatch.emit(&mut out, &mut selected).unwrap();
    assert_eq!(out, [0xface, 0x0500_0045, 0x0010_7000, 10, 0x0010_6000, 11]);
}
