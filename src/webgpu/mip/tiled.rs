use crate::{
    graphics::{Image, Rect, RenderError, modern::Predicate},
    webgpu::{
        Renderer, Result,
        predication::Arguments,
        software::{ColorLayout, Kind},
        tiled::{TileGuard, TileGuards, linear_tile_span, swaps_color_channels},
    },
};
use std::collections::HashMap;
use wgpu::util::DeviceExt;

impl Renderer {
    pub(super) fn generate_tiled_mip(
        &mut self,
        source: &Image,
        adjacent: Option<(&Image, f32)>,
        dest: &Image,
        predicate: Option<&Predicate>,
    ) -> Result<()> {
        let tiled = dest.tiled_resource().ok_or(RenderError::InvalidCall)?;
        let format = dest.format();
        let color = ColorLayout::select(format)
            .filter(|layout| !matches!(layout.kind, Kind::Uint | Kind::Sint))
            .ok_or(RenderError::Unsupported)?;
        let layout = tiled.memory.layout();
        let plane = layout
            .tile_plane(tiled.subresource, tiled.z)
            .ok_or(RenderError::InvalidCall)?;
        let indices = tiled.memory.mapped_indices(plane.pages.clone());
        if indices.is_empty() {
            return Ok(());
        }
        if let Some(result) = predicate.and_then(Predicate::known_passes)
            && !result?
        {
            return Ok(());
        }
        let (rows, pixels) = self.tiled_mip_sources(source, adjacent.map(|(image, _)| image))?;
        self.flush()?;
        let pipeline = self
            .mip_views
            .tiled_generation
            .get_or_insert_with(|| tiled_mip_pipeline(&self.device))
            .clone();
        let bind_layout = pipeline.get_bind_group_layout(0);
        let span = |x, y| {
            layout
                .row_span(tiled.subresource, [x, y, tiled.z])
                .ok_or(RenderError::InvalidCall)
        };
        let format_constants = [
            format.bytes_per_pixel(),
            color.kind as u32,
            u32::from(swaps_color_channels(format)),
            adjacent.map_or(0, |(_, weight)| weight.to_bits()),
        ];
        let mut guards = TileGuards::default();
        let mut written = HashMap::new();
        let mut encoder = self.device.create_command_encoder(&Default::default());
        for index in indices {
            let rectangle = plane
                .page_rectangle(index)
                .ok_or(RenderError::InvalidCall)?;
            let spans = linear_tile_span(rectangle, index, 1, span)?;
            for access in tiled.memory.accesses(index) {
                let Some(memory) = access.memory else {
                    continue;
                };
                let guard =
                    guards.evaluate(self, predicate.into_iter().chain(&access.predicates))?;
                if matches!(guard, TileGuard::Skip) {
                    continue;
                }
                let target = self.realize_buffer_memory(&memory)?;
                let mut run = |rectangle: Rect, offset, pitch| -> Result<()> {
                    let width = rectangle.right - rectangle.left;
                    let height = rectangle.bottom - rectangle.top;
                    let constants =
                        self.device
                            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                                label: Some("Direct3D sparse mip placement"),
                                contents: bytemuck::bytes_of(&[
                                    [dest.width(), dest.height(), width, height],
                                    [rectangle.left, rectangle.top, offset, pitch],
                                    format_constants,
                                    color.widths,
                                ]),
                                usage: wgpu::BufferUsages::UNIFORM,
                            });
                    let bindings = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                        label: Some("Direct3D sparse mip generation"),
                        layout: &bind_layout,
                        entries: &[
                            wgpu::BindGroupEntry {
                                binding: 0,
                                resource: wgpu::BindingResource::TextureView(&rows),
                            },
                            wgpu::BindGroupEntry {
                                binding: 1,
                                resource: wgpu::BindingResource::TextureView(&pixels),
                            },
                            wgpu::BindGroupEntry {
                                binding: 2,
                                resource: target.as_entire_binding(),
                            },
                            wgpu::BindGroupEntry {
                                binding: 3,
                                resource: constants.as_entire_binding(),
                            },
                        ],
                    });
                    let groups = [width.div_ceil(8), height.div_ceil(8), 1];
                    let indirect = guard
                        .predicate()
                        .map(|predicate| {
                            self.guard_arguments(predicate, Arguments::Direct(&groups))
                        })
                        .transpose()?;
                    let mut pass = encoder.begin_compute_pass(&Default::default());
                    pass.set_pipeline(&pipeline);
                    pass.set_bind_group(0, &bindings, &[]);
                    if let Some(indirect) = &indirect {
                        pass.dispatch_workgroups_indirect(indirect, 0);
                    } else {
                        pass.dispatch_workgroups(groups[0], groups[1], 1);
                    }
                    Ok(())
                };
                if let Some((offset, pitch)) = spans {
                    run(rectangle, offset, pitch.unwrap_or(0))?;
                } else {
                    for top in rectangle.top..rectangle.bottom {
                        let mut left = rectangle.left;
                        while left < rectangle.right {
                            let (tile, offset, available) = span(left, top)?;
                            let right = left + available.min(rectangle.right - left);
                            if tile == index {
                                run(
                                    Rect {
                                        left,
                                        top,
                                        right,
                                        bottom: top + 1,
                                    },
                                    offset,
                                    0,
                                )?;
                            }
                            left = right;
                        }
                    }
                }
                written.insert(memory.id(), memory);
            }
        }
        if !written.is_empty() {
            self.queue.submit([encoder.finish()]);
            for memory in written.values() {
                self.mark_buffer_memory_written(memory);
            }
            dest.mark_gpu_write();
        }
        Ok(())
    }
}

fn tiled_mip_pipeline(device: &wgpu::Device) -> wgpu::ComputePipeline {
    let lookup = include_str!("../../shaders/dxbc/wgsl/textures/sampled_atlas.wgsl").replace(
        "/* DXBC tiled atlas lookup */",
        include_str!("../modern/textures/sampled_tiled_lookup.wgsl"),
    );
    let source = crate::webgpu::software::with_color_encoding(&format!(
        "{}\nconst dx_atlas_row_width = {}u;\n{lookup}",
        include_str!("tiled.wgsl"),
        crate::shaders::dxbc::SAMPLED_ATLAS_ROWS_WIDTH,
    ));
    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("Direct3D sparse mip generation"),
        source: wgpu::ShaderSource::Wgsl(source.into()),
    });
    device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
        label: Some("Direct3D sparse mip generation"),
        layout: None,
        module: &module,
        entry_point: Some("generate_tiled_mip"),
        compilation_options: Default::default(),
        cache: None,
    })
}
