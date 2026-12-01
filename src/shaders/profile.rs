use super::{ShaderStage, ShaderVersionPolicy, tokens::Op};

#[derive(Debug, Clone, Copy)]
pub(super) struct Profile {
    pub stage: ShaderStage,
    pub major: u8,
    pub minor: u8,
}
impl Profile {
    pub(super) fn parse(t: u32, policy: ShaderVersionPolicy) -> Option<Self> {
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
    pub(super) fn permits(self, op: Op) -> bool {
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
