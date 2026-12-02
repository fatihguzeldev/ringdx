use super::{BITS, FLOAT, Registers, lane, source_bits};
use crate::shaders::dxbc::{
    ComponentType, SAMPLED_RESOURCE_GROUP, SamplerUse, Shader, Stage,
    TEXTURE_LOAD_DEFAULTS_BINDING, TextureDimension, TextureUse, texture_load_vectors,
    tokens::{Instruction, Op, Register, Source, Step},
};
use std::{collections::HashSet, fmt::Write};

use TextureDimension::{Cube, CubeArray, D1, D1Array, D2, D2Array, D2Ms, D2MsArray, D3};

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

fn binding_type(texture: TextureUse) -> &'static str {
    match texture.dimension {
        D1 | D2 => "texture_2d",
        D1Array | D2Array | D2MsArray => "texture_2d_array",
        D2Ms if texture.uses_array_samples() => "texture_2d_array",
        D2Ms => "texture_multisampled_2d",
        D3 => "texture_3d",
        Cube => "texture_cube",
        CubeArray => "texture_cube_array",
    }
}

fn texture_type(component: ComponentType) -> (&'static str, &'static str) {
    match component {
        ComponentType::Float => ("f32", ""),
        ComponentType::Uint => ("u32", "_uint"),
        ComponentType::Sint => ("i32", "_sint"),
    }
}

fn coordinates(bits: &str, dimension: TextureDimension, row: &str) -> String {
    let floats = format!("bitcast<{FLOAT}>({bits})");
    match dimension {
        D1 | D1Array => format!("vec2<f32>({floats}.x, {row})"),
        D2 | D2Array | D2Ms | D2MsArray => format!("{floats}.xy"),
        D3 | Cube | CubeArray => format!("{floats}.xyz"),
    }
}

fn layer(bits: &str, texture: TextureUse) -> String {
    let lane = match texture.dimension {
        D1Array => 'y',
        D2Array => 'z',
        CubeArray => 'w',
        _ => return String::new(),
    };
    let binding = texture.binding();
    format!(
        ", clamp(i32(round(bitcast<{FLOAT}>({bits}).{lane})), 0, i32(textureNumLayers(dx_tex{binding})) - 1)"
    )
}

fn load_helper_name(texture: TextureUse) -> &'static str {
    match texture.dimension {
        D1 => "x",
        D1Array => "x_array",
        D2 => "xy",
        D2Array => "xy_array",
        D2Ms if texture.uses_array_samples() => "xy_ms8",
        D2Ms => "xy_ms",
        D2MsArray => "xy_ms_array",
        D3 => "xyz",
        Cube | CubeArray => unreachable!(),
    }
}

fn spatial_offset(dimension: TextureDimension, [x, y, z]: [i8; 3]) -> [i8; 3] {
    match dimension {
        D1 | D1Array => [x, 0, 0],
        D2 | D2Array | D2Ms | D2MsArray => [x, y, 0],
        D3 => [x, y, z],
        Cube | CubeArray => unreachable!(),
    }
}

fn offset_argument(dimension: TextureDimension, offset: Option<[i8; 3]>) -> String {
    offset.map_or_else(String::new, |offset| {
        let [x, y, z] = spatial_offset(dimension, offset);
        if dimension == D3 {
            format!(", vec3<i32>({x}, {y}, {z})")
        } else {
            format!(", vec2<i32>({x}, {y})")
        }
    })
}

fn emit_implicit_sample(result: &mut String, shader: &Shader, inst: &Instruction, i: usize) {
    let texture = sampled_texture(&inst.sources, shader);
    let binding = texture.binding();
    let Register::Sampler(slot) = inst.sources[2].register else {
        unreachable!()
    };
    let sampler = SamplerUse {
        stage: shader.stage.resources(),
        slot,
    }
    .binding();
    let dims = if matches!(texture.dimension, D3 | Cube | CubeArray) {
        3
    } else {
        2
    };
    let (layer, index) = if matches!(texture.dimension, D1Array | D2Array | CubeArray) {
        (", layer: i32", ", layer")
    } else {
        ("", "")
    };
    let offset = offset_argument(texture.dimension, inst.texture_offset);
    let args = format!("dx_tex{binding}, dx_samp{sampler}, uv{index}");
    let bias = format!("dx_sampler_bias{sampler}");
    let (operand, plain, special) = if matches!(inst.operation, Op::SampleBias) {
        (
            ", bias: f32",
            format!("textureSampleBias({args}, bias{offset})"),
            // The two D3D bias terms add independently. WGSL textureSampleBias would clamp
            // their sum a second time, so scale the explicit gradients instead.
            format!("textureSampleGrad({args}, dpdx(uv) * scale, dpdy(uv) * scale{offset})"),
        )
    } else {
        (
            "",
            format!("textureSample({args}{offset})"),
            format!("textureSampleBias({args}, {bias}{offset})"),
        )
    };
    writeln!(
        result,
        "fn dx_sample_{binding}_{i}(uv: vec{dims}<f32>{layer}{operand}) -> vec4<f32> {{
        if {bias} == 0.0 {{ return {plain}; }}"
    )
    .unwrap();
    if matches!(inst.operation, Op::SampleBias) {
        writeln!(
            result,
            "let scale = exp2({bias} + clamp(bias, -16.0, 15.99));"
        )
        .unwrap();
    }
    writeln!(result, "return {special}; }}").unwrap();
}

pub(super) fn evaluate(
    inst: &Instruction,
    shader: &Shader,
    i: usize,
    registers: Registers,
) -> String {
    let op = inst.operation;
    let source = &inst.sources;
    let texture = sampled_texture(source, shader);
    let binding = texture.binding();
    let swizzle: String = source[1].swizzle.into_iter().map(lane).collect();
    let mut bits = source_bits(source[0], registers);
    if op.loads_texture() {
        if let Some(offset) = inst.texture_offset {
            let [x, y, z] = spatial_offset(texture.dimension, offset).map(|value| value as u32);
            bits = format!("dx_offset_address({bits}, {BITS}({x}u, {y}u, {z}u, 0u))");
        }
        let stage = usize::from(shader.stage == Stage::Pixel);
        let word = lane((texture.slot / u32::BITS) as u8);
        let bit = texture.slot % u32::BITS;
        let (scalar, suffix) = texture_type(texture.component);
        let fallback = format!("{scalar}((dx_load_alpha[{stage}].{word} >> {bit}u) & 1u)");
        let name = load_helper_name(texture);
        let mut sample = String::new();
        if texture.dimension.is_multisampled() {
            write!(sample, ", {}.x", source_bits(source[2], registers)).unwrap();
        }
        if texture.dimension == D2MsArray {
            let metadata = stage + 2;
            write!(
                sample,
                ", select(8u, 4u, ((dx_load_alpha[{metadata}].{word} >> {bit}u) & 1u) != 0u)"
            )
            .unwrap();
        }
        return format!(
            "bitcast<{BITS}>(dx_load_{name}{suffix}(dx_tex{binding}, {bits}, {fallback}{sample}).{swizzle})"
        );
    }
    let Register::Sampler(slot) = source[2].register else {
        unreachable!()
    };
    let sampler = SamplerUse {
        stage: shader.stage.resources(),
        slot,
    }
    .binding();
    let layer = layer(&bits, texture);
    let offset = offset_argument(texture.dimension, inst.texture_offset);
    let sampler_bias = format!("dx_sampler_bias{sampler}");
    let uv = coordinates(&bits, texture.dimension, "0.5");
    let access = match op {
        Op::Sample | Op::SampleBias | Op::SampleWithHoistedGradient if registers.lane.is_some() => {
            let gradient = |lane| {
                coordinates(
                    &format!("bitcast<{BITS}>(dx_quad_values[{lane}] - dx_quad_values[0])"),
                    texture.dimension,
                    "0.0",
                )
            };
            let (dx, dy) = (gradient(1), gradient(2));
            let bias = if matches!(op, Op::SampleBias) {
                let detail = source_bits(source[3], registers);
                format!("{sampler_bias} + clamp(bitcast<{FLOAT}>({detail}).x, -16.0, 15.99)")
            } else {
                sampler_bias
            };
            format!(
                "textureSampleGrad(dx_tex{binding}, dx_samp{sampler}, {uv}{layer}, {dx} * exp2({bias}), {dy} * exp2({bias}){offset})"
            )
        }
        Op::Sample => format!("dx_sample_{binding}_{i}({uv}{layer})"),
        Op::SampleBias => {
            let detail = source_bits(source[3], registers);
            format!("dx_sample_{binding}_{i}({uv}{layer}, bitcast<{FLOAT}>({detail}).x)")
        }
        Op::SampleLevel => {
            let detail = source_bits(source[3], registers);
            format!(
                "textureSampleLevel(dx_tex{binding}, dx_samp{sampler}, {uv}{layer}, bitcast<{FLOAT}>({detail}).x + {sampler_bias}{offset})"
            )
        }
        Op::SampleGradient => {
            let [dx, dy] = [source[3], source[4]].map(|gradient| {
                coordinates(&source_bits(gradient, registers), texture.dimension, "0.0")
            });
            format!(
                "textureSampleGrad(dx_tex{binding}, dx_samp{sampler}, {uv}{layer}, {dx} * exp2({sampler_bias}), {dy} * exp2({sampler_bias}){offset})"
            )
        }
        Op::SampleWithHoistedGradient => format!(
            "textureSampleGrad(dx_tex{binding}, dx_samp{sampler}, uv{i}{layer}, dx{i} * exp2({sampler_bias}), dy{i} * exp2({sampler_bias}){offset})"
        ),
        _ => unreachable!(),
    };
    format!("bitcast<{BITS}>({access}.{swizzle})")
}

pub(super) fn hoist_gradient(result: &mut String, shader: &Shader, inst: &Instruction, i: usize) {
    let texture = sampled_texture(&inst.sources, shader);
    let bits = source_bits(inst.sources[0], shader.stage);
    let uv = coordinates(&bits, texture.dimension, "0.5");
    writeln!(result, "let uv{i} = {uv};").unwrap();
    writeln!(result, "let dx{i} = dpdx(uv{i});").unwrap();
    writeln!(result, "let dy{i} = dpdy(uv{i});").unwrap();
}

pub(super) fn emit(result: &mut String, shaders: &[&Shader], uses_texture_load: bool) {
    emit_group(result, shaders, uses_texture_load, SAMPLED_RESOURCE_GROUP);
}

pub(super) fn emit_group(
    result: &mut String,
    shaders: &[&Shader],
    uses_texture_load: bool,
    group: u32,
) {
    let mut textures = HashSet::new();
    let mut samplers = HashSet::new();
    for shader in shaders {
        for texture in &shader.program.textures {
            let binding = texture.binding();
            if !textures.insert(binding) {
                continue;
            }
            let (scalar, _) = texture_type(texture.component);
            let ty = binding_type(*texture);
            writeln!(
                result,
                "@group({group}) @binding({binding}) var dx_tex{binding}: {ty}<{scalar}>;"
            )
            .unwrap();
        }
        for sampler in &shader.program.samplers {
            let binding = sampler.binding();
            if !samplers.insert(binding) {
                continue;
            }
            writeln!(
                result,
                "@group({group}) @binding({binding}) var dx_samp{binding}: sampler;\nconst dx_sampler_bias{binding} = 0.0f;"
            )
            .unwrap();
        }
        // Only the native fragment needs implicit derivatives. Software quads share this
        // module emitter and lower the same instructions using their captured gradients.
        for (i, inst) in shader
            .program
            .instructions
            .iter()
            .enumerate()
            .filter_map(|(i, step)| step.write().map(|inst| (i, inst)))
        {
            if matches!(inst.operation, Op::Sample | Op::SampleBias) {
                emit_implicit_sample(result, shader, inst, i);
            }
        }
    }
    if !uses_texture_load {
        return;
    }
    let vectors = texture_load_vectors(
        shaders
            .iter()
            .flat_map(|shader| shader.program.textures.iter().copied()),
    );
    writeln!(result, "@group({group}) @binding({TEXTURE_LOAD_DEFAULTS_BINDING}) var<uniform> dx_load_alpha: array<{BITS}, {vectors}>;").unwrap();
    super::resource_info::emit(
        result,
        shaders
            .iter()
            .flat_map(|shader| shader.program.textures.iter().copied()),
    );
    let mut helpers = HashSet::new();
    let mut offsets = false;
    for shader in shaders {
        for instruction in shader.program.instructions.iter().filter_map(Step::write) {
            if instruction.operation.loads_texture() {
                offsets |= instruction.texture_offset.is_some();
                let texture = sampled_texture(&instruction.sources, shader);
                if helpers.insert((
                    texture.dimension,
                    texture.component,
                    texture.uses_array_samples(),
                )) {
                    emit_load(result, texture);
                }
            }
        }
    }
    if offsets {
        writeln!(result, "fn dx_offset_address(address: {BITS}, delta: {BITS}) -> {BITS} {{ return address + delta; }}").unwrap();
    }
}

fn emit_load(result: &mut String, texture: TextureUse) {
    let dimension = texture.dimension;
    let name = load_helper_name(texture);
    let binding = binding_type(texture);
    let (scalar, suffix) = texture_type(texture.component);
    let (check, coords, layer) = match dimension {
        D1 => (
            "address.x >= dimensions.x",
            "vec2<i32>(i32(address.x), 0)",
            "",
        ),
        D1Array => (
            "address.x >= dimensions.x || address.y >= textureNumLayers(tex)",
            "vec2<i32>(i32(address.x), 0)",
            ", i32(address.y)",
        ),
        D2 => (
            "any(address.xy >= textureDimensions(tex, address.w))",
            "vec2<i32>(address.xy)",
            "",
        ),
        D2Array => (
            "any(address.xy >= dimensions) || address.z >= textureNumLayers(tex)",
            "vec2<i32>(address.xy)",
            ", i32(address.z)",
        ),
        D2Ms if texture.uses_array_samples() => (
            "any(address.xy >= textureDimensions(tex, 0)) || sample >= textureNumLayers(tex)",
            "vec2<i32>(address.xy)",
            "",
        ),
        D2Ms => (
            "any(address.xy >= textureDimensions(tex)) || sample >= textureNumSamples(tex)",
            "vec2<i32>(address.xy)",
            "",
        ),
        D2MsArray => (
            "any(address.xy >= textureDimensions(tex, 0)) || sample >= samples || address.z >= textureNumLayers(tex) / samples",
            "vec2<i32>(address.xy)",
            "",
        ),
        D3 => (
            "any(address.xyz >= textureDimensions(tex, address.w))",
            "vec3<i32>(address.xyz)",
            "",
        ),
        Cube | CubeArray => unreachable!(),
    };
    let (sample, level, level_check) = if dimension == D2MsArray {
        (
            ", sample: u32, samples: u32",
            "i32(address.z * samples + sample), 0",
            "",
        )
    } else if texture.uses_array_samples() {
        (", sample: u32", "i32(sample), 0", "")
    } else if dimension == D2Ms {
        (", sample: u32", "i32(sample)", "")
    } else {
        (
            "",
            "i32(address.w)",
            "if address.w >= textureNumLevels(tex) { return fallback; }",
        )
    };
    let dimensions = if matches!(dimension, D1 | D1Array | D2Array) {
        "let dimensions = textureDimensions(tex, address.w);"
    } else {
        ""
    };
    let vector = format!("vec4<{scalar}>");
    writeln!(result, "fn dx_load_{name}{suffix}(tex: {binding}<{scalar}>, address: {BITS}, fallback_alpha: {scalar}{sample}) -> {vector} {{
    let fallback = {vector}(0, 0, 0, fallback_alpha);
    {level_check}
    {dimensions}
    if {check} {{ return fallback; }}
    return textureLoad(tex, {coords}{layer}, {level});
}}").unwrap();
}
