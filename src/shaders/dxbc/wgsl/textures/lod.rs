use super::{
    BITS, EXTENDED_SAMPLER_SOURCE_CLOSE, EXTENDED_SAMPLER_SOURCE_OPEN, Instruction, Op, Register,
    Registers, SamplerUse, Shader, TextureDimension, atlas, coordinates, lane, sampled_texture,
    sampler_texture_settings, source_bits, view_parameters,
};
use std::{collections::HashSet, fmt::Write};

fn bindings(shader: &Shader, inst: &Instruction) -> (u32, u32, TextureDimension, bool) {
    let texture = sampled_texture(&inst.sources, shader);
    let Register::Sampler(slot) = inst.sources[2].register else {
        unreachable!()
    };
    let sampler = SamplerUse::binding_for(shader.stage.resources(), slot);
    (
        texture.binding(),
        sampler,
        texture.dimension,
        shader.program.indexed_sampler(slot),
    )
}

pub(super) fn emit(
    result: &mut String,
    shader: &Shader,
    inst: &Instruction,
    helpers: &mut HashSet<String>,
) {
    use TextureDimension::{Cube, CubeArray, D2, D2Array, D3};
    let (texture, sampler, dimension, indexed) = bindings(shader, inst);
    let name = format!("dx_lod_{texture}_{sampler}");
    if !helpers.insert(name.clone()) {
        return;
    }
    let (bias, settings, state) = super::sampler_parameters(sampler, indexed);
    let declaration = sampled_texture(&inst.sources, shader);
    let metadata = sampler_texture_settings(result, declaration, sampler, helpers, false);
    let (view_param, minimum) = view_parameters(declaration);
    let dims = if matches!(dimension, D3 | Cube | CubeArray) {
        3
    } else {
        2
    };
    let (projection, dx, dy) = if matches!(dimension, Cube | CubeArray) {
        (
            "let projection = dx_cube_project(uv);",
            "dx_cube_gradient(projection, dx)",
            "dx_cube_gradient(projection, dy)",
        )
    } else if dims == 3 {
        ("", "dx", "dy")
    } else {
        ("", "vec3<f32>(dx, 0.0)", "vec3<f32>(dy, 0.0)")
    };
    let anisotropy = if matches!(dimension, D2 | D2Array) {
        format!("({settings}.y >> 12u) & 31u")
    } else {
        "1u".to_owned()
    };
    atlas::texture_variants(result, texture, |output, virtualized| {
        let tex = atlas::view(declaration, virtualized, "view_layer");
        let size = match (dimension == D3, virtualized) {
            (true, true) => format!("vec3<f32>(dx_atlas_dims({tex}, 0u))"),
            (false, true) => {
                format!("vec3<f32>(vec2<f32>(dx_atlas_dims({tex}, 0u).xy), 1.0)")
            }
            (true, false) => format!("vec3<f32>(textureDimensions(dx_tex{texture}, 0))"),
            (false, false) => {
                format!("vec3<f32>(vec2<f32>(textureDimensions(dx_tex{texture}, 0)), 1.0)")
            }
        };
        let levels = if virtualized {
            "dx_atlas_levels"
        } else {
            "textureNumLevels"
        };
        writeln!(
            output,
            "fn {name}(uv: vec{dims}<f32>, dx: vec{dims}<f32>, dy: vec{dims}<f32>{state}{view_param}) -> vec4<f32> {{
{EXTENDED_SAMPLER_SOURCE_OPEN}
    if {metadata}_bound {{
        {projection}
        let size = {size};
        let detail = dx_sample_footprint({dx} * size, {dy} * size, {anisotropy}).lod
            + {bias};
        let last = f32({levels}({tex}) - 1u);
        let minimum = {minimum};
        let clamped = clamp(max(dx_sampler_lod(detail, {settings}), minimum), 0.0, last);
        if minimum > last {{ return vec4<f32>(0.0, detail, 0.0, 0.0); }}
        return vec4<f32>(clamped, detail, 0.0, 0.0);
    }}
{EXTENDED_SAMPLER_SOURCE_CLOSE}
    return vec4<f32>(0.0);
}}"
        )
        .unwrap();
    });
}

pub(super) fn evaluate(
    inst: &Instruction,
    shader: &Shader,
    index: usize,
    registers: Registers,
) -> String {
    let (texture, sampler, dimension, indexed) = bindings(shader, inst);
    let bits = source_bits(inst.sources[0], registers);
    let uv = coordinates(&bits, dimension, "0.5");
    let mut parameters = if registers.lane.is_some() {
        let gradient = |lane| {
            coordinates(
                &format!("bitcast<{BITS}>(dx_quad_values[{lane}] - dx_quad_values[0])"),
                dimension,
                "0.0",
            )
        };
        format!("{uv}, {}, {}", gradient(1), gradient(2))
    } else if matches!(inst.operation, Op::LodWithHoistedGradient) {
        format!("uv{index}, dx{index}, dy{index}")
    } else {
        format!("{uv}, dpdx({uv}), dpdy({uv})")
    };
    super::append_sampler_state(
        &mut parameters,
        shader,
        indexed,
        registers,
        sampled_texture(&inst.sources, shader),
    );
    let swizzle: String = inst.sources[1].swizzle.into_iter().map(lane).collect();
    format!("bitcast<{BITS}>(dx_lod_{texture}_{sampler}({parameters}).{swizzle})")
}
