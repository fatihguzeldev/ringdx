use crate::shaders::dxbc::wave::Wave;

pub(super) fn quad(mask: Option<u32>, a: &str, b: &str) -> String {
    match mask {
        Some(1) => format!("quadSwapX({a})"),
        Some(2) => format!("quadSwapY({a})"),
        Some(3) => format!("quadSwapDiagonal({a})"),
        Some(_) => unreachable!(),
        // WGSL requires a constant broadcast index. Select the requested
        // scalar after the broadcasts so all four run in uniform control flow.
        None => format!(
            "vec4u(vec4u(quadBroadcast(({a}).x, 0u), quadBroadcast(({a}).x, 1u), quadBroadcast(({a}).x, 2u), quadBroadcast(({a}).x, 3u))[({b}).x & 3u])"
        ),
    }
}

pub(super) fn emit(op: Wave, a: &str, b: &str, active: Option<&str>) -> String {
    let masked;
    let coverage = if let Some(active) = active {
        masked = format!("(input_coverage & ({active}).x)");
        &masked[..]
    } else {
        "input_coverage"
    };
    use Wave::*;
    let predicate = |test: String| format!("vec4u(select(0u, 0xffffffffu, {test}))");
    let bits = format!("({a}).x");
    // Helper fragments may participate in a native subgroup. Mask their
    // operands with the identity instead of branching around a collective,
    // since WGSL requires uniform control flow.
    let first = format!(
        "min(subgroupMin(select(0xffffffffu, dx_wave_lane, {coverage} != 0u)), dx_wave_size - 1u)"
    );
    let scalar = match op {
        WideMul | WidePrefixMul => {
            let end = if op == WideMul {
                "dx_wave_size"
            } else {
                "dx_wave_lane"
            };
            return format!(
                "dx_wave_product(vec2u({bits}, ({b}).x), {coverage}, dx_wave_size, {end})"
            );
        }
        Lane => "dx_wave_lane".into(),
        Size => "dx_wave_size".into(),
        Elect => return predicate(format!("dx_wave_lane == {first}")),
        Any => return predicate(format!("subgroupAny({coverage} != 0u && {bits} != 0u)")),
        All => return predicate(format!("subgroupAll({coverage} == 0u || {bits} != 0u)")),
        Equal | EqualFloat => {
            let x = if op == Equal {
                bits
            } else {
                format!("bitcast<f32>({bits})")
            };
            return predicate(format!(
                "subgroupAll(({coverage} == 0u) | ({x} == subgroupShuffle({x}, {first})))"
            ));
        }
        Ballot => return format!("subgroupBallot({coverage} != 0u && {bits} != 0u)"),
        Read => format!("subgroupShuffle({bits}, ({b}).x)"),
        First => format!("subgroupShuffle({bits}, {first})"),
        Count => format!("subgroupAdd(select(0u, {bits} & 1u, {coverage} != 0u))"),
        PrefixCount => {
            format!("subgroupExclusiveAdd(select(0u, {bits} & 1u, {coverage} != 0u))")
        }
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
            let neutral = match op {
                Mul | PrefixMul => "1u",
                FloatMul | FloatPrefixMul => "0x3f800000u",
                And | Min => "0xffffffffu",
                SignedMin => "0x7fffffffu",
                SignedMax => "0x80000000u",
                FloatMin => "0x7f800000u",
                FloatMax => "0xff800000u",
                _ => "0u",
            };
            format!(
                "bitcast<u32>({builtin}(bitcast<{ty}>(select({neutral}, {bits}, {coverage} != 0u))))"
            )
        }
    };
    format!("vec4u({scalar})")
}

// The product of two limbs includes cross terms and the carry from the
// low word. A native subgroupMul of the halves cannot preserve those bits.
pub(super) const WIDE_PRODUCT: &str = "
fn dx_wave_product(v: vec2u, coverage: u32, width: u32, end: u32) -> vec4u {
    let active_lanes = subgroupBallot(coverage != 0u);
    var product = vec2u(1u, 0u);
    // WGSL does not prove subgroup_size uniform. The ballot is four
    // 32-bit words. Bits above the physical width are always clear.
    for (var i = 0u; i < 128u; i++) {
        let peer = subgroupShuffle(v, min(i, width - 1u));
        let live = (active_lanes[i >> 5u] & (1u << (i & 31u))) != 0u;
        let factor = select(vec2u(1u, 0u), peer, live && i < end);
        let carry = dx_mul_high(vec4u(product.x), vec4u(factor.x), false).x;
        product = vec2u(product.x * factor.x, product.x * factor.y + product.y * factor.x + carry);
    }
    return vec4u(product, 0u, 0u);
}
";
