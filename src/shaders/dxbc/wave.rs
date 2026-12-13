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
}
impl Wave {
    const FIRST: u32 = 0x710;

    pub fn token(self) -> u32 {
        Self::FIRST + self as u32
    }

    pub fn decode(code: u32) -> Option<(Self, usize)> {
        let wave = *Self::OPS.get(code.checked_sub(Self::FIRST)? as usize)?;
        let args = match wave {
            Self::Lane | Self::Size | Self::Elect => 0,
            Self::Read => 2,
            _ => 1,
        };
        Some((wave, args))
    }
}
