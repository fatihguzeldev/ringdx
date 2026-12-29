use super::{Renderer, Resident, Result, attachment, composite, image};
use crate::graphics::{Image, ImageError, NativeBlit, PixelFormat, Rect, RenderError};
use wgpu::util::DeviceExt;

#[derive(Default)]
pub(super) struct Pipelines {
    rgb: Option<wgpu::RenderPipeline>,
    with_unused: Option<wgpu::RenderPipeline>,
    placeholder: std::cell::OnceCell<wgpu::TextureView>,
}

fn has_unused(image: &Image) -> bool {
    matches!(image.format(), PixelFormat::Rgb555 | PixelFormat::Xrgb8888)
}

impl Renderer {
    /// The device's opacity channel stays opaque on RGB surfaces. Keep the
    /// caller's unused bits separate for native-word comparisons and locks.
    pub(super) fn unused_texture<'a>(
        &self,
        resident: &'a Resident,
        image: &Image,
    ) -> Result<&'a wgpu::Texture> {
        if let Some(texture) = resident.unused.get() {
            return Ok(texture);
        }
        let bytes = image.unused_plane().map_err(|e| {
            if e == ImageError::OutOfMemory {
                RenderError::OutOfMemory
            } else {
                RenderError::WouldBlock
            }
        })?;
        let texture = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("DirectDraw unused bits"),
            size: image::extent(image.width(), image.height()),
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::R8Uint,
            usage: wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::COPY_DST
                | wgpu::TextureUsages::COPY_SRC
                | wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        });
        image::write(
            &self.queue,
            texture.as_image_copy(),
            &bytes,
            image.width(),
            image.width(),
            image.height(),
        );
        Ok(resident.unused.get_or_init(|| texture))
    }

    pub(super) fn snapshot_region(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        texture: &wgpu::Texture,
        r: Rect,
    ) -> wgpu::TextureView {
        let size = image::extent(r.right - r.left, r.bottom - r.top);
        let copy = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("DirectDraw pre-blit pixels"),
            size,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: texture.format(),
            usage: wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::COPY_DST
                | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let mut input = texture.as_image_copy();
        input.origin.x = r.left;
        input.origin.y = r.top;
        encoder.copy_texture_to_texture(input, copy.as_image_copy(), size);
        copy.create_view(&Default::default())
    }

    pub(super) fn copy_native(&mut self, blit: NativeBlit<'_>) -> Result<()> {
        let dst = blit.destination;
        let [x, y, right, bottom] = blit.destination_rect;
        let src = blit.source_rect;
        let supported = |img: &Image| {
            matches!(
                img.format(),
                PixelFormat::Argb8888
                    | PixelFormat::Xrgb8888
                    | PixelFormat::Rgb555
                    | PixelFormat::Rgb565
                    | PixelFormat::Bgr24
            ) && img.sample_count() == 1
        };
        if !supported(dst)
            || blit
                .source
                .is_some_and(|s| !supported(s) && s.format() != PixelFormat::Index8)
        {
            return Err(RenderError::Unsupported);
        }
        if x >= right
            || y >= bottom
            || src.left >= src.right
            || src.top >= src.bottom
            || blit
                .source
                .is_some_and(|s| src.right > s.width() || src.bottom > s.height())
            || blit.source_key.is_some() && blit.source.is_none()
            || [blit.source_key, blit.destination_key]
                .into_iter()
                .flatten()
                .any(|(a, b)| a > b)
        {
            return Err(RenderError::InvalidCall);
        }
        let Some(&first) = blit.clips.first() else {
            return Ok(());
        };
        let mut visible = first;
        for &r in blit.clips {
            if r.left >= r.right
                || r.top >= r.bottom
                || r.right > dst.width()
                || r.bottom > dst.height()
                || i64::from(r.left) < i64::from(x)
                || i64::from(r.top) < i64::from(y)
                || i64::from(r.right) > i64::from(right)
                || i64::from(r.bottom) > i64::from(bottom)
            {
                return Err(RenderError::InvalidCall);
            }
            visible.left = visible.left.min(r.left);
            visible.top = visible.top.min(r.top);
            visible.right = visible.right.max(r.right);
            visible.bottom = visible.bottom.max(r.bottom);
        }
        let sw = src.right - src.left;
        let sh = src.bottom - src.top;
        if (i64::from(visible.right - 1) - i64::from(x)) as u64 * u64::from(sw)
            > u64::from(u32::MAX)
            || (i64::from(visible.bottom - 1) - i64::from(y)) as u64 * u64::from(sh)
                > u64::from(u32::MAX)
        {
            return Err(RenderError::Unsupported);
        }
        let indexed = blit
            .source
            .is_some_and(|s| s.format() == PixelFormat::Index8);
        let original = blit.source.unwrap_or(dst);
        let resolved = if indexed {
            self.indexed_image(original, blit.palette.ok_or(RenderError::InvalidCall)?)?
        } else {
            original.clone()
        };
        let source = self.realize(&resolved, false)?;
        let destination = self.realize(dst, false)?;
        self.flush()?;
        let mut encoder = self.device.create_command_encoder(&Default::default());
        let placeholder = self.native_blits.placeholder.get_or_init(|| {
            self.device
                .create_texture(&wgpu::TextureDescriptor {
                    label: Some("unused native input"),
                    size: image::extent(1, 1),
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: wgpu::TextureFormat::R8Uint,
                    usage: wgpu::TextureUsages::TEXTURE_BINDING,
                    view_formats: &[],
                })
                .create_view(&Default::default())
        });
        let alias = original.id() == dst.id();
        let input = if alias {
            self.snapshot_region(&mut encoder, &source.gpu.texture, src)
        } else {
            source.gpu.view.clone()
        };
        let indices = if indexed {
            self.indexed
                .index_view(original.id())
                .ok_or(RenderError::InvalidCall)?
        } else if blit.source.is_some() && has_unused(original) {
            let plane = self.unused_texture(&source, original)?;
            if alias {
                self.snapshot_region(&mut encoder, plane, src)
            } else {
                plane.create_view(&Default::default())
            }
        } else {
            placeholder.clone()
        };
        let uses_old =
            blit.destination_key.is_some() || (blit.table ^ (blit.table >> 1)) & 0x55 != 0;
        let old = if uses_old {
            self.snapshot_region(&mut encoder, &destination.gpu.texture, visible)
        } else {
            input.clone()
        };
        let plane = has_unused(dst)
            .then(|| self.unused_texture(&destination, dst))
            .transpose()?;
        let old_plane = if let Some(plane) = plane
            && uses_old
        {
            self.snapshot_region(&mut encoder, plane, visible)
        } else {
            placeholder.clone()
        };
        let output_plane = plane.map(|t| t.create_view(&Default::default()));
        let (sx, sy) = blit.source_key.unwrap_or_default();
        let (dx, dy) = blit.destination_key.unwrap_or_default();
        let mut params = [0u32; 28];
        params[..24].copy_from_slice(&[
            if alias { 0 } else { src.left },
            if alias { 0 } else { src.top },
            sw,
            sh,
            x as u32,
            y as u32,
            right.abs_diff(x),
            bottom.abs_diff(y),
            sx,
            sy,
            dx,
            dy,
            blit.source.map_or(0, |s| composite::kind(s.format())),
            composite::kind(dst.format()),
            blit.source_key.is_some() as u32,
            blit.destination_key.is_some() as u32,
            blit.mirror[0] as u32,
            blit.mirror[1] as u32,
            u32::from(blit.table),
            blit.pattern,
            visible.left,
            visible.top,
            uses_old as u32,
            0,
        ]);
        let (slot, entry) = if plane.is_some() {
            (&mut self.native_blits.with_unused, "native_blit_x")
        } else {
            (&mut self.native_blits.rgb, "native_blit")
        };
        let pipeline = slot
            .get_or_insert_with(|| composite::layer_pipeline(&self.device, entry, image::COLOR));
        let constants = self
            .device
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("DirectDraw native operation"),
                contents: bytemuck::cast_slice(&params),
                usage: wgpu::BufferUsages::UNIFORM,
            });
        let mut bindings: Vec<_> = [&input, &old, &indices, &old_plane]
            .into_iter()
            .enumerate()
            .map(|(i, view)| wgpu::BindGroupEntry {
                binding: i as u32,
                resource: wgpu::BindingResource::TextureView(view),
            })
            .collect();
        bindings.push(wgpu::BindGroupEntry {
            binding: 5,
            resource: constants.as_entire_binding(),
        });
        let group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some(entry),
            layout: &pipeline.get_bind_group_layout(0),
            entries: &bindings,
        });
        let attachments = [
            Some(attachment(&destination.gpu.view, None)),
            output_plane.as_ref().map(|v| attachment(v, None)),
        ];
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some(entry),
                color_attachments: &attachments[..1 + usize::from(plane.is_some())],
                ..Default::default()
            });
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, &group, &[]);
            for r in blit.clips {
                pass.set_scissor_rect(r.left, r.top, r.right - r.left, r.bottom - r.top);
                pass.draw(0..3, 0..1);
            }
        }
        self.queue.submit([encoder.finish()]);
        self.mark(dst);
        self.stats.source_key_blits += u64::from(blit.source_key.is_some());
        Ok(())
    }
}
