//! A software pixel wave is a single four-lane quad. Snapshot operands and
//! finish the collective before writing any lane of an aliased destination.
use super::super::{Registers, Source, pixel_wave, source_bits};
use crate::shaders::dxbc::wave::Wave;
use std::fmt::Write;

fn is_prefix(op: Wave) -> bool {
    use Wave::*;
    matches!(
        op,
        PrefixCount | PrefixAdd | PrefixMul | FloatPrefixAdd | FloatPrefixMul | WidePrefixMul
    )
}

pub(super) fn prepare(out: &mut String, op: Wave, sources: &[Source], registers: Registers) {
    use Wave::*;
    if matches!(op, Lane | Size) {
        return;
    }
    let mut live = String::from("(dx_mask & dx_survives & dx_covered & (1u << dx_lane)) != 0u");
    if let Some(&mask) = sources.get(op.arity()) {
        write!(live, " && ({}).x != 0u", source_bits(mask, registers)).unwrap();
    }
    let prefix = is_prefix(op);
    if prefix {
        out.push_str("var dx_prefix: array<vec4u, 4>;\n");
    }
    match op {
        Read => out.push_str("var dx_read: vec4u;\n"),
        Elect => out.push_str("var dx_first = 4u;\n"),
        First => out.push_str("var dx_reference = 0u;\n"),
        _ => writeln!(out, "var dx_acc = {};", pixel_wave::identity(op)).unwrap(),
    }
    if matches!(op, Equal | EqualFloat) {
        out.push_str("var dx_first = 4u;\nvar dx_reference = 0u;\n");
    }
    out.push_str("for (var dx_lane = 0u; dx_lane < 4u; dx_lane++) {\n");
    if prefix {
        let value = if op == WidePrefixMul {
            "vec4u(dx_acc, 0u, 0u)"
        } else {
            "vec4u(dx_acc)"
        };
        writeln!(out, "dx_prefix[dx_lane] = {value};").unwrap();
    }
    writeln!(out, "if {live} {{").unwrap();
    if op != Elect {
        writeln!(out, "let v = ({}).x;", source_bits(sources[0], registers)).unwrap();
    }
    if matches!(op, Equal | EqualFloat) {
        out.push_str("if dx_first == 4u { dx_first = dx_lane; dx_reference = v; }\n");
    }
    let update = match op {
        Lane | Size => unreachable!(),
        Elect => "dx_first = min(dx_first, dx_lane);",
        First => "dx_reference = v; break;",
        Read => "dx_read[dx_lane] = v;",
        Any => "dx_acc |= select(0u, 0xffffffffu, v != 0u);",
        All => "dx_acc &= select(0u, 0xffffffffu, v != 0u);",
        Equal => "dx_acc &= select(0u, 0xffffffffu, v == dx_reference);",
        EqualFloat => {
            "dx_acc &= select(0u, 0xffffffffu, bitcast<f32>(v) == bitcast<f32>(dx_reference));"
        }
        Ballot => "dx_acc |= select(0u, 1u << dx_lane, v != 0u);",
        Count | PrefixCount => "dx_acc += v & 1u;",
        Add | PrefixAdd => "dx_acc += v;",
        Mul | PrefixMul => "dx_acc *= v;",
        Min => "dx_acc = min(dx_acc, v);",
        Max => "dx_acc = max(dx_acc, v);",
        SignedMin => "dx_acc = bitcast<u32>(min(bitcast<i32>(dx_acc), bitcast<i32>(v)));",
        SignedMax => "dx_acc = bitcast<u32>(max(bitcast<i32>(dx_acc), bitcast<i32>(v)));",
        And => "dx_acc &= v;",
        Or => "dx_acc |= v;",
        Xor => "dx_acc ^= v;",
        FloatAdd | FloatPrefixAdd => {
            "dx_acc = bitcast<u32>(bitcast<f32>(dx_acc) + bitcast<f32>(v));"
        }
        FloatMul | FloatPrefixMul => {
            "dx_acc = bitcast<u32>(bitcast<f32>(dx_acc) * bitcast<f32>(v));"
        }
        FloatMin => "dx_acc = bitcast<u32>(min(bitcast<f32>(dx_acc), bitcast<f32>(v)));",
        FloatMax => "dx_acc = bitcast<u32>(max(bitcast<f32>(dx_acc), bitcast<f32>(v)));",
        WideMul | WidePrefixMul => {
            writeln!(
                out,
                "let high = ({}).x;",
                source_bits(sources[1], registers)
            )
            .unwrap();
            "let carry = dx_mul_high(vec4u(dx_acc.x), vec4u(v), false).x;
dx_acc = vec2u(dx_acc.x * v, dx_acc.x * high + dx_acc.y * v + carry);"
        }
    };
    writeln!(out, "{update}\n}}\n}}").unwrap();
}

pub(in super::super) fn value(op: Wave, index: &str) -> String {
    use Wave::*;
    match op {
        Lane => "vec4u(dx_lane)",
        Size => "vec4u(4u)",
        Elect => "vec4u(select(0u, 0xffffffffu, dx_lane == dx_first))",
        Read => return format!("vec4u(dx_read[({index}).x & 3u])"),
        First => "vec4u(dx_reference)",
        Ballot => "vec4u(dx_acc, 0u, 0u, 0u)",
        WideMul => "vec4u(dx_acc, 0u, 0u)",
        _ if is_prefix(op) => "dx_prefix[dx_lane]",
        _ => "vec4u(dx_acc)",
    }
    .into()
}
