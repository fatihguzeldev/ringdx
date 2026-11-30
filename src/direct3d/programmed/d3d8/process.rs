use super::super::{DeviceViewport, Error, Handle, Result, Session, draw::fvf_declaration};
use crate::direct3d::{
    Viewport, ViewportProjection,
    vertices::{IDENTITY, InputVertex, Transform, TransformCache, argb},
};
use crate::graphics::Graphics;
use crate::shaders::{SemanticUsage, VertexFormat, VertexResult};

type Vector = [f32; 4];

impl Session {
    pub(super) fn process_vertices8(
        &mut self,
        graphics: &mut Graphics,
        owner: Handle,
        source_start: u32,
        dst: std::ops::Range<u32>,
        destination: Handle,
        flags: u32,
    ) -> Result<()> {
        let device = self.device(owner)?;
        device.state.check()?;
        if flags & !1 != 0 {
            return Err(Error::INVALID_CALL);
        }
        let bindings = &device.bindings;
        let buffer = self.buffer(destination, owner)?;
        let output = fvf_declaration(buffer.d3d8_fvf).map_err(|_| Error::INVALID_CALL)?;
        let stride = output
            .elements()
            .last()
            .map(|e| e.offset + e.format.size())
            .ok_or(Error::INVALID_CALL)?;
        let count = dst.end - dst.start;
        let start = dst.start.checked_mul(stride).ok_or(Error::INVALID_CALL)?;
        let end = dst.end.checked_mul(stride).ok_or(Error::INVALID_CALL)?;
        let mut bytes = buffer
            .vertex_bytes()?
            .get(start as usize..end as usize)
            .ok_or(Error::INVALID_CALL)?
            .to_vec();
        let input_fvf;
        let layout = if let Some(handle) = bindings.declaration {
            self.declaration(owner, handle)?.as_ref()
        } else {
            input_fvf = fvf_declaration(bindings.fvf.ok_or(Error::INVALID_CALL)?)?;
            &input_fvf
        };
        // Validate every stream span before publishing output, including aliases of the destination.
        let mut streams = Vec::with_capacity(layout.elements().len());
        for elem in layout.elements() {
            let stream = bindings
                .streams
                .get(elem.stream as usize)
                .copied()
                .flatten()
                .ok_or(Error::INVALID_CALL)?;
            let size = elem.format.size();
            if elem.offset + size > stream.stride {
                return Err(Error::INVALID_CALL);
            }
            let first = source_start
                .checked_mul(stream.stride)
                .and_then(|s| s.checked_add(stream.offset))
                .and_then(|s| s.checked_add(elem.offset))
                .ok_or(Error::INVALID_CALL)?;
            let len = if count == 0 {
                0
            } else {
                (count - 1)
                    .checked_mul(stream.stride)
                    .and_then(|n| n.checked_add(size))
                    .ok_or(Error::INVALID_CALL)?
            };
            let last = first.checked_add(len).ok_or(Error::INVALID_CALL)?;
            let data = self
                .buffer(stream.buffer, owner)?
                .vertex_bytes()?
                .get(first as usize..last as usize)
                .ok_or(Error::INVALID_CALL)?;
            streams.push((elem, stream.stride as usize, data));
        }
        let shader = bindings
            .vertex_shader
            .map(|handle| self.shader(owner, handle))
            .transpose()?;
        let lights = bindings.lighting.enabled_lights().collect::<Vec<_>>();
        let mut world = [IDENTITY; 6];
        world[0] = bindings.transforms.get(256)?;
        let view = bindings.viewport;
        let uniform = &bindings.lighting.uniform;
        let fixed = Transform {
            world: &world,
            view: bindings.transforms.get(2)?,
            projection: bindings.transforms.get(3)?,
            viewport: Viewport {
                x: view.x,
                y: view.y,
                width: view.width,
                height: view.height,
                min_depth: view.min_depth,
                max_depth: view.max_depth,
                projection: ViewportProjection::Standard,
            },
            width: view.width,
            height: view.height,
            lighting: uniform.flags[0] != 0,
            color_vertex: uniform.flags[1] != 0,
            local_viewer: uniform.flags[2] != 0,
            normalize_normals: uniform.flags[3] != 0,
            material_sources: uniform.sources,
            material: bindings.lighting.material,
            lights: &lights,
            ambient: uniform.scene_ambient,
            fog_mode: if bindings.raster.fog_enabled {
                bindings.fog.vertex
            } else {
                0
            },
            fog_start: bindings.fog.start,
            fog_end: bindings.fog.end,
            fog_density: bindings.fog.density,
            range_fog: bindings.fog.range,
            blend_weights: 0,
            cache: TransformCache::default(),
        };
        for (vertex_index, record) in bytes.chunks_exact_mut(stride as usize).enumerate() {
            let mut regs = [[0., 0., 0., 1.]; 16];
            let mut input = InputVertex::new(false, 3);
            let mut texture_masks = [0u8; 8];
            let mut point_size = None;
            for &(elem, step, data) in &streams {
                let value = attribute(elem.format, &data[vertex_index * step..])?;
                if let Some(register) = elem.register {
                    regs[register as usize] = value;
                }
                match elem.semantic.usage {
                    SemanticUsage::Position | SemanticUsage::PositionT
                        if elem.semantic.index == 0 =>
                    {
                        input.position = value;
                        input.transformed = elem.semantic.usage == SemanticUsage::PositionT;
                    }
                    SemanticUsage::Color if elem.semantic.index == 0 => input.diffuse = Some(value),
                    SemanticUsage::Color if elem.semantic.index == 1 => {
                        input.specular = Some(value)
                    }
                    SemanticUsage::PointSize => point_size = Some(value[0]),
                    SemanticUsage::Normal => input.normal = Some([value[0], value[1], value[2]]),
                    SemanticUsage::TexCoord if elem.semantic.index < 8 => {
                        input.texcoords[elem.semantic.index as usize] = value;
                        texture_masks[elem.semantic.index as usize] = component_mask(elem.format);
                    }
                    _ => {}
                }
            }
            let position;
            let result = if let Some(shader) = shader {
                let result = shader
                    .process_vertex_1(&regs, &bindings.vertex_constants.floats)
                    .map_err(super::shader_error)?;
                position = project(result.position, view);
                result
            } else {
                let lit = fixed.lighting && input.normal.is_some() && !input.transformed;
                let src_color = [input.diffuse.is_some(), input.specular.is_some()];
                let processed = fixed.process(input).map_err(|_| Error::INVALID_CALL)?;
                position = project(processed.clip, view);
                VertexResult {
                    position: processed.clip,
                    colors: [processed.vertex.diffuse, processed.vertex.specular],
                    color_masks: src_color
                        .map(|present| if lit || flags == 0 && present { 15 } else { 0 }),
                    textures: processed.vertex.texcoords,
                    texture_masks: if flags == 0 { texture_masks } else { [0; 8] },
                    fog: (fixed.fog_mode != 0).then_some(processed.vertex.fog),
                    point_size: point_size.filter(|_| flags == 0),
                }
            };
            for elem in output.elements() {
                let dst = &mut record[elem.offset as usize..][..elem.format.size() as usize];
                match elem.semantic.usage {
                    SemanticUsage::Position | SemanticUsage::PositionT => {
                        write_floats(dst, position, 15)
                    }
                    SemanticUsage::PointSize => {
                        if let Some(size) = result.point_size {
                            dst.copy_from_slice(&size.to_le_bytes());
                        }
                    }
                    SemanticUsage::Color => {
                        let slot = elem.semantic.index as usize;
                        let mut mask = result.color_masks[slot];
                        let mut color = result.colors[slot];
                        if slot == 1
                            && let Some(fog) = result.fog
                        {
                            mask |= 8;
                            color[3] = fog;
                        }
                        for (channel, lane) in [2, 1, 0, 3].into_iter().enumerate() {
                            if mask & (1 << lane) != 0 {
                                dst[channel] = (color[lane].clamp(0., 1.) * 255.).round() as u8;
                            }
                        }
                    }
                    SemanticUsage::TexCoord => {
                        let i = elem.semantic.index as usize;
                        write_floats(dst, result.textures[i], result.texture_masks[i]);
                    }
                    _ => return Err(Error::INVALID_CALL),
                }
            }
        }
        if count != 0 {
            self.buffer_mut(destination, owner)?
                .write_processed(graphics, start, &bytes)?;
        }
        Ok(())
    }
}

fn project([x, y, z, w]: Vector, view: DeviceViewport) -> Vector {
    if w == 0. || x.abs() > w || y.abs() > w || !(0.0..=w).contains(&z) {
        return [x, y, z, w];
    }
    [
        view.x as f32 + (1. + x / w) * (0.5 * view.width as f32),
        view.y as f32 + (1. - y / w) * (0.5 * view.height as f32),
        view.min_depth + z / w * (view.max_depth - view.min_depth),
        w.recip(),
    ]
}

fn component_mask(format: VertexFormat) -> u8 {
    match format {
        VertexFormat::Float1 => 1,
        VertexFormat::Float2 | VertexFormat::Short2 => 3,
        VertexFormat::Float3 => 7,
        _ => 15,
    }
}

fn attribute(format: VertexFormat, data: &[u8]) -> Result<Vector> {
    let mut value = [0., 0., 0., 1.];
    match format {
        VertexFormat::Float1
        | VertexFormat::Float2
        | VertexFormat::Float3
        | VertexFormat::Float4 => {
            for (dst, bytes) in value
                .iter_mut()
                .zip(data[..format.size() as usize].chunks_exact(4))
            {
                *dst = f32::from_le_bytes(bytes.try_into().unwrap());
            }
        }
        VertexFormat::Color => value = argb(u32::from_le_bytes(data[..4].try_into().unwrap())),
        VertexFormat::UByte4 => value = std::array::from_fn(|i| data[i] as f32),
        VertexFormat::Short2 | VertexFormat::Short4 => {
            for (dst, bytes) in value
                .iter_mut()
                .zip(data[..format.size() as usize].chunks_exact(2))
            {
                *dst = i16::from_le_bytes(bytes.try_into().unwrap()) as f32;
            }
        }
        _ => return Err(Error::INVALID_CALL),
    }
    Ok(value)
}
fn write_floats(output: &mut [u8], value: Vector, mask: u8) {
    for (i, bytes) in output.chunks_exact_mut(4).enumerate() {
        if mask & (1 << i) != 0 {
            bytes.copy_from_slice(&value[i].to_le_bytes());
        }
    }
}
