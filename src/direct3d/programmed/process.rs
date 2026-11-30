use super::{
    BufferType, DeviceViewport, Error, Handle, LockFlags, LockKind, Pool, Result, Session, Usage,
    draw::fvf_declaration,
};
use crate::direct3d::{
    Viewport, ViewportProjection,
    vertices::{IDENTITY, InputVertex, Transform, TransformCache},
};
use crate::graphics::Graphics;
use crate::shaders::{SemanticUsage, VertexResult};
mod attribute;
mod sampling;
use attribute::{attribute, component_mask, write_attribute};

type Vector = [f32; 4];

pub(super) struct ProcessVertices {
    pub source_start: u32,
    pub destination_index: u32,
    pub count: u32,
    pub destination: Handle,
    pub output_declaration: Option<Handle>,
    pub flags: u32,
}

impl Session {
    pub(super) fn create_vertex_buffer(
        &mut self,
        graphics: &mut Graphics,
        device: Handle,
        size: u32,
        fvf: u32,
        pool: Pool,
        usage: Usage,
    ) -> Result<Handle> {
        if fvf != 0 {
            fvf_declaration(fvf)?;
        }
        let handle = self.create_buffer(graphics, device, size, BufferType::Vertex, pool, usage)?;
        self.buffer_mut(handle, device)?.vertex_fvf = fvf;
        Ok(handle)
    }

    pub(super) fn process_vertices(
        &mut self,
        graphics: &mut Graphics,
        owner: Handle,
        request: ProcessVertices,
    ) -> Result<()> {
        let ProcessVertices {
            source_start,
            destination_index,
            count,
            destination,
            output_declaration,
            flags,
        } = request;
        let device = self.device(owner)?;
        device.state.check()?;
        let resource = self.resource(destination, owner)?;
        let lock = LockFlags(flags & !1);
        if lock.has(LockFlags::READ_ONLY) {
            return Err(Error::INVALID_CALL);
        }
        lock.validate(LockKind::Buffer, resource.pool, resource.usage)?;
        let flags = flags & 1;
        let bindings = &device.bindings;
        let buffer = self.buffer(destination, owner)?;
        let buffer_layout = fvf_declaration(buffer.vertex_fvf).map_err(|_| Error::INVALID_CALL)?;
        let shader = bindings
            .vertex_shader
            .map(|handle| self.shader(owner, handle))
            .transpose()?;
        let output = if let Some(declaration) = output_declaration {
            self.declaration(owner, declaration)?.as_ref()
        } else {
            if shader.is_some_and(|s| s.major() >= 3) {
                return Err(Error::INVALID_CALL);
            }
            &buffer_layout
        };
        if output.needs_tessellation() || output.elements().iter().any(|e| e.stream != 0) {
            return Err(Error::INVALID_CALL);
        }
        let stride = output
            .elements()
            .last()
            .map(|e| e.offset + e.format.size())
            .ok_or(Error::INVALID_CALL)?;
        let last = destination_index
            .checked_add(count)
            .ok_or(Error::INVALID_CALL)?;
        let start = destination_index
            .checked_mul(stride)
            .ok_or(Error::INVALID_CALL)?;
        let end = last.checked_mul(stride).ok_or(Error::INVALID_CALL)?;
        let mut bytes = buffer
            .vertex_bytes()?
            .get(start as usize..end as usize)
            .ok_or(Error::INVALID_CALL)?
            .to_vec();
        if lock.has(LockFlags::DISCARD) {
            bytes.fill(0);
        }
        let input_fvf;
        let layout = if let Some(handle) = bindings.declaration {
            self.declaration(owner, handle)?.as_ref()
        } else {
            input_fvf = fvf_declaration(bindings.fvf.ok_or(Error::INVALID_CALL)?)?;
            &input_fvf
        };
        if layout.needs_tessellation() {
            return Err(Error::INVALID_CALL);
        }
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
            if stream.stride != 0 && elem.offset + size > stream.stride {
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
            let register = shader
                .and_then(|shader| (0..16).find(|&i| shader.vertex_input(layout, i) == Some(elem)));
            streams.push((elem, stream.stride as usize, data, register));
        }
        let mut samplers: [Option<sampling::Sampler>; 4] = Default::default();
        if let Some(shader) = shader {
            for (slot, entry) in samplers.iter_mut().enumerate() {
                if let Some(dimension) = shader.vertex_sample_dimension(slot as u32) {
                    let handle = bindings.textures[16 + slot].ok_or(Error::INVALID_CALL)?;
                    let resource = self.resource(handle, owner)?;
                    if !resource.pool.gpu_visible() {
                        return Err(Error::INVALID_CALL);
                    }
                    *entry = Some(sampling::Sampler::read(
                        graphics,
                        self.image(handle, owner)?,
                        dimension,
                        bindings.samplers[16 + slot],
                        device.palettes.get(bindings.current_palette),
                    )?);
                }
            }
        }
        let program = shader.map(|s| s.software_vertices());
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
            for &(elem, step, data, register) in &streams {
                let value = attribute(elem.format, &data[vertex_index * step..]);
                if let Some(i) = register {
                    regs[i as usize] = value;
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
            let result = if let Some(program) = &program {
                let result = program
                    .run(&regs, &bindings.vertex_constants, |slot, uv| {
                        samplers[slot as usize]
                            .as_ref()
                            .expect("validated sampler")
                            .sample(uv)
                    })
                    .map_err(super::draw::shader_error)?;
                position = project(result.position, view, bindings.clipping);
                result
            } else {
                let lit = fixed.lighting && input.normal.is_some() && !input.transformed;
                let src_color = [input.diffuse.is_some(), input.specular.is_some()];
                let processed = fixed.process(input).map_err(|_| Error::INVALID_CALL)?;
                position = project(processed.clip, view, bindings.clipping);
                VertexResult {
                    declared: vec![],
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
                let slot = elem.semantic.index as usize;
                if flags == 0
                    && let Some((input, step, bytes, _)) = streams
                        .iter()
                        .find(|(input, _, _, _)| input.semantic == elem.semantic)
                {
                    write_attribute(
                        elem.format,
                        dst,
                        attribute(input.format, &bytes[vertex_index * step..]),
                        component_mask(input.format),
                    );
                }
                if let Some((_, value, mask)) =
                    result.declared.iter().find(|o| o.0 == elem.semantic)
                {
                    write_attribute(elem.format, dst, *value, *mask);
                    continue;
                }
                let (value, mask) = match elem.semantic.usage {
                    SemanticUsage::Position | SemanticUsage::PositionT if slot == 0 => {
                        (position, 15)
                    }
                    SemanticUsage::PointSize if slot == 0 => (
                        result.point_size.map_or([0.; 4], |v| [v; 4]),
                        u8::from(result.point_size.is_some()),
                    ),
                    SemanticUsage::Fog if slot == 0 => (
                        result.fog.map_or([0.; 4], |v| [v; 4]),
                        u8::from(result.fog.is_some()),
                    ),
                    SemanticUsage::Color if slot < 2 => {
                        let mut mask = result.color_masks[slot];
                        let mut color = result.colors[slot];
                        if slot == 1
                            && let Some(fog) = result.fog
                        {
                            mask |= 8;
                            color[3] = fog;
                        }
                        (color, mask)
                    }
                    SemanticUsage::TexCoord if slot < 8 => {
                        (result.textures[slot], result.texture_masks[slot])
                    }
                    _ => ([0.; 4], 0),
                };
                write_attribute(elem.format, dst, value, mask);
            }
        }
        if count != 0 {
            let lease = self.lock_buffer(graphics, owner, destination, start, end - start, lock)?;
            if let Err(error) = self.unlock_buffer(graphics, owner, destination, lease.token, bytes)
            {
                self.buffer_mut(destination, owner)?
                    .cancel_lease(destination);
                return Err(error);
            }
        }
        Ok(())
    }
}

fn project([x, y, z, w]: Vector, view: DeviceViewport, clipping: bool) -> Vector {
    if w == 0. || clipping && (x.abs() > w || y.abs() > w || !(0.0..=w).contains(&z)) {
        return [x, y, z, w];
    }
    [
        view.x as f32 + (1. + x / w) * (0.5 * view.width as f32),
        view.y as f32 + (1. - y / w) * (0.5 * view.height as f32),
        view.min_depth + z / w * (view.max_depth - view.min_depth),
        w.recip(),
    ]
}
