//! SM5.1 IDs name a range, not a register. Allocate compact backend slots
//! independently per stage/file and retain the native location for PSO linking.
mod arrays;
pub(crate) use arrays::BufferArray;
mod legacy;
mod projections;
mod samplers;
use samplers::SamplerArray;
mod textures;
use super::{
    CUSTOM_DATA, MAX_CONSTANT_SLOTS, MAX_INSTRUCTIONS, ShaderError, instruction_length,
    raw::{extended_end, operand_end},
    uniform_resources,
};
use crate::shaders::dxbc::{SamplerUse, StorageKind, UAV_SLOTS, container::Parts};
use std::{
    borrow::Cow,
    collections::{BTreeMap, BTreeSet},
};
use textures::TextureArray;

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
    pub(in crate::shaders::dxbc) fn limit(self) -> usize {
        match self {
            Self::Cbv => MAX_CONSTANT_SLOTS,
            Self::Srv => 128,
            Self::Uav => UAV_SLOTS,
            Self::Sampler => SamplerUse::LINKED_SLOTS,
        }
    }
}

#[derive(Default)]
pub(crate) struct Registers {
    files: [Vec<Register>; 4],
    buffers: Vec<BufferArray>,
    textures: Vec<TextureArray>,
    samplers: Vec<SamplerArray>,
}

#[derive(Default, Clone, Copy)]
struct Register {
    native: (u32, u32),
    projection: Option<u32>,
    indirect_sampler: bool,
}

impl Registers {
    pub(crate) fn buffer_array(&self, slot: u32) -> Option<BufferArray> {
        self.buffers
            .iter()
            .copied()
            .find(|a| slot == a.slot || slot == a.slot + 1)
    }

    fn set(&mut self, file: File, slot: u32, index: u32, space: u32) {
        let slots = &mut self.files[file as usize];
        if slot as usize >= slots.len() {
            slots.resize(slot as usize + 1, Register::default());
        }
        slots[slot as usize].native = (index, space);
    }

    pub(crate) fn location(&self, file: File, slot: u32) -> (u32, u32) {
        self.files[file as usize]
            .get(slot as usize)
            .map_or((slot, 0), |r| r.native)
    }

    pub(crate) fn indirect_sampler(&self, slot: u32) -> bool {
        self.files[File::Sampler as usize]
            .get(slot as usize)
            .is_some_and(|r| r.indirect_sampler)
    }

    /// Number of projected entries from this register to the end of its
    /// unbounded array, including this entry. Finite arrays have no tail.
    pub(crate) fn projection(&self, file: File, slot: u32) -> Option<u32> {
        self.files[file as usize].get(slot as usize)?.projection
    }
}

/// One physical UAV register namespace is shared by all linked stages.
/// The same register in a stage-specific root range has distinct storage.
#[derive(Default)]
pub(crate) struct RegisterLink {
    uavs: BTreeMap<(u32, u32, u32), u32>,
    occupied: u64,
    fixed_legacy: bool,
    can_pack_srvs: bool,
    open_samplers: bool,
    index_open_samplers: bool,
    pack_srvs: bool,
}

pub(crate) enum BindingRange {
    Unlinked,
    Root {
        visibility: u32,
        /// Last register addressable through the same descriptor table.
        table_end: Option<u32>,
    },
}

impl BindingRange {
    fn visibility(&self) -> u32 {
        match self {
            Self::Unlinked => 0,
            Self::Root { visibility, .. } => *visibility,
        }
    }

    fn table_end(&self) -> Option<u32> {
        match self {
            Self::Unlinked => Some(u32::MAX),
            Self::Root { table_end, .. } => *table_end,
        }
    }
}

type Lookup<'a> = dyn Fn(File, u32, u32) -> BindingRange + 'a;

struct StageLink<'a> {
    shared: &'a mut RegisterLink,
    lookup: &'a Lookup<'a>,
}

impl StageLink<'_> {
    fn capacity_error(&mut self, file: File, space: u32, index: u32, at: usize) -> ShaderError {
        // Defer full range analysis until independent declarations or
        // distinct fixed references exhaust the compact stage layout.
        if file == File::Srv
            && matches!((self.lookup)(file, space, index), BindingRange::Root { .. })
        {
            self.shared.can_pack_srvs = true;
        }
        ShaderError::unsupported(at, "DXBC register file capacity")
    }
}

fn standalone(_: File, _: u32, _: u32) -> BindingRange {
    BindingRange::Unlinked
}

#[derive(Clone, Copy)]
enum Indexed {
    Buffer(usize),
    Texture(TextureArray),
    Sampler(SamplerArray),
}

struct Range<'a> {
    file: File,
    space: u32,
    low: u32,
    high: u32,
    declaration: &'a [u32],
    insert: usize,
    used: BTreeMap<u32, u32>,
    array: Option<Indexed>,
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
        link: &mut StageLink<'_>,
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
        let slots = &mut registers.files[self.file as usize];
        let slot = if self.file == File::Uav {
            let visibility = (link.lookup)(self.file, self.space, index).visibility();
            link.shared.uav(index, self.space, visibility, false, at)?
        } else {
            slots.len() as u32
        };
        if slot as usize >= self.file.limit() {
            return Err(link.capacity_error(self.file, self.space, index, at));
        }
        registers.set(self.file, slot, index, self.space);
        self.used.insert(index, slot);
        Ok(slot)
    }
}

pub(crate) fn registers(bytes: &[u8]) -> Result<(Cow<'_, [u8]>, Registers), ShaderError> {
    RegisterLink {
        fixed_legacy: true,
        ..Default::default()
    }
    .shader(bytes, &standalone)
}

impl RegisterLink {
    /// Keep the compact view layout until samplers or textures outgrow it.
    /// Track candidates before emitting instructions so the next layout is
    /// available even when selector expansion exceeds the program budget.
    pub(crate) fn wider(&self) -> Option<Self> {
        if !self.can_pack_srvs || self.pack_srvs {
            return None;
        }
        if self.open_samplers && !self.index_open_samplers {
            Some(Self {
                index_open_samplers: true,
                ..Default::default()
            })
        } else {
            Some(Self::layered())
        }
    }

    /// Pack large ranges and any finite ranges that would exhaust the
    /// register file. Keep other finite views individually addressable.
    pub(crate) fn layered() -> Self {
        Self {
            pack_srvs: true,
            ..Default::default()
        }
    }

    fn uav(
        &mut self,
        register: u32,
        space: u32,
        visibility: u32,
        fixed: bool,
        at: usize,
    ) -> Result<u32, ShaderError> {
        let key = (space, register, visibility);
        if let Some(&slot) = self.uavs.get(&key) {
            return Ok(slot);
        }
        let slot = if fixed && self.occupied & (1u64 << register) == 0 {
            register
        } else {
            self.occupied.trailing_ones()
        };
        if slot as usize >= UAV_SLOTS {
            return Err(ShaderError::unsupported(
                at,
                "combined UAV register file capacity",
            ));
        }
        self.occupied |= 1u64 << slot;
        self.uavs.insert(key, slot);
        Ok(slot)
    }

    pub(crate) fn shader<'a>(
        &mut self,
        bytes: &'a [u8],
        lookup: &Lookup<'_>,
    ) -> Result<(Cow<'a, [u8]>, Registers), ShaderError> {
        if bytes.is_empty() {
            return Ok((Cow::Borrowed(bytes), Registers::default()));
        }
        let mut link = StageLink {
            shared: self,
            lookup,
        };
        let parts = Parts::parse(bytes)?;
        let Some((chunk, tag)) = parts.program else {
            return Err(ShaderError::unsupported(0, "no tokenized DXBC program"));
        };
        if tag == b"DXIL" {
            let program = super::super::dxil::translate(&parts, chunk)?;
            let (lowered, registers) = lower_linked(&program.words, chunk.offset, &mut link)?;
            return Ok((
                Cow::Owned(parts.with_program_and_sample(bytes, &lowered, program.sample_index)?),
                registers,
            ));
        }
        let version = chunk.word(0)?;
        if version & 0xffff == 0x50 && !link.shared.fixed_legacy {
            return legacy::remap(chunk, &parts, bytes, &mut link);
        }
        legacy::validate_guest(chunk, |_| Ok(()))?;
        if version & 0xffff != 0x51 {
            return Ok((Cow::Borrowed(bytes), Registers::default()));
        }
        if chunk.bytes.len() > MAX_INSTRUCTIONS * 16 * 4 || parts.class_linkage()?.is_some() {
            return Err(ShaderError::unsupported(
                chunk.offset,
                "SM5.1 program size or class linkage",
            ));
        }
        if chunk.word(4)? as usize != chunk.bytes.len() / 4 || !chunk.bytes.len().is_multiple_of(4)
        {
            return Err(ShaderError::invalid(chunk.offset, "SM5.1 program length"));
        }
        let words = chunk
            .bytes
            .chunks_exact(4)
            .map(|b| u32::from_le_bytes(b.try_into().unwrap()))
            .collect::<Vec<_>>();
        let (lowered, registers) = lower_linked(&words, chunk.offset, &mut link)?;
        Ok((
            Cow::Owned(parts.with_specialized_program(bytes, &lowered)?),
            registers,
        ))
    }
}

// Reserve bounded indexed arrays contiguously before a static reference
// (possibly to the last element) can fragment the compact slot allocation.
#[derive(Default)]
struct Dynamic {
    ids: BTreeSet<(File, u32)>,
    native_srvs: BTreeSet<u32>,
    status_buffers: BTreeSet<u32>,
    native_samplers: BTreeSet<u32>,
    packed_samplers: BTreeSet<u32>,
    finite_srvs: BTreeSet<u32>,
    joined_srvs: BTreeMap<u32, (u32, u32)>,
    pack_srvs: bool,
    open_srvs: bool,
    widths: [u32; 4],
}

impl Dynamic {
    fn pack_srv(&self, token: u32, id: u32, low: u32, high: u32) -> bool {
        // Open texture and residency-aware buffer arrays retain independent
        // bindings until the live range outgrows the native projection.
        if !(arrays::is_buffer(token) || textures::shape(token).is_some())
            || high == u32::MAX
                && !self.pack_srvs
                && (!arrays::is_buffer(token) || self.status_buffers.contains(&id))
        {
            return false;
        }
        (high == u32::MAX
            || high.saturating_sub(low) >= File::Srv.limit() as u32
            || self.pack_srvs && self.finite_srvs.contains(&id))
            && !self.native_srvs.contains(&id)
    }
}

fn dynamic_ids(words: &[u32], offset: usize, link: &StageLink<'_>) -> Result<Dynamic, ShaderError> {
    let mut dynamic = Dynamic {
        pack_srvs: link.shared.pack_srvs,
        ..Dynamic::default()
    };
    if !dynamic.pack_srvs
        && !words
            .iter()
            .any(|&word| matches!(word >> 25 & 7, 2 | 3) && File::operand(word).is_some())
    {
        return Ok(dynamic);
    }
    let mut usage = projections::Usage::default();
    let mut cursor = 2;
    while cursor < words.len() {
        let invalid = || ShaderError::invalid(offset + 4 * cursor, "malformed SM5.1 index");
        let length = instruction_length(words, cursor).ok_or_else(invalid)?;
        let packet = &words[cursor..cursor + length];
        let code = packet[0] & 2047;
        let opcode = textures::operation(code);
        if matches!(opcode, 88..=90 | 156..=158 | 161..=162) {
            usage.declare(packet, offset + 4 * cursor)?;
        } else if !matches!(opcode,CUSTOM_DATA | 91..=106 | 113..=116 | 143..=155 | 159..=160 | 206)
        {
            let mut pos = extended_end(packet, 0).ok_or_else(invalid)?;
            while pos < length {
                if let Some(file) = File::operand(packet[pos]) {
                    let start = extended_end(packet, pos).ok_or_else(invalid)?;
                    let id = *packet.get(start).ok_or_else(invalid)?;
                    // LD_S can name either a texture or a typed buffer.
                    if file == File::Srv && matches!(code, 223 | 226 | 227) && usage.is_buffer(id) {
                        dynamic.status_buffers.insert(id);
                    } else if file == File::Srv
                        && !matches!(opcode, 45 | 46 | 61 | 110 | 111 | 121 | 165 | 167)
                        && !samplers::supports(opcode)
                    {
                        dynamic.native_srvs.insert(id);
                        if dynamic.native_srvs.len() > file.limit() {
                            return Err(invalid());
                        }
                    }
                    if file == File::Sampler && !samplers::supports(opcode) {
                        dynamic.native_samplers.insert(id);
                        if dynamic.native_samplers.len() > file.limit() {
                            return Err(invalid());
                        }
                    }
                    if matches!((packet[pos] >> 25) & 7, 2 | 3) {
                        dynamic.ids.insert((file, id));
                        if dynamic.ids.len() > 256 {
                            return Err(invalid());
                        }
                    } else {
                        usage.reference(
                            file,
                            id,
                            *packet.get(start + 1).ok_or_else(invalid)?,
                            offset + 4 * cursor,
                        )?;
                    }
                }
                pos = operand_end(packet, pos).ok_or_else(invalid)?;
            }
        }
        cursor += length;
    }
    dynamic.widths = usage.widths(&mut dynamic, link);
    Ok(dynamic)
}

#[cfg(test)]
fn lower(words: &[u32], offset: usize) -> Result<(Vec<u32>, Registers), ShaderError> {
    lower_linked(
        words,
        offset,
        &mut StageLink {
            shared: &mut RegisterLink::default(),
            lookup: &standalone,
        },
    )
}

fn lower_linked(
    words: &[u32],
    offset: usize,
    link: &mut StageLink<'_>,
) -> Result<(Vec<u32>, Registers), ShaderError> {
    if words.len() < 2 || words[0] & 0xffff != 0x51 || words.len() > MAX_INSTRUCTIONS * 16 {
        return Err(ShaderError::unsupported(
            offset,
            "SM5.1 program size or version",
        ));
    }
    let dynamic = dynamic_ids(words, offset, link)?;
    link.shared.can_pack_srvs |= dynamic.open_srvs || !dynamic.finite_srvs.is_empty();
    link.shared.open_samplers |= dynamic.open_srvs && dynamic.widths[File::Sampler as usize] != 0;
    let mut registers = Registers::default();
    let mut ranges = Vec::<Range>::new();
    let mut ids = BTreeMap::new();
    let mut joined = BTreeMap::new();
    let mut independent = [0usize; 4];
    let mut body = vec![words[0] - 1, 0];
    let mut cursor = 2;
    let mut temp_count = None;
    let mut temps = None;
    'packets: while cursor < words.len() {
        let at = offset + 4 * cursor;
        let invalid = || ShaderError::invalid(at, "malformed SM5.1 descriptor operand");
        let length = instruction_length(words, cursor).ok_or_else(invalid)?;
        let packet = &words[cursor..cursor + length];
        cursor += length;
        // A selector can expand one instruction into thousands of branches.
        // Include every subsequent static instruction in the same word budget.
        if body.len() + length > MAX_INSTRUCTIONS * 16 {
            return Err(ShaderError::unsupported(at, "SM5.1 program size"));
        }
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
            let (id, mut low, mut high, space) = (packet[2], packet[3], packet[4], packet[len - 1]);
            if low > high || space >= 0xffff_fff0 || ids.insert((file, id), ranges.len()).is_some()
            {
                return Err(invalid());
            }
            if file == File::Srv
                && let Some(&bounds) = dynamic.joined_srvs.get(&id)
            {
                (low, high) = bounds;
                // All original operands were checked against their own IDs.
                // The first declaration in program order emits the whole run.
                let first = *joined.entry((space, low)).or_insert(ranges.len());
                if first != ranges.len() {
                    ids.insert((file, id), first);
                    continue;
                }
            }
            // Each independent declaration costs at least one physical slot.
            // Joined IDs bypass this bounded overlap scan entirely.
            independent[file as usize] += 1;
            if independent[file as usize] > file.limit() {
                return Err(link.capacity_error(file, space, low, at));
            }
            if ranges.iter().any(|r| {
                r.file == file
                    && r.space == space
                    && r.low <= high
                    && low <= r.declaration[4].max(r.high)
            }) {
                return Err(invalid());
            }
            let mut range = Range {
                file,
                space,
                low,
                high,
                declaration: packet,
                insert: body.len(),
                used: BTreeMap::new(),
                array: None,
            };
            if dynamic.ids.contains(&(file, id)) {
                let binding = (link.lookup)(file, space, low);
                let end = binding.table_end().ok_or_else(|| {
                    ShaderError::invalid(at, "SM5.1 dynamic array requires one descriptor table")
                })?;
                let mut high = if high == u32::MAX { end } else { high };
                let projected = high == u32::MAX;
                if file == File::Sampler && dynamic.packed_samplers.contains(&id) {
                    let sampler = registers.files[file as usize].len() as u32;
                    let srv = registers.files[File::Srv as usize].len() as u32;
                    if sampler >= 128 || srv as usize >= File::Srv.limit() {
                        return Err(ShaderError::unsupported(at, "SM5.1 indexed sampler slots"));
                    }
                    let count = if projected { u32::MAX } else { high - low + 1 };
                    let array = SamplerArray {
                        sampler,
                        srv,
                        count,
                    };
                    registers.set(file, sampler, low, space);
                    registers.set(File::Srv, srv, low, space);
                    registers.samplers.push(array);
                    range.array = Some(Indexed::Sampler(array));
                    ranges.push(range);
                    continue;
                }
                if matches!(binding, BindingRange::Root { .. })
                    && high <= end
                    && high >= low
                    && dynamic.pack_srv(packet[0], id, low, high)
                {
                    let slot = registers.files[File::Srv as usize].len() as u32;
                    if slot as usize + 2 > file.limit() {
                        return Err(ShaderError::unsupported(at, "SM5.1 indexed SRV slots"));
                    }
                    let count = if projected { u32::MAX } else { high - low + 1 };
                    registers.set(file, slot, low, space);
                    registers.set(file, slot + 1, low, space);
                    if let Some(shape) = textures::shape(packet[0]) {
                        let array = TextureArray { slot, count, shape };
                        registers.textures.push(array);
                        range.array = Some(Indexed::Texture(array));
                        ranges.push(range);
                        continue;
                    }
                    let kind = match opcode {
                        88 => StorageKind::Typed {
                            component: super::texture_component(packet[5], at)?,
                            atomic: false,
                        },
                        161 => StorageKind::Raw,
                        162 if (4..=2048).contains(&packet[5]) && packet[5].is_multiple_of(4) => {
                            StorageKind::Structured { stride: packet[5] }
                        }
                        _ => {
                            return Err(ShaderError::unsupported(
                                at,
                                "SM5.1 indexed buffer layout",
                            ));
                        }
                    };
                    let array = BufferArray {
                        slot,
                        payload: false,
                        residency: dynamic.status_buffers.contains(&id),
                        count,
                        kind,
                    };
                    range.array = Some(Indexed::Buffer(registers.buffers.len()));
                    registers.buffers.push(array);
                    ranges.push(range);
                    continue;
                }
                if projected {
                    let width = dynamic.widths[file as usize];
                    if width == 0 || matches!(binding, BindingRange::Unlinked) {
                        return Err(ShaderError::unsupported(
                            at,
                            "unbounded dynamic SM5.1 descriptor index",
                        ));
                    }
                    high = low.saturating_add(width - 1);
                }
                if high > end || high < low {
                    return Err(ShaderError::invalid(
                        at,
                        "SM5.1 array crosses a descriptor table",
                    ));
                }
                if high - low >= file.limit() as u32 {
                    return Err(ShaderError::unsupported(
                        at,
                        "SM5.1 descriptor array capacity",
                    ));
                }
                range.high = high;
                for index in low..=high {
                    let slot = range.index(&mut registers, link, index, at)?;
                    if projected {
                        registers.files[file as usize][slot as usize].projection =
                            Some(high - index + 1);
                    } else if file == File::Sampler {
                        registers.files[file as usize][slot as usize].indirect_sampler = true;
                    }
                }
            }
            ranges.push(range);
            continue;
        }
        let scratch =
            3 * u32::from(!registers.buffers.is_empty() || !registers.textures.is_empty());
        let extra = scratch + 3 * u32::from(!registers.samplers.is_empty());
        // Each control-point, fork and join phase has its own DCL_TEMPS.
        if words[0] == 0x0003_0051 && matches!(opcode, 114..=116) {
            temp_count = None;
            temps = None;
        }
        if opcode == 104
            && (packet.len() != 2 || packet[1] == 0 || temp_count.replace(body.len() + 1).is_some())
        {
            return Err(invalid());
        }
        if matches!(opcode,CUSTOM_DATA | 91..=106 | 113..=116 | 143..=155 | 159..=160 | 206) {
            body.extend_from_slice(packet);
            continue;
        }
        if extra != 0 && temps.is_none() {
            // All resource declarations are now known. Direct input-to-output
            // shaders can omit DCL_TEMPS. Reserve our scratch while keeping
            // every guest operand bounded by the original declaration.
            let count = *temp_count.get_or_insert_with(|| {
                body.extend([0x0200_0068, 0]);
                body.len() - 1
            });
            if body[count] > 4096 - extra {
                return Err(ShaderError::unsupported(
                    at,
                    "SM5.1 array scratch registers",
                ));
            }
            temps = Some(body[count]);
            body[count] += extra;
        }
        let mut start = body.len();
        let mut texture = None;
        let mut selectors = Vec::new();
        let mut pos = extended_end(packet, 0).ok_or_else(invalid)?;
        body.extend_from_slice(&packet[..pos]);
        while pos < length {
            let end = if let Some(limit) = temps {
                super::raw::operand_end_with_temp_limit(packet, pos, limit)
            } else {
                operand_end(packet, pos)
            }
            .ok_or_else(invalid)?;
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
                if let Some(Indexed::Texture(array)) = range.array {
                    if texture.is_some() || !selectors.is_empty() {
                        return Err(invalid());
                    }
                    let selector = arrays::Selector {
                        operand: &packet[pos..end],
                        low: range.low,
                        count: array.count,
                        slot: array.slot,
                        temps: temps.ok_or_else(invalid)?,
                        at,
                    };
                    let access = textures::prepare(&mut body, start, selector, array.shape)?;
                    start = access.start;
                    texture = Some(access);
                    pos = end;
                    continue;
                }
                if let Some(Indexed::Sampler(array)) = range.array {
                    let selector = arrays::Selector {
                        operand: &packet[pos..end],
                        low: range.low,
                        count: array.count,
                        slot: array.srv,
                        temps: temps.ok_or_else(invalid)? + scratch,
                        at,
                    };
                    start = array.prepare(&mut body, start, selector)?;
                    pos = end;
                    continue;
                }
                if let Some(Indexed::Buffer(index)) = range.array {
                    // BUFINFO uses only descriptor counts. Do not gather
                    // payloads until a load also references this range.
                    let array = &mut registers.buffers[index];
                    array.payload |= opcode != 121;
                    if end != length || !selectors.is_empty() {
                        return Err(invalid());
                    }
                    arrays::Load {
                        array: *array,
                        low: range.low,
                        resource: &packet[pos..end],
                        temps: temps.ok_or_else(invalid)?,
                        at,
                    }
                    .emit(&mut body, start)?;
                    continue 'packets;
                }
                let mode = (token >> 25) & 7;
                let mut operand = (token & 0x000f_ffff)
                    | (dim - 1) << 20
                    | ((token >> 25) & 63) << 22
                    | (token & 0x8000_0000);
                let index = match mode {
                    0 => range.index(&mut registers, link, packet[first + 1], at)?,
                    2 | 3 => {
                        let base = if mode == 2 { 0 } else { packet[first + 1] };
                        let first_slot = range.used[&range.low];
                        let index = base.wrapping_sub(range.low).wrapping_add(first_slot);
                        operand |= 1 << 22;
                        if file != File::Cbv {
                            let relative = &packet[first + if mode == 2 { 1 } else { 2 }..end];
                            let token_pos = body.len() - start;
                            let index_header = token_pos + first - pos;
                            selectors.push(uniform_resources::DynamicOperand {
                                words: token_pos..index_header + 1 + relative.len(),
                                index_header,
                                relative,
                                base,
                                slots: range
                                    .used
                                    .iter()
                                    .map(|(&logical, &physical)| (logical, physical))
                                    .collect(),
                            });
                        }
                        index
                    }
                    _ => return Err(ShaderError::unsupported(at, "SM5.1 descriptor index mode")),
                };
                body.push(operand);
                for &extension in &packet[pos + 1..first] {
                    // SM5.1 defines implicit gradients only where each
                    // quad selects the same resource. Such a quad enters a
                    // single switch arm, even if neighboring quads diverge.
                    // Preserve precision and modifier bits.
                    body.push(extension & !0x0002_0000);
                }
                body.push(index);
                body.extend_from_slice(&packet[first + if mode == 2 { 1 } else { 2 }..end]);
            } else {
                body.extend_from_slice(&packet[pos..end]);
            }
            pos = end;
        }
        let length = body.len() - start;
        if length > 127 {
            return Err(invalid());
        }
        body[start] = (body[start] & 0x80ff_ffff) | (length as u32) << 24;
        if !selectors.is_empty() {
            let instruction = body.split_off(start);
            uniform_resources::expand_array(&instruction, selectors, at, &mut body)?;
        }
        if let Some(access) = texture {
            access.finish(&mut body);
        }
    }
    let declarations: usize = ranges
        .iter()
        .map(|r| {
            if r.array.is_some() {
                8
            } else {
                r.used.len().max(1) * (r.declaration.len() - 3)
            }
        })
        .sum();
    if body.len() + declarations > MAX_INSTRUCTIONS * 16 {
        return Err(ShaderError::unsupported(offset, "SM5.1 program size"));
    }
    let mut result = Vec::with_capacity(body.len() + declarations);
    let mut pos = 0;
    for range in &mut ranges {
        result.extend_from_slice(&body[pos..range.insert]);
        pos = range.insert;
        if let Some(array) = range.array {
            let layout = range.declaration[5];
            match array {
                Indexed::Buffer(index) => registers.buffers[index].declare(&mut result, layout),
                Indexed::Texture(texture) => texture.declare(&mut result, range.declaration),
                Indexed::Sampler(sampler) => sampler.declare(&mut result, range),
            }
            continue;
        }
        // A dense declaration is only required for dynamically selected arrays.
        if range.used.is_empty() {
            range.index(&mut registers, link, range.low, offset)?;
        }
        for &slot in range.used.values() {
            range.emit(slot, &mut result);
        }
    }
    result.extend_from_slice(&body[pos..]);
    result[1] = result.len() as u32;
    Ok((result, registers))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn indexed_hull_phases_reserve_scratch_independently() {
        #[rustfmt::skip]
        let mut words = vec![
            0x0003_0051, 0, 0x0100_0071,
            0x0600_00a1, 0x0030_7000, 7, 17, 145, 5,
        ];
        for (phase, count) in [(114, 2), (115, 1), (116, 3)] {
            #[rustfmt::skip]
            words.extend([
                0x0100_0000 | phase, 0x0200_0068, count,
                0x0500_0036, 0x0010_0012, 0, 0x4001, 0,
                0x0a00_00a5, 0x0010_0012, 0, 0x4001, 0, 0x0620_7e46, 7, 17, 0x0010_000a, 0,
                0x0100_003e,
            ]);
        }
        words[1] = words.len() as u32;
        let (code, _) = lower_linked(
            &words,
            0,
            &mut StageLink {
                shared: &mut RegisterLink::default(),
                lookup: &|_, _, _| BindingRange::Root {
                    visibility: 0,
                    table_end: Some(145),
                },
            },
        )
        .unwrap();
        let counts: Vec<_> = code
            .windows(2)
            .filter(|pair| pair[0] == 0x0200_0068)
            .map(|pair| pair[1])
            .collect();
        assert_eq!(counts, [5, 4, 6]);
    }

    #[test]
    fn private_instructions_require_dxil_provenance() {
        let bytes = crate::test_dxbc::compute_nonuniform_uavs();
        let parts = Parts::parse(&bytes).unwrap();
        for version in [0x50050, 0x50051] {
            for op in [
                0x700, 0x703, 0x704, 0x707, 0x708, 0x70e, 0x70f, 0x710, 0x72c, 0x750, 0x76e,
            ] {
                let forged = parts
                    .with_specialized_program(&bytes, &[version, 3, 0x01000000 | op])
                    .unwrap();
                assert!(registers(&forged).is_err());
                assert!(
                    RegisterLink::default()
                        .shader(&forged, &standalone)
                        .is_err()
                );
            }
        }
        // A matching immediate in custom data is not an instruction.
        let literal = parts
            .with_specialized_program(&bytes, &[0x50050, 5, CUSTOM_DATA, 3, 0x01000700])
            .unwrap();
        assert!(registers(&literal).is_ok());
    }

    #[test]
    fn nonuniform_thread_ids_select_cbv_and_structured_writes() {
        let bytes = crate::test_dxbc::compute_nonuniform_uavs();
        let (normalized, slots) = registers(&bytes).unwrap();
        let shader = crate::shaders::dxbc::ComputeShader::parse(&normalized).unwrap();
        assert_eq!(slots.location(File::Cbv, 1), (22, 8));
        assert_eq!(slots.location(File::Uav, 0), (13, 9));
        assert_eq!(shader.constant_buffers().len(), 2);
        naga::front::wgsl::parse_str(shader.source()).unwrap();
    }

    #[test]
    fn unbounded_shader_ranges_use_the_bound_table_and_stage_uav_namespace() {
        let bytes = crate::test_dxbc::compute_nonuniform_uavs();
        let parts = Parts::parse(&bytes).unwrap();
        let mut words = parts
            .program
            .unwrap()
            .0
            .bytes
            .chunks_exact(4)
            .map(|b| u32::from_le_bytes(b.try_into().unwrap()))
            .collect::<Vec<_>>();
        words[6] = u32::MAX; // b21[], space 8
        words[13] = u32::MAX; // u13[], space 9
        let bytes = parts.with_specialized_program(&bytes, &words).unwrap();
        let mut shared = RegisterLink::default();
        for (visibility, first) in [(1, 0), (5, 2), (1, 0), (0, 4), (0, 4)] {
            let (normalized, slots) = shared
                .shader(&bytes, &|_, _, low| BindingRange::Root {
                    visibility,
                    table_end: Some(low + 1),
                })
                .unwrap();
            let shader = crate::shaders::dxbc::ComputeShader::parse(&normalized).unwrap();
            assert_eq!(shader.constant_buffers().len(), 2);
            assert_eq!(
                shader
                    .storage_buffers()
                    .iter()
                    .map(|b| b.slot)
                    .collect::<Vec<_>>(),
                [first, first + 1]
            );
            assert_eq!(slots.location(File::Uav, first + 1), (14, 9));
        }
        let bytes = crate::test_dxbc::compute_nonuniform_uavs();
        for table_end in [None, Some(21)] {
            assert!(
                shared
                    .shader(&bytes, &|_, _, _| BindingRange::Root {
                        visibility: 0,
                        table_end
                    })
                    .is_err()
            );
        }
    }

    #[test]
    fn tier_one_register_files_are_simultaneously_live() {
        let bytes = crate::test_dxbc::compute_tier_one_registers(false);
        let (normalized, slots) = registers(&bytes).unwrap();
        let shader = crate::shaders::dxbc::ComputeShader::parse(&normalized).unwrap();
        assert_eq!(shader.constant_buffers().len(), 14);
        assert_eq!(shader.textures().len(), 128);
        assert_eq!(shader.samplers().len(), 16);
        assert_eq!(shader.storage_buffers().len(), 8);
        assert_eq!(slots.location(File::Srv, 127), (127, 7));
        assert_eq!(slots.location(File::Uav, 7), (7, 9));
        let module = naga::front::wgsl::parse_str(shader.source()).unwrap();
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::all(),
        )
        .validate(&module)
        .unwrap();
    }

    #[test]
    fn static_sampler_beyond_the_dynamic_bank_uses_addressed_sampling_only() {
        use crate::shaders::dxbc::{ComputeShader, enable_extended_sampler_source};
        let bytes = crate::test_dxbc::compute_tier_one_registers(true);
        let (normalized, slots) = registers(&bytes).unwrap();
        // Unlinked SM5.0 remains limited to its 16 physical samplers.
        assert!(ComputeShader::parse(&normalized).is_err());
        let shader = ComputeShader::parse_linked(&normalized).unwrap();
        assert_eq!(shader.samplers().len(), 17);
        assert_eq!(shader.samplers().iter().filter(|s| s.native).count(), 16);
        assert!(shader.samplers()[16].manual);
        assert_eq!(slots.location(File::Sampler, 16), (42, 14));
        let source = enable_extended_sampler_source(Cow::Borrowed(shader.source()));
        let module = naga::front::wgsl::parse_str(&source).unwrap();
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::all(),
        )
        .validate(&module)
        .unwrap();
    }

    fn per_lane_arrays([cbv, srv, sampler, uav]: [u32; 4]) -> Vec<u8> {
        // Read b22 first, then dynamically choose a CBV. The sampler and
        // resource use different selectors. UAV writes have no result.
        #[rustfmt::skip]
        let mut program = [
            0x0005_0051,0,
            0x0700_0059,0x0030_8e46,4,21,21+cbv-1,1,8,
            0x0700_1858,0x0030_7000,0,17,17+srv-1,0x5555,7,
            0x0600_005a,0x0030_6000,0,2,2+sampler-1,13,
            0x0600_009d,0x0031_e000,0,13,13+uav-1,4,
            0x0200_0068,2,
            0x0400_009b,1,1,1,
            0x0700_0036,0x0010_0032,0,0x0030_8e46,4,22,0,
            0x0900_0036,0x0010_00f2,1,0x0630_8e46,4,21,0x0010_000a,0,0,
            0x1200_0048,0x0010_00f2,1,0x0010_0e46,1,
            0x8620_7e46,0x20001,0,17,0x0010_000a,0,
            0x0620_6000,0,2,0x0010_001a,0,0x4001,0,
            0x0b00_00a6,0x8621_e0f2,0x20001,0,13,0x0010_000a,0,0x4001,0,0x0010_0e46,1,
            0x0100_003e,
        ];
        program[1] = program.len() as u32;
        let base = crate::test_dxbc::compute_fill_shader();
        Parts::parse(&base)
            .unwrap()
            .with_specialized_program(&base, &program)
            .unwrap()
    }

    #[test]
    fn independent_tier_one_selectors_reach_all_texture_and_sampler_pairs() {
        let bytes = per_lane_arrays([14, 128, 16, 64]);
        let (normalized, slots) = registers(&bytes).unwrap();
        let shader = crate::shaders::dxbc::ComputeShader::parse(&normalized).unwrap();
        assert_eq!(shader.constant_buffers().len(), 14);
        assert_eq!(shader.textures().len(), 128);
        assert_eq!(shader.samplers().len(), 16);
        assert_eq!(shader.storage_buffers().len(), 64);
        assert_eq!(shader.sample_pairs().len(), 128 * 16);
        assert_eq!(slots.location(File::Uav, 63), (76, 4));
        assert_eq!(slots.location(File::Srv, 127), (144, 7));
        assert_eq!(slots.location(File::Sampler, 15), (17, 13));
    }

    #[test]
    fn unbounded_roots_reserve_only_the_remaining_physical_slots() {
        let bytes = per_lane_arrays([2; 4]);
        let parts = Parts::parse(&bytes).unwrap();
        let mut words = parts
            .program
            .unwrap()
            .0
            .bytes
            .chunks_exact(4)
            .map(|b| u32::from_le_bytes(b.try_into().unwrap()))
            .collect::<Vec<_>>();
        for high in [6, 13, 20, 26] {
            words[high] = u32::MAX;
        }
        // A separate b31 reserves one physical slot. It is declared after
        // b21[] and uses a different register space.
        words.splice(28..28, [0x0700_0059, 0x0030_8e46, 5, 31, 31, 1, 18]);
        words[1] = words.len() as u32;
        let bytes = parts.with_specialized_program(&bytes, &words).unwrap();
        assert!(registers(&bytes).is_err());
        let mut link = RegisterLink::default();
        let lookup = |_, _, _| BindingRange::Root {
            visibility: 0,
            table_end: Some(u32::MAX),
        };
        for _ in 0..2 {
            let (normalized, slots) = link.shader(&bytes, &lookup).unwrap();
            let shader = crate::shaders::dxbc::ComputeShader::parse(&normalized).unwrap();
            assert_eq!(shader.sample_pairs().len(), 128 * 16);
            assert!(slots.buffer_array(0).is_none());
            for (file, count) in [
                (File::Cbv, 13),
                (File::Srv, 128),
                (File::Sampler, 16),
                (File::Uav, 64),
            ] {
                assert_eq!(slots.projection(file, 0), Some(count));
                assert_eq!(slots.projection(file, count - 1), Some(1));
                assert_eq!(slots.projection(file, count), None);
            }
            assert_eq!(slots.location(File::Cbv, 13), (31, 18));
        }
    }

    #[test]
    fn mixed_static_and_per_lane_arrays_preserve_spaces_and_reach_wgsl() {
        use crate::shaders::dxbc::ComputeShader;
        let bytes = per_lane_arrays([2; 4]);
        let (normalized, slots) = registers(&bytes).unwrap();
        let shader = ComputeShader::parse(&normalized).unwrap();
        for (file, base, space) in [
            (File::Cbv, 21, 8),
            (File::Srv, 17, 7),
            (File::Sampler, 2, 13),
            (File::Uav, 13, 4),
        ] {
            assert_eq!(slots.location(file, 0), (base, space));
            assert_eq!(slots.location(file, 1), (base + 1, space));
        }
        assert_eq!(shader.constant_buffers().len(), 2);
        assert_eq!(shader.textures().len(), 2);
        assert_eq!(shader.samplers().len(), 2);
        let module = naga::front::wgsl::parse_str(shader.source()).unwrap();
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::all(),
        )
        .validate(&module)
        .unwrap();
    }

    #[test]
    fn divergent_quads_preserve_implicit_sampling_inside_each_selected_arm() {
        use crate::shaders::{
            ShaderStage,
            dxbc::{Pipeline, Shader},
        };
        let base = crate::test_dxbc::sample_pixel_shader(3);
        #[rustfmt::skip]
        let mut program = [
            0x51, 0,
            0x0700_1858, 0x0030_7000, 1, 9, 10, 0x5555, 4,
            0x0600_005a, 0x0030_6000, 2, 2, 3, 5,
            0x0700_0059, 0x0030_8e46, 3, 4, 4, 1, 6,
            0x0300_0065, 0x0010_20f2, 0,
            0x0200_0068, 1,
            0x0700_0036, 0x0010_0012, 0, 0x0030_800a, 3, 4, 0,
            0x1400_0045, 0x0010_20f2, 0, 0x4002, 0x3f00_0000, 0x3f00_0000, 0, 0,
            0x8620_7e46, 0x20001, 1, 9, 0x0010_000a, 0,
            0x8620_6000, 0x20001, 2, 2, 0x0010_000a, 0,
            0x0100_003e,
        ];
        program[1] = program.len() as u32;
        let bytes = Parts::parse(&base)
            .unwrap()
            .with_specialized_program(&base, &program)
            .unwrap();
        let (code, _) = registers(&bytes).unwrap();
        let vertex =
            Shader::parse(&crate::test_dxbc::vertex_shader(), ShaderStage::Vertex).unwrap();
        let pixel = Shader::parse(&code, ShaderStage::Pixel).unwrap();
        let pipeline = Pipeline::link(&vertex, &pixel).unwrap();
        assert_eq!(pipeline.sample_pairs().len(), 2);
        let module = naga::front::wgsl::parse_str(pipeline.source()).unwrap();
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::all(),
        )
        .validate(&module)
        .unwrap();
    }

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
