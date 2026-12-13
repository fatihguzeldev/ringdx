use super::{
    BITS, FLOAT, Registers, atlas, binding_type, component_mapping, coordinates, fallback_alpha,
    lane, layer, sampler_texture_settings, source_bits, texture_type, view_parameters,
};
use crate::shaders::dxbc::{
    ComponentType, EXTENDED_SAMPLER_SOURCE_CLOSE, EXTENDED_SAMPLER_SOURCE_OPEN, SamplerUse, Shader,
    TextureDimension, TextureUse,
    tokens::{Instruction, Register},
};
use std::{collections::HashSet, fmt::Write};

struct Gather {
    texture: TextureUse,
    sampler: u32,
    indexed: bool,
    component: u8,
    offset: usize,
}

impl Gather {
    fn new(shader: &Shader, inst: &Instruction) -> Self {
        let offset = inst.operation.texture_operand();
        let (Register::Resource(texture), Register::Sampler(sampler)) = (
            inst.sources[offset].register,
            inst.sources[offset + 1].register,
        ) else {
            unreachable!("validated texture gather")
        };
        Self {
            texture: shader
                .program
                .textures
                .iter()
                .copied()
                .find(|view| view.slot == texture)
                .unwrap(),
            indexed: shader.program.indexed_sampler(sampler),
            sampler: SamplerUse::binding_for(shader.stage.resources(), sampler),
            component: inst.sources[offset + 1].swizzle[0],
            offset,
        }
    }

    fn name(&self) -> String {
        format!(
            "dx_gather_call_{}_{}_{}",
            self.texture.binding(),
            self.sampler,
            self.component
        )
    }
}

pub(super) fn evaluate(inst: &Instruction, shader: &Shader, registers: Registers) -> String {
    let gather = Gather::new(shader, inst);
    let texture = gather.texture;
    let swizzle: String = inst.sources[gather.offset]
        .swizzle
        .into_iter()
        .map(lane)
        .collect();
    let bits = source_bits(inst.sources[0], registers);
    let spatial = coordinates(&bits, texture.dimension, "0.5");
    let layer = layer(&bits, texture);
    let layer = if layer.is_empty() { ", 0" } else { &layer };
    let reference = if inst.operation.comparison_sample() {
        let reference = source_bits(inst.sources[gather.offset + 2], registers);
        format!("bitcast<{FLOAT}>({reference}).x")
    } else {
        "0.0".to_owned()
    };
    // Programmable offsets use the six low bits. Keep that legalization inline
    // since the regular source is valid even before the extended bodies activate.
    let offset = if gather.offset == 2 {
        let value = source_bits(inst.sources[1], registers);
        format!("(vec2<i32>(({value}.xy & vec2<u32>(63u)) ^ vec2<u32>(32u)) - vec2<i32>(32))")
    } else {
        let [x, y, _] = inst.texture_offset.unwrap_or([0; 3]);
        format!("vec2<i32>({x}, {y})")
    };
    let mapping = component_mapping(texture, shader, registers);
    let mut args = format!("{spatial}{layer}, {offset}, {reference}, {mapping}");
    super::append_sampler_state(&mut args, shader, gather.indexed, registers, texture);
    format!("bitcast<{BITS}>({}({args}).{swizzle})", gather.name())
}

pub(super) fn emit(
    result: &mut String,
    shader: &Shader,
    inst: &Instruction,
    helpers: &mut HashSet<String>,
) {
    let gather = Gather::new(shader, inst);
    let call = gather.name();
    if !helpers.insert(call.clone()) {
        return;
    }

    let texture = gather.texture;
    let (scalar, _) = texture_type(texture.component);
    let shape = match texture.dimension {
        TextureDimension::D2 => "2d",
        TextureDimension::D2Array => "array",
        TextureDimension::Cube | TextureDimension::CubeArray => "cube",
        _ => unreachable!(),
    };
    let helper = format!("{shape}_{scalar}");
    if helpers.insert(format!("gather_type_{helper}")) {
        atlas::shared_variants(result, |output, virtualized| {
            let name = if virtualized {
                format!("{helper}_atlas")
            } else {
                helper.clone()
            };
            emit_type(output, texture, scalar, &name, virtualized);
        });
    }

    let binding = texture.binding();
    let sampler = gather.sampler;
    let (_, settings, state) = super::sampler_parameters(sampler, gather.indexed);
    let border = sampler_texture_settings(result, texture, sampler, helpers, gather.indexed);
    let comparison = inst.operation.comparison_sample();
    let condition = if comparison {
        format!("{border}_bound && {settings}.x != 0u")
    } else {
        format!("{border}_bound")
    };
    let (dims, location, slice, mode, projection) = if texture.addressed_cube {
        (
            3,
            "dx_cube_uv(projected)",
            "layer * 6 + i32(projected.face)",
            "219u".to_owned(),
            "let projected = dx_cube_project(uv);",
        )
    } else {
        (2, "uv", "layer", format!("{settings}.y"), "")
    };
    let shift = 3 * gather.component;
    let (view_param, minimum) = view_parameters(texture);
    let fallback_alpha = fallback_alpha(texture);
    atlas::texture_variants(result, binding, |output, virtualized| {
        let helper = if virtualized {
            format!("{helper}_atlas")
        } else {
            helper.clone()
        };
        let levels = if virtualized {
            "dx_atlas_levels"
        } else {
            "textureNumLevels"
        };
        let tex = atlas::view(texture, virtualized, "view_layer");
        let local = virtualized && texture.indexed;
        let color = super::sampler_border(&border, gather.indexed, local, &tex);
        let comparison_control = if comparison {
            let bits = super::comparison_bits(&border, local, &tex);
            format!("DxSamplerComparison({settings}.x, reference, {bits}, channel)")
        } else {
            "DX_ORDINARY_SAMPLE".to_owned()
        };
        let constant = if comparison {
            format!("dx_compare_sample(vec4<f32>(0.0), {comparison_control})")
        } else {
            format!("vec4<{scalar}>({scalar}(channel - 4u))")
        };
        writeln!(output, "fn {call}(uv: vec{dims}<f32>, layer: i32, offset: vec2<i32>, reference: f32, mapping: u32{state}{view_param}) -> vec4<{scalar}> {{
        {EXTENDED_SAMPLER_SOURCE_OPEN}
        if {condition} {{
            let channel = (mapping >> {shift}u) & 7u;
            if channel >= 4u {{ return {constant}; }}
            let minimum = {minimum};
            if minimum >= 1.0 || minimum > f32({levels}({tex}) - 1u) {{
                let fallback = vec4<{scalar}>(0, 0, 0, {scalar}({fallback_alpha}));
                return vec4<{scalar}>(dx_gather_component_{helper}(fallback, channel, {comparison_control}));
            }}
            {projection}
            return dx_gather_{helper}({tex}, {location}, {slice}, channel, offset, {mode}, {color}, {comparison_control});
        }}
        {EXTENDED_SAMPLER_SOURCE_CLOSE}
        return vec4<{scalar}>(0);
    }}").unwrap();
    });
}

fn emit_type(
    result: &mut String,
    texture: TextureUse,
    scalar: &str,
    name: &str,
    virtualized: bool,
) {
    let component = if texture.component == ComponentType::Float {
        "dx_compare_sample(loaded, comparison)[channel]".to_owned()
    } else {
        "loaded[channel]".to_owned()
    };
    let value = format!("dx_gather_component_{name}(loaded, channel, comparison)");
    let body = if texture.addressed_cube {
        let average = if texture.component == ComponentType::Float {
            "(a + b + c) / 3.0"
        } else {
            "a / 3 + b / 3 + c / 3 + ((a % 3) + (b % 3) + (c % 3)) / 3"
        };
        include_str!("../sampler_gather_cube.wgsl").replace("AVERAGE", average)
    } else {
        let border = if texture.component == ComponentType::Float {
            "dx_compare_sample(border, comparison)[channel]".to_owned()
        } else {
            format!("{scalar}(round(border[channel]))")
        };
        include_str!("../sampler_gather_plane.wgsl")
            .replace("BORDER", &border)
            .replace(
                "LAYER",
                if texture.dimension == TextureDimension::D2Array {
                    ", layer"
                } else {
                    ""
                },
            )
    };
    writeln!(result, "{EXTENDED_SAMPLER_SOURCE_OPEN}
fn dx_gather_component_{name}(loaded: vec4<{scalar}>, channel: u32, comparison: DxSamplerComparison) -> {scalar} {{
        return {component};
    }}").unwrap();
    let binding = if virtualized {
        "DxAtlasTexture".into()
    } else {
        format!("{}<{scalar}>", binding_type(texture))
    };
    let source = include_str!("../sampler_gather_color.wgsl")
        .replace("TAP_BODY", &body)
        .replace("VALUE", &value)
        .replace("NAME", name)
        .replace("TYPE", &binding)
        .replace("SCALAR", scalar);
    let source = if virtualized {
        atlas::template(source, texture.dimension, scalar)
    } else {
        source
    };
    result.push_str(&source);
    writeln!(result, "{EXTENDED_SAMPLER_SOURCE_CLOSE}").unwrap();
}
