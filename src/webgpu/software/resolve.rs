//! Region resolves share the usual packed sample encoding. Keep native 1x
//! destinations linear so a subrectangle write doesn't round-trip the image.
use super::{
    COLOR, ColorLayout, OUTPUT, PackedSurface, RASTER, Renderer, Result, encode, kernel,
    tiled_attachment::AttachmentTransfers, uniform,
};
use crate::{
    graphics::{
        Image, PixelFormat, Rect, RenderError, Renderer as _,
        modern::{Predicate, ResolveMode, ResolveRegion, TextureAspect, TextureMutation},
    },
    webgpu::image,
};

fn mode_id(mode: ResolveMode) -> u32 {
    match mode {
        ResolveMode::Decompress => 0,
        ResolveMode::Min => 1,
        ResolveMode::Max => 2,
        ResolveMode::Average => 3,
    }
}

impl Renderer {
    pub(in crate::webgpu) fn resolve_software_surface(
        &mut self,
        source: &Image,
        dest: &Image,
        predicate: Option<&Predicate>,
    ) -> Result<()> {
        if source.bounds() != dest.bounds() {
            return Err(RenderError::InvalidCall);
        }
        self.resolve_color_region(
            ResolveRegion {
                source,
                dest,
                region: source.bounds(),
                origin: [0, 0],
                aspect: TextureAspect::Color,
                mode: ResolveMode::Average,
            },
            predicate,
        )
    }

    pub(in crate::webgpu) fn resolve_color_region(
        &mut self,
        request: ResolveRegion<'_>,
        predicate: Option<&Predicate>,
    ) -> Result<()> {
        let [width, height] = request.extent().ok_or(RenderError::InvalidCall)?;
        let ResolveRegion {
            source,
            dest,
            region,
            origin: [x, y],
            mode,
            ..
        } = request;
        if source.id() == dest.id() {
            return Ok(());
        }
        if source.sample_count() == 1 {
            return match predicate {
                Some(test) => self.mutate_texture_predicated(
                    TextureMutation::Copy {
                        source,
                        dest,
                        region,
                        origin: [x, y],
                    },
                    test,
                ),
                None => self.copy_rect(source, region, dest, x, y),
            };
        }
        // A full native average is already available from the producing pass.
        if mode == ResolveMode::Average
            && region == source.bounds()
            && region == dest.bounds()
            && !self.uses_software_resolve(source)
            && dest.tiled_resource().is_none()
        {
            return match predicate {
                Some(test) => self.resolve_predicated(source, dest, test),
                None => self.resolve_color(source, dest),
            };
        }
        let layout = ColorLayout::select(source.format()).ok_or(RenderError::Unsupported)?;
        self.flush()?;
        let tiled_source = source.tiled_resource().is_some();
        let imported = if tiled_source || self.uses_packed_samples(source) {
            None
        } else {
            Some(self.software_native_color_region(source, region)?)
        };
        let packed = match &imported {
            Some(native) => native.packed.clone(),
            None if tiled_source => self.tiled_packed_surface(source, region)?,
            None => self.packed_surface(source)?,
        };
        let mut encoder = self.device.create_command_encoder(&Default::default());
        let mut transfers = AttachmentTransfers::new(region);
        transfers.add(source, &packed, false);
        transfers.gather(self, &mut encoder)?;
        if let Some(native) = &imported {
            native.read(&mut self.software.native, &self.device, &mut encoder);
        }
        if dest.tiled_resource().is_some() || mode == ResolveMode::Decompress {
            return self.resolve_to_packed(request, &packed, layout, predicate, encoder);
        }
        let rows = packed.slab_at(region.top).rows.min(height);
        let to = self.realize(
            dest,
            predicate.is_none() && width == dest.width() && height == dest.height(),
        )?;
        let format = to.gpu.texture.format();
        let bytes = format
            .block_copy_size(None)
            .ok_or(RenderError::Unsupported)?;
        let pitch = (width * bytes).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
        let size = u64::from(pitch) * u64::from(rows);
        if size > self.packed_storage_limit() {
            return Err(RenderError::OutOfMemory);
        }
        let pixels_per_cell = (4 / bytes).max(1);
        let staging = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Direct3D software color resolve"),
            size,
            usage: wgpu::BufferUsages::STORAGE
                | wgpu::BufferUsages::COPY_SRC
                | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let [r, g, b, a] = layout.widths;
        let mut params = [
            width,
            0,
            pitch / 4,
            layout.kind as u32,
            r,
            g,
            b,
            a,
            layout.words(),
            bytes,
            match source.format() {
                PixelFormat::Typed(packed)
                    if packed.packed16_channels().is_some() || packed.is_rgb32() =>
                {
                    2
                }
                _ => u32::from(format == image::COLOR),
            },
            source.sample_count(),
            packed.width,
            region.left - packed.left,
            0,
            mode_id(mode),
        ];
        let pipeline = self
            .software
            .resolve
            .get_or_insert_with(|| {
                let shader = [RASTER, OUTPUT, COLOR, include_str!("resolve.wgsl")].join("\n");
                kernel(
                    &self.device,
                    "Direct3D software color resolve",
                    &shader,
                    "resolve_samples",
                )
            })
            .clone();
        let linear = wgpu::TexelCopyBufferInfo {
            buffer: &staging,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(pitch),
                rows_per_image: None,
            },
        };
        for slab in packed.slabs() {
            let top = slab.first_row.max(region.top);
            let bottom = (slab.first_row + slab.rows).min(region.bottom);
            if top >= bottom {
                continue;
            }
            let rows = bottom - top;
            params[1] = rows;
            params[14] = top - slab.first_row;
            let uniform = uniform(&self.device, &params);
            let groups = [width.div_ceil(8 * pixels_per_cell), rows.div_ceil(8)];
            let guarded = self.guard_software_dispatch(predicate, groups)?;
            let mut image = to.gpu.texture.as_image_copy();
            image.origin.x = x;
            image.origin.y = y + (top - region.top);
            let extent = image::extent(width, rows);
            if guarded.is_some() {
                encoder.copy_texture_to_buffer(image, linear, extent);
            }
            encode(
                &mut encoder,
                &self.device,
                &pipeline,
                &[&slab.words, &staging, &uniform],
                groups,
                guarded.as_ref(),
            );
            encoder.copy_buffer_to_texture(linear, image, extent);
        }
        self.queue.submit([encoder.finish()]);
        self.mark(dest);
        Ok(())
    }

    fn resolve_to_packed(
        &mut self,
        request: ResolveRegion<'_>,
        packed: &PackedSurface,
        layout: ColorLayout,
        predicate: Option<&Predicate>,
        mut encoder: wgpu::CommandEncoder,
    ) -> Result<()> {
        let ResolveRegion {
            source,
            dest,
            region,
            origin: [x, y],
            mode,
            ..
        } = request;
        let width = region.right - region.left;
        let height = region.bottom - region.top;
        let bounds = Rect {
            left: x,
            top: y,
            right: x + width,
            bottom: y + height,
        };
        let tiled = dest.tiled_resource().is_some();
        let native = (!tiled && !self.uses_packed_samples(dest))
            .then(|| self.software_native_color_region(dest, bounds))
            .transpose()?;
        let output = match &native {
            Some(bridge) => {
                // The native export is scissored. Only a skipped dispatch
                // needs the previous samples inside the destination region.
                if predicate.is_some() {
                    bridge.read(&mut self.software.native, &self.device, &mut encoder);
                }
                bridge.packed.clone()
            }
            None if tiled => self.tiled_packed_surface(dest, bounds)?,
            None => self.packed_surface(dest)?,
        };
        let pipeline = self
            .software
            .resolve_packed
            .get_or_insert_with(|| {
                let shader = [RASTER, OUTPUT, COLOR, include_str!("resolve.wgsl")].join("\n");
                kernel(
                    &self.device,
                    "Direct3D packed sample resolve",
                    &shader,
                    "resolve_packed",
                )
            })
            .clone();
        let [r, g, b, a] = layout.widths;
        let words = layout.words();
        let mut row = 0;
        while row < height {
            let from = packed.slab_at(region.top + row);
            let to = output.slab_at(y + row);
            let top = region.top + row - from.first_row;
            let start = y + row - to.first_row;
            let rows = (height - row).min(from.rows - top).min(to.rows - start);
            let config = uniform(
                &self.device,
                &[
                    width,
                    rows,
                    output.width * dest.sample_count() * words,
                    layout.kind as u32,
                    r,
                    g,
                    b,
                    a,
                    words,
                    x - output.left,
                    start,
                    source.sample_count(),
                    packed.width,
                    region.left - packed.left,
                    top,
                    mode_id(mode),
                ],
            );
            let groups = [width.div_ceil(8), rows.div_ceil(8)];
            let guarded = self.guard_software_dispatch(predicate, groups)?;
            encode(
                &mut encoder,
                &self.device,
                &pipeline,
                &[&from.words, &to.words, &config],
                groups,
                guarded.as_ref(),
            );
            row += rows;
        }
        if let Some(bridge) = &native {
            bridge.write(&mut self.software.native, &self.device, &mut encoder);
        }
        let mut transfers = AttachmentTransfers::new(bounds);
        transfers.add(dest, &output, true);
        transfers.scatter(self, &mut encoder, predicate)?;
        self.queue.submit([encoder.finish()]);
        transfers.publish(self);
        if native.is_some() {
            self.mark(dest);
        } else {
            dest.mark_gpu_write();
        }
        Ok(())
    }
}
