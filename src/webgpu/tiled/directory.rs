use crate::{
    graphics::{RenderError, modern::Predicate},
    webgpu::{Renderer, Result},
};
use std::collections::HashMap;
use wgpu::util::DeviceExt;

pub(in crate::webgpu) struct Edit {
    pub word: u32,
    pub value: u32,
    pub predicate: Predicate,
}

pub(in crate::webgpu) struct Directory {
    buffer: wgpu::Buffer,
    size: u64,
    updates: Option<(wgpu::ComputePipeline, Vec<Update>)>,
}

struct Update {
    group: wgpu::BindGroup,
    workgroups: [u32; 2],
}

impl Directory {
    pub fn prepare(renderer: &mut Renderer, words: &[u32], edits: Vec<Edit>) -> Result<Self> {
        let contents = bytemuck::cast_slice(words);
        let size = contents.len() as u64;
        if size > renderer.limits.max_buffer_size
            || (!edits.is_empty() && size > renderer.limits.max_storage_buffer_binding_size)
        {
            return Err(RenderError::Unsupported);
        }
        let buffer = renderer
            .device
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("Direct3D tile page directory"),
                contents,
                usage: wgpu::BufferUsages::COPY_SRC
                    | if edits.is_empty() {
                        wgpu::BufferUsages::empty()
                    } else {
                        wgpu::BufferUsages::STORAGE
                    },
            });
        let updates = if edits.is_empty() {
            None
        } else {
            Some(Self::prepare_updates(renderer, &buffer, edits)?)
        };
        Ok(Self {
            buffer,
            size,
            updates,
        })
    }

    fn prepare_updates(
        renderer: &mut Renderer,
        directory: &wgpu::Buffer,
        edits: Vec<Edit>,
    ) -> Result<(wgpu::ComputePipeline, Vec<Update>)> {
        let mut groups = HashMap::<_, (_, Vec<[u32; 2]>)>::new();
        for edit in edits {
            let (scope, sense) = edit.predicate.gpu_scope();
            groups
                .try_reserve(1)
                .map_err(|_| RenderError::OutOfMemory)?;
            let (_, edits) = groups
                .entry((scope.id(), sense))
                .or_insert_with(|| (scope.clone(), Vec::new()));
            edits.try_reserve(1).map_err(|_| RenderError::OutOfMemory)?;
            edits.push([edit.word, edit.value]);
        }
        let pipeline = renderer
            .tile_directory_update
            .get_or_insert_with(|| {
                let module = renderer
                    .device
                    .create_shader_module(wgpu::include_wgsl!("directory.wgsl"));
                renderer
                    .device
                    .create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                        label: Some("Direct3D resolve conditional tile directory"),
                        layout: None,
                        module: &module,
                        entry_point: Some("update_directory"),
                        compilation_options: Default::default(),
                        cache: None,
                    })
            })
            .clone();
        let layout = pipeline.get_bind_group_layout(0);
        let mut updates = Vec::new();
        updates
            .try_reserve_exact(groups.len())
            .map_err(|_| RenderError::OutOfMemory)?;
        for ((_, sense), (scope, edits)) in groups {
            let groups = u32::try_from(edits.len())
                .map_err(|_| RenderError::Unsupported)?
                .div_ceil(64);
            let limit = renderer.limits.max_compute_workgroups_per_dimension;
            let x = groups.min(limit);
            let y = groups.div_ceil(x);
            if y > limit || edits.len() as u64 * 8 > renderer.limits.max_storage_buffer_binding_size
            {
                return Err(RenderError::Unsupported);
            }
            let scope = renderer.realize_buffer_memory(&scope)?;
            let edits = renderer
                .device
                .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some("Direct3D conditional tile directory edits"),
                    contents: bytemuck::cast_slice(&edits),
                    usage: wgpu::BufferUsages::STORAGE,
                });
            let params = renderer
                .device
                .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some("Direct3D conditional tile directory parameters"),
                    contents: bytemuck::bytes_of(&[u32::from(sense), x, 0, 0]),
                    usage: wgpu::BufferUsages::UNIFORM,
                });
            let group = renderer
                .device
                .create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("Direct3D conditional tile directory resources"),
                    layout: &layout,
                    entries: &[
                        wgpu::BindGroupEntry {
                            binding: 0,
                            resource: scope.as_entire_binding(),
                        },
                        wgpu::BindGroupEntry {
                            binding: 1,
                            resource: edits.as_entire_binding(),
                        },
                        wgpu::BindGroupEntry {
                            binding: 2,
                            resource: params.as_entire_binding(),
                        },
                        wgpu::BindGroupEntry {
                            binding: 3,
                            resource: directory.as_entire_binding(),
                        },
                    ],
                });
            updates.push(Update {
                group,
                workgroups: [x, y],
            });
        }
        Ok((pipeline, updates))
    }

    pub fn gather(&self, encoder: &mut wgpu::CommandEncoder, target: &wgpu::Buffer, offset: u64) {
        let source = self.resolve(encoder);
        encoder.copy_buffer_to_buffer(source, 0, target, offset, self.size);
    }

    pub fn resolve(&self, encoder: &mut wgpu::CommandEncoder) -> &wgpu::Buffer {
        if let Some((pipeline, updates)) = &self.updates {
            let mut pass = encoder.begin_compute_pass(&Default::default());
            pass.set_pipeline(pipeline);
            for update in updates {
                let [x, y] = update.workgroups;
                pass.set_bind_group(0, &update.group, &[]);
                pass.dispatch_workgroups(x, y, 1);
            }
        }
        &self.buffer
    }
}
