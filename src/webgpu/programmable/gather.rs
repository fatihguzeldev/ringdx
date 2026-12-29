use super::{Renderer, Result};
use crate::graphics::{
    RenderError,
    programmable::{BufferData, BufferMemory, Draw, Gather, IndexWidth},
};
use wgpu::util::DeviceExt;

enum Auxiliary<'a> {
    Patch(&'a wgpu::Buffer),
    Polygon(&'a wgpu::Buffer),
}

impl Renderer {
    pub(super) fn gather_geometry(
        &mut self,
        input: &BufferMemory,
        op: Gather,
    ) -> Result<BufferMemory> {
        let mut patch = None;
        let mut extra = [0; 4];
        let (dims, params) = match op {
            Gather::Patch {
                weights,
                output,
                offset,
                stride,
                destination,
                pitch,
                format,
                method,
            } => {
                if pitch == 0
                    || (offset | stride | destination | pitch) & 3 != 0
                    || output.size() == 0
                    || !output.size().is_multiple_of(pitch)
                    || format as u32 > 7
                    || method > 3
                    || destination
                        .checked_add(if method != 0 {
                            12
                        } else {
                            u32::from(format.bytes())
                        })
                        .is_none_or(|end| end > pitch)
                    || input.id() == output.id()
                    || output.id() == weights.id()
                {
                    return Err(RenderError::InvalidCall);
                }
                let count = output.size() / pitch;
                let terms = weights.size() / 16 / count;
                if !(1..=36).contains(&terms) || terms * count * 16 != weights.size() {
                    return Err(RenderError::InvalidCall);
                }
                extra = [destination / 4, pitch / 4, terms, 0];
                patch = Some((weights, output));
                (
                    [count, 0, 0, 0],
                    [offset / 4, stride / 4, format as u32, u32::from(method)],
                )
            }
            Gather::Indices {
                first,
                count,
                format,
                valid,
                base,
                fan,
            } => {
                let width = if format == IndexWidth::U16 { 2 } else { 4 };
                if valid.is_empty()
                    || valid.start.checked_add_signed(base).is_none()
                    || valid.end.checked_add_signed(base).is_none()
                    || first
                        .checked_add(count)
                        .is_none_or(|end| end > input.size() / width)
                {
                    return Err(RenderError::InvalidCall);
                }
                let words = if fan {
                    count
                        .checked_sub(2)
                        .and_then(|n| n.checked_mul(3))
                        .ok_or(RenderError::InvalidCall)?
                } else {
                    count
                };
                (
                    [words, 0, width, u32::from(fan)],
                    [first, valid.start, valid.end, base as u32],
                )
            }
            Gather::Repeat {
                offset,
                stride,
                bytes,
                count,
                divisor,
            } => {
                if divisor == 0
                    || bytes == 0
                    || count == 0
                    || (offset | stride | bytes) & 3 != 0
                    || u64::from(offset)
                        + u64::from((count - 1) / divisor) * u64::from(stride)
                        + u64::from(bytes)
                        > u64::from(input.size())
                {
                    return Err(RenderError::InvalidCall);
                }
                let words = count
                    .checked_mul(bytes / 4)
                    .ok_or(RenderError::OutOfMemory)?;
                (
                    [words, 0, 0, 0],
                    [offset / 4, stride / 4, bytes / 4, divisor],
                )
            }
        };
        let size = dims[0].checked_mul(4).ok_or(RenderError::OutOfMemory)?;
        let limit = self
            .limits
            .max_buffer_size
            .min(self.limits.max_storage_buffer_binding_size);
        if u64::from(input.size())
            .next_multiple_of(4)
            .max(u64::from(size))
            > limit
            || self.limits.max_storage_buffers_per_shader_stage < 2
        {
            return Err(RenderError::Unsupported);
        }
        self.flush()?;
        let source = self.realize_buffer_memory(input)?;
        let patch_buffers = if let Some((weights, output)) = &patch {
            if u64::from(weights.size().max(output.size())) > limit
                || self.limits.max_storage_buffers_per_shader_stage < 3
            {
                return Err(RenderError::Unsupported);
            }
            Some((
                self.realize_buffer_memory(weights)?,
                self.realize_buffer_memory(output)?,
            ))
        } else {
            None
        };
        let output = if let Some((_, buffer)) = &patch_buffers {
            buffer.clone()
        } else {
            self.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("D3D9 gathered geometry"),
                size: u64::from(size),
                usage: wgpu::BufferUsages::INDEX
                    | wgpu::BufferUsages::VERTEX
                    | wgpu::BufferUsages::STORAGE,
                mapped_at_creation: false,
            })
        };
        self.dispatch_geometry(
            &source,
            &output,
            [dims, params, extra],
            patch_buffers.as_ref().map(|p| Auxiliary::Patch(&p.0)),
        )?;
        if let Some((_, output)) = patch {
            self.mark_buffer_memory_written(&output);
            return Ok(output);
        }
        self.adopt_buffer_memory(output, size)
    }

    fn dispatch_geometry(
        &self,
        source: &wgpu::Buffer,
        output: &wgpu::Buffer,
        [mut dims, params, extra]: [[u32; 4]; 3],
        auxiliary: Option<Auxiliary<'_>>,
    ) -> Result<()> {
        let [x, y] =
            crate::webgpu::grid::grid(dims[0], self.limits.max_compute_workgroups_per_dimension)?;
        dims[1] = x * 64;
        let (cache, entry, other) = match auxiliary {
            Some(Auxiliary::Patch(w)) => (&self.program.patch, "patch_field", Some(w)),
            Some(Auxiliary::Polygon(i)) => (&self.program.polygon_fetch, "fetch_field", Some(i)),
            None => (&self.program.gather, "gather", None),
        };
        let pipeline = cache.get_or_init(|| {
            let module = self
                .device
                .create_shader_module(wgpu::ShaderModuleDescriptor {
                    label: Some("D3D9 geometry gather"),
                    source: wgpu::ShaderSource::Wgsl(include_str!("gather.wgsl").into()),
                });
            self.device
                .create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                    label: Some("D3D9 geometry gather"),
                    layout: None,
                    module: &module,
                    entry_point: Some(entry),
                    compilation_options: Default::default(),
                    cache: None,
                })
        });
        let uniforms = self
            .device
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("D3D9 gather parameters"),
                contents: bytemuck::cast_slice(&[dims, params, extra]),
                usage: wgpu::BufferUsages::UNIFORM,
            });
        let buffers = [source, output, &uniforms, other.unwrap_or(source)];
        let entries = std::array::from_fn::<_, 4, _>(|i| wgpu::BindGroupEntry {
            binding: i as u32,
            resource: buffers[i].as_entire_binding(),
        });
        let group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &pipeline.get_bind_group_layout(0),
            entries: &entries[..3 + usize::from(other.is_some())],
        });
        let mut encoder = self.device.create_command_encoder(&Default::default());
        {
            let mut pass = encoder.begin_compute_pass(&Default::default());
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, &group, &[]);
            pass.dispatch_workgroups(x, y, 1);
        }
        self.queue.submit([encoder.finish()]);
        Ok(())
    }

    fn polygon_source(&mut self, data: &BufferData) -> Result<wgpu::Buffer> {
        if u64::from(data.size()).next_multiple_of(4) > self.limits.max_storage_buffer_binding_size
        {
            return Err(RenderError::Unsupported);
        }
        match data {
            BufferData::Device(memory) => self.realize_buffer_memory(memory),
            BufferData::Host(bytes) => Ok(self
                .program
                .geometry
                .bind(
                    &self.device,
                    &self.queue,
                    bytes,
                    0..bytes.len(),
                    &mut self.stats.geometry_bytes_uploaded,
                )
                .0),
        }
    }

    pub(super) fn gather_polygon(
        &mut self,
        draw: &Draw,
        faces: &super::polygon::Faces,
    ) -> Result<wgpu::Buffer> {
        use crate::shaders::AttributeFormat::{Float16Four, Float16Two};
        if self.limits.max_storage_buffers_per_shader_stage < 3 {
            return Err(RenderError::Unsupported);
        }
        self.flush()?;
        let indices = draw
            .indices
            .map(|i| self.polygon_source(&i.data))
            .transpose()?;
        let output = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("D3D9 polygon fields"),
            size: u64::from(faces.total) * 16,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let header = bytemuck::cast_slice(&faces.records);
        self.queue.write_buffer(&output, 0, header);
        self.stats.geometry_bytes_uploaded += header.len() as u64;
        for (j, attr) in draw.shader.inputs().iter().enumerate() {
            let stream = draw
                .streams
                .iter()
                .find(|s| s.slot == u32::from(attr.field.stream))
                .ok_or(RenderError::InvalidCall)?;
            let indexed = stream.stride != 0 && !stream.per_instance;
            let entries = if stream.stride == 0 {
                1
            } else if stream.per_instance {
                draw.instances
            } else {
                draw.range.end - draw.range.start
            };
            let width = match draw.indices.filter(|_| indexed).map(|i| i.format) {
                Some(IndexWidth::U16) => 2,
                Some(IndexWidth::U32) => 4,
                None => 0,
            };
            let start = stream
                .byte_offset
                .checked_add(u32::from(attr.field.offset))
                .ok_or(RenderError::InvalidCall)?;
            let source = self.polygon_source(&stream.data)?;
            let half = matches!(attr.field.format, Float16Two | Float16Four);
            self.dispatch_geometry(
                &source,
                &output,
                [
                    [entries, 0, width, u32::from(half)],
                    [
                        start / 4,
                        stream.stride / 4,
                        u32::from(attr.field.format.bytes()) / 4,
                        faces.records[1 + j][0],
                    ],
                    [
                        if indexed { draw.range.start } else { 0 },
                        draw.indices.map_or(0, |i| i.byte_offset),
                        draw.base_vertex as u32,
                        0,
                    ],
                ],
                Some(Auxiliary::Polygon(indices.as_ref().unwrap_or(&source))),
            )?;
        }
        Ok(output)
    }
}
