use super::{GpuImage, Renderer, Result, attachment, image, ops, pipeline::Key};
use crate::graphics::{Draw, DrawTopology, RenderError};
use wgpu::util::DeviceExt;

impl Renderer {
    // WebGPU has no native 555 or 565 attachment. Snapshot the destination for
    // each primitive, so a later overlapping fragment blends with the previous
    // primitive's already-quantized result. The ordinary BGRA8 path stays batched.
    pub(super) fn packed_draw(
        &mut self,
        draw: &Draw<'_>,
        key: Key,
        groups: [wgpu::BindGroup; 3],
    ) -> Result<()> {
        let count = if draw.indices.is_empty() {
            draw.vertices.len()
        } else {
            draw.indices.len()
        };
        let per = match draw.state.topology {
            DrawTopology::PointList => 1,
            DrawTopology::LineList => 2,
            DrawTopology::TriangleList => 3,
        };
        let count = u32::try_from(count).map_err(|_| RenderError::OutOfMemory)?;
        let vbytes = bytemuck::cast_slice(draw.vertices);
        let ibytes = bytemuck::cast_slice(draw.indices);
        if [vbytes, ibytes]
            .iter()
            .any(|bytes| bytes.len() as u64 > self.limits.max_buffer_size)
        {
            return Err(RenderError::OutOfMemory);
        }
        let color = self.gpu(draw.target)?;
        let depth = draw.depth.map(|d| self.gpu(d)).transpose()?;
        self.flush()?;
        let extent = color.texture.size();
        if self
            .packed_snapshot
            .as_ref()
            .is_none_or(|s| s.texture.size() != extent)
        {
            self.packed_snapshot = Some(GpuImage::new(
                &self.device,
                &self.shaders,
                extent.width,
                extent.height,
                image::COLOR,
            ));
        }
        let snapshot = self.packed_snapshot.as_ref().unwrap();
        let buf = |contents, usage| {
            self.device
                .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some("packed target geometry"),
                    contents,
                    usage,
                })
        };
        let vertex = buf(vbytes, wgpu::BufferUsages::VERTEX);
        let index = (!ibytes.is_empty()).then(|| buf(ibytes, wgpu::BufferUsages::INDEX));
        let pipeline = self.pipelines.get(&self.device, &self.shaders, key);
        let primitives = count / per;
        for base in (0..primitives).step_by(256) {
            let mut encoder = self.device.create_command_encoder(&Default::default());
            for i in base..base.saturating_add(256).min(primitives) {
                let range = i * per..(i + 1) * per;
                let (origin, size) = bounds(draw, range.clone(), extent);
                if size.width == 0 || size.height == 0 {
                    continue;
                }
                let mut from = color.texture.as_image_copy();
                let mut to = snapshot.texture.as_image_copy();
                from.origin = origin;
                to.origin = origin;
                encoder.copy_texture_to_texture(from, to, size);
                let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("packed target destination blend"),
                    color_attachments: &[Some(attachment(&color.view, None))],
                    depth_stencil_attachment: depth.as_ref().map(|d| {
                        wgpu::RenderPassDepthStencilAttachment {
                            view: &d.view,
                            depth_ops: Some(ops(None)),
                            stencil_ops: d.texture.format().has_stencil_aspect().then(|| ops(None)),
                        }
                    }),
                    ..Default::default()
                });
                pass.set_pipeline(&pipeline);
                for (slot, group) in groups.iter().enumerate() {
                    pass.set_bind_group(slot as u32, group, &[]);
                }
                pass.set_bind_group(3, snapshot.sampled.as_ref().unwrap(), &[]);
                pass.set_vertex_buffer(0, vertex.slice(..));
                if draw.state.stencil.is_some() {
                    pass.set_stencil_reference(u32::from(draw.stencil_reference));
                }

                if let Some(index) = &index {
                    pass.set_index_buffer(index.slice(..), wgpu::IndexFormat::Uint32);
                    pass.draw_indexed(range, 0, 0..1);
                } else {
                    pass.draw(range, 0..1);
                }
                self.stats.draws += 1;
                self.stats.render_passes += 1;
            }
            self.queue.submit([encoder.finish()]);
            self.stats.batches += 1;
        }
        self.stats.geometry_bytes_uploaded += (vbytes.len() + ibytes.len()) as u64;
        Ok(())
    }
}

// A primitive with positive W projects inside the bounding box of its vertices.
// Include one neighboring pixel for point/line rasterization and edge rounding.
fn bounds(
    draw: &Draw<'_>,
    range: std::ops::Range<u32>,
    extent: wgpu::Extent3d,
) -> (wgpu::Origin3d, wgpu::Extent3d) {
    let (width, height) = (extent.width as f32, extent.height as f32);
    let (mut xmin, mut ymin, mut xmax, mut ymax) = (width, height, 0f32, 0f32);
    for i in range {
        let j = if draw.indices.is_empty() {
            i
        } else {
            draw.indices[i as usize]
        };
        let [x, y, _, w] = draw.vertices[j as usize].clip_position;
        if w <= 0. || ![x, y, w].into_iter().all(f32::is_finite) {
            return (wgpu::Origin3d::ZERO, extent);
        }
        let sx = (1. + x / w) * width * 0.5;
        let sy = (1. - y / w) * height * 0.5;
        xmin = xmin.min(sx);
        xmax = xmax.max(sx);
        ymin = ymin.min(sy);
        ymax = ymax.max(sy);
    }
    let l = (xmin.floor() - 1.).clamp(0., width) as u32;
    let t = (ymin.floor() - 1.).clamp(0., height) as u32;
    let r = (xmax.ceil() + 1.).clamp(0., width) as u32;
    let b = (ymax.ceil() + 1.).clamp(0., height) as u32;
    (
        wgpu::Origin3d { x: l, y: t, z: 0 },
        image::extent(r - l, b - t),
    )
}
