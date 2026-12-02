use super::{Shader, SystemValue, lane, ty};
use crate::graphics::modern::{VertexFormat, VertexInput};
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
                let (buffer, row) = if stream.per_instance {
                    ("dx_pull_instance", "instance")
                } else {
                    ("dx_pull_vertex", "vertex")
                };
                // Keep the bases separate from fetches, including layouts with stride zero.
                writeln!(
                    source,
                    "let base{i} = {row} * {}u + {}u;",
                    strides[index] / 4,
                    attr.offset / 4
                )
                .unwrap();
                let word = |component: u32| format!("{buffer}[base{i} + {component}u]");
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
    source
}
