use super::*;

pub(super) enum Geometry<'a> {
    Stream(&'a [DrawVertex], &'a [u32]),
    Resident(wgpu::Buffer, Range<u32>),
}

impl Renderer {
    pub(super) fn command(
        &mut self,
        key: Key,
        groups: [wgpu::BindGroup; 3],
        geometry: Geometry<'_>,
        scissor: Rect,
        stencil: u32,
    ) -> Result<()> {
        self.commands
            .try_reserve(1)
            .map_err(|_| RenderError::OutOfMemory)?;
        let (static_buffer, vertices, indices) = match geometry {
            Geometry::Stream(vertices, indices) => {
                let start =
                    u32::try_from(self.vertices.len()).map_err(|_| RenderError::OutOfMemory)?;
                let end = start
                    .checked_add(
                        u32::try_from(vertices.len()).map_err(|_| RenderError::OutOfMemory)?,
                    )
                    .ok_or(RenderError::OutOfMemory)?;
                let first =
                    u32::try_from(self.indices.len()).map_err(|_| RenderError::OutOfMemory)?;
                let last = first
                    .checked_add(
                        u32::try_from(indices.len()).map_err(|_| RenderError::OutOfMemory)?,
                    )
                    .ok_or(RenderError::OutOfMemory)?;
                let max = self.limits.max_buffer_size;
                if end > i32::MAX as u32
                    || u64::from(end) * size_of::<DrawVertex>() as u64 > max
                    || u64::from(last) * 4 > max
                {
                    return Err(RenderError::OutOfMemory);
                }
                self.vertices
                    .try_reserve(vertices.len())
                    .map_err(|_| RenderError::OutOfMemory)?;
                self.indices
                    .try_reserve(indices.len())
                    .map_err(|_| RenderError::OutOfMemory)?;
                self.vertices.extend_from_slice(vertices);
                self.indices.extend_from_slice(indices);
                self.stats.geometry_bytes_packed +=
                    (size_of_val(vertices) + size_of_val(indices)) as u64;
                (None, start..end, first..last)
            }
            Geometry::Resident(buffer, range) => {
                self.stats.static_draws += 1;
                (Some(buffer), range, 0..0)
            }
        };
        let pipeline = self.pipelines.get(&self.device, &self.shaders, key);
        self.commands.push(Command {
            pipeline,
            groups,
            static_buffer,
            vertices,
            indices,
            scissor,
            stencil,
        });
        Ok(())
    }

    pub fn flush(&mut self) -> Result<()> {
        self.live()?;
        let Some(batch) = self.batch.take() else {
            return Ok(());
        };
        if self.commands.is_empty()
            && batch.color_clear.is_none()
            && batch.depth_clear.is_none()
            && batch.stencil_clear.is_none()
        {
            return Ok(());
        }
        self.stats.geometry_bytes_uploaded += self.vertex_stream.upload(
            &self.device,
            &self.queue,
            &self.vertices,
            wgpu::BufferUsages::VERTEX,
        );
        self.stats.geometry_bytes_uploaded += self.index_stream.upload(
            &self.device,
            &self.queue,
            &self.indices,
            wgpu::BufferUsages::INDEX,
        );
        let mut encoder = self.device.create_command_encoder(&Default::default());
        {
            let colors = [Some(attachment(&batch.color.view, batch.color_clear))];
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("legacy draws"),
                color_attachments: &colors,
                depth_stencil_attachment: batch.depth.as_ref().map(|z| {
                    wgpu::RenderPassDepthStencilAttachment {
                        view: &z.view,
                        depth_ops: Some(ops(batch.depth_clear)),
                        stencil_ops: z
                            .texture
                            .format()
                            .has_stencil_aspect()
                            .then(|| ops(batch.stencil_clear)),
                    }
                }),
                ..Default::default()
            });
            let mut last_vertex_buffer = None;
            if !self.indices.is_empty() {
                pass.set_index_buffer(
                    self.index_stream.buffer.as_ref().unwrap().slice(..),
                    wgpu::IndexFormat::Uint32,
                )
            }
            let mut last_pipeline = None;
            let mut last_groups = [None, None, None];
            let mut last_scissor = None;
            for cmd in &self.commands {
                let buffer = cmd
                    .static_buffer
                    .as_ref()
                    .or(self.vertex_stream.buffer.as_ref())
                    .unwrap();
                if last_vertex_buffer != Some(buffer) {
                    pass.set_vertex_buffer(0, buffer.slice(..));
                    last_vertex_buffer = Some(buffer);
                }
                if last_pipeline != Some(&cmd.pipeline) {
                    pass.set_pipeline(&cmd.pipeline);
                    last_pipeline = Some(&cmd.pipeline)
                }
                for (i, (group, last)) in cmd.groups.iter().zip(last_groups.iter_mut()).enumerate()
                {
                    if *last != Some(group) {
                        pass.set_bind_group(i as u32, group, &[]);
                        *last = Some(group);
                    }
                }
                if last_scissor != Some(cmd.scissor) {
                    let r = cmd.scissor;
                    pass.set_scissor_rect(r.left, r.top, r.right - r.left, r.bottom - r.top);
                    last_scissor = Some(r)
                }
                if batch
                    .depth
                    .as_ref()
                    .is_some_and(|d| d.texture.format().has_stencil_aspect())
                {
                    pass.set_stencil_reference(cmd.stencil)
                }
                if cmd.indices.is_empty() {
                    pass.draw(cmd.vertices.clone(), 0..1)
                } else {
                    pass.draw_indexed(cmd.indices.clone(), cmd.vertices.start as i32, 0..1)
                }
            }
        }
        self.queue.submit([encoder.finish()]);
        self.stats.batches += 1;
        self.stats.render_passes += 1;
        self.stats.draws += self.commands.len() as u64;
        self.vertex_stream.recycle(&mut self.vertices);
        self.index_stream.recycle(&mut self.indices);
        self.commands.clear();
        self.static_vertices.prune();
        self.sampled.clear();
        self.retire_images(|_, entry| entry.owner.upgrade().is_none());
        Ok(())
    }
}
