use std::collections::{BTreeMap, BTreeSet};

use super::{
    Api, BOOLEAN_CONSTANTS, FLOAT_CONSTANTS, INTEGER_CONSTANTS, Semantic, SemanticUsage,
    ShaderError, Stage, TextureDimension, words,
};

const MAX_WORDS: usize = 65_536;
const MAX_INSTRUCTIONS: usize = 4096;
const MAX_FLOW_DEPTH: usize = 24;
const MAX_EXECUTION_COST: usize = 1_048_576;

pub(super) mod op {
    pub const NOP: u16 = 0;
    pub const MOV: u16 = 1;
    pub const ADD: u16 = 2;
    pub const SUB: u16 = 3;
    pub const MAD: u16 = 4;
    pub const MUL: u16 = 5;
    pub const RCP: u16 = 6;
    pub const RSQ: u16 = 7;
    pub const DP3: u16 = 8;
    pub const DP4: u16 = 9;
    pub const MIN: u16 = 10;
    pub const MAX: u16 = 11;
    pub const SLT: u16 = 12;
    pub const SGE: u16 = 13;
    pub const EXP: u16 = 14;
    pub const LOG: u16 = 15;
    pub const LIT: u16 = 16;
    pub const DST: u16 = 17;
    pub const LRP: u16 = 18;
    pub const FRC: u16 = 19;
    pub const M4X4: u16 = 20;
    pub const M4X3: u16 = 21;
    pub const M3X4: u16 = 22;
    pub const M3X3: u16 = 23;
    pub const M3X2: u16 = 24;
    pub const CALL: u16 = 25;
    pub const CALLNZ: u16 = 26;
    pub const RET: u16 = 28;
    pub const LABEL: u16 = 30;
    pub const LOOP: u16 = 27;
    pub const ENDLOOP: u16 = 29;
    pub const DCL: u16 = 31;
    pub const POW: u16 = 32;
    pub const CRS: u16 = 33;
    pub const SGN: u16 = 34;
    pub const ABS: u16 = 35;
    pub const NRM: u16 = 36;
    pub const SINCOS: u16 = 37;
    pub const REP: u16 = 38;
    pub const ENDREP: u16 = 39;
    pub const IF: u16 = 40;
    pub const IFC: u16 = 41;
    pub const ELSE: u16 = 42;
    pub const ENDIF: u16 = 43;
    pub const BREAK: u16 = 44;
    pub const BREAKC: u16 = 45;
    pub const MOVA: u16 = 46;
    pub const DEFB: u16 = 47;
    pub const DEFI: u16 = 48;
    pub const TEXCOORD: u16 = 64;
    pub const TEXKILL: u16 = 65;
    pub const TEX: u16 = 66;
    pub const TEXBEM: u16 = 67;
    pub const TEXBEML: u16 = 68;
    pub const TEXREG2AR: u16 = 69;
    pub const TEXREG2GB: u16 = 70;
    pub const TEXM3X2PAD: u16 = 71;
    pub const TEXM3X2TEX: u16 = 72;
    pub const TEXM3X3PAD: u16 = 73;
    pub const TEXM3X3TEX: u16 = 74;
    pub const TEXM3X3SPEC: u16 = 76;
    pub const TEXM3X3VSPEC: u16 = 77;
    pub const EXPP: u16 = 78;
    pub const LOGP: u16 = 79;
    pub const CND: u16 = 80;
    pub const DEF: u16 = 81;
    pub const TEXREG2RGB: u16 = 82;
    pub const TEXDP3TEX: u16 = 83;
    pub const TEXM3X2DEPTH: u16 = 84;
    pub const TEXDP3: u16 = 85;
    pub const TEXM3X3: u16 = 86;
    pub const TEXDEPTH: u16 = 87;
    pub const CMP: u16 = 88;
    pub const BEM: u16 = 89;
    pub const DP2ADD: u16 = 90;
    pub const DSX: u16 = 91;
    pub const DSY: u16 = 92;
    pub const TEXLDD: u16 = 93;
    pub const SETP: u16 = 94;
    pub const TEXLDL: u16 = 95;
    pub const BREAKP: u16 = 96;
    pub const PHASE: u16 = 0xfffd;
    pub const COMMENT: u16 = 0xfffe;
    pub const END: u16 = 0xffff;
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(super) enum File {
    Temp,
    Input,
    Float,
    Address,
    Texture,
    Raster,
    Attr,
    Varying,
    Integer,
    Color,
    Depth,
    Sampler,
    Bool,
    Loop,
    HalfTemp,
    Misc,
    Predicate,
    Label,
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(super) struct Register {
    pub file: File,
    pub index: u32,
}

impl Register {
    pub const fn new(file: File, index: u32) -> Self {
        Self { file, index }
    }
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Relative {
    pub register: Register,
    pub lane: u8,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Source {
    pub register: Register,
    pub swizzle: [u8; 4],
    pub modifier: u8,
    pub relative: Option<Relative>,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Destination {
    pub relative: Option<Relative>,
    pub register: Register,
    pub mask: u8,
    pub saturate: bool,
    pub shift: i8,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Declaration {
    pub semantic: Semantic,
    pub mask: u8,
    pub centroid: bool,
}

#[derive(Clone, Debug)]
pub(super) struct Instruction {
    pub opcode: u16,
    pub flags: u8,
    pub destination: Option<Destination>,
    pub sources: Vec<Source>,
    pub predicate: Option<Source>,
    pub coissue: bool,
    pub offset: usize,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Profile {
    api: Api,
    pub stage: Stage,
    pub major: u8,
    pub minor: u8,
}

impl Profile {
    fn decode(api: Api, token: u32) -> Result<Self, ShaderError> {
        let stage = match token >> 16 {
            0xfffe => Stage::Vertex,
            0xffff => Stage::Pixel,
            _ => return Err(ShaderError::invalid(0, "invalid shader version token")),
        };
        let major = (token >> 8) as u8;
        let minor = token as u8;
        match (stage, major, minor) {
            (Stage::Vertex, 1, 1) | (Stage::Pixel, 1, 0..=4) => {}
            (_, 2, 0..=1) | (_, 3, 0) if api == Api::D3d9 => {}
            _ => {
                return Err(ShaderError::unsupported(
                    0,
                    "shader profile is unavailable for this API",
                ));
            }
        }
        Ok(Self {
            api,
            stage,
            major,
            minor,
        })
    }

    pub const fn float_limit(self) -> usize {
        match (self.stage, self.major) {
            (Stage::Vertex, _) if matches!(self.api, Api::D3d8) => 96,
            (Stage::Vertex, _) => FLOAT_CONSTANTS,
            (Stage::Pixel, 1) => 8,
            (Stage::Pixel, 2) => 32,
            (Stage::Pixel, _) => 224,
        }
    }

    fn register(self, token: u32, offset: usize) -> Result<Register, ShaderError> {
        if token & 0x8000_0000 == 0 || token & 0xc000 != 0 {
            return Err(ShaderError::invalid(offset, "invalid parameter token tag"));
        }
        let code = ((token >> 28) & 7) | ((token >> 8) & 24);
        let index = token & 2047;
        let vertex = self.stage == Stage::Vertex;
        let file = match code {
            0 => File::Temp,
            1 => File::Input,
            2 => File::Float,
            3 if vertex => File::Address,
            3 => File::Texture,
            4 if vertex && self.major < 3 => File::Raster,
            5 if vertex && self.major < 3 => File::Attr,
            6 if vertex => File::Varying,
            7 if self.major >= 2 => File::Integer,
            8 if !vertex && self.major >= 2 => File::Color,
            9 if !vertex && self.major >= 2 => File::Depth,
            10 if self.major >= 2 && (!vertex || self.major >= 3) => File::Sampler,
            14 if self.major >= 2 => File::Bool,
            15 if self.major >= 2 => File::Loop,
            16 if !vertex && self.major >= 2 => File::HalfTemp,
            17 if !vertex && self.major >= 3 => File::Misc,
            18 if self.major >= 2 => File::Label,
            19 if self.major >= 3 || self.major == 2 && self.minor != 0 => File::Predicate,
            _ => return Err(ShaderError::unsupported(offset, "shader register file")),
        };
        let limit = match file {
            File::Temp => match (self.stage, self.major, self.minor) {
                (Stage::Vertex, 1, _) => 12,
                (Stage::Pixel, 1, 4) => 6,
                (Stage::Pixel, 1, _) => 2,
                _ => 32,
            },
            File::HalfTemp => 32,
            File::Label if self.major == 2 => 16,
            File::Label => 2048,
            File::Input if vertex => 16,
            File::Input if self.major < 3 => 2,
            File::Input => 10,
            File::Float => self.float_limit() as u32,
            File::Address | File::Loop | File::Predicate | File::Depth => 1,
            File::Texture if self.major == 1 && self.minor < 4 => 4,
            File::Texture if self.major == 1 => 6,
            File::Texture if self.major == 2 => 8,
            File::Texture => 0,
            File::Raster => 3,
            File::Attr | File::Misc => 2,
            File::Varying if self.major < 3 => 8,
            File::Varying => 12,
            File::Integer => INTEGER_CONSTANTS as u32,
            File::Bool => BOOLEAN_CONSTANTS as u32,
            File::Color => 4,
            File::Sampler if vertex => 4,
            File::Sampler => 16,
        };
        if index >= limit {
            return Err(ShaderError::invalid(
                offset,
                "register index exceeds its profile limit",
            ));
        }
        Ok(Register::new(file, index))
    }
}

#[derive(Clone, Debug)]
pub struct Shader {
    bytes: Vec<u8>,
    pub(super) profile: Profile,
    pub(super) instructions: Vec<Instruction>,
    pub(super) declarations: BTreeMap<Register, Vec<Declaration>>,
    pub(super) samplers: BTreeMap<u32, TextureDimension>,
    pub(super) used_samplers: BTreeSet<u32>,
    pub(super) definitions: BTreeMap<Register, [u32; 4]>,
}

impl Shader {
    pub fn decode(api: Api, bytes: &[u8]) -> Result<Self, ShaderError> {
        let data = words(bytes, MAX_WORDS)?;
        let profile = Profile::decode(
            api,
            data.first()
                .copied()
                .ok_or_else(|| ShaderError::invalid(0, "missing shader version token"))?,
        )?;
        let mut decoder = Decoder {
            program: Self {
                bytes: Vec::new(),
                profile,
                instructions: Vec::new(),
                declarations: BTreeMap::new(),
                samplers: BTreeMap::new(),
                used_samplers: BTreeSet::new(),
                definitions: BTreeMap::new(),
            },
            flow: Vec::new(),
            execution_cost: 0,
            matrix_row: None,
            depth_register: None,
            bump_sources: 0,
            in_subroutine: false,
            phase: false,
            output_writes: 0,
            color_writes: 0,
            declared_header: true,
        };
        let mut cursor = 1;
        while let Some(&token) = data.get(cursor) {
            let offset = cursor * 4;
            cursor += 1;
            let opcode = token as u16;
            match opcode {
                op::END if token == u32::from(op::END) && cursor == data.len() => {
                    if decoder.matrix_row.is_some() {
                        return Err(ShaderError::invalid(offset, "unterminated texture matrix"));
                    }
                    if !decoder.flow.is_empty() {
                        return Err(ShaderError::invalid(
                            offset,
                            "unterminated shader control flow",
                        ));
                    }
                    if decoder.program.instructions.iter().any(|ins| {
                        matches!(ins.opcode, op::RET | op::LABEL | op::CALL | op::CALLNZ)
                    }) {
                        decoder.finish_subroutines(offset)?;
                    }
                    if decoder.output_writes == 0
                        && !(profile.major == 3
                            && profile.stage == Stage::Pixel
                            && decoder.program.instructions.iter().any(|i| {
                                i.destination.is_some_and(|d| {
                                    matches!(d.register.file, File::Depth | File::Color)
                                })
                            }))
                        || profile.stage == Stage::Vertex && decoder.output_writes != 15
                    {
                        return Err(ShaderError::invalid(
                            offset,
                            "shader does not write its required stage output",
                        ));
                    }
                    if profile.major == 1 {
                        super::legacy::validate(&decoder.program)?;
                    }
                    decoder.program.bytes = bytes.to_vec();
                    return Ok(decoder.program);
                }
                op::END => return Err(ShaderError::invalid(offset, "malformed shader terminator")),
                op::COMMENT => {
                    if token & 0x8000_0000 != 0 {
                        return Err(ShaderError::invalid(offset, "invalid shader comment token"));
                    }
                    cursor += ((token >> 16) & 0x7fff) as usize;
                    if cursor > data.len() {
                        return Err(ShaderError::invalid(offset, "truncated shader comment"));
                    }
                }
                _ => {
                    if token & 0xa000_0000 != 0
                        || profile.major == 1 && token & 0x1f00_0000 != 0
                        || token & 0x4000_0000 != 0
                            && (profile.stage != Stage::Pixel
                                || profile.major != 1
                                || profile.minor == 4)
                    {
                        return Err(ShaderError::invalid(offset, "reserved instruction flags"));
                    }
                    let limit = if profile.major >= 2 {
                        cursor + ((token >> 24) & 15) as usize
                    } else {
                        data.len()
                    };
                    let packet = data
                        .get(cursor..limit)
                        .ok_or_else(|| ShaderError::invalid(offset, "truncated instruction"))?;
                    let length = decoder.instruction(token, packet, offset)?;
                    if profile.major >= 2 && length != packet.len() {
                        return Err(ShaderError::invalid(
                            offset,
                            "instruction length does not match operands",
                        ));
                    }
                    cursor += length;
                }
            }
        }
        Err(ShaderError::invalid(
            bytes.len(),
            "missing shader terminator",
        ))
    }

    pub fn stage(&self) -> Stage {
        self.profile.stage
    }

    pub fn major(&self) -> u8 {
        self.profile.major
    }

    pub fn minor(&self) -> u8 {
        self.profile.minor
    }

    pub fn sampler_slots(&self) -> impl Iterator<Item = u32> + '_ {
        self.used_samplers.iter().copied()
    }

    pub fn with_legacy_sampler_dimensions(
        &self,
        dimensions: &[TextureDimension],
    ) -> Result<Self, ShaderError> {
        if self.stage() != Stage::Pixel || self.major() != 1 {
            return Err(ShaderError::link(
                "sampler dimensions are implicit only in pixel shader model 1",
            ));
        }
        for ins in &self.instructions {
            if matches!(
                ins.opcode,
                op::TEXM3X3TEX | op::TEXM3X3SPEC | op::TEXM3X3VSPEC
            ) && dimensions.get(ins.destination.unwrap().register.index as usize)
                == Some(&TextureDimension::D2)
            {
                return Err(ShaderError::link(
                    "three-row texture matrix requires a cube or volume texture",
                ));
            }
        }
        let mut shader = self.clone();
        for (slot, dimension) in &mut shader.samplers {
            let bound = dimensions
                .get(*slot as usize)
                .ok_or_else(|| ShaderError::link("missing bound sampler dimension"))?;
            *dimension = *bound;
        }
        Ok(shader)
    }

    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    pub(super) fn declarations(&self, register: Register) -> &[Declaration] {
        self.declarations.get(&register).map_or(&[], Vec::as_slice)
    }

    pub(super) fn declaration_mask(&self, register: Register) -> u8 {
        self.declarations(register)
            .iter()
            .fold(0, |mask, decl| mask | decl.mask)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Block {
    If,
    Else,
    Rep,
    Loop,
}

struct MatrixRow {
    pad: u16,
    rows: u8,
    stage: u32,
    source: Register,
}

struct Decoder {
    program: Shader,
    flow: Vec<Block>,
    execution_cost: usize,
    matrix_row: Option<MatrixRow>,
    depth_register: Option<Register>,
    bump_sources: u8,
    in_subroutine: bool,
    phase: bool,
    output_writes: u8,
    color_writes: u8,
    declared_header: bool,
}

struct Operands<'a> {
    tokens: &'a [u32],
    offset: usize,
    cursor: usize,
    profile: Profile,
}

impl Operands<'_> {
    fn next(&mut self) -> Result<(u32, usize), ShaderError> {
        let offset = self.offset + (self.cursor + 1) * 4;
        let token = self
            .tokens
            .get(self.cursor)
            .copied()
            .ok_or_else(|| ShaderError::invalid(offset, "missing instruction operand"))?;
        self.cursor += 1;
        Ok((token, offset))
    }

    fn address(&mut self) -> Result<Relative, ShaderError> {
        let (token, offset) = self.next()?;
        let register = self.profile.register(token, offset)?;
        let lane = ((token >> 16) & 3) as u8;
        let swizzle = ((token >> 16) & 255) as u8;
        if !matches!(register.file, File::Address | File::Loop)
            || token & 0x0f00_2000 != 0
            || swizzle != 0xe4 && swizzle != lane * 0x55
            || register.file == File::Loop && lane != 0
        {
            return Err(ShaderError::invalid(
                offset,
                "invalid relative address operand",
            ));
        }
        Ok(Relative { register, lane })
    }

    fn destination(&mut self) -> Result<Destination, ShaderError> {
        let (token, offset) = self.next()?;
        let register = self.profile.register(token, offset)?;
        let relative = if token & 0x2000 != 0 {
            if self.profile.major != 3 || register.file != File::Varying {
                return Err(ShaderError::invalid(
                    offset,
                    "relative write requires a vertex shader 3 output",
                ));
            }
            let relative = self.address()?;
            if relative.register.file != File::Loop {
                return Err(ShaderError::invalid(
                    offset,
                    "relative output requires a loop address",
                ));
            }
            Some(relative)
        } else {
            None
        };
        let mask = ((token >> 16) & 15) as u8;
        let modifiers = ((token >> 20) & 15) as u8;
        let shift = ((token >> 24) & 15) as i8;
        let shift = if shift >= 8 { shift - 16 } else { shift };
        if mask == 0
            || modifiers & !3 != 0
            || !(-3..=3).contains(&shift)
            || shift != 0 && (self.profile.stage != Stage::Pixel || self.profile.major >= 2)
        {
            return Err(ShaderError::invalid(
                offset,
                "invalid destination mask or modifiers",
            ));
        }
        Ok(Destination {
            relative,
            register,
            mask,
            saturate: modifiers & 1 != 0,
            shift,
        })
    }

    fn source(&mut self) -> Result<Source, ShaderError> {
        let (token, offset) = self.next()?;
        let register = self.profile.register(token, offset)?;
        let swizzle = std::array::from_fn(|lane| ((token >> (16 + 2 * lane)) & 3) as u8);
        let modifier = ((token >> 24) & 15) as u8;
        if modifier > 13
            || modifier == 13 && !matches!(register.file, File::Bool | File::Predicate)
            || matches!(register.file, File::Bool | File::Predicate) && !matches!(modifier, 0 | 13)
            || register.file == File::Sampler && modifier != 0
            || matches!(modifier, 2..=10)
                && (self.profile.stage != Stage::Pixel || self.profile.major != 1)
            || matches!(modifier, 11 | 12) && self.profile.major < 2
        {
            return Err(ShaderError::invalid(offset, "invalid source modifier"));
        }
        let relative = if token & 0x2000 == 0 {
            None
        } else if !(register.file == File::Float && self.profile.stage == Stage::Vertex
            || register.file == File::Input && self.profile.major == 3)
        {
            return Err(ShaderError::invalid(
                offset,
                "register cannot be read through a relative address",
            ));
        } else if self.profile.major == 1 {
            Some(Relative {
                register: Register::new(File::Address, 0),
                lane: 0,
            })
        } else {
            Some(self.address()?)
        };
        if matches!(
            register.file,
            File::Raster | File::Attr | File::Varying | File::Color | File::Depth
        ) {
            return Err(ShaderError::invalid(
                offset,
                "output register is write-only",
            ));
        }
        Ok(Source {
            register,
            swizzle,
            modifier,
            relative,
        })
    }
}

impl Decoder {
    fn instruction(
        &mut self,
        token: u32,
        packet: &[u32],
        offset: usize,
    ) -> Result<usize, ShaderError> {
        use op::*;
        let opcode = token as u16;
        let profile = self.program.profile;
        let flags = (token >> 16) as u8;
        let coissue = token & 0x4000_0000 != 0;
        let predicated = token & 0x1000_0000 != 0;
        let mut operands = Operands {
            tokens: packet,
            offset,
            cursor: 0,
            profile,
        };
        match opcode {
            DCL | DEF | DEFI | DEFB => {
                if flags != 0 || coissue || predicated || !self.declared_header {
                    return Err(ShaderError::invalid(
                        offset,
                        "misplaced or modified shader definition",
                    ));
                }
                if opcode == DCL {
                    self.declaration(&mut operands)?;
                } else {
                    self.definition(opcode, &mut operands)?;
                }
                return Ok(operands.cursor);
            }
            _ => {}
        }
        self.declared_header = false;
        if self.program.instructions.len() == MAX_INSTRUCTIONS {
            return Err(ShaderError::unsupported(
                offset,
                "shader exceeds the instruction budget",
            ));
        }
        self.charge_execution(offset)?;
        if !match opcode {
            IFC | BREAKC | SETP => (1..=6).contains(&flags),
            TEX if profile.major >= 2 => flags <= 2,
            _ => flags == 0,
        } {
            return Err(ShaderError::invalid(offset, "invalid opcode control bits"));
        }
        let (has_destination, source_count) = operand_shape(profile, opcode, offset)?;
        let destination = if has_destination {
            Some(operands.destination()?)
        } else {
            None
        };
        let predicate = if predicated {
            if !has_destination || matches!(opcode, TEXKILL | TEXDEPTH) {
                return Err(ShaderError::unsupported(
                    offset,
                    "predicate on this instruction",
                ));
            }
            let predicate = operands.source()?;
            if predicate.register.file != File::Predicate {
                return Err(ShaderError::invalid(
                    offset,
                    "expected a predicate register",
                ));
            }
            Some(predicate)
        } else {
            None
        };
        let mut sources = Vec::with_capacity(source_count);
        for _ in 0..source_count {
            sources.push(operands.source()?);
        }
        let instruction = Instruction {
            opcode,
            flags,
            destination,
            sources,
            predicate,
            coissue,
            offset,
        };
        self.validate_instruction(&instruction)?;
        self.program.instructions.push(instruction);
        Ok(operands.cursor)
    }

    fn charge_execution(&mut self, offset: usize) -> Result<(), ShaderError> {
        let nested_loops = self
            .flow
            .iter()
            .filter(|block| matches!(block, Block::Loop | Block::Rep))
            .count();
        let multiplier = 256usize
            .checked_pow(nested_loops as u32)
            .unwrap_or(usize::MAX);
        self.execution_cost = self.execution_cost.saturating_add(multiplier);
        if self.execution_cost > MAX_EXECUTION_COST {
            return Err(ShaderError::unsupported(
                offset,
                "shader exceeds the bounded loop budget",
            ));
        }
        Ok(())
    }

    fn finish_subroutines(&mut self, offset: usize) -> Result<(), ShaderError> {
        if self.in_subroutine
            && self
                .program
                .instructions
                .last()
                .is_none_or(|ins| ins.opcode != op::RET)
        {
            return Err(ShaderError::invalid(
                offset,
                "shader subroutine requires a trailing return",
            ));
        }
        let expanded = super::subroutines::expand(
            &self.program.instructions,
            self.program.profile,
            MAX_INSTRUCTIONS,
        )?;
        self.program.instructions.clear();
        self.output_writes = 0;
        self.color_writes = 0;
        self.execution_cost = 0;
        self.in_subroutine = false;
        for ins in expanded {
            self.charge_execution(ins.offset)?;
            self.validate_instruction(&ins)?;
            self.program.instructions.push(ins);
        }
        Ok(())
    }

    fn definition(&mut self, opcode: u16, operands: &mut Operands<'_>) -> Result<(), ShaderError> {
        let destination = operands.destination()?;
        let expected = match opcode {
            op::DEF => File::Float,
            op::DEFI => File::Integer,
            _ => File::Bool,
        };
        if destination.register.file != expected
            || destination.saturate
            || destination.shift != 0
            || (destination.mask != 15 && !(expected == File::Bool && destination.mask == 1))
        {
            return Err(ShaderError::invalid(
                operands.offset,
                "invalid constant definition register or mask",
            ));
        }
        let mut bits = [0; 4];
        if expected == File::Bool {
            let (value, offset) = operands.next()?;
            if value > 1 {
                return Err(ShaderError::invalid(offset, "invalid boolean constant"));
            }
            bits[0] = value;
        } else {
            for value in &mut bits {
                *value = operands.next()?.0;
            }
        }
        if self
            .program
            .definitions
            .insert(destination.register, bits)
            .is_some()
        {
            return Err(ShaderError::invalid(
                operands.offset,
                "duplicate constant definition",
            ));
        }
        Ok(())
    }

    fn declaration(&mut self, operands: &mut Operands<'_>) -> Result<(), ShaderError> {
        let (usage, usage_offset) = operands.next()?;
        let (register_token, register_offset) = operands.next()?;
        let profile = self.program.profile;
        let register = profile.register(register_token, register_offset)?;
        if profile.stage == Stage::Pixel && profile.major < 2
            || usage & 0x8000_0000 == 0
            || register_token & 0x0f00_2000 != 0
        {
            return Err(ShaderError::invalid(
                usage_offset,
                "invalid register declaration token",
            ));
        }
        if register.file == File::Sampler {
            if usage & !0xf800_0000 != 0 {
                return Err(ShaderError::invalid(
                    usage_offset,
                    "reserved sampler declaration bits",
                ));
            }
            let dimension = match (usage >> 27) & 15 {
                2 => TextureDimension::D2,
                3 => TextureDimension::Cube,
                4 => TextureDimension::D3,
                _ => {
                    return Err(ShaderError::unsupported(
                        usage_offset,
                        "sampler texture dimension",
                    ));
                }
            };
            if self
                .program
                .samplers
                .insert(register.index, dimension)
                .is_some()
            {
                return Err(ShaderError::invalid(
                    register_offset,
                    "duplicate sampler declaration",
                ));
            }
            return Ok(());
        }
        let mask = ((register_token >> 16) & 15) as u8;
        let modifiers = ((register_token >> 20) & 15) as u8;
        let centroid = modifiers & 4 != 0;
        if mask == 0 || modifiers & !6 != 0 || centroid && profile.stage != Stage::Pixel {
            return Err(ShaderError::invalid(
                register_offset,
                "invalid declaration mask or modifiers",
            ));
        }
        use SemanticUsage::*;
        let semantic = match (profile.stage, profile.major, register.file) {
            (Stage::Pixel, 2, File::Input | File::Texture) => {
                if usage != 0x8000_0000 {
                    return Err(ShaderError::invalid(
                        usage_offset,
                        "reserved pixel shader 2 declaration bits",
                    ));
                }
                Semantic::new(
                    if register.file == File::Input {
                        Color
                    } else {
                        TexCoord
                    },
                    register.index as u8,
                )
            }
            (Stage::Pixel, 3, File::Misc) => {
                if usage != 0x8000_0000 || centroid {
                    return Err(ShaderError::invalid(
                        usage_offset,
                        "invalid builtin pixel input declaration",
                    ));
                }
                Semantic::new(Position, register.index as u8)
            }
            (Stage::Vertex, _, File::Input)
            | (Stage::Vertex, 3, File::Varying)
            | (Stage::Pixel, 3, File::Input) => {
                if usage & !0x800f_001f != 0 {
                    return Err(ShaderError::invalid(
                        usage_offset,
                        "reserved semantic declaration bits",
                    ));
                }
                Semantic::parse((usage & 31) as u8, ((usage >> 16) & 15) as u8, usage_offset)?
            }
            _ => {
                return Err(ShaderError::invalid(
                    register_offset,
                    "invalid declared register file",
                ));
            }
        };
        if semantic.usage == PointSize
            && register.file == File::Varying
            && (semantic.index != 0 || mask != 1)
        {
            return Err(ShaderError::invalid(
                register_offset,
                "point size requires a scalar output",
            ));
        }
        if register.file == File::Varying && semantic == Semantic::new(Position, 0) && mask != 15 {
            return Err(ShaderError::invalid(
                register_offset,
                "position output requires a full write mask",
            ));
        }
        if self
            .program
            .declarations
            .iter()
            .any(|(existing, declarations)| {
                existing.file == register.file
                    && declarations.iter().any(|decl| decl.semantic == semantic)
            })
        {
            return Err(ShaderError::invalid(
                register_offset,
                "duplicate declared semantic",
            ));
        }
        let declarations = self.program.declarations.entry(register).or_default();
        if !declarations.is_empty()
            && (profile.major != 3
                || !matches!(
                    (profile.stage, register.file),
                    (Stage::Vertex, File::Varying) | (Stage::Pixel, File::Input)
                )
                || declarations.iter().any(|decl| decl.mask & mask != 0))
        {
            return Err(ShaderError::invalid(
                register_offset,
                "overlapping or unsupported register declarations",
            ));
        }
        declarations.push(Declaration {
            semantic,
            mask,
            centroid,
        });
        Ok(())
    }

    fn validate_instruction(&mut self, ins: &Instruction) -> Result<(), ShaderError> {
        use op::*;
        let profile = self.program.profile;
        let opcode = ins.opcode;
        let offset = ins.offset;
        let reject = |reason| ShaderError::invalid(offset, reason);
        let after_return = self
            .program
            .instructions
            .last()
            .is_some_and(|ins| ins.opcode == RET);
        if after_return != (opcode == LABEL) {
            return Err(reject("a shader label must immediately follow a return"));
        }
        if opcode == RET && !self.flow.is_empty() {
            return Err(reject("return inside an open control-flow block"));
        }
        if opcode == LABEL {
            self.in_subroutine = true;
            self.color_writes = 0;
        }
        if opcode == CALLNZ && !matches!(ins.sources[1].register.file, File::Bool | File::Predicate)
        {
            return Err(reject("conditional call requires a boolean or predicate"));
        }
        if profile.stage == Stage::Pixel && profile.major == 1 {
            self.validate_legacy_texture(ins)?;
        }
        if let Some(dest) = ins.destination {
            if dest.relative.is_some() && !self.in_subroutine && !self.flow.contains(&Block::Loop) {
                return Err(reject("relative output used outside a loop"));
            }
            if profile.major == 3
                && dest.register.file == File::Varying
                && dest.mask & !self.program.declaration_mask(dest.register) != 0
            {
                return Err(reject("vertex output write exceeds its declaration mask"));
            }
            if opcode == TEXKILL {
                if !matches!(dest.register.file, File::Temp | File::Texture | File::Input) {
                    return Err(reject("invalid texkill operand"));
                }
            } else {
                let writable = match dest.register.file {
                    File::Temp
                    | File::HalfTemp
                    | File::Attr
                    | File::Varying
                    | File::Color
                    | File::Depth => true,
                    File::Raster => true,
                    File::Address => opcode == MOVA || opcode == MOV && profile.major == 1,
                    File::Texture => profile.stage == Stage::Pixel && profile.major == 1,
                    File::Predicate => opcode == SETP,
                    _ => false,
                };
                if !writable {
                    return Err(reject(
                        "instruction writes a read-only or unavailable register",
                    ));
                }
                if matches!(opcode, MOVA | SETP)
                    && !matches!(
                        (opcode, dest.register.file),
                        (MOVA, File::Address) | (SETP, File::Predicate)
                    )
                {
                    return Err(reject(
                        "instruction requires an address or predicate destination",
                    ));
                }
                if profile.major == 1 && dest.register.file == File::Address && dest.mask != 1 {
                    return Err(reject(
                        "shader model 1 address register only has an x component",
                    ));
                }
                if dest.register.file == File::Depth && (dest.mask & 1 == 0 || dest.saturate) {
                    return Err(reject("invalid depth output modifier"));
                }
                if profile.stage == Stage::Vertex
                    && (dest.register == Register::new(File::Raster, 0)
                        || dest.register.file == File::Varying
                            && self
                                .program
                                .declarations(dest.register)
                                .iter()
                                .any(|entry| {
                                    entry.semantic == Semantic::new(SemanticUsage::Position, 0)
                                }))
                {
                    self.output_writes |= dest.mask;
                }
                if profile.stage == Stage::Pixel
                    && (dest.register == Register::new(File::Color, 0)
                        || profile.major == 1 && dest.register == Register::new(File::Temp, 0))
                {
                    self.output_writes |= dest.mask;
                }
                if profile.major == 2 && dest.register.file == File::Color {
                    let write = 1 << dest.register.index;
                    if opcode != MOV
                        || dest.mask != 15
                        || dest.saturate
                        || ins.sources[0].swizzle != [0, 1, 2, 3]
                        || ins.sources[0].modifier != 0
                        || self.color_writes & write != 0
                    {
                        return Err(reject(
                            "shader model 2 color outputs require a single unmodified move",
                        ));
                    }
                    self.color_writes |= write;
                }
            }
        }
        for (index, source) in ins.sources.iter().enumerate() {
            let file = source.register.file;
            let label = index == 0 && matches!(opcode, CALL | CALLNZ | LABEL);
            if (file == File::Label) != label
                || label
                    && (source.modifier != 0
                        || source.relative.is_some()
                        || !matches!(source.swizzle, [0, 1, 2, 3] | [0, 0, 0, 0]))
            {
                return Err(reject("invalid shader label operand"));
            }
            if file == File::Sampler && !(index == 1 && matches!(opcode, TEX | TEXLDD | TEXLDL)) {
                return Err(reject("sampler register used as arithmetic input"));
            }
            if file == File::Loop
                && !(opcode == LOOP && index == 0
                    || self.in_subroutine
                    || self.flow.contains(&Block::Loop))
            {
                return Err(reject("loop register used outside a loop"));
            }
            if source
                .relative
                .is_some_and(|address| address.register.file == File::Loop)
                && !self.in_subroutine
                && !self.flow.contains(&Block::Loop)
            {
                return Err(reject("relative loop address used outside a loop"));
            }
            if (profile.major >= 3 && matches!(file, File::Input | File::Misc)
                || profile.major == 2
                    && profile.stage == Stage::Pixel
                    && matches!(file, File::Input | File::Texture))
                && !self.program.declarations.contains_key(&source.register)
            {
                return Err(reject("shader input register lacks a declaration"));
            }
        }
        match opcode {
            M4X4 | M4X3 | M3X4 | M3X3 | M3X2 => {
                let rows = matrix_dimensions(opcode).1;
                if ins.destination.unwrap().mask & !((1 << rows) - 1) != 0 {
                    return Err(reject("matrix write mask exceeds the output dimensions"));
                }
                let src = ins.sources[1];
                let limit = match src.register.file {
                    File::Float => profile.float_limit() as u32,
                    File::Temp | File::HalfTemp => {
                        if profile.major == 1 && profile.stage == Stage::Vertex {
                            12
                        } else {
                            32
                        }
                    }
                    File::Input => {
                        if profile.stage == Stage::Vertex {
                            16
                        } else {
                            10
                        }
                    }
                    _ => return Err(reject("invalid matrix row register")),
                };
                if src.register.index + u32::from(rows) > limit {
                    return Err(reject("matrix rows exceed the register bank"));
                }
            }
            SINCOS => {
                let dest = ins.destination.unwrap();
                let angle = ins.sources[0].swizzle;
                if dest.register.file != File::Temp || dest.mask & !3 != 0 || angle != [angle[0]; 4]
                {
                    return Err(reject(
                        "sincos requires a temporary .x/.y mask and a scalar angle",
                    ));
                }
                if profile.major == 2
                    && (ins.sources[1..]
                        .iter()
                        .any(|source| source.register.file != File::Float)
                        || ins.sources[1].register == ins.sources[2].register)
                {
                    return Err(reject(
                        "shader model 2 sincos requires two distinct float coefficients",
                    ));
                }
            }
            TEX | TEXLDD | TEXLDL | TEXBEM | TEXBEML | TEXREG2AR | TEXREG2GB | TEXREG2RGB
            | TEXDP3TEX | TEXM3X2TEX | TEXM3X3TEX | TEXM3X3SPEC | TEXM3X3VSPEC => {
                let dest = ins.destination.unwrap().register;
                let slot = if profile.major == 1 {
                    if !(profile.minor < 4 && dest.file == File::Texture
                        || profile.minor == 4 && dest.file == File::Temp)
                    {
                        return Err(reject("invalid shader model 1 texture destination"));
                    }
                    if let Some(src) = ins.sources.first()
                        && !(src.register.file == File::Texture
                            || profile.minor == 4 && src.register.file == File::Temp)
                    {
                        return Err(reject("invalid shader model 1 texture source"));
                    }
                    self.program.samplers.entry(dest.index).or_insert(
                        if matches!(opcode, TEXM3X3TEX | TEXM3X3SPEC | TEXM3X3VSPEC) {
                            TextureDimension::Cube
                        } else {
                            TextureDimension::D2
                        },
                    );
                    dest.index
                } else {
                    let sampler = ins.sources[1].register;
                    if sampler.file != File::Sampler
                        || !self.program.samplers.contains_key(&sampler.index)
                    {
                        return Err(reject("texture instruction requires a declared sampler"));
                    }
                    sampler.index
                };
                if opcode == TEX && !self.flow.is_empty() {
                    return Err(ShaderError::unsupported(
                        offset,
                        "implicit gradients inside shader control flow",
                    ));
                }
                let dimension = self.program.samplers[&slot];
                if opcode == TEX && ins.flags == 1 && dimension == TextureDimension::Cube {
                    return Err(ShaderError::unsupported(offset, "projected cube sampling"));
                }
                self.program.used_samplers.insert(slot);
            }
            DSX | DSY if !self.flow.is_empty() => {
                return Err(ShaderError::unsupported(
                    offset,
                    "derivative inside shader control flow",
                ));
            }
            TEXCOORD | TEXDP3 => {
                let dest = ins.destination.unwrap().register;
                let file = if profile.minor == 4 {
                    File::Temp
                } else {
                    File::Texture
                };
                if dest.file != file
                    || opcode == TEXCOORD
                        && profile.minor == 4
                        && ins.sources[0].register.file != File::Texture
                {
                    return Err(reject("invalid texture coordinate register"));
                }
            }
            TEXDEPTH if ins.destination.unwrap().register != Register::new(File::Temp, 5) => {
                return Err(reject("texdepth requires r5 in phase 2"));
            }
            PHASE => {
                if self.phase || self.program.instructions.is_empty() || !self.flow.is_empty() {
                    return Err(reject("unexpected shader phase transition"));
                }
                self.phase = true;
            }
            IF | IFC => {
                if opcode == IF
                    && !matches!(ins.sources[0].register.file, File::Bool | File::Predicate)
                {
                    return Err(reject("if requires boolean or predicate register"));
                }
                self.push(Block::If, offset)?;
            }
            ELSE if self.flow.last() == Some(&Block::If) => {
                *self.flow.last_mut().unwrap() = Block::Else;
            }
            ELSE => return Err(reject("else without matching if")),
            ENDIF if matches!(self.flow.last(), Some(Block::If | Block::Else)) => {
                self.flow.pop();
            }
            ENDIF => return Err(reject("endif without matching if")),
            REP | LOOP => {
                if opcode == LOOP && ins.sources[0].register.file != File::Loop
                    || ins.sources.last().unwrap().register.file != File::Integer
                    || ins.sources.last().unwrap().modifier != 0
                {
                    return Err(reject("invalid loop operand registers"));
                }
                self.push(
                    if opcode == REP {
                        Block::Rep
                    } else {
                        Block::Loop
                    },
                    offset,
                )?;
            }
            ENDREP | ENDLOOP => {
                let expected = if opcode == ENDREP {
                    Block::Rep
                } else {
                    Block::Loop
                };
                if self.flow.pop() != Some(expected) {
                    return Err(reject("loop terminator mismatch"));
                }
            }
            BREAK | BREAKC | BREAKP
                if !self
                    .flow
                    .iter()
                    .any(|block| matches!(block, Block::Rep | Block::Loop)) =>
            {
                return Err(reject("break outside a loop"));
            }
            BREAKP if ins.sources[0].register.file != File::Predicate => {
                return Err(reject("breakp requires predicate register"));
            }
            _ => {}
        }
        if ins.coissue {
            let previous = self
                .program
                .instructions
                .last()
                .ok_or_else(|| reject("co-issue has no preceding instruction"))?;
            let allowed = |opcode| matches!(opcode, MOV..=FRC | CND | CMP);
            if previous.coissue || !allowed(previous.opcode) || !allowed(opcode) {
                return Err(reject("invalid co-issued instructions"));
            }
            let old = previous.destination.unwrap();
            let new = ins.destination.unwrap();
            if old.register == new.register && old.mask & new.mask != 0 {
                return Err(reject("co-issued write masks overlap"));
            }
        }
        Ok(())
    }

    fn validate_legacy_texture(&mut self, ins: &Instruction) -> Result<(), ShaderError> {
        use op::*;
        let invalid = |reason| ShaderError::invalid(ins.offset, reason);
        if let Some(register) = self.depth_register
            && (ins.sources.iter().any(|src| src.register == register)
                || ins.destination.is_some_and(|dst| dst.register == register))
        {
            return Err(invalid("use of consumed depth register"));
        }
        let opcode = ins.opcode;
        if matches!(opcode, TEXBEM | TEXBEML) {
            let dst = ins.destination.unwrap();
            let src = ins.sources[0];
            if src.register.file != File::Texture
                || dst.register.index <= src.register.index
                || src.swizzle != [0, 1, 2, 3]
                || src.modifier != 0 && !(src.modifier == 4 && self.program.minor() >= 2)
                || dst.mask != 15
                || dst.shift != 0
                || dst.saturate
            {
                return Err(invalid("invalid bump texture operands"));
            }
            self.bump_sources |= 1 << src.register.index;
        } else if ins.sources.iter().any(|src| {
            src.register.file == File::Texture && self.bump_sources & (1 << src.register.index) != 0
        }) {
            return Err(invalid(
                "bump offset register cannot be read again by an arithmetic instruction",
            ));
        }
        if opcode == BEM
            && (self.phase
                || ins.destination.unwrap().register.file != File::Temp
                || ins.destination.unwrap().mask != 3
                || self
                    .program
                    .instructions
                    .iter()
                    .any(|previous| previous.opcode == BEM))
        {
            return Err(invalid("bem requires one phase-one two-component write"));
        }
        let matrix = matches!(
            opcode,
            TEXM3X2PAD
                | TEXM3X2TEX
                | TEXM3X2DEPTH
                | TEXM3X3PAD
                | TEXM3X3TEX
                | TEXM3X3
                | TEXM3X3SPEC
                | TEXM3X3VSPEC
        );
        if !matrix && self.matrix_row.is_some() {
            return Err(invalid("interrupted texture matrix sequence"));
        }
        if matrix || opcode == TEXDP3TEX {
            let dst = ins.destination.unwrap();
            let src = ins.sources[0];
            if dst.register.file != File::Texture
                || src.register.file != File::Texture
                || dst.register.index <= src.register.index
                || dst.mask != 15
                || dst.shift != 0
                || dst.saturate
                || src.swizzle != [0, 1, 2, 3]
                || !matches!(src.modifier, 0 | 4)
                || opcode == TEXM3X3SPEC && ins.sources[1].register.file != File::Float
            {
                return Err(invalid("invalid legacy texture matrix operands"));
            }
            if matrix {
                let pad = if matches!(opcode, TEXM3X2PAD | TEXM3X2TEX | TEXM3X2DEPTH) {
                    TEXM3X2PAD
                } else {
                    TEXM3X3PAD
                };
                let previous = self.matrix_row.take();
                let rows = if let Some(previous) = previous {
                    if previous.pad != pad
                        || previous.stage + 1 != dst.register.index
                        || previous.source != src.register
                    {
                        return Err(invalid("texture matrix stages or source do not match"));
                    }
                    previous.rows
                } else {
                    0
                };
                let pads = if pad == TEXM3X2PAD { 1 } else { 2 };
                if opcode == pad && rows < pads {
                    self.matrix_row = Some(MatrixRow {
                        pad,
                        rows: rows + 1,
                        stage: dst.register.index,
                        source: src.register,
                    });
                } else if opcode == pad || rows != pads {
                    return Err(invalid("wrong number of texture matrix rows"));
                }
            }
        }
        if matches!(opcode, TEXM3X2DEPTH | TEXDEPTH) {
            self.depth_register = Some(ins.destination.unwrap().register);
        }
        Ok(())
    }

    fn push(&mut self, block: Block, offset: usize) -> Result<(), ShaderError> {
        if self.flow.len() >= MAX_FLOW_DEPTH {
            return Err(ShaderError::unsupported(
                offset,
                "shader control-flow nesting limit",
            ));
        }
        self.flow.push(block);
        Ok(())
    }
}

fn operand_shape(
    profile: Profile,
    opcode: u16,
    offset: usize,
) -> Result<(bool, usize), ShaderError> {
    use op::*;
    let major = profile.major;
    let minor = profile.minor;
    let pixel = profile.stage == Stage::Pixel;
    let extended = major >= 3 || major == 2 && minor != 0;
    let result = match opcode {
        NOP => (false, 0),
        MOV => (true, 1),
        RCP | RSQ | EXP | LOG | FRC if !pixel || major >= 2 => (true, 1),
        LIT | EXPP | LOGP if !pixel => (true, 1),
        ABS | NRM if major >= 2 => (true, 1),
        ADD | SUB | MUL | DP3 => (true, 2),
        DP4 if !pixel || major >= 2 || minor >= 2 => (true, 2),
        MIN | MAX if !pixel || major >= 2 => (true, 2),
        SLT | SGE | DST if !pixel => (true, 2),
        POW | CRS if major >= 2 => (true, 2),
        M4X4..=M3X2 if !pixel || major >= 2 => (true, 2),
        MAD => (true, 3),
        LRP if pixel || major >= 2 => (true, 3),
        CND if pixel && major == 1 => (true, 3),
        CMP if pixel && (major >= 2 || minor >= 2) => (true, 3),
        DP2ADD if pixel && major >= 2 => (true, 3),
        SGN if !pixel && major >= 2 => (true, if major >= 3 { 1 } else { 3 }),
        SINCOS if major >= 2 => (true, if major >= 3 { 1 } else { 3 }),
        MOVA if !pixel && major >= 2 => (true, 1),
        TEXCOORD | TEX if pixel && major == 1 => (true, usize::from(minor == 4)),
        TEXKILL if pixel => (true, 0),
        TEX if pixel && major >= 2 => (true, 2),
        BEM if pixel && major == 1 && minor == 4 => (true, 2),
        TEXBEM | TEXBEML | TEXREG2AR | TEXREG2GB if pixel && major == 1 && minor < 4 => (true, 1),
        TEXM3X2PAD | TEXM3X2TEX | TEXM3X3PAD | TEXM3X3TEX | TEXM3X3VSPEC
            if pixel && major == 1 && minor < 4 =>
        {
            (true, 1)
        }
        TEXM3X3SPEC if pixel && major == 1 && minor < 4 => (true, 2),
        TEXM3X2DEPTH if pixel && major == 1 && minor == 3 => (true, 1),
        TEXREG2RGB | TEXDP3 | TEXM3X3 | TEXDP3TEX
            if pixel && major == 1 && (2..4).contains(&minor) =>
        {
            (true, 1)
        }
        TEXDEPTH if pixel && major == 1 && minor == 4 => (true, 0),
        DSX | DSY if pixel && extended => (true, 1),
        TEXLDD if pixel && extended => (true, 4),
        TEXLDL if major >= 3 => (true, 2),
        SETP if extended => (true, 2),
        PHASE if pixel && major == 1 && minor == 4 => (false, 0),
        LOOP if major >= 2 && (!pixel || major >= 3) => (false, 2),
        ENDLOOP if major >= 2 && (!pixel || major >= 3) => (false, 0),
        CALL | LABEL if major >= 2 && (!pixel || extended) => (false, 1),
        CALLNZ if major >= 2 && (!pixel || extended) => (false, 2),
        RET if major >= 2 && (!pixel || extended) => (false, 0),
        IF | REP if major >= 2 && (!pixel || extended) => (false, 1),
        ELSE | ENDIF | ENDREP if major >= 2 && (!pixel || extended) => (false, 0),
        IFC | BREAKC if extended => (false, 2),
        BREAK if extended => (false, 0),
        BREAKP if extended => (false, 1),
        _ => return Err(ShaderError::opcode(offset, opcode)),
    };
    Ok(result)
}

pub(super) fn matrix_dimensions(opcode: u16) -> (u8, u8) {
    match opcode {
        op::M4X4 => (4, 4),
        op::M4X3 => (4, 3),
        op::M3X4 => (3, 4),
        op::M3X3 => (3, 3),
        op::M3X2 => (3, 2),
        _ => unreachable!(),
    }
}
