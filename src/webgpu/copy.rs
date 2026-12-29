use super::{Renderer, Resident, Result, image};
use crate::graphics::{
    FlipUpdate, Image, ImageCopy, PixelFormat, Rect, RenderError, modern::Predicate,
};
use std::rc::Rc;

fn legal_color_copy(source: &Image, destination: &Image, region: Rect, origin: [u32; 2]) -> bool {
    let width = region.right.saturating_sub(region.left);
    let height = region.bottom.saturating_sub(region.top);
    source.id() != destination.id()
        && source.sample_count() == 1
        && destination.sample_count() == 1
        && source.format() == destination.format()
        && !source.format().is_depth()
        && source.format().block_extent() == 1
        && width != 0
        && height != 0
        && region.right <= source.width()
        && region.bottom <= source.height()
        && origin[0]
            .checked_add(width)
            .is_some_and(|end| end <= destination.width())
        && origin[1]
            .checked_add(height)
            .is_some_and(|end| end <= destination.height())
}

fn copy_color_region(
    encoder: &mut wgpu::CommandEncoder,
    source: &Resident,
    destination: &Resident,
    region: Rect,
    origin: [u32; 2],
) {
    let mut input = source.gpu.texture.as_image_copy();
    input.origin.x = region.left;
    input.origin.y = region.top;
    let mut output = destination.gpu.texture.as_image_copy();
    output.origin.x = origin[0];
    output.origin.y = origin[1];
    encoder.copy_texture_to_texture(
        input,
        output,
        image::extent(region.right - region.left, region.bottom - region.top),
    );
}

fn copy_pixels(region: Rect) -> u64 {
    u64::from(region.right - region.left) * u64::from(region.bottom - region.top)
}

impl Renderer {
    /// Copy native-format color pixels in command order, including overlapping aliases.
    pub fn copy_rect(
        &mut self,
        source: &Image,
        region: Rect,
        dest: &Image,
        x: u32,
        y: u32,
    ) -> Result<()> {
        if source.tiled_resource().is_some() || dest.tiled_resource().is_some() {
            return self.copy_tiled_image((source, region), (dest, [x, y]), None);
        }
        let multisampled = source.sample_count() != 1;
        let full_subresource = source.id() != dest.id()
            && region == super::full(source)
            && region == super::full(dest)
            && x == 0
            && y == 0;
        if source.sample_count() != dest.sample_count()
            || (multisampled || source.format().is_depth() || dest.format().is_depth())
                && !full_subresource
        {
            return Err(RenderError::InvalidCall);
        }
        if source.format().depth_color_compatible(dest.format()) {
            return self.copy_depth_color(source, dest, None);
        }
        if [source, dest]
            .into_iter()
            .any(|plane| super::blocks::supported(plane.format()))
        {
            return self.copy_block_rect((source, region), (dest, [x, y]), None);
        }
        if self.uses_packed_sample_copy(source, dest) {
            return self.copy_software_surface(source, dest, None);
        }
        if source.format() != dest.format()
            || !source.format().is_depth()
                && !source.format().rgba8_target()
                && !matches!(
                    source.format(),
                    PixelFormat::Rgb555
                        | PixelFormat::Rgb565
                        | PixelFormat::Bgr24
                        | PixelFormat::Typed(_)
                )
        {
            return Err(RenderError::Unsupported);
        }
        let width = region
            .right
            .checked_sub(region.left)
            .ok_or(RenderError::InvalidCall)?;
        let height = region
            .bottom
            .checked_sub(region.top)
            .ok_or(RenderError::InvalidCall)?;
        if width == 0
            || height == 0
            || region.right > source.width()
            || region.bottom > source.height()
            || x.checked_add(width).is_none_or(|n| n > dest.width())
            || y.checked_add(height).is_none_or(|n| n > dest.height())
        {
            return Err(RenderError::InvalidCall);
        }
        let src = self.realize(source, false)?;
        let dst = self.realize(dest, full_subresource)?;
        self.flush()?;
        let mut input = src.gpu.texture.as_image_copy();
        input.origin = wgpu::Origin3d {
            x: region.left,
            y: region.top,
            z: 0,
        };
        let mut output = dst.gpu.texture.as_image_copy();
        output.origin = wgpu::Origin3d { x, y, z: 0 };
        let extent = image::extent(width, height);
        let mut encoder = self.device.create_command_encoder(&Default::default());
        if source.id() == dest.id() {
            if region.left == x && region.top == y {
                return Ok(());
            }
            // WebGPU forbids a copy between two regions of the same texture subresource.
            let scratch = self.device.create_texture(&wgpu::TextureDescriptor {
                label: Some("overlapping surface copy"),
                size: extent,
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: src.gpu.texture.format(),
                usage: wgpu::TextureUsages::COPY_SRC | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            });
            encoder.copy_texture_to_texture(input, scratch.as_image_copy(), extent);
            encoder.copy_texture_to_texture(scratch.as_image_copy(), output, extent);
        } else {
            if let (Some(src), Some(dst)) = (&src.multisampled_color, &dst.multisampled_color) {
                // Copy native sample bytes and the maintained single-sample resolve shadow.
                encoder.copy_texture_to_texture(
                    src.texture().as_image_copy(),
                    dst.texture().as_image_copy(),
                    extent,
                );
            }
            encoder.copy_texture_to_texture(input, output, extent);
        }
        if src.unused.get().is_some() || dst.unused.get().is_some() {
            let from = self.unused_texture(&src, source)?;
            let to = self.unused_texture(&dst, dest)?;
            let mut output = to.as_image_copy();
            output.origin.x = x;
            output.origin.y = y;
            if source.id() == dest.id() {
                let temp = self.snapshot_region(&mut encoder, from, region);
                encoder.copy_texture_to_texture(temp.texture().as_image_copy(), output, extent);
            } else {
                let mut input = from.as_image_copy();
                input.origin.x = region.left;
                input.origin.y = region.top;
                encoder.copy_texture_to_texture(input, output, extent);
            }
        } else {
            dest.copy_unused_bits(source, region, x, y)
                .map_err(|_| RenderError::WouldBlock)?;
        }
        self.queue.submit([encoder.finish()]);
        self.mark(dest);
        Ok(())
    }

    pub(super) fn copy_images_ordered<'a>(
        &mut self,
        destination: &Image,
        copies: impl Iterator<Item = ImageCopy<'a>> + Clone,
    ) -> Result<()> {
        let Some(first) = copies.clone().next() else {
            return Ok(());
        };
        if !copies
            .clone()
            .all(|copy| legal_color_copy(copy.source, destination, copy.region, copy.destination))
        {
            return Err(RenderError::InvalidCall);
        }
        let overwrite = first.destination == [0, 0]
            && first.region.right - first.region.left == destination.width()
            && first.region.bottom - first.region.top == destination.height();
        let target = self.realize(destination, overwrite)?;
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("DXGI partial composition"),
            });
        let mut resident = None;
        let mut pixels = 0;
        for copy in copies {
            pixels += copy_pixels(copy.region);
            if resident
                .as_ref()
                .is_none_or(|(id, _)| *id != copy.source.id())
            {
                resident = Some((copy.source.id(), self.realize(copy.source, false)?));
            }
            let (_, source) = resident.as_ref().unwrap();
            copy_color_region(&mut encoder, source, &target, copy.region, copy.destination);
        }
        self.flush()?;
        self.queue.submit([encoder.finish()]);
        self.mark(destination);
        self.stats.flip_history_copy_bytes +=
            pixels * u64::from(destination.format().bytes_per_pixel());
        Ok(())
    }

    pub(super) fn copy_flip_update(
        &mut self,
        history: &Image,
        update: FlipUpdate<'_>,
    ) -> Result<Rc<Resident>> {
        if update.dirty.is_empty()
            || !update
                .dirty
                .iter()
                .all(|rect| legal_color_copy(update.source, history, *rect, [rect.left, rect.top]))
        {
            return Err(RenderError::InvalidCall);
        }
        let scroll = update
            .scroll
            .map(|scroll| {
                if !legal_color_copy(history, scroll.scratch, scroll.source, [0, 0]) {
                    return Err(RenderError::InvalidCall);
                }
                let region = Rect {
                    left: 0,
                    top: 0,
                    right: scroll.source.right - scroll.source.left,
                    bottom: scroll.source.bottom - scroll.source.top,
                };
                if !legal_color_copy(scroll.scratch, history, region, scroll.destination) {
                    return Err(RenderError::InvalidCall);
                }
                let scratch = self.realize(scroll.scratch, false)?;
                Ok((scroll, scratch, region))
            })
            .transpose()?;
        let source = self.realize(update.source, false)?;
        let target = self.realize(history, false)?;
        self.flush()?;
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("DXGI retained flip damage"),
            });
        let mut pixels = 0;
        if let Some((scroll, scratch, region)) = &scroll {
            copy_color_region(&mut encoder, &target, scratch, scroll.source, [0, 0]);
            copy_color_region(&mut encoder, scratch, &target, *region, scroll.destination);
            pixels += 2 * copy_pixels(*region);
        }
        for &rect in update.dirty {
            copy_color_region(&mut encoder, &source, &target, rect, [rect.left, rect.top]);
            pixels += copy_pixels(rect);
        }
        self.queue.submit([encoder.finish()]);
        if let Some((scroll, _, _)) = scroll {
            self.mark(scroll.scratch);
        }
        self.mark(history);
        self.stats.flip_history_copy_bytes +=
            pixels * u64::from(history.format().bytes_per_pixel());
        Ok(target)
    }

    pub(super) fn resolve_color(&mut self, source: &Image, dest: &Image) -> Result<()> {
        if self.uses_software_resolve(source) || dest.tiled_resource().is_some() {
            return self.resolve_software_surface(source, dest, None);
        }
        if source.sample_count() == 1
            || dest.sample_count() != 1
            || source.format().is_depth()
            || source.format() != dest.format()
            || super::full(dest) != super::full(source)
        {
            return Err(RenderError::InvalidCall);
        }
        let src = self.realize(source, false)?;
        if src.multisampled_color.is_none() {
            return Err(RenderError::Unsupported);
        }
        // Finish the producing render pass and copy its single-sample output.
        self.flush()?;
        let dst = self.realize(dest, true)?;
        let mut encoder = self.device.create_command_encoder(&Default::default());
        encoder.copy_texture_to_texture(
            src.gpu.texture.as_image_copy(),
            dst.gpu.texture.as_image_copy(),
            src.gpu.texture.size(),
        );
        self.queue.submit([encoder.finish()]);
        self.mark(dest);
        Ok(())
    }
}

impl Renderer {
    pub(super) fn copy_keyed(&mut self, blit: crate::graphics::SourceKeyBlit<'_>) -> Result<()> {
        let src = blit.source_rect;
        let [x, y, right, bottom] = blit.destination_rect;
        if blit.source.format() != PixelFormat::Argb8888
            || blit.destination.format() != PixelFormat::Argb8888
            || blit.source.id() == blit.destination.id()
            || blit.source.sample_count() != 1
            || blit.destination.sample_count() != 1
        {
            return Err(RenderError::Unsupported);
        }
        if src.left >= src.right
            || src.top >= src.bottom
            || src.right > blit.source.width()
            || src.bottom > blit.source.height()
            || x >= right
            || y >= bottom
            || blit.key.0 > blit.key.1
        {
            return Err(RenderError::InvalidCall);
        }
        let sw = src.right - src.left;
        let sh = src.bottom - src.top;
        for clip in blit.clips {
            if clip.left >= clip.right
                || clip.top >= clip.bottom
                || clip.right > blit.destination.width()
                || clip.bottom > blit.destination.height()
                || i64::from(clip.left) < i64::from(x)
                || i64::from(clip.top) < i64::from(y)
                || i64::from(clip.right) > i64::from(right)
                || i64::from(clip.bottom) > i64::from(bottom)
            {
                return Err(RenderError::InvalidCall);
            }
            // WGSL maps clipped coordinates using integer nearest sampling. Fall back
            // to DirectDraw's 64-bit math if an extreme guest rectangle would wrap.
            let dx = (i64::from(clip.right - 1) - i64::from(x)) as u64;
            let dy = (i64::from(clip.bottom - 1) - i64::from(y)) as u64;
            if dx * u64::from(sw) > u64::from(u32::MAX) || dy * u64::from(sh) > u64::from(u32::MAX)
            {
                return Err(RenderError::Unsupported);
            }
        }
        if blit.clips.is_empty() {
            return Ok(());
        }
        let mut params = [0u32; 28];
        params[..10].copy_from_slice(&[
            src.left,
            src.top,
            sw,
            sh,
            x as u32,
            y as u32,
            (i64::from(right) - i64::from(x)) as u32,
            (i64::from(bottom) - i64::from(y)) as u32,
            blit.key.0,
            blit.key.1,
        ]);
        self.render_rects(
            blit.source,
            blit.destination,
            blit.clips,
            &params,
            false,
            None,
        )?;
        self.stats.source_key_blits += 1;
        Ok(())
    }

    pub(super) fn scale_surface_predicated(
        &mut self,
        src: &Image,
        dst: &Image,
        predicate: &Predicate,
    ) -> Result<()> {
        self.scale_surface_inner(src, src.bounds(), dst, dst.bounds(), true, Some(predicate))
    }

    pub(super) fn copy_display(
        &mut self,
        source: &Image,
        destination: &Image,
        rotation: u32,
    ) -> Result<()> {
        if rotation > 4
            || source.id() == destination.id()
            || source.sample_count() != 1
            || destination.sample_count() != 1
            || source.leased()
            || destination.leased()
        {
            return Err(RenderError::InvalidCall);
        }
        if rotation <= 1
            && source.bounds() == destination.bounds()
            && source.format() == destination.format()
        {
            return self.copy_rect(source, source.bounds(), destination, 0, 0);
        }
        let mut params = [0; 28];
        params[10] = rotation.max(1);
        params[13] = u32::from(super::color_mask(destination).contains(wgpu::ColorWrites::ALPHA));
        params[14] = u32::from(image::green_bits(destination.format()));
        params[16..18].copy_from_slice(&[destination.width(), destination.height()]);
        self.render_rects(
            source,
            destination,
            &[destination.bounds()],
            &params,
            true,
            None,
        )
    }

    pub(super) fn scale_surface(
        &mut self,
        src: &Image,
        from: Rect,
        dst: &Image,
        to: Rect,
        linear: bool,
    ) -> Result<()> {
        self.scale_surface_inner(src, from, dst, to, linear, None)
    }

    fn scale_surface_inner(
        &mut self,
        src: &Image,
        from: Rect,
        dst: &Image,
        to: Rect,
        linear: bool,
        predicate: Option<&Predicate>,
    ) -> Result<()> {
        let inside = |r: Rect, image: &Image| {
            r.left < r.right
                && r.top < r.bottom
                && r.right <= image.width()
                && r.bottom <= image.height()
        };
        if !inside(from, src) || !inside(to, dst) || src.id() == dst.id() {
            return Err(RenderError::InvalidCall);
        }
        if [src, dst].iter().any(|i| {
            i.format().is_depth() || i.format().is_bump() || i.format() == PixelFormat::Index8
        }) {
            return Err(RenderError::Unsupported);
        }
        let signed = |r: Rect| {
            crate::graphics::SignedRect::new(
                r.left as i32,
                r.top as i32,
                r.right as i32,
                r.bottom as i32,
            )
        };
        self.stretch_clips_inner(
            (src, signed(from)),
            (dst, signed(to)),
            &[to],
            linear,
            predicate,
        )
    }

    pub(super) fn stretch_clips(
        &mut self,
        (src, from): (&Image, crate::graphics::SignedRect),
        (dst, to): (&Image, crate::graphics::SignedRect),
        clips: &[Rect],
        linear: bool,
    ) -> Result<()> {
        self.stretch_clips_inner((src, from), (dst, to), clips, linear, None)
    }

    fn stretch_clips_inner(
        &mut self,
        (src, from): (&Image, crate::graphics::SignedRect),
        (dst, to): (&Image, crate::graphics::SignedRect),
        clips: &[Rect],
        linear: bool,
        predicate: Option<&Predicate>,
    ) -> Result<()> {
        let mut params = [0u32; 28];
        for (fields, r) in params[..8].chunks_exact_mut(4).zip([from, to]) {
            fields.copy_from_slice(&[
                r.left as u32,
                r.top as u32,
                r.right.abs_diff(r.left),
                r.bottom.abs_diff(r.top),
            ]);
        }
        params[12..15].copy_from_slice(&[
            u32::from(linear),
            u32::from(super::color_mask(dst).contains(wgpu::ColorWrites::ALPHA)),
            u32::from(image::green_bits(dst.format())),
        ]);
        self.render_rects(src, dst, clips, &params, true, predicate)
    }

    fn render_rects(
        &mut self,
        src: &Image,
        dst: &Image,
        clips: &[Rect],
        params: &[u32; 28],
        stretch: bool,
        predicate: Option<&Predicate>,
    ) -> Result<()> {
        use wgpu::util::DeviceExt;
        let source = self.realize(src, false)?;
        let dest = self.realize(dst, false)?;
        self.flush()?;
        let arguments = predicate
            .map(|predicate| {
                self.guard_arguments(
                    predicate,
                    super::predication::Arguments::Direct(&[3, 1, 0, 0]),
                )
            })
            .transpose()?;
        let display = params[10] != 0 && stretch;
        let (pipeline, entry) = if display {
            let features = self.device.features();
            let source_format = source.gpu.texture.format();
            let destination_format = if dest.srgb_view.is_some() {
                dest.gpu.texture.format().add_srgb_suffix()
            } else {
                dest.gpu.texture.format()
            };
            if !matches!(
                source_format.sample_type(None, Some(features)),
                Some(wgpu::TextureSampleType::Float { .. })
            ) || !matches!(
                destination_format.sample_type(None, Some(features)),
                Some(wgpu::TextureSampleType::Float { .. })
            ) || !destination_format
                .guaranteed_format_features(features)
                .allowed_usages
                .contains(wgpu::TextureUsages::RENDER_ATTACHMENT)
            {
                return Err(RenderError::Unsupported);
            }
            let pipeline = self
                .display_copy_pipelines
                .entry(destination_format)
                .or_insert_with(|| {
                    super::composite::display_copy_pipeline(&self.device, destination_format)
                });
            (&*pipeline, "copy_display")
        } else {
            let (slot, entry, format) = if stretch {
                if dst.format().is_srgb() {
                    (
                        &mut self.srgb_stretch_pipeline,
                        "stretch_rect",
                        image::COLOR.add_srgb_suffix(),
                    )
                } else {
                    (&mut self.stretch_pipeline, "stretch_rect", image::COLOR)
                }
            } else {
                (&mut self.key_pipeline, "keyed_blit", image::COLOR)
            };
            let pipeline = slot.get_or_insert_with(|| {
                super::composite::layer_pipeline(&self.device, entry, format)
            });
            (&*pipeline, entry)
        };
        let constants = self
            .device
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("surface blit rectangles"),
                contents: bytemuck::cast_slice(params),
                usage: wgpu::BufferUsages::UNIFORM,
            });
        let group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some(entry),
            layout: &pipeline.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(if stretch {
                        source.srgb_view.as_ref().unwrap_or(&source.gpu.view)
                    } else {
                        &source.gpu.view
                    }),
                },
                wgpu::BindGroupEntry {
                    binding: 5,
                    resource: constants.as_entire_binding(),
                },
            ],
        });
        let mut encoder = self.device.create_command_encoder(&Default::default());
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some(entry),
                color_attachments: &[Some(super::attachment(
                    if stretch {
                        dest.srgb_view.as_ref().unwrap_or(&dest.gpu.view)
                    } else {
                        &dest.gpu.view
                    },
                    None,
                ))],
                ..Default::default()
            });
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, &group, &[]);
            for clip in clips {
                pass.set_scissor_rect(
                    clip.left,
                    clip.top,
                    clip.right - clip.left,
                    clip.bottom - clip.top,
                );
                if let Some(arguments) = &arguments {
                    pass.draw_indirect(arguments, 0);
                } else {
                    pass.draw(0..3, 0..1);
                }
            }
        }
        self.queue.submit([encoder.finish()]);
        self.mark(dst);
        Ok(())
    }
}

impl Renderer {
    pub(super) fn transfer_image_bytes(
        &mut self,
        memory: &crate::graphics::modern::BufferMemory,
        image: &Image,
        layout: crate::graphics::BufferImageCopy,
    ) -> Result<()> {
        let size = layout.byte_len(image).ok_or(RenderError::InvalidCall)?;
        if layout
            .offset
            .checked_add(size)
            .is_none_or(|n| n > memory.size())
        {
            return Err(RenderError::InvalidCall);
        }
        if memory.tiled_resource().is_some() || image.tiled_resource().is_some() {
            return self.transfer_reserved(
                memory,
                image,
                layout,
                size,
                crate::graphics::modern::TextureAspect::Color,
            );
        }
        let Rect {
            left,
            top,
            right,
            bottom,
        } = layout.region;
        let full = left == 0 && top == 0 && right == image.width() && bottom == image.height();
        self.flush()?;
        if super::blocks::supported(image.format()) {
            return self.transfer_blocks(memory, image, layout, full);
        }
        let resident = self.realize(image, layout.to_image && full)?;
        let texture = &resident.gpu.texture;
        if texture.format().block_copy_size(None) != Some(image.format().bytes_per_pixel()) {
            return Err(RenderError::Unsupported);
        }
        let mut texels = texture.as_image_copy();
        texels.origin.x = left;
        texels.origin.y = top;
        let buffer = self.realize_buffer_memory(memory)?;
        let linear = wgpu::TexelCopyBufferInfo {
            buffer: &buffer,
            layout: wgpu::TexelCopyBufferLayout {
                offset: u64::from(layout.offset),
                bytes_per_row: Some(layout.pitch),
                rows_per_image: None,
            },
        };
        let extent = image::extent(right - left, bottom - top);
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("Pitched buffer-image transfer"),
            });
        if texture.format() == image::COLOR
            && matches!(
                image.format(),
                PixelFormat::Abgr8888 | PixelFormat::Abgr8888Srgb
            )
        {
            self.transfer_rgba_rows(&mut encoder, &buffer, texture, layout)?;
        } else if layout.to_image {
            encoder.copy_buffer_to_texture(linear, texels, extent);
        } else {
            encoder.copy_texture_to_buffer(texels, linear, extent);
        }
        self.queue.submit([encoder.finish()]);
        if layout.to_image {
            resident.revision.set(image.mark_gpu_write());
        } else {
            self.mark_buffer_memory_written(memory);
        }
        Ok(())
    }
}
