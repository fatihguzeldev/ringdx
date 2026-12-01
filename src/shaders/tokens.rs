use super::{ShaderError, ShaderStage, ShaderVersionPolicy};
use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub enum SamplerDimension {
    D2,
    Cube,
    Volume,
}

#[derive(Debug, Clone, Copy, Eq, PartialEq, Ord, PartialOrd)]
pub(super) struct Reg(pub u8, pub u16);

#[derive(Debug, Clone, Copy)]
pub(super) struct Read {
    pub reg: Reg,
    pub lanes: [u8; 4],
    pub modifier: u8,
    pub relative: Option<(Reg, u8)>,
}
#[derive(Debug, Clone, Copy)]
pub(super) struct Write {
    pub reg: Reg,
    pub mask: u8,
    pub scale: i8,
    pub indexed: bool,
    pub saturate: bool,
    pub precision: bool,
}

macro_rules! opcodes {
    ($($name:ident=$code:expr),+ $(,)?) => {
        #[derive(Debug,Clone,Copy,Eq,PartialEq)]
        pub(super) enum Op { $($name),+ }
        impl Op {
            fn decode(code:u16)->Option<Self> { match code {$($code=>Some(Self::$name)),+, _=>None} }
        }
    }
}
opcodes! {
    Nop=0,Mov=1,Add=2,Sub=3,Mad=4,Mul=5,Rcp=6,Rsq=7,Dp3=8,Dp4=9,Min=10,Max=11,Slt=12,Sge=13,
    Exp=14,Log=15,Lit=16,Dst=17,Lrp=18,Frc=19,M44=20,M43=21,M34=22,M33=23,M32=24,
    Call=25,CallNz=26,Loop=27,Ret=28,EndLoop=29,Label=30,Dcl=31,Pow=32,Crs=33,Sgn=34,Abs=35,Nrm=36,SinCos=37,Rep=38,EndRep=39,
    If=40,IfC=41,Else=42,EndIf=43,Break=44,BreakC=45,Mova=46,DefB=47,DefI=48,
    TexCoord=64,Kill=65,Tex=66,Bump=67,BumpL=68,TexRegAr=69,TexRegGb=70,Pad32=71,Sample32=72,Pad33=73,Sample33=74,Spec33=76,VSpec33=77,ExpP=78,LogP=79,Cnd=80,Def=81,TexRegRgb=82,DotSample=83,Depth32=84,TexDot=85,Tex33=86,TexDepth=87,Bem=89,
    Cmp=88,Dp2Add=90,Ddx=91,Ddy=92,TexGrad=93,SetP=94,TexLod=95,BreakP=96,Phase=0xfffd
}

impl Op {
    fn shape(self, profile: Profile) -> (bool, usize) {
        use Op::*;
        match self {
            Nop | Ret | EndLoop | EndRep | Else | EndIf | Break | Phase => (false, 0),
            If | Rep | BreakP | Call | Label => (false, 1),
            IfC | BreakC | Loop | CallNz => (false, 2),
            Kill | TexDepth => (true, 0),
            Def | DefI | DefB | Dcl => unreachable!(),
            Tex | TexCoord if profile.major == 1 => (true, usize::from(profile.minor == 4)),
            Mad | Lrp | Cmp | Cnd | Dp2Add | Sgn => (true, 3),
            SinCos => (true, if profile.major >= 3 { 1 } else { 3 }),
            TexGrad => (true, 4),
            Mov | Mova | Rcp | Rsq | Exp | ExpP | Log | LogP | Lit | Frc | Abs | Nrm | Ddx
            | Ddy | TexRegAr | TexRegGb | TexRegRgb | Bump | BumpL | Pad32 | Sample32 | Pad33
            | Sample33 | VSpec33 | DotSample | Depth32 | TexDot | Tex33 => (true, 1),
            _ => (true, 2),
        }
    }
    pub fn samples(self) -> bool {
        use Op::*;
        matches!(
            self,
            Tex | TexRegAr
                | TexRegGb
                | TexRegRgb
                | Bump
                | BumpL
                | Sample32
                | Sample33
                | Spec33
                | VSpec33
                | DotSample
                | TexLod
                | TexGrad
        )
    }
    pub fn legacy_texture(self) -> bool {
        use Op::*;
        self.samples()
            || matches!(
                self,
                TexCoord | Kill | Pad32 | Pad33 | Depth32 | TexDot | Tex33 | TexDepth
            )
    }
    pub fn matrix(self) -> Option<(usize, usize)> {
        use Op::*;
        match self {
            M44 => Some((4, 4)),
            M43 => Some((4, 3)),
            M34 => Some((3, 4)),
            M33 => Some((3, 3)),
            M32 => Some((3, 2)),
            _ => None,
        }
    }
}
#[derive(Debug, Clone)]
pub(super) struct Instruction {
    pub op: Op,
    pub output: Option<Write>,
    pub inputs: Vec<Read>,
    pub control: u8,
    pub condition: Option<Read>,
    pub jump: usize,
    pub coissue: bool,
    pub at: usize,
}
#[derive(Debug, Clone, Copy)]
pub(super) struct Profile {
    pub stage: ShaderStage,
    pub major: u8,
    pub minor: u8,
}
impl Profile {
    fn parse(t: u32, policy: ShaderVersionPolicy) -> Option<Self> {
        let stage = match t >> 16 {
            0xfffe => ShaderStage::Vertex,
            0xffff => ShaderStage::Pixel,
            _ => return None,
        };
        let major = (t >> 8) as u8;
        let minor = t as u8;
        let legal = match (stage, major, minor) {
            (ShaderStage::Vertex, 1, 1) | (ShaderStage::Pixel, 1, 1..=3) => true,
            (ShaderStage::Pixel, 1, 4) => policy != ShaderVersionPolicy::D3d8,
            (_, 2, 0 | 1) | (_, 3, 0) => policy == ShaderVersionPolicy::D3d9,
            _ => false,
        };
        legal.then_some(Self {
            stage,
            major,
            minor,
        })
    }
    pub fn limit(self, bank: u8) -> u16 {
        let v = self.stage == ShaderStage::Vertex;
        match bank {
            0 => match (self.major, v, self.minor) {
                (1, true, _) => 12,
                (1, false, 4) => 6,
                (1, false, _) => 2,
                (2, true, 0) => 12,
                _ => 32,
            },
            1 => {
                if v {
                    16
                } else if self.major == 3 {
                    10
                } else {
                    2
                }
            }
            2 => match (self.major, v) {
                (1, true) => 96,
                (1, false) => 8,
                (2, false) => 32,
                (3, false) => 224,
                _ => 256,
            },
            3 if v => 1,
            3 if self.major == 1 => {
                if self.minor == 4 {
                    6
                } else {
                    4
                }
            }
            3 if self.major == 2 => 8,
            4 if v && self.major < 3 => 3,
            5 if v && self.major < 3 => 2,
            6 if v => {
                if self.major == 3 {
                    12
                } else {
                    8
                }
            }
            7 | 14 if self.major >= 2 => 16,
            8 if !v && self.major >= 2 => 4,
            9 if !v && self.major >= 2 => 1,
            10 if v && self.major == 3 => 4,
            10 if !v && self.major >= 2 => 16,
            18 if self.major >= 2 => {
                if self.major == 2 {
                    16
                } else {
                    2048
                }
            }
            15 if self.major >= 2 => 1,
            17 if !v && self.major == 3 => 2,
            19 if self.major == 3 || self.major == 2 && self.minor == 1 => 1,
            _ => 0,
        }
    }
    fn permits(self, op: Op) -> bool {
        use Op::*;
        let vertex = self.stage == ShaderStage::Vertex;
        if self.major == 1 {
            return if vertex {
                matches!(
                    op,
                    Nop | Mov
                        | Add
                        | Sub
                        | Mad
                        | Mul
                        | Rcp
                        | Rsq
                        | Dp3
                        | Dp4
                        | Min
                        | Max
                        | Slt
                        | Sge
                        | Exp
                        | Log
                        | Lit
                        | Dst
                        | Frc
                        | M44
                        | M43
                        | M34
                        | M33
                        | M32
                        | ExpP
                        | LogP
                        | Def
                        | Dcl
                )
            } else {
                matches!(
                    op,
                    Nop | Mov
                        | Add
                        | Sub
                        | Mad
                        | Mul
                        | Dp3
                        | Lrp
                        | Cnd
                        | Def
                        | Tex
                        | TexCoord
                        | Kill
                ) || self.minor >= 2 && matches!(op, Dp4 | Cmp)
                    || self.minor < 4
                        && matches!(
                            op,
                            TexRegAr
                                | TexRegGb
                                | Bump
                                | BumpL
                                | Pad32
                                | Sample32
                                | Pad33
                                | Sample33
                                | Spec33
                                | VSpec33
                        )
                    || (2..4).contains(&self.minor)
                        && matches!(op, TexRegRgb | DotSample | TexDot | Tex33)
                    || self.minor == 3 && op == Depth32
                    || self.minor == 4 && matches!(op, Phase | Bem | TexDepth)
            };
        }
        if matches!(op, Phase | Cnd | Bem)
            || op.legacy_texture() && !matches!(op, Tex | Kill | TexGrad | TexLod)
        {
            return false;
        }
        if vertex && matches!(op, Kill | Ddx | Ddy | Tex | TexGrad | Cmp | Dp2Add) {
            return false;
        }
        if !vertex && matches!(op, Mova | Lit | Dst | Slt | Sge | Sgn | ExpP | LogP) {
            return false;
        }
        if self.major == 2
            && (matches!(op, TexLod)
                || self.minor == 0 && matches!(op, SetP | BreakP | TexGrad | Ddx | Ddy)
                || !vertex
                    && self.minor == 0
                    && matches!(
                        op,
                        Call | CallNz
                            | Ret
                            | Label
                            | If
                            | IfC
                            | Else
                            | EndIf
                            | Rep
                            | EndRep
                            | Loop
                            | EndLoop
                            | Break
                            | BreakC
                            | DefI
                            | DefB
                    ))
        {
            return false;
        }
        true
    }
}
#[derive(Debug, Clone, Copy)]
pub(super) struct SemanticBinding {
    pub usage: u8,
    pub index: u8,
    pub mask: u8,
    pub centroid: bool,
}
#[derive(Debug, Clone)]
pub struct ShaderModule {
    raw: Box<[u8]>,
    pub(super) pixel_flow: super::pixel_flow::PixelFlow,
    pub(super) profile: Profile,
    pub(super) code: Vec<Instruction>,
    pub(super) semantics: BTreeMap<Reg, Vec<SemanticBinding>>,
    pub(super) dimensions: BTreeMap<u8, SamplerDimension>,
    pub(super) literals: BTreeMap<Reg, [u32; 4]>,
}
struct Cursor<'a> {
    bytes: &'a [u8],
    at: usize,
}
impl Cursor<'_> {
    fn word(&mut self) -> Result<u32, ShaderError> {
        let raw = self
            .bytes
            .get(self.at..self.at + 4)
            .ok_or_else(|| ShaderError::invalid(self.at, "truncated shader token"))?;
        self.at += 4;
        Ok(u32::from_le_bytes(raw.try_into().unwrap()))
    }
}
fn reg(t: u32, p: Profile, at: usize) -> Result<Reg, ShaderError> {
    let bank = (((t >> 28) & 7) | ((t >> 8) & 24)) as u8;
    let slot = (t & 2047) as u16;
    if t >> 31 == 0 || t & 0xc000 != 0 || slot >= p.limit(bank) {
        return Err(ShaderError::invalid(at, "invalid register operand"));
    }
    Ok(Reg(bank, slot))
}
fn read(c: &mut Cursor<'_>, p: Profile) -> Result<Read, ShaderError> {
    let at = c.at;
    let word = c.word()?;
    let register = reg(word, p, at)?;
    let modifier = ((word >> 24) & 15) as u8;
    let valid = if p.major == 1 && p.stage == ShaderStage::Pixel {
        modifier <= 10
    } else {
        matches!(modifier, 0 | 1) || p.major >= 2 && matches!(modifier, 11..=13)
    };
    if !valid {
        return Err(ShaderError::invalid(
            at,
            "unsupported source modifier for profile",
        ));
    }
    let relative = if word & 0x2000 != 0 {
        if !matches!(register.0, 1 | 2)
            || register.0 == 1 && p.major != 3
            || p.stage == ShaderStage::Pixel && register.0 != 1
        {
            return Err(ShaderError::invalid(at, "invalid relative register file"));
        }
        if p.major == 1 {
            Some((Reg(3, 0), 0))
        } else {
            let at = c.at;
            let addr = c.word()?;
            let r = reg(addr, p, at)?;
            if !(r == Reg(15, 0) || r == Reg(3, 0) && p.stage == ShaderStage::Vertex)
                || addr & 0x0f00_2000 != 0
            {
                return Err(ShaderError::invalid(at, "invalid relative index"));
            }
            Some((r, ((addr >> 16) & 3) as u8))
        }
    } else {
        None
    };
    Ok(Read {
        reg: register,
        lanes: std::array::from_fn(|i| ((word >> (16 + i * 2)) & 3) as u8),
        modifier,
        relative,
    })
}
fn write(c: &mut Cursor<'_>, p: Profile) -> Result<(Write, u32), ShaderError> {
    let at = c.at;
    let t = c.word()?;
    let r = reg(t, p, at)?;
    let mask = ((t >> 16) & 15) as u8;
    let shift = ((t >> 24) & 15) as i8;
    let indexed = t & 0x2000 != 0;
    if indexed {
        if p.major != 3 || p.stage != ShaderStage::Vertex || r.0 != 6 {
            return Err(ShaderError::invalid(
                at,
                "relative addressing unavailable for destination",
            ));
        }
        let index = c.word()?;
        if reg(index, p, at)? != Reg(15, 0) || index & 0x0f00_2000 != 0 {
            return Err(ShaderError::invalid(at, "output addressing requires aL"));
        }
    }
    if mask == 0
        || t & 0x0080_0000 != 0
        || shift != 0 && (p.stage != ShaderStage::Pixel || p.major != 1 || (4..13).contains(&shift))
    {
        return Err(ShaderError::invalid(at, "invalid destination modifiers"));
    }
    Ok((
        Write {
            reg: r,
            indexed,
            mask,
            scale: if shift > 7 { shift - 16 } else { shift },
            saturate: t & 0x0010_0000 != 0,
            precision: t & 0x0020_0000 != 0,
        },
        t,
    ))
}

impl ShaderModule {
    /// Shader model 1 takes the sampler dimension from the bound texture.
    pub(crate) fn sampled_registers(
        &self,
    ) -> impl Iterator<Item = (u8, Option<SamplerDimension>)> + '_ {
        self.code.iter().filter(|i| i.op.samples()).map(|i| {
            if self.profile.major == 1 {
                (i.output.unwrap().reg.1 as u8, None)
            } else {
                let slot = i.inputs[1].reg.1 as u8;
                (slot, Some(self.dimensions[&slot]))
            }
        })
    }
    pub fn parse(policy: ShaderVersionPolicy, bytes: &[u8]) -> Result<Self, ShaderError> {
        let invalid = ShaderError::invalid;
        if !bytes.len().is_multiple_of(4) || bytes.len() > 262144 {
            return Err(invalid(0, "invalid shader size"));
        }
        let mut c = Cursor { bytes, at: 0 };
        let p = Profile::parse(c.word()?, policy)
            .ok_or_else(|| ShaderError::unsupported(0, "shader version outside device profile"))?;
        let mut shader = Self {
            raw: Box::default(),
            pixel_flow: Default::default(),
            profile: p,
            code: vec![],
            semantics: BTreeMap::new(),
            dimensions: BTreeMap::new(),
            literals: BTreeMap::new(),
        };

        let mut phase = false;
        let mut instructions = 0;
        while c.at < bytes.len() {
            let at = c.at;
            let token = c.word()?;
            let opcode = token as u16;
            if opcode == 0xffff {
                if token != 0xffff || c.at != bytes.len() || shader.code.is_empty() {
                    return Err(invalid(at, "invalid shader terminator"));
                }
                super::flow::resolve(&mut shader)?;
                if p.major == 1 {
                    super::model_one::validate(&shader)?;
                }
                shader.validate_outputs()?;
                super::pixel_flow::validate_depth(&shader)?;
                shader.pixel_flow = super::pixel_flow::PixelFlow::analyze(&shader)?;
                shader.raw = bytes.into();
                return Ok(shader);
            }
            if opcode == 0xfffe {
                let n = ((token >> 16) & 0x7fff) as usize;
                if token >> 31 != 0 || c.at + n * 4 > bytes.len() {
                    return Err(invalid(at, "invalid shader comment"));
                }
                c.at += 4 * n;
                continue;
            }
            let op = Op::decode(opcode)
                .filter(|op| p.permits(*op))
                .ok_or_else(|| {
                    ShaderError::unsupported(at, "instruction unavailable in this profile")
                })?;
            if op == Op::Dcl && policy != ShaderVersionPolicy::D3d9 {
                return Err(invalid(at, "D3D8 vertex declarations are separate"));
            }
            if token & 0xa000_0000 != 0 || p.major == 1 && token & 0x1f00_0000 != 0 {
                return Err(invalid(at, "reserved instruction bits"));
            }
            if token & 0x4000_0000 != 0
                && !(p.stage == ShaderStage::Pixel && p.major == 1 && p.minor < 4)
            {
                return Err(ShaderError::unsupported(
                    at,
                    "co-issued shader instructions",
                ));
            }
            if token & 0x5000_0000 != 0
                && matches!(
                    op,
                    Op::Dcl
                        | Op::Def
                        | Op::DefI
                        | Op::DefB
                        | Op::Call
                        | Op::CallNz
                        | Op::Label
                        | Op::Ret
                )
            {
                return Err(invalid(at, "invalid setup or call modifiers"));
            }
            let control = (token >> 16) as u8;
            if !(control == 0
                || op == Op::Tex && p.major >= 2 && control <= 2
                || matches!(op, Op::IfC | Op::BreakC | Op::SetP) && (1..=6).contains(&control))
            {
                return Err(invalid(at, "invalid instruction controls"));
            }
            if matches!(op, Op::IfC | Op::BreakC | Op::SetP) && control == 0 {
                return Err(invalid(at, "missing comparison control"));
            }
            let start = c.at;
            use Op::*;
            match op {
                Dcl => {
                    let tag = c.word()?;
                    let (dest, flags) = write(&mut c, p)?;
                    let Reg(bank, slot) = dest.reg;
                    if dest.indexed || tag >> 31 == 0 || !shader.code.is_empty() {
                        return Err(invalid(at, "malformed or late declaration"));
                    }
                    if dest.scale != 0
                        || dest.saturate
                        || dest.precision && p.stage != ShaderStage::Pixel
                        || flags & 0x00400000 != 0
                            && (p.stage != ShaderStage::Pixel || p.major != 3 || bank != 1)
                    {
                        return Err(invalid(at, "invalid declaration modifiers"));
                    }
                    if bank == 10 {
                        if tag & 0x07ff_ffff != 0 || dest.mask != 15 {
                            return Err(invalid(at, "invalid sampler declaration bits"));
                        }
                        let dim = match (tag >> 27) & 15 {
                            2 => SamplerDimension::D2,
                            3 => SamplerDimension::Cube,
                            4 => SamplerDimension::Volume,
                            _ => return Err(invalid(at, "invalid sampler dimension")),
                        };
                        if shader.dimensions.insert(slot as u8, dim).is_some() {
                            return Err(invalid(at, "duplicate sampler declaration"));
                        }
                    } else {
                        if !(bank == 1
                            || bank == 3 && p.stage == ShaderStage::Pixel
                            || bank == 6 && p.stage == ShaderStage::Vertex && p.major == 3
                            || bank == 17)
                        {
                            return Err(invalid(at, "invalid declaration register file"));
                        }
                        let (usage, index) = if p.stage == ShaderStage::Pixel && p.major == 2 {
                            (if bank == 3 { 5 } else { 10 }, slot as u8)
                        } else {
                            ((tag & 15) as u8, ((tag >> 16) & 15) as u8)
                        };
                        if tag & !0x800f_000f != 0
                            || p.major == 3
                                && matches!((bank, usage), (6, 0 | 4) | (1, 4))
                                && dest.mask != 15
                            || p.stage == ShaderStage::Vertex
                                && bank == 1
                                && shader.semantics.contains_key(&dest.reg)
                            || bank != 17
                                && shader.semantics.iter().any(|(r, b)| {
                                    r.0 == bank
                                        && b.iter().any(|b| (b.usage, b.index) == (usage, index))
                                })
                        {
                            return Err(invalid(
                                at,
                                "duplicate semantic or invalid declaration bits",
                            ));
                        }
                        let entry = shader.semantics.entry(dest.reg).or_default();
                        if usage > 13 || entry.iter().any(|s| s.mask & dest.mask != 0) {
                            return Err(invalid(at, "invalid or overlapping declared lanes"));
                        }
                        entry.push(SemanticBinding {
                            usage,
                            index,
                            mask: dest.mask,
                            centroid: flags & 0x0040_0000 != 0,
                        });
                    }
                }
                Def | DefI | DefB => {
                    let (dest, flags) = write(&mut c, p)?;
                    if !shader.code.is_empty()
                        || dest.indexed
                        || flags & 0x0ff0_0000 != 0
                        || shader.literals.contains_key(&dest.reg)
                        || op != DefB && dest.mask != 15
                    {
                        return Err(invalid(at, "invalid literal definition"));
                    }
                    if dest.reg.0
                        != match op {
                            Def => 2,
                            DefI => 7,
                            _ => 14,
                        }
                    {
                        return Err(invalid(at, "literal register has wrong type"));
                    }
                    let mut bits = [0; 4];
                    for x in &mut bits[..if op == DefB { 1 } else { 4 }] {
                        *x = c.word()?
                    }
                    shader.literals.insert(dest.reg, bits);
                }
                _ => {
                    let (has_dest, n) = op.shape(p);
                    let output = has_dest
                        .then(|| {
                            write(&mut c, p).and_then(|(w, raw)| {
                                if raw & 0x00400000 != 0
                                    || w.precision
                                        && (p.stage != ShaderStage::Pixel || p.major == 1)
                                {
                                    Err(invalid(at, "invalid executable destination modifier"))
                                } else {
                                    Ok(w)
                                }
                            })
                        })
                        .transpose()?;
                    let condition = if token & 0x1000_0000 != 0 {
                        let pred = read(&mut c, p)?;
                        if pred.reg.0 != 19
                            || !has_dest
                            || matches!(op, Kill)
                            || !matches!(pred.modifier, 0 | 13)
                        {
                            return Err(invalid(at, "invalid predicate"));
                        }
                        Some(pred)
                    } else {
                        None
                    };
                    let mut inputs = Vec::with_capacity(n);
                    for _ in 0..n {
                        inputs.push(read(&mut c, p)?)
                    }

                    let ins = Instruction {
                        at,
                        op,
                        output,
                        inputs,
                        control,
                        condition,
                        jump: 0,
                        coissue: token & 0x4000_0000 != 0,
                    };
                    shader.validate_instruction(&ins, at)?;
                    if op == Phase && std::mem::replace(&mut phase, true) {
                        return Err(invalid(at, "duplicate phase marker"));
                    }
                    shader.code.push(ins);
                }
            }
            instructions += 1;
            if instructions > 4096
                || p.major >= 2 && (c.at - start) / 4 != ((token >> 24) & 15) as usize
            {
                return Err(invalid(at, "instruction count or size exceeds profile"));
            }
        }
        Err(invalid(bytes.len(), "unterminated shader"))
    }
    fn validate_instruction(&self, i: &Instruction, at: usize) -> Result<(), ShaderError> {
        let p = self.profile;
        let bad = || ShaderError::invalid(at, "invalid instruction operand");
        use Op::*;
        if let Some(w) = i.output {
            if i.op == TexLod && w.reg.0 != 0 {
                return Err(bad());
            }
            if p.major == 2 && p.stage == ShaderStage::Pixel && i.op == Tex {
                let uv = i.inputs[0];
                if w.reg.0 != 0
                    || w.mask != 15
                    || !matches!(uv.reg.0, 0 | 3)
                    || uv.lanes != [0, 1, 2, 3]
                    || uv.modifier != 0
                    || i.inputs[1].lanes != [0, 1, 2, 3]
                {
                    return Err(bad());
                }
            }
            if matches!(i.op, Tex | TexGrad | TexLod) && p.major >= 2 && i.inputs[1].modifier != 0 {
                return Err(bad());
            }
            if w.reg.0 == 9
                && p.stage == ShaderStage::Pixel
                && (w.mask & 1 == 0
                    || p.major == 2
                        && (i.op != Mov
                            || w.saturate
                            || w.precision
                            || i.inputs[0].modifier != 0
                            || i.inputs[0].lanes != [i.inputs[0].lanes[0]; 4]))
            {
                return Err(bad());
            }
        }
        if matches!(i.op, If | CallNz | BreakP) {
            let branch = i.inputs.last().unwrap();
            if !matches!(branch.reg.0, 14 | 19) || i.op == BreakP && branch.reg.0 != 19 {
                return Err(bad());
            }
        }
        if i.op == Sgn
            && (i.inputs[1].reg.0 != 0
                || i.inputs[2].reg.0 != 0
                || i.inputs[1].reg == i.inputs[2].reg)
        {
            return Err(bad());
        }
        if let Some(w) = i.output {
            if i.op == Nrm && (w.reg.0 != 0 || i.inputs[0].reg == w.reg)
                || i.op == Crs
                    && (w.reg.0 != 0
                        || w.mask & 8 != 0
                        || i.inputs
                            .iter()
                            .any(|r| r.reg == w.reg || r.lanes != [0, 1, 2, 3]))
            {
                return Err(bad());
            }
            if p.stage == ShaderStage::Vertex && p.major == 3 && w.reg.0 == 6 && !w.indexed {
                let allowed = self
                    .semantics
                    .get(&w.reg)
                    .map_or(0, |s| s.iter().fold(0, |m, b| m | b.mask));
                if w.mask & !allowed != 0 {
                    return Err(bad());
                }
            }
        }
        if let Some(w) = i.output {
            if p.stage == ShaderStage::Pixel
                && p.major == 2
                && w.reg.0 == 8
                && (i.op != Mov
                    || i.condition.is_some()
                    || w.mask != 15
                    || w.saturate
                    || w.precision
                    || i.inputs[0].lanes != [0, 1, 2, 3]
                    || i.inputs[0].modifier != 0)
            {
                return Err(bad());
            }
            let allowed = match (p.stage, i.op) {
                (_, Op::SetP) => w.reg.0 == 19,
                (ShaderStage::Vertex, Op::Mova) => w.reg.0 == 3,
                (ShaderStage::Vertex, Op::Mov) if p.major == 1 && w.reg == Reg(3, 0) => true,
                (ShaderStage::Vertex, _) => matches!(w.reg.0, 0 | 4 | 5 | 6),
                (ShaderStage::Pixel, op) if p.major == 1 && op.legacy_texture() => {
                    if p.minor == 4 {
                        w.reg.0 == 0 || i.op == Op::Kill && w.reg.0 == 3
                    } else {
                        w.reg.0 == 3
                    }
                }
                (ShaderStage::Pixel, Op::Kill) => matches!(w.reg.0, 0 | 1 | 3),
                (ShaderStage::Pixel, _) => matches!(w.reg.0, 0 | 8 | 9),
            };
            if !allowed {
                return Err(bad());
            }
        }
        if matches!(i.op, Op::Call | Op::CallNz | Op::Label) && i.inputs[0].reg.0 != 18
            || i.op == Op::CallNz && !matches!(i.inputs[1].reg.0, 14 | 19)
        {
            return Err(bad());
        }
        for (n, s) in i.inputs.iter().enumerate() {
            if p.major >= 2
                && (s.reg.0 == 1 || s.reg.0 == 3 && p.stage == ShaderStage::Pixel || s.reg.0 == 17)
                && !self.semantics.contains_key(&s.reg)
            {
                return Err(bad());
            }
            if s.reg.0 == 17 && s.reg.1 == 1 && !matches!(i.op, IfC | SetP | BreakC) {
                return Err(bad());
            }
            if s.reg.0 == 7 && !matches!(i.op, Loop | Rep)
                || (s.reg.0 == 14 || s.reg.0 == 19) && !matches!(i.op, If | BreakP | CallNz)
                || s.reg.0 == 15 && i.op != Loop
                || s.modifier == 13 && !matches!(s.reg.0, 14 | 19)
            {
                return Err(bad());
            }
            if s.reg.0 == 3 && p.stage == ShaderStage::Vertex {
                return Err(bad());
            }
            if s.reg.0 == 18 && !(n == 0 && matches!(i.op, Op::Call | Op::CallNz | Op::Label)) {
                return Err(bad());
            }
            if s.reg.0 == 10 {
                if !matches!(i.op, Op::Tex | Op::TexGrad | Op::TexLod)
                    || n != 1
                    || !self.dimensions.contains_key(&(s.reg.1 as u8))
                {
                    return Err(bad());
                }
            } else if matches!(s.reg.0, 4 | 5 | 6 | 8 | 9) {
                return Err(bad());
            }
        }
        if p.major >= 2
            && matches!(i.op, Op::Tex | Op::TexGrad | Op::TexLod)
            && i.inputs[1].reg.0 != 10
        {
            return Err(bad());
        }
        if let Some((_, rows)) = i.op.matrix() {
            let r = i.inputs[1].reg;
            if r.1 as usize + rows > p.limit(r.0) as usize {
                return Err(bad());
            }
        }
        if i.op == Op::Loop && (i.inputs[0].reg.0 != 15 || i.inputs[1].reg.0 != 7)
            || i.op == Op::Rep && i.inputs[0].reg.0 != 7
        {
            return Err(bad());
        }
        Ok(())
    }
    fn validate_outputs(&self) -> Result<(), ShaderError> {
        let p = self.profile;
        if p.stage == ShaderStage::Vertex
            && p.major == 3
            && self
                .code
                .iter()
                .any(|i| i.output.is_some_and(|w| w.indexed))
        {
            for (reg, semantics) in self.semantics.iter().filter(|(reg, _)| reg.0 == 6) {
                for semantic in semantics {
                    if (semantic.usage, semantic.index) == (0, 0) && reg.1 != 0
                        || (semantic.usage, semantic.index) == (4, 0) && reg.1 != 1
                    {
                        return Err(ShaderError::invalid(
                            0,
                            "indexed vertex output requires position o0 and point size o1",
                        ));
                    }
                }
            }
        }
        let written = |reg| {
            self.code
                .iter()
                .filter(|i| !matches!(i.op, Op::Kill | Op::TexDepth | Op::Depth32))
                .filter_map(|i| i.output)
                .filter(|s| s.reg == reg && !s.indexed)
                .fold(0, |bits, s| bits | s.mask)
        };
        let valid = match (p.stage, p.major) {
            (ShaderStage::Vertex, 3) => self.semantics.iter().any(|(reg, values)| {
                reg.0 == 6
                    && values.iter().any(|s| s.usage == 0 && s.index == 0)
                    && written(*reg) == 15
            }),
            (ShaderStage::Vertex, _) => written(Reg(4, 0)) == 15,
            (ShaderStage::Pixel, 1) => written(Reg(0, 0)) != 0,
            (ShaderStage::Pixel, 2) => {
                let mut mask = 0u8;
                for w in self
                    .code
                    .iter()
                    .filter_map(|i| i.output)
                    .filter(|w| w.reg.0 == 8)
                {
                    let bit = 1 << w.reg.1;
                    if mask & bit != 0 {
                        return Err(ShaderError::invalid(
                            0,
                            "repeated shader model 2 color output",
                        ));
                    }
                    mask |= bit;
                }
                mask != 0 && mask & (mask + 1) == 0
            }
            (ShaderStage::Pixel, _) => self
                .code
                .iter()
                .filter_map(|i| i.output)
                .any(|w| matches!(w.reg.0, 8 | 9)),
        };
        if !valid {
            return Err(ShaderError::invalid(0, "shader has no required output"));
        }
        Ok(())
    }
    /// Software vertex processing can feed these output semantics into legacy pixel stages.
    pub fn legacy_outputs(&self) -> bool {
        self.stage() == ShaderStage::Vertex
            && self
                .semantics
                .iter()
                .filter(|(reg, _)| reg.0 == 6)
                .all(|(_, bindings)| {
                    bindings.iter().all(|s| {
                        matches!(
                            (s.usage, s.index),
                            (0 | 4 | 11, 0) | (5, 0..=7) | (10, 0..=1)
                        )
                    })
                })
    }
    pub fn version(&self) -> (u8, u8) {
        (self.profile.major, self.profile.minor)
    }
    pub fn stage(&self) -> ShaderStage {
        self.profile.stage
    }
    pub fn bytecode(&self) -> &[u8] {
        &self.raw
    }
}
