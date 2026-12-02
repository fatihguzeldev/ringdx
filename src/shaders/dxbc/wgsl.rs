use super::{
    ComponentType, Input, SAMPLED_RESOURCE_GROUP, SamplerUse, Shader, ShaderError, Stage,
    SystemValue, TEXTURE_LOAD_DEFAULTS_BINDING, TextureDimension, TextureUse,
    tokens::{
        Compare, GeometryId, Modifier, Op, Register, RegisterIndex, RelativeIndex,
        RelativeRegister, Source, Step,
    },
};
use std::fmt::Write;

mod compute;
mod geometry;
mod vertex_capture;
pub(super) use vertex_capture::{
    INPUT as CAPTURE_INPUT, OUTPUT as CAPTURE_OUTPUT, emit_vertex_capture,
};

pub(super) use compute::emit_compute;
pub(super) use geometry::emit_geometry;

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

fn scoped_constant(stage: Stage, slot: u32) -> String {
    let stage = match stage {
        Stage::Vertex => "vs",
        Stage::Pixel => "ps",
        Stage::Compute => "cs",
        Stage::Geometry => "gs",
    };
    format!("cb_{stage}_{slot}")
}

fn relative_index(index: RelativeIndex) -> String {
    let component = lane(index.lane);
    let register = match index.register {
        RelativeRegister::Temp(register) => format!("r{register}.{component}"),
        RelativeRegister::IndexableTemp { bank, index } => format!("x{bank}[{index}].{component}"),
    };
    if index.base == 0 {
        register
    } else {
        format!("({register} + {}u)", index.base)
    }
}

fn register(reg: Register, stage: Stage) -> String {
    match reg {
        Register::Temp(n) => format!("r{n}"),
        Register::IndexableTemp {
            bank,
            index: RegisterIndex::Immediate(index),
        } => format!("x{bank}[{index}]"),
        Register::IndexableTemp {
            index: RegisterIndex::Relative(_),
            ..
        } => unreachable!(),
        Register::Input(n) => format!("v{n}"),
        Register::GeometryInput { vertex, register } => {
            format!("geom_input[geom_input_base + {vertex}u * geom_input_registers + {register}u]")
        }
        Register::GeometryId(id) => {
            let value = match id {
                GeometryId::Primitive => "geom_primitive",
                GeometryId::Instance => "geom_instance",
            };
            format!("{BITS}({value}, 0u, 0u, 0u)")
        }
        Register::Output(n) if stage == Stage::Geometry => format!("geom_registers[{n}]"),
        Register::Output(n) => format!("o{n}"),
        Register::OutputDepth => "o_depth".into(),
        Register::ConstantBuffer { slot, register } => {
            format!("{}[{register}]", scoped_constant(stage, slot))
        }
        Register::RelativeConstantBuffer { slot, index } => {
            let name = scoped_constant(stage, slot);
            format!("dx_read_{name}({})", relative_index(index))
        }
        Register::Immediate([x, y, z, w]) => {
            format!("vec4<u32>(0x{x:08x}u, 0x{y:08x}u, 0x{z:08x}u, 0x{w:08x}u)")
        }
        Register::ComputeInput(input) => compute::input_vector(input),
        Register::Sampler(_)
        | Register::Resource(_)
        | Register::Uav(_)
        | Register::Stream(_)
        | Register::Null => {
            unreachable!()
        }
    }
}

fn source_bits(src: Source, stage: Stage) -> String {
    let value = match src.register {
        Register::IndexableTemp {
            bank,
            index: RegisterIndex::Relative(index),
        } => {
            let index = relative_index(index);
            format!(
                "select({BITS}(0u), x{bank}[min({index}, x{bank}_count - 1u)], {index} < x{bank}_count)"
            )
        }
        register_value => register(register_value, stage),
    };
    let value = if src.swizzle == [0, 1, 2, 3] {
        value
    } else {
        let swizzle: String = src.swizzle.into_iter().map(lane).collect();
        format!("{value}.{swizzle}")
    };
    match src.modifier {
        Modifier::Identity => value,
        Modifier::Negate => format!("({value} ^ vec4<u32>(0x80000000u))"),
        Modifier::Absolute => format!("({value} & vec4<u32>(0x7fffffffu))"),
        Modifier::AbsoluteNegate => format!("({value} | vec4<u32>(0x80000000u))"),
    }
}

fn sampled_texture(source: &[Source], shader: &Shader) -> TextureUse {
    let Register::Resource(slot) = source[1].register else {
        unreachable!()
    };
    let index = shader
        .program
        .textures
        .binary_search_by_key(&slot, |texture| texture.slot)
        .unwrap();
    shader.program.textures[index]
}

fn coordinates(src: Source, stage: Stage, texture: TextureUse) -> String {
    let bits = source_bits(src, stage);
    let lanes = if texture.dimension == TextureDimension::D2 {
        "xy"
    } else {
        "xyz"
    };
    format!("bitcast<{FLOAT}>({bits}).{lanes}")
}

fn texture_type(component: ComponentType) -> (&'static str, &'static str) {
    match component {
        ComponentType::Float => ("f32", ""),
        ComponentType::Uint => ("u32", "_uint"),
        ComponentType::Sint => ("i32", "_sint"),
    }
}

fn evaluate(op: Op, source: &[Source], shader: &Shader, i: usize, mask: u8) -> String {
    let stage = shader.stage;
    if matches!(op, Op::LoadRaw | Op::LoadStructured) {
        return compute::storage_load(shader, source, mask);
    }
    if matches!(op, Op::Load) || op.samples() {
        let texture = sampled_texture(source, shader);
        let binding = texture.binding();
        let swizzle: String = source[1].swizzle.into_iter().map(lane).collect();
        if matches!(op, Op::Load) {
            let bits = source_bits(source[0], stage);
            let lanes = if texture.dimension == TextureDimension::D2 {
                "xy"
            } else {
                "xyz"
            };
            let stage = usize::from(stage == Stage::Pixel);
            let word = lane((texture.slot / u32::BITS) as u8);
            let bit = texture.slot % u32::BITS;
            let (scalar, suffix) = texture_type(texture.component);
            let fallback = format!("{scalar}((dx_load_alpha[{stage}].{word} >> {bit}u) & 1u)");
            return format!(
                "bitcast<{BITS}>(dx_load_{lanes}{suffix}(dx_tex{binding}, {bits}, {fallback}).{swizzle})"
            );
        }
        let Register::Sampler(sampler) = source[2].register else {
            unreachable!()
        };
        let sampler = SamplerUse {
            stage: stage.graphics().unwrap(),
            slot: sampler,
        }
        .binding();
        let access = match op {
            Op::Sample => {
                let uv = coordinates(source[0], stage, texture);
                format!("textureSample(dx_tex{binding}, dx_samp{sampler}, {uv})")
            }
            Op::SampleBias => {
                let uv = coordinates(source[0], stage, texture);
                let bias = source_bits(source[3], stage);
                format!(
                    "textureSampleBias(dx_tex{binding}, dx_samp{sampler}, {uv}, bitcast<{FLOAT}>({bias}).x)"
                )
            }
            Op::SampleWithHoistedGradient => {
                format!("textureSampleGrad(dx_tex{binding}, dx_samp{sampler}, uv{i}, dx{i}, dy{i})")
            }
            _ => unreachable!(),
        };
        return format!("bitcast<{BITS}>({access}.{swizzle})");
    }
    let [a, b, c] = std::array::from_fn(|i| {
        source
            .get(i)
            .map(|&src| source_bits(src, stage))
            .unwrap_or_default()
    });
    match op {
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
        Op::IAdd => return format!("{a} + {b}"),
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
        Op::IToF => return format!("bitcast<{BITS}>({FLOAT}(bitcast<vec4<i32>>({a})))"),
        Op::UToF => return format!("bitcast<{BITS}>({FLOAT}({a}))"),
        _ => {}
    }
    let fp = |value: String| format!("dx_float({value})");
    let (a, b, c) = (fp(a), fp(b), fp(c));
    let value = match op {
        Op::Add => format!("{a} + {b}"),
        Op::Div => format!("{a} / {b}"),
        Op::Dot(count) => {
            let suffix = &[".xy", ".xyz", ""][usize::from(count - 2)];
            format!("{FLOAT}(dot({a}{suffix}, {b}{suffix}))")
        }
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
) -> Option<String> {
    if let Register::IndexableTemp {
        index: RegisterIndex::Relative(index),
        ..
    } = register
    {
        let name = format!("dx_write_index{i}{suffix}");
        writeln!(result, "let {name} = {};", relative_index(index)).unwrap();
        Some(name)
    } else {
        None
    }
}

fn emit_write(
    result: &mut String,
    (destination, mask): (Register, u8),
    stage: Stage,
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
        let Register::IndexableTemp { bank, .. } = destination else {
            unreachable!()
        };
        writeln!(
            result,
            "let {local} = {expression};
if {index} < x{bank}_count {{"
        )
        .unwrap();
        format!("x{bank}[{index}]")
    } else {
        register(destination, stage)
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
    for temp in 0..shader.program.temporaries {
        writeln!(result, "var r{temp}: {BITS};").unwrap();
    }
    for array in &shader.program.temp_arrays {
        let bank = array.bank;
        let registers = array.registers;
        writeln!(result, "var x{bank}: array<{BITS}, {registers}>;").unwrap();
        writeln!(result, "let x{bank}_count = {registers}u;").unwrap();
    }
    // Inputs and statically addressed constants can be differentiated before a varying branch.
    for (i, step) in shader.program.instructions.iter().enumerate() {
        if let Some(inst) = step.write()
            && matches!(inst.operation, Op::SampleWithHoistedGradient)
        {
            let texture = sampled_texture(&inst.sources, shader);
            let uv = coordinates(inst.sources[0], shader.stage, texture);
            writeln!(result, "let uv{i} = {uv};").unwrap();
            writeln!(result, "let dx{i} = dpdx(uv{i});").unwrap();
            writeln!(result, "let dy{i} = dpdy(uv{i});").unwrap();
        }
    }
    let test = |condition, nonzero| {
        let bits = source_bits(condition, shader.stage);
        let sign = if nonzero { "!=" } else { "==" };
        format!("{bits}.x {sign} 0u")
    };
    for (i, step) in shader.program.instructions.iter().enumerate() {
        let instruction = match step {
            Step::Write(instruction) => instruction,
            Step::SinCos {
                sine,
                cosine,
                source,
                saturate,
            } => {
                let angle = source_bits(*source, shader.stage);
                writeln!(result, "let angle{i} = dx_float({angle});").unwrap();
                let outputs = [("sin", sine), ("cos", cosine)];
                let indices = outputs.map(|(name, target)| {
                    target.and_then(|(register, _)| capture_destination(result, register, i, name))
                });
                for ((builtin, target), index) in outputs.into_iter().zip(&indices) {
                    if let Some(target) = target {
                        let expression =
                            format!("dx_flush_denorm(bitcast<{BITS}>({builtin}(angle{i})))");
                        emit_write(
                            result,
                            *target,
                            shader.stage,
                            expression,
                            *saturate,
                            format_args!("value{i}_{builtin}"),
                            index.as_deref(),
                        );
                    }
                }
                continue;
            }
            Step::IntegerMultiply {
                high,
                low,
                sources,
                signed,
            } => {
                let a = source_bits(sources[0], shader.stage);
                let b = source_bits(sources[1], shader.stage);
                writeln!(result, "let dx_mul_a{i} = {a};\nlet dx_mul_b{i} = {b};").unwrap();
                let high_index =
                    high.and_then(|(register, _)| capture_destination(result, register, i, "_hi"));
                let low_index =
                    low.and_then(|(register, _)| capture_destination(result, register, i, "_lo"));
                if let Some(target) = high {
                    let expression = format!("dx_mul_high(dx_mul_a{i}, dx_mul_b{i}, {signed})");
                    emit_write(
                        result,
                        *target,
                        shader.stage,
                        expression,
                        false,
                        format_args!("value{i}_hi"),
                        high_index.as_deref(),
                    );
                }
                if let Some(target) = low {
                    let expression = format!("dx_mul_a{i} * dx_mul_b{i}");
                    emit_write(
                        result,
                        *target,
                        shader.stage,
                        expression,
                        false,
                        format_args!("value{i}_lo"),
                        low_index.as_deref(),
                    );
                }
                continue;
            }
            Step::If { condition, nonzero } => {
                writeln!(result, "if {} {{", test(*condition, *nonzero)).unwrap();
                continue;
            }
            Step::Else => {
                result.push_str("} else {\n");
                continue;
            }
            Step::EndIf | Step::EndLoop => {
                result.push_str("}\n");
                continue;
            }
            Step::Loop => {
                result.push_str("loop {\n");
                continue;
            }
            Step::LoopJump {
                exit_loop,
                condition,
            } => {
                let jump = if *exit_loop { "break" } else { "continue" };
                if let Some((condition, nonzero)) = condition {
                    writeln!(result, "if {} {{ {jump}; }}", test(*condition, *nonzero)).unwrap();
                } else {
                    writeln!(result, "{jump};").unwrap();
                }
                continue;
            }
            Step::Discard { condition, nonzero } => {
                writeln!(result, "if {} {{ discard; }}", test(*condition, *nonzero)).unwrap();
                continue;
            }
            Step::GeometryOutput { emit, cut, stream } => {
                if *emit {
                    writeln!(result, "geom_count = geom_emit(geom_invocation, geom_count, {stream}u, geom_restart[{stream}], &geom_registers);").unwrap();
                    writeln!(result, "geom_restart[{stream}] = false;").unwrap();
                }
                if *cut {
                    writeln!(result, "geom_restart[{stream}] = true;").unwrap();
                }
                continue;
            }
            Step::Barrier { shared, storage } => {
                if *shared {
                    result.push_str("workgroupBarrier();\n");
                }
                if *storage {
                    result.push_str("storageBarrier();\n");
                }
                continue;
            }
            Step::Store {
                storage,
                address,
                offset,
                value,
                mask,
            } => {
                let (address, offset) = compute::storage_address(*address, *offset);
                let value = source_bits(*value, shader.stage);
                writeln!(
                    result,
                    "cs_store{}({address}, {offset}, {value}, {}u);",
                    storage.binding(),
                    mask.count_ones()
                )
                .unwrap();
                continue;
            }
        };
        let expr = evaluate(
            instruction.operation,
            &instruction.sources[..instruction.source_count],
            shader,
            i,
            instruction.mask,
        );
        let index = capture_destination(result, instruction.destination, i, "");
        emit_write(
            result,
            (instruction.destination, instruction.mask),
            shader.stage,
            expr,
            instruction.saturate,
            format_args!("value{i}"),
            index.as_deref(),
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
    if shader.program.declared_depth {
        writeln!(result, "var o_depth: {BITS};").unwrap();
    }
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
    write!(result, "@vertex fn vertex_main(").unwrap();
    for (index, input) in shader.input.iter().enumerate() {
        write!(
            result,
            "{} a{index}: {},",
            vertex_binding(input),
            ty(input, input.mask)
        )
        .unwrap();
    }
    writeln!(result, ") -> LinkedVaryings {{").unwrap();
    emit_registers(result, shader);
    for (index, input) in shader.input.iter().enumerate() {
        let read = shader.program.input_read[input.location as usize] & input.mask;
        let argument = match input.system_value {
            SystemValue::VertexId => format!("(a{index} - dx_draw_offsets.x)"),
            SystemValue::InstanceId => format!("(a{index} - dx_draw_offsets.y)"),
            _ => format!("a{index}"),
        };
        emit_unpack(result, input, &argument, read, input.mask);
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

fn emit_pixel(result: &mut String, shader: &Shader, varyings: &[Varying<'_>]) {
    let targets = shader
        .program
        .declared_outputs
        .iter()
        .enumerate()
        .filter(|&(_, &mask)| mask != 0);
    let depth = shader.program.declared_depth;
    let outputs = depth || targets.clone().next().is_some();
    if outputs {
        result.push_str("struct PixelOutputs {\n");
        for (slot, _) in targets.clone() {
            writeln!(result, "@location({slot}) color{slot}: {FLOAT},").unwrap();
        }
        if depth {
            result.push_str("@builtin(frag_depth) depth: f32,\n");
        }
        result.push_str("}\n");
    }
    let return_type = if outputs { " -> PixelOutputs" } else { "" };
    writeln!(
        result,
        "fn dx_pixel_body(input: LinkedVaryings){return_type} {{"
    )
    .unwrap();
    emit_registers(result, shader);
    for param in shader
        .input
        .iter()
        .filter(|param| param.system_value == SystemValue::Position)
    {
        let read = shader.program.input_read[param.location as usize] & param.mask;
        emit_unpack(result, param, "input.position", read, 15);
    }
    for (index, varying) in varyings.iter().enumerate() {
        emit_unpack(
            result,
            varying.input,
            &format!("input.a{index}"),
            varying.mask,
            varying.mask,
        );
    }
    emit_program(result, shader);
    if outputs {
        result.push_str("var out: PixelOutputs;\n");
        for (slot, _) in targets {
            writeln!(result, "out.color{slot} = bitcast<{FLOAT}>(o{slot});").unwrap();
        }
        if depth {
            result.push_str("out.depth = bitcast<f32>(o_depth.x);\n");
        }
        result.push_str("return out;\n");
    }
    result.push_str("}\n");
    let return_value = if outputs { "return " } else { "" };
    writeln!(result, "@fragment fn pixel_main(input: LinkedVaryings){return_type} {{ {return_value}dx_pixel_body(input); }}").unwrap();

    result.push_str(include_str!("../../graphics/depth24.wgsl"));
    result.push_str(include_str!("wgsl/depth24.wgsl"));
    let depth_result = if depth {
        "PixelOutputs"
    } else {
        result.push_str("struct Depth24Outputs {\n");
        for (slot, _) in shader
            .program
            .declared_outputs
            .iter()
            .enumerate()
            .filter(|&(_, &mask)| mask != 0)
        {
            writeln!(result, "@location({slot}) color{slot}: {FLOAT},").unwrap();
        }
        result.push_str("@builtin(frag_depth) depth: f32,\n}\n");
        "Depth24Outputs"
    };
    writeln!(
        result,
        "@fragment fn pixel_depth24_main(input: LinkedVaryings) -> {depth_result} {{"
    )
    .unwrap();
    result.push_str("var biased = input;\nbiased.position = dx_bias_position(input.position);\n");
    if depth {
        result.push_str("var out = dx_pixel_body(biased);\nout.depth = dx_depth24(out.depth);\n");
    } else {
        writeln!(result, "var out: {depth_result};").unwrap();
        if outputs {
            result.push_str("let colors = dx_pixel_body(biased);\n");
            for (slot, _) in shader
                .program
                .declared_outputs
                .iter()
                .enumerate()
                .filter(|&(_, &mask)| mask != 0)
            {
                writeln!(result, "out.color{slot} = colors.color{slot};").unwrap();
            }
        } else {
            result.push_str("dx_pixel_body(biased);\n");
        }
        result.push_str("out.depth = dx_depth24(biased.position.z);\n");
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
        let index = input.location as usize;
        let mask = pixel.program.input_read[index] & input.mask;
        if mask == 0 || input.system_value != SystemValue::Arbitrary {
            continue;
        }
        let output = vertex.output.iter().find(|output| {
            output.system_value == SystemValue::Arbitrary
                && input.semantic.eq_ignore_ascii_case(&output.semantic)
                && input.semantic_index == output.semantic_index
        });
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
    if shaders.iter().any(|shader| {
        shader
            .program
            .instructions
            .iter()
            .any(|step| matches!(step, Step::IntegerMultiply { high: Some(_), .. }))
    }) {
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

fn emit_constants(result: &mut String, shader: &Shader) {
    let start = match shader.stage {
        Stage::Pixel => 14,
        Stage::Geometry => super::GEOMETRY_CONSTANT_BINDING_BASE,
        _ => 0,
    };
    for cb in &shader.program.constants {
        let binding = start + cb.slot;
        let name = scoped_constant(shader.stage, cb.slot);
        let registers = cb.registers;
        writeln!(
            result,
            "@group(0) @binding({binding}) var<uniform> {name}: array<{BITS}, {registers}>;"
        )
        .unwrap();
        if shader.program.dynamic_constants[cb.slot as usize] {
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
}

pub(super) fn link(
    vertex: &Shader,
    pixel: &Shader,
    draw_offsets: bool,
    uses_texture_load: bool,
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
    let mut result = String::new();
    if draw_offsets {
        result.push_str("@group(1) @binding(0) var<uniform> dx_draw_offsets: vec4<u32>;\n");
    }
    for shader in [vertex, pixel] {
        emit_constants(&mut result, shader);
        for texture in &shader.program.textures {
            let binding = texture.binding();
            let (scalar, _) = texture_type(texture.component);
            let texture_type = match texture.dimension {
                TextureDimension::D2 => "texture_2d",
                TextureDimension::D3 => "texture_3d",
                TextureDimension::Cube => "texture_cube",
            };
            writeln!(result, "@group({SAMPLED_RESOURCE_GROUP}) @binding({binding}) var dx_tex{binding}: {texture_type}<{scalar}>;").unwrap();
        }
        for sampler in &shader.program.samplers {
            let binding = sampler.binding();
            writeln!(result, "@group({SAMPLED_RESOURCE_GROUP}) @binding({binding}) var dx_samp{binding}: sampler;").unwrap();
        }
    }
    if uses_texture_load {
        writeln!(result, "@group({SAMPLED_RESOURCE_GROUP}) @binding({TEXTURE_LOAD_DEFAULTS_BINDING}) var<uniform> dx_load_alpha: array<{BITS}, 2>;").unwrap();
        for (dimension, count, lanes) in [
            (TextureDimension::D2, 2, "xy"),
            (TextureDimension::D3, 3, "xyz"),
        ] {
            for component in [
                ComponentType::Float,
                ComponentType::Uint,
                ComponentType::Sint,
            ] {
                if [vertex, pixel].iter().any(|shader| {
                    shader.program.textures.iter().any(|texture| {
                        texture.dimension == dimension && texture.component == component
                    })
                }) {
                    // D3D clears present channels and keeps format defaults for missing channels.
                    let (scalar, suffix) = texture_type(component);
                    let vector = format!("vec4<{scalar}>");
                    writeln!(result, "fn dx_load_{lanes}{suffix}(tex: texture_{count}d<{scalar}>, address: {BITS}, fallback_alpha: {scalar}) -> {vector} {{
                    let fallback = {vector}(0, 0, 0, fallback_alpha);
                    if address.w >= textureNumLevels(tex) {{ return fallback; }}
                    if any(address.{lanes} >= textureDimensions(tex, address.w)) {{ return fallback; }}
                    return textureLoad(tex, vec{count}<i32>(address.{lanes}), i32(address.w));
                }}").unwrap();
                }
            }
        }
    }
    emit_numeric_helpers(&mut result, &[vertex, pixel]);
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
    emit_pixel(&mut result, pixel, &varyings);
    Ok((result, varyings.len() as u32))
}
