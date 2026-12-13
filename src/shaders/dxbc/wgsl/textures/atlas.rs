use crate::shaders::dxbc::{
    SAMPLED_ATLAS_PIXELS_BINDING, SAMPLED_ATLAS_ROWS_BINDING, SAMPLED_ATLAS_ROWS_WIDTH,
    TextureDimension, TextureUse,
};
use std::fmt::Write;

const BANKS: &str = "/* DXBC compressed atlas bindings */";
#[cfg(any(test, target_arch = "wasm32"))]
const BRANCH: &str = "/* DXBC compressed atlas loads */";
const START: &str = "/* DXBC atlas native ";
const ALTERNATE: &str = "/* DXBC atlas alternative\n";
const END: &str = "\nDXBC atlas alternative */";

pub(in crate::shaders::dxbc::wgsl) fn view(
    texture: TextureUse,
    virtualized: bool,
    layer: &str,
) -> String {
    let tex = format!("dx_tex{}", texture.binding());
    if virtualized && texture.indexed {
        format!("dx_atlas_view({tex}, {layer})")
    } else {
        tex
    }
}

pub(in crate::shaders::dxbc::wgsl) fn variants(
    output: &mut String,
    emit: impl Fn(&mut String, bool),
) {
    emit_variants(output, "all", emit);
}

pub(in crate::shaders::dxbc::wgsl) fn texture_variants(
    output: &mut String,
    binding: u32,
    emit: impl Fn(&mut String, bool),
) {
    emit_variants(output, &binding.to_string(), emit);
}

pub(super) fn shared_variants(output: &mut String, emit: impl Fn(&mut String, bool)) {
    emit_variants(output, "shared", emit);
}

pub(super) fn sampler_variant(output: &mut String, emit: impl Fn(&mut String)) {
    emit_variants(output, "sampler", |output, virtualized| {
        if !virtualized {
            emit(output);
        }
    });
}

fn emit_variants(output: &mut String, marker: &str, emit: impl Fn(&mut String, bool)) {
    write!(output, "{START}{marker}*/").unwrap();
    emit(output, false);
    output.push_str(ALTERNATE);
    emit(output, true);
    output.push_str(END);
}

#[cfg(any(test, target_arch = "wasm32"))]
pub(crate) fn enable_sampled_atlas_source(
    source: std::borrow::Cow<'_, str>,
) -> std::borrow::Cow<'_, str> {
    specialize(source, None::<fn(u32) -> bool>)
}

#[cfg(any(test, target_arch = "wasm32"))]
pub(crate) fn enable_sampled_atlas_source_for(
    source: std::borrow::Cow<'_, str>,
    retain: impl Fn(u32) -> bool,
) -> std::borrow::Cow<'_, str> {
    specialize(source, Some(retain))
}

#[cfg(any(test, target_arch = "wasm32"))]
fn specialize(
    source: std::borrow::Cow<'_, str>,
    retain: Option<impl Fn(u32) -> bool>,
) -> std::borrow::Cow<'_, str> {
    let Some((head, _)) = source.split_once(START) else {
        return source;
    };
    let mut output = String::with_capacity(source.len());
    output.push_str(head);
    let mut rest = &source[head.len()..];
    while let Some((head, pair)) = rest.split_once(START) {
        output.push_str(head);
        let (marker, contents) = pair.split_once("*/").expect("DXBC atlas marker");
        let (native, alternative) = contents
            .split_once(ALTERNATE)
            .expect("DXBC atlas alternative");
        let (virtualized, tail) = alternative.split_once(END).expect("DXBC atlas terminator");
        match (marker, retain.as_ref()) {
            ("shared", Some(_)) => {
                output.push_str(native);
                output.push_str(virtualized);
            }
            ("sampler", Some(_)) => output.push_str(native),
            ("all" | "shared" | "sampler", _) => output.push_str(virtualized),
            (binding, retain) => {
                let binding = binding.parse().expect("DXBC atlas resource binding");
                output.push_str(if retain.is_some_and(|keep| keep(binding)) {
                    native
                } else {
                    virtualized
                });
            }
        }
        rest = tail;
    }
    output.push_str(rest);
    output.into()
}

#[cfg(any(test, target_arch = "wasm32"))]
pub(crate) fn enable_compressed_atlas_banks(
    source: std::borrow::Cow<'_, str>,
    group: u32,
    banks: u16,
) -> std::borrow::Cow<'_, str> {
    use crate::shaders::dxbc::{SAMPLED_ATLAS_COMPRESSED_COUNT, SAMPLED_ATLAS_COMPRESSED_FIRST};
    if banks == 0 {
        return source;
    }
    let mut bindings = String::new();
    let mut cases = String::from("switch placement.w {\n");
    for index in (0..SAMPLED_ATLAS_COMPRESSED_COUNT).filter(|index| banks & (1 << index) != 0) {
        let binding = SAMPLED_ATLAS_COMPRESSED_FIRST + index as u32;
        writeln!(
            bindings,
            "@group({group}) @binding({binding}) var dx_atlas_bank{index}: texture_2d_array<f32>;"
        )
        .unwrap();
        writeln!(cases, "case {}u: {{ return bitcast<vec4u>(textureLoad(dx_atlas_bank{index}, coordinate, i32(placement.z), 0)); }}", index + 1).unwrap();
    }
    cases.push_str("default: {}\n}");
    source
        .replace(BANKS, &bindings)
        .replace(BRANCH, &cases)
        .into()
}

pub(super) fn emit_header(result: &mut String, group: u32) {
    variants(result, |out, virtualized| {
        if virtualized {
            writeln!(out, "@group({group}) @binding({SAMPLED_ATLAS_PIXELS_BINDING}) var dx_atlas_pixels: texture_2d_array<u32>;").unwrap();
            writeln!(out, "@group({group}) @binding({SAMPLED_ATLAS_ROWS_BINDING}) var dx_atlas_rows: texture_2d<u32>;").unwrap();
            writeln!(
                out,
                "const dx_atlas_row_width = {SAMPLED_ATLAS_ROWS_WIDTH}u;"
            )
            .unwrap();
            writeln!(out, "{BANKS}").unwrap();
            out.push_str(include_str!("sampled_atlas.wgsl"));
        }
    });
}

pub(super) fn emit_binding(
    result: &mut String,
    texture: TextureUse,
    group: u32,
    ty: &str,
    scalar: &str,
) {
    use TextureDimension::*;
    let binding = texture.binding();
    texture_variants(result, binding, |out, virtualized| {
        if virtualized {
            let volume = texture.dimension == D3;
            writeln!(
                out,
                "const dx_tex{binding} = DxAtlasTexture({binding}u, {volume});"
            )
            .unwrap();
        } else {
            let physical = super::sampled_binding(group, binding);
            writeln!(
                out,
                "@group({group}) @binding({physical}) var dx_tex{binding}: {ty}<{scalar}>;"
            )
            .unwrap();
        }
        let layers = match (texture.dimension, virtualized) {
            (CubeArray, true) => format!("dx_atlas_layers(dx_tex{binding}) / 6u"),
            (D1Array | D2Array, true) => format!("dx_atlas_layers(dx_tex{binding})"),
            (CubeArray, false) if texture.addressed_cube => {
                format!("textureNumLayers(dx_tex{binding}) / 6u")
            }
            (D1Array | D2Array | CubeArray, false) => format!("textureNumLayers(dx_tex{binding})"),
            _ => return,
        };
        writeln!(out, "fn dx_sample_layer{binding}(value: f32) -> i32 {{ return clamp(i32(round(value)), 0, max(i32({layers}) - 1, 0)); }}").unwrap();
    });
}

pub(super) fn template(source: String, dim: TextureDimension, scalar: &str) -> String {
    use TextureDimension::*;
    let extent = if dim == TextureDimension::D3 {
        ")"
    } else {
        ").xy"
    };
    let shape = match dim {
        D1 | D2 => "plane",
        D1Array | D2Array | Cube | CubeArray => "array",
        D3 => "volume",
        D2Ms | D2MsArray => unreachable!(),
    };
    source
        .replace(
            "textureDimensions(tex, lod)",
            &format!("dx_atlas_dims(tex, u32(lod){extent}"),
        )
        .replace(
            "textureDimensions(tex, 0)",
            &format!("dx_atlas_dims(tex, 0u{extent}"),
        )
        .replace("textureNumLevels(tex)", "dx_atlas_levels(tex)")
        .replace(
            "textureLoad(tex,",
            &format!("dx_atlas_tap_{shape}_{scalar}(tex,"),
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shaders::{
        ShaderStage,
        dxbc::{ComputeShader, Pipeline, Shader, enable_extended_sampler_source},
    };

    #[allow(dead_code)]
    mod fixtures {
        include!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/support/dxbc.rs"
        ));
    }

    #[test]
    fn validates_sparse_compressed_banks_in_the_virtual_sample_group() {
        let vertex = Shader::parse(&fixtures::vertex_shader(), ShaderStage::Vertex).unwrap();
        let pixel = Shader::parse(&fixtures::sample_pixel_shader(3), ShaderStage::Pixel).unwrap();
        let program = Pipeline::link(&vertex, &pixel).unwrap();
        let source = enable_extended_sampler_source(enable_compressed_atlas_banks(
            enable_sampled_atlas_source(program.source().into()),
            2,
            0x2001,
        ));
        let module = naga::front::wgsl::parse_str(&source)
            .unwrap_or_else(|error| panic!("{}", error.emit_to_string(&source)));
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::empty(),
        )
        .validate(&module)
        .unwrap();
        for (name, binding) in [("dx_atlas_bank0", 575), ("dx_atlas_bank13", 588)] {
            assert!(
                module
                    .global_variables
                    .iter()
                    .any(|(_, var)| var.name.as_deref() == Some(name)
                        && var.binding == Some(naga::ResourceBinding { group: 2, binding }))
            );
        }
    }

    #[test]
    fn only_generated_atlas_variants_are_substituted() {
        let mut source = String::from("head\n");
        variants(&mut source, |output, virtualized| {
            output.push_str(if virtualized { "sampled" } else { "native" });
        });
        source.push_str("\ntail\n");
        variants(&mut source, |output, virtualized| {
            if !virtualized {
                output.push_str("physical sampler");
            }
        });
        assert_eq!(
            enable_sampled_atlas_source(source.into()),
            "head\nsampled\ntail\n"
        );
    }

    #[test]
    fn validates_atlas_loads_sampling_and_resource_queries() {
        let validate = |source: &str, mixed: bool| {
            let source = if mixed {
                enable_sampled_atlas_source_for(source.into(), |slot| slot % 3 == 0)
            } else {
                enable_sampled_atlas_source(source.into())
            };
            let source = enable_extended_sampler_source(source);
            let module = naga::front::wgsl::parse_str(&source)
                .unwrap_or_else(|err| panic!("{}", err.emit_to_string(&source)));
            naga::valid::Validator::new(
                naga::valid::ValidationFlags::all(),
                naga::valid::Capabilities::CUBE_ARRAY_TEXTURES,
            )
            .validate(&module)
            .unwrap_or_else(|err| panic!("{}", err.emit_to_string(&source)));
        };

        let vertex = Shader::parse(&fixtures::vertex_shader(), ShaderStage::Vertex).unwrap();
        use crate::shaders::dxbc::{BindingRange, RegisterLink};
        let indexed =
            (2..=10).map(|shape| (fixtures::graphics_indexed_textures(shape).1, false, false));
        for (pixel, feedback, comparison) in indexed.chain([
            (
                fixtures::indexed_gather_pixel_shader(false, true),
                false,
                false,
            ),
            (
                fixtures::indexed_gather_pixel_shader(true, false),
                false,
                true,
            ),
            (fixtures::indexed_feedback_pixel_shader(), true, false),
            (fixtures::indexed_stencil_pixel_shader(), false, false),
        ]) {
            let (tokens, bindings) = RegisterLink::layered()
                .shader(&pixel, &|_, _, _| BindingRange::Root {
                    visibility: 0,
                    table_end: Some(u32::MAX),
                })
                .unwrap();
            let pixel =
                Shader::parse_with_bindings(&tokens, ShaderStage::Pixel, bindings.binding_model())
                    .unwrap();
            let linked = Pipeline::link(&vertex, &pixel).unwrap();
            if feedback {
                assert!(pixel.uses_tiled_feedback());
                assert!(linked.samplers()[0].indexed && linked.textures()[0].indexed);
            }
            if comparison {
                assert!(linked.sample_pairs()[0].comparison);
                assert!(linked.source().contains("dx_atlas_unorm(dx_atlas_view("));
            }
            validate(linked.source(), false);
        }
        let mut pixels: Vec<_> = [2, 3, 5, 6, 7, 8, 10]
            .map(fixtures::sample_pixel_shader)
            .into();
        pixels.extend([
            fixtures::sample_level_pixel_shader(1.0),
            fixtures::sample_bias_pixel_shader(),
            fixtures::mixed_comparison_cube_pixel_shader(),
            fixtures::gather_pixel_shader(6, [0.0, 0.0, 1.0, 0.0], 0, None, None, true),
            fixtures::gather_pixel_shader(8, [0.0; 4], 0, Some(0.2), Some([1, 0]), false),
            fixtures::lod_pixel_shader(0x50, 10),
            fixtures::multisample_texture_load_shader(4, 3),
            fixtures::multisample_array_load_shader(8, 1, 7),
        ]);
        for pixel in pixels {
            let pixel = Shader::parse(&pixel, ShaderStage::Pixel).unwrap();
            validate(Pipeline::link(&vertex, &pixel).unwrap().source(), false);
        }
        for dimension in 2..=10 {
            let shader = ComputeShader::parse(&fixtures::compute_texture_dimensions_shader(
                dimension, false,
            ))
            .unwrap();
            validate(shader.source(), false);
        }
        for sample in [false, true] {
            let code = fixtures::compute_texture_shader(sample);
            validate(ComputeShader::parse(&code).unwrap().source(), false);
            let code = fixtures::textured_vertex_shader(sample);
            let vertex = Shader::parse(&code, ShaderStage::Vertex).unwrap();
            validate(vertex.vertex_capture().unwrap().program.source(), false);
        }
        let pixel =
            Shader::parse(&fixtures::wide_sampled_atlas_shader(), ShaderStage::Pixel).unwrap();
        validate(Pipeline::link(&vertex, &pixel).unwrap().source(), true);
        let compute = ComputeShader::parse(&fixtures::compute_full_texture_file_shader()).unwrap();
        validate(compute.source(), true);
    }
    #[test]
    fn validates_sparse_feedback_mip_clamp_and_status() {
        use crate::shaders::dxbc::enable_tiled_feedback;

        let vertex = Shader::parse(&fixtures::vertex_shader(), ShaderStage::Vertex).unwrap();
        let pixel = Shader::parse(
            &fixtures::sparse_feedback_pixel_shader(0.5, 1.0),
            ShaderStage::Pixel,
        )
        .unwrap();
        assert!(pixel.uses_tiled_feedback());
        let pipeline = Pipeline::link(&vertex, &pixel).unwrap();
        let native = enable_extended_sampler_source(pipeline.source().into());
        let sampled_atlas = enable_sampled_atlas_source(native.clone()).replace(
            "/* DXBC tiled atlas lookup */",
            include_str!("../../../../webgpu/modern/textures/sampled_tiled_lookup.wgsl"),
        );
        let sparse = enable_tiled_feedback(sampled_atlas.into());
        assert!(sparse.contains("dx_access_unmapped = 0u;"));
        assert!(sparse.contains("dx_access_unmapped = 1u;"));
        assert!(sparse.contains("dx_sample_min_lod = bitcast<f32>"));
        for source in [native, sparse] {
            let module = naga::front::wgsl::parse_str(&source)
                .unwrap_or_else(|err| panic!("{}", err.emit_to_string(&source)));
            naga::valid::Validator::new(
                naga::valid::ValidationFlags::all(),
                naga::valid::Capabilities::empty(),
            )
            .validate(&module)
            .unwrap_or_else(|err| panic!("{}", err.emit_to_string(&source)));
        }
    }
}
