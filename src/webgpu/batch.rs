use super::*;

pub(super) enum Geometry<'a> {
    Stream(&'a [DrawVertex], &'a [u32], Option<PreparedGeometryId>),
    Resident(wgpu::Buffer, Range<u32>),
}

pub(super) enum Groups {
    Untextured([u32; 4]),
    Bound([wgpu::BindGroup; 3]),
}

impl Groups {
    pub(super) fn resolve(self, r: &mut Renderer) -> [wgpu::BindGroup; 3] {
        match self {
            Self::Untextured(colors) => [r.white.clone(), r.white.clone(), r.colors(colors)],
            Self::Bound(groups) => groups,
        }
    }
}

impl Renderer {
    pub(super) fn command(
        &mut self,
        key: Key,
        groups: Groups,
        geometry: Geometry<'_>,
        scissor: Rect,
        stencil: u32,
    ) -> Result<()> {
        self.commands
            .try_reserve(1)
            .map_err(|_| RenderError::OutOfMemory)?;
        let (static_buffer, vertices, indices) = match geometry {
            Geometry::Stream(vertices, indices, id) => {
                let start = u32::try_from(self.vertex_stream.len::<DrawVertex>())
                    .map_err(|_| RenderError::OutOfMemory)?;
                let end = start
                    .checked_add(
                        u32::try_from(vertices.len()).map_err(|_| RenderError::OutOfMemory)?,
                    )
                    .ok_or(RenderError::OutOfMemory)?;
                let first = u32::try_from(self.index_stream.len::<u32>())
                    .map_err(|_| RenderError::OutOfMemory)?;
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
                let slot = id.map(|id| stream::PreparedSlot {
                    id,
                    first_vertex: start,
                    first_index: first,
                });
                if slot.is_some_and(|slot| self.prepared_slots.reuse(slot)) {
                    let vbytes = size_of_val(vertices);
                    let ibytes = size_of_val(indices);
                    self.vertex_stream.reuse(vbytes);
                    self.index_stream.reuse(ibytes);
                    self.stats.geometry_bytes_reused += vbytes as u64 + ibytes as u64;
                } else {
                    self.vertex_stream.reserve::<DrawVertex>(end)?;
                    self.index_stream.reserve::<u32>(last)?;
                    self.stats.geometry_bytes_packed += self.vertex_stream.append(vertices);
                    self.stats.geometry_bytes_packed += self.index_stream.append(indices);
                    if let Some(slot) = slot {
                        self.prepared_slots.record(slot);
                    }
                }
                (None, start..end, first..last)
            }
            Geometry::Resident(buffer, range) => {
                self.stats.static_draws += 1;
                (Some(buffer), range, 0..0)
            }
        };
        // A render pass retains bindings between draws. Record them only when they change.
        let untextured = match &groups {
            Groups::Untextured(colors) => Some((key, *colors)),
            Groups::Bound(_) => None,
        };
        let last = &mut self.batch.as_mut().unwrap().last_untextured;
        let unchanged = untextured.is_some() && *last == untextured;
        *last = untextured;
        let bindings = if unchanged {
            None
        } else {
            Some(Bindings {
                groups: groups.resolve(self),
                pipeline: self.pipelines.get(&self.device, &self.shaders, key),
            })
        };
        self.commands.push(Command {
            bindings,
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
        let mut encoder = self.device.create_command_encoder(&Default::default());
        let mut upload = stream::UploadContext {
            device: &self.device,
            queue: &self.queue,
            encoder: &mut encoder,
            limits: &self.limits,
            pipeline: &self.patch_pipeline,
        };
        for (stream, usage) in [
            (&mut self.vertex_stream, wgpu::BufferUsages::VERTEX),
            (&mut self.index_stream, wgpu::BufferUsages::INDEX),
        ] {
            let (transferred, staged) = stream.upload(&mut upload, usage);
            self.stats.geometry_bytes_uploaded += transferred;
            self.stats.geometry_patch_bytes_staged += staged;
        }
        {
            let colors = [Some(attachment(&batch.color.gpu.view, batch.color_clear))];
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("legacy draws"),
                color_attachments: &colors,
                depth_stencil_attachment: batch.depth.as_ref().map(|z| {
                    wgpu::RenderPassDepthStencilAttachment {
                        view: &z.gpu.view,
                        depth_ops: Some(ops(batch.depth_clear)),
                        stencil_ops: z
                            .gpu
                            .texture
                            .format()
                            .has_stencil_aspect()
                            .then(|| ops(batch.stencil_clear)),
                    }
                }),
                ..Default::default()
            });
            let mut last_vertex_buffer = None;
            if self.index_stream.len::<u32>() != 0 {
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
                if let Some(bindings) = &cmd.bindings {
                    if last_pipeline != Some(&bindings.pipeline) {
                        pass.set_pipeline(&bindings.pipeline);
                        last_pipeline = Some(&bindings.pipeline);
                    }
                    for (i, (group, last)) in
                        bindings.groups.iter().zip(&mut last_groups).enumerate()
                    {
                        if *last != Some(group) {
                            pass.set_bind_group(i as u32, group, &[]);
                            *last = Some(group);
                        }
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
                    .is_some_and(|d| d.gpu.texture.format().has_stencil_aspect())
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
        self.vertex_stream.rewind();
        self.index_stream.rewind();
        self.prepared_slots.finish();
        self.commands.clear();
        self.static_vertices.prune();
        self.sampled.clear();
        self.retire_images(|_, entry| entry.owner.upgrade().is_none());
        Ok(())
    }
}
