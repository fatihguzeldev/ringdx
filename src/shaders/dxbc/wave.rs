//! Private linked tokens carry the operation through the common register
//! validator. They have no encoding in guest SM5 bytecode.
macro_rules! wave_ops {
    ($($op:ident),+ $(,)?) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub(super) enum Wave { $($op),+ }

        impl Wave {
            const OPS: &[Self] = &[$(Self::$op),+];
        }
    };
}

wave_ops! {
    Lane,
    Size,
    Elect,
    Any,
    All,
    Equal,
    EqualFloat,
    Ballot,
    Count,
    PrefixCount,
    Read,
    First,
    Add,
    Mul,
    Min,
    Max,
    SignedMin,
    SignedMax,
    And,
    Or,
    Xor,
    FloatAdd,
    FloatMul,
    FloatMin,
    FloatMax,
    PrefixAdd,
    PrefixMul,
    FloatPrefixAdd,
    FloatPrefixMul,
    WideMul,
    WidePrefixMul,
}
impl Wave {
    const FIRST: u32 = 0x710;

    const MASKED: u32 = 64;
    pub fn token(self, masked: bool) -> u32 {
        Self::FIRST + self as u32 + if masked { Self::MASKED } else { 0 }
    }

    pub fn arity(self) -> usize {
        match self {
            Self::Lane | Self::Size | Self::Elect => 0,
            Self::Read | Self::WideMul | Self::WidePrefixMul => 2,
            _ => 1,
        }
    }
    pub fn decode(code: u32) -> Option<(Self, usize)> {
        let id = code.checked_sub(Self::FIRST)?;
        let wave = *Self::OPS.get((id & !Self::MASKED) as usize)?;
        Some((wave, wave.arity() + usize::from(id & Self::MASKED != 0)))
    }
}
