use super::{
    ClassBinding, ClassLinkage, MAX_INTERFACES, ReservedSlots,
    program_resources::{
        KnownTemps, MemberRange, MemberSwitch, ResourceDecls, immediate_index, member_switch,
    },
};
use crate::shaders::{
    ShaderError,
    dxbc::{
        container::{Chunk, Parts},
        tokens::CLASS_OFFSET_DECLARATION,
    },
};
use std::collections::{BTreeMap, BTreeSet};

const MAX_WORDS: usize = 65_536 * 16;
const MAX_NESTING: usize = 32;
const MAX_TEMPS: u32 = 4096;

const BREAK: u32 = 2;
const CASE: u32 = 6;
const DEFAULT: u32 = 10;
const ENDLOOP: u32 = 22;
const ENDSWITCH: u32 = 23;
const LABEL: u32 = 44;
const CUSTOMDATA: u32 = 53;
const RET: u32 = 62;
const RETC: u32 = 63;
const SWITCH: u32 = 76;
const FCALL: u32 = 120;
const FUNCTION_BODY: u32 = 144;
const FUNCTION_TABLE: u32 = 145;
const INTERFACE: u32 = 146;

#[derive(Clone, Copy)]
pub(super) struct Packet<'a> {
    pub(super) words: &'a [u32],
    pub(super) offset: usize,
}

impl Packet<'_> {
    pub(super) fn opcode(self) -> u32 {
        self.words[0] & 2047
    }

    fn flags(self) -> u32 {
        self.words[0] & 0x00ff_f800
    }

    fn is_declaration(self) -> bool {
        matches!(self.opcode(), CUSTOMDATA | 88..=106 | 113..=116 | 143..=162 | 206)
    }

    pub(super) fn invalid(self, message: &'static str) -> ShaderError {
        ShaderError::invalid(self.offset, message)
    }
}

struct Interface {
    location: u32,
    count: u32,
    calls: usize,
    tables: Vec<u32>,
    indexed: bool,
}

#[derive(Default)]
struct Program<'a> {
    main: Vec<Packet<'a>>,
    functions: BTreeMap<u32, Vec<Packet<'a>>>,
    tables: BTreeMap<u32, &'a [u32]>,
    interfaces: BTreeMap<u32, Interface>,
}

pub fn specialize_class_linkage(
    bytes: &[u8],
    bindings: &[ClassBinding],
) -> Result<Vec<u8>, ShaderError> {
    let parts = Parts::parse(bytes)?;
    let Some(linkage) = parts.class_linkage()? else {
        return if bindings.is_empty() {
            Ok(bytes.to_vec())
        } else {
            Err(ShaderError::invalid(
                0,
                "DXBC shader has no interface slots",
            ))
        };
    };
    if bindings.len() != linkage.interface_slot_count() as usize {
        return Err(ShaderError::invalid(0, "DXBC class binding count"));
    }
    let tables = bindings
        .iter()
        .enumerate()
        .map(|(slot, binding)| linkage.resolve(slot as u32, *binding))
        .collect::<Result<Vec<_>, _>>()?;
    let chunk = parts
        .program
        .ok_or_else(|| ShaderError::invalid(0, "missing DXBC program"))?
        .0;
    let (version, words) = decode(chunk)?;
    let program = Program::parse(&words[2..], chunk.offset + 8)?;
    program.validate(&linkage, chunk.offset)?;
    let temp_base = program.temp_count();
    if program.has_early_return() {
        program.validate_temps(temp_base)?;
    }
    let mut expansion = Expansion {
        program: &program,
        tables: &tables,
        bindings,
        linkage: &linkage,
        words: vec![version, 0],
        calls: Vec::new(),
        resources: ResourceDecls::default(),
        remaining_words: MAX_WORDS,
        temp_base,
        required_temps: 0,
        needs_class_offsets: false,
    };
    let mut temps = KnownTemps::default();
    for &packet in &program.main {
        if packet.is_declaration() {
            expansion
                .resources
                .declaration(packet, expansion.words.len());
        }
        expansion.emit(packet, &mut temps)?;
    }
    expansion
        .resources
        .add_missing(&mut expansion.words, expansion.required_temps);
    if expansion.needs_class_offsets {
        let values = bindings.iter().map(|binding| binding.offsets);
        let values = values.chain(bindings.is_empty().then_some(Default::default()));
        let rows = bindings.len().max(1);
        let mut declaration = vec![CLASS_OFFSET_DECLARATION, 2 + rows as u32 * 4];
        for offsets in values {
            declaration.extend([
                offsets.constant_buffer,
                offsets.constant_vector,
                offsets.texture,
                offsets.sampler,
            ]);
        }
        let start = 2 + usize::from(version >> 16 == 3);
        if expansion.words.len() + declaration.len() > MAX_WORDS {
            return Err(ShaderError::unsupported(
                chunk.offset,
                "class offset data exceeds DXBC word limit",
            ));
        }
        expansion.words.splice(start..start, declaration);
    }
    expansion.words[1] = expansion.words.len() as u32;
    parts.with_specialized_program(bytes, &expansion.words)
}

pub(super) fn reserved_slots(chunk: Chunk<'_>) -> Result<ReservedSlots, ShaderError> {
    let (_, words) = decode(chunk)?;
    let program = Program::parse(&words[2..], chunk.offset + 8)?;
    let mut reserved = ReservedSlots::default();
    for packet in program.main {
        match (packet.opcode(), packet.words) {
            (88 | 161 | 162, &[_, 0x0010_7000, slot, ..]) if slot < 128 => {
                reserved.textures |= 1u128 << slot;
            }
            (90, &[_, 0x0010_6000, slot]) if slot < 16 => reserved.samplers |= 1u128 << slot,
            _ => {}
        }
    }
    Ok(reserved)
}

fn decode(chunk: Chunk<'_>) -> Result<(u32, Vec<u32>), ShaderError> {
    if chunk.bytes.len() < 8
        || !chunk.bytes.len().is_multiple_of(4)
        || chunk.bytes.len() / 4 > MAX_WORDS
        || chunk.word(4)? as usize != chunk.bytes.len() / 4
    {
        return Err(ShaderError::invalid(
            chunk.offset,
            "invalid DXBC linkage program size",
        ));
    }
    let version = chunk.word(0)?;
    if version & 0xffff != 0x50 {
        return Err(ShaderError::invalid(
            chunk.offset,
            "DXBC interfaces require shader model 5",
        ));
    }
    let words = chunk
        .bytes
        .chunks_exact(4)
        .map(|word| u32::from_le_bytes(word.try_into().unwrap()))
        .collect();
    Ok((version, words))
}

impl<'a> Program<'a> {
    fn parse(words: &'a [u32], start: usize) -> Result<Self, ShaderError> {
        let mut program = Self::default();
        let mut body_declarations = BTreeSet::new();
        let mut next_interface = 0;
        let mut body = None;
        let mut offset = 0;
        while let Some(&token) = words.get(offset) {
            let opcode = token & 2047;
            let at = start + offset * 4;
            let large = matches!(opcode, FUNCTION_BODY..=INTERFACE) && token >> 31 != 0;
            let length = if large || opcode == CUSTOMDATA {
                words.get(offset + 1).copied().unwrap_or(0) as usize
            } else {
                ((token >> 24) & 127) as usize
            };
            let header = 1 + usize::from(large);
            let end = offset.saturating_add(length);
            let packet_words = words
                .get(offset..end)
                .filter(|_| length >= header)
                .ok_or_else(|| {
                    ShaderError::invalid(at, "invalid DXBC linkage instruction length")
                })?;
            let packet = Packet {
                words: packet_words,
                offset: at,
            };
            offset = end;
            let args = &packet_words[header..];
            if matches!(opcode, FUNCTION_BODY..=INTERFACE) && body.is_some() {
                return Err(packet.invalid("DXBC interface declaration inside a function body"));
            }
            match opcode {
                FUNCTION_BODY if packet.flags() == 0 => {
                    let &[id] = args else {
                        return Err(packet.invalid("invalid DXBC function body declaration"));
                    };
                    if !body_declarations.insert(id) {
                        return Err(packet.invalid("duplicate DXBC function body declaration"));
                    }
                }
                FUNCTION_TABLE if packet.flags() == 0 => {
                    let &[id, count, ref functions @ ..] = args else {
                        return Err(packet.invalid("invalid DXBC function table"));
                    };
                    if count == 0
                        || count as usize != functions.len()
                        || program.tables.insert(id, functions).is_some()
                    {
                        return Err(packet.invalid("invalid or duplicate DXBC function table"));
                    }
                }
                INTERFACE if packet.flags() & !0x800 == 0 => {
                    let &[location, calls, sizes, ref tables @ ..] = args else {
                        return Err(packet.invalid("invalid DXBC interface declaration"));
                    };
                    let count = sizes >> 16;
                    if count == 0
                        || calls == 0
                        || tables.is_empty()
                        || tables.len() != (sizes & 65535) as usize
                        || location != next_interface
                        || location + count > MAX_INTERFACES
                    {
                        return Err(packet.invalid("invalid DXBC interface size or range"));
                    }
                    let mut tables = tables.to_vec();
                    tables.sort_unstable();
                    tables.dedup();
                    program.interfaces.insert(
                        location,
                        Interface {
                            location,
                            count,
                            calls: calls as usize,
                            tables,
                            indexed: packet.flags() != 0,
                        },
                    );
                    next_interface += count;
                }
                FUNCTION_BODY..=INTERFACE => {
                    return Err(packet.invalid("invalid DXBC linkage flags"));
                }
                LABEL => {
                    let &[0x0011_1000, id] = args else {
                        return Err(packet.invalid("invalid DXBC interface body label"));
                    };
                    if packet.flags() != 0
                        || packet.words[0] >> 31 != 0
                        || !body_declarations.contains(&id)
                        || program.functions.insert(id, Vec::new()).is_some()
                    {
                        return Err(
                            packet.invalid("invalid or duplicate DXBC interface body label")
                        );
                    }
                    body = Some(id);
                }
                _ => {
                    if let Some(id) = body {
                        program.functions.get_mut(&id).unwrap().push(packet);
                    } else {
                        program.main.push(packet);
                    }
                }
            }
        }
        if program.functions.len() != body_declarations.len() {
            return Err(ShaderError::invalid(
                start,
                "missing DXBC interface function body",
            ));
        }
        Ok(program)
    }

    fn temp_count(&self) -> u32 {
        self.main
            .iter()
            .filter_map(|packet| match packet.words {
                &[0x0200_0068, count] => Some(count),
                _ => None,
            })
            .max()
            .unwrap_or_default()
    }

    fn has_early_return(&self) -> bool {
        self.functions.values().any(|list| {
            list.iter()
                .rev()
                .skip(1)
                .any(|packet| matches!(packet.opcode(), RET | RETC))
        })
    }

    fn validate_temps(&self, temp_limit: u32) -> Result<(), ShaderError> {
        for packet in self.main.iter().chain(self.functions.values().flatten()) {
            let opcode = packet.opcode();
            if packet.is_declaration() {
                continue;
            }
            let mut offset = if opcode == FCALL {
                2
            } else {
                extended_end(packet.words, 0)
                    .ok_or_else(|| packet.invalid("invalid DXBC class opcode"))?
            };
            while offset < packet.words.len() {
                offset = decode_operand_end(packet.words, offset, 0, Some(temp_limit)).ok_or_else(
                    || packet.invalid("DXBC class function uses an undeclared temporary"),
                )?;
            }
        }
        Ok(())
    }

    fn validate(&self, linkage: &ClassLinkage, at: usize) -> Result<(), ShaderError> {
        let slots = self
            .interfaces
            .values()
            .last()
            .map_or(0, |i| i.location + i.count);
        if slots != linkage.interface_slot_count() {
            return Err(ShaderError::invalid(
                at,
                "DXBC interface declarations disagree with reflection",
            ));
        }
        for functions in self.tables.values() {
            if functions.iter().any(|id| !self.functions.contains_key(id)) {
                return Err(ShaderError::invalid(
                    at,
                    "DXBC function table references a missing body",
                ));
            }
        }
        for interface in self.interfaces.values() {
            if interface.tables.iter().any(|id| {
                self.tables
                    .get(id)
                    .is_none_or(|fns| fns.len() != interface.calls)
            }) {
                return Err(ShaderError::invalid(
                    at,
                    "DXBC interface table has the wrong method count",
                ));
            }
        }
        for list in self.functions.values() {
            if list.last().is_none_or(|op| op.words != [0x0100_003e]) {
                return Err(ShaderError::invalid(
                    at,
                    "DXBC interface function must end in ret",
                ));
            }
        }
        let mut call_sites = 0usize;
        for packet in self
            .main
            .iter()
            .chain(self.functions.values().flatten())
            .filter(|p| p.opcode() == FCALL)
        {
            let call = self.call(*packet)?;
            call_sites += if call.relative.is_empty() {
                1
            } else {
                call.interface.count as usize
            };
            if call_sites > 4096 {
                return Err(ShaderError::invalid(at, "DXBC interface call-site limit"));
            }
        }
        Ok(())
    }

    fn call(&self, packet: Packet<'a>) -> Result<Call<'_, 'a>, ShaderError> {
        let &[token, site, operand, slot, ref index @ ..] = packet.words else {
            return Err(packet.invalid("truncated DXBC interface call"));
        };
        if token >> 31 != 0 || packet.flags() != 0 || operand & !0x0e00_0000 != 0x0021_3000 {
            return Err(packet.invalid("invalid DXBC interface call token"));
        }
        let interface = self
            .interfaces
            .range(..=slot)
            .next_back()
            .map(|(_, interface)| interface)
            .filter(|i| slot < i.location + i.count && (site as usize) < i.calls)
            .ok_or_else(|| packet.invalid("unknown DXBC interface or method"))?;
        let start = slot - interface.location;
        let (base, relative) = match ((operand >> 22) & 7, (operand >> 25) & 7, index) {
            (0, 0, &[index]) => {
                let index = start
                    .checked_add(index)
                    .filter(|&i| i < interface.count)
                    .ok_or_else(|| packet.invalid("invalid DXBC interface index"))?;
                (index, &[][..])
            }
            (0, 2, relative) if interface.indexed && !relative.is_empty() => (start, relative),
            (0, 3, &[base, ref relative @ ..]) if interface.indexed && !relative.is_empty() => {
                (start.wrapping_add(base), relative)
            }
            _ => return Err(packet.invalid("invalid DXBC interface index")),
        };
        if !relative.is_empty() && operand_end(relative, 0) != Some(relative.len()) {
            return Err(packet.invalid("invalid DXBC relative interface operand"));
        }
        Ok(Call {
            interface,
            site: site as usize,
            base,
            relative,
        })
    }
}

struct Call<'a, 'b> {
    interface: &'a Interface,
    site: usize,
    base: u32,
    relative: &'b [u32],
}

struct Expansion<'a, 'b> {
    program: &'a Program<'b>,
    tables: &'a [u32],
    bindings: &'a [ClassBinding],
    linkage: &'a ClassLinkage,
    words: Vec<u32>,
    calls: Vec<u32>,
    resources: ResourceDecls,
    remaining_words: usize,
    temp_base: u32,
    required_temps: u32,
    needs_class_offsets: bool,
}

impl<'a, 'b> Expansion<'a, 'b> {
    fn append(&mut self, words: &[u32], at: usize) -> Result<(), ShaderError> {
        self.remaining_words = self
            .remaining_words
            .checked_sub(words.len())
            .ok_or_else(|| {
                ShaderError::unsupported(at, "specialized DXBC program exceeds word limit")
            })?;
        self.words.extend_from_slice(words);
        Ok(())
    }

    fn emit(&mut self, packet: Packet<'b>, temps: &mut KnownTemps) -> Result<(), ShaderError> {
        if packet.is_declaration() {
            return self.append(packet.words, packet.offset);
        }
        if packet.opcode() != FCALL {
            return self.emit_instruction(packet, temps);
        }
        let call = self.program.call(packet)?;
        if call.relative.is_empty() {
            let body = self.selected_body(&call, call.base, packet.offset)?;
            return self.emit_body(body, packet.offset, temps);
        }
        let mut cases = BTreeMap::<Vec<u32>, usize>::new();
        let mut labels = Vec::<Vec<u32>>::new();
        let mut invariant_bodies = BTreeMap::<u32, Option<usize>>::new();
        for slot in 0..call.interface.count {
            let relative = slot.wrapping_sub(call.base);
            let body = self.selected_body(&call, slot, packet.offset)?;
            if let Some(Some(case)) = invariant_bodies.get(&body) {
                labels[*case].push(relative);
                continue;
            }
            let mut known = temps.clone();
            known.assume(call.relative, relative);
            let start = self.words.len();
            self.emit_body(body, packet.offset, &mut known)?;
            let words = self.words.split_off(start);
            let case = *cases.entry(words).or_insert_with(|| {
                let index = labels.len();
                labels.push(Vec::new());
                index
            });
            labels[case].push(relative);
            invariant_bodies.entry(body).or_insert_with(|| {
                self.program.functions[&body]
                    .iter()
                    .all(|packet| !depends_on_case_value(*packet))
                    .then_some(case)
            });
        }
        temps.clear();
        if cases.len() == 1 {
            return self.append(cases.first_key_value().unwrap().0, packet.offset);
        }
        let mut switch = vec![SWITCH | ((1 + call.relative.len()) as u32) << 24];
        switch.extend_from_slice(call.relative);
        self.append(&switch, packet.offset)?;
        for (words, case) in cases {
            for &index in &labels[case] {
                self.append(&[CASE | (3 << 24), 0x4001, index], packet.offset)?;
            }
            // Out-of-range selection is undefined. Use one existing method for the fallback.
            if labels[case].contains(&0u32.wrapping_sub(call.base)) {
                self.append(&[DEFAULT | (1 << 24)], packet.offset)?;
            }
            self.append(&words, packet.offset)?;
            self.append(&[BREAK | (1 << 24)], packet.offset)?;
        }
        self.append(&[ENDSWITCH | (1 << 24)], packet.offset)
    }

    fn emit_instruction(
        &mut self,
        packet: Packet<'b>,
        temps: &mut KnownTemps,
    ) -> Result<(), ShaderError> {
        if let Some(dispatch) = member_switch(packet, temps) {
            self.emit_member_cases(packet, dispatch, temps)?;
            temps.observe(packet.words, [None; 4]);
            return Ok(());
        }
        let members = self.member_bases(packet, temps).unwrap_or_default();
        let rewritten = self.rewrite(packet, temps)?;
        temps.observe(&rewritten, members);
        self.append(&rewritten, packet.offset)
    }

    fn member_bases(
        &self,
        packet: Packet<'b>,
        temps: &KnownTemps,
    ) -> Option<[Option<MemberRange>; 4]> {
        if packet.opcode() != 54 {
            return None;
        }
        let start = extended_end(packet.words, 0)?;
        let source = operand_end(packet.words, start)?;
        let token = *packet.words.get(source)?;
        if (token >> 12) & 255 != 29 || (token >> 20) & 3 != 1 {
            return None;
        }
        let at = extended_end(packet.words, source)?;
        let slot = immediate_index(&packet.words[at..], (token >> 22) & 7, temps)?;
        let binding = self.bindings.get(slot as usize)?;
        let ty = self.linkage.types.get(binding.type_id as usize)?;
        let offsets = binding.offsets;
        Some([
            None,
            None,
            (ty.textures != 0).then_some(MemberRange {
                file: 7,
                start: offsets.texture,
                count: ty.textures,
            }),
            (ty.samplers != 0).then_some(MemberRange {
                file: 6,
                start: offsets.sampler,
                count: ty.samplers,
            }),
        ])
    }

    fn emit_member_cases(
        &mut self,
        packet: Packet<'b>,
        dispatch: MemberSwitch<'b>,
        temps: &KnownTemps,
    ) -> Result<(), ShaderError> {
        let mut switch = vec![SWITCH | ((1 + dispatch.selection.len()) as u32) << 24];
        switch.extend_from_slice(dispatch.selection);
        self.append(&switch, packet.offset)?;
        let range = dispatch.range.start..dispatch.range.start + dispatch.range.count;
        for slot in range {
            let value = slot.wrapping_sub(dispatch.base);
            self.append(&[CASE | (3 << 24), 0x4001, value], packet.offset)?;
            let mut known = temps.clone();
            known.assume(dispatch.selection, value);
            self.emit_instruction(packet, &mut known)?;
            self.append(&[BREAK | (1 << 24)], packet.offset)?;
        }
        // Indexing outside the member array has no defined HLSL result. Null resources produce zero.
        let mut fallback = vec![
            DEFAULT | (1 << 24),
            54 | ((3 + dispatch.destination.len()) as u32) << 24,
        ];
        fallback.extend_from_slice(dispatch.destination);
        fallback.extend([0x4001, 0, BREAK | (1 << 24), ENDSWITCH | (1 << 24)]);
        self.append(&fallback, packet.offset)
    }

    fn selected_body(&self, call: &Call<'_, 'b>, slot: u32, at: usize) -> Result<u32, ShaderError> {
        let table = self.tables[(call.interface.location + slot) as usize];
        if call.interface.tables.binary_search(&table).is_err() {
            return Err(ShaderError::invalid(
                at,
                "class does not implement the DXBC interface",
            ));
        }
        Ok(self.program.tables[&table][call.site])
    }

    fn emit_body(
        &mut self,
        body: u32,
        at: usize,
        temps: &mut KnownTemps,
    ) -> Result<(), ShaderError> {
        if self.calls.len() == MAX_NESTING || self.calls.contains(&body) {
            return Err(ShaderError::invalid(
                at,
                "recursive or deeply nested DXBC class call",
            ));
        }
        let depth = self.calls.len() as u32;
        self.calls.push(body);
        let packets = &self.program.functions[&body];
        let packets = &packets[..packets.len() - 1];
        let uses_return = packets
            .iter()
            .any(|packet| matches!(packet.opcode(), RET | RETC));
        let return_flag = if uses_return {
            let flag = self
                .temp_base
                .checked_add(depth)
                .filter(|&slot| slot < MAX_TEMPS)
                .ok_or_else(|| {
                    ShaderError::unsupported(at, "DXBC interface return temporary limit")
                })?;
            self.required_temps = self.required_temps.max(flag + 1);
            self.append(
                &[0x0500_0036, 0x0010_0012, flag, 0x4001, 0, 0x0100_0030],
                at,
            )?;
            Some(flag)
        } else {
            None
        };
        for &packet in packets {
            if let Some(flag) = return_flag
                && matches!(packet.opcode(), RET | RETC)
            {
                self.emit_return(packet, flag, temps)?;
                continue;
            }
            if packet.is_declaration() {
                return Err(packet.invalid("declaration inside DXBC class method"));
            }
            self.emit(packet, temps)?;
            // A return first leaves the innermost loop or switch. Propagate it to the call's loop.
            if let Some(flag) = return_flag
                && matches!(packet.opcode(), ENDLOOP | ENDSWITCH)
            {
                self.append(&[0x0304_0003, 0x0010_000a, flag], packet.offset)?;
            }
        }
        if return_flag.is_some() {
            self.append(&[0x0100_0002, 0x0100_0016], at)?;
            temps.clear();
        }
        self.calls.pop();
        Ok(())
    }

    fn emit_return(
        &mut self,
        packet: Packet<'b>,
        flag: u32,
        temps: &mut KnownTemps,
    ) -> Result<(), ShaderError> {
        let conditional = packet.opcode() == RETC;
        if conditional {
            let mut branch = self.rewrite(packet, temps)?;
            branch[0] = (branch[0] & !2047) | 31;
            self.append(&branch, packet.offset)?;
        } else if packet.words != [0x0100_003e] {
            return Err(packet.invalid("invalid DXBC class ret"));
        }
        self.append(
            &[0x0500_0036, 0x0010_0012, flag, 0x4001, 1, 0x0100_0002],
            packet.offset,
        )?;
        if conditional {
            self.append(&[0x0100_0015], packet.offset)?;
        }
        Ok(())
    }

    fn rewrite(&mut self, packet: Packet<'b>, temps: &KnownTemps) -> Result<Vec<u32>, ShaderError> {
        let header = extended_end(packet.words, 0)
            .ok_or_else(|| packet.invalid("invalid DXBC extended class opcode"))?;
        let mut output = packet.words[..header].to_vec();
        let mut offset = header;
        while offset < packet.words.len() {
            let end = operand_end(packet.words, offset)
                .ok_or_else(|| packet.invalid("invalid DXBC class instruction operand"))?;
            let operand = &packet.words[offset..end];
            let token = operand[0];
            if (token >> 12) & 255 == 29 {
                let start = extended_end(operand, 0).unwrap();
                if (token >> 20) & 3 != 1 || token & 3 != 2 {
                    return Err(packet.invalid("invalid DXBC this pointer operand"));
                }
                if let Some(index) = immediate_index(&operand[start..], (token >> 22) & 7, temps) {
                    let offsets = self
                        .bindings
                        .get(index as usize)
                        .map_or_else(Default::default, |binding| binding.offsets);
                    output.push((token & 0x8000_0fff) | 0x4000);
                    output.extend_from_slice(&operand[1..start]);
                    output.extend([
                        offsets.constant_buffer,
                        offsets.constant_vector,
                        offsets.texture,
                        offsets.sampler,
                    ]);
                } else {
                    self.needs_class_offsets = true;
                    output.extend_from_slice(operand);
                }
            } else {
                self.resources
                    .rewrite(packet, operand, temps, &mut output)?;
            }
            offset = end;
        }
        if output.len() > 127 {
            return Err(ShaderError::unsupported(
                packet.offset,
                "specialized DXBC instruction length",
            ));
        }
        output[0] = (output[0] & 0x80ff_ffff) | (output.len() as u32) << 24;
        Ok(output)
    }
}

fn depends_on_case_value(packet: Packet<'_>) -> bool {
    if packet.opcode() == FCALL {
        return true;
    }
    let Some(mut start) = extended_end(packet.words, 0) else {
        return true;
    };
    while start < packet.words.len() {
        let token = packet.words[start];
        let register = (token >> 12) & 255;
        if matches!(register, 6..=8 | 29) && (token >> 22) & 7 != 0 {
            return true;
        }
        let Some(end) = operand_end(packet.words, start) else {
            return true;
        };
        start = end;
    }
    false
}

pub(super) fn extended_end(words: &[u32], start: usize) -> Option<usize> {
    let mut end = start;
    while words.get(end)? >> 31 != 0 {
        end += 1;
    }
    Some(end + 1)
}

pub(super) fn operand_end(words: &[u32], start: usize) -> Option<usize> {
    decode_operand_end(words, start, 0, None)
}

fn decode_operand_end(
    words: &[u32],
    start: usize,
    depth: usize,
    temp_limit: Option<u32>,
) -> Option<usize> {
    if depth > 1 {
        return None;
    }
    let mut end = extended_end(words, start)?;
    let token = words[start];
    let dimensions = (token >> 20) & 3;
    let file = (token >> 12) & 255;
    if let Some(limit) = temp_limit
        && file == 0
        && (dimensions != 1 || (token >> 22) & 7 != 0 || *words.get(end)? >= limit)
    {
        return None;
    }
    for index in 0..dimensions {
        let representation = (token >> (22 + index * 3)) & 7;
        end += match representation {
            0 | 3 => 1,
            1 | 4 => 2,
            2 => 0,
            _ => return None,
        };
        if representation >= 2 {
            end = decode_operand_end(words, end, depth + 1, temp_limit)?;
        }
    }
    if matches!(file, 4 | 5) {
        let lanes = match token & 3 {
            1 => 1,
            2 => 4,
            _ => return None,
        };
        end += lanes * if file == 4 { 1 } else { 2 };
    }
    (end <= words.len()).then_some(end)
}
