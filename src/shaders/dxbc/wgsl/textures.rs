use super::{BITS, FLOAT, Registers, lane, source_bits};
use crate::shaders::dxbc::{
    ComponentType, EXTENDED_SAMPLER_SOURCE_CLOSE, EXTENDED_SAMPLER_SOURCE_OPEN,
    SAMPLED_RESOURCE_GROUP, SamplerUse, Shader, TEXTURE_LOAD_DEFAULTS_BINDING,
    TEXTURE_MAPPING_OFFSET, TEXTURE_PRESENT_OFFSET, TEXTURE_VIEW_OFFSET, TextureDimension,
    TextureUse, texture_metadata_vectors,
    tokens::{Instruction, Op, Register, Source, Step},
};
use std::{
    collections::{HashMap, HashSet},
    fmt::Write,
};

pub(super) mod atlas;
mod gather;
mod lod;
mod sample_query;

#[cfg(target_arch = "wasm32")]
pub(crate) use atlas::enable_compressed_atlas_banks;
#[cfg(target_arch = "wasm32")]
pub(crate) use atlas::{enable_sampled_atlas_source, enable_sampled_atlas_source_for};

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
        Cube | CubeArray if texture.addressed_cube => "texture_2d_array",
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

fn view_word(texture: TextureUse) -> String {
    let slot = texture.stage.sampled_metadata_lane() * TextureUse::SLOTS + texture.slot as usize;
    let row = TEXTURE_VIEW_OFFSET + slot / 4;
    let channel = lane((slot % 4) as u8);
    format!("dx_load_alpha[{row}].{channel}")
}

pub(super) fn sample_stride(texture: TextureUse) -> String {
    debug_assert!(texture.dimension.is_multisampled());
    // Keep array addressing defined even for an unbound (zero) SRV.
    format!("max(1u, {})", view_word(texture))
}

fn resource_min_lod(texture: TextureUse) -> String {
    if texture.dimension.is_multisampled() {
        return "0.0".into();
    }
    format!("bitcast<f32>({})", view_word(texture))
}

fn indexed_selector(texture: TextureUse, shader: &Shader, registers: Registers) -> Option<String> {
    texture.indexed.then(|| {
        // The linker places the selector before the coordinate and result,
        // followed by the optional three sampler state registers.
        let distance = if shader.program.indexed_samplers == 0 {
            3
        } else {
            6
        };
        let temp = Register::Temp(shader.program.temporaries as u32 - distance);
        super::register(temp, registers)
    })
}

pub(super) fn indexed_layer(
    texture: TextureUse,
    shader: &Shader,
    registers: Registers,
) -> Option<String> {
    let selector = indexed_selector(texture, shader, registers)?;
    // The selector is one-based. Null descriptors use the first safe layer
    // before their result is masked. Cube headers are indexed per face.
    let layer = format!("(max({selector}.x & {}u, 1u) - 1u)", TextureUse::LAYER_MASK);
    Some(if texture.dimension == CubeArray {
        format!("{layer} * 6u")
    } else {
        layer
    })
}

fn view_parameters(texture: TextureUse) -> (&'static str, String) {
    if texture.indexed {
        (", row_minimum: f32, view_layer: u32", "row_minimum".into())
    } else {
        ("", resource_min_lod(texture))
    }
}

fn component_mapping(texture: TextureUse, shader: &Shader, registers: Registers) -> String {
    if let Some(selector) = indexed_selector(texture, shader, registers) {
        return format!("(({selector}.x >> {}u) ^ 0x1688u)", TextureUse::LAYER_BITS);
    }
    if !texture.mapped_components {
        return "0x1688u".to_owned();
    }
    let slot = texture.stage.sampled_metadata_lane() * TextureUse::SLOTS + texture.slot as usize;
    let row = TEXTURE_MAPPING_OFFSET + slot / 8;
    let channel = lane(((slot / 2) % 4) as u8);
    let shift = (slot % 2) * 16;
    format!("(((dx_load_alpha[{row}].{channel} >> {shift}u) & 0xffffu) ^ 0x1688u)")
}

fn mapped(
    texture: TextureUse,
    access: &str,
    swizzle: &str,
    shader: &Shader,
    registers: Registers,
) -> String {
    if !texture.mapped_components {
        return format!("bitcast<{BITS}>({access}).{swizzle}");
    }
    let one = if texture.component == ComponentType::Float {
        1f32.to_bits()
    } else {
        1
    };
    let mapping = component_mapping(texture, shader, registers);
    format!("dx_texture_components(bitcast<{BITS}>({access}), {mapping}, {one}u).{swizzle}")
}

fn fallback_alpha(texture: TextureUse) -> String {
    let stage = texture.stage.sampled_metadata_lane();
    let word = lane((texture.slot / u32::BITS) as u8);
    let bit = texture.slot % u32::BITS;
    format!("((dx_load_alpha[{stage}].{word} >> {bit}u) & 1u)")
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
    format!(", dx_sample_layer{binding}(bitcast<{FLOAT}>({bits}).{lane})")
}

fn load_helper_name(texture: TextureUse) -> &'static str {
    match texture.dimension {
        D1 => "x",
        D1Array => "x_array",
        D2 => "xy",
        D2Array => "xy_array",
        D2Ms if texture.uses_array_samples() => "xy_ms_planes",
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

fn sample_name(texture: u32, sampler: u32, offset: Option<[i8; 3]>, clamp: bool) -> String {
    let [x, y, z] = offset
        .unwrap_or([0; 3])
        .map(|value| u32::from((value + 8) as u8));
    let variant = if clamp { "_clamp" } else { "" };
    format!(
        "dx_sample_{texture}_{sampler}_{}{variant}",
        x | (y << 4) | (z << 8)
    )
}

fn addressed_dimension(texture: TextureUse) -> Option<&'static str> {
    match texture.dimension {
        D1 => Some("1d"),
        D1Array => Some("1da"),
        D2 => Some("2d"),
        D2Array => Some("2da"),
        D3 => Some("3d"),
        Cube | CubeArray if texture.addressed_cube => Some("cube"),
        _ => None,
    }
}

fn emit_addressed_dimension(result: &mut String, tex: TextureUse, name: &str, virtualized: bool) {
    let (coords, dimensions, weight, taps, anisotropy) = match tex.dimension {
        D1 => (
            ".xy",
            "vec2<SIZE>(textureDimensions(tex, lod)), 1",
            "factor.x",
            2,
            "1u",
        ),
        D1Array => (
            ".xy, layer",
            "vec2<SIZE>(textureDimensions(tex, lod)), 1",
            "factor.x",
            2,
            "1u",
        ),
        D2 => (
            ".xy",
            "vec2<SIZE>(textureDimensions(tex, lod)), 1",
            "factor.x * factor.y",
            4,
            "(state.y >> 12u) & 31u",
        ),
        D2Array => (
            ".xy, layer",
            "vec2<SIZE>(textureDimensions(tex, lod)), 1",
            "factor.x * factor.y",
            4,
            "(state.y >> 12u) & 31u",
        ),
        D3 => (
            "",
            "textureDimensions(tex, lod)",
            "factor.x * factor.y * factor.z",
            8,
            "1u",
        ),
        Cube | CubeArray => (
            ".xy, layer",
            "vec2<SIZE>(textureDimensions(tex, lod)), 1",
            "factor.x * factor.y",
            4,
            "1u",
        ),
        _ => unreachable!(),
    };
    let tap = if tex.addressed_cube {
        if virtualized {
            "return dx_atlas_cube_tap(tex, raw.xy, size.xy, layer, lod, comparison, reduction);"
        } else {
            "return dx_cube_tap(tex, raw.xy, size.xy, layer, lod, comparison, reduction);"
        }
    } else {
        include_str!("sampler_texel_tap.wgsl")
    };
    let binding = if virtualized {
        "DxAtlasTexture".into()
    } else {
        format!("{}<f32>", binding_type(tex))
    };
    let source = include_str!("sampler_addressed_texture.wgsl")
        .replace("NAME", name)
        .replace("TYPE", &binding)
        .replace("TAP_BODY", tap)
        .replace(
            "POINT_TAP",
            if tex.addressed_cube {
                "clamp(base, vec3<i32>(0), size - vec3<i32>(1))"
            } else {
                "base"
            },
        )
        .replace("COORDS", coords)
        .replace(
            "DIMENSIONS_I32",
            &format!("vec3<i32>({dimensions})").replace("SIZE", "i32"),
        )
        .replace(
            "DIMENSIONS_F32",
            &format!("vec3<f32>({dimensions})").replace("SIZE", "f32"),
        )
        .replace("WEIGHT", weight)
        .replace("TAPS", &format!("{taps}u"))
        .replace("ANISOTROPY", anisotropy)
        .replace(
            "CHANNEL_MASK",
            match tex.dimension {
                D1 | D1Array => "vec3<u32>(7u, 0u, 0u)",
                D2 | D2Array | Cube | CubeArray => "vec3<u32>(7u, 7u, 0u)",
                _ => "vec3<u32>(7u)",
            },
        );
    let source = if virtualized {
        atlas::template(source, tex.dimension, "f32")
    } else {
        source
    };
    result.push_str(&source);
}

fn sampler_texture_settings(
    result: &mut String,
    texture: TextureUse,
    sampler: u32,
    helpers: &mut HashSet<String>,
    indexed_border: bool,
) -> String {
    let binding = texture.binding();
    let border = format!("dx_sampler_border_{binding}_{sampler}");
    if helpers.insert(border.clone()) {
        writeln!(
            result,
            "{EXTENDED_SAMPLER_SOURCE_OPEN}\nconst {border} = vec4<f32>(0.0);\nconst {border}_bound = true;\nconst {border}_unorm = 0u;"
        )
        .unwrap();
        if texture.indexed {
            writeln!(result, "const {border}_local = false;").unwrap();
        }
        writeln!(result, "{EXTENDED_SAMPLER_SOURCE_CLOSE}").unwrap();
    }
    if indexed_border && helpers.insert(format!("{border}_bounds")) {
        writeln!(
            result,
            "{EXTENDED_SAMPLER_SOURCE_OPEN}\nconst {border}_lo = vec4<f32>(0.0);\nconst {border}_hi = vec4<f32>(1.0);\n{EXTENDED_SAMPLER_SOURCE_CLOSE}"
        ).unwrap();
    }
    border
}

fn sampler_border(border: &str, indexed: bool, local: bool, tex: &str) -> String {
    let color = if indexed {
        format!("clamp(state_color, {border}_lo, {border}_hi)")
    } else {
        border.to_owned()
    };
    if local {
        let raw = if indexed { "state_color" } else { border };
        format!("dx_atlas_border({tex}, {border}_local, {raw}, {color})")
    } else {
        color
    }
}

fn comparison_bits(border: &str, local: bool, tex: &str) -> String {
    if local {
        format!("dx_atlas_unorm({tex}, {border}_local, {border}_unorm)")
    } else {
        format!("{border}_unorm")
    }
}

fn sampler_parameters(sampler: u32, indexed: bool) -> (String, String, &'static str) {
    if indexed {
        (
            "state_bias".to_owned(),
            "state".to_owned(),
            ", state: vec4<u32>, state_color: vec4<f32>, state_bias: f32",
        )
    } else {
        (
            format!("dx_sampler_bias{sampler}"),
            format!("dx_sampler_settings{sampler}"),
            "",
        )
    }
}

fn append_sampler_state(
    args: &mut String,
    shader: &Shader,
    indexed: bool,
    registers: Registers,
    texture: TextureUse,
) {
    if indexed {
        // The linker emits three loads immediately before this sample.
        // Use the current software lane when executing a fragment quad.
        let temp = |n| {
            super::register(
                Register::Temp(shader.program.temporaries as u32 - n),
                registers,
            )
        };
        write!(
            args,
            ", {}, bitcast<{FLOAT}>({}), bitcast<f32>({}.x)",
            temp(3),
            temp(2),
            temp(1)
        )
        .unwrap();
    }
    if let Some(selector) = indexed_selector(texture, shader, registers) {
        let layer = indexed_layer(texture, shader, registers).unwrap();
        write!(args, ", bitcast<f32>({selector}.z), {layer}").unwrap();
    }
}

fn emit_sample(
    result: &mut String,
    shader: &Shader,
    inst: &Instruction,
    quad: bool,
    helpers: &mut HashSet<String>,
    dimensions: &mut [HashSet<TextureDimension>; 2],
) {
    let texture = sampled_texture(&inst.sources, shader);
    let binding = texture.binding();
    let Register::Sampler(slot) = inst.sources[2].register else {
        unreachable!()
    };
    let sampler = SamplerUse::binding_for(shader.stage.resources(), slot);
    let name = sample_name(
        binding,
        sampler,
        inst.texture_offset,
        inst.min_lod.is_some(),
    );
    let comparison = inst.operation.comparison_sample();
    let kind = match (inst.operation, quad) {
        (Op::SampleCompare | Op::SampleCompareWithHoistedGradient, true) => "cmp_quad",
        (Op::SampleCompare, false) => "cmp",
        (Op::SampleCompareWithHoistedGradient, false) => "cmp_grad",
        (Op::SampleCompareLevelZero, false) => "cmp_lz",
        (_, true) => "quad",
        (Op::Sample, false) => "implicit",
        (Op::SampleBias, false) => "bias",
        (Op::SampleLevel, false) => "level",
        (Op::SampleWithHoistedGradient | Op::SampleGradient, false) => "grad",
        _ => unreachable!(),
    };
    let function = format!("{name}_{kind}");
    if !helpers.insert(function.clone()) {
        return;
    }
    let dims = if matches!(texture.dimension, D3 | Cube | CubeArray) {
        3
    } else {
        2
    };
    let (layer, index, slice) = if matches!(texture.dimension, D1Array | D2Array | CubeArray) {
        (", layer: i32", ", layer", "layer")
    } else {
        ("", "", "0")
    };
    let offset = offset_argument(texture.dimension, inst.texture_offset);
    let args = format!("dx_tex{binding}, dx_samp{sampler}, uv{index}");
    let indexed = shader.program.indexed_sampler(slot);
    let border = sampler_texture_settings(result, texture, sampler, helpers, indexed);
    let (sample_bias, settings, state) = sampler_parameters(sampler, indexed);
    let (view_param, minimum) = view_parameters(texture);
    let compare_args = if comparison {
        ", reference: f32, mapping: u32"
    } else {
        ""
    };
    let extra = match (inst.operation, quad) {
        (Op::SampleCompare | Op::SampleCompareWithHoistedGradient, true) => {
            ", dx: vecDIM<f32>, dy: vecDIM<f32>"
        }
        (_, true) => ", dx: vecDIM<f32>, dy: vecDIM<f32>, bias: f32",
        (Op::Sample | Op::SampleCompare | Op::SampleCompareLevelZero, false) => "",
        (Op::SampleBias, false) => ", bias: f32",
        (Op::SampleLevel, false) => ", lod: f32",
        _ => ", dx: vecDIM<f32>, dy: vecDIM<f32>",
    };
    let mut sources = [String::new(), String::new()];
    let mut definitions = [String::new(), String::new()];
    for (variant, ((result, definitions), dimensions)) in sources
        .iter_mut()
        .zip(&mut definitions)
        .zip(dimensions)
        .enumerate()
    {
        let virtualized = variant != 0;
        let mut texture = texture;
        texture.addressed_cube |= virtualized && matches!(texture.dimension, Cube | CubeArray);
        let addressed = addressed_dimension(texture).map(|dimension| {
            if virtualized {
                format!("{dimension}_atlas")
            } else {
                dimension.to_owned()
            }
        });
        let template_dimension = if texture.addressed_cube {
            Cube
        } else {
            texture.dimension
        };
        if let Some(dimension) = addressed.as_deref()
            && dimensions.insert(template_dimension)
        {
            writeln!(definitions, "{EXTENDED_SAMPLER_SOURCE_OPEN}").unwrap();
            emit_addressed_dimension(definitions, texture, dimension, virtualized);
            writeln!(definitions, "{EXTENDED_SAMPLER_SOURCE_CLOSE}").unwrap();
        }
        writeln!(
            result,
            "fn {function}(uv: vec{dims}<f32>{layer}{state}{view_param}{extra}{compare_args}) -> vec4<f32> {{",
            extra = extra.replace("DIM", &dims.to_string())
        )
        .unwrap();
        let implicit = !quad
            && matches!(
                inst.operation,
                Op::Sample | Op::SampleBias | Op::SampleCompare
            );
        let sample_clamp = inst.min_lod.is_some();
        // A per-row clamp may discard only some lanes of a derivative quad.
        let hoist = sample_clamp || indexed || texture.indexed;
        if implicit && hoist {
            writeln!(
                result,
                "{EXTENDED_SAMPLER_SOURCE_OPEN}
                let clamp_dx = dpdx(uv);
                let clamp_dy = dpdy(uv);
                {EXTENDED_SAMPLER_SOURCE_CLOSE}"
            )
            .unwrap();
        }
        let stage = texture.stage.sampled_metadata_lane() + TEXTURE_PRESENT_OFFSET;
        let word = lane((texture.slot / u32::BITS) as u8);
        let bit = texture.slot % u32::BITS;
        writeln!(
            result,
            "if ((dx_load_alpha[{stage}].{word} >> {bit}u) & 1u) == 0u {{ return vec4<f32>(0.0); }}"
        )
        .unwrap();
        if let Some(dimension) = addressed {
            let extend = |value| {
                if dims == 3 {
                    value
                } else {
                    format!("vec3<f32>({value}, 0.0)")
                }
            };
            let (uv, slice) = if texture.addressed_cube {
                (
                    "vec3<f32>(dx_cube_uv(projection), 0.0)".to_owned(),
                    format!("{slice} * 6 + i32(projection.face)"),
                )
            } else {
                (extend("uv".to_owned()), slice.to_owned())
            };
            let [x, y, z] = inst
                .texture_offset
                .map_or([0; 3], |offset| spatial_offset(texture.dimension, offset));
            let tex = atlas::view(texture, virtualized, "view_layer");
            let coords = format!("{tex}, {uv}, {slice}");
            let mut setting = settings.clone();
            if texture.addressed_cube {
                setting = format!(
                    "vec4<u32>({settings}.x, ({settings}.y & ~511u) | 219u, {settings}.z, {settings}.w)"
                );
            }
            let filter = if comparison {
                let bits = comparison_bits(&border, virtualized && texture.indexed, &tex);
                format!("DxSamplerComparison({settings}.x, reference, {bits}, mapping & 7u)")
            } else {
                "DX_ORDINARY_SAMPLE".to_owned()
            };
            let color = sampler_border(&border, indexed, virtualized && texture.indexed, &tex);
            let options =
                format!("minimum, vec3<i32>({x}, {y}, {z}), {setting}, {color}, {filter}");
            let minimum = if inst.min_lod.is_some() {
                format!("max({minimum}, dx_sample_min_lod)")
            } else {
                minimum.clone()
            };
            let fallback_alpha = fallback_alpha(texture);
            let levels = if virtualized {
                "dx_atlas_levels"
            } else {
                "textureNumLevels"
            };
            let empty_sampler = if inst.min_lod.is_some() {
                format!(" || (dx_sample_min_lod > 0.0 && minimum > bitcast<f32>({settings}.w))")
            } else {
                String::new()
            };
            let empty = format!(
                "if minimum > f32({levels}({tex}) - 1u){empty_sampler} {{ return dx_compare_sample(vec4<f32>(0.0, 0.0, 0.0, f32({fallback_alpha})), {filter}); }}"
            );
            let sample = if matches!(inst.operation, Op::SampleLevel | Op::SampleCompareLevelZero) {
                let detail = if comparison { "0.0" } else { "lod" };
                format!(
                    "dx_addressed_level_{dimension}({coords}, {detail} + {sample_bias}, {options})"
                )
            } else {
                let gradient = |value: &str| {
                    if texture.addressed_cube {
                        format!("dx_cube_gradient(projection, {value})")
                    } else {
                        extend(value.to_owned())
                    }
                };
                let (dx, dy) = match (implicit, hoist) {
                    (true, true) => ("clamp_dx", "clamp_dy"),
                    (true, false) => ("dpdx(uv)", "dpdy(uv)"),
                    (false, _) => ("dx", "dy"),
                };
                let (dx, dy) = (gradient(dx), gradient(dy));
                let bias = if comparison {
                    sample_bias.clone()
                } else if quad {
                    format!("{sample_bias} + bias")
                } else if matches!(inst.operation, Op::SampleBias) {
                    format!("{sample_bias} + clamp(bias, -16.0, 15.99)")
                } else {
                    sample_bias.clone()
                };
                format!("dx_addressed_grad_{dimension}({coords}, {dx}, {dy}, {bias}, {options})")
            };
            if comparison
                || texture.addressed_cube
                || virtualized
                || sample_clamp
                || indexed
                || slot as usize >= SamplerUse::SLOTS
            {
                let condition = if comparison {
                    format!("{border}_bound && {settings}.x != 0u")
                } else {
                    format!("{border}_bound")
                };
                let projection = if texture.addressed_cube {
                    "let projection = dx_cube_project(uv);"
                } else {
                    ""
                };
                writeln!(
                    result,
                    "{EXTENDED_SAMPLER_SOURCE_OPEN}
                let minimum = {minimum};
                if {condition} {{
                    {empty}
                    {projection}
                    return {sample};
                }}
            {EXTENDED_SAMPLER_SOURCE_CLOSE}
                return vec4<f32>(0.0);
            }}"
                )
                .unwrap();
                continue;
            }
            // Keep the native sample branch uniform. The shared view carries
            // the maximum clamp, while addressed sampling uses the selected row.
            let view_minimum = resource_min_lod(texture);
            writeln!(
                result,
                "{EXTENDED_SAMPLER_SOURCE_OPEN}
            let minimum = {minimum};
            if {view_minimum} > 0.0 || ({settings}.y & 0x80000000u) != 0u {{
                if !{border}_bound {{ return vec4<f32>(0.0); }}
                {empty}
                return {sample};
            }}
            {EXTENDED_SAMPLER_SOURCE_CLOSE}"
            )
            .unwrap();
        }
        if quad {
            writeln!(
                result,
                "let scale = exp2({sample_bias} + bias);
        return textureSampleGrad({args}, dx * scale, dy * scale{offset});"
            )
            .unwrap();
        } else {
            match inst.operation {
                Op::Sample => {
                    writeln!(
                        result,
                        "if {sample_bias} == 0.0 {{ return textureSample({args}{offset}); }}
            return textureSampleBias({args}, {sample_bias}{offset});"
                    )
                    .unwrap();
                }
                Op::SampleBias => {
                    // WGSL clamps a supplied bias, but Direct3D adds both independently.
                    writeln!(
                    result,
                    "if {sample_bias} == 0.0 {{ return textureSampleBias({args}, bias{offset}); }}
            let scale = exp2({sample_bias} + clamp(bias, -16.0, 15.99));
            return textureSampleGrad({args}, dpdx(uv) * scale, dpdy(uv) * scale{offset});"
                )
                    .unwrap();
                }
                Op::SampleLevel => {
                    writeln!(
                        result,
                        "return textureSampleLevel({args}, lod + {sample_bias}{offset});"
                    )
                    .unwrap();
                }
                _ => {
                    writeln!(
                        result,
                        "let scale = exp2({sample_bias});
            return textureSampleGrad({args}, dx * scale, dy * scale{offset});"
                    )
                    .unwrap();
                }
            }
        }
        writeln!(result, "}}").unwrap();
    }
    if definitions.iter().any(|source| !source.is_empty()) {
        atlas::shared_variants(result, |output, virtualized| {
            output.push_str(&definitions[usize::from(virtualized)]);
        });
    }
    atlas::texture_variants(result, binding, |output, virtualized| {
        output.push_str(&sources[usize::from(virtualized)])
    });
}
pub(super) fn evaluate(
    inst: &Instruction,
    shader: &Shader,
    i: usize,
    registers: Registers,
) -> String {
    if inst.operation.gathers() {
        return gather::evaluate(inst, shader, registers);
    }
    if inst.operation.lod_query() {
        return lod::evaluate(inst, shader, i, registers);
    }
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
        let (scalar, suffix) = texture_type(texture.component);
        let alpha = fallback_alpha(texture);
        let fallback = format!("{scalar}({alpha})");
        let minimum = if !texture.dimension.is_multisampled()
            && let Some(selector) = indexed_selector(texture, shader, registers)
        {
            format!("bitcast<f32>({selector}.z)")
        } else {
            resource_min_lod(texture)
        };
        let name = load_helper_name(texture);
        let mut sample = String::new();
        if texture.dimension.is_multisampled() {
            write!(sample, ", {}.x", source_bits(source[2], registers)).unwrap();
        }
        if texture.dimension == D2MsArray {
            write!(sample, ", {}", sample_stride(texture)).unwrap();
        }
        let mut call = String::new();
        let layer = indexed_layer(texture, shader, registers);
        atlas::texture_variants(&mut call, binding, |output, virtualized| {
            let mode = if virtualized { "atlas_" } else { "" };
            let tex = atlas::view(texture, virtualized, layer.as_deref().unwrap_or_default());
            write!(output, "dx_{mode}load_{name}{suffix}({tex}").unwrap();
        });
        let access = format!("{call}, {bits}, {fallback}, {minimum}{sample})");
        return mapped(texture, &access, &swizzle, shader, registers);
    }
    let Register::Sampler(slot) = source[2].register else {
        unreachable!()
    };
    let sampler = SamplerUse::binding_for(shader.stage.resources(), slot);
    let mut layer = layer(&bits, texture);
    append_sampler_state(
        &mut layer,
        shader,
        shader.program.indexed_sampler(slot),
        registers,
        texture,
    );
    let name = sample_name(
        binding,
        sampler,
        inst.texture_offset,
        inst.min_lod.is_some(),
    );
    let uv = coordinates(&bits, texture.dimension, "0.5");
    let compare = || {
        let reference = source_bits(source[3], registers);
        let mapping = component_mapping(texture, shader, registers);
        format!("bitcast<{FLOAT}>({reference}).x, {mapping}")
    };
    let access = match op {
        Op::Sample
        | Op::SampleBias
        | Op::SampleWithHoistedGradient
        | Op::SampleCompare
        | Op::SampleCompareWithHoistedGradient
            if registers.lane.is_some() =>
        {
            let gradient = |lane| {
                coordinates(
                    &format!("bitcast<{BITS}>(dx_quad_values[{lane}] - dx_quad_values[0])"),
                    texture.dimension,
                    "0.0",
                )
            };
            let (dx, dy) = (gradient(1), gradient(2));
            if op.comparison_sample() {
                format!("{name}_cmp_quad({uv}{layer}, {dx}, {dy}, {})", compare())
            } else {
                let bias = if matches!(op, Op::SampleBias) {
                    let detail = source_bits(source[3], registers);
                    format!("clamp(bitcast<{FLOAT}>({detail}).x, -16.0, 15.99)")
                } else {
                    "0.0".to_owned()
                };
                format!("{name}_quad({uv}{layer}, {dx}, {dy}, {bias})")
            }
        }
        Op::SampleCompare => format!("{name}_cmp({uv}{layer}, {})", compare()),
        Op::SampleCompareLevelZero => format!("{name}_cmp_lz({uv}{layer}, {})", compare()),
        Op::SampleCompareWithHoistedGradient => {
            format!("{name}_cmp_grad(uv{i}{layer}, dx{i}, dy{i}, {})", compare())
        }
        Op::Sample => format!("{name}_implicit({uv}{layer})"),
        Op::SampleBias => {
            let detail = source_bits(source[3], registers);
            format!("{name}_bias({uv}{layer}, bitcast<{FLOAT}>({detail}).x)")
        }
        Op::SampleLevel => {
            let detail = source_bits(source[3], registers);
            format!("{name}_level({uv}{layer}, bitcast<{FLOAT}>({detail}).x)")
        }
        Op::SampleGradient => {
            let [dx, dy] = [source[3], source[4]].map(|gradient| {
                coordinates(&source_bits(gradient, registers), texture.dimension, "0.0")
            });
            format!("{name}_grad({uv}{layer}, {dx}, {dy})")
        }
        Op::SampleWithHoistedGradient => format!("{name}_grad(uv{i}{layer}, dx{i}, dy{i})"),
        _ => unreachable!(),
    };
    if op.comparison_sample() {
        format!("bitcast<{BITS}>({access}.{swizzle})")
    } else {
        mapped(texture, &access, &swizzle, shader, registers)
    }
}

pub(super) use sample_query::evaluate as evaluate_sample_query;

pub(super) fn hoist_gradient(result: &mut String, shader: &Shader, inst: &Instruction, i: usize) {
    let texture = sampled_texture(&inst.sources, shader);
    let bits = source_bits(inst.sources[0], shader.stage);
    let uv = coordinates(&bits, texture.dimension, "0.5");
    writeln!(result, "let uv{i} = {uv};").unwrap();
    writeln!(result, "let dx{i} = dpdx(uv{i});").unwrap();
    writeln!(result, "let dy{i} = dpdy(uv{i});").unwrap();
}

fn sampled_binding(group: u32, binding: u32) -> u32 {
    if group == SAMPLED_RESOURCE_GROUP {
        crate::shaders::dxbc::native_sampled_binding(binding)
    } else {
        binding
    }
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
    let track_access = shaders
        .iter()
        .any(|shader| shader.program.uses_tiled_feedback);
    if track_access {
        result.push_str(super::super::TILED_FEEDBACK_DECLARATION);
        result.push('\n');
    }
    if shaders.iter().any(|shader| {
        shader
            .program
            .instructions
            .iter()
            .filter_map(Step::write)
            .any(|instruction| instruction.min_lod.is_some())
    }) {
        result.push_str("var<private> dx_sample_min_lod: f32;\n");
    }
    if shaders
        .iter()
        .any(|shader| !shader.program.samplers.is_empty())
    {
        // Feedback has no native sampler alternative, even before specialization.
        let feedback = shaders.iter().any(|shader| {
            shader
                .program
                .storage
                .iter()
                .any(|v| matches!(v.kind, super::StorageKind::Feedback { .. }))
        });
        if !feedback {
            writeln!(result, "{EXTENDED_SAMPLER_SOURCE_OPEN}").unwrap();
        }
        writeln!(result, "const dx_track_access: bool = {track_access};").unwrap();
        result.push_str(include_str!("sampler_addressing.wgsl"));
        result.push_str(include_str!("sampler_comparison.wgsl"));
        let native_cube = shaders.iter().any(|shader| {
            shader
                .program
                .textures
                .iter()
                .any(|texture| texture.addressed_cube)
                || shader
                    .program
                    .instructions
                    .iter()
                    .filter_map(Step::write)
                    .any(|inst| {
                        inst.operation.lod_query()
                            && matches!(
                                sampled_texture(&inst.sources, shader).dimension,
                                Cube | CubeArray
                            )
                    })
        });
        let atlas_cube = shaders.iter().any(|shader| {
            shader
                .program
                .textures
                .iter()
                .any(|texture| matches!(texture.dimension, Cube | CubeArray))
        });
        if native_cube || atlas_cube {
            let cube = include_str!("sampler_cube.wgsl");
            let (common, taps) = cube.split_once("fn dx_cube_edge_tap").unwrap();
            result.push_str(common);
            let taps = format!("fn dx_cube_edge_tap{taps}");
            atlas::shared_variants(result, |output, virtualized| {
                if virtualized {
                    output.push_str(&atlas::template(
                        taps.replace("texture_2d_array<f32>", "DxAtlasTexture")
                            .replace("dx_cube_edge_tap", "dx_atlas_cube_edge_tap")
                            .replace("dx_cube_tap", "dx_atlas_cube_tap"),
                        Cube,
                        "f32",
                    ));
                } else if native_cube {
                    output.push_str(&taps);
                }
            });
        }
        if shaders.iter().any(|shader| {
            shader
                .program
                .instructions
                .iter()
                .filter_map(Step::write)
                .any(|inst| inst.operation.gathers())
        }) {
            result.push_str(include_str!("sampler_gather.wgsl"));
        }
        if !feedback {
            writeln!(result, "{EXTENDED_SAMPLER_SOURCE_CLOSE}").unwrap();
        }
    }
    let mut textures = HashSet::new();
    let mut samplers = HashMap::new();
    let mut sample_helpers = HashSet::new();
    let mut mirror_dimensions = [HashSet::new(), HashSet::new()];
    let software_quads = group != SAMPLED_RESOURCE_GROUP;
    if shaders
        .iter()
        .any(|shader| !shader.program.textures.is_empty())
    {
        atlas::emit_header(result, group);
    }
    for shader in shaders {
        for texture in &shader.program.textures {
            let binding = texture.binding();
            if texture.feedback_only || !textures.insert(binding) {
                continue;
            }
            let (scalar, _) = texture_type(texture.component);
            let ty = binding_type(*texture);
            atlas::emit_binding(result, *texture, group, ty, scalar);
            if texture.dimension.is_multisampled() {
                sample_query::emit(result, *texture);
            }
        }
        for sampler in &shader.program.samplers {
            let binding = sampler.binding();
            // Hull phases share settings. A later phase may be the first
            // to require a native sampler after a metadata-only operation.
            let native = samplers.entry(binding).or_insert_with(|| {
                writeln!(
                    result,
                    "const dx_sampler_settings{binding} = vec4<u32>(0u);\nconst dx_sampler_bias{binding} = 0.0f;"
                )
                .unwrap();
                false
            });
            if sampler.native && !*native {
                *native = true;
                let physical = sampled_binding(group, binding);
                atlas::sampler_variant(result, |output| {
                    writeln!(
                        output,
                        "@group({group}) @binding({physical}) var dx_samp{binding}: sampler;"
                    )
                    .unwrap();
                });
            }
        }
        for inst in shader.program.instructions.iter().filter_map(Step::write) {
            if inst.operation.lod_query() {
                lod::emit(result, shader, inst, &mut sample_helpers);
                continue;
            }
            if inst.operation.gathers() {
                gather::emit(result, shader, inst, &mut sample_helpers);
                continue;
            }
            let implicit = matches!(
                inst.operation,
                Op::Sample
                    | Op::SampleBias
                    | Op::SampleWithHoistedGradient
                    | Op::SampleCompare
                    | Op::SampleCompareWithHoistedGradient
            );
            if !software_quads && implicit
                || matches!(
                    inst.operation,
                    Op::SampleLevel | Op::SampleGradient | Op::SampleCompareLevelZero
                )
            {
                emit_sample(
                    result,
                    shader,
                    inst,
                    false,
                    &mut sample_helpers,
                    &mut mirror_dimensions,
                );
            }
            if software_quads && implicit {
                emit_sample(
                    result,
                    shader,
                    inst,
                    true,
                    &mut sample_helpers,
                    &mut mirror_dimensions,
                );
            }
        }
    }
    if !uses_texture_load && textures.is_empty() {
        return;
    }
    let vectors = texture_metadata_vectors(shaders.iter().flat_map(|s| &s.program.textures));
    if vectors > TEXTURE_MAPPING_OFFSET {
        result.push_str(include_str!("textures/components.wgsl"));
    }
    writeln!(result, "@group({group}) @binding({TEXTURE_LOAD_DEFAULTS_BINDING}) var<uniform> dx_load_alpha: array<{BITS}, {vectors}>;").unwrap();
    if shaders.iter().any(|shader| {
        shader
            .program
            .instructions
            .iter()
            .filter_map(Step::write)
            .any(|instruction| matches!(instruction.operation, Op::SamplePosition))
    }) {
        result.push_str(include_str!("textures/sample_positions.wgsl"));
    }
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
                    atlas::shared_variants(result, |output, virtualized| {
                        if virtualized {
                            emit_atlas_load(output, texture);
                        } else {
                            emit_load(output, texture);
                        }
                    });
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
            "let levels = textureNumLevels(tex);
    if address.w >= levels || minimum > f32(levels - 1u) || f32(address.w) < floor(minimum) {
        return fallback;
    }",
        )
    };
    let dimensions = if matches!(dimension, D1 | D1Array | D2Array) {
        "let dimensions = textureDimensions(tex, address.w);"
    } else {
        ""
    };
    let vector = format!("vec4<{scalar}>");
    writeln!(result, "fn dx_load_{name}{suffix}(tex: {binding}<{scalar}>, address: {BITS}, fallback_alpha: {scalar}, minimum: f32{sample}) -> {vector} {{
    let fallback = {vector}(0, 0, 0, fallback_alpha);
    {level_check}
    {dimensions}
    if {check} {{ return fallback; }}
    return textureLoad(tex, {coords}{layer}, {level});
}}").unwrap();
}

fn emit_atlas_load(result: &mut String, texture: TextureUse) {
    let (scalar, suffix) = texture_type(texture.component);
    let name = load_helper_name(texture);
    let dimension = texture.dimension;
    let multisampled = dimension.is_multisampled();
    let sample_tail = match dimension {
        D2Ms => ", sample: u32",
        D2MsArray => ", sample: u32, samples: u32",
        _ => "",
    };
    let (mip, sample) = if multisampled {
        ("0u", "sample")
    } else {
        ("address.w", "0u")
    };
    let (position, layer, out_of_range) = match dimension {
        D1 => (
            "vec2<i32>(i32(address.x), 0)",
            "0u",
            "address.x >= extent.x",
        ),
        D1Array => (
            "vec2<i32>(i32(address.x), 0)",
            "address.y",
            "address.x >= extent.x || address.y >= dx_atlas_layers(tex)",
        ),
        D2 | D2Ms => (
            "vec2<i32>(address.xy)",
            "0u",
            "any(address.xy >= extent.xy)",
        ),
        D2Array | D2MsArray => (
            "vec2<i32>(address.xy)",
            "address.z",
            "any(address.xy >= extent.xy) || address.z >= dx_atlas_layers(tex)",
        ),
        D3 => (
            "vec2<i32>(address.xy)",
            "address.z",
            "any(address.xyz >= extent)",
        ),
        Cube | CubeArray => unreachable!(),
    };
    let mip_check = if multisampled {
        ""
    } else {
        "if minimum > f32(levels - 1u) || f32(mip) < floor(minimum) { return fallback; }"
    };
    writeln!(result, "fn dx_atlas_load_{name}{suffix}(tex: DxAtlasTexture, address: {BITS}, fallback_alpha: {scalar}, minimum: f32{sample_tail}) -> vec4<{scalar}> {{
    let fallback = vec4<{scalar}>(0, 0, 0, fallback_alpha);
    let levels = dx_atlas_levels(tex);
    let mip = {mip};
    if mip >= levels || {sample} >= dx_atlas_samples(tex) {{ return fallback; }}
    {mip_check}
    let extent = dx_atlas_dims(tex, mip);
    if {out_of_range} {{ return fallback; }}
    return bitcast<vec4<{scalar}>>(dx_atlas_texel(tex, {position}, {layer}, mip, {sample}));
}}" ).unwrap();
}
