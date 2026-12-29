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
        let (mut dims, params) = match op {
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
        let pipeline = self.program.gather.get_or_init(|| {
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
                    entry_point: Some("gather"),
                    compilation_options: Default::default(),
                    cache: None,
                })
        });
        let uniforms = self
            .device
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("D3D9 gather parameters"),
                contents: bytemuck::cast_slice(&[dims, params]),
                usage: wgpu::BufferUsages::UNIFORM,
            });
        let output = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("D3D9 gathered geometry"),
            size: u64::from(size),
            usage: wgpu::BufferUsages::INDEX
                | wgpu::BufferUsages::VERTEX
                | wgpu::BufferUsages::STORAGE,
            mapped_at_creation: false,
        });
        let buffers = [&source, &output, &uniforms];
        let group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &pipeline.get_bind_group_layout(0),
            entries: &std::array::from_fn::<_, 3, _>(|i| wgpu::BindGroupEntry {
                binding: i as u32,
                resource: buffers[i].as_entire_binding(),
            }),
        });
        let mut encoder = self.device.create_command_encoder(&Default::default());
        {
            let mut pass = encoder.begin_compute_pass(&Default::default());
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, &group, &[]);
            pass.dispatch_workgroups(x, y, 1);
        }
        self.queue.submit([encoder.finish()]);
        self.adopt_buffer_memory(output, size)
    }
}
