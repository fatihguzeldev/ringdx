use super::{Shader, SystemValue, lane, ty};
use crate::graphics::modern::{VertexAttribute, VertexFormat, VertexInput};
use std::fmt::Write;

pub(in crate::shaders) fn emit(
    shader: &Shader,
    inputs: &[VertexInput],
    strides: &[u32],
    remapped: bool,
) -> String {
    let mut source = String::from(include_str!("../../../graphics/ia_vertex.wgsl"));
    source.push_str(
        "@group(3) @binding(2) var<storage, read> dx_pull_vertex: array<u32>;\n\
         @group(3) @binding(3) var<storage, read> dx_pull_instance: array<u32>;\n\
         @vertex fn vertex_pulled(@builtin(vertex_index) vertex: u32, \
         @builtin(instance_index) instance: u32) -> LinkedVaryings {\n",
    );
    emit_vertex_body(
        &mut source,
        shader,
        inputs,
        remapped,
        false,
        |source, i, index, stream, attr| {
            let (buffer, row) = if stream.per_instance {
                ("dx_pull_instance", "instance")
            } else {
                ("dx_pull_vertex", "vertex")
            };
            writeln!(
                source,
                "let base{i} = {row} * {}u + {}u;",
                strides[index] / 4,
                attr.offset / 4,
            )
            .unwrap();
            move |component| format!("{buffer}[base{i} + {component}u]")
        },
    );
    source
}

pub(in crate::shaders) fn emit_raw(
    shader: &Shader,
    inputs: &[VertexInput],
    instance_steps: &[u32],
    paged: bool,
    index_arity: u32,
    remap_instance: bool,
) -> String {
    let mut source = String::from(include_str!("../../../graphics/ia_vertex.wgsl"));
    if !shader.reads_system_value(SystemValue::VertexId)
        && !shader.reads_system_value(SystemValue::InstanceId)
    {
        source.push_str("@group(1) @binding(0) var<uniform> dx_draw_offsets: vec4<u32>;\n");
    }
    if paged {
        let edge = super::super::BUFFER_SRV_PAGE_EDGE;
        writeln!(
            source,
            "@group(3) @binding(5) var dx_raw_pages: texture_2d_array<u32>;\n\
             fn dx_raw_word(word: u32) -> u32 {{\n\
             return textureLoad(dx_raw_pages, vec2i(i32(word % {edge}u), \
             i32((word / {edge}u) % {edge}u)), i32(word / {}u), 0).x;\n}}",
            edge * edge,
        )
        .unwrap();
    } else {
        source.push_str(
            "@group(3) @binding(5) var<storage, read> dx_raw_words: array<u32>;\n\
             fn dx_raw_word(word: u32) -> u32 { return dx_raw_words[word]; }\n",
        );
    }
    source.push_str(include_str!("vertex_pull_raw.wgsl"));
    if index_arity != 0 {
        writeln!(source, "const DX_INDEX_ARITY = {index_arity}u;").unwrap();
        source.push_str(include_str!("vertex_pull_raw_index.wgsl"));
    }
    source.push_str(
        "@vertex fn vertex_raw_pulled(@builtin(vertex_index) vertex: u32, \
         @builtin(instance_index) physical_instance: u32) -> LinkedVaryings {\n",
    );
    if remap_instance {
        source.push_str("let instance = physical_instance + dx_draw_offsets.y;\n");
    } else {
        source.push_str("let instance = physical_instance;\n");
    }
    if index_arity != 0 {
        source.push_str(
            "let lookup = dx_raw_list_index(vertex);\n\
             if lookup.y == 0u {\n\
                 var outside: LinkedVaryings;\n\
                 outside.position = vec4f(2.0, 2.0, 0.0, 1.0);\n\
                 return outside;\n\
             }\n\
             let raw_vertex_id = lookup.x;\n\
             let raw_vertex = raw_vertex_id + dx_draw_offsets.x;\n",
        );
    }
    emit_vertex_body(
        &mut source,
        shader,
        inputs,
        false,
        index_arity != 0,
        |source, i, _, stream, attr| {
            let row = if stream.per_instance {
                let step = instance_steps[stream.slot as usize];
                if step == 0 {
                    "dx_draw_offsets.y".into()
                } else {
                    format!("dx_raw_instance_row(instance, {step}u)")
                }
            } else if index_arity != 0 {
                "raw_vertex".into()
            } else {
                "vertex".into()
            };
            writeln!(
                source,
                "let raw{i} = dx_raw_attribute({}u, {row}, {}u, {}u);",
                stream.slot,
                attr.offset,
                attr.format.bytes(),
            )
            .unwrap();
            move |component| format!("raw{i}[{component}u]")
        },
    );
    source
}

fn emit_vertex_body<F>(
    source: &mut String,
    shader: &Shader,
    inputs: &[VertexInput],
    remapped: bool,
    indexed_lookup: bool,
    mut fetch: impl FnMut(&mut String, usize, usize, &VertexInput, &VertexAttribute) -> F,
) where
    F: Fn(u32) -> String,
{
    for (i, element) in shader.input.iter().enumerate() {
        match element.system_value {
            SystemValue::Arbitrary => {
                let (index, stream, attr) = inputs
                    .iter()
                    .enumerate()
                    .flat_map(|(index, stream)| {
                        stream
                            .attributes
                            .iter()
                            .map(move |attr| (index, stream, attr))
                    })
                    .find(|(_, _, attr)| attr.location == element.location)
                    .expect("packed vertex layout owns every linked attribute");
                let word = fetch(source, i, index, stream, attr);
                let format = attr.format;
                if let VertexFormat::Packed(packed) = format {
                    let high = if packed.bytes() > 4 {
                        word(1)
                    } else {
                        "0u".into()
                    };
                    writeln!(
                        source,
                        "let packed{i} = dx_ia_convert_packed(vec2u({}, {high}), {}u);",
                        word(0),
                        packed.encoding(),
                    )
                    .unwrap();
                }
                let real = format.components();
                let values = (0..element.mask.count_ones())
                    .map(|c| {
                        if c >= real {
                            let default = u32::from(c == 3);
                            return match element.component_type {
                                super::ComponentType::Float => format!("{default}.0"),
                                super::ComponentType::Uint => format!("{default}u"),
                                super::ComponentType::Sint => format!("{default}i"),
                            };
                        }
                        match format {
                            VertexFormat::Packed(_) => {
                                let bits = format!("packed{i}.{}", lane(c as u8));
                                match element.component_type {
                                    super::ComponentType::Float => format!("bitcast<f32>({bits})"),
                                    super::ComponentType::Uint => bits,
                                    super::ComponentType::Sint => format!("bitcast<i32>({bits})"),
                                }
                            }
                            VertexFormat::Unorm8x4 => {
                                format!("unpack4x8unorm({}).{}", word(0), lane(c as u8))
                            }
                            VertexFormat::Uint8x4 => {
                                format!("(({} >> {}u) & 255u)", word(0), c * 8)
                            }
                            VertexFormat::Sint16x2 | VertexFormat::Sint16x4 => {
                                format!(
                                    "(bitcast<i32>({} << {}u) >> 16u)",
                                    word(c / 2),
                                    16 - 16 * (c % 2)
                                )
                            }
                            VertexFormat::Snorm16x2 | VertexFormat::Snorm16x4 => {
                                format!("unpack2x16snorm({}).{}", word(c / 2), lane(c as u8 % 2))
                            }
                            _ => {
                                let bits = word(c);
                                match element.component_type {
                                    super::ComponentType::Float => format!("bitcast<f32>({bits})"),
                                    super::ComponentType::Uint => bits,
                                    super::ComponentType::Sint => format!("bitcast<i32>({bits})"),
                                }
                            }
                        }
                    })
                    .collect::<Vec<_>>();
                writeln!(
                    source,
                    "let a{i} = {}({});",
                    ty(element, element.mask),
                    values.join(",")
                )
                .unwrap();
            }
            SystemValue::VertexId if indexed_lookup => {
                writeln!(source, "let a{i} = raw_vertex_id;").unwrap();
            }
            SystemValue::VertexId if remapped => {
                writeln!(
                    source,
                    "let a{i} = dx_ia_index(vertex, dx_ia_index_bounds);"
                )
                .unwrap();
            }
            SystemValue::VertexId => {
                writeln!(source, "let a{i} = vertex - dx_draw_offsets.x;").unwrap();
            }
            SystemValue::InstanceId => {
                writeln!(source, "let a{i} = instance - dx_draw_offsets.y;").unwrap();
            }
            _ => unreachable!(),
        }
    }
    source.push_str("return dx_run_vertex(");
    for i in 0..shader.input.len() {
        if i != 0 {
            source.push(',');
        }
        write!(source, "a{i}").unwrap();
    }
    source.push_str("); }\n");
}
