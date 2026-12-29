use super::{Renderer, Result, grid::grid};
use crate::graphics::{CountedIndirect, RenderError, modern::BufferMemory};
use std::num::NonZeroU64;
use wgpu::util::DeviceExt;

#[derive(Default)]
pub(super) struct Normalizer {
    pipeline: Option<wgpu::ComputePipeline>,
    scratch: Option<BufferMemory>,
    mesh_children: Option<wgpu::ComputePipeline>,
    project: Option<wgpu::ComputePipeline>,
}

impl Renderer {
    /// Count and argument buffers may be independently reserved. Resolve each
    /// after earlier GPU writes, retaining byte offsets for dense bindings.
    pub(super) fn indirect_binding(
        &mut self,
        memory: &BufferMemory,
        offset: u64,
        size: u64,
    ) -> Result<(wgpu::Buffer, u64)> {
        if memory.tiled_resource().is_none() {
            return Ok((self.realize_buffer_memory(memory)?, offset));
        }
        let offset = u32::try_from(offset).map_err(|_| RenderError::InvalidCall)?;
        let size = u32::try_from(size).map_err(|_| RenderError::InvalidCall)?;
        let window = self.gather_tiled_buffer(memory, offset, size)?;
        Ok((self.realize_buffer_memory(&window)?, 0))
    }

    pub(super) fn assign_mesh_children(
        &mut self,
        batch: &crate::graphics::modern::MeshChildren<'_>,
    ) -> Result<()> {
        if batch.stride < 16
            || !batch.stride.is_multiple_of(16)
            || !batch.parents.size().is_multiple_of(batch.stride)
            || !batch.children.size().is_multiple_of(16)
            || batch.parent_grid.size() < 16
            || batch.arguments.size() < 16
        {
            return Err(RenderError::InvalidCall);
        }
        self.flush()?;
        let parents = self.realize_buffer_memory(batch.parents)?;
        let grid = self.realize_buffer_memory(batch.parent_grid)?;
        let children = self.realize_buffer_memory(batch.children)?;
        let arguments = self.realize_buffer_memory(batch.arguments)?;
        let params = self
            .device
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("Mesh child window"),
                contents: bytemuck::cast_slice(&[batch.stride / 16, batch.first]),
                usage: wgpu::BufferUsages::UNIFORM,
            });
        let pipeline = self.indirect.mesh_children.get_or_insert_with(|| {
            let module = self
                .device
                .create_shader_module(wgpu::ShaderModuleDescriptor {
                    label: Some("Mesh child scan"),
                    source: wgpu::ShaderSource::Wgsl(super::grid::MESH_CHILDREN.into()),
                });
            self.device
                .create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                    label: Some("Mesh child scan"),
                    layout: None,
                    module: &module,
                    entry_point: Some("assign"),
                    compilation_options: Default::default(),
                    cache: None,
                })
        });
        let group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Mesh parent and child records"),
            layout: &pipeline.get_bind_group_layout(0),
            entries: &[
                binding(0, &parents, 0, batch.parents.size().into()),
                binding(1, &grid, 0, 16),
                binding(2, &children, 0, batch.children.size().into()),
                binding(3, &arguments, 0, 16),
                binding(4, &params, 0, 8),
            ],
        });
        let mut encoder = self.device.create_command_encoder(&Default::default());
        {
            let mut pass = encoder.begin_compute_pass(&Default::default());
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, &group, &[]);
            pass.dispatch_workgroups(1, 1, 1);
        }
        self.queue.submit([encoder.finish()]);
        self.mark_buffer_memory_written(batch.children);
        self.mark_buffer_memory_written(batch.arguments);
        Ok(())
    }

    pub(super) fn project_indirect(
        &mut self,
        view: crate::graphics::IndirectView<'_>,
    ) -> Result<()> {
        if view
            .offset
            .checked_add(8)
            .is_none_or(|end| end > view.args.size())
            || view
                .start
                .checked_add(view.bytes)
                .is_none_or(|end| end > view.buffer.size())
            || !(view.start | view.offset | view.scratch.size()).is_multiple_of(4)
            || view.scratch.id() == view.buffer.id()
            || view.args.id() == view.scratch.id()
            || view.write_back && view.args.id() == view.buffer.id()
        {
            return Err(RenderError::InvalidCall);
        }
        let words = view.scratch.size().min(view.bytes) / 4;
        if words == 0 {
            return Ok(());
        }
        let [x, y] = grid(words, self.limits.max_compute_workgroups_per_dimension)?;
        self.flush()?;
        let (args, offset) = self.indirect_binding(view.args, view.offset.into(), 8)?;
        let align = u64::from(self.limits.min_storage_buffer_offset_alignment);
        let base = offset / align * align;
        let buffer = self.realize_buffer_memory(view.buffer)?;
        let scratch = self.realize_buffer_memory(view.scratch)?;
        let (src, dst, target) = if view.write_back {
            (&scratch, &buffer, view.buffer)
        } else {
            (&buffer, &scratch, view.scratch)
        };
        let params = self
            .device
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("Root descriptor range"),
                contents: bytemuck::cast_slice(&[
                    view.base as u32,
                    (view.base >> 32) as u32,
                    ((offset - base) / 4) as u32,
                    if view.constant { 255 } else { 3 },
                    view.start / 4,
                    view.bytes,
                    view.scratch.size() / 4,
                    u32::from(view.write_back),
                ]),
                usage: wgpu::BufferUsages::UNIFORM,
            });
        let pipeline = self.indirect.project.get_or_insert_with(|| {
            let module = self
                .device
                .create_shader_module(wgpu::include_wgsl!("indirect_view.wgsl"));
            self.device
                .create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                    label: Some("Indirect root descriptor"),
                    layout: None,
                    module: &module,
                    entry_point: Some("project"),
                    compilation_options: Default::default(),
                    cache: None,
                })
        });
        let group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Indirect descriptor views"),
            layout: &pipeline.get_bind_group_layout(0),
            entries: &[
                binding(0, &args, base, offset - base + 8),
                binding(1, src, 0, src.size()),
                binding(2, dst, 0, dst.size()),
                binding(3, &params, 0, 32),
            ],
        });
        let mut encoder = self.device.create_command_encoder(&Default::default());
        {
            let mut pass = encoder.begin_compute_pass(&Default::default());
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, &group, &[]);
            pass.dispatch_workgroups(x, y, 1);
        }
        self.queue.submit([encoder.finish()]);
        self.mark_buffer_memory_written(target);
        Ok(())
    }

    pub(super) fn pack_indirect(
        &mut self,
        span: CountedIndirect<'_>,
        mesh: Option<(u32, u32)>,
    ) -> Result<BufferMemory> {
        let CountedIndirect {
            source,
            offset,
            stride,
            count,
            count_offset,
            first,
            records,
            width,
        } = span;
        if !matches!(width, 12 | 16 | 20)
            || stride < width
            || records == 0
            || !(stride | offset | count_offset).is_multiple_of(4)
            || first.checked_add(records).is_none()
        {
            return Err(RenderError::InvalidCall);
        }
        let alignment = u64::from(self.limits.min_storage_buffer_offset_alignment);
        let range = |buffer: &BufferMemory, offset: u32, size: u64| {
            let base = u64::from(offset) / alignment * alignment;
            let delta = u64::from(offset) - base;
            let bytes = delta.checked_add(size).ok_or(RenderError::InvalidCall)?;
            if base
                .checked_add(bytes)
                .is_none_or(|end| end > u64::from(buffer.size()))
            {
                return Err(RenderError::InvalidCall);
            }
            if bytes > self.limits.max_storage_buffer_binding_size {
                return Err(RenderError::Unsupported);
            }
            Ok((base, bytes, (delta / 4) as u32))
        };
        let input_size = u64::from(records - 1) * u64::from(stride) + u64::from(width);
        let (src_base, src_size, src_word) = range(source, offset, input_size)?;
        let (cnt_base, cnt_size, cnt_word) = range(count, count_offset, 4)?;
        let (outputs, bytes) = if let Some((capacity, windows)) = mesh {
            if records != 1
                || width != 12
                || !(1..=65535).contains(&capacity)
                || !(1..=(1u32 << 22).div_ceil(capacity)).contains(&windows)
            {
                return Err(RenderError::InvalidCall);
            }
            (windows, 32)
        } else {
            (records, width)
        };
        let size = outputs.checked_mul(bytes).ok_or(RenderError::InvalidCall)?;
        let [x, y] = grid(outputs, self.limits.max_compute_workgroups_per_dimension)?;
        if u64::from(size) > self.limits.max_storage_buffer_binding_size {
            return Err(RenderError::Unsupported);
        }

        // Finish ordered producers and all prior consumers before reusing the packing window.
        self.flush()?;
        let (src, src_base) = self.indirect_binding(source, src_base, src_size)?;
        let (cnt, cnt_base) = self.indirect_binding(count, cnt_base, cnt_size)?;
        let scratch = &mut self.indirect.scratch;
        if scratch
            .as_ref()
            .is_none_or(|buffer| buffer.size() < size || !buffer.is_uniquely_owned())
        {
            *scratch = Some(BufferMemory::zeroed(size));
        }
        let output = scratch.as_ref().unwrap().clone();
        let dst = self.realize_buffer_memory(&output)?;
        let params = self
            .device
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("Indirect count window"),
                contents: bytemuck::cast_slice(&[
                    src_word,
                    stride / 4,
                    cnt_word,
                    first,
                    outputs,
                    width / 4,
                    mesh.map_or(0, |(capacity, _)| capacity),
                ]),
                usage: wgpu::BufferUsages::UNIFORM,
            });
        let pipeline = self.indirect.pipeline.get_or_insert_with(|| {
            let module = self
                .device
                .create_shader_module(wgpu::ShaderModuleDescriptor {
                    label: Some("Indirect count"),
                    source: wgpu::ShaderSource::Wgsl(super::grid::INDIRECT.into()),
                });
            self.device
                .create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                    label: Some("Indirect count"),
                    layout: None,
                    module: &module,
                    entry_point: Some("pack"),
                    compilation_options: Default::default(),
                    cache: None,
                })
        });
        let group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Indirect count resources"),
            layout: &pipeline.get_bind_group_layout(0),
            entries: &[
                binding(0, &src, src_base, src_size),
                binding(1, &cnt, cnt_base, cnt_size),
                binding(2, &dst, 0, u64::from(size)),
                binding(3, &params, 0, params.size()),
            ],
        });
        let mut encoder = self.device.create_command_encoder(&Default::default());
        {
            let mut pass = encoder.begin_compute_pass(&Default::default());
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, &group, &[]);
            pass.dispatch_workgroups(x, y, 1);
        }
        self.queue.submit([encoder.finish()]);
        self.mark_buffer_memory_written(&output);
        Ok(output)
    }
}

fn binding(
    binding: u32,
    buffer: &wgpu::Buffer,
    offset: u64,
    size: u64,
) -> wgpu::BindGroupEntry<'_> {
    wgpu::BindGroupEntry {
        binding,
        resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
            buffer,
            offset,
            size: NonZeroU64::new(size),
        }),
    }
}
