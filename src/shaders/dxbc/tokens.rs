use super::{
    BindingModel, ComputeConstantBuffer, CounterMode, CounterUse, Input, SamplePair, SamplerUse,
    ShaderError, Stage, StorageAccess, StorageKind, StorageTextureUse, StorageUse, SystemValue,
    TextureComponent, TextureDimension, TextureUse,
    container::Chunk,
    geometry::{GeometryDeclarations, GeometryInput, GeometryOutput},
    tessellation::{DomainDeclarations, HullPhaseKind, TessellationDomain},
};
use std::collections::{BTreeMap, HashSet};

const MAX_SIGNATURE_REGISTERS: usize = 32;
const MAX_TEMPS: usize = 4096;
const MAX_CONSTANT_SLOTS: usize = 14;
pub(super) const MAX_IMMEDIATE_CONSTANTS: usize = 4096;
pub(super) const IMMEDIATE_CONSTANT_DECLARATION: u32 = 0x0000_1835;
// Internal specialization data, separate from a shader's declared immediate constants.
pub(super) const CLASS_OFFSET_DECLARATION: u32 = 0x07ff_f835;
const CUSTOM_DATA: u32 = 53;

pub(super) fn instruction_length(words: &[u32], offset: usize) -> Option<usize> {
    let token = *words.get(offset)?;
    let length = if token & 2047 == CUSTOM_DATA {
        let size = *words.get(offset + 1)? as usize;
        if size < 2 {
            return None;
        }
        size
    } else {
        ((token >> 24) & 127) as usize
    };
    (length != 0 && length <= words.len() - offset).then_some(length)
}
const MAX_INSTRUCTIONS: usize = 65_536;
mod barriers;
pub(super) mod feedback;
mod flow;
#[cfg(any(test, target_arch = "wasm32"))]
pub(super) mod indirect_writes;
pub(super) mod raw;
mod samplers;
pub(crate) mod sm51;
mod subroutines;
mod uniform_resources;
use flow::Flow;
const MAX_STORAGE_BINDINGS: usize = super::BUFFER_SRV_SLOTS + super::UAV_SLOTS;
const MAX_SHARED_WORDS: u32 = 8192;
const GLOBALLY_COHERENT: u32 = 1 << 16;
const RASTERIZER_ORDERED: u32 = 1 << 17;

pub(super) fn register_count(masks: &[u8; MAX_SIGNATURE_REGISTERS]) -> u32 {
    masks
        .iter()
        .rposition(|&mask| mask != 0)
        .map_or(0, |index| index as u32 + 1)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum LiteralBank {
    Immediate,
    Class,
}

impl LiteralBank {
    pub(super) const ALL: [Self; 2] = [Self::Immediate, Self::Class];

    pub(super) const fn index(self) -> usize {
        match self {
            Self::Immediate => 0,
            Self::Class => 1,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Register {
    Temp(u32),
    IndexableTemp {
        bank: u32,
        index: RegisterIndex,
    },
    Input(u32),
    RelativeInput(RelativeIndex),
    IndexedInput {
        vertex: RegisterIndex,
        register: RegisterIndex,
        control_output: bool,
    },
    RelativeOutput(RelativeIndex),
    HullInstance,
    GeometryId(GeometryId),
    PatchInput(RegisterIndex),
    DomainLocation,
    Stream(u32),
    Output(u32),
    OutputDepth(SystemValue),
    InputCoverage,
    InputInnerCoverage,
    OutputCoverage,
    OutputStencilRef,
    ConstantBuffer {
        slot: u32,
        register: u32,
    },
    RelativeConstantBuffer {
        slot: u32,
        index: RelativeIndex,
    },
    LiteralBuffer {
        bank: LiteralBank,
        index: RegisterIndex,
    },
    UniformConstantBuffer {
        slot: RelativeIndex,
        index: RegisterIndex,
    },
    Resource(u32),
    Rasterizer,
    Sampler(u32),
    Uav(u32),
    GroupShared(u32),
    ComputeInput(ComputeInput),
    Null,
    Immediate([u32; 4]),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct RelativeIndex {
    pub base: u32,
    pub register: RelativeRegister,
    pub lane: u8,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum RelativeRegister {
    Temp(u32),
    IndexableTemp { bank: u32, index: u32 },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum RegisterIndex {
    Immediate(u32),
    Relative(RelativeIndex),
}

#[derive(Clone, Copy, Debug)]
pub(super) struct AttributeRange {
    pub start: u32,
    pub end: u32,
    pub mask: u8,
}

#[derive(Clone, Debug, Default)]
pub(super) struct IndexedInputs {
    pub rows: [u32; 32],
    pub attribute_ranges: [Option<AttributeRange>; 32],
    pub relative_attribute: bool,
    pub relative_input: bool,
}

#[derive(Clone, Debug, Default)]
pub(super) struct HullDeclarations {
    pub phase_instances: Option<u32>,
    instance_declared: bool,
    pub output_ranges: [Option<AttributeRange>; 32],
    pub relative_output: bool,
}

pub(super) struct PhaseSignatures<'a> {
    pub geometry_output: Option<&'a [Vec<Input>; 4]>,
    pub input: &'a [Input],
    pub output: &'a [Input],
    pub patch: &'a [Input],
    pub control_output: &'a [Input],
}

#[derive(Clone, Debug)]
pub(super) struct TempArray {
    pub bank: u32,
    pub registers: u32,
    mask: u8,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct SharedMemory {
    pub slot: u32,
    pub base: u32,
    pub words: u32,
    pub kind: StorageKind,
}

#[derive(Clone, Copy, Debug)]
pub(super) enum Storage {
    External(StorageUse),
    Shared(SharedMemory),
}

impl Storage {
    pub(super) fn kind(self) -> StorageKind {
        match self {
            Self::External(storage) => storage.kind,
            Self::Shared(storage) => storage.kind,
        }
    }

    fn writable(self) -> bool {
        match self {
            Self::External(storage) => storage.access == StorageAccess::ReadWrite,
            Self::Shared(_) => true,
        }
    }

    fn mark_use(self, external: &mut [bool; MAX_STORAGE_BINDINGS], shared: &mut HashSet<u32>) {
        match self {
            Self::External(storage) => external[storage.bounds_index() as usize] = true,
            Self::Shared(storage) => {
                shared.insert(storage.slot);
            }
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(super) enum AtomicOp {
    Add,
    And,
    Or,
    Xor,
    Exchange,
    CompareExchange,
    MinSigned,
    MaxSigned,
    MinUnsigned,
    MaxUnsigned,
}

impl AtomicOp {
    pub(super) const ALL: [Self; 10] = [
        Self::Add,
        Self::And,
        Self::Or,
        Self::Xor,
        Self::Exchange,
        Self::CompareExchange,
        Self::MinSigned,
        Self::MaxSigned,
        Self::MinUnsigned,
        Self::MaxUnsigned,
    ];

    pub(super) fn bit(self) -> u16 {
        1 << self as u16
    }

    fn decode(code: u32) -> Self {
        match code {
            169 | 181 => Self::And,
            170 | 182 => Self::Or,
            171 | 183 => Self::Xor,
            172 | 185 => Self::CompareExchange,
            173 | 180 => Self::Add,
            174 | 186 => Self::MaxSigned,
            175 | 187 => Self::MinSigned,
            176 | 188 => Self::MaxUnsigned,
            177 | 189 => Self::MinUnsigned,
            184 => Self::Exchange,
            _ => unreachable!(),
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub(super) enum AtomicTarget {
    Buffer(Storage),
    Texture(u32),
}

#[derive(Clone, Debug)]
pub(super) struct Atomic {
    pub operation: AtomicOp,
    pub destination: Option<(Register, u8)>,
    pub target: AtomicTarget,
    pub address: Source,
    pub value: Source,
    pub compare: Option<Source>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum GeometryId {
    Primitive,
    Instance,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum ComputeInput {
    Dispatch,
    Group,
    Local,
    Index,
}

impl ComputeInput {
    pub(super) const ALL: [Self; 4] = [Self::Dispatch, Self::Group, Self::Local, Self::Index];
}

#[derive(Debug, Clone, Copy)]
pub(super) enum Modifier {
    Identity,
    Negate,
    IntegerNegate,
    Absolute,
    AbsoluteNegate,
}

#[derive(Debug, Clone, Copy)]
pub(super) struct Source {
    pub register: Register,
    pub swizzle: [u8; 4],
    pub modifier: Modifier,
}

#[derive(Clone, Copy, Debug)]
pub(super) enum Compare {
    Equal,
    NotEqual,
    Less,
    GreaterEqual,
}

#[derive(Clone, Copy, Debug)]
pub(super) enum Derivative {
    X,
    Y,
    XCoarse,
    XFine,
    YCoarse,
    YFine,
}

#[derive(Clone, Copy, Debug)]
pub(super) enum Op {
    Wave(super::wave::Wave),
    // None selects a lane explicitly. X, Y and diagonal use XOR masks 1, 2 and 3.
    QuadRead(Option<u32>),
    Tan,
    Acos,
    Asin,
    Atan,
    Cosh,
    Sinh,
    Tanh,
    Add,
    And,
    BufferInfo,
    CheckAccessFullyMapped,
    BitExtract(bool),
    BitInsert,
    MaskedSad,
    BitReverse,
    BitCount,
    CompareFloat(Compare),
    CompareInt(Compare, bool),
    Derivative(Derivative),
    Div,
    Dot(u8),
    Exp2,
    FirstLeadingBit(bool),
    FirstTrailingBit,
    Fract,
    FToInt(bool),
    FloatToHalf,
    HalfToFloat,
    IAdd,
    IntExtremum { maximum: bool, signed: bool },
    INegate,
    IMad,
    ShiftLeft,
    ShiftRight(bool),
    IToF,
    Load,
    LoadMs,
    LoadTyped,
    LoadTypedBuffer,
    LoadRaw,
    LoadStructured,
    Lod,
    LodWithHoistedGradient,
    Log2,
    Mad,
    Min,
    Max,
    Mov,
    Mul,
    Not,
    Or,
    ResourceInfo(u32),
    SampleInfo { integer: bool },
    SamplePosition,
    EvaluateInput(Evaluation),
    Select,
    Round,
    Floor,
    Ceil,
    Trunc,
    InverseSqrt,
    Sample,
    SampleBias,
    SampleLevel,
    SampleGradient,
    SampleWithHoistedGradient,
    SampleCompare,
    SampleCompareLevelZero,
    SampleCompareWithHoistedGradient,
    Gather { comparison: bool, offset: bool },
    Sqrt,
    UToF,
    Xor,
    Reciprocal,
}

#[derive(Clone, Copy, Debug)]
pub(super) enum Evaluation {
    Snapped,
    Sample,
    Centroid,
}

fn feedback_opcode(code: u32) -> Option<(u32, bool)> {
    // The WDDM 1.3 instructions retain the base resource operands.
    let (base, clamp) = match code {
        219 => (109, false),
        220..=222 => (code - 94, false),
        223..=224 => (code - 178, false),
        225..=227 => (163 + (code - 225) * 2, false),
        228 => (72, false),
        229 => (71, false),
        230 => (69, true),
        231 => (74, true),
        232 => (73, true),
        233 => (70, true),
        _ => return None,
    };
    Some((base, clamp))
}

impl Op {
    pub(super) fn destination_count(code: u32) -> Option<usize> {
        match code {
            38 | 77 | 78 | 81 | 132 | 133 | 219..=233 => Some(2),
            121 | 178..=189 => Some(1),
            58 | 164 | 166 | 168..=177 | 190 | 0x700..=0x703 => Some(0),
            _ => Self::new(code, 0).ok().map(|_| 1),
        }
    }

    fn new(code: u32, at: usize) -> Result<(Self, usize), ShaderError> {
        Ok(match code {
            0 => (Self::Add, 2),
            1 => (Self::And, 2),
            11 => (Self::Derivative(Derivative::X), 1),
            12 => (Self::Derivative(Derivative::Y), 1),
            14 => (Self::Div, 2),
            15..=17 => (Self::Dot((code - 13) as u8), 2),
            24 => (Self::CompareFloat(Compare::Equal), 2),
            25 => (Self::Exp2, 1),
            26 => (Self::Fract, 1),
            27 => (Self::FToInt(true), 1),
            28 => (Self::FToInt(false), 1),
            29 => (Self::CompareFloat(Compare::GreaterEqual), 2),
            30 => (Self::IAdd, 2),
            32 => (Self::CompareInt(Compare::Equal, false), 2),
            33 => (Self::CompareInt(Compare::GreaterEqual, true), 2),
            34 => (Self::CompareInt(Compare::Less, true), 2),
            35 | 82 => (Self::IMad, 3),
            36 | 37 | 83 | 84 => (
                Self::IntExtremum {
                    maximum: matches!(code, 36 | 83),
                    signed: code < 80,
                },
                2,
            ),
            39 => (Self::CompareInt(Compare::NotEqual, false), 2),
            40 => (Self::INegate, 1),
            41 => (Self::ShiftLeft, 2),
            42 => (Self::ShiftRight(true), 2),
            43 => (Self::IToF, 1),
            45 => (Self::Load, 2),
            46 => (Self::LoadMs, 3),
            47 => (Self::Log2, 1),
            49 => (Self::CompareFloat(Compare::Less), 2),
            50 => (Self::Mad, 3),
            51 => (Self::Min, 2),
            52 => (Self::Max, 2),
            54 => (Self::Mov, 1),
            55 => (Self::Select, 3),
            56 => (Self::Mul, 2),
            57 => (Self::CompareFloat(Compare::NotEqual), 2),
            59 => (Self::Not, 1),
            60 => (Self::Or, 2),
            61 => (Self::ResourceInfo(0), 2),
            64 => (Self::Round, 1),
            65 => (Self::Floor, 1),
            66 => (Self::Ceil, 1),
            67 => (Self::Trunc, 1),
            68 => (Self::InverseSqrt, 1),
            69 => (Self::Sample, 3),
            70 => (Self::SampleCompare, 4),
            71 => (Self::SampleCompareLevelZero, 4),
            72 => (Self::SampleLevel, 4),
            73 => (Self::SampleGradient, 5),
            74 => (Self::SampleBias, 4),
            75 => (Self::Sqrt, 1),
            79 => (Self::CompareInt(Compare::Less, false), 2),
            80 => (Self::CompareInt(Compare::GreaterEqual, false), 2),
            85 => (Self::ShiftRight(false), 2),
            86 => (Self::UToF, 1),
            87 => (Self::Xor, 2),
            108 => (Self::Lod, 3),
            109 => (
                Self::Gather {
                    comparison: false,
                    offset: false,
                },
                3,
            ),
            110 => (Self::SamplePosition, 2),
            111 => (Self::SampleInfo { integer: false }, 1),
            122 => (Self::Derivative(Derivative::XCoarse), 1),
            123 => (Self::Derivative(Derivative::XFine), 1),
            124 => (Self::Derivative(Derivative::YCoarse), 1),
            125 => (Self::Derivative(Derivative::YFine), 1),
            126 => (
                Self::Gather {
                    comparison: true,
                    offset: false,
                },
                4,
            ),
            127 => (
                Self::Gather {
                    comparison: false,
                    offset: true,
                },
                4,
            ),
            128 => (
                Self::Gather {
                    comparison: true,
                    offset: true,
                },
                5,
            ),
            129 => (Self::Reciprocal, 1),
            130 => (Self::FloatToHalf, 1),
            131 => (Self::HalfToFloat, 1),
            134 => (Self::BitCount, 1),
            135 => (Self::FirstLeadingBit(false), 1),
            136 => (Self::FirstTrailingBit, 1),
            137 => (Self::FirstLeadingBit(true), 1),
            138 | 139 => (Self::BitExtract(code == 139), 3),
            140 => (Self::BitInsert, 4),
            141 => (Self::BitReverse, 1),
            163 => (Self::LoadTyped, 2),
            165 => (Self::LoadRaw, 2),
            167 => (Self::LoadStructured, 3),
            203 => (Self::EvaluateInput(Evaluation::Snapped), 2),
            204 => (Self::EvaluateInput(Evaluation::Sample), 2),
            205 => (Self::EvaluateInput(Evaluation::Centroid), 1),
            213 => (Self::MaskedSad, 3),
            234 => (Self::CheckAccessFullyMapped, 1),
            0x704 => (Self::QuadRead(None), 2),
            0x705..=0x707 => (Self::QuadRead(Some(code - 0x704)), 1),
            0x708 => (Self::Tan, 1),
            0x709 => (Self::Acos, 1),
            0x70a => (Self::Asin, 1),
            0x70b => (Self::Atan, 1),
            0x70c => (Self::Cosh, 1),
            0x70d => (Self::Sinh, 1),
            0x70e => (Self::Tanh, 1),
            _ => {
                let (wave, count) = super::wave::Wave::decode(code)
                    .ok_or_else(|| ShaderError::unsupported(at, "DXBC opcode"))?;
                (Self::Wave(wave), count)
            }
        })
    }

    fn floating_modifiers(self) -> bool {
        !matches!(
            self,
            Self::And
                | Self::Wave(_)
                | Self::QuadRead(_)
                | Self::BufferInfo
                | Self::CheckAccessFullyMapped
                | Self::BitCount
                | Self::BitExtract(_)
                | Self::BitInsert
                | Self::MaskedSad
                | Self::BitReverse
                | Self::CompareInt(..)
                | Self::FirstLeadingBit(_)
                | Self::FirstTrailingBit
                | Self::IAdd
                | Self::IntExtremum { .. }
                | Self::INegate
                | Self::IMad
                | Self::ShiftLeft
                | Self::ShiftRight(_)
                | Self::IToF
                | Self::Load
                | Self::LoadMs
                | Self::LoadTyped
                | Self::LoadTypedBuffer
                | Self::LoadRaw
                | Self::LoadStructured
                | Self::Lod
                | Self::LodWithHoistedGradient
                | Self::Not
                | Self::Or
                | Self::ResourceInfo(_)
                | Self::Sample
                | Self::SampleBias
                | Self::SampleLevel
                | Self::SampleGradient
                | Self::SampleWithHoistedGradient
                | Self::SampleCompare
                | Self::SampleCompareLevelZero
                | Self::SampleCompareWithHoistedGradient
                | Self::Gather { .. }
                | Self::UToF
                | Self::Xor
        )
    }

    pub(super) fn floating_alu(self) -> bool {
        self.floating_modifiers()
            && !matches!(
                self,
                Self::Mov | Self::Select | Self::FToInt(_) | Self::FloatToHalf | Self::HalfToFloat
            )
    }

    pub(super) fn samples(self) -> bool {
        matches!(
            self,
            Self::Sample
                | Self::SampleBias
                | Self::SampleLevel
                | Self::SampleGradient
                | Self::SampleWithHoistedGradient
                | Self::SampleCompare
                | Self::SampleCompareLevelZero
                | Self::SampleCompareWithHoistedGradient
                | Self::Lod
                | Self::LodWithHoistedGradient
                | Self::Gather { .. }
        )
    }

    fn implicit_sample(self) -> bool {
        matches!(
            self,
            Self::Sample | Self::SampleBias | Self::SampleCompare | Self::Lod
        )
    }

    pub(super) fn lod_query(self) -> bool {
        matches!(self, Self::Lod | Self::LodWithHoistedGradient)
    }

    pub(super) fn comparison_sample(self) -> bool {
        matches!(
            self,
            Self::SampleCompare
                | Self::SampleCompareLevelZero
                | Self::SampleCompareWithHoistedGradient
                | Self::Gather {
                    comparison: true,
                    ..
                }
        )
    }

    pub(super) fn gathers(self) -> bool {
        matches!(self, Self::Gather { .. })
    }

    pub(super) fn texture_operand(self) -> usize {
        if matches!(self, Self::Gather { offset: true, .. }) {
            2
        } else {
            1
        }
    }

    pub(super) fn hoisted_sample_gradient(self) -> bool {
        matches!(
            self,
            Self::SampleWithHoistedGradient
                | Self::SampleCompareWithHoistedGradient
                | Self::LodWithHoistedGradient
        )
    }

    pub(super) fn needs_quad(self) -> bool {
        self.implicit_sample()
            || self.hoisted_sample_gradient()
            || matches!(self, Self::Derivative(_) | Self::QuadRead(_))
    }

    pub(super) fn loads_texture(self) -> bool {
        matches!(self, Self::Load | Self::LoadMs)
    }

    fn read_mask(self, write_mask: u8) -> u8 {
        match self {
            Self::Dot(count) => (1 << count) - 1,
            Self::CheckAccessFullyMapped | Self::Wave(_) | Self::QuadRead(_) => 1,
            _ => write_mask,
        }
    }
}

#[derive(Clone, Debug)]
pub(super) struct Instruction {
    pub operation: Op,
    pub destination: Register,
    pub mask: u8,
    pub sources: [Source; 5],
    pub source_count: usize,
    pub saturate: bool,
    pub texture_offset: Option<[i8; 3]>,
    pub feedback: Option<(Register, u8)>,
    pub min_lod: Option<Source>,
}

#[derive(Clone, Copy, Debug)]
pub(super) enum IntegerPair {
    Multiply { signed: bool },
    Divide,
    AddWithCarry,
    SubtractWithBorrow,
}

#[derive(Clone, Debug)]
pub(super) enum Step {
    Write(Instruction),
    SinCos {
        sine: Option<(Register, u8)>,
        cosine: Option<(Register, u8)>,
        source: Source,
        saturate: bool,
    },
    IntegerPair {
        operation: IntegerPair,
        destinations: [Option<(Register, u8)>; 2],
        sources: [Source; 2],
    },
    If {
        condition: Source,
        nonzero: bool,
    },
    Else,
    EndIf,
    Loop {
        wave_vote: bool,
    },
    EndLoop,
    Switch(Source),
    SwitchCases(Vec<Option<u32>>),
    EndSwitch,
    Jump {
        exits: bool,
        condition: Option<(Source, bool)>,
    },
    Return(Option<(Source, bool)>),
    Call {
        label: u32,
        condition: Option<(Source, bool)>,
    },
    Discard {
        condition: Source,
        nonzero: bool,
    },
    Store {
        storage: Storage,
        address: Source,
        offset: Option<Source>,
        value: Source,
        mask: u8,
    },
    StoreTyped {
        slot: u32,
        address: Source,
        value: Source,
    },
    Atomic(Atomic),
    Feedback(feedback::FeedbackWrite),
    Counter {
        slot: u32,
        increment: bool,
        destination: Option<(Register, u8)>,
    },
    GeometryOutput {
        emit: bool,
        cut: bool,
        stream: u32,
    },
    Barrier {
        shared: bool,
        storage: bool,
        rendezvous: bool,
        offset: usize,
    },
}

impl Step {
    pub(super) fn write(&self) -> Option<&Instruction> {
        if let Self::Write(instruction) = self {
            Some(instruction)
        } else {
            None
        }
    }

    pub(super) fn saturates(&self) -> bool {
        match self {
            Self::Write(inst) => inst.saturate,
            Self::SinCos { saturate, .. } => *saturate,
            _ => false,
        }
    }

    pub(super) fn floating_alu(&self) -> bool {
        matches!(self, Self::SinCos { .. })
            || self
                .write()
                .is_some_and(|inst| inst.operation.floating_alu())
    }
}

#[derive(Clone, Debug, Default)]
pub(super) struct Program {
    pub waves: bool,
    pub pixel_quad_reads: bool,
    pub version: (u8, u8),
    pub instructions: Vec<Step>,
    pub subroutines: BTreeMap<u32, usize>,
    pub input_masks: [u8; MAX_SIGNATURE_REGISTERS],
    pub interpolation: [[u8; 4]; MAX_SIGNATURE_REGISTERS],
    pub written_outputs: [u8; MAX_SIGNATURE_REGISTERS],
    pub declared_outputs: [u8; MAX_SIGNATURE_REGISTERS],
    pub depth_output: Option<SystemValue>,
    pub input_coverage: bool,
    pub input_inner_coverage: bool,
    pub output_coverage: bool,
    pub output_stencil_ref: bool,
    pub force_early_depth_stencil: bool,
    pub temporaries: usize,
    pub temp_arrays: Vec<TempArray>,
    pub constants: Vec<ComputeConstantBuffer>,
    pub dynamic_constants: [bool; MAX_CONSTANT_SLOTS],
    pub literal_buffers: [Vec<[u32; 4]>; 2],
    pub uniform_constant_slots: bool,
    pub textures: Vec<TextureUse>,
    pub samplers: Vec<SamplerUse>,
    pub sample_pairs: Vec<SamplePair>,
    pub uses_texture_load: bool,
    pub uses_tiled_feedback: bool,
    pub pixel_needs_quad: bool,
    pub geometry: GeometryDeclarations,
    pub indexed_input: IndexedInputs,
    pub control_output: IndexedInputs,
    pub control_output_masks: [u8; 32],
    pub control_output_read: [u8; 32],
    pub domain: DomainDeclarations,
    pub hull: HullDeclarations,
    pub compute_inputs: [u8; 4],
    pub workgroup_size: Option<[u32; 3]>,
    pub storage: Vec<StorageUse>,
    pub indexed_buffers: u128,
    pub(super) indexed_textures: u128,
    pub(super) indexed_samplers: u128,
    pub buffer_uav_data_mask: u64,
    pub storage_textures: Vec<StorageTextureUse>,
    pub globally_coherent_uavs: u64,
    pub rasterizer_ordered_uavs: u64,
    pub global_uav_fence: bool,
    pub uniform_controls: Vec<usize>,
    pub split_fences: BTreeMap<usize, Vec<(usize, bool)>>,
    pub schedule_fences: bool,
    pub counters: Vec<CounterUse>,
    pub shared_memory: BTreeMap<u32, SharedMemory>,
    pub shared_words: u32,
    pub input_read: [u8; MAX_SIGNATURE_REGISTERS],
    pub pulled_inputs: [u8; MAX_SIGNATURE_REGISTERS],
}

impl Program {
    pub(super) fn indexed_sampler(&self, slot: u32) -> bool {
        self.indexed_samplers.checked_shr(slot).unwrap_or(0) & 1 != 0
    }

    fn uav_access_flags(&mut self, stage: Stage, slot: u32, controls: u32) -> u32 {
        if controls & GLOBALLY_COHERENT != 0 {
            self.globally_coherent_uavs |= 1 << slot;
        }
        let mut flags = controls & !GLOBALLY_COHERENT;
        if stage == Stage::Pixel && controls & RASTERIZER_ORDERED != 0 {
            self.rasterizer_ordered_uavs |= 1 << slot;
            flags &= !RASTERIZER_ORDERED;
        }
        flags
    }

    // Prefer a plain word for control broadcasts. A workgroupUniformLoad
    // of an atomic word is not accepted as a scalar on every WebGPU backend.
    // Keep the in-place fallback for programs using the entire TGSM budget.
    pub(super) fn separate_control_word(&self) -> bool {
        !self.uniform_controls.is_empty() && self.shared_words < MAX_SHARED_WORDS
    }

    pub(super) fn fence_scratch_words(&self) -> u32 {
        if self.schedule_fences && !self.fence_scratch_in_shared() {
            2
        } else {
            u32::from(self.separate_control_word())
        }
    }

    pub(super) fn fence_scratch_in_shared(&self) -> bool {
        self.schedule_fences && self.shared_words > MAX_SHARED_WORDS - 2
    }

    pub(super) fn has_storage_textures(&self) -> bool {
        self.storage_textures
            .iter()
            .any(|view| view.read || view.write)
    }

    pub(super) fn needs_coherent_groups(&self) -> bool {
        self.global_uav_fence
            && (self.storage.iter().any(|view| {
                view.access == StorageAccess::ReadWrite
                    && self.globally_coherent_uavs & (1 << view.slot) != 0
            }) || self.storage_textures.iter().any(|view| {
                (view.read || view.write) && self.globally_coherent_uavs & (1 << view.slot) != 0
            }))
    }
}

#[derive(Clone, Default)]
struct Defined {
    temps: Vec<u8>,
    outputs: [u8; MAX_SIGNATURE_REGISTERS],
}

impl Defined {
    fn intersect(&mut self, other: Self) {
        for (defined, other) in self.temps.iter_mut().zip(other.temps) {
            *defined &= other;
        }
        for (defined, other) in self.outputs.iter_mut().zip(other.outputs) {
            *defined &= other;
        }
    }

    fn write(
        &mut self,
        target: (Register, u8),
        output_masks: &[u8; MAX_SIGNATURE_REGISTERS],
        at: usize,
    ) -> Result<(), ShaderError> {
        let (register, mask) = target;
        let defined = match register {
            Register::Temp(index) => self.temps.get_mut(index as usize),
            Register::Output(index)
                if output_masks
                    .get(index as usize)
                    .is_some_and(|declared| mask & !declared == 0) =>
            {
                self.outputs.get_mut(index as usize)
            }
            _ => None,
        }
        .ok_or_else(|| ShaderError::invalid(at, "DXBC destination is not declared"))?;
        *defined |= mask;
        Ok(())
    }
}

#[derive(Clone, Copy)]
enum Selection {
    Empty,
    Mask(u8),
    Swizzle([u8; 4]),
}

struct Operand {
    register: Register,
    selection: Selection,
    modifier: Modifier,
}

enum File {
    Input,
    Output,
}

struct Cursor<'a> {
    words: &'a [u32],
    offset: usize,
    position: usize,
    stage: Stage,
}

#[derive(Default)]
struct ResourceExtensions {
    shape: Option<(u32, u32)>,
    format: Option<u32>,
    offset: Option<[i8; 3]>,
}

fn texture_dimension(token: u32, at: usize) -> Result<TextureDimension, ShaderError> {
    Ok(match token {
        2 => TextureDimension::D1,
        3 => TextureDimension::D2,
        4 => TextureDimension::D2Ms,
        5 => TextureDimension::D3,
        6 => TextureDimension::Cube,
        7 => TextureDimension::D1Array,
        8 => TextureDimension::D2Array,
        9 => TextureDimension::D2MsArray,
        10 => TextureDimension::CubeArray,
        _ => return Err(ShaderError::unsupported(at, "DXBC texture dimension")),
    })
}

fn texture_component(token: u32, at: usize) -> Result<TextureComponent, ShaderError> {
    Ok(match token {
        0x1111 | 0x2222 | 0x5555 => TextureComponent::Float,
        0x3333 => TextureComponent::Sint,
        0x4444 => TextureComponent::Uint,
        _ => return Err(ShaderError::unsupported(at, "DXBC texture type")),
    })
}

fn typed_buffer_extensions(
    binding: Storage,
    extensions: &ResourceExtensions,
    at: usize,
) -> Result<(), ShaderError> {
    let StorageKind::Typed { component, .. } = binding.kind() else {
        return Err(ShaderError::invalid(
            at,
            "DXBC typed instruction needs a typed buffer",
        ));
    };
    if extensions.offset.is_some()
        || extensions.shape.is_some_and(|shape| shape != (1, 0))
        || extensions
            .format
            .map(|format| texture_component(format, at))
            .transpose()?
            .is_some_and(|format| format != component)
    {
        return Err(ShaderError::invalid(at, "DXBC typed buffer extension"));
    }
    Ok(())
}

fn typed_storage_use(
    bindings: &[StorageTextureUse],
    slot: u32,
    extension: &ResourceExtensions,
    at: usize,
) -> Result<usize, ShaderError> {
    let index = bindings
        .iter()
        .position(|binding| binding.slot == slot)
        .ok_or_else(|| ShaderError::invalid(at, "undeclared DXBC typed UAV"))?;
    let binding = bindings[index];
    if extension.offset.is_some() {
        return Err(ShaderError::invalid(at, "DXBC typed UAV offset"));
    }
    if let Some((dimension, stride)) = extension.shape
        && (stride != 0 || texture_dimension(dimension, at)? != binding.dimension)
    {
        return Err(ShaderError::invalid(at, "DXBC typed UAV extension shape"));
    }
    if let Some(format) = extension.format
        && texture_component(format, at)? != binding.component
    {
        return Err(ShaderError::invalid(at, "DXBC typed UAV extension format"));
    }
    Ok(index)
}

impl Cursor<'_> {
    fn at(&self) -> usize {
        self.offset + self.position * 4
    }

    fn take(&mut self) -> Result<u32, ShaderError> {
        let value = *self
            .words
            .get(self.position)
            .ok_or_else(|| ShaderError::invalid(self.at(), "truncated DXBC instruction"))?;
        self.position += 1;
        Ok(value)
    }

    fn resource_extensions(&mut self, mut token: u32) -> Result<ResourceExtensions, ShaderError> {
        let mut result = ResourceExtensions::default();
        while token >> 31 != 0 {
            let at = self.at();
            token = self.take()?;
            match token & 63 {
                1 if result.offset.is_none() && token & !0x801f_fe3f == 0 => {
                    result.offset = Some(std::array::from_fn(|axis| {
                        let bits = ((token >> (9 + axis * 4)) & 15) as i8;
                        (bits << 4) >> 4
                    }));
                }
                2 if result.shape.is_none() && token & 0x7f80_0000 == 0 => {
                    let stride = (token >> 11) & 4095;
                    result.shape = Some(((token >> 6) & 31, stride));
                }
                3 if result.format.is_none() && token & 0x7fc0_0000 == 0 => {
                    let format = (token >> 6) & 65535;
                    if (0..4).any(|lane| !(1..=8).contains(&((format >> (lane * 4)) & 15))) {
                        return Err(ShaderError::invalid(at, "DXBC resource return type"));
                    }
                    result.format = Some(format);
                }
                _ => {
                    return Err(ShaderError::unsupported(
                        at,
                        "DXBC resource opcode extension",
                    ));
                }
            }
        }
        Ok(result)
    }

    fn operand(&mut self) -> Result<Operand, ShaderError> {
        self.decode_operand(false)
    }

    fn decode_operand(&mut self, relative: bool) -> Result<Operand, ShaderError> {
        let at = self.at();
        let word = self.take()?;
        let file = (word >> 12) & 255;
        let dimensions = (word >> 20) & 3;
        let indices = (word >> 22) & 511;
        let dynamic_index =
            !relative && matches!(file, 3 | 8) && dimensions == 2 && matches!(indices, 16 | 24);
        use HullPhaseKind::{ControlPoint, Fork, Join};
        let indexed_input = matches!(
            (self.stage, file),
            (Stage::Geometry | Stage::Hull(ControlPoint), 1)
                | (Stage::Domain | Stage::Hull(Fork | Join), 25)
                | (Stage::Hull(Fork | Join), 26)
        );
        let hull_instance = matches!(
            (self.stage, file),
            (Stage::Hull(ControlPoint), 22) | (Stage::Hull(Fork), 23) | (Stage::Hull(Join), 24)
        );
        let patch_input = matches!(self.stage, Stage::Domain | Stage::Hull(Join)) && file == 27;
        let relative_pixel_input = !relative
            && self.stage == Stage::Pixel
            && file == 1
            && dimensions == 1
            && matches!(indices, 2 | 3);
        let relative_output = !relative
            && matches!(self.stage, Stage::Hull(Fork | Join))
            && file == 2
            && dimensions == 1
            && matches!(indices, 2 | 3);
        let array_index = !relative
            && indexed_input
            && dimensions == 2
            && matches!(indices & 7, 0 | 2 | 3)
            && matches!(indices >> 3, 0 | 2 | 3);
        let patch_index = !relative && patch_input && dimensions == 1 && matches!(indices, 2 | 3);
        let literal_index =
            !relative && matches!(file, 9 | 29) && dimensions == 1 && matches!(indices, 2 | 3);
        let uniform_constant_slot = !relative
            && file == 8
            && dimensions == 2
            && matches!(indices & 7, 2 | 3)
            && matches!(indices >> 3, 0 | 2 | 3);
        if indices != 0
            && !dynamic_index
            && !array_index
            && !patch_index
            && !relative_output
            && !relative_pixel_input
            && !literal_index
            && !uniform_constant_slot
        {
            return Err(ShaderError::unsupported(
                at,
                "relative or wide DXBC operand index",
            ));
        }
        let modifier = if word >> 31 != 0 {
            let extension = self.take()?;
            if extension & 63 != 1
                || extension & !0x0001_ffff != 0
                || !matches!(extension >> 14, 0..=2 | 4 | 5)
            {
                return Err(ShaderError::unsupported(at, "DXBC operand extension"));
            }
            // Minimum-precision operands may execute at full 32-bit precision.
            match (extension >> 6) & 255 {
                0 => Modifier::Identity,
                1 => Modifier::Negate,
                2 => Modifier::Absolute,
                3 => Modifier::AbsoluteNegate,
                _ => return Err(ShaderError::unsupported(at, "DXBC operand extension")),
            }
        } else {
            Modifier::Identity
        };
        let components = word & 3;
        let selection = match (components, (word >> 2) & 3) {
            (0, 0)
                if (matches!(file, 6 | 7 | 11 | 13 | 16 | 30 | 31 | 36 | 37) || hull_instance)
                    && word & 0xff0 == 0 =>
            {
                Selection::Empty
            }
            (1, 0) if matches!(file, 1 | 4 | 11 | 12 | 15 | 35..=39 | 41 | 42) || hull_instance => {
                Selection::Swizzle([0; 4])
            }
            (2, 0) if word & 0xf00 == 0 => Selection::Mask(((word >> 4) & 15) as u8),
            (2, 1) => {
                Selection::Swizzle(std::array::from_fn(|i| ((word >> (4 + i * 2)) & 3) as u8))
            }
            (2, 2) if word & 0xfc0 == 0 => Selection::Swizzle([((word >> 4) & 3) as u8; 4]),
            _ => return Err(ShaderError::invalid(at, "invalid DXBC operand components")),
        };
        let register = match (file, dimensions) {
            (0, 1) => Register::Temp(self.take()?),
            (1, 1) => match self.index(indices)? {
                RegisterIndex::Immediate(index) => Register::Input(index),
                RegisterIndex::Relative(index) => Register::RelativeInput(index),
            },
            (1 | 25 | 26, 2) if indexed_input => Register::IndexedInput {
                vertex: self.index(indices & 7)?,
                register: self.index(indices >> 3)?,
                control_output: file == 26,
            },
            (27, 1) if patch_input => Register::PatchInput(self.index(indices)?),
            (22..=24, 0) if hull_instance => Register::HullInstance,
            (28, 0) if self.stage == Stage::Domain => Register::DomainLocation,
            (11 | 37, 0) => Register::GeometryId(if file == 11 {
                GeometryId::Primitive
            } else {
                GeometryId::Instance
            }),
            (16, 1) => Register::Stream(self.take()?),
            (2, 1) => match self.index(indices)? {
                RegisterIndex::Immediate(slot) => Register::Output(slot),
                RegisterIndex::Relative(index) => Register::RelativeOutput(index),
            },
            (4, 0) if components == 1 => Register::Immediate([self.take()?; 4]),
            (4, 0) => Register::Immediate([self.take()?, self.take()?, self.take()?, self.take()?]),
            (9 | 29, 1) => Register::LiteralBuffer {
                bank: if file == 9 {
                    LiteralBank::Immediate
                } else {
                    LiteralBank::Class
                },
                index: self.index(indices)?,
            },
            (6, 1) => Register::Sampler(self.take()?),
            (7, 1) => Register::Resource(self.take()?),
            (14, 0) => Register::Rasterizer,
            (8, 2) if uniform_constant_slot => {
                let RegisterIndex::Relative(slot) = self.index(indices & 7)? else {
                    unreachable!()
                };
                Register::UniformConstantBuffer {
                    slot,
                    index: self.index(indices >> 3)?,
                }
            }
            (3 | 8, 2) => {
                let slot = self.take()?;
                let index = self.index(indices >> 3)?;
                match (file, index) {
                    (3, index) => Register::IndexableTemp { bank: slot, index },
                    (_, RegisterIndex::Immediate(register)) => {
                        Register::ConstantBuffer { slot, register }
                    }
                    (_, RegisterIndex::Relative(index)) => {
                        Register::RelativeConstantBuffer { slot, index }
                    }
                }
            }
            (13, 0) if components == 0 => Register::Null,
            (12, 0) if components == 1 => Register::OutputDepth(SystemValue::Depth),
            (38, 0) if components == 1 => Register::OutputDepth(SystemValue::DepthGreaterEqual),
            (39, 0) if components == 1 => Register::OutputDepth(SystemValue::DepthLessEqual),
            (41, 0) if components == 1 => Register::OutputStencilRef,
            (15, 0) if components == 1 => Register::OutputCoverage,
            (35, 0) if components == 1 => Register::InputCoverage,
            (42, 0) if components == 1 => Register::InputInnerCoverage,
            (30, 1) => Register::Uav(self.take()?),
            (31, 1) => Register::GroupShared(self.take()?),
            (32..=34 | 36, 0) => Register::ComputeInput(match file {
                32 => ComputeInput::Dispatch,
                33 => ComputeInput::Group,
                34 => ComputeInput::Local,
                _ => ComputeInput::Index,
            }),
            (0..=4 | 6..=8 | 11..=16 | 30..=39, _) => {
                return Err(ShaderError::invalid(
                    at,
                    "invalid DXBC operand index dimensions",
                ));
            }
            _ => return Err(ShaderError::unsupported(at, "DXBC operand register file")),
        };
        Ok(Operand {
            register,
            selection,
            modifier,
        })
    }

    fn index(&mut self, representation: u32) -> Result<RegisterIndex, ShaderError> {
        Ok(match representation {
            0 => RegisterIndex::Immediate(self.take()?),
            2 => RegisterIndex::Relative(self.relative_index(0)?),
            3 => {
                let base = self.take()?;
                RegisterIndex::Relative(self.relative_index(base)?)
            }
            _ => unreachable!(),
        })
    }

    fn relative_index(&mut self, base: u32) -> Result<RelativeIndex, ShaderError> {
        let at = self.at();
        let source = self.decode_operand(true)?.source(at)?;
        let register = match source.register {
            Register::Temp(index) => RelativeRegister::Temp(index),
            Register::IndexableTemp {
                bank,
                index: RegisterIndex::Immediate(index),
            } => RelativeRegister::IndexableTemp { bank, index },
            _ => {
                return Err(ShaderError::unsupported(
                    at,
                    "unsupported DXBC relative index register",
                ));
            }
        };
        let lane = source.swizzle[0];
        if !matches!(source.modifier, Modifier::Identity) || source.swizzle != [lane; 4] {
            return Err(ShaderError::invalid(
                at,
                "invalid DXBC relative index selection",
            ));
        }
        Ok(RelativeIndex {
            base,
            register,
            lane,
        })
    }

    fn condition(&mut self, at: usize) -> Result<Source, ShaderError> {
        let condition = self.operand()?.source(at)?;
        if !matches!(condition.modifier, Modifier::Identity)
            || condition.swizzle != [condition.swizzle[0]; 4]
        {
            return Err(ShaderError::invalid(at, "invalid DXBC condition source"));
        }
        Ok(condition)
    }

    fn optional_destination(&mut self, at: usize) -> Result<Option<(Register, u8)>, ShaderError> {
        let operand = self.operand()?;
        if matches!(operand.register, Register::Null)
            && matches!(operand.modifier, Modifier::Identity)
        {
            return Ok(None);
        }
        Ok(Some((operand.register, operand.write_mask(at)?)))
    }
}

fn geometry_stream(operands: &mut Cursor<'_>, at: usize) -> Result<u32, ShaderError> {
    let operand = operands.operand()?;
    match operand {
        Operand {
            register: Register::Stream(stream @ 0..=3),
            selection: Selection::Empty,
            modifier: Modifier::Identity,
        } => Ok(stream),
        _ => Err(ShaderError::invalid(at, "invalid DXBC geometry stream")),
    }
}

impl Operand {
    fn write_mask(&self, at: usize) -> Result<u8, ShaderError> {
        if matches!(
            self.register,
            Register::OutputDepth(_) | Register::OutputCoverage | Register::OutputStencilRef
        ) && matches!(self.modifier, Modifier::Identity)
        {
            return Ok(1);
        }
        if let Selection::Mask(mask @ 1..=15) = self.selection
            && matches!(self.modifier, Modifier::Identity)
        {
            return Ok(mask);
        }
        Err(ShaderError::invalid(at, "invalid DXBC write mask"))
    }

    fn source(self, at: usize) -> Result<Source, ShaderError> {
        let swizzle = match (self.selection, self.register) {
            (Selection::Empty, Register::Sampler(_)) => [0, 1, 2, 3],
            (Selection::Swizzle(swizzle), register)
                if !matches!(register, Register::Sampler(_)) || swizzle == [swizzle[0]; 4] =>
            {
                swizzle
            }
            (Selection::Mask(_), Register::Immediate(_)) => [0, 1, 2, 3],
            _ => return Err(ShaderError::invalid(at, "invalid DXBC source selection")),
        };
        Ok(Source {
            register: self.register,
            swizzle,
            modifier: self.modifier,
        })
    }
}

impl Program {
    pub(super) fn storage_at(&self, register: Register) -> Option<Storage> {
        let (access, slot) = match register {
            Register::Resource(slot) => (StorageAccess::ReadOnly, slot),
            Register::Uav(slot) => (StorageAccess::ReadWrite, slot),
            Register::GroupShared(slot) => {
                return self.shared_memory.get(&slot).copied().map(Storage::Shared);
            }
            _ => return None,
        };
        self.storage
            .iter()
            .copied()
            .find(|use_| use_.slot == slot && use_.access == access)
            .map(Storage::External)
    }

    fn relative_available(&self, index: RelativeIndex, defined: &Defined) -> bool {
        let mask = match index.register {
            RelativeRegister::Temp(register) => defined
                .temps
                .get(register as usize)
                .copied()
                .unwrap_or_default(),
            RelativeRegister::IndexableTemp { bank, index } => self
                .temp_arrays
                .iter()
                .find(|array| array.bank == bank && index < array.registers)
                .map_or(0, |array| array.mask),
        };
        mask & (1 << index.lane) != 0
    }

    fn indexed_temp_mask(
        &self,
        bank: u32,
        index: RegisterIndex,
        defined: &Defined,
        at: usize,
    ) -> Result<u8, ShaderError> {
        let array = self
            .temp_arrays
            .iter()
            .find(|array| array.bank == bank)
            .ok_or_else(|| ShaderError::invalid(at, "undeclared DXBC indexable temporary"))?;
        let available = match index {
            RegisterIndex::Immediate(index) => index < array.registers,
            RegisterIndex::Relative(index) => self.relative_available(index, defined),
        };
        if !available {
            return Err(ShaderError::invalid(
                at,
                "unavailable DXBC indexable temporary address",
            ));
        }
        Ok(array.mask)
    }

    fn indexed_range(
        &self,
        index: RegisterIndex,
        ranges: &[Option<AttributeRange>; MAX_SIGNATURE_REGISTERS],
        defined: &Defined,
        at: usize,
    ) -> Result<AttributeRange, ShaderError> {
        match index {
            RegisterIndex::Immediate(slot) if slot < MAX_SIGNATURE_REGISTERS as u32 => {
                Ok(AttributeRange {
                    start: slot,
                    end: slot + 1,
                    mask: 15,
                })
            }
            RegisterIndex::Relative(index) if self.relative_available(index, defined) => ranges
                .get(index.base as usize)
                .copied()
                .flatten()
                .ok_or_else(|| ShaderError::invalid(at, "undeclared DXBC input attribute range")),
            _ => Err(ShaderError::invalid(at, "DXBC indexed input out of range")),
        }
    }

    fn write_destination(
        &self,
        defined: &mut Defined,
        target: (Register, u8),
        output_masks: &[u8; MAX_SIGNATURE_REGISTERS],
        at: usize,
    ) -> Result<(), ShaderError> {
        if let (Register::IndexableTemp { bank, index }, mask) = target {
            if mask & !self.indexed_temp_mask(bank, index, defined, at)? != 0 {
                return Err(ShaderError::invalid(
                    at,
                    "DXBC indexable temporary write mask",
                ));
            }
            return Ok(());
        }
        if let (Register::RelativeOutput(index), mask) = target {
            let range = self.indexed_range(
                RegisterIndex::Relative(index),
                &self.hull.output_ranges,
                defined,
                at,
            )?;
            if mask & !range.mask != 0
                || output_masks[range.start as usize..range.end as usize]
                    .iter()
                    .any(|&declared| mask & !declared != 0)
            {
                return Err(ShaderError::invalid(at, "DXBC indexed output write mask"));
            }
            return Ok(());
        }
        if target == (Register::OutputCoverage, 1) && self.output_coverage {
            return Ok(());
        }
        if target == (Register::OutputStencilRef, 1) && self.output_stencil_ref {
            return Ok(());
        }
        if let (Register::OutputDepth(mode), 1) = target
            && self.depth_output == Some(mode)
        {
            return Ok(());
        }
        defined.write(target, output_masks, at)
    }

    fn read(
        &mut self,
        source: &Source,
        mask: u8,
        defined: &Defined,
        constants: &mut [bool; MAX_CONSTANT_SLOTS],
        at: usize,
    ) -> Result<(), ShaderError> {
        let required = source
            .swizzle
            .iter()
            .enumerate()
            .filter(|&(i, _)| mask & (1 << i) != 0)
            .fold(0, |lanes, (_, lane)| lanes | (1 << lane));
        let available = match source.register {
            Register::InputCoverage if self.input_coverage => 1,
            Register::InputInnerCoverage if self.input_inner_coverage => 1,
            Register::Input(index) => {
                if let Some(read) = self.input_read.get_mut(index as usize) {
                    *read |= required;
                }
                self.input_masks
                    .get(index as usize)
                    .copied()
                    .unwrap_or_default()
            }
            Register::RelativeInput(index) => {
                let range = self.indexed_range(
                    RegisterIndex::Relative(index),
                    &self.indexed_input.attribute_ranges,
                    defined,
                    at,
                )?;
                self.indexed_input.relative_attribute = true;
                let slots = range.start as usize..range.end as usize;
                let mut available = range.mask;
                for slot in slots {
                    self.input_read[slot] |= required;
                    available &= self.input_masks[slot];
                }
                available
            }
            Register::Temp(index) => defined
                .temps
                .get(index as usize)
                .copied()
                .unwrap_or_default(),
            Register::IndexedInput {
                vertex,
                register,
                control_output,
            } => {
                let indexed = if control_output {
                    &self.control_output
                } else {
                    &self.indexed_input
                };
                let range = self.indexed_range(register, &indexed.attribute_ranges, defined, at)?;
                if let RegisterIndex::Relative(index) = vertex
                    && !self.relative_available(index, defined)
                {
                    return Err(ShaderError::invalid(at, "unwritten DXBC input row index"));
                }
                let (indexed, masks, reads) = if control_output {
                    (
                        &mut self.control_output,
                        &self.control_output_masks,
                        &mut self.control_output_read,
                    )
                } else {
                    (
                        &mut self.indexed_input,
                        &self.input_masks,
                        &mut self.input_read,
                    )
                };
                indexed.relative_attribute |= matches!(register, RegisterIndex::Relative(_));
                let mut available = range.mask;
                for slot in range.start as usize..range.end as usize {
                    let rows = indexed.rows[slot];
                    if rows == 0
                        || matches!(vertex, RegisterIndex::Immediate(vertex) if vertex >= rows)
                    {
                        return Err(ShaderError::invalid(
                            at,
                            "DXBC indexed input row out of range",
                        ));
                    }
                    reads[slot] |= required;
                    available &= masks[slot];
                }
                indexed.relative_input |=
                    indexed.relative_attribute || matches!(vertex, RegisterIndex::Relative(_));
                available
            }
            Register::HullInstance if self.hull.instance_declared => 1,
            Register::PatchInput(index) => {
                let range = self.indexed_range(index, &self.domain.patch_ranges, defined, at)?;
                self.domain.relative_patch |= matches!(index, RegisterIndex::Relative(_));
                let mut available = range.mask;
                for slot in range.start as usize..range.end as usize {
                    self.domain.patch_reads[slot] |= required;
                    available &= self.domain.patch_masks[slot];
                }
                available
            }
            Register::DomainLocation => self.domain.position_mask,
            Register::GeometryId(id) if self.geometry.declared_ids[id as usize] => {
                self.geometry.read_ids[id as usize] = true;
                1
            }
            Register::ComputeInput(input) => self.compute_inputs[input as usize],
            Register::IndexableTemp { bank, index } => {
                self.indexed_temp_mask(bank, index, defined, at)?
            }
            Register::LiteralBuffer { bank, index }
                if !self.literal_buffers[bank.index()].is_empty() =>
            {
                if let RegisterIndex::Relative(index) = index
                    && !self.relative_available(index, defined)
                {
                    return Err(ShaderError::invalid(
                        at,
                        "unwritten DXBC relative immediate constant index",
                    ));
                }
                15
            }
            Register::Immediate(_) => 15,
            Register::ConstantBuffer { slot, register }
                if self
                    .constants
                    .iter()
                    .any(|entry| entry.slot == slot && register < entry.registers) =>
            {
                constants[slot as usize] = true;
                15
            }
            Register::UniformConstantBuffer { slot, index }
                if self.version.0 == 5 && !self.constants.is_empty() =>
            {
                if !self.relative_available(slot, defined)
                    || matches!(index, RegisterIndex::Relative(index) if !self.relative_available(index, defined))
                {
                    return Err(ShaderError::invalid(
                        at,
                        "unwritten DXBC uniform constant index",
                    ));
                }
                self.uniform_constant_slots = true;
                for declaration in &self.constants {
                    constants[declaration.slot as usize] = true;
                }
                15
            }
            Register::RelativeConstantBuffer { slot, index }
                if self
                    .dynamic_constants
                    .get(slot as usize)
                    .is_some_and(|&dynamic| dynamic) =>
            {
                if !self.relative_available(index, defined) {
                    return Err(ShaderError::invalid(at, "unwritten DXBC relative index"));
                }
                constants[slot as usize] = true;
                15
            }
            _ => 0,
        };
        if required & !available != 0 {
            return Err(ShaderError::invalid(
                at,
                "DXBC source is unavailable or unwritten",
            ));
        }
        Ok(())
    }

    pub(super) fn parse(
        chunk: Chunk<'_>,
        stage: Stage,
        input: &[Input],
        output: &[Input],
        patch: &[Input],
        model: BindingModel,
    ) -> Result<Self, ShaderError> {
        Self::parse_with_signatures(
            chunk,
            stage,
            model,
            PhaseSignatures {
                input,
                output,
                patch,
                control_output: &[],
                geometry_output: None,
            },
        )
    }

    pub(super) fn parse_geometry(
        chunk: Chunk<'_>,
        input: &[Input],
        streams: &[Vec<Input>; 4],
        model: BindingModel,
    ) -> Result<Self, ShaderError> {
        Self::parse_with_signatures(
            chunk,
            Stage::Geometry,
            model,
            PhaseSignatures {
                input,
                output: &streams[0],
                patch: &[],
                control_output: &[],
                geometry_output: Some(streams),
            },
        )
    }

    fn parse_with_signatures(
        chunk: Chunk<'_>,
        stage: Stage,
        model: BindingModel,
        signatures: PhaseSignatures<'_>,
    ) -> Result<Self, ShaderError> {
        if chunk.bytes.len() > MAX_INSTRUCTIONS * 16 * 4 {
            return Err(ShaderError::unsupported(
                chunk.offset,
                "DXBC program exceeds word limit",
            ));
        }
        if !chunk.bytes.len().is_multiple_of(4) {
            return Err(ShaderError::invalid(chunk.offset, "unaligned DXBC program"));
        }
        let words = chunk
            .bytes
            .chunks_exact(4)
            .map(|bytes| u32::from_le_bytes(bytes.try_into().unwrap()))
            .collect::<Vec<_>>();
        let [version_token, len, ..] = words.as_slice() else {
            return Err(ShaderError::invalid(
                chunk.offset,
                "truncated DXBC program header",
            ));
        };
        if *len as usize != words.len() {
            return Err(ShaderError::invalid(
                chunk.offset + 4,
                "DXBC program length mismatch",
            ));
        }
        let stage_code = match stage {
            Stage::Pixel => 0,
            Stage::Vertex => 1,
            Stage::Compute => 5,
            Stage::Geometry => 2,
            Stage::Domain => 4,
            Stage::Hull(_) => 3,
        };
        if version_token >> 16 != stage_code || version_token & 0xff00 != 0 {
            return Err(ShaderError::invalid(
                chunk.offset,
                "DXBC shader stage mismatch",
            ));
        }
        let version = (
            ((version_token >> 4) & 15) as u8,
            (version_token & 15) as u8,
        );
        if !matches!(version, (4, 0 | 1) | (5, 0))
            || matches!(stage, Stage::Compute | Stage::Domain) && version != (5, 0)
        {
            return Err(ShaderError::unsupported(
                chunk.offset,
                "DXBC shader model version",
            ));
        }
        Self::parse_body(
            &words[2..],
            chunk.offset + 8,
            stage,
            model,
            signatures,
            Self {
                version,
                ..Default::default()
            },
        )
    }

    pub(super) fn parse_hull_phase(
        words: &[u32],
        offset: usize,
        stage: HullPhaseKind,
        shape: TessellationDomain,
        model: BindingModel,
        signatures: PhaseSignatures<'_>,
    ) -> Result<Self, ShaderError> {
        let program = Self {
            version: (5, 0),
            domain: DomainDeclarations {
                shape: Some(shape),
                ..Default::default()
            },
            ..Default::default()
        };
        Self::parse_body(
            words,
            offset,
            Stage::Hull(stage),
            model,
            signatures,
            program,
        )
    }

    fn parse_body(
        words: &[u32],
        offset: usize,
        stage: Stage,
        model: BindingModel,
        PhaseSignatures {
            geometry_output,
            input,
            output,
            patch,
            control_output,
        }: PhaseSignatures<'_>,
        mut program: Self,
    ) -> Result<Self, ShaderError> {
        use HullPhaseKind::{Fork, Join};
        if let BindingModel::Indexed {
            buffers,
            textures,
            samplers,
        } = model
        {
            program.indexed_textures = textures;
            program.indexed_buffers = buffers;
            program.indexed_samplers = samplers;
        }
        let version = program.version;
        let lowered = if version.0 == 5 {
            uniform_resources::lower(words, offset)?
        } else {
            std::borrow::Cow::Borrowed(words)
        };
        let words = lowered.as_ref();
        let ordinary_calls = subroutines::present(words);
        let mut calls = Vec::new();
        let mut subroutine = None;
        let mut output_masks = [0; MAX_SIGNATURE_REGISTERS];
        let mut read_constants = [false; MAX_CONSTANT_SLOTS];
        let mut declared_textures = [None; TextureUse::SLOTS];
        let mut samplers = samplers::Samplers::default();
        let mut read_textures = [false; TextureUse::SLOTS];
        let mut read_dimensions = [false; TextureUse::SLOTS];
        let mut feedback_uavs = [0u64; TextureUse::SLOTS];
        let mut addressed_cubes = [false; TextureUse::SLOTS];
        let mut used_storage = [false; MAX_STORAGE_BINDINGS];
        let mut used_storage_metadata = [false; MAX_STORAGE_BINDINGS];
        let mut used_shared = HashSet::new();
        let mut geometry_streams = 0u8;
        let mut current_stream = 0usize;
        let mut stream_masks = [[0; MAX_SIGNATURE_REGISTERS]; 4];
        let mut defined = Defined::default();
        let mut flow = Flow::default();
        let mut declarations = true;
        let mut finished = false;
        let mut global_flags_declared = false;
        let mut position = 0;
        let mut instruction_count = 0;
        while position < words.len() {
            let at = offset + position * 4;
            let code = words[position] & 2047;
            if finished && code != 44 {
                return Err(ShaderError::unsupported(
                    at,
                    "DXBC instructions after return",
                ));
            }
            instruction_count += 1;
            if instruction_count > MAX_INSTRUCTIONS {
                return Err(ShaderError::unsupported(
                    at,
                    "DXBC instruction count exceeds limit",
                ));
            }
            let token = words[position];
            let length = instruction_length(words, position)
                .ok_or_else(|| ShaderError::invalid(at, "invalid DXBC instruction length"))?;
            let header = if token & 2047 == CUSTOM_DATA { 2 } else { 1 };
            let mut operands = Cursor {
                words: &words[position + header..position + length],
                offset: at + header * 4,
                position: 0,
                stage,
            };
            position += length;
            let controls = token & 0x00ff_f800;
            if !flow.reachable && !matches!(code, 6 | 10 | 18 | 21..=23 | 44 | 58 | 62) {
                return Err(ShaderError::unsupported(at, "unreachable DXBC instruction"));
            }
            let resource_extensions = if token >> 31 != 0 {
                let base = feedback_opcode(code).map_or(code, |(base, _)| base);
                if !matches!(base, 45 | 46 | 61 | 69..=74 | 108..=111 | 121 | 126..=128 | 163..=165 | 167)
                {
                    return Err(ShaderError::unsupported(at, "extended DXBC opcode"));
                }
                operands.resource_extensions(token)?
            } else {
                ResourceExtensions::default()
            };
            match code {
                CUSTOM_DATA
                    if matches!(
                        token,
                        IMMEDIATE_CONSTANT_DECLARATION | CLASS_OFFSET_DECLARATION
                    ) =>
                {
                    let (bank, max) = if token == IMMEDIATE_CONSTANT_DECLARATION {
                        (LiteralBank::Immediate, MAX_IMMEDIATE_CONSTANTS)
                    } else {
                        (LiteralBank::Class, super::linkage::MAX_INTERFACES as usize)
                    };
                    let data = &mut program.literal_buffers[bank.index()];
                    let count = operands.words.len() / 4;
                    if !declarations
                        || !data.is_empty()
                        || !operands.words.len().is_multiple_of(4)
                        || !(1..=max).contains(&count)
                    {
                        return Err(ShaderError::invalid(
                            at,
                            "invalid DXBC immediate constant buffer",
                        ));
                    }
                    *data = operands
                        .words
                        .chunks_exact(4)
                        .map(|value| value.try_into().unwrap())
                        .collect();
                    operands.position = operands.words.len();
                }
                88..=106 | 143 | 147 | 149 | 153..=162 | 206 if !declarations => {
                    return Err(ShaderError::invalid(
                        at,
                        "DXBC declaration after instruction",
                    ));
                }
                91 if matches!(
                    stage,
                    Stage::Pixel | Stage::Geometry | Stage::Domain | Stage::Hull(_)
                ) && controls == 0 =>
                {
                    let operand = operands.operand()?;
                    let mask = operand.write_mask(at)?;
                    let (start, ranges, signature, indexed_output) = match operand.register {
                        Register::Input(start) if stage == Stage::Pixel => (
                            start,
                            &mut program.indexed_input.attribute_ranges,
                            input,
                            false,
                        ),
                        Register::IndexedInput {
                            vertex: RegisterIndex::Immediate(0),
                            register: RegisterIndex::Immediate(start),
                            control_output: false,
                        } => (
                            start,
                            &mut program.indexed_input.attribute_ranges,
                            input,
                            false,
                        ),
                        Register::IndexedInput {
                            vertex: RegisterIndex::Immediate(0),
                            register: RegisterIndex::Immediate(start),
                            control_output: true,
                        } => (
                            start,
                            &mut program.control_output.attribute_ranges,
                            control_output,
                            false,
                        ),
                        Register::PatchInput(RegisterIndex::Immediate(start)) => {
                            (start, &mut program.domain.patch_ranges, patch, false)
                        }
                        Register::Output(start) if matches!(stage, Stage::Hull(Fork | Join)) => {
                            program.hull.relative_output = true;
                            (start, &mut program.hull.output_ranges, output, true)
                        }
                        _ => return Err(ShaderError::unsupported(at, "DXBC output index range")),
                    };
                    let count = operands.take()?;
                    let end = start
                        .checked_add(count)
                        .filter(|&end| end <= MAX_SIGNATURE_REGISTERS as u32)
                        .ok_or_else(|| {
                            ShaderError::invalid(at, "DXBC attribute range out of bounds")
                        })?;
                    let range = start..end;
                    let declared = &mut ranges[start as usize..end as usize];
                    let mut systems = signature
                        .iter()
                        .filter(|param| range.contains(&param.location))
                        .map(|param| param.system_value);
                    let allowed = systems.next().unwrap_or(SystemValue::Arbitrary);
                    let factor_group = indexed_output
                        && matches!(
                            allowed,
                            SystemValue::TessFactor | SystemValue::InsideTessFactor
                        );
                    if count < 2
                        || declared.iter().any(Option::is_some)
                        || allowed != SystemValue::Arbitrary && !factor_group
                        || systems.any(|system| system != allowed)
                    {
                        return Err(ShaderError::invalid(at, "invalid DXBC attribute range"));
                    }
                    declared.fill(Some(AttributeRange { start, end, mask }));
                }
                153 | 154
                    if matches!(
                        (stage, code),
                        (Stage::Hull(Fork), 153) | (Stage::Hull(Join), 154)
                    ) =>
                {
                    let count = operands.take()?;
                    if controls != 0
                        || count == 0
                        || program.hull.phase_instances.replace(count).is_some()
                    {
                        return Err(ShaderError::invalid(at, "DXBC hull phase instance count"));
                    }
                }
                147 if stage == Stage::Domain => {
                    let points = controls >> 11;
                    if points > 32 || program.domain.control_points.replace(points).is_some() {
                        return Err(ShaderError::invalid(at, "DXBC domain control-point count"));
                    }
                }
                149 if stage == Stage::Domain => {
                    let shape = TessellationDomain::decode(controls >> 11, at)?;
                    if program.domain.shape.replace(shape).is_some() {
                        return Err(ShaderError::invalid(
                            at,
                            "duplicate DXBC tessellation domain",
                        ));
                    }
                }
                92 if stage == Stage::Geometry => {
                    let topology = match controls >> 11 {
                        1 => GeometryOutput::PointList,
                        3 => GeometryOutput::LineStrip,
                        5 => GeometryOutput::TriangleStrip,
                        _ => return Err(ShaderError::invalid(at, "DXBC geometry output topology")),
                    };
                    if program.geometry.outputs[current_stream]
                        .replace(topology)
                        .is_some()
                    {
                        return Err(ShaderError::invalid(at, "duplicate DXBC geometry topology"));
                    }
                }
                93 if stage == Stage::Geometry => {
                    let primitive = GeometryInput::decode(controls >> 11, version.0, at)?;
                    if program.geometry.input.replace(primitive).is_some() {
                        return Err(ShaderError::invalid(
                            at,
                            "duplicate DXBC geometry input primitive",
                        ));
                    }
                }
                94 if stage == Stage::Geometry => {
                    let vertices = operands.take()?;
                    if controls != 0
                        || !(1..=1024).contains(&vertices)
                        || program.geometry.max_vertices.replace(vertices).is_some()
                    {
                        return Err(ShaderError::invalid(
                            at,
                            "invalid DXBC geometry maximum vertex count",
                        ));
                    }
                }
                143 if stage == Stage::Geometry && version.0 == 5 => {
                    let stream = geometry_stream(&mut operands, at)?;
                    if controls != 0 || geometry_streams & (1 << stream) != 0 {
                        return Err(ShaderError::invalid(
                            at,
                            "invalid DXBC geometry stream declaration",
                        ));
                    }
                    geometry_streams |= 1 << stream;
                    current_stream = stream as usize;
                }
                206 if stage == Stage::Geometry && version.0 == 5 => {
                    let instances = operands.take()?;
                    if controls != 0
                        || !(1..=32).contains(&instances)
                        || program.geometry.instances.replace(instances).is_some()
                    {
                        return Err(ShaderError::invalid(
                            at,
                            "invalid DXBC geometry instance count",
                        ));
                    }
                }
                155 if stage == Stage::Compute => {
                    let size = [operands.take()?, operands.take()?, operands.take()?];
                    if controls != 0
                        || size.contains(&0)
                        || size[2] > 64
                        || size[0]
                            .checked_mul(size[1])
                            .and_then(|xy| xy.checked_mul(size[2]))
                            .is_none_or(|threads| threads > 1024)
                        || program.workgroup_size.replace(size).is_some()
                    {
                        return Err(ShaderError::invalid(
                            at,
                            "invalid DXBC thread group declaration",
                        ));
                    }
                }
                159 | 160 if stage == Stage::Compute => {
                    let operand = operands.operand()?;
                    let Register::GroupShared(slot) = operand.register else {
                        return Err(ShaderError::invalid(at, "DXBC workgroup memory register"));
                    };
                    let stride = operands.take()?;
                    let (count, kind) = if code == 160 {
                        (operands.take()?, StorageKind::Structured { stride })
                    } else {
                        (1, StorageKind::Raw)
                    };
                    let words = (stride / 4)
                        .checked_mul(count)
                        .and_then(|words| {
                            (words <= MAX_SHARED_WORDS - program.shared_words).then_some(words)
                        })
                        .filter(|&words| words != 0)
                        .ok_or_else(|| ShaderError::invalid(at, "DXBC workgroup memory size"))?;
                    if controls != 0
                        || !matches!(operand.selection, Selection::Empty)
                        || !matches!(operand.modifier, Modifier::Identity)
                        || !stride.is_multiple_of(4)
                        || slot >= MAX_SHARED_WORDS
                        || program.shared_memory.contains_key(&slot)
                    {
                        return Err(ShaderError::invalid(
                            at,
                            "invalid DXBC workgroup memory declaration",
                        ));
                    }
                    program.shared_memory.insert(
                        slot,
                        SharedMemory {
                            slot,
                            base: program.shared_words,
                            words,
                            kind,
                        },
                    );
                    program.shared_words += words;
                }
                156 if stage == Stage::Compute || version == (5, 0) => {
                    let operand = operands.operand()?;
                    let Register::Uav(slot) = operand.register else {
                        return Err(ShaderError::invalid(at, "invalid DXBC typed UAV register"));
                    };
                    if slot >= super::UAV_SLOTS as u32 {
                        return Err(ShaderError::invalid(at, "invalid DXBC typed UAV register"));
                    }
                    let flags = program.uav_access_flags(stage, slot, controls);
                    let shape = (controls >> 11) & 31;
                    if shape == 1 {
                        if flags != 1 << 11
                            || !matches!(operand.selection, Selection::Empty)
                            || !matches!(operand.modifier, Modifier::Identity)
                            || program.storage_at(operand.register).is_some()
                            || program
                                .storage_textures
                                .iter()
                                .any(|view| view.slot == slot)
                        {
                            return Err(ShaderError::invalid(at, "invalid DXBC typed buffer UAV"));
                        }
                        let component = texture_component(operands.take()?, at)?;
                        if operands.position != operands.words.len() {
                            return Err(ShaderError::invalid(
                                at,
                                "DXBC typed buffer declaration operands",
                            ));
                        }
                        program.storage.push(StorageUse {
                            slot,
                            access: StorageAccess::ReadWrite,
                            kind: StorageKind::Typed {
                                component,
                                atomic: false,
                            },
                        });
                        continue;
                    }
                    let dimension = texture_dimension(shape, at)?;
                    if flags & !(31 << 11) != 0
                        || !matches!(
                            dimension,
                            TextureDimension::D1
                                | TextureDimension::D1Array
                                | TextureDimension::D2
                                | TextureDimension::D2Array
                                | TextureDimension::D3
                        )
                    {
                        return Err(ShaderError::unsupported(
                            at,
                            "DXBC typed UAV dimension or access flags",
                        ));
                    }
                    if !matches!(operand.selection, Selection::Empty)
                        || !matches!(operand.modifier, Modifier::Identity)
                        || program.storage_at(operand.register).is_some()
                        || program
                            .storage_textures
                            .iter()
                            .any(|view| view.slot == slot)
                    {
                        return Err(ShaderError::invalid(
                            at,
                            "invalid DXBC typed UAV declaration",
                        ));
                    }
                    let component = texture_component(operands.take()?, at)?;
                    program.storage_textures.push(StorageTextureUse {
                        slot,
                        dimension,
                        component,
                        read: false,
                        write: false,
                        dimensions: false,
                        atomic_ops: 0,
                    });
                }
                157..=158 | 161..=162
                    if stage == Stage::Compute
                        || version == (5, 0)
                            && (code >= 161
                                || matches!(
                                    stage,
                                    Stage::Vertex
                                        | Stage::Geometry
                                        | Stage::Hull(_)
                                        | Stage::Domain
                                        | Stage::Pixel
                                )) =>
                {
                    const ORDER_PRESERVING_COUNTER: u32 = 1 << 23;
                    let operand = operands.operand()?;
                    let (access, slot) = match (code, operand.register) {
                        (157..=158, Register::Uav(slot)) if slot < super::UAV_SLOTS as u32 => {
                            (StorageAccess::ReadWrite, slot)
                        }
                        (161..=162, Register::Resource(slot)) if slot < 128 => {
                            (StorageAccess::ReadOnly, slot)
                        }
                        _ => return Err(ShaderError::invalid(at, "invalid DXBC storage register")),
                    };
                    let flags = if access == StorageAccess::ReadWrite {
                        program.uav_access_flags(stage, slot, controls)
                    } else {
                        controls
                    };
                    let counter = code == 158 && flags == ORDER_PRESERVING_COUNTER;
                    if flags != 0 && !counter
                        || !matches!(operand.selection, Selection::Empty)
                        || !matches!(operand.modifier, Modifier::Identity)
                    {
                        return Err(ShaderError::unsupported(
                            at,
                            "DXBC storage declaration controls",
                        ));
                    }
                    let kind = if matches!(code, 158 | 162) {
                        let stride = operands.take()?;
                        if stride == 0 || stride > 2048 || !stride.is_multiple_of(4) {
                            return Err(ShaderError::invalid(
                                at,
                                "invalid DXBC structured buffer stride",
                            ));
                        }
                        StorageKind::Structured { stride }
                    } else {
                        StorageKind::Raw
                    };
                    if program.storage_at(operand.register).is_some()
                        || access == StorageAccess::ReadWrite
                            && program
                                .storage_textures
                                .iter()
                                .any(|view| view.slot == slot)
                        || access == StorageAccess::ReadOnly
                            && declared_textures[slot as usize].is_some()
                    {
                        return Err(ShaderError::invalid(
                            at,
                            "duplicate DXBC storage declaration",
                        ));
                    }
                    program.storage.push(StorageUse { slot, access, kind });
                    if counter {
                        program.counters.push(CounterUse {
                            slot,
                            mode: CounterMode::Counter,
                            increment: None,
                        });
                    }
                }
                95 if stage == Stage::Compute => {
                    let operand = operands.operand()?;
                    let Register::ComputeInput(input) = operand.register else {
                        return Err(ShaderError::invalid(at, "invalid DXBC compute input"));
                    };
                    let mask = if input == ComputeInput::Index
                        && matches!(operand.selection, Selection::Empty)
                    {
                        1
                    } else {
                        operand.write_mask(at)?
                    };
                    let allowed = if input == ComputeInput::Index { 1 } else { 7 };
                    if controls != 0
                        || !matches!(operand.modifier, Modifier::Identity)
                        || mask & !allowed != 0
                        || std::mem::replace(&mut program.compute_inputs[input as usize], mask) != 0
                    {
                        return Err(ShaderError::invalid(
                            at,
                            "invalid DXBC compute input declaration",
                        ));
                    }
                }
                88 | 90 => {
                    let operand = operands.operand()?;
                    if !matches!(operand.selection, Selection::Empty)
                        || !matches!(operand.modifier, Modifier::Identity)
                    {
                        return Err(ShaderError::invalid(
                            at,
                            "invalid DXBC resource declaration",
                        ));
                    }
                    let duplicate = match (code, operand.register) {
                        (88, Register::Resource(slot)) if controls == 1 << 11 => {
                            let component = texture_component(operands.take()?, at)?;
                            if slot >= 128
                                || program.storage_at(operand.register).is_some()
                                || declared_textures[slot as usize].is_some()
                            {
                                return Err(ShaderError::invalid(
                                    at,
                                    "invalid DXBC typed buffer SRV",
                                ));
                            }
                            program.storage.push(StorageUse {
                                slot,
                                access: StorageAccess::ReadOnly,
                                kind: StorageKind::Typed {
                                    component,
                                    atomic: false,
                                },
                            });
                            false
                        }
                        (88, Register::Resource(slot)) => {
                            let dimension = texture_dimension(controls >> 11 & 31, at)?;
                            let samples = controls >> 16;
                            if !dimension.is_multisampled() && samples != 0
                                || dimension.is_multisampled() && samples > 127
                                || version == (4, 0) && dimension == TextureDimension::CubeArray
                            {
                                return Err(ShaderError::invalid(at, "DXBC texture controls"));
                            }
                            let component = texture_component(operands.take()?, at)?;
                            if program.storage_at(Register::Resource(slot)).is_some() {
                                return Err(ShaderError::invalid(
                                    at,
                                    "duplicate DXBC resource declaration",
                                ));
                            }
                            declared_textures
                                .get_mut(slot as usize)
                                .ok_or_else(|| {
                                    ShaderError::invalid(at, "DXBC texture slot out of range")
                                })?
                                .replace((dimension, component, samples))
                                .is_some()
                        }
                        (90, Register::Sampler(slot)) if matches!(controls, 0 | 0x800) => {
                            samplers.declare(model, slot, controls == 0x800, at)?
                        }
                        (90, Register::Sampler(_)) => {
                            return Err(ShaderError::unsupported(at, "DXBC sampler mode"));
                        }
                        _ => {
                            return Err(ShaderError::invalid(
                                at,
                                "invalid DXBC resource declaration",
                            ));
                        }
                    };
                    if duplicate {
                        return Err(ShaderError::invalid(
                            at,
                            "duplicate DXBC resource declaration",
                        ));
                    }
                }
                89 => {
                    if !matches!(controls, 0 | 0x800) {
                        return Err(ShaderError::unsupported(
                            at,
                            "dynamic DXBC constant buffer indexing",
                        ));
                    }
                    let operand = operands.operand()?;
                    let Register::ConstantBuffer {
                        slot,
                        register: registers,
                    } = operand.register
                    else {
                        return Err(ShaderError::invalid(
                            at,
                            "DXBC constant buffer declaration operand",
                        ));
                    };
                    let registers = if registers == 0 { 4096 } else { registers };
                    if !matches!(operand.modifier, Modifier::Identity)
                        || slot as usize >= MAX_CONSTANT_SLOTS
                        || !(1..=4096).contains(&registers)
                        || program.constants.iter().any(|entry| entry.slot == slot)
                    {
                        return Err(ShaderError::invalid(
                            at,
                            "invalid DXBC constant buffer declaration",
                        ));
                    }
                    program
                        .constants
                        .push(ComputeConstantBuffer { slot, registers });
                    program.dynamic_constants[slot as usize] = controls == 0x800;
                }
                95..=103 => {
                    let file = if code <= 100 {
                        File::Input
                    } else {
                        File::Output
                    };
                    let operand = operands.operand()?;
                    if matches!(
                        operand.register,
                        Register::InputCoverage
                            | Register::InputInnerCoverage
                            | Register::OutputCoverage
                    ) {
                        let input = operand.register != Register::OutputCoverage;
                        let (declared, conflicting) = match operand.register {
                            Register::InputCoverage => {
                                (&mut program.input_coverage, program.input_inner_coverage)
                            }
                            Register::InputInnerCoverage => {
                                (&mut program.input_inner_coverage, program.input_coverage)
                            }
                            _ => (&mut program.output_coverage, false),
                        };
                        let valid = if input {
                            matches!(code, 95 | 98)
                                && matches!(controls, 0 | 0x800)
                                && version >= (5, 0)
                        } else {
                            code == 101 && controls == 0 && version >= (4, 1)
                        };
                        if stage != Stage::Pixel
                            || !valid
                            || *declared
                            || conflicting
                            || !matches!(operand.modifier, Modifier::Identity)
                            || operands.position != operands.words.len()
                        {
                            return Err(ShaderError::invalid(
                                at,
                                "invalid or conflicting DXBC coverage declaration",
                            ));
                        }
                        *declared = true;
                        continue;
                    }
                    if operand.register == Register::DomainLocation {
                        let mask = operand.write_mask(at)?;
                        let allowed = program
                            .domain
                            .shape
                            .map_or(0, |shape| (1 << shape.coordinates()) - 1);
                        if code != 95
                            || controls != 0
                            || program.domain.position_mask != 0
                            || mask & !allowed != 0
                            || operands.position != operands.words.len()
                        {
                            return Err(ShaderError::invalid(
                                at,
                                "DXBC domain coordinate declaration",
                            ));
                        }
                        program.domain.position_mask = mask;
                        continue;
                    }
                    if let Register::PatchInput(RegisterIndex::Immediate(register)) =
                        operand.register
                    {
                        let mask = operand.write_mask(at)?;
                        let system = match (code, controls) {
                            (95, 0) => Some((SystemValue::Arbitrary, 0)),
                            (97, 0) => {
                                let value = operands.take()?;
                                program
                                    .domain
                                    .shape
                                    .and_then(|shape| shape.factor_system(value))
                            }
                            _ => None,
                        };
                        let Some((system, semantic_index)) = system else {
                            return Err(ShaderError::invalid(
                                at,
                                "DXBC patch constant declaration",
                            ));
                        };
                        let signature_mask = patch
                            .iter()
                            .filter(|param| {
                                param.location == register
                                    && param.system_value == system
                                    && (system == SystemValue::Arbitrary
                                        || param.semantic_index == semantic_index)
                            })
                            .fold(0, |mask, param| mask | param.mask);
                        let prior = program
                            .domain
                            .patch_masks
                            .get_mut(register as usize)
                            .ok_or_else(|| {
                                ShaderError::invalid(at, "DXBC patch constant register")
                            })?;
                        if mask & (*prior | !signature_mask) != 0
                            || operands.position != operands.words.len()
                        {
                            return Err(ShaderError::invalid(
                                at,
                                "DXBC patch constant declaration mask",
                            ));
                        }
                        *prior |= mask;
                        continue;
                    }
                    if operand.register == Register::HullInstance {
                        if code != 95
                            || controls != 0
                            || program.hull.instance_declared
                            || !matches!(operand.modifier, Modifier::Identity)
                            || !matches!(
                                operand.selection,
                                Selection::Empty
                                    | Selection::Swizzle([0, 0, 0, 0])
                                    | Selection::Mask(1)
                            )
                            || operands.position != operands.words.len()
                        {
                            return Err(ShaderError::invalid(
                                at,
                                "DXBC hull phase instance declaration",
                            ));
                        }
                        program.hull.instance_declared = true;
                        continue;
                    }
                    if let Register::GeometryId(id) = operand.register {
                        if code != 95
                            || !(stage == Stage::Geometry
                                || (stage == Stage::Domain || matches!(stage, Stage::Hull(_)))
                                    && id == GeometryId::Primitive)
                            || controls != 0
                            || id == GeometryId::Instance && version.0 < 5
                            || !matches!(operand.modifier, Modifier::Identity)
                            || !matches!(
                                operand.selection,
                                Selection::Empty
                                    | Selection::Swizzle([0, 0, 0, 0])
                                    | Selection::Mask(1)
                            )
                            || std::mem::replace(
                                &mut program.geometry.declared_ids[id as usize],
                                true,
                            )
                            || operands.position != operands.words.len()
                        {
                            return Err(ShaderError::invalid(
                                at,
                                "invalid DXBC geometry system input",
                            ));
                        }
                        continue;
                    }
                    if operand.register == Register::OutputStencilRef {
                        if code != 101
                            || stage != Stage::Pixel
                            || controls != 0
                            || version != (5, 0)
                            || program.output_stencil_ref
                            || !output
                                .iter()
                                .any(|param| param.system_value == SystemValue::StencilRef)
                            || operands.position != operands.words.len()
                        {
                            return Err(ShaderError::invalid(
                                at,
                                "invalid DXBC stencil reference declaration",
                            ));
                        }
                        operand.write_mask(at)?;
                        program.output_stencil_ref = true;
                        continue;
                    }
                    if let Register::OutputDepth(mode) = operand.register {
                        if code != 101
                            || stage != Stage::Pixel
                            || controls != 0
                            || program.depth_output.is_some()
                            || mode != SystemValue::Depth && version < (5, 0)
                            || !output.iter().any(|param| param.system_value == mode)
                        {
                            return Err(ShaderError::invalid(at, "invalid DXBC depth declaration"));
                        }
                        operand.write_mask(at)?;
                        program.depth_output = Some(mode);
                        if operands.position != operands.words.len() {
                            return Err(ShaderError::invalid(
                                at,
                                "unexpected trailing DXBC instruction operand",
                            ));
                        }
                        continue;
                    }
                    let mask = operand.write_mask(at)?;
                    let (signature, masks, register) = match (file, operand.register) {
                        (
                            File::Input,
                            Register::IndexedInput {
                                vertex: RegisterIndex::Immediate(vertex),
                                register: RegisterIndex::Immediate(register),
                                control_output: from_output,
                            },
                        ) if matches!(stage, Stage::Geometry | Stage::Domain | Stage::Hull(_))
                            && code <= 97 =>
                        {
                            let (indexed, masks, signature) = if from_output {
                                (
                                    &mut program.control_output,
                                    &mut program.control_output_masks,
                                    control_output,
                                )
                            } else {
                                (&mut program.indexed_input, &mut program.input_masks, input)
                            };
                            let rows = indexed
                                .rows
                                .get_mut(register as usize)
                                .ok_or_else(|| ShaderError::invalid(at, "DXBC input register"))?;
                            if !(1..=32).contains(&vertex) || *rows != 0 && *rows != vertex {
                                return Err(ShaderError::invalid(at, "DXBC input row count"));
                            }
                            *rows = vertex;
                            (signature, masks, register)
                        }
                        (File::Input, Register::Input(index))
                            if (stage == Stage::Vertex && code <= 97)
                                || (stage == Stage::Pixel && code >= 98) =>
                        {
                            (input, &mut program.input_masks, index)
                        }
                        (File::Output, Register::Output(index)) if stage == Stage::Geometry => (
                            geometry_output.unwrap()[current_stream].as_slice(),
                            &mut stream_masks[current_stream],
                            index,
                        ),
                        (File::Output, Register::Output(index)) => {
                            (output, &mut output_masks, index)
                        }
                        _ => {
                            return Err(ShaderError::invalid(
                                at,
                                "DXBC declaration register or stage",
                            ));
                        }
                    };
                    let prior = masks.get_mut(register as usize).ok_or_else(|| {
                        ShaderError::invalid(at, "DXBC declaration register out of range")
                    })?;
                    let (system, semantic_index) = match code {
                        96 | 97 | 99 | 100 | 102 | 103 => match operands.take()? {
                            1 => (SystemValue::Position, None),
                            2 => (SystemValue::ClipDistance, None),
                            3 => (SystemValue::CullDistance, None),
                            system @ (4 | 5)
                                if stage == Stage::Pixel
                                    || code >= 102
                                        && (stage == Stage::Geometry
                                            || version >= (5, 0)
                                                && matches!(
                                                    stage,
                                                    Stage::Vertex | Stage::Domain
                                                )) =>
                            {
                                let value = if system == 4 {
                                    SystemValue::RenderTargetArrayIndex
                                } else {
                                    SystemValue::ViewportArrayIndex
                                };
                                (value, None)
                            }
                            6 => (SystemValue::VertexId, None),
                            7 if stage == Stage::Pixel
                                || stage == Stage::Geometry && code >= 102 =>
                            {
                                (SystemValue::PrimitiveId, None)
                            }
                            8 => (SystemValue::InstanceId, None),
                            9 if stage == Stage::Pixel => (SystemValue::FrontFace, None),
                            10 if stage == Stage::Pixel => (SystemValue::SampleIndex, None),
                            factor if matches!(stage, Stage::Hull(Fork | Join)) => {
                                let (system, index) = program
                                    .domain
                                    .shape
                                    .unwrap()
                                    .factor_system(factor)
                                    .ok_or_else(|| {
                                        ShaderError::invalid(
                                            at,
                                            "DXBC patch factor output semantic",
                                        )
                                    })?;
                                (system, Some(index))
                            }
                            _ => {
                                return Err(ShaderError::unsupported(
                                    at,
                                    "DXBC declared system semantic",
                                ));
                            }
                        },
                        101 if stage == Stage::Pixel => (SystemValue::Target, None),
                        _ => (SystemValue::Arbitrary, None),
                    };
                    let valid_mask = signature
                        .iter()
                        .filter(|param| {
                            param.location == register
                                && param.system_value == system
                                && semantic_index.is_none_or(|index| {
                                    param.semantic_index == index
                                        && param.component_type == TextureComponent::Float
                                })
                        })
                        .fold(0, |mask, param| mask | param.mask);
                    if mask & !valid_mask != 0 || mask & *prior != 0 {
                        return Err(ShaderError::invalid(
                            at,
                            "DXBC declaration disagrees with signature",
                        ));
                    }
                    let mode = if (98..=100).contains(&code) && controls & !0x7800 == 0 {
                        ((controls >> 11) & 15) as u8
                    } else if controls == 0 {
                        0
                    } else {
                        return Err(ShaderError::unsupported(at, "DXBC declaration controls"));
                    };
                    if mode > 7
                        || mode > 5 && version == (4, 0)
                        || stage == Stage::Pixel && system == SystemValue::PrimitiveId && mode != 1
                    {
                        return Err(ShaderError::invalid(at, "invalid DXBC interpolation mode"));
                    }
                    if stage == Stage::Pixel
                        && system == SystemValue::ClipDistance
                        && !matches!(mode, 2 | 3)
                    {
                        return Err(ShaderError::invalid(
                            at,
                            "DXBC clip distance needs perspective interpolation",
                        ));
                    }
                    if (98..=100).contains(&code) {
                        for (i, slot) in program.interpolation[register as usize]
                            .iter_mut()
                            .enumerate()
                        {
                            if mask & (1 << i) != 0 {
                                *slot = mode;
                            }
                        }
                    }
                    *prior |= mask;
                    if stage == Stage::Geometry && matches!(operand.register, Register::Output(_)) {
                        output_masks[register as usize] |= mask;
                    }
                }
                104 => {
                    let len = operands.take()? as usize;
                    if controls != 0 || len > MAX_TEMPS || !defined.temps.is_empty() || len == 0 {
                        return Err(ShaderError::invalid(
                            at,
                            "invalid DXBC temporary declaration",
                        ));
                    }
                    // A callee shares the caller's registers. Their initialization can
                    // depend on call-site data; reads of undefined temporary lanes are undefined.
                    defined
                        .temps
                        .resize(len, if ordinary_calls { 15 } else { 0 });
                    program.temporaries = len;
                }
                105 => {
                    let bank = operands.take()?;
                    let registers = operands.take()?;
                    let components = operands.take()?;
                    if controls != 0
                        || bank >= MAX_TEMPS as u32
                        || registers == 0
                        || registers > MAX_TEMPS as u32
                        || !(1..=4).contains(&components)
                        || program.temp_arrays.iter().any(|array| array.bank == bank)
                    {
                        return Err(ShaderError::invalid(
                            at,
                            "invalid DXBC indexable temporary declaration",
                        ));
                    }
                    program.temp_arrays.push(TempArray {
                        bank,
                        registers,
                        mask: (1 << components) - 1,
                    });
                }
                106 => {
                    if global_flags_declared {
                        return Err(ShaderError::invalid(
                            at,
                            "duplicate DXBC global declaration",
                        ));
                    }
                    const FORCE_EARLY_DEPTH_STENCIL: u32 = 1 << 13;
                    let early = controls & FORCE_EARLY_DEPTH_STENCIL != 0;
                    if early && (stage != Stage::Pixel || version.0 < 5) {
                        return Err(ShaderError::invalid(
                            at,
                            "DXBC early depth-stencil requires a shader-model 5 pixel shader",
                        ));
                    }
                    let supported =
                        (1 << 11) | FORCE_EARLY_DEPTH_STENCIL | (1 << 15) | (1 << 16) | (1 << 19);
                    if controls & !supported != 0 {
                        return Err(ShaderError::unsupported(at, "DXBC global flags"));
                    }
                    program.force_early_depth_stencil = early;
                    global_flags_declared = true;
                }
                9 | 19 | 20 | 117..=119 if stage == Stage::Geometry && controls == 0 => {
                    declarations = false;
                    let stream = if code >= 117 {
                        let stream = geometry_stream(&mut operands, at)?;
                        if version.0 < 5 || geometry_streams & (1 << stream) == 0 {
                            return Err(ShaderError::invalid(
                                at,
                                "undeclared DXBC geometry stream",
                            ));
                        }
                        stream
                    } else {
                        if geometry_streams != 0 {
                            return Err(ShaderError::invalid(
                                at,
                                "DXBC geometry stream instruction required",
                            ));
                        }
                        0
                    };
                    program.instructions.push(Step::GeometryOutput {
                        emit: matches!(code, 19 | 20 | 117 | 119),
                        cut: matches!(code, 9 | 20 | 118 | 119),
                        stream,
                    });
                }
                13 | 31 if controls & !0x0004_0000 == 0 => {
                    declarations = false;
                    let condition = operands.condition(at)?;
                    program.read(&condition, 1, &defined, &mut read_constants, at)?;
                    let nonzero = controls != 0;
                    let step = if code == 31 {
                        flow.begin_if(&defined, at)?;
                        Step::If { condition, nonzero }
                    } else {
                        if stage != Stage::Pixel {
                            return Err(ShaderError::invalid(
                                at,
                                "DXBC discard requires the pixel stage",
                            ));
                        }
                        Step::Discard { condition, nonzero }
                    };
                    program.instructions.push(step);
                }
                18 if controls == 0 => {
                    flow.begin_else(&mut defined, at)?;
                    program.instructions.push(Step::Else);
                }
                21 if controls == 0 => {
                    flow.end_if(&mut defined, at)?;
                    program.instructions.push(Step::EndIf);
                }
                48 | 0x70f if controls == 0 => {
                    let wave_vote = code == 0x70f;
                    if wave_vote && (stage == Stage::Compute || model == BindingModel::Registers) {
                        return Err(ShaderError::invalid(at, "unexpected DXIL wave loop"));
                    }
                    declarations = false;
                    flow.begin_loop(at)?;
                    program.instructions.push(Step::Loop { wave_vote });
                }
                22 if controls == 0 => {
                    flow.end_loop(&mut defined, at)?;
                    program.instructions.push(Step::EndLoop);
                }
                76 if controls == 0 => {
                    declarations = false;
                    let source = operands.condition(at)?;
                    program.read(&source, 1, &defined, &mut read_constants, at)?;
                    flow.begin_switch(&defined, at)?;
                    program.instructions.push(Step::Switch(source));
                }
                6 | 10 if controls == 0 => {
                    let value = if code == 6 {
                        let source = operands.condition(at)?;
                        let Register::Immediate(value) = source.register else {
                            return Err(ShaderError::invalid(
                                at,
                                "DXBC case requires an immediate",
                            ));
                        };
                        Some(value[usize::from(source.swizzle[0])])
                    } else {
                        None
                    };
                    let shared = matches!(program.instructions.last(), Some(Step::SwitchCases(_)));
                    flow.switch_label(&mut defined, value, shared, at)?;
                    if let Some(Step::SwitchCases(values)) = program.instructions.last_mut() {
                        values.push(value);
                    } else {
                        program.instructions.push(Step::SwitchCases(vec![value]));
                    }
                }
                23 if controls == 0 => {
                    flow.end_switch(&mut defined, at)?;
                    program.instructions.push(Step::EndSwitch);
                }
                2 | 3 | 7 | 8
                    if if matches!(code, 3 | 8) {
                        controls & !0x0004_0000 == 0
                    } else {
                        controls == 0
                    } =>
                {
                    let condition = if matches!(code, 3 | 8) {
                        let source = operands.condition(at)?;
                        program.read(&source, 1, &defined, &mut read_constants, at)?;
                        Some((source, controls != 0))
                    } else {
                        None
                    };
                    let exits = matches!(code, 2 | 3);
                    flow.jump(&defined, exits, condition.is_some(), at)?;
                    program.instructions.push(Step::Jump { exits, condition });
                }
                4 | 5
                    if (code == 4 && controls == 0)
                        || (code == 5 && controls & !0x0004_0000 == 0) =>
                {
                    declarations = false;
                    let condition = if code == 5 {
                        let condition = operands.condition(at)?;
                        program.read(&condition, 1, &defined, &mut read_constants, at)?;
                        Some((condition, controls != 0))
                    } else {
                        None
                    };
                    let label = subroutines::label(&mut operands, at)?;
                    calls.push(subroutines::Call {
                        caller: subroutine,
                        label,
                        at,
                    });
                    program.instructions.push(Step::Call { label, condition });
                }
                44 if controls == 0 => {
                    if !finished {
                        return Err(ShaderError::invalid(
                            at,
                            "DXBC label must follow a top-level return",
                        ));
                    }
                    let label = subroutines::label(&mut operands, at)?;
                    if program
                        .subroutines
                        .insert(label, program.instructions.len())
                        .is_some()
                    {
                        return Err(ShaderError::invalid(at, "duplicate DXBC subroutine label"));
                    }
                    finished = false;
                    subroutine = Some(label);
                    flow = Flow::default();
                    defined = Defined {
                        temps: vec![15; program.temporaries],
                        ..Defined::default()
                    };
                }
                58 if controls == 0 => {
                    declarations = false;
                }
                62 | 63
                    if if code == 62 {
                        controls == 0
                    } else {
                        controls & !0x0004_0000 == 0
                    } =>
                {
                    declarations = false;
                    let condition = if code == 63 {
                        let source = operands.condition(at)?;
                        program.read(&source, 1, &defined, &mut read_constants, at)?;
                        Some((source, controls != 0))
                    } else {
                        None
                    };
                    flow.record_return(&defined, condition.is_some());
                    if condition.is_none() && !flow.active() {
                        finished = true;
                    }
                    if !finished || ordinary_calls {
                        program.instructions.push(Step::Return(condition));
                    }
                }
                77 if controls & !0x2000 == 0 => {
                    declarations = false;
                    let sine = operands.optional_destination(at)?;
                    let cosine = operands.optional_destination(at)?;
                    if matches!((sine, cosine), (Some((a, am)), Some((b, bm))) if a == b && am & bm != 0)
                    {
                        return Err(ShaderError::invalid(
                            at,
                            "overlapping DXBC sincos destinations",
                        ));
                    }
                    let source = operands.operand()?.source(at)?;
                    let mask =
                        sine.map_or(0, |(_, mask)| mask) | cosine.map_or(0, |(_, mask)| mask);
                    if mask == 0 {
                        return Err(ShaderError::invalid(
                            at,
                            "DXBC sincos needs one destination",
                        ));
                    }
                    program.read(&source, mask, &defined, &mut read_constants, at)?;
                    for destination in [sine, cosine].into_iter().flatten() {
                        program.write_destination(&mut defined, destination, &output_masks, at)?;
                    }
                    program.instructions.push(Step::SinCos {
                        sine,
                        cosine,
                        source,
                        saturate: controls != 0,
                    });
                }
                38 | 78 | 81 | 132 | 133 if controls == 0 => {
                    declarations = false;
                    if code >= 132 && version.0 < 5 {
                        return Err(ShaderError::invalid(
                            at,
                            "DXBC opcode requires shader model 5",
                        ));
                    }
                    let operation = match code {
                        38 | 81 => IntegerPair::Multiply { signed: code == 38 },
                        78 => IntegerPair::Divide,
                        132 => IntegerPair::AddWithCarry,
                        133 => IntegerPair::SubtractWithBorrow,
                        _ => unreachable!(),
                    };
                    let first = operands.optional_destination(at)?;
                    let second = operands.optional_destination(at)?;
                    if matches!((first, second), (Some((a, am)), Some((b, bm))) if a == b && am & bm != 0)
                    {
                        return Err(ShaderError::invalid(
                            at,
                            "overlapping DXBC integer destinations",
                        ));
                    }
                    let mut sources = [
                        operands.operand()?.source(at)?,
                        operands.operand()?.source(at)?,
                    ];
                    let destinations = [first, second];
                    let mask =
                        first.map_or(0, |(_, mask)| mask) | second.map_or(0, |(_, mask)| mask);
                    if mask == 0 || first.is_none() && code >= 132 {
                        return Err(ShaderError::invalid(at, "missing DXBC integer destination"));
                    }
                    for source in &mut sources {
                        if code == 38 && matches!(source.modifier, Modifier::Negate) {
                            source.modifier = Modifier::IntegerNegate;
                        } else if !matches!(source.modifier, Modifier::Identity) {
                            return Err(ShaderError::invalid(at, "DXBC integer source modifier"));
                        }
                        program.read(source, mask, &defined, &mut read_constants, at)?;
                    }
                    for destination in destinations.into_iter().flatten() {
                        program.write_destination(&mut defined, destination, &output_masks, at)?;
                    }
                    program.instructions.push(Step::IntegerPair {
                        operation,
                        destinations,
                        sources,
                    });
                }
                164 if controls == 0 && (stage == Stage::Compute || version == (5, 0)) => {
                    declarations = false;
                    let destination = operands.operand()?;
                    let Register::Uav(slot) = destination.register else {
                        return Err(ShaderError::invalid(
                            at,
                            "invalid DXBC typed UAV destination",
                        ));
                    };
                    if destination.write_mask(at)? != 15 {
                        return Err(ShaderError::invalid(
                            at,
                            "DXBC typed UAV store needs all channels",
                        ));
                    }
                    let buffer = program.storage_at(destination.register);
                    let image = if let Some(buffer) = buffer {
                        typed_buffer_extensions(buffer, &resource_extensions, at)?;
                        None
                    } else {
                        Some(typed_storage_use(
                            &program.storage_textures,
                            slot,
                            &resource_extensions,
                            at,
                        )?)
                    };
                    let mask = image.map_or(1, |index| {
                        program.storage_textures[index].dimension.coordinate_mask()
                    });
                    let address = operands.operand()?.source(at)?;
                    let value = operands.operand()?.source(at)?;
                    for (source, mask) in [(&address, mask), (&value, 15)] {
                        if !matches!(source.modifier, Modifier::Identity) {
                            return Err(ShaderError::invalid(at, "DXBC typed UAV store modifier"));
                        }
                        program.read(source, mask, &defined, &mut read_constants, at)?;
                    }
                    if let Some(buffer) = buffer {
                        buffer.mark_use(&mut used_storage, &mut used_shared);
                        program.instructions.push(Step::Store {
                            storage: buffer,
                            address,
                            offset: None,
                            value,
                            mask: 15,
                        });
                    } else if let Some(index) = image {
                        program.storage_textures[index].write = true;
                        program.instructions.push(Step::StoreTyped {
                            slot,
                            address,
                            value,
                        });
                    }
                }
                0x700..=0x703
                    if model != BindingModel::Registers
                        && version == (5, 0)
                        && controls & !0x1800 == 0
                        && !(code == 0x702 && controls & 0x1000 != 0)
                        && (stage == Stage::Pixel || code >= 0x702) =>
                {
                    declarations = false;
                    let target = feedback::Target::parse(
                        &mut operands,
                        &declared_textures,
                        controls & 0x800 != 0,
                        at,
                    )?;
                    let descriptor = target.storage;
                    let binding = program
                        .storage
                        .iter_mut()
                        .find(|binding| {
                            binding.slot == descriptor.slot && binding.access == descriptor.access
                        })
                        .ok_or_else(|| {
                            ShaderError::invalid(at, "undeclared sampler feedback UAV")
                        })?;
                    let index = binding.bounds_index() as usize;
                    if binding.kind != descriptor.kind
                        && (binding.kind != StorageKind::Raw
                            || used_storage[index]
                            || used_storage_metadata[index])
                    {
                        return Err(ShaderError::invalid(
                            at,
                            "incompatible sampler feedback UAV",
                        ));
                    }
                    *binding = descriptor;
                    used_storage[index] = true;
                    samplers.reference(target.sampler, target.texture, Op::Lod, true, at)?;
                    feedback_uavs[target.texture as usize] |= 1u64 << descriptor.slot;
                    program.uses_texture_load = true;
                    let write = target.read(code, controls & 0x1000 != 0, |mask| {
                        let source = operands.operand()?.source(at)?;
                        program.read(&source, mask, &defined, &mut read_constants, at)?;
                        Ok(source)
                    })?;
                    program.instructions.push(Step::Feedback(write));
                }
                166 | 168
                    if controls == 0
                        && (stage == Stage::Compute
                            || matches!(
                                stage,
                                Stage::Vertex
                                    | Stage::Geometry
                                    | Stage::Hull(_)
                                    | Stage::Domain
                                    | Stage::Pixel
                            ) && version == (5, 0)) =>
                {
                    declarations = false;
                    let destination = operands.operand()?;
                    let mask = destination.write_mask(at)?;
                    let storage = program
                        .storage_at(destination.register)
                        .filter(|binding| binding.writable())
                        .ok_or_else(|| {
                            ShaderError::invalid(at, "undeclared DXBC unordered access view")
                        })?;
                    if !matches!(
                        (code, storage.kind()),
                        (166, StorageKind::Raw) | (168, StorageKind::Structured { .. })
                    ) || !matches!(mask, 1 | 3 | 7 | 15)
                    {
                        return Err(ShaderError::invalid(at, "invalid DXBC storage store"));
                    }
                    let address = operands.operand()?.source(at)?;
                    let offset = if code == 168 {
                        Some(operands.operand()?.source(at)?)
                    } else {
                        None
                    };
                    let value = operands.operand()?.source(at)?;
                    for (source, mask) in [
                        (Some(&address), 1),
                        (offset.as_ref(), 1),
                        (Some(&value), mask),
                    ] {
                        if let Some(source) = source {
                            if !matches!(source.modifier, Modifier::Identity) {
                                return Err(ShaderError::invalid(
                                    at,
                                    "DXBC storage operand modifier",
                                ));
                            }
                            program.read(source, mask, &defined, &mut read_constants, at)?;
                        }
                    }
                    storage.mark_use(&mut used_storage, &mut used_shared);
                    program.instructions.push(Step::Store {
                        storage,
                        address,
                        offset,
                        value,
                        mask,
                    });
                }
                178..=179
                    if controls == 0
                        && (stage == Stage::Compute
                            || version == (5, 0)
                                && matches!(
                                    stage,
                                    Stage::Vertex
                                        | Stage::Geometry
                                        | Stage::Pixel
                                        | Stage::Hull(_)
                                        | Stage::Domain
                                )) =>
                {
                    declarations = false;
                    let destination = operands.optional_destination(at)?;
                    let operand = operands.operand()?;
                    let Some(Storage::External(storage)) = program.storage_at(operand.register)
                    else {
                        return Err(ShaderError::invalid(at, "undeclared DXBC counter UAV"));
                    };
                    if destination.is_some_and(|(_, mask)| mask.count_ones() != 1)
                        || !matches!(operand.selection, Selection::Empty)
                        || !matches!(operand.modifier, Modifier::Identity)
                        || storage.access != StorageAccess::ReadWrite
                        || !matches!(storage.kind, StorageKind::Structured { .. })
                    {
                        return Err(ShaderError::invalid(at, "invalid DXBC counter operand"));
                    }
                    let increment = code == 178;
                    let slot = storage.slot;
                    if let Some(counter) = program
                        .counters
                        .iter_mut()
                        .find(|counter| counter.slot == slot)
                    {
                        if counter
                            .increment
                            .replace(increment)
                            .is_some_and(|prior| prior != increment)
                        {
                            return Err(ShaderError::invalid(
                                at,
                                "DXBC shader increments and decrements one counter",
                            ));
                        }
                    } else {
                        program.counters.push(CounterUse {
                            slot,
                            mode: CounterMode::Append,
                            increment: Some(increment),
                        });
                    }
                    if let Some(destination) = destination {
                        program.write_destination(&mut defined, destination, &output_masks, at)?;
                    }
                    used_storage_metadata[storage.bounds_index() as usize] = true;
                    program.instructions.push(Step::Counter {
                        slot,
                        increment,
                        destination,
                    });
                }
                169..=177 | 180..=189
                    if controls == 0
                        && (stage == Stage::Compute
                            || matches!(
                                stage,
                                Stage::Vertex
                                    | Stage::Geometry
                                    | Stage::Hull(_)
                                    | Stage::Domain
                                    | Stage::Pixel
                            ) && version == (5, 0)) =>
                {
                    declarations = false;
                    let operation = AtomicOp::decode(code);
                    let destination = if code >= 180 {
                        operands.optional_destination(at)?
                    } else {
                        None
                    };
                    if destination.is_some_and(|(_, mask)| mask.count_ones() != 1) {
                        return Err(ShaderError::invalid(
                            at,
                            "DXBC atomic destination must be scalar",
                        ));
                    }
                    let resource = operands.operand()?;
                    if !matches!(resource.selection, Selection::Empty)
                        || !matches!(resource.modifier, Modifier::Identity)
                    {
                        return Err(ShaderError::invalid(
                            at,
                            "invalid DXBC atomic storage operand",
                        ));
                    }
                    let address = operands.operand()?.source(at)?;
                    let compare = if operation == AtomicOp::CompareExchange {
                        Some(operands.operand()?.source(at)?)
                    } else {
                        None
                    };
                    let value = operands.operand()?.source(at)?;
                    let (target, address_mask) =
                        if let Some(storage) = program.storage_at(resource.register) {
                            if !storage.writable()
                                || matches!(storage.kind(), StorageKind::Feedback { .. })
                                || operation != AtomicOp::Exchange
                                    && matches!(
                                        storage.kind(),
                                        StorageKind::Typed {
                                            component: TextureComponent::Float,
                                            ..
                                        }
                                    )
                            {
                                return Err(ShaderError::invalid(
                                    at,
                                    "invalid DXBC atomic buffer storage",
                                ));
                            }
                            if let Storage::External(declared) = storage
                                && let StorageKind::Typed { component, .. } = declared.kind
                            {
                                let entry = program
                                    .storage
                                    .iter_mut()
                                    .find(|entry| {
                                        entry.slot == declared.slot
                                            && entry.access == StorageAccess::ReadWrite
                                    })
                                    .unwrap();
                                entry.kind = StorageKind::Typed {
                                    component,
                                    atomic: true,
                                };
                            }
                            storage.mark_use(&mut used_storage, &mut used_shared);
                            (
                                AtomicTarget::Buffer(storage),
                                if matches!(storage.kind(), StorageKind::Structured { .. }) {
                                    3
                                } else {
                                    1
                                },
                            )
                        } else {
                            let Register::Uav(slot) = resource.register else {
                                return Err(ShaderError::invalid(at, "invalid DXBC atomic UAV"));
                            };
                            let Some(binding) = program
                                .storage_textures
                                .iter_mut()
                                .find(|binding| binding.slot == slot)
                            else {
                                return Err(ShaderError::invalid(at, "undeclared DXBC atomic UAV"));
                            };
                            if binding.component == TextureComponent::Float
                                && operation != AtomicOp::Exchange
                            {
                                return Err(ShaderError::invalid(
                                    at,
                                    "DXBC typed atomics require integer data",
                                ));
                            }
                            binding.atomic_ops |= operation.bit();
                            binding.write = true;
                            (
                                AtomicTarget::Texture(slot),
                                binding.dimension.coordinate_mask(),
                            )
                        };
                    for (source, mask) in [
                        (Some(&address), address_mask),
                        (compare.as_ref(), 1),
                        (Some(&value), 1),
                    ] {
                        if let Some(source) = source {
                            if !matches!(source.modifier, Modifier::Identity) {
                                return Err(ShaderError::invalid(
                                    at,
                                    "DXBC atomic operand modifier",
                                ));
                            }
                            program.read(source, mask, &defined, &mut read_constants, at)?;
                        }
                    }
                    if let Some(destination) = destination {
                        program.write_destination(&mut defined, destination, &output_masks, at)?;
                    }
                    program.instructions.push(Step::Atomic(Atomic {
                        operation,
                        destination,
                        target,
                        address,
                        value,
                        compare,
                    }));
                }
                121 if version == (5, 0) && controls == 0 => {
                    declarations = false;
                    let destination = operands.operand()?;
                    let mask = destination.write_mask(at)?;
                    let resource = operands.operand()?;
                    let Some(binding @ Storage::External(storage)) =
                        program.storage_at(resource.register)
                    else {
                        return Err(ShaderError::invalid(at, "undeclared DXBC buffer query"));
                    };
                    if !matches!(resource.modifier, Modifier::Identity)
                        || matches!(resource.selection, Selection::Mask(_))
                        || resource_extensions.offset.is_some()
                    {
                        return Err(ShaderError::invalid(at, "invalid DXBC buffer query"));
                    }
                    let shape = match storage.kind {
                        StorageKind::Raw => (11, 0),
                        StorageKind::Feedback { .. } => {
                            return Err(ShaderError::invalid(at, "feedback map size query"));
                        }
                        StorageKind::Structured { stride } => (12, stride),
                        StorageKind::Typed { .. } => {
                            typed_buffer_extensions(binding, &resource_extensions, at)?;
                            (1, 0)
                        }
                    };
                    if resource_extensions
                        .shape
                        .is_some_and(|actual| actual != shape)
                    {
                        return Err(ShaderError::invalid(at, "DXBC buffer query shape"));
                    }
                    used_storage_metadata[storage.bounds_index() as usize] = true;
                    program.write_destination(
                        &mut defined,
                        (destination.register, mask),
                        &output_masks,
                        at,
                    )?;
                    program.instructions.push(Step::Write(Instruction {
                        operation: Op::BufferInfo,
                        destination: destination.register,
                        mask,
                        sources: [Source {
                            register: resource.register,
                            swizzle: [0; 4],
                            modifier: Modifier::Identity,
                        }; 5],
                        source_count: 1,
                        saturate: false,
                        texture_offset: None,
                        feedback: None,
                        min_lod: None,
                    }));
                }
                190 if stage == Stage::Compute && controls != 0 && controls & !0x7800 == 0
                    || version == (5, 0) && controls == 0x4000 =>
                {
                    declarations = false;
                    let storage = controls & 0x6000 != 0;
                    program.global_uav_fence |= controls & 0x4000 != 0;
                    program.instructions.push(Step::Barrier {
                        shared: !storage || controls & 0x1000 != 0,
                        storage,
                        rendezvous: controls & 0x800 != 0,
                        offset: at,
                    });
                }
                _ => {
                    declarations = false;
                    let feedback_opcode = feedback_opcode(code);
                    if feedback_opcode.is_some() || code == 234 {
                        if version.0 < 5 || code == 234 && resource_extensions.offset.is_some() {
                            return Err(ShaderError::invalid(at, "DXBC tiled feedback opcode"));
                        }
                        program.uses_tiled_feedback = true;
                    }
                    let (mut operation, source_count) =
                        Op::new(feedback_opcode.map_or(code, |(base, _)| base), at)?;
                    if matches!(code, 213 | 0x708..=0x70e)
                        && (model == BindingModel::Registers || controls != 0)
                    {
                        return Err(ShaderError::invalid(at, "unexpected DXIL math operation"));
                    }
                    if matches!(operation, Op::Wave(_) | Op::QuadRead(_)) {
                        if model == BindingModel::Registers
                            || stage == Stage::Compute
                            || matches!(operation, Op::QuadRead(_)) && stage != Stage::Pixel
                            || controls != 0
                        {
                            return Err(ShaderError::invalid(at, "unexpected DXIL graphics wave"));
                        }
                        program.waves |= matches!(operation, Op::Wave(_));
                        program.pixel_quad_reads |= matches!(operation, Op::QuadRead(_));
                    }
                    let arithmetic_controls = if matches!(operation, Op::ResourceInfo(_)) {
                        let output_type = controls >> 11;
                        if output_type > 2 {
                            return Err(ShaderError::invalid(
                                at,
                                "invalid DXBC resinfo return type",
                            ));
                        }
                        operation = Op::ResourceInfo(output_type);
                        0
                    } else if matches!(operation, Op::SampleInfo { .. }) {
                        if controls & !0x800 != 0 {
                            return Err(ShaderError::invalid(
                                at,
                                "invalid DXBC sampleinfo return type",
                            ));
                        }
                        operation = Op::SampleInfo {
                            integer: controls == 0x800,
                        };
                        0
                    } else {
                        controls
                    };
                    if matches!(code, 122..=131 | 134..=141) && version.0 < 5 {
                        return Err(ShaderError::invalid(
                            at,
                            "DXBC opcode requires shader model 5",
                        ));
                    }
                    if (operation.lod_query()
                        || matches!(operation, Op::SampleInfo { .. } | Op::SamplePosition))
                        && version < (4, 1)
                    {
                        return Err(ShaderError::invalid(
                            at,
                            "DXBC sampling query requires shader model 4.1",
                        ));
                    }
                    if stage == Stage::Compute
                        && operation.samples()
                        && !matches!(
                            operation,
                            Op::SampleLevel
                                | Op::SampleGradient
                                | Op::SampleCompareLevelZero
                                | Op::Gather { .. }
                        )
                    {
                        return Err(ShaderError::unsupported(
                            at,
                            "DXBC compute texture sampling mode",
                        ));
                    }
                    if operation.implicit_sample() && stage != Stage::Pixel {
                        return Err(ShaderError::invalid(
                            at,
                            "DXBC sample requires the pixel stage",
                        ));
                    }
                    if matches!(operation, Op::Derivative(_)) && stage != Stage::Pixel {
                        return Err(ShaderError::invalid(
                            at,
                            "DXBC derivative requires the pixel stage",
                        ));
                    }
                    let saturate = arithmetic_controls & 0x2000 != 0;
                    if arithmetic_controls & !0x2000 != 0
                        || saturate
                            && (!operation.floating_modifiers()
                                || matches!(
                                    operation,
                                    Op::CompareFloat(_) | Op::FToInt(_) | Op::FloatToHalf
                                ))
                    {
                        return Err(ShaderError::unsupported(at, "DXBC arithmetic controls"));
                    }
                    let (destination, mask) = if feedback_opcode.is_some() {
                        operands
                            .optional_destination(at)?
                            .unwrap_or((Register::Null, 15))
                    } else {
                        let destination = operands.operand()?;
                        (destination.register, destination.write_mask(at)?)
                    };
                    let feedback = if feedback_opcode.is_some() {
                        let target = operands.optional_destination(at)?;
                        if target.is_some_and(|(register, mask)| {
                            !matches!(register, Register::Temp(_)) || mask.count_ones() != 1
                        }) {
                            return Err(ShaderError::invalid(at, "DXBC feedback destination"));
                        }
                        target
                    } else {
                        None
                    };
                    let mut sources = [Source {
                        register: Register::Immediate([0; 4]),
                        swizzle: [0; 4],
                        modifier: Modifier::Identity,
                    }; 5];
                    for source in &mut sources[..source_count] {
                        *source = operands.operand()?.source(at)?;
                        // Signed integer ALU negation is two's complement.
                        // Keep it distinct from the float sign-bit modifier.
                        if matches!(code, 30 | 35..=37)
                            && matches!(source.modifier, Modifier::Negate)
                        {
                            source.modifier = Modifier::IntegerNegate;
                        } else if !operation.floating_modifiers()
                            && !matches!(source.modifier, Modifier::Identity)
                        {
                            return Err(ShaderError::unsupported(
                                at,
                                "unsupported DXBC source modifier",
                            ));
                        }
                    }
                    let min_lod = if feedback_opcode.is_some_and(|(_, clamp)| clamp) {
                        let clamp = operands.operand()?.source(at)?;
                        program.read(&clamp, 1, &defined, &mut read_constants, at)?;
                        Some(clamp)
                    } else {
                        None
                    };
                    if matches!(operation, Op::Sample | Op::SampleCompare | Op::Lod)
                        && flow.active()
                        && matches!(
                            sources[0].register,
                            Register::Immediate(_)
                                | Register::Input(_)
                                | Register::ConstantBuffer { .. }
                        )
                    {
                        operation = match operation {
                            Op::SampleCompare => Op::SampleCompareWithHoistedGradient,
                            Op::Lod => Op::LodWithHoistedGradient,
                            _ => Op::SampleWithHoistedGradient,
                        };
                    }
                    if matches!(operation, Op::Select)
                        && !matches!(sources[0].modifier, Modifier::Identity)
                    {
                        return Err(ShaderError::invalid(at, "DXBC movc condition modifier"));
                    }
                    let (read, values) = if matches!(operation, Op::LoadRaw | Op::LoadStructured) {
                        let binding = program
                            .storage_at(sources[source_count - 1].register)
                            .ok_or_else(|| {
                                ShaderError::invalid(at, "undeclared DXBC storage buffer")
                            })?;
                        let expected_shape = match (operation, binding.kind()) {
                            (Op::LoadRaw, StorageKind::Raw) => (11, 0),
                            (Op::LoadStructured, StorageKind::Structured { stride }) => {
                                (12, stride)
                            }
                            _ => {
                                return Err(ShaderError::invalid(
                                    at,
                                    "DXBC storage load kind mismatch",
                                ));
                            }
                        };
                        if resource_extensions
                            .shape
                            .is_some_and(|shape| shape != expected_shape)
                            || resource_extensions.offset.is_some()
                        {
                            return Err(ShaderError::invalid(
                                at,
                                "DXBC storage extension disagrees with declaration",
                            ));
                        }
                        binding.mark_use(&mut used_storage, &mut used_shared);
                        (1, &sources[..source_count - 1])
                    } else if matches!(operation, Op::Load | Op::LoadTyped)
                        && let Some(buffer) = program.storage_at(sources[1].register)
                    {
                        if controls != 0 || buffer.writable() != matches!(operation, Op::LoadTyped)
                        {
                            return Err(ShaderError::invalid(
                                at,
                                "DXBC typed buffer load controls",
                            ));
                        }
                        typed_buffer_extensions(buffer, &resource_extensions, at)?;
                        buffer.mark_use(&mut used_storage, &mut used_shared);
                        operation = Op::LoadTypedBuffer;
                        (1, &sources[..1])
                    } else if matches!(operation, Op::LoadTyped) {
                        if !(stage == Stage::Compute || version == (5, 0)) || controls != 0 {
                            return Err(ShaderError::unsupported(
                                at,
                                "DXBC typed UAV load controls or stage",
                            ));
                        }
                        let Register::Uav(slot) = sources[1].register else {
                            return Err(ShaderError::invalid(
                                at,
                                "invalid DXBC typed UAV load operand",
                            ));
                        };
                        let index = typed_storage_use(
                            &program.storage_textures,
                            slot,
                            &resource_extensions,
                            at,
                        )?;
                        let binding = &mut program.storage_textures[index];
                        binding.read = true;
                        (binding.dimension.coordinate_mask(), &sources[..1])
                    } else if let Op::EvaluateInput(evaluation) = operation {
                        if stage != Stage::Pixel
                            || version.0 != 5
                            || controls != 0
                            || sources[..source_count]
                                .iter()
                                .any(|source| !matches!(source.modifier, Modifier::Identity))
                        {
                            return Err(ShaderError::invalid(at, "DXBC input evaluation controls"));
                        }
                        let slot = match sources[0].register {
                            Register::Input(slot) => RegisterIndex::Immediate(slot),
                            Register::RelativeInput(index) => RegisterIndex::Relative(index),
                            _ => {
                                return Err(ShaderError::invalid(
                                    at,
                                    "DXBC input evaluation source",
                                ));
                            }
                        };
                        let range = program.indexed_range(
                            slot,
                            &program.indexed_input.attribute_ranges,
                            &defined,
                            at,
                        )?;
                        let lanes = (0..4)
                            .filter(|lane| mask & (1 << lane) != 0)
                            .fold(0u8, |reads, lane| reads | (1 << sources[0].swizzle[lane]));
                        let slots = range.start as usize..range.end as usize;
                        if input.iter().any(|param| {
                            param.system_value == SystemValue::Position
                                && slots.contains(&(param.location as usize))
                                && param.mask & lanes != 0
                        }) || matches!(evaluation, Evaluation::Sample)
                            && sources[1].swizzle != [sources[1].swizzle[0]; 4]
                        {
                            return Err(ShaderError::invalid(at, "DXBC input evaluation operand"));
                        }
                        program.read(&sources[0], mask, &defined, &mut read_constants, at)?;
                        for slot in slots {
                            program.pulled_inputs[slot] |= lanes;
                        }
                        (
                            if matches!(evaluation, Evaluation::Snapped) {
                                3
                            } else {
                                1
                            },
                            &sources[1..source_count],
                        )
                    } else if matches!(operation, Op::SampleInfo { .. } | Op::SamplePosition) {
                        let query_error = || ShaderError::invalid(at, "invalid DXBC sample query");
                        if resource_extensions.offset.is_some()
                            || !matches!(sources[0].modifier, Modifier::Identity)
                            || matches!(operation, Op::SamplePosition)
                                && sources[1].swizzle != [sources[1].swizzle[0]; 4]
                        {
                            return Err(query_error());
                        }
                        match sources[0].register {
                            Register::Resource(slot) => {
                                let (dimension, component, _) = declared_textures
                                    .get(slot as usize)
                                    .copied()
                                    .flatten()
                                    .ok_or_else(query_error)?;
                                let shape = match dimension {
                                    TextureDimension::D2Ms => 4,
                                    TextureDimension::D2MsArray => 9,
                                    _ => return Err(query_error()),
                                };
                                if resource_extensions
                                    .shape
                                    .is_some_and(|ext| ext != (shape, 0))
                                    || resource_extensions.format.is_some_and(|ext| {
                                        texture_component(ext, at).ok() != Some(component)
                                    })
                                {
                                    return Err(query_error());
                                }
                                read_textures[slot as usize] = true;
                            }
                            Register::Rasterizer
                                if resource_extensions.shape.is_none()
                                    && resource_extensions.format.is_none() => {}
                            _ => return Err(query_error()),
                        }
                        program.uses_texture_load = true;
                        (1, &sources[1..source_count])
                    } else if let Op::ResourceInfo(_) = operation {
                        if sources[0].swizzle != [sources[0].swizzle[0]; 4] {
                            return Err(ShaderError::invalid(at, "invalid DXBC resinfo operands"));
                        }
                        match sources[1].register {
                            Register::Resource(slot)
                                if declared_textures
                                    .get(slot as usize)
                                    .is_some_and(Option::is_some) =>
                            {
                                read_textures[slot as usize] = true;
                                read_dimensions[slot as usize] = true;
                                program.uses_texture_load = true;
                            }
                            Register::Uav(slot)
                                if version.0 == 5
                                    && matches!(stage, Stage::Compute | Stage::Pixel) =>
                            {
                                let index = typed_storage_use(
                                    &program.storage_textures,
                                    slot,
                                    &resource_extensions,
                                    at,
                                )?;
                                program.storage_textures[index].dimensions = true;
                            }
                            _ => {
                                return Err(ShaderError::invalid(
                                    at,
                                    "DXBC resinfo requires a texture view",
                                ));
                            }
                        }
                        (1, &sources[..1])
                    } else if operation.loads_texture() || operation.samples() {
                        let texture_operand = operation.texture_operand();
                        let resource = sources[texture_operand];
                        let Register::Resource(texture) = resource.register else {
                            return Err(ShaderError::invalid(at, "invalid DXBC texture operand"));
                        };
                        let (dimension, component, samples) = declared_textures
                            .get(texture as usize)
                            .copied()
                            .flatten()
                            .ok_or_else(|| ShaderError::invalid(at, "undeclared DXBC texture"))?;
                        if let Some((shape, stride)) = resource_extensions.shape
                            && (stride != 0 || texture_dimension(shape, at)? != dimension)
                        {
                            return Err(ShaderError::invalid(at, "DXBC texture extension shape"));
                        }
                        if let Some(format) = resource_extensions.format
                            && texture_component(format, at)? != component
                        {
                            return Err(ShaderError::invalid(at, "DXBC texture extension format"));
                        }
                        read_textures[texture as usize] = true;
                        program.uses_texture_load |= operation.loads_texture();
                        let mut mask = dimension.coordinate_mask();
                        if operation.loads_texture() {
                            if matches!(
                                dimension,
                                TextureDimension::Cube | TextureDimension::CubeArray
                            ) {
                                return Err(ShaderError::invalid(
                                    at,
                                    "DXBC ld does not accept a texture cube",
                                ));
                            }
                            if matches!(operation, Op::LoadMs) {
                                let sample = &sources[2];
                                if version == (4, 0)
                                    && (stage != Stage::Pixel
                                        || samples == 0
                                        || !matches!(sample.register, Register::Immediate(_)))
                                {
                                    return Err(ShaderError::invalid(at, "DXBC SM4 sample index"));
                                }
                                if dimension.is_multisampled() {
                                    program.read(sample, 1, &defined, &mut read_constants, at)?;
                                }
                            } else if dimension.is_multisampled() {
                                return Err(ShaderError::unsupported(
                                    at,
                                    "DXBC multisample load without sample index",
                                ));
                            }
                            if !dimension.is_multisampled() {
                                mask |= 8;
                            }
                        } else {
                            if (!operation.lod_query()
                                && component != TextureComponent::Float
                                && (!operation.gathers() || operation.comparison_sample()))
                                || dimension.is_multisampled()
                            {
                                return Err(ShaderError::invalid(
                                    at,
                                    "DXBC texture does not support filtering",
                                ));
                            }
                            if resource_extensions.offset.is_some()
                                && (operation.lod_query()
                                    || matches!(
                                        dimension,
                                        TextureDimension::Cube | TextureDimension::CubeArray
                                    ))
                            {
                                return Err(ShaderError::invalid(at, "DXBC cube sample offset"));
                            }
                            let sampler_source = sources[texture_operand + 1];
                            let Register::Sampler(sampler) = sampler_source.register else {
                                return Err(ShaderError::invalid(
                                    at,
                                    "invalid DXBC sampler operand",
                                ));
                            };
                            let comparison = operation.comparison_sample();
                            samplers.reference(
                                sampler,
                                texture,
                                operation,
                                min_lod.is_some(),
                                at,
                            )?;
                            if comparison {
                                if !operation.gathers() && resource.swizzle != [0; 4] {
                                    return Err(ShaderError::invalid(
                                        at,
                                        "DXBC comparison requires red component",
                                    ));
                                }
                                if dimension == TextureDimension::D3 {
                                    return Err(ShaderError::unsupported(
                                        at,
                                        "DXBC comparison texture dimension",
                                    ));
                                }
                                addressed_cubes[texture as usize] |= matches!(
                                    dimension,
                                    TextureDimension::Cube | TextureDimension::CubeArray
                                );
                            }
                            if min_lod.is_some()
                                || sampler as usize >= SamplerUse::SLOTS
                                || program.indexed_sampler(sampler)
                            {
                                addressed_cubes[texture as usize] |= matches!(
                                    dimension,
                                    TextureDimension::Cube | TextureDimension::CubeArray
                                );
                            }

                            if let Op::Gather { offset, .. } = operation {
                                let cube = matches!(
                                    dimension,
                                    TextureDimension::Cube | TextureDimension::CubeArray
                                );
                                if !(matches!(
                                    dimension,
                                    TextureDimension::D2 | TextureDimension::D2Array
                                ) || cube && !offset)
                                {
                                    return Err(ShaderError::invalid(
                                        at,
                                        "invalid DXBC gather texture dimension",
                                    ));
                                }
                                if version < (4, 1)
                                    || (version == (4, 1) || comparison)
                                        && sampler_source.swizzle[0] != 0
                                    || (sampler_source.swizzle != [0, 1, 2, 3]
                                        && sampler_source.swizzle != [sampler_source.swizzle[0]; 4])
                                    || offset && resource_extensions.offset.is_some()
                                {
                                    return Err(ShaderError::invalid(
                                        at,
                                        "invalid DXBC gather operands",
                                    ));
                                }
                                if offset {
                                    program.read(
                                        &sources[1],
                                        3,
                                        &defined,
                                        &mut read_constants,
                                        at,
                                    )?;
                                }
                                if comparison {
                                    program.read(
                                        &sources[texture_operand + 2],
                                        1,
                                        &defined,
                                        &mut read_constants,
                                        at,
                                    )?;
                                }

                                addressed_cubes[texture as usize] |= cube;
                            } else {
                                if sampler_source.swizzle != [0, 1, 2, 3] {
                                    return Err(ShaderError::invalid(
                                        at,
                                        "DXBC sample sampler selection",
                                    ));
                                }
                                if operation.lod_query() {
                                    mask = dimension.gradient_mask();
                                } else if !comparison {
                                    addressed_cubes[texture as usize] |=
                                        matches!(
                                            dimension,
                                            TextureDimension::Cube | TextureDimension::CubeArray
                                        ) && !matches!(stage, Stage::Vertex | Stage::Pixel);
                                }
                            }
                            match operation {
                                Op::SampleBias
                                | Op::SampleLevel
                                | Op::SampleCompare
                                | Op::SampleCompareLevelZero
                                | Op::SampleCompareWithHoistedGradient => {
                                    program.read(
                                        &sources[3],
                                        1,
                                        &defined,
                                        &mut read_constants,
                                        at,
                                    )?;
                                }
                                Op::SampleGradient => {
                                    for gradient in &sources[3..5] {
                                        program.read(
                                            gradient,
                                            dimension.gradient_mask(),
                                            &defined,
                                            &mut read_constants,
                                            at,
                                        )?;
                                    }
                                }
                                _ => {}
                            }
                        }
                        (mask, &sources[..1])
                    } else {
                        (operation.read_mask(mask), &sources[..source_count])
                    };
                    for source in values {
                        program.read(source, read, &defined, &mut read_constants, at)?;
                    }
                    if destination != Register::Null {
                        program.write_destination(
                            &mut defined,
                            (destination, mask),
                            &output_masks,
                            at,
                        )?;
                    }
                    if let Some(status) = feedback {
                        program.write_destination(&mut defined, status, &output_masks, at)?;
                    }
                    program.instructions.push(Step::Write(Instruction {
                        operation,
                        destination,
                        mask,
                        sources,
                        source_count,
                        saturate,
                        texture_offset: resource_extensions.offset,
                        feedback,
                        min_lod,
                    }));
                }
            }
            if operands.position != operands.words.len() {
                return Err(ShaderError::invalid(
                    at,
                    "unexpected trailing DXBC instruction operand",
                ));
            }
        }
        if !finished {
            return Err(ShaderError::invalid(offset, "DXBC shader has no return"));
        }
        if stage == Stage::Pixel {
            for range in program.indexed_input.attribute_ranges.iter().flatten() {
                let modes = &program.interpolation[range.start as usize..range.end as usize];
                for lane in (0..4).filter(|&lane| range.mask & (1 << lane) != 0) {
                    if modes[0][lane] == 0 || modes.iter().any(|mode| mode[lane] != modes[0][lane])
                    {
                        return Err(ShaderError::invalid(
                            offset,
                            "DXBC indexed pixel interpolation mode",
                        ));
                    }
                }
            }
        }
        if stage == Stage::Compute && program.workgroup_size.is_none() {
            return Err(ShaderError::invalid(
                offset,
                "missing DXBC thread group declaration",
            ));
        }
        if program.instructions.iter().any(|instruction| {
            let Step::Atomic(atomic) = instruction else {
                return false;
            };
            let AtomicTarget::Buffer(Storage::External(storage)) = atomic.target else {
                return false;
            };
            program
                .counters
                .iter()
                .any(|counter| counter.slot == storage.slot && counter.mode == CounterMode::Append)
        }) {
            return Err(ShaderError::invalid(
                offset,
                "DXBC append UAV has a non-counter atomic operation",
            ));
        }
        if stage == Stage::Geometry {
            let geometry = &program.geometry;
            let (Some(input), Some(vertices)) = (geometry.input, geometry.max_vertices) else {
                return Err(ShaderError::invalid(
                    offset,
                    "missing DXBC geometry declaration",
                ));
            };
            let required = if geometry_streams == 0 {
                1
            } else {
                geometry_streams
            };
            let declared = geometry
                .outputs
                .iter()
                .enumerate()
                .fold(0u8, |mask, (stream, topology)| {
                    mask | (u8::from(topology.is_some()) << stream)
                });
            if required != declared
                || declared.count_ones() > 1
                    && geometry
                        .outputs
                        .iter()
                        .flatten()
                        .any(|&topology| topology != GeometryOutput::PointList)
            {
                return Err(ShaderError::invalid(
                    offset,
                    "inconsistent DXBC geometry stream topologies",
                ));
            }
            for (stream, signature) in geometry_output.unwrap().iter().enumerate() {
                if declared & (1 << stream) == 0 && !signature.is_empty()
                    || signature.iter().any(|param| {
                        stream_masks[stream][param.location as usize] & param.mask != param.mask
                    })
                {
                    return Err(ShaderError::invalid(
                        offset,
                        "DXBC geometry stream disagrees with signature",
                    ));
                }
            }
            let components: u32 = output_masks.iter().map(|mask| mask.count_ones()).sum();
            if program
                .indexed_input
                .rows
                .iter()
                .any(|&rows| rows != 0 && rows != input.vertices())
                || vertices * geometry.instances.unwrap_or(1) > 1024
                || vertices * components > 1024
            {
                return Err(ShaderError::invalid(
                    offset,
                    "inconsistent DXBC geometry declarations",
                ));
            }
        }
        if stage == Stage::Domain {
            let Some(points) = program.domain.control_points else {
                return Err(ShaderError::invalid(
                    offset,
                    "missing DXBC domain control-point count",
                ));
            };
            if program.domain.shape.is_none()
                || program
                    .indexed_input
                    .rows
                    .iter()
                    .any(|&rows| rows != 0 && rows != points)
            {
                return Err(ShaderError::invalid(
                    offset,
                    "inconsistent DXBC domain declarations",
                ));
            }
        }
        let scratch = 3
            * (usize::from(program.indexed_textures != 0)
                + usize::from(program.indexed_samplers != 0));
        if program.temporaries < scratch {
            return Err(ShaderError::invalid(
                offset,
                "missing indexed descriptor state",
            ));
        }
        let temp_registers = program
            .temp_arrays
            .iter()
            .map(|array| array.registers as usize)
            .sum::<usize>();
        if program.temporaries + temp_registers > MAX_TEMPS {
            return Err(ShaderError::invalid(
                offset,
                "DXBC temporary register count exceeds limit",
            ));
        }
        program.buffer_uav_data_mask = program
            .storage
            .iter()
            .filter(|binding| binding.access == StorageAccess::ReadWrite)
            .fold(0, |mask, binding| {
                mask | (u64::from(used_storage[binding.bounds_index() as usize]) << binding.slot)
            });
        program.storage.retain(|binding| {
            let index = binding.bounds_index() as usize;
            used_storage[index] || used_storage_metadata[index]
        });
        program
            .shared_memory
            .retain(|slot, _| used_shared.contains(slot));
        program.shared_words = program
            .shared_memory
            .values()
            .map(|shared| shared.base + shared.words)
            .max()
            .unwrap_or(0);
        program
            .storage_textures
            .retain(|binding| binding.read || binding.write || binding.dimensions);
        program.written_outputs = if ordinary_calls {
            subroutines::validate(&program.subroutines, &calls)?;
            subroutines::output_writes(&program.instructions)
        } else {
            flow.returned().outputs
        };
        program.declared_outputs = output_masks;
        program.pixel_needs_quad = stage == Stage::Pixel
            && program.instructions.iter().any(|step| match step {
                Step::Feedback(write) => write.implicit(),
                _ => step.write().is_some_and(|i| i.operation.needs_quad()),
            });
        program
            .constants
            .retain(|buffer| read_constants[buffer.slot as usize]);
        let stage = stage.resources();
        program.textures = read_textures
            .into_iter()
            .enumerate()
            .filter_map(|(slot, read)| {
                declared_textures[slot]
                    .filter(|_| read || feedback_uavs[slot] != 0)
                    .map(|(dimension, component, samples)| TextureUse {
                        stage,
                        slot: slot as u32,
                        dimension,
                        component,
                        samples,
                        dimensions: read_dimensions[slot],
                        indexed: program.indexed_textures & (1u128 << slot) != 0,
                        feedback_uavs: feedback_uavs[slot],
                        feedback_only: !read,
                        array_samples: false,
                        addressed_cube: addressed_cubes[slot],
                        mapped_components: model != BindingModel::Registers,
                    })
            })
            .collect();
        samplers.finish(&mut program, stage, &addressed_cubes);
        if stage == super::ResourceStage::Compute {
            if program.subroutines.is_empty() {
                barriers::lower_control(&mut program)?;
            } else {
                program.schedule_fences = program
                    .instructions
                    .iter()
                    .any(|step| matches!(step, Step::Barrier { .. }));
            }
        }
        Ok(program)
    }
}
