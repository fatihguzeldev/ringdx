use crate::shaders::dxbc::wave::Wave;

pub(super) fn emit(op: Wave, a: &str, b: &str) -> String {
    use Wave::*;
    let predicate = |test: String| format!("vec4u(select(0u, 0xffffffffu, {test}))");
    let bits = format!("({a}).x");
    let scalar = match op {
        Lane => "dx_wave_lane".into(),
        Size => "dx_wave_size".into(),
        Elect => return predicate("subgroupElect()".into()),
        Any => return predicate(format!("subgroupAny({bits} != 0u)")),
        All => return predicate(format!("subgroupAll({bits} != 0u)")),
        Equal | EqualFloat => {
            let x = if op == Equal {
                bits
            } else {
                format!("bitcast<f32>({bits})")
            };
            return predicate(format!("subgroupAll({x} == subgroupBroadcastFirst({x}))"));
        }
        Ballot => return format!("subgroupBallot({bits} != 0u)"),
        Read => format!("subgroupShuffle({bits}, ({b}).x)"),
        First => format!("subgroupBroadcastFirst({bits})"),
        Count => format!("subgroupAdd({bits} & 1u)"),
        PrefixCount => format!("subgroupExclusiveAdd({bits} & 1u)"),
        _ => {
            let builtin = match op {
                Add | FloatAdd => "subgroupAdd",
                Mul | FloatMul => "subgroupMul",
                Min | SignedMin | FloatMin => "subgroupMin",
                Max | SignedMax | FloatMax => "subgroupMax",
                And => "subgroupAnd",
                Or => "subgroupOr",
                Xor => "subgroupXor",
                PrefixAdd | FloatPrefixAdd => "subgroupExclusiveAdd",
                PrefixMul | FloatPrefixMul => "subgroupExclusiveMul",
                _ => unreachable!(),
            };
            let ty = match op {
                FloatAdd | FloatMul | FloatMin | FloatMax | FloatPrefixAdd | FloatPrefixMul => {
                    "f32"
                }
                SignedMin | SignedMax => "i32",
                _ => "u32",
            };
            format!("bitcast<u32>({builtin}(bitcast<{ty}>({bits})))")
        }
    };
    format!("vec4u({scalar})")
}
