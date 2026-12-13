use super::{BITS, Registers, lane, source_bits, textures::atlas};
use crate::shaders::dxbc::{
    Shader, StorageTextureUse, TEXTURE_PRESENT_OFFSET, TextureDimension, TextureUse,
    tokens::{Register, Source},
};
use std::{collections::HashSet, fmt::Write};

pub(super) fn evaluate(
    shader: &Shader,
    sources: &[Source],
    registers: Registers,
    result_type: u32,
) -> String {
    let mut arguments = format!("{}.x", source_bits(sources[0], registers));
    let swizzle: String = sources[1].swizzle.into_iter().map(lane).collect();
    let (call, dimension) = match sources[1].register {
        Register::Resource(slot) => {
            let texture = shader
                .program
                .textures
                .iter()
                .find(|texture| texture.slot == slot)
                .unwrap();
            if let Some(layer) = super::textures::indexed_layer(*texture, shader, registers) {
                write!(arguments, ", {layer}").unwrap();
            }
            (
                format!("dx_resinfo{}", texture.binding()),
                texture.dimension,
            )
        }
        Register::Uav(slot) => {
            let binding = shader
                .program
                .storage_textures
                .iter()
                .find(|texture| texture.slot == slot)
                .unwrap();
            (format!("cs_get_image_size{slot}"), binding.dimension)
        }
        _ => unreachable!(),
    };
    let height = !matches!(dimension, TextureDimension::D1 | TextureDimension::D1Array);
    let depth = dimension == TextureDimension::D3;
    format!(
        "dx_dimensions_bits({call}({arguments}), {result_type}u, vec4<bool>(true, {height}, {depth}, false)).{swizzle}"
    )
}

pub(super) fn emit_conversion(result: &mut String) {
    result.push_str(
        "fn dx_dimensions_bits(size: vec4<u32>, mode: u32, spatial: vec4<bool>) -> vec4<u32> {
    if mode == 2u { return size; }
    let size_f = vec4<f32>(size);
    let bits = bitcast<vec4<u32>>(size_f);
    if mode == 0u { return bits; }
    let inverse = bitcast<vec4<u32>>(1.0 / max(size_f, vec4<f32>(1.0)));
    return select(bits, select(vec4<u32>(0x7f800000u), inverse, size != vec4<u32>(0u)), spatial);
}\n",
    );
}

pub(super) fn emit(result: &mut String, textures: impl Iterator<Item = TextureUse>) {
    let mut emitted = HashSet::new();
    for texture in textures.filter(|texture| texture.dimensions) {
        let binding = texture.binding();
        if !emitted.insert(binding) {
            continue;
        }
        let stage = texture.stage.sampled_metadata_lane();
        let word = lane((texture.slot / u32::BITS) as u8);
        let bit = texture.slot % u32::BITS;
        let present = format!(
            "(dx_load_alpha[{}].{word} & {}u) != 0u",
            stage + TEXTURE_PRESENT_OFFSET,
            1u32 << bit
        );
        let dimension = texture.dimension;
        let layer = if texture.indexed {
            ", view_layer: u32"
        } else {
            ""
        };
        atlas::texture_variants(result, binding, |output, virtualized| {
            let tex = atlas::view(texture, virtualized, "view_layer");
            let (levels, extent) = if virtualized {
                (
                    format!("dx_atlas_levels({tex})"),
                    format!("dx_atlas_dims({tex}, mip)"),
                )
            } else if dimension.is_multisampled() {
                ("1u".into(), format!("textureDimensions({tex})"))
            } else {
                (
                    format!("textureNumLevels({tex})"),
                    format!("textureDimensions({tex}, mip)"),
                )
            };
            let layers = if virtualized {
                format!("dx_atlas_layers({tex})")
            } else if dimension == TextureDimension::D2MsArray {
                format!(
                    "textureNumLayers({tex}) / {}",
                    super::textures::sample_stride(texture)
                )
            } else {
                format!("textureNumLayers({tex})")
            };
            let layers = if dimension == TextureDimension::CubeArray
                && (virtualized || texture.addressed_cube)
            {
                format!("{layers} / 6u")
            } else {
                layers
            };
            let size = size(dimension, &layers);
            writeln!(
                output,
                "fn dx_resinfo{binding}(mip: u32{layer}) -> {BITS} {{
    if !({present}) {{ return {BITS}(0u); }}
    let levels = {levels};
    if mip >= levels {{ return {BITS}(0u, 0u, 0u, levels); }}
    let extent = {extent};
    return {BITS}({size}, levels);
}}"
            )
            .unwrap();
        });
    }
}

fn size(dimension: TextureDimension, layers: &str) -> String {
    use TextureDimension::*;
    match dimension {
        D1 => "extent.x, 0u, 0u".into(),
        D1Array => format!("extent.x, {layers}, 0u"),
        D2 | D2Ms | Cube => "extent.x, extent.y, 0u".into(),
        D2Array | D2MsArray | CubeArray => format!("extent.x, extent.y, {layers}"),
        D3 => "extent".into(),
    }
}

pub(super) fn emit_uav(
    result: &mut String,
    binding: StorageTextureUse,
    bound: bool,
    buffer_backed: bool,
) {
    let slot = binding.slot;
    if !bound {
        writeln!(
            result,
            "fn cs_get_image_size{slot}(mip: u32) -> {BITS} {{ return {BITS}(0u); }}"
        )
        .unwrap();
        return;
    }
    let (extent, layers) = if binding.dimensions_only() || buffer_backed {
        (
            format!("cs_image_metadata[{}].xyz", slot * 2),
            "extent.z".into(),
        )
    } else {
        (
            format!("textureDimensions(cs_image{slot})"),
            format!("textureNumLayers(cs_image{slot})"),
        )
    };
    let size = size(binding.dimension, &layers);
    writeln!(
        result,
        "fn cs_get_image_size{slot}(mip: u32) -> {BITS} {{
    if mip != 0u {{ return {BITS}(0u, 0u, 0u, 1u); }}
    let extent = {extent};
    return {BITS}({size}, 1u);
}}"
    )
    .unwrap();
}
