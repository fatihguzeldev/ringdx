use super::{Renderer, Result, uniform};
use crate::{
    graphics::{
        RenderError,
        modern::{BufferData, Draw, VertexFormat},
    },
    shaders::dxbc::{Shader, SystemValue},
};
use std::fmt::Write;

pub(super) struct DrawBindings {
    packet: wgpu::Buffer,
    offset: u64,
    stream: Option<(wgpu::Buffer, wgpu::Buffer)>,
}

impl DrawBindings {
    pub(super) fn new(
        renderer: &mut Renderer,
        encoder: &mut wgpu::CommandEncoder,
        draw: &Draw<'_>,
        source: &wgpu::Buffer,
        offset: u64,
    ) -> Result<Self> {
        let (packet, offset) = if offset.is_multiple_of(u64::from(
            renderer.limits.min_storage_buffer_offset_alignment,
        )) {
            (source.clone(), offset)
        } else {
            let packet = renderer
                .software
                .draw
                .inline_packet
                .get_or_insert_with(|| {
                    renderer.device.create_buffer(&wgpu::BufferDescriptor {
                        label: Some("Direct3D aligned software indirect arguments"),
                        size: 16,
                        usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
                        mapped_at_creation: false,
                    })
                })
                .clone();
            encoder.copy_buffer_to_buffer(source, offset, &packet, 0, 16);
            (packet, 0)
        };
        let stream = draw
            .pipeline
            .inputs()
            .first()
            .map(|layout| -> Result<_> {
                let stream = draw.streams[layout.slot as usize]
                    .as_ref()
                    .ok_or(RenderError::InvalidCall)?;
                let buffer = match &stream.data {
                    BufferData::Host(bytes) => renderer.bind_program_buffer(bytes)?,
                    BufferData::Device(memory) => renderer.realize_buffer_memory(memory)?,
                };
                let values = [stream.byte_offset, stream.stride, stream.data.size(), 0];
                let cache = &mut renderer.software.draw.inline_input;
                if cache.as_ref().is_none_or(|(current, _)| *current != values) {
                    *cache = Some((values, uniform(&renderer.device, &values)));
                }
                let params = cache.as_ref().unwrap().1.clone();
                Ok((buffer, params))
            })
            .transpose()?;
        Ok(Self {
            packet,
            offset,
            stream,
        })
    }

    pub(super) fn append<'a>(&'a self, entries: &mut Vec<wgpu::BindGroupEntry<'a>>) {
        entries.push(wgpu::BindGroupEntry {
            binding: 6,
            resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                buffer: &self.packet,
                offset: self.offset,
                size: wgpu::BufferSize::new(16),
            }),
        });
        if let Some((buffer, params)) = &self.stream {
            entries.push(wgpu::BindGroupEntry {
                binding: 0,
                resource: buffer.as_entire_binding(),
            });
            entries.push(wgpu::BindGroupEntry {
                binding: 5,
                resource: params.as_entire_binding(),
            });
        }
    }
}

pub(super) fn emit_inputs(source: &mut String, draw: &Draw<'_>, shader: &Shader) {
    source.push_str("\nfn software_inline_inputs(vertex: u32, instance: u32) -> array<vec4u, 32> {\nvar values: array<vec4u, 32>;\n");
    for input in shader.inputs() {
        let slot = input.location;
        match input.system_value {
            SystemValue::Arbitrary => {
                let attribute = draw
                    .pipeline
                    .inputs()
                    .iter()
                    .flat_map(|stream| &stream.attributes)
                    .find(|attribute| attribute.location == slot)
                    .expect("inline vertex input was qualified");
                let components = attribute.format.components();
                let default_w = match attribute.format {
                    VertexFormat::Float1
                    | VertexFormat::Float2
                    | VertexFormat::Float3
                    | VertexFormat::Float4 => 1.0f32.to_bits(),
                    _ => 1,
                };
                writeln!(source, "values[{slot}] = inline_attribute(vertex + captured_arguments[2], {}u, {components}u, {default_w}u);", attribute.offset).unwrap();
            }
            SystemValue::VertexId | SystemValue::InstanceId => {
                let value = if input.system_value == SystemValue::VertexId {
                    "vertex"
                } else {
                    "instance"
                };
                writeln!(
                    source,
                    "values[{slot}][{}u] = {value};",
                    input.mask.trailing_zeros()
                )
                .unwrap();
            }
            _ => unreachable!("invalid vertex input"),
        }
    }
    source.push_str("return values;\n}\n");
}
