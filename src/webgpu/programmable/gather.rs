use super::{Renderer, Result};
use crate::graphics::{
    RenderError,
    programmable::{BufferMemory, Gather, IndexWidth},
};
use wgpu::util::DeviceExt;

impl Renderer {
    pub(super) fn gather_geometry(
        &mut self,
        input: &BufferMemory,
        op: Gather,
    ) -> Result<BufferMemory> {
        let mut patch = None;
        let mut extra = [0; 4];
        let (mut dims, params) = match op {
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
        let [x, y] =
            crate::webgpu::grid::grid(dims[0], self.limits.max_compute_workgroups_per_dimension)?;
        dims[1] = x * 64;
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
        let (cache, entry) = if patch.is_some() {
            (&self.program.patch, "patch_field")
        } else {
            (&self.program.gather, "gather")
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
        let buffers = [
            &source,
            &output,
            &uniforms,
            patch_buffers.as_ref().map_or(&source, |p| &p.0),
        ];
        let entries = std::array::from_fn::<_, 4, _>(|i| wgpu::BindGroupEntry {
            binding: i as u32,
            resource: buffers[i].as_entire_binding(),
        });
        let group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &pipeline.get_bind_group_layout(0),
            entries: &entries[..3 + usize::from(patch.is_some())],
        });
        let mut encoder = self.device.create_command_encoder(&Default::default());
        {
            let mut pass = encoder.begin_compute_pass(&Default::default());
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, &group, &[]);
            pass.dispatch_workgroups(x, y, 1);
        }
        self.queue.submit([encoder.finish()]);
        if let Some((_, output)) = patch {
            self.mark_buffer_memory_written(&output);
            return Ok(output);
        }
        self.adopt_buffer_memory(output, size)
    }
}
