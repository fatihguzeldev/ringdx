use super::{BITS, FLOAT, Registers, lane, source_bits};
use crate::shaders::dxbc::{
    Shader, Stage, TEXTURE_CENTER_OFFSET, TEXTURE_RASTER_OFFSET, TextureDimension,
    tokens::{Instruction, Op, Register},
};

pub(in crate::shaders::dxbc::wgsl) fn evaluate(
    instruction: &Instruction,
    shader: &Shader,
    registers: Registers,
) -> String {
    let resource = instruction.sources[0];
    let (count, center) = match resource.register {
        Register::Resource(slot) => texture_query(shader, slot),
        Register::Rasterizer => (
            format!("dx_load_alpha[{TEXTURE_RASTER_OFFSET}].x"),
            format!("dx_load_alpha[{TEXTURE_RASTER_OFFSET}].y != 0u"),
        ),
        _ => unreachable!(),
    };
    let swizzle: String = resource.swizzle.into_iter().map(lane).collect();
    match instruction.operation {
        Op::SampleInfo { integer: true } => format!("{BITS}({count}, 0u, 0u, 0u).{swizzle}"),
        Op::SampleInfo { integer: false } => {
            format!("bitcast<{BITS}>({FLOAT}(f32({count}), 0., 0., 0.).{swizzle})")
        }
        Op::SamplePosition => {
            let sample = source_bits(instruction.sources[1], registers);
            format!("bitcast<{BITS}>(dx_sample_position({count}, {center}, {sample}.x).{swizzle})")
        }
        _ => unreachable!(),
    }
}

fn texture_query(shader: &Shader, slot: u32) -> (String, String) {
    let stage = usize::from(shader.stage == Stage::Pixel);
    let word = lane((slot / u32::BITS) as u8);
    let bit = 1 << (slot % u32::BITS);
    let flags =
        |offset: usize| format!("(dx_load_alpha[{}].{word} & {bit}u) != 0u", offset + stage);
    let texture = shader.program.textures[shader
        .program
        .textures
        .binary_search_by_key(&slot, |texture| texture.slot)
        .unwrap()];
    let binding = texture.binding();
    let samples = if texture.dimension == TextureDimension::D2Ms && !texture.uses_array_samples() {
        format!("textureNumSamples(dx_tex{binding})")
    } else {
        format!(
            "min(textureNumLayers(dx_tex{binding}), select(8u, 4u, {}))",
            flags(2)
        )
    };
    (
        format!("select(0u, {samples}, {})", flags(4)),
        flags(TEXTURE_CENTER_OFFSET),
    )
}
