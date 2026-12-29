use super::{
    ComponentType, Input, Shader, ShaderError, Stage, StorageAccess, StorageKind, SystemValue,
    tokens::{
        AttributeRange, Compare, Derivative, GeometryId, IndexedInputs, Instruction, IntegerPair,
        LiteralBank, Modifier, Op, Register, RegisterIndex, RelativeIndex, RelativeRegister,
        Source, Step,
    },
};
use std::fmt::Write;

#[cfg(target_arch = "wasm32")]
mod captured_interpolation;
mod compute;
#[cfg(any(test, target_arch = "wasm32"))]
pub(crate) use compute::mesh::ResidentMesh;
mod pixel_wave;
#[cfg(any(test, target_arch = "wasm32"))]
pub(crate) use compute::emit_expanded_uavs;
#[cfg(any(test, target_arch = "wasm32"))]
pub(super) use compute::specialize_software_uav_arena;
mod feedback;
mod flow;
#[cfg(target_arch = "wasm32")]
pub(crate) use compute::pack_stage_buffer_srvs;
mod geometry;
#[cfg(target_arch = "wasm32")]
pub(super) mod geometry_demand;
#[cfg(target_arch = "wasm32")]
pub(crate) use geometry_demand::emit_capture_buffer_srvs;
mod pull_interpolation;
mod resource_info;
mod software_fragment;
mod tessellation;
#[cfg(target_arch = "wasm32")]
pub(super) mod tessellation_demand;
#[cfg(target_arch = "wasm32")]
pub(super) mod tessellation_resident;
mod textures;
#[cfg(target_arch = "wasm32")]
pub(crate) use textures::enable_compressed_atlas_banks;
#[cfg(target_arch = "wasm32")]
pub(crate) use textures::{enable_sampled_atlas_source, enable_sampled_atlas_source_for};
mod vertex_capture;
#[cfg(target_arch = "wasm32")]
pub(super) mod vertex_pull;
#[cfg(target_arch = "wasm32")]
pub(super) use captured_interpolation::emit_captured_interpolation;
pub(super) use vertex_capture::{
    INPUT as CAPTURE_INPUT, OUTPUT as CAPTURE_OUTPUT, emit_vertex_capture,
};

#[cfg(target_arch = "wasm32")]
pub(super) use compute::emit_compute_buffer_arena;
#[cfg(target_arch = "wasm32")]
pub(super) use compute::{
    ORDERED_COMPUTE_GROUP, emit_ordered_compute_entry, ordered_compute_storage_bytes,
};
pub(super) use compute::{emit_compute, emit_storage_textures};
pub(super) use geometry::emit_geometry;
pub(super) use software_fragment::emit_software_fragment;
#[cfg(target_arch = "wasm32")]
pub(super) use software_fragment::emit_software_vertex;
pub(super) use tessellation::{emit_domain, emit_hull};

const LANES: &[u8; 4] = b"xyzw";
const FLOAT: &str = "vec4<f32>";
const BITS: &str = "vec4<u32>";

fn lane(i: u8) -> char {
    LANES[usize::from(i)] as char
}

fn lanes(mask: u8) -> impl Iterator<Item = u8> {
    (0..4).filter(move |&i| mask & (1 << i) != 0)
}

fn ty(element: &Input, mask: u8) -> String {
    let base = match element.component_type {
        ComponentType::Float => "f32",
        ComponentType::Uint => "u32",
        ComponentType::Sint => "i32",
    };
    let count = mask.count_ones();
    if count == 1 {
        base.into()
    } else {
        format!("vec{count}<{base}>")
    }
}

fn stage_prefix(stage: Stage) -> &'static str {
    match stage {
        Stage::Vertex => "vs",
        Stage::Pixel => "ps",
        Stage::Compute => "cs",
        Stage::Geometry => "gs",
        Stage::Domain => "ds",
        Stage::Hull(_) => "hs",
    }
}

fn literal_buffer_name(stage: Stage, bank: LiteralBank) -> String {
    let tag = match bank {
        LiteralBank::Immediate => "icb",
        LiteralBank::Class => "class_offsets",
    };
    format!("{tag}_{}", stage_prefix(stage))
}

fn scoped_constant(stage: Stage, slot: u32) -> String {
    let stage = stage_prefix(stage);
    format!("cb_{stage}_{slot}")
}

#[derive(Clone, Copy)]
struct Registers {
    stage: Stage,
    lane: Option<&'static str>,
    software_pixel: bool,
}

impl From<Stage> for Registers {
    fn from(stage: Stage) -> Self {
        Self {
            stage,
            lane: None,
            software_pixel: false,
        }
    }
}

impl Registers {
    fn pixel_lane(lane: &'static str) -> Self {
        Self {
            stage: Stage::Pixel,
            lane: Some(lane),
            software_pixel: true,
        }
    }

    fn pixel_inputs(self) -> String {
        if self.software_pixel {
            self.local("inputs")
        } else {
            "dx_pixel_inputs".into()
        }
    }

    fn local(self, name: impl std::fmt::Display) -> String {
        match self.lane {
            Some(lane) => format!("{name}[{lane}]"),
            None => name.to_string(),
        }
    }
}

fn relative_index(index: RelativeIndex, registers: Registers) -> String {
    let component = lane(index.lane);
    let register = match index.register {
        RelativeRegister::Temp(register) => registers.local(format_args!("r{register}")),
        RelativeRegister::IndexableTemp { bank, index } => {
            format!("{}[{index}]", registers.local(format_args!("x{bank}")))
        }
    };
    if index.base == 0 {
        format!("{register}.{component}")
    } else {
        format!("({register}.{component} + {}u)", index.base)
    }
}

fn indexed_input_prefix(stage: Stage, control_output: bool) -> &'static str {
    match stage {
        Stage::Geometry => "geom",
        Stage::Domain => "domain",
        Stage::Hull(_) if control_output => "hull_cp",
        Stage::Hull(_) => "hull",
        _ => unreachable!(),
    }
}

fn emit_indexed_ranges(result: &mut String, prefix: &str, ranges: &[Option<AttributeRange>]) {
    for (slot, range) in ranges.iter().enumerate() {
        if let Some(range) = range {
            writeln!(
                result,
                "const {prefix}_range_{slot} = vec2<u32>({}u, {}u);",
                range.start, range.end
            )
            .unwrap();
        }
    }
}

fn emit_indexed_input(result: &mut String, stage: Stage, rows: u32, input: &IndexedInputs) {
    let prefix = indexed_input_prefix(stage, false);
    if input.relative_attribute {
        emit_indexed_ranges(result, prefix, &input.attribute_ranges);
    }
    if input.relative_input {
        emit_indexed_read(result, prefix, rows, false);
    }
}

fn emit_indexed_read(result: &mut String, prefix: &str, rows: u32, subset: bool) {
    let (parameter, bounds) = if subset {
        (
            ", phase_rows: array<u32, 32>",
            "\n    if vertex >= phase_rows[slot] { return vec4<u32>(0u); }",
        )
    } else {
        ("", "")
    };
    writeln!(result, "fn {prefix}_read(base: u32, stride: u32, vertex: u32, slot: u32, range: vec2<u32>{parameter}) -> {BITS} {{
    if vertex >= {rows}u {{ return {BITS}(0u); }}
    if slot < range.x || slot >= range.y || slot >= stride {{ return {BITS}(0u); }}{bounds}
    return {prefix}_input[base + vertex * stride + slot];
}}").unwrap();
}

fn register(reg: Register, registers: Registers) -> String {
    let stage = registers.stage;
    match reg {
        Register::Temp(n) => registers.local(format_args!("r{n}")),
        Register::IndexableTemp {
            bank,
            index: RegisterIndex::Immediate(index),
        } => format!("{}[{index}]", registers.local(format_args!("x{bank}"))),
        Register::IndexableTemp {
            index: RegisterIndex::Relative(_),
            ..
        } => unreachable!(),
        Register::Input(n) => registers.local(format_args!("v{n}")),
        Register::RelativeInput(index) => {
            format!(
                "{}[{}]",
                registers.pixel_inputs(),
                relative_index(index, registers)
            )
        }
        Register::IndexedInput {
            vertex: RegisterIndex::Immediate(vertex),
            register: RegisterIndex::Immediate(register),
            control_output,
        } => {
            let prefix = indexed_input_prefix(stage, control_output);
            format!(
                "{prefix}_input[{prefix}_input_base + {vertex}u * {prefix}_input_stride + {register}u]"
            )
        }
        Register::IndexedInput {
            vertex,
            register,
            control_output,
        } => {
            let prefix = indexed_input_prefix(stage, control_output);
            let vertex = match vertex {
                RegisterIndex::Immediate(vertex) => format!("{vertex}u"),
                RegisterIndex::Relative(vertex) => relative_index(vertex, registers),
            };
            let (slot, range) = match register {
                RegisterIndex::Immediate(slot) => (
                    format!("{slot}u"),
                    format!("vec2<u32>({slot}u, {}u)", slot + 1),
                ),
                RegisterIndex::Relative(index) => (
                    relative_index(index, registers),
                    format!("{prefix}_range_{}", index.base),
                ),
            };
            if matches!(stage, Stage::Hull(_)) {
                format!(
                    "{prefix}_read({prefix}_input_base, {prefix}_input_stride, {vertex}, {slot}, {range}, {prefix}_phase_rows)"
                )
            } else {
                format!(
                    "{prefix}_read({prefix}_input_base, {prefix}_input_stride, {vertex}, {slot}, {range})"
                )
            }
        }
        Register::PatchInput(RegisterIndex::Immediate(slot)) => {
            let prefix = indexed_input_prefix(stage, false);
            format!("{prefix}_patch[{prefix}_patch_base + {slot}u]")
        }
        Register::PatchInput(RegisterIndex::Relative(index)) => {
            let prefix = indexed_input_prefix(stage, false);
            let slot = relative_index(index, registers);
            let base = index.base;
            format!(
                "{prefix}_read_patch({prefix}_patch_base, {prefix}_patch_stride, {slot}, {prefix}_patch_range_{base})"
            )
        }
        Register::HullInstance => format!("{BITS}(hull_phase_instance, 0u, 0u, 0u)"),
        Register::DomainLocation => "domain_position".into(),
        Register::GeometryId(id) => {
            let value = match id {
                GeometryId::Primitive if matches!(stage, Stage::Hull(_)) => "hull_primitive",
                GeometryId::Primitive if stage == Stage::Domain => "domain_primitive",
                GeometryId::Primitive => "geom_primitive",
                GeometryId::Instance => "geom_instance",
            };
            format!("{BITS}({value}, 0u, 0u, 0u)")
        }
        Register::Output(n) if stage == Stage::Geometry => format!("geom_registers[{n}]"),
        Register::Output(n)
            if matches!(
                stage,
                Stage::Hull(
                    super::tessellation::HullPhaseKind::Fork
                        | super::tessellation::HullPhaseKind::Join
                )
            ) =>
        {
            format!("hull_patch[hull_patch_base + {n}u]")
        }
        Register::RelativeOutput(_) => unreachable!(),
        Register::Output(n) => registers.local(format_args!("o{n}")),
        Register::OutputDepth(_) => registers.local("o_depth"),
        Register::InputCoverage | Register::InputInnerCoverage => {
            format!("{BITS}({})", registers.local("input_coverage"))
        }
        Register::OutputCoverage => registers.local("o_coverage"),
        Register::OutputStencilRef => registers.local("o_stencil_ref"),
        Register::ConstantBuffer { slot, register } => {
            format!("{}[{register}]", scoped_constant(stage, slot))
        }
        Register::RelativeConstantBuffer { slot, index } => {
            let name = scoped_constant(stage, slot);
            format!("dx_read_{name}({})", relative_index(index, registers))
        }
        Register::UniformConstantBuffer { slot, index } => {
            let label = stage_prefix(stage);
            let slot = relative_index(slot, registers);
            let index = match index {
                RegisterIndex::Immediate(index) => format!("{index}u"),
                RegisterIndex::Relative(index) => relative_index(index, registers),
            };
            format!("dx_read_selected_cb_{label}({slot}, {index})")
        }
        Register::LiteralBuffer { bank, index } => {
            let name = literal_buffer_name(stage, bank);
            let index = match index {
                RegisterIndex::Immediate(index) => format!("{index}u"),
                RegisterIndex::Relative(index) => relative_index(index, registers),
            };
            format!("dx_read_{name}({index})")
        }
        Register::Immediate([x, y, z, w]) => {
            format!("vec4<u32>(0x{x:08x}u, 0x{y:08x}u, 0x{z:08x}u, 0x{w:08x}u)")
        }
        Register::ComputeInput(input) => compute::input_vector(input),
        Register::Sampler(_)
        | Register::Resource(_)
        | Register::Rasterizer
        | Register::Uav(_)
        | Register::GroupShared(_)
        | Register::Stream(_)
        | Register::Null => {
            unreachable!()
        }
    }
}

fn source_bits(src: Source, registers: impl Into<Registers>) -> String {
    let registers = registers.into();
    let value = match src.register {
        Register::IndexableTemp {
            bank,
            index: RegisterIndex::Relative(index),
        } => {
            let index = relative_index(index, registers);
            let array = registers.local(format_args!("x{bank}"));
            format!(
                "select({BITS}(0u), {array}[min({index}, x{bank}_count - 1u)], {index} < x{bank}_count)"
            )
        }
        register_value => register(register_value, registers),
    };
    let value = if src.swizzle == [0, 1, 2, 3] {
        value
    } else {
        let swizzle: String = src.swizzle.into_iter().map(lane).collect();
        format!("{value}.{swizzle}")
    };
    modify_bits(value, src.modifier)
}

fn modify_bits(value: String, modifier: Modifier) -> String {
    match modifier {
        Modifier::Identity => value,
        Modifier::IntegerNegate => format!("({BITS}(0u) - {value})"),
        Modifier::Negate => format!("({value} ^ vec4<u32>(0x80000000u))"),
        Modifier::Absolute => format!("({value} & vec4<u32>(0x7fffffffu))"),
        Modifier::AbsoluteNegate => format!("({value} | vec4<u32>(0x80000000u))"),
    }
}

fn evaluate(instruction: &Instruction, shader: &Shader, i: usize, registers: Registers) -> String {
    let op = instruction.operation;
    let source = &instruction.sources[..instruction.source_count];
    let mask = instruction.mask;
    if matches!(op, Op::BufferInfo) {
        return compute::buffer_info(shader, source[0]);
    }
    if matches!(op, Op::LoadRaw | Op::LoadStructured | Op::LoadTypedBuffer) {
        return compute::storage_load(shader, source, mask, registers);
    }
    if matches!(op, Op::LoadTyped) {
        return compute::load_image(source, registers);
    }
    if let Op::ResourceInfo(result_type) = op {
        return resource_info::evaluate(shader, source, registers, result_type);
    }
    if matches!(op, Op::SampleInfo { .. } | Op::SamplePosition) {
        return textures::evaluate_sample_query(instruction, shader, registers);
    }
    if let Op::EvaluateInput(mode) = op {
        return pull_interpolation::evaluate(mode, source, registers);
    }
    if op.loads_texture() || op.samples() {
        return textures::evaluate(instruction, shader, i, registers);
    }
    if matches!(op, Op::HalfToFloat) {
        let mut operand = source[0];
        let modifier = std::mem::replace(&mut operand.modifier, Modifier::Identity);
        let value = source_bits(operand, registers);
        return modify_bits(format!("dx_unpack_half({value})"), modifier);
    }
    let [a, b, c, d] = std::array::from_fn(|i| {
        source
            .get(i)
            .map(|&src| source_bits(src, registers))
            .unwrap_or_default()
    });
    match op {
        Op::CheckAccessFullyMapped => {
            return format!("vec4<u32>(select(0u, 0xffffffffu, {a}.x == 0u))");
        }
        Op::Wave(wave) if registers.software_pixel => {
            return software_fragment::wave::value(wave, &b);
        }
        Op::Wave(wave) => {
            let active = source
                .get(wave.arity())
                .map(|&src| source_bits(src, registers));
            return pixel_wave::emit(wave, &a, &b, active.as_deref());
        }
        Op::QuadRead(mask) => {
            let Some(lane) = registers.lane else {
                if let [_, index] = source
                    && let Register::Immediate(words) = index.register
                {
                    let id = words[index.swizzle[0] as usize] & 3;
                    return format!("quadBroadcast({a}, {id}u)");
                }
                return pixel_wave::quad(mask, &a, &b);
            };
            return match mask {
                Some(bits) => format!("dx_quad_values[{lane} ^ {bits}u]"),
                None => format!("dx_quad_values[{b}.x & 3u]"),
            };
        }
        Op::Mov => return a,
        Op::Select => return format!("select({c}, {b}, {a} != {BITS}(0u))"),
        Op::CompareFloat(compare) => {
            let test = match compare {
                Compare::Equal => format!("dx_equal({a}, {b})"),
                Compare::NotEqual => format!("!dx_equal({a}, {b})"),
                Compare::Less => format!("dx_less({a}, {b})"),
                Compare::GreaterEqual => format!("dx_less({b}, {a}) | dx_equal({a}, {b})"),
            };
            return format!("select({BITS}(0u), {BITS}(0xffffffffu), {test})");
        }
        Op::CompareInt(compare, signed) => {
            let operator = match compare {
                Compare::Equal => "==",
                Compare::NotEqual => "!=",
                Compare::Less => "<",
                Compare::GreaterEqual => ">=",
            };
            let (a, b) = if signed {
                (
                    format!("bitcast<vec4<i32>>({a})"),
                    format!("bitcast<vec4<i32>>({b})"),
                )
            } else {
                (a, b)
            };
            return format!("select({BITS}(0u), {BITS}(0xffffffffu), {a} {operator} {b})");
        }
        Op::And => return format!("{a} & {b}"),
        Op::BitCount => return format!("countOneBits({a})"),
        Op::BitReverse => return format!("reverseBits({a})"),
        Op::FirstLeadingBit(signed) => {
            // The instruction counts from the MSB. DXC applies 31 - result
            // for HLSL firstbithigh. Keep the all-ones sentinel for no match.
            let bits = if signed {
                format!("select({a}, ~({a}), ({a}) >= {BITS}(0x80000000u))")
            } else {
                a
            };
            return format!("firstTrailingBit(reverseBits({bits}))");
        }
        Op::FirstTrailingBit => return format!("firstTrailingBit({a})"),
        Op::BitExtract(signed) => return format!("dx_extract_bits({a}, {b}, {c}, {signed})"),
        Op::BitInsert => return format!("dx_insert_bits({a}, {b}, {c}, {d})"),
        Op::MaskedSad => return format!("dx_msad({a}, {b}, {c})"),
        Op::FloatToHalf => return format!("dx_pack_half({a})"),
        Op::IAdd => return format!("{a} + {b}"),
        Op::INegate => return format!("{BITS}(0u) - {a}"),
        Op::IntExtremum { maximum, signed } => {
            let function = if maximum { "max" } else { "min" };
            return if signed {
                format!(
                    "bitcast<{BITS}>({function}(bitcast<vec4<i32>>({a}), bitcast<vec4<i32>>({b})))"
                )
            } else {
                format!("{function}({a}, {b})")
            };
        }
        Op::IMad => return format!("{a} * {b} + {c}"),
        Op::ShiftLeft => return format!("{a} << ({b} & {BITS}(31u))"),
        Op::ShiftRight(false) => return format!("{a} >> ({b} & {BITS}(31u))"),
        Op::ShiftRight(true) => {
            return format!("bitcast<{BITS}>(bitcast<vec4<i32>>({a}) >> ({b} & {BITS}(31u)))");
        }
        Op::Not => return format!("~{a}"),
        Op::Or => return format!("{a} | {b}"),
        Op::Xor => return format!("{a} ^ {b}"),
        Op::Min => return format!("dx_extremum({a}, {b}, false)"),
        Op::Max => return format!("dx_extremum({a}, {b}, true)"),
        Op::FToInt(signed) => return format!("dx_float_to_int({a}, {signed})"),
        Op::IToF => return format!("bitcast<{BITS}>({FLOAT}(bitcast<vec4<i32>>({a})))"),
        Op::UToF => return format!("bitcast<{BITS}>({FLOAT}({a}))"),
        _ => {}
    }
    let fp = |value: String| format!("dx_float({value})");
    let (a, b, c) = (fp(a), fp(b), fp(c));
    let value = match op {
        Op::Add => format!("{a} + {b}"),
        Op::Derivative(derivative) => match registers.lane {
            Some(lane) => {
                let (pair, stride) = match derivative {
                    Derivative::X | Derivative::XCoarse => ("0u", 1),
                    Derivative::Y | Derivative::YCoarse => ("0u", 2),
                    Derivative::XFine => ("dx_lane & 2u", 1),
                    Derivative::YFine => ("dx_lane & 1u", 2),
                };
                debug_assert_eq!(lane, "dx_lane");
                format!("(dx_quad_values[({pair}) + {stride}u] - dx_quad_values[{pair}])")
            }
            None => {
                let builtin = match derivative {
                    Derivative::X => "dpdx",
                    Derivative::Y => "dpdy",
                    Derivative::XCoarse => "dpdxCoarse",
                    Derivative::XFine => "dpdxFine",
                    Derivative::YCoarse => "dpdyCoarse",
                    Derivative::YFine => "dpdyFine",
                };
                format!("{builtin}({a})")
            }
        },
        Op::Div => format!("{a} / {b}"),
        Op::Dot(count) => {
            let suffix = &[".xy", ".xyz", ""][usize::from(count - 2)];
            format!("{FLOAT}(dot({a}{suffix}, {b}{suffix}))")
        }
        Op::Tan => format!("tan({a})"),
        Op::Acos => format!("acos({a})"),
        Op::Asin => format!("asin({a})"),
        Op::Atan => format!("atan({a})"),
        Op::Cosh => format!("cosh({a})"),
        Op::Sinh => format!("sinh({a})"),
        Op::Tanh => format!("tanh({a})"),
        Op::Exp2 => format!("exp2({a})"),
        Op::Fract => format!("fract({a})"),
        Op::Log2 => format!("log2({a})"),
        Op::Mad => format!("fma({a}, {b}, {c})"),
        Op::Mul => format!("{a} * {b}"),
        Op::Round => format!("round({a})"),
        Op::Floor => format!("floor({a})"),
        Op::Ceil => format!("ceil({a})"),
        Op::Trunc => format!("trunc({a})"),
        Op::InverseSqrt => format!("inverseSqrt({a})"),
        Op::Sqrt => format!("sqrt({a})"),
        Op::Reciprocal => format!("{FLOAT}(1.0) / {a}"),
        _ => unreachable!(),
    };
    format!("dx_flush_denorm(bitcast<{BITS}>({value}))")
}

fn capture_destination(
    result: &mut String,
    register: Register,
    i: usize,
    suffix: &str,
    registers: Registers,
) -> Option<String> {
    if let Register::IndexableTemp {
        index: RegisterIndex::Relative(index),
        ..
    }
    | Register::RelativeOutput(index) = register
    {
        let name = format!("dx_write_index{i}{suffix}");
        writeln!(result, "let {name} = {};", relative_index(index, registers)).unwrap();
        Some(name)
    } else {
        None
    }
}

fn emit_write(
    result: &mut String,
    (destination, mask): (Register, u8),
    registers: Registers,
    expression: String,
    saturate: bool,
    local: std::fmt::Arguments<'_>,
    index: Option<&str>,
) {
    let expression = if saturate {
        format!("saturate({expression})")
    } else {
        expression
    };
    let destination = if let Some(index) = index {
        let (destination, valid) = match destination {
            Register::IndexableTemp { bank, .. } => (
                format!("{}[{index}]", registers.local(format_args!("x{bank}"))),
                format!("{index} < x{bank}_count"),
            ),
            Register::RelativeOutput(relative) => {
                let bound = format!("hull_out_range_{}", relative.base);
                (
                    format!("hull_patch[hull_patch_base + {index}]"),
                    format!("{index} >= {bound}.x && {index} < {bound}.y"),
                )
            }
            _ => unreachable!(),
        };
        writeln!(result, "let {local} = {expression};\nif {valid} {{").unwrap();
        destination
    } else {
        register(destination, registers)
    };
    if mask == 15 {
        if index.is_some() {
            writeln!(result, "{destination} = {local};").unwrap();
        } else {
            writeln!(result, "{destination} = {expression};").unwrap();
        }
    } else {
        if index.is_none() {
            writeln!(result, "let {local} = {expression};").unwrap();
        }
        for component in lanes(mask).map(lane) {
            writeln!(result, "{destination}.{component} = {local}.{component};").unwrap();
        }
    }
    if index.is_some() {
        result.push_str("}\n");
    }
}

fn emit_program(result: &mut String, shader: &Shader) {
    emit_program_with_discard(result, shader, "discard;", shader.stage.into());
}

fn case_label(result: &mut String, values: &[Option<u32>]) {
    if values == [None] {
        result.push_str("default: {\n");
        return;
    }
    result.push_str("case ");
    for (index, value) in values.iter().enumerate() {
        if index != 0 {
            result.push_str(", ");
        }
        if let Some(value) = value {
            write!(result, "{value}u").unwrap();
        } else {
            result.push_str("default");
        }
    }
    result.push_str(": {\n");
}

fn emit_program_temporaries(result: &mut String, shader: &Shader) {
    for temp in 0..shader.program.temporaries {
        writeln!(result, "var r{temp}: {BITS};").unwrap();
    }
    for array in &shader.program.temp_arrays {
        let bank = array.bank;
        let registers = array.registers;
        writeln!(result, "var x{bank}: array<{BITS}, {registers}>;").unwrap();
        writeln!(result, "let x{bank}_count = {registers}u;").unwrap();
    }
}

fn emit_program_with_discard(
    result: &mut String,
    shader: &Shader,
    discard: &str,
    registers: Registers,
) {
    if shader.stage == Stage::Pixel
        && !registers.software_pixel
        && shader.program.indexed_input.relative_attribute
    {
        writeln!(result, "let dx_pixel_inputs = array<{BITS}, 32>(").unwrap();
        for (slot, &read) in shader.program.input_read.iter().enumerate() {
            if read != 0 {
                writeln!(result, "v{slot},").unwrap();
            } else {
                writeln!(result, "{BITS}(0u),").unwrap();
            }
        }
        result.push_str(");\n");
    }
    emit_program_temporaries(result, shader);
    let mut fence_branches: Vec<_> = shader
        .program
        .split_fences
        .values()
        .flatten()
        .map(|&(instruction, _)| instruction)
        .collect();
    fence_branches.sort_unstable();
    fence_branches.dedup();
    for branch in &fence_branches {
        writeln!(result, "var dx_fence_branch_{branch}: bool;").unwrap();
    }
    // Inputs and statically addressed constants can be differentiated before a varying branch.
    for (i, step) in shader.program.instructions.iter().enumerate() {
        if let Some(inst) = step.write()
            && inst.operation.hoisted_sample_gradient()
        {
            textures::hoist_gradient(result, shader, inst, i);
        }
    }
    if !shader.program.subroutines.is_empty() {
        flow::emit_scalar(result, shader, discard, registers);
        return;
    }
    let control = |index, condition| {
        let bits = source_bits(condition, registers);
        if shader
            .program
            .uniform_controls
            .binary_search(&index)
            .is_ok()
        {
            format!("cs_control({bits}.x, cs_index)")
        } else {
            format!("{bits}.x")
        }
    };
    let test = |index, condition, nonzero| {
        let bits = control(index, condition);
        let sign = if nonzero { "!=" } else { "==" };
        format!("{bits} {sign} 0u")
    };
    let early_return = shader
        .program
        .instructions
        .iter()
        .any(|step| matches!(step, Step::Return(_)));
    if early_return {
        // The surrounding entry point still runs its stage-specific export.
        result.push_str("var dx_return = false;\nloop {\n");
    }
    let mut switches = Vec::new();
    for (i, step) in shader.program.instructions.iter().enumerate() {
        match step {
            Step::If { condition, nonzero } => {
                let expression = test(i, *condition, *nonzero);
                if fence_branches.binary_search(&i).is_ok() {
                    writeln!(
                        result,
                        "dx_fence_branch_{i} = {expression};\nif dx_fence_branch_{i} {{"
                    )
                    .unwrap();
                } else {
                    writeln!(result, "if {expression} {{").unwrap();
                }
                continue;
            }
            Step::Else => {
                result.push_str("} else {\n");
                continue;
            }
            Step::EndIf => {
                result.push_str("}\n");
                continue;
            }
            Step::EndLoop => {
                result.push_str("}\n");
                if early_return {
                    result.push_str("if dx_return { break; }\n");
                }
            }
            Step::Loop { wave_vote } => {
                // The DXIL loop closes all conditional arms before exchanges
                // and exits only on a subgroupAny vote. Tint can still trace
                // the vote back to per-pixel coverage. Scope the diagnostic to
                // this generated loop, never to unrelated guest control flow.
                if *wave_vote {
                    result.push_str("@diagnostic(off, subgroup_uniformity) ");
                }
                result.push_str("loop {\n");
                continue;
            }
            Step::Switch(source) => {
                let bits = control(i, *source);
                writeln!(result, "switch {bits} {{").unwrap();
                switches.push((false, false));
            }
            Step::SwitchCases(values) => {
                let (open, default) = switches.last_mut().unwrap();
                if *open {
                    result.push_str("}\n");
                }
                case_label(result, values);
                *open = true;
                *default |= values.contains(&None);
            }
            Step::EndSwitch => {
                let (open, default) = switches.pop().unwrap();
                if open {
                    result.push_str("}\n");
                }
                if !default {
                    result.push_str("default: {}\n");
                }
                result.push_str("}\n");
                if early_return {
                    result.push_str("if dx_return { break; }\n");
                }
            }
            Step::Jump { exits, condition } => {
                let jump = if *exits { "break" } else { "continue" };
                if let Some((condition, nonzero)) = condition {
                    writeln!(result, "if {} {{ {jump}; }}", test(i, *condition, *nonzero)).unwrap();
                } else {
                    writeln!(result, "{jump};").unwrap();
                }
                continue;
            }
            Step::Discard { condition, nonzero } => {
                writeln!(
                    result,
                    "if {} {{ {discard} }}",
                    test(i, *condition, *nonzero)
                )
                .unwrap();
                continue;
            }
            Step::Return(condition) => {
                if let Some((condition, nonzero)) = condition {
                    writeln!(
                        result,
                        "if {} {{ dx_return = true; break; }}",
                        test(i, *condition, *nonzero)
                    )
                    .unwrap();
                } else {
                    result.push_str("dx_return = true;\nbreak;\n");
                }
            }
            Step::Barrier { .. } => {
                let branches = shader
                    .program
                    .split_fences
                    .get(&i)
                    .map_or(&[][..], Vec::as_slice);
                // Every lane joins the memory fence and resumes its original branch.
                for _ in branches {
                    result.push_str("}\n");
                }
                emit_action(result, shader, i, step, registers);
                for &(branch, alternative) in branches.iter().rev() {
                    let invert = if alternative { "!" } else { "" };
                    writeln!(result, "if {invert}dx_fence_branch_{branch} {{").unwrap();
                }
            }
            _ => emit_action(result, shader, i, step, registers),
        }
    }
    if early_return {
        result.push_str("break;\n}\n");
    }
}

fn emit_action(result: &mut String, shader: &Shader, i: usize, step: &Step, registers: Registers) {
    let instruction = match step {
        Step::Write(instruction) => instruction,
        Step::SinCos {
            sine,
            cosine,
            source,
            saturate,
        } => {
            let angle = source_bits(*source, registers);
            writeln!(result, "let angle{i} = dx_float({angle});").unwrap();
            let outputs = [("sin", sine), ("cos", cosine)];
            let indices = outputs.map(|(name, target)| {
                target.and_then(|(register, _)| {
                    capture_destination(result, register, i, name, registers)
                })
            });
            for ((builtin, target), index) in outputs.into_iter().zip(&indices) {
                if let Some(target) = target {
                    let expression =
                        format!("dx_flush_denorm(bitcast<{BITS}>({builtin}(angle{i})))");
                    emit_write(
                        result,
                        *target,
                        registers,
                        expression,
                        *saturate,
                        format_args!("value{i}_{builtin}"),
                        index.as_deref(),
                    );
                }
            }
            return;
        }
        Step::IntegerPair {
            operation,
            destinations,
            sources,
        } => {
            let a = format!("dx_integer_a{i}");
            let b = format!("dx_integer_b{i}");
            let [lhs, rhs] = sources.map(|operand| source_bits(operand, registers));
            writeln!(result, "let {a} = {lhs};\nlet {b} = {rhs};").unwrap();
            let expressions = match operation {
                IntegerPair::Multiply { signed } => [
                    format!("dx_mul_high({a}, {b}, {signed})"),
                    format!("{a} * {b}"),
                ],
                IntegerPair::Divide => {
                    let safe = format!("dx_divisor{i}");
                    writeln!(result, "let {safe} = max({b}, {BITS}(1u));").unwrap();
                    ["/", "%"].map(|operator| {
                        format!(
                            "select({a} {operator} {safe}, {BITS}(0xffffffffu), {b} == {BITS}(0u))"
                        )
                    })
                }
                IntegerPair::AddWithCarry => [
                    format!("{a} + {b}"),
                    format!("select({BITS}(0u), {BITS}(1u), ({a} + {b}) < {a})"),
                ],
                IntegerPair::SubtractWithBorrow => [
                    format!("{a} - {b}"),
                    format!("select({BITS}(0u), {BITS}(1u), {a} < {b})"),
                ],
            };
            let indices = std::array::from_fn::<_, 2, _>(|slot| {
                destinations[slot].and_then(|(register, _)| {
                    capture_destination(result, register, i, &format!("_{slot}"), registers)
                })
            });
            for (slot, ((target, expression), index)) in destinations
                .iter()
                .zip(expressions)
                .zip(indices)
                .enumerate()
            {
                let Some(target) = target else { continue };
                emit_write(
                    result,
                    *target,
                    registers,
                    expression,
                    false,
                    format_args!("value{i}_{slot}"),
                    index.as_deref(),
                );
            }
            return;
        }
        Step::GeometryOutput { emit, cut, stream } => {
            if *emit {
                writeln!(result, "geom_count = geom_emit(geom_invocation, geom_count, {stream}u, geom_restart[{stream}], &geom_registers);").unwrap();
                result.push_str("if geom_count == geom_max_vertices { geom_finish(geom_invocation, geom_count); return; }\n");
                writeln!(result, "geom_restart[{stream}] = false;").unwrap();
            }
            if *cut {
                writeln!(result, "geom_restart[{stream}] = true;").unwrap();
            }
            return;
        }
        Step::Barrier {
            shared, storage, ..
        } => {
            // Graphics-stage fences run in a single physical lane. Fenced pre-raster
            // UAV textures and shared UAV buffers use atomic buffer access in this lane.
            if shader.stage != Stage::Compute {
                return;
            }
            if *shared {
                result.push_str("workgroupBarrier();\n");
            }
            if *storage {
                result.push_str("storageBarrier();\n");
                if shader.program.has_storage_textures() {
                    result.push_str("textureBarrier();\n");
                }
            }
            return;
        }
        Step::Counter {
            slot,
            increment,
            destination,
        } => {
            let function = if *increment {
                "cs_increment"
            } else {
                "cs_decrement"
            };
            if let Some(destination) = destination {
                let index = capture_destination(result, destination.0, i, "", registers);
                writeln!(result, "let counter_old{i} = {function}({slot}u);").unwrap();
                emit_write(
                    result,
                    *destination,
                    registers,
                    format!("{BITS}(counter_old{i})"),
                    false,
                    format_args!("value{i}"),
                    index.as_deref(),
                );
            } else {
                writeln!(result, "{function}({slot}u);").unwrap();
            }
            return;
        }
        Step::Feedback(write) => {
            feedback::emit(result, write, registers);
            return;
        }
        Step::Atomic(atomic) => {
            let expression = compute::evaluate_atomic(result, atomic, i, registers);
            if let Some(destination) = atomic.destination {
                let index = capture_destination(result, destination.0, i, "", registers);
                writeln!(result, "let atomic_old{i} = {expression};").unwrap();
                emit_write(
                    result,
                    destination,
                    registers,
                    format!("{BITS}(atomic_old{i})"),
                    false,
                    format_args!("value{i}"),
                    index.as_deref(),
                );
            } else {
                writeln!(result, "{expression};").unwrap();
            }
            return;
        }
        Step::StoreTyped {
            slot,
            address,
            value,
        } => {
            let address = source_bits(*address, registers);
            let value = source_bits(*value, registers);
            writeln!(result, "cs_write_image{slot}({address}, {value});").unwrap();
            return;
        }
        Step::Store {
            storage,
            address,
            offset,
            value,
            mask,
        } => {
            let (address, offset) = compute::storage_address(registers, *address, *offset);
            let value = source_bits(*value, registers);
            writeln!(
                result,
                "cs_store{}({address}, {offset}, {value}, {}u);",
                compute::shader_storage_label(shader.stage, *storage),
                mask.count_ones()
            )
            .unwrap();
            return;
        }
        Step::If { .. }
        | Step::Else
        | Step::EndIf
        | Step::Loop { .. }
        | Step::EndLoop
        | Step::Switch(_)
        | Step::SwitchCases(_)
        | Step::EndSwitch
        | Step::Jump { .. }
        | Step::Return(_)
        | Step::Call { .. }
        | Step::Discard { .. } => unreachable!(),
    };
    let expr = evaluate(instruction, shader, i, registers);
    if let Some(minimum) = instruction.min_lod {
        let minimum = source_bits(minimum, registers);
        writeln!(result, "dx_sample_min_lod = bitcast<f32>({minimum}.x);").unwrap();
    }
    if instruction.feedback.is_some() {
        result.push_str("dx_access_unmapped = 0u;\n");
    }
    if instruction.destination == Register::Null {
        writeln!(result, "let value{i} = {expr};").unwrap();
    } else {
        let index = capture_destination(result, instruction.destination, i, "", registers);
        emit_write(
            result,
            (instruction.destination, instruction.mask),
            registers,
            expr,
            instruction.saturate,
            format_args!("value{i}"),
            index.as_deref(),
        );
    }
    if let Some(status) = instruction.feedback {
        emit_write(
            result,
            status,
            registers,
            "vec4<u32>(dx_access_unmapped)".to_string(),
            false,
            format_args!("status{i}"),
            None,
        );
    }
}

fn emit_unpack(result: &mut String, param: &Input, value: &str, mask: u8, source_mask: u8) {
    let is_vector = source_mask.count_ones() > 1;
    let reg = param.location;
    for (ordinal, i) in lanes(source_mask).enumerate() {
        if mask & (1 << i) == 0 {
            continue;
        }
        let field = if is_vector {
            format!("{value}.{}", lane(ordinal as u8))
        } else {
            value.into()
        };
        writeln!(result, "v{reg}.{} = bitcast<u32>({field});", lane(i)).unwrap();
    }
}

fn emit_registers(result: &mut String, shader: &Shader) {
    for (index, _) in shader
        .program
        .input_masks
        .iter()
        .enumerate()
        .filter(|(_, mask)| **mask != 0)
    {
        writeln!(result, "var v{index}: {BITS};").unwrap();
    }
    for (index, _) in shader
        .program
        .declared_outputs
        .iter()
        .enumerate()
        .filter(|(_, mask)| **mask != 0)
    {
        writeln!(result, "var o{index}: {BITS};").unwrap();
    }
    if shader.program.depth_output.is_some() {
        writeln!(result, "var o_depth: {BITS};").unwrap();
    }
    if shader.program.output_coverage {
        writeln!(result, "var o_coverage = {BITS}(0xffffffffu);").unwrap();
    }
    if shader.program.output_stencil_ref {
        writeln!(result, "var o_stencil_ref: {BITS};").unwrap();
    }
}

#[cfg(target_arch = "wasm32")]
fn demand_stage_is_resource_free(shader: &Shader) -> bool {
    shader.program.constants.is_empty() && demand_stage_uses_only_constants(shader)
}

#[cfg(target_arch = "wasm32")]
fn demand_stage_uses_only_constants(shader: &Shader) -> bool {
    !shader.uses_waves()
        && shader.program.storage.is_empty()
        && shader.program.storage_textures.is_empty()
        && shader.program.textures.is_empty()
        && shader.program.samplers.is_empty()
        && !shader.uses_texture_load()
}

#[cfg(target_arch = "wasm32")]
fn demand_stage_uses_read_only_resources(shader: &Shader) -> bool {
    !shader.uses_waves()
        && shader.program.storage_textures.is_empty()
        && shader
            .program
            .storage
            .iter()
            .all(|buffer| buffer.access == super::StorageAccess::ReadOnly)
}

#[cfg(target_arch = "wasm32")]
fn demand_vertex_has_only_ids(vertex: &Shader) -> bool {
    vertex.input.iter().all(|input| {
        matches!(
            input.system_value,
            SystemValue::VertexId | SystemValue::InstanceId
        ) || vertex.program.input_read[input.location as usize] & input.mask == 0
    })
}

#[cfg(target_arch = "wasm32")]
fn emit_demand_vertex_body(result: &mut String, vertex: &Shader) {
    emit_registers(result, vertex);
    for input in &vertex.input {
        let read = vertex.program.input_read[input.location as usize] & input.mask;
        if read == 0 {
            continue;
        }
        let name = match input.system_value {
            SystemValue::VertexId => "vertex_id",
            SystemValue::InstanceId => "instance_id",
            _ => unreachable!(),
        };
        emit_unpack(result, input, name, read, input.mask);
    }
    emit_program(result, vertex);
}

fn vertex_binding(input: &Input) -> String {
    match input.system_value {
        SystemValue::Arbitrary => format!("@location({})", input.location),
        SystemValue::VertexId => "@builtin(vertex_index)".into(),
        SystemValue::InstanceId => "@builtin(instance_index)".into(),
        _ => unreachable!(),
    }
}

fn emit_vertex(result: &mut String, shader: &Shader, position: &Input, varyings: &[Varying<'_>]) {
    let uses_vertex_id = shader
        .input
        .iter()
        .any(|input| input.system_value == SystemValue::VertexId);
    if uses_vertex_id {
        result.push_str(
            "@group(3) @binding(0) var<storage, read> dx_ia_indices: array<u32>;\n\
             @group(3) @binding(1) var<uniform> dx_ia_index_bounds: vec4u;\n",
        );
        result.push_str(include_str!("../../graphics/ia_index.wgsl"));
    }
    for remapped in [false, true]
        .into_iter()
        .take(if uses_vertex_id { 2 } else { 1 })
    {
        let name = if remapped {
            "vertex_remapped"
        } else {
            "vertex_main"
        };
        write!(result, "@vertex fn {name}(").unwrap();
        for (index, input) in shader.input.iter().enumerate() {
            write!(
                result,
                "{} a{index}: {},",
                vertex_binding(input),
                ty(input, input.mask)
            )
            .unwrap();
        }
        write!(result, ") -> LinkedVaryings {{ return dx_run_vertex(").unwrap();
        for (index, input) in shader.input.iter().enumerate() {
            if index != 0 {
                result.push(',');
            }
            match input.system_value {
                SystemValue::VertexId if remapped => {
                    write!(result, "dx_ia_index(a{index}, dx_ia_index_bounds)").unwrap();
                }
                SystemValue::VertexId => write!(result, "a{index} - dx_draw_offsets.x").unwrap(),
                SystemValue::InstanceId => write!(result, "a{index} - dx_draw_offsets.y").unwrap(),
                _ => write!(result, "a{index}").unwrap(),
            }
        }
        result.push_str("); }\n");
    }
    result.push_str("fn dx_run_vertex(");
    for (index, input) in shader.input.iter().enumerate() {
        write!(result, "a{index}: {},", ty(input, input.mask)).unwrap();
    }
    writeln!(result, ") -> LinkedVaryings {{").unwrap();
    emit_registers(result, shader);
    for (index, input) in shader.input.iter().enumerate() {
        let read = shader.program.input_read[input.location as usize] & input.mask;
        emit_unpack(result, input, &format!("a{index}"), read, input.mask);
    }
    emit_program(result, shader);
    writeln!(result, "var out: LinkedVaryings;").unwrap();
    writeln!(
        result,
        "out.position = bitcast<{FLOAT}>(o{});",
        position.location
    )
    .unwrap();
    for (index, varying) in varyings.iter().enumerate() {
        let pack: String = lanes(varying.mask).map(lane).collect();
        writeln!(
            result,
            "out.a{index} = bitcast<{}>(o{}.{pack});",
            ty(varying.input, varying.mask),
            varying.input.location
        )
        .unwrap();
    }
    writeln!(result, "return out;\n}}").unwrap();
}

fn emit_pixel(result: &mut String, shader: &Shader, varyings: &[Varying<'_>], pull_varyings: bool) {
    let targets = shader
        .target_components()
        .into_iter()
        .enumerate()
        .filter_map(|(slot, component)| {
            let ty = match component? {
                ComponentType::Float => FLOAT,
                ComponentType::Uint => "vec4<u32>",
                ComponentType::Sint => "vec4<i32>",
            };
            Some((slot, ty))
        });
    let depth = shader.program.depth_output.is_some();
    let coverage = shader.program.output_coverage;
    let outputs = depth || coverage || targets.clone().next().is_some();
    if outputs {
        result.push_str("struct PixelOutputs {\n");
        for (slot, ty) in targets.clone() {
            writeln!(result, "@location({slot}) color{slot}: {ty},").unwrap();
        }
        if depth {
            result.push_str("@builtin(frag_depth) depth: f32,\n");
        }
        if coverage {
            result.push_str("@builtin(sample_mask) coverage: u32,\n");
        }
        result.push_str("}\n");
    }
    let return_type = if outputs { " -> PixelOutputs" } else { "" };
    let mut builtin_params = String::new();
    let mut builtin_inputs = String::new();
    let mut builtin_args = String::new();
    if shader.uses_pixel_waves() || shader.program.pixel_quad_reads {
        result.insert_str(0, "enable subgroups;\n");
    }
    if shader.uses_pixel_waves() {
        if pixel_wave::wide_product(shader) {
            result.push_str(pixel_wave::WIDE_PRODUCT);
        }
        builtin_inputs.push_str(", @builtin(subgroup_invocation_id) dx_wave_lane: u32, @builtin(subgroup_size) dx_wave_size: u32");
        builtin_params.push_str(", dx_wave_lane: u32, dx_wave_size: u32");
        builtin_args.push_str(", dx_wave_lane, dx_wave_size");
    }
    for (system, builtin, ty) in [
        (SystemValue::FrontFace, "front_facing", "bool"),
        (SystemValue::SampleIndex, "sample_index", "u32"),
    ] {
        if (system == SystemValue::SampleIndex && shader.sample_frequency())
            || shader.input.iter().any(|param| {
                param.system_value == system
                    && shader.program.input_read[param.location as usize] & param.mask != 0
            })
        {
            write!(builtin_params, ", {builtin}: {ty}").unwrap();
            write!(builtin_inputs, ", @builtin({builtin}) {builtin}: {ty}").unwrap();
            write!(builtin_args, ", {builtin}").unwrap();
        }
    }
    if shader.program.input_coverage || shader.uses_pixel_waves() {
        result.push_str("override dx_input_sample_mask:u32 = 0xffffffffu;\n");
        builtin_params.push_str(", input_coverage: u32");
        builtin_inputs.push_str(", @builtin(sample_mask) raster_coverage: u32");
        builtin_args.push_str(", raster_coverage & dx_input_sample_mask");
    } else if shader.reads_inner_coverage() {
        builtin_params.push_str(", input_coverage: u32");
        builtin_args.push_str(", 0u");
    }
    writeln!(
        result,
        "fn dx_pixel_body(input: LinkedVaryings{builtin_params}){return_type} {{"
    )
    .unwrap();
    emit_registers(result, shader);
    for param in &shader.input {
        let read = shader
            .program
            .input_read
            .get(param.location as usize)
            .copied()
            .unwrap_or(0)
            & param.mask;
        match param.system_value {
            SystemValue::Position => emit_unpack(result, param, "input.position", read, 15),
            SystemValue::FrontFace => {
                emit_unpack(
                    result,
                    param,
                    "select(0u, 0xffffffffu, front_facing)",
                    read,
                    param.mask,
                );
            }
            SystemValue::SampleIndex => {
                emit_unpack(result, param, "sample_index", read, param.mask)
            }
            SystemValue::ViewportArrayIndex => emit_unpack(result, param, "0u", read, param.mask),
            SystemValue::PrimitiveId => emit_unpack(result, param, "0u", read, param.mask),
            _ => {}
        }
    }
    for (index, varying) in varyings.iter().enumerate() {
        let value = if pull_varyings {
            format!("dx_load_varying{index}(input)")
        } else {
            format!("input.a{index}")
        };
        emit_unpack(result, varying.input, &value, varying.mask, varying.mask);
    }
    emit_program(result, shader);
    if outputs {
        result.push_str("var out: PixelOutputs;\n");
        for (slot, ty) in targets.clone() {
            writeln!(result, "out.color{slot} = bitcast<{ty}>(o{slot});").unwrap();
        }
        if depth {
            result.push_str("out.depth = dx_depth_range(bitcast<f32>(o_depth.x));\n");
        }
        if coverage {
            result.push_str("out.coverage = o_coverage.x;\n");
        }
        result.push_str("return out;\n");
    }
    result.push_str("}\n");
    let return_value = if outputs { "return " } else { "" };
    writeln!(result, "@fragment fn pixel_main(input: LinkedVaryings{builtin_inputs}){return_type} {{ {return_value}dx_pixel_body(input{builtin_args}); }}").unwrap();

    result.push_str(include_str!("../../graphics/depth24.wgsl"));
    result.push_str(include_str!("wgsl/depth24.wgsl"));
    let depth_result = if depth {
        "PixelOutputs"
    } else {
        result.push_str("struct Depth24Outputs {\n");
        for (slot, ty) in targets.clone() {
            writeln!(result, "@location({slot}) color{slot}: {ty},").unwrap();
        }
        if coverage {
            result.push_str("@builtin(sample_mask) coverage: u32,\n");
        }
        result.push_str("@builtin(frag_depth) depth: f32,\n}\n");
        "Depth24Outputs"
    };
    writeln!(
        result,
        "@fragment fn pixel_depth24_main(input: LinkedVaryings{builtin_inputs}) -> {depth_result} {{"
    )
    .unwrap();
    result.push_str("var biased = input;\nbiased.position = dx_bias_position(input.position);\n");
    if depth {
        writeln!(
            result,
            "var out = dx_pixel_body(biased{builtin_args});\nout.depth = dx_depth24(out.depth);"
        )
        .unwrap();
    } else {
        writeln!(result, "var out: {depth_result};").unwrap();
        if outputs {
            writeln!(result, "let colors = dx_pixel_body(biased{builtin_args});").unwrap();
            for (slot, _) in targets {
                writeln!(result, "out.color{slot} = colors.color{slot};").unwrap();
            }
            if coverage {
                result.push_str("out.coverage = colors.coverage;\n");
            }
        } else {
            writeln!(result, "dx_pixel_body(biased{builtin_args});").unwrap();
        }
        result.push_str("out.depth = dx_depth24(dx_depth_range(biased.position.z));\n");
    }
    result.push_str("return out;\n}\n");
}

struct Varying<'a> {
    input: &'a Input,
    mask: u8,
    interpolation: &'static str,
}

fn link_varyings<'a>(vertex: &Shader, pixel: &'a Shader) -> Result<Vec<Varying<'a>>, ShaderError> {
    let mut varyings = Vec::new();
    for input in &pixel.input {
        if !matches!(
            input.system_value,
            SystemValue::Arbitrary
                | SystemValue::RenderTargetArrayIndex
                | SystemValue::ClipDistance
                | SystemValue::CullDistance
        ) {
            continue;
        }
        let index = input.location as usize;
        let mask = pixel.program.input_read[index] & input.mask;
        if mask == 0 {
            continue;
        }
        let output = vertex.output.iter().find(|output| {
            output.system_value == input.system_value
                && input.semantic.eq_ignore_ascii_case(&output.semantic)
                && input.semantic_index == output.semantic_index
        });
        if output.is_none() && input.system_value == SystemValue::RenderTargetArrayIndex {
            continue;
        }
        if output.is_none_or(|output| {
            output.location != input.location
                || output.component_type != input.component_type
                || mask & !output.mask != 0
                || mask & !vertex.program.written_outputs[output.location as usize] != 0
        }) {
            return Err(ShaderError::invalid(
                0,
                "DXBC stage link mismatched semantic, register, type or mask",
            ));
        }
        let mut modes = lanes(mask).map(|i| pixel.program.interpolation[index][usize::from(i)]);
        let mode = modes.next().unwrap();
        if modes.any(|value| value != mode)
            || mode != 1 && input.component_type != ComponentType::Float
        {
            return Err(ShaderError::unsupported(0, "DXBC varying interpolation"));
        }
        let interpolation = match mode {
            1 => " @interpolate(flat)",
            2 => "",
            3 => " @interpolate(perspective, centroid)",
            4 => " @interpolate(linear)",
            5 => " @interpolate(linear, centroid)",
            6 => " @interpolate(perspective, sample)",
            7 => " @interpolate(linear, sample)",
            _ => {
                return Err(ShaderError::unsupported(
                    0,
                    "DXBC varying interpolation mode",
                ));
            }
        };
        varyings.push(Varying {
            input,
            mask,
            interpolation,
        });
    }
    Ok(varyings)
}

fn emit_numeric_helpers(result: &mut String, shaders: &[&Shader]) {
    let mut typed_buffers = shaders
        .iter()
        .flat_map(|shader| &shader.program.storage)
        .filter(|usage| matches!(usage.kind, StorageKind::Typed { .. }));
    let packed_buffer_access = typed_buffers.clone().next().is_some();
    let packed_buffer_writes = typed_buffers.any(|usage| usage.access == StorageAccess::ReadWrite);
    if shaders
        .iter()
        .flat_map(|shader| &shader.program.instructions)
        .filter_map(Step::write)
        .any(|inst| matches!(inst.operation, Op::ResourceInfo(_)))
    {
        resource_info::emit_conversion(result);
    }
    if shaders
        .iter()
        .flat_map(|shader| &shader.program.instructions)
        .filter_map(Step::write)
        .any(|inst| {
            matches!(
                inst.operation,
                Op::BitExtract(_)
                    | Op::BitInsert
                    | Op::MaskedSad
                    | Op::FloatToHalf
                    | Op::HalfToFloat
            )
        })
        || packed_buffer_access
    {
        result.push_str(include_str!("wgsl/bit_conversions.wgsl"));
    }
    if packed_buffer_access {
        result.push_str(
            &include_str!("../../graphics/normalized_color.wgsl")
                .replace("normalized_color_ratio", "dx_buffer_normalized_ratio"),
        );
        result.push_str(include_str!("wgsl/buffer_texels.wgsl"));
    }
    if packed_buffer_writes {
        result.push_str(
            &include_str!("../../graphics/texel_encoding.wgsl")
                .replace("texel_", "dx_buffer_texel_"),
        );
        result.push_str(include_str!("wgsl/buffer_stores.wgsl"));
    }
    if shaders.iter().any(|shader| {
        shader
            .program
            .instructions
            .iter()
            .filter_map(Step::write)
            .any(|inst| matches!(inst.operation, Op::FToInt(_)))
    }) {
        result.push_str(
            "fn dx_float_to_int(bits: vec4<u32>, signed: bool) -> vec4<u32> {
            let zero = vec4<u32>(0u);
            let magnitude = bits & vec4<u32>(0x7fffffffu);
            let negative = (bits & vec4<u32>(0x80000000u)) != zero;
            let overflow = magnitude >= vec4<u32>(select(0x4f800000u, 0x4f000000u, signed));
            let safe = bitcast<vec4<f32>>(select(bits, zero, overflow));
            let nan = magnitude > vec4<u32>(0x7f800000u);
            if signed {
                let limit = select(vec4<u32>(0x7fffffffu), vec4<u32>(0x80000000u), negative);
                let value = bitcast<vec4<u32>>(vec4<i32>(safe));
                return select(select(value, limit, overflow), zero, nan);
            }
            let value = vec4<u32>(max(safe, vec4<f32>(0.0)));
            return select(select(value, vec4<u32>(0xffffffffu), overflow), zero, negative | nan);
        }\n",
        );
    }
    let wide_product = shaders
        .iter()
        .any(|shader| pixel_wave::wide_product(shader));
    if wide_product
        || shaders.iter().any(|shader| {
            shader.program.instructions.iter().any(|step| {
                matches!(
                    step,
                    Step::IntegerPair {
                        operation: IntegerPair::Multiply { .. },
                        destinations: [Some(_), _],
                        ..
                    }
                )
            })
        })
    {
        result.push_str(
            "fn dx_mul_high(a: vec4<u32>, b: vec4<u32>, signed: bool) -> vec4<u32> {
            let half_mask = vec4<u32>(65535u);
            let a_lo = a & half_mask;
            let b_lo = b & half_mask;
            let a_hi = a >> vec4<u32>(16u);
            let b_hi = b >> vec4<u32>(16u);
            let mid = a_hi * b_lo + ((a_lo * b_lo) >> vec4<u32>(16u));
            let carry = ((mid & half_mask) + a_lo * b_hi) >> vec4<u32>(16u);
            let high = a_hi * b_hi + (mid >> vec4<u32>(16u)) + carry;
            if signed {
                let sign = vec4<u32>(0x80000000u);
                let zero = vec4<u32>(0u);
                return high - select(zero, b, (a & sign) != zero) - select(zero, a, (b & sign) != zero);
            }
            return high;
        }\n",
        );
    }
    if shaders.iter().any(|shader| {
        shader
            .program
            .instructions
            .iter()
            .any(|i| i.saturates() || i.floating_alu())
    }) {
        result.push_str(
            "fn dx_flush_denorm(bits: vec4<u32>) -> vec4<u32> {
            let sign = vec4<u32>(0x80000000u);
            let zero = (bits & vec4<u32>(0x7f800000u)) == vec4<u32>(0u);
            return select(bits, bits & sign, zero);
        }
        fn dx_float(bits: vec4<u32>) -> vec4<f32> {
            return bitcast<vec4<f32>>(dx_flush_denorm(bits));
        }\n",
        );
    }
    if shaders
        .iter()
        .any(|shader| shader.program.instructions.iter().any(Step::saturates))
    {
        result.push_str("fn saturate(bits: vec4<u32>) -> vec4<u32> {
            let value = dx_float(bits);
            let nan = (bits & vec4<u32>(0x7fffffffu)) > vec4<u32>(0x7f800000u);
            return dx_flush_denorm(bitcast<vec4<u32>>(select(clamp(value, vec4<f32>(0.0), vec4<f32>(1.0)), vec4<f32>(0.0), nan)));
        }\n");
    }
    let uses_extrema = shaders.iter().any(|shader| {
        shader
            .program
            .instructions
            .iter()
            .filter_map(Step::write)
            .any(|inst| matches!(inst.operation, Op::Min | Op::Max))
    });
    let uses_float_comparison = shaders.iter().any(|shader| {
        shader
            .program
            .instructions
            .iter()
            .filter_map(Step::write)
            .any(|inst| matches!(inst.operation, Op::CompareFloat(_)))
    });
    if uses_extrema || uses_float_comparison {
        // Compare bits to avoid WGSL's finite-math assumptions. D3D compares denormals as signed zeros.
        result.push_str(
            "fn dx_float_key(bits: vec4<u32>) -> vec4<u32> {
            let sign = vec4<u32>(0x80000000u);
            let flushed = dx_flush_denorm(bits);
            return select(~flushed, flushed ^ sign, (flushed & sign) == vec4<u32>(0u));
        }
        fn dx_is_nan(bits: vec4<u32>) -> vec4<bool> {
            return (bits & vec4<u32>(0x7fffffffu)) > vec4<u32>(0x7f800000u);
        }\n",
        );
    }
    if uses_extrema {
        result.push_str(
            "fn dx_extremum(a: vec4<u32>, b: vec4<u32>, maximum: bool) -> vec4<u32> {
            let a_nan = dx_is_nan(a);
            let b_nan = dx_is_nan(b);
            let ak = dx_float_key(a);
            let bk = dx_float_key(b);
            let compare = select((bk < ak), (bk > ak), maximum);
            return select(select(select(a, b, compare), b, a_nan), a, b_nan);
        }\n",
        );
    }
    if uses_float_comparison {
        result.push_str(
            "fn dx_both_zero(a: vec4<u32>, b: vec4<u32>) -> vec4<bool> {
            return ((dx_flush_denorm(a) | dx_flush_denorm(b)) & vec4<u32>(0x7fffffffu)) == vec4<u32>(0u);
        }
        fn dx_equal(a: vec4<u32>, b: vec4<u32>) -> vec4<bool> {
            return !dx_is_nan(a) & !dx_is_nan(b) & ((a == b) | dx_both_zero(a, b));
        }
        fn dx_less(a: vec4<u32>, b: vec4<u32>) -> vec4<bool> {
            return !dx_is_nan(a) & !dx_is_nan(b) & !dx_both_zero(a, b) & (dx_float_key(a) < dx_float_key(b));
        }\n",
        );
    }
}

fn emit_shader_literals(result: &mut String, stage: Stage, bank: LiteralBank, values: &[[u32; 4]]) {
    if values.is_empty() {
        return;
    }
    let name = literal_buffer_name(stage, bank);
    // Tint limits a dynamically indexed value to 32 KiB. SM5 admits twice
    // that much literal data, including a relative access to the last vector.
    const PAGE: usize = 32768 / 16;
    for (i, rows) in values.chunks(PAGE).enumerate() {
        writeln!(result, "const {name}_{i} = array<{BITS}, {}>(", rows.len()).unwrap();
        for [x, y, z, w] in rows {
            writeln!(
                result,
                "{BITS}(0x{x:08x}u, 0x{y:08x}u, 0x{z:08x}u, 0x{w:08x}u),"
            )
            .unwrap();
        }
        result.push_str(");\n");
    }
    writeln!(result, "fn dx_read_{name}(index: u32) -> {BITS} {{").unwrap();
    for (i, rows) in values.chunks(PAGE).enumerate() {
        let base = i * PAGE;
        let end = base + rows.len();
        writeln!(
            result,
            "    if index < {end}u {{ return {name}_{i}[index - {base}u]; }}"
        )
        .unwrap();
    }
    writeln!(result, "    return {BITS}(0u);\n}}").unwrap();
}

fn emit_constants(result: &mut String, shader: &Shader) {
    for bank in LiteralBank::ALL {
        emit_shader_literals(
            result,
            shader.stage,
            bank,
            &shader.program.literal_buffers[bank.index()],
        );
    }
    let start = constant_binding_base(shader.stage);
    for cb in &shader.program.constants {
        let binding = start + cb.slot;
        let name = scoped_constant(shader.stage, cb.slot);
        let registers = cb.registers;
        writeln!(
            result,
            "@group(0) @binding({binding}) var<uniform> {name}: array<{BITS}, {registers}>;"
        )
        .unwrap();
        if shader.program.uniform_constant_slots
            || shader.program.dynamic_constants[cb.slot as usize]
        {
            writeln!(
                result,
                "fn dx_read_{name}(index: u32) -> {BITS} {{
                if index >= {registers}u {{ return {BITS}(0u); }}
                return {name}[index];
            }}"
            )
            .unwrap();
        }
    }
    if shader.program.uniform_constant_slots {
        let label = stage_prefix(shader.stage);
        writeln!(
            result,
            "fn dx_read_selected_cb_{label}(slot: u32, index: u32) -> {BITS} {{ switch slot {{"
        )
        .unwrap();
        for cb in &shader.program.constants {
            let name = scoped_constant(shader.stage, cb.slot);
            writeln!(
                result,
                "case {}u: {{ return dx_read_{name}(index); }}",
                cb.slot
            )
            .unwrap();
        }
        writeln!(result, "default: {{ return {BITS}(0u); }} }} }}").unwrap();
    }
}

fn constant_binding_base(stage: Stage) -> u32 {
    match stage {
        Stage::Pixel => 14,
        Stage::Geometry => super::GEOMETRY_CONSTANT_BINDING_BASE,
        Stage::Domain => super::DOMAIN_CONSTANT_BINDING_BASE,
        Stage::Hull(_) => super::tessellation::HULL_CONSTANT_BINDING_BASE,
        _ => 0,
    }
}

#[cfg(target_arch = "wasm32")]
pub(super) fn pack_compute_constants(
    mut source: String,
    stage: Stage,
    constants: &[super::ComputeConstantBuffer],
    mask: u32,
    packed_srvs: bool,
    paged: bool,
) -> String {
    let mut helpers = String::new();
    if !packed_srvs {
        compute::emit_read_only_arena(
            &mut helpers,
            0,
            super::CAPTURE_SRV_ARENA_BINDING,
            "cs_srv_arena",
            paged,
        );
    }
    let mut first_word = 0;
    for constant in constants
        .iter()
        .filter(|constant| mask & (1 << constant.slot) != 0)
    {
        let slot = constant.slot;
        let registers = constant.registers;
        let name = scoped_constant(stage, slot);
        let declaration = format!(
            "@group(0) @binding({slot}) var<uniform> {name}: array<{BITS}, {registers}>;\n"
        );
        source = source.replace(&declaration, "");
        let from = format!("{name}[");
        let to = format!("dx_packed_{name}(");
        while let Some(index) = source.rfind(&from) {
            let start = index + from.len();
            let mut depth = 1;
            let end = source[start..]
                .bytes()
                .position(|byte| {
                    depth += i32::from(byte == b'[') - i32::from(byte == b']');
                    depth == 0
                })
                .expect("generated constant buffer index");
            source.replace_range(start + end..start + end + 1, ")");
            source.replace_range(index..start, &to);
        }
        let words = ["at", "at + 1u", "at + 2u", "at + 3u"]
            .map(|index| {
                if paged {
                    format!("dx_arena_read(cs_srv_arena, {index})")
                } else {
                    format!("cs_srv_arena[{index}]")
                }
            })
            .join(", ");
        writeln!(
            helpers,
            "fn dx_packed_{name}(index: u32) -> {BITS} {{
    let at = {first_word}u + index * 4u;
    return {BITS}({words});
}}"
        )
        .unwrap();
        first_word += registers * 4;
    }
    source.push_str(&helpers);
    source
}

fn raster_module_source(pixel: &Shader) -> String {
    // Guest derivatives remain legal when dynamic control flow cannot be proven uniform.
    if pixel.program.pixel_needs_quad {
        String::from("diagnostic(off, derivative_uniformity);\n")
    } else {
        String::new()
    }
}

pub(super) fn link(
    vertex: &Shader,
    pixel: &Shader,
    draw_offsets: bool,
    uses_texture_load: bool,
) -> Result<(String, u32), ShaderError> {
    link_with_numeric_stages(
        vertex,
        pixel,
        draw_offsets,
        uses_texture_load,
        &[vertex, pixel],
    )
}

fn link_with_numeric_stages(
    vertex: &Shader,
    pixel: &Shader,
    draw_offsets: bool,
    uses_texture_load: bool,
    numeric_stages: &[&Shader],
) -> Result<(String, u32), ShaderError> {
    let mut positions = vertex
        .output
        .iter()
        .filter(|output| output.system_value == SystemValue::Position);
    let position = positions
        .next()
        .ok_or_else(|| ShaderError::invalid(0, "DXBC vertex shader must write SV_Position"))?;
    if positions.next().is_some()
        || vertex.program.written_outputs[position.location as usize] != 15
    {
        return Err(ShaderError::invalid(
            0,
            "DXBC vertex shader has invalid SV_Position",
        ));
    }
    let varyings = link_varyings(vertex, pixel)?;
    let mut result = raster_module_source(pixel);
    if draw_offsets {
        result.push_str("@group(1) @binding(0) var<uniform> dx_draw_offsets: vec4<u32>;\n");
    }
    for shader in [vertex, pixel] {
        emit_constants(&mut result, shader);
        compute::emit_raster_buffer_srvs(
            &mut result,
            shader,
            crate::shaders::dxbc::SAMPLED_RESOURCE_GROUP,
        );
    }
    compute::emit_storage_bindings(
        &mut result,
        pixel,
        crate::shaders::dxbc::SAMPLED_RESOURCE_GROUP,
    );
    textures::emit(&mut result, &[vertex, pixel], uses_texture_load);
    emit_numeric_helpers(&mut result, numeric_stages);
    result.push_str("struct LinkedVaryings {\n@builtin(position) position: vec4<f32>,\n");
    for (i, varying) in varyings.iter().enumerate() {
        writeln!(
            result,
            "@location({i}){} a{i}: {},",
            varying.interpolation,
            ty(varying.input, varying.mask)
        )
        .unwrap();
    }
    result.push_str("}\n");
    emit_vertex(&mut result, vertex, position, &varyings);
    emit_pixel(&mut result, pixel, &varyings, false);
    crate::shaders::dxbc::emit_pixel_storage_fallback(&mut result, pixel);
    Ok((result, varyings.len() as u32))
}
