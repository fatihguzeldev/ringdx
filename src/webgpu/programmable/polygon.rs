use crate::graphics::{
    RenderError,
    programmable::{Assembly, Draw, Elements, FillMode, IndexWidth},
};
use std::collections::HashMap;

/// Face indices, vertex fields and per-instance fields occupy disjoint regions of one
/// GPU storage binding. Instancing never duplicates an entire mesh.
pub(super) struct Faces {
    pub records: Vec<[u32; 4]>,
    pub instances: u32,
    pub total: u32,
}

impl Faces {
    pub fn gather(draw: &Draw<'_>, limit: u64) -> Result<Self, RenderError> {
        let count = draw
            .range
            .end
            .checked_sub(draw.range.start)
            .ok_or(RenderError::InvalidCall)?;
        let faces = match draw.primitive {
            Assembly::Triangles => count / 3,
            Assembly::TriangleStrip => count.saturating_sub(2),
            _ => return Err(RenderError::InvalidCall),
        };
        let instances = faces
            .checked_mul(draw.instances)
            .ok_or(RenderError::OutOfMemory)?;
        let fields = draw.shader.inputs();
        let table = 1 + fields.len();
        let len = table
            .checked_add(faces as usize)
            .ok_or(RenderError::OutOfMemory)?;
        let budget = (limit / 16).min(u64::from(u32::MAX));
        if len as u64 > budget {
            return Err(RenderError::OutOfMemory);
        }
        let mut records = Vec::new();
        records
            .try_reserve_exact(len)
            .map_err(|_| RenderError::OutOfMemory)?;
        records.resize(len, [0; 4]);
        records[0] = [faces, u32::from(draw.raster.last_pixel), 0, 0];

        // A device-only element cannot be compacted by scanning it on the
        // host. Reserve one slot per ordinal and fetch each field on the GPU.
        let device = draw.indices.is_some_and(|i| i.data.host().is_none())
            || draw.streams.iter().any(|s| s.data.host().is_none());
        let compacted = draw.indices.filter(|_| !device);
        let mut total = len;
        let mut remap = HashMap::new();
        let mut vertices = Vec::new();
        for face in 0..faces {
            // Native strips retain vertex i as the provoking vertex even on odd faces.
            let order = match draw.primitive {
                Assembly::Triangles => [3 * face, 3 * face + 1, 3 * face + 2],
                _ if face % 2 == 0 => [face, face + 1, face + 2],
                _ => [face, face + 2, face + 1],
            };
            for (lane, ordinal) in order.into_iter().enumerate() {
                let compact = if let Some(elements) = compacted {
                    let vertex =
                        indexed_vertex(elements, draw.range.start + ordinal, draw.base_vertex)?;
                    if let Some(&v) = remap.get(&vertex) {
                        v
                    } else {
                        let local =
                            u32::try_from(vertices.len()).map_err(|_| RenderError::OutOfMemory)?;
                        remap.try_reserve(1).map_err(|_| RenderError::OutOfMemory)?;
                        vertices
                            .try_reserve(1)
                            .map_err(|_| RenderError::OutOfMemory)?;
                        vertices.push(vertex);
                        remap.insert(vertex, local);
                        local
                    }
                } else {
                    ordinal
                };
                records[table + face as usize][lane] = compact;
            }
        }
        for (j, attr) in fields.iter().enumerate() {
            let stream = draw
                .streams
                .iter()
                .find(|s| s.slot == u32::from(attr.field.stream))
                .ok_or(RenderError::InvalidCall)?;
            let entries = if stream.stride == 0 {
                1
            } else if stream.per_instance {
                draw.instances as usize
            } else if compacted.is_some() {
                vertices.len()
            } else {
                count as usize
            };
            if total as u64 + entries as u64 > budget {
                return Err(RenderError::OutOfMemory);
            }
            records[1 + j] = [
                total as u32,
                u32::from(stream.per_instance),
                u32::from(stream.stride != 0),
                0,
            ];
            total += entries;
            if device {
                continue;
            }
            records
                .try_reserve_exact(entries)
                .map_err(|_| RenderError::OutOfMemory)?;
            let sequential = if stream.stride == 0 || stream.per_instance {
                0
            } else {
                draw.range.start
            };
            let mut remapped =
                (draw.indices.is_some() && stream.stride != 0 && !stream.per_instance)
                    .then(|| vertices.iter().copied());
            for i in 0..entries as u32 {
                let index = match &mut remapped {
                    Some(v) => v.next().ok_or(RenderError::InvalidCall)?,
                    None => sequential + i,
                };
                let at = u64::from(stream.byte_offset)
                    + u64::from(index) * u64::from(stream.stride)
                    + u64::from(attr.field.offset);
                let bytes = stream
                    .data
                    .host()
                    .ok_or(RenderError::Unsupported)?
                    .get(usize::try_from(at).map_err(|_| RenderError::InvalidCall)?..)
                    .ok_or(RenderError::InvalidCall)?;
                let element = bytes
                    .get(..usize::from(attr.field.format.bytes()))
                    .ok_or(RenderError::InvalidCall)?;
                // Some adapters expose half-float vertex fetch without shader half unpack.
                if matches!(
                    attr.field.format,
                    crate::shaders::AttributeFormat::Float16Two
                        | crate::shaders::AttributeFormat::Float16Four
                ) {
                    let value = attr
                        .field
                        .format
                        .unpack(element)
                        .map_err(|_| RenderError::InvalidCall)?;
                    records.push(value.map(f32::to_bits));
                    continue;
                }
                let mut value = [0; 4];
                for (word, bytes) in value.iter_mut().zip(element.chunks_exact(4)) {
                    *word = u32::from_le_bytes(bytes.try_into().unwrap());
                }
                records.push(value);
            }
        }
        Ok(Self {
            records,
            instances,
            total: total as u32,
        })
    }
}

pub(super) fn mode(draw: &Draw) -> Option<FillMode> {
    (draw.raster.fill != FillMode::Solid
        && matches!(
            draw.primitive,
            Assembly::Triangles | Assembly::TriangleStrip
        ))
    .then_some(draw.raster.fill)
}
fn indexed_vertex(elements: &Elements, ordinal: u32, base: i32) -> Result<u32, RenderError> {
    let width = match elements.format {
        IndexWidth::U16 => 2,
        IndexWidth::U32 => 4,
    };
    let offset = u64::from(elements.byte_offset) + u64::from(ordinal) * width;
    let start = usize::try_from(offset).map_err(|_| RenderError::InvalidCall)?;
    let bytes = elements
        .data
        .host()
        .ok_or(RenderError::Unsupported)?
        .get(start..)
        .and_then(|s| s.get(..width as usize))
        .ok_or(RenderError::InvalidCall)?;
    let index = match elements.format {
        IndexWidth::U16 => u32::from(u16::from_le_bytes(bytes.try_into().unwrap())),
        IndexWidth::U32 => u32::from_le_bytes(bytes.try_into().unwrap()),
    };
    u32::try_from(i64::from(index) + i64::from(base)).map_err(|_| RenderError::InvalidCall)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        graphics::programmable::{Raster, Stream},
        shaders::{PipelineShader, ShaderUniforms, VertexLayout},
    };
    use std::rc::Rc;
    #[test]
    fn relative_indices_and_instances_address_separate_fields_within_the_allocation_limit() {
        let layout = VertexLayout::from_d3d9(&[
            0, 0, 0, 0, 2, 0, 0, 0, // float3 position
            1, 0, 0, 0, 4, 0, 10, 0, // per-instance d3dcolor
            255, 0, 0, 0, 17, 0, 0, 0,
        ])
        .unwrap();
        let shader = Rc::new(PipelineShader::assemble(None, None, &layout).unwrap());
        let bank = Rc::new(ShaderUniforms::default());
        let bytes = |values: &[u32]| {
            crate::graphics::modern::BufferData::Host(
                values
                    .iter()
                    .flat_map(|v| v.to_le_bytes())
                    .collect::<Rc<[u8]>>(),
            )
        };
        let indices = Elements {
            data: bytes(&[0, 0, 13, 12, 16, 15]),
            byte_offset: 4,
            format: IndexWidth::U32,
        };
        let streams = [
            Stream {
                slot: 0,
                data: bytes(&(0..15).collect::<Vec<_>>()),
                byte_offset: 0,
                stride: 12,
                per_instance: false,
            },
            Stream {
                slot: 1,
                data: bytes(&[0, 0x11223344, 0x55667788]),
                byte_offset: 4,
                stride: 4,
                per_instance: true,
            },
        ];
        let draw = Draw {
            colors: &[],
            depth: None,
            shader: &shader,
            registers: [&bank, &bank],
            fixed: None,
            streams: &streams,
            indices: Some(&indices),
            primitive: Assembly::TriangleStrip,
            range: 1..5,
            base_vertex: -12,
            instances: 2,
            textures: &[],
            raster: Raster {
                fill: FillMode::Wireframe,
                ..Default::default()
            },
            viewport: None,
            points: None,
            scissor: None,
            stencil_reference: 0,
            blend_constant: None,
        };
        assert_eq!(mode(&draw), Some(FillMode::Wireframe));
        let faces = Faces::gather(&draw, 176).unwrap();
        assert_eq!(faces.instances, 4);
        assert_eq!(faces.records.len(), 11);
        assert_eq!(faces.total, 11);
        assert_eq!(&faces.records[3..5], &[[0, 1, 2, 0], [1, 3, 2, 0]]);
        assert_eq!(
            &faces.records[5..9],
            &[[3, 4, 5, 0], [0, 1, 2, 0], [12, 13, 14, 0], [9, 10, 11, 0]]
        );
        assert_eq!(faces.records[9][0], 0x11223344);
        assert_eq!(faces.records[10][0], 0x55667788);
        let resident = Elements {
            data: crate::graphics::modern::BufferData::Device(
                crate::graphics::modern::BufferMemory::zeroed(indices.data.size()),
            ),
            ..indices.clone()
        };
        let draw = Draw {
            indices: Some(&resident),
            ..draw
        };
        let gpu = Faces::gather(&draw, 176).unwrap();
        assert_eq!(gpu.total, 11);
        assert_eq!(gpu.records, faces.records[..5]);
        assert!(matches!(
            Faces::gather(&draw, 175),
            Err(RenderError::OutOfMemory)
        ));
    }
}
