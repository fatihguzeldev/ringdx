use crate::shaders::dxbc::{
    Shader,
    tokens::{Op, Step},
    wave::Wave,
};

pub(super) fn wide_product(shader: &Shader) -> bool {
    shader.uses_waves()
        && shader
            .program
            .instructions
            .iter()
            .filter_map(Step::write)
            .any(|i| matches!(i.operation, Op::Wave(Wave::WideMul | Wave::WidePrefixMul)))
}

// Vertex capture, geometry and tessellation are dispatched as compute.
// Their entry points drop out-of-range records before running the guest,
// so unlike a fragment wave every participating invocation is covered.
pub(super) fn compute_inputs(
    source: &mut String,
    shaders: &[&Shader],
) -> (&'static str, &'static str) {
    if !shaders.iter().any(|s| s.uses_waves()) {
        return ("", "");
    }
    source.insert_str(
        0,
        "enable subgroups;\ndiagnostic(off, subgroup_uniformity);\n",
    );
    source.push_str(
        "
const input_coverage = 0xffffffffu;
var<private> dx_wave_lane: u32;
var<private> dx_wave_size: u32;
",
    );
    if shaders.iter().any(|s| wide_product(s)) {
        source.push_str(WIDE_PRODUCT);
    }
    (
        ", @builtin(subgroup_invocation_id) lane: u32, @builtin(subgroup_size) size: u32",
        "dx_wave_lane = lane; dx_wave_size = size;",
    )
}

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

pub(super) fn identity(op: Wave) -> &'static str {
    use Wave::*;
    match op {
        WideMul | WidePrefixMul => "vec2u(1u, 0u)",
        All | Equal | EqualFloat | And | Min => "0xffffffffu",
        Mul | PrefixMul => "1u",
        FloatMul | FloatPrefixMul => "0x3f800000u",
        SignedMin => "0x7fffffffu",
        SignedMax => "0x80000000u",
        FloatMin => "0x7f800000u",
        FloatMax => "0xff800000u",
        _ => "0u",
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
                "dx_wave_product(vec2u({bits}, ({b}).x), {coverage}, dx_wave_lane, {end})"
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
            let neutral = identity(op);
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
// One past the last participating lane below end, or zero for an empty prefix.
fn dx_wave_end(ballot: vec4u, end: u32) -> u32 {
    let base = vec4u(0u, 32u, 64u, 96u);
    let count = clamp(vec4u(end), base, base + 32u) - base;
    let mask = select((vec4u(1u) << (count & vec4u(31u))) - 1u, vec4u(0xffffffffu), count == vec4u(32u));
    let words = ballot & mask;
    let last = select(vec4u(0u), base + firstLeadingBit(words) + 1u, words != vec4u(0u));
    return max(max(last.x, last.y), max(last.z, last.w));
}

fn dx_wave_product(v: vec2u, coverage: u32, lane: u32, end: u32) -> vec4u {
    let ballot = subgroupBallot(coverage != 0u);
    var product = v;
    // Each active lane builds an inclusive prefix. At every level the last
    // live lane on the left owns its complete product, even across holes.
    for (var stride = 1u; stride < 128u; stride *= 2u) {
        let base = lane & ~(stride * 2u - 1u);
        let left = dx_wave_end(ballot, base + stride);
        let use_left = lane >= base + stride && left > base;
        let peer = subgroupShuffle(product, select(lane, left - 1u, use_left));
        let carry = dx_mul_high(vec4u(product.x), vec4u(peer.x), false).x;
        let both = vec2u(product.x * peer.x, product.x * peer.y + product.y * peer.x + carry);
        product = select(product, both, use_left);
    }
    let last = dx_wave_end(ballot, end);
    let value = subgroupShuffle(product, select(lane, last - 1u, last != 0u));
    return vec4u(select(vec2u(1u, 0u), value, last != 0u), 0u, 0u);
}
";
