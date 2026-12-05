use super::{
    PackedSurface, Renderer, Result, color_layout::ColorLayout, depth_words, kernel, uniform,
};
use crate::{
    graphics::{
        Image, PixelFormat, Rect, RenderError, TypedFormat,
        modern::{BufferMemory, Predicate},
    },
    webgpu::{
        predication::Arguments,
        tiled::{TileGuard, TileGuards},
    },
};
use std::{collections::HashMap, rc::Rc};

type WrittenPages = HashMap<u64, BufferMemory>;

pub(super) struct AttachmentTransfers<'a> {
    region: Rect,
    attachments: Vec<(&'a Image, Rc<PackedSurface>, bool)>,
    guards: TileGuards,
    written: WrittenPages,
}

impl<'a> AttachmentTransfers<'a> {
    pub(super) fn new(region: Rect) -> Self {
        Self {
            region,
            attachments: Vec::new(),
            guards: TileGuards::default(),
            written: HashMap::new(),
        }
    }

    pub(super) fn add(&mut self, image: &'a Image, surface: &Rc<PackedSurface>, writes: bool) {
        if image.tiled_resource().is_some() {
            self.attachments.push((image, surface.clone(), writes));
        }
    }

    pub(super) fn gather(
        &mut self,
        renderer: &mut Renderer,
        encoder: &mut wgpu::CommandEncoder,
    ) -> Result<()> {
        for (image, surface, _) in &self.attachments {
            for slab in surface.slabs() {
                let top = self.region.top.max(slab.first_row);
                let bottom = self.region.bottom.min(slab.first_row + slab.rows);
                if top < bottom {
                    let pitch = slab.words.size() / u64::from(slab.rows);
                    encoder.clear_buffer(
                        &slab.words,
                        pitch * u64::from(top - slab.first_row),
                        Some(pitch * u64::from(bottom - top)),
                    );
                }
            }
            renderer.transfer_tiled_attachment(
                (image, surface, self.region),
                encoder,
                &mut self.guards,
                None,
                None,
            )?;
        }
        Ok(())
    }

    pub(super) fn scatter(
        &mut self,
        renderer: &mut Renderer,
        encoder: &mut wgpu::CommandEncoder,
        predicate: Option<&Predicate>,
    ) -> Result<()> {
        for (image, surface, writes) in &self.attachments {
            if *writes {
                renderer.transfer_tiled_attachment(
                    (image, surface, self.region),
                    encoder,
                    &mut self.guards,
                    predicate,
                    Some(&mut self.written),
                )?;
            }
        }
        Ok(())
    }

    pub(super) fn publish(self, renderer: &mut Renderer) {
        for memory in self.written.values() {
            renderer.mark_buffer_memory_written(memory);
        }
    }
}

impl Renderer {
    fn transfer_tiled_attachment(
        &mut self,
        (image, surface, region): (&Image, &PackedSurface, Rect),
        encoder: &mut wgpu::CommandEncoder,
        guards: &mut TileGuards,
        predicate: Option<&Predicate>,
        mut destination: Option<&mut WrittenPages>,
    ) -> Result<()> {
        let binding = image.tiled_resource().ok_or(RenderError::InvalidCall)?;
        let layout = binding.memory.layout();
        let subresource = binding.subresource;
        let packed = layout
            .subresource_tiling(subresource)
            .is_some_and(|tiling| tiling.first_tile == u32::MAX);
        let [tile_width, tile_height, _] = layout.tile_shape();
        let bytes = image.format().bytes_per_pixel();
        let samples = image.sample_count();
        let words = ColorLayout::select(image.format())
            .map_or_else(|| depth_words(image.format()), ColorLayout::words);
        if !matches!(bytes, 1 | 2 | 4 | 8 | 16) || words != bytes.div_ceil(4) {
            return Err(RenderError::Unsupported);
        }
        let [mask, shift] = component_order(image.format());
        let scatter = destination.is_some();
        let pipeline = self.software.tiled_transfer[usize::from(scatter)]
            .get_or_insert_with(|| {
                let entry = if scatter { "scatter" } else { "gather" };
                kernel(
                    &self.device,
                    "Direct3D sparse attachment transfer",
                    include_str!("tiled_attachment.wgsl"),
                    entry,
                )
            })
            .clone();
        let mut stripes = Vec::new();
        for slab in surface.slabs() {
            let bottom = region.bottom.min(slab.first_row + slab.rows);
            let mut top = region.top.max(slab.first_row);
            while top < bottom {
                let rows = if packed {
                    1
                } else {
                    (tile_height - top % tile_height).min(bottom - top)
                };
                let mut left = region.left;
                while left < region.right {
                    let (tile, offset, available) = layout
                        .row_span(subresource, [left, top, binding.z])
                        .ok_or(RenderError::InvalidCall)?;
                    let width = (region.right - left).min(available);
                    for access in binding.memory.accesses(tile) {
                        let Some(memory) = access.memory else {
                            continue;
                        };
                        let guard = guards
                            .evaluate(self, predicate.into_iter().chain(&access.predicates))?;
                        if matches!(guard, TileGuard::Skip) {
                            continue;
                        }
                        let page = self.realize_buffer_memory(&memory)?;
                        let params = uniform(
                            &self.device,
                            &[
                                offset,
                                ((top - slab.first_row) * image.width() + left) * samples * words,
                                tile_width * samples * bytes,
                                image.width() * samples * words,
                                width * samples,
                                rows,
                                bytes,
                                words,
                                mask,
                                shift,
                                0,
                                0,
                            ],
                        );
                        let group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                            label: Some("Direct3D sparse attachment transfer"),
                            layout: &pipeline.get_bind_group_layout(0),
                            entries: &[
                                wgpu::BindGroupEntry {
                                    binding: 0,
                                    resource: page.as_entire_binding(),
                                },
                                wgpu::BindGroupEntry {
                                    binding: 1,
                                    resource: slab.words.as_entire_binding(),
                                },
                                wgpu::BindGroupEntry {
                                    binding: 2,
                                    resource: params.as_entire_binding(),
                                },
                            ],
                        });
                        let groups = [(width * samples).div_ceil(64), rows, 1];
                        let indirect = guard
                            .predicate()
                            .map(|predicate| {
                                self.guard_arguments(predicate, Arguments::Direct(&groups))
                            })
                            .transpose()?;
                        stripes
                            .try_reserve(1)
                            .map_err(|_| RenderError::OutOfMemory)?;
                        stripes.push((group, groups, indirect));
                        if let Some(written) = &mut destination {
                            written.insert(memory.id(), memory);
                        }
                    }
                    left += width;
                }
                top += rows;
            }
        }
        if !stripes.is_empty() {
            let mut pass = encoder.begin_compute_pass(&Default::default());
            pass.set_pipeline(&pipeline);
            for (group, groups, indirect) in &stripes {
                pass.set_bind_group(0, group, &[]);
                if let Some(indirect) = indirect {
                    pass.dispatch_workgroups_indirect(indirect, 0);
                } else {
                    pass.dispatch_workgroups(groups[0], groups[1], 1);
                }
            }
        }
        Ok(())
    }
}

fn component_order(format: PixelFormat) -> [u32; 2] {
    match format {
        PixelFormat::Argb8888
        | PixelFormat::Argb8888Srgb
        | PixelFormat::Xrgb8888
        | PixelFormat::Xrgb8888Srgb
        | PixelFormat::Typed(TypedFormat::Bgra8Unorm | TypedFormat::Bgrx8Unorm) => [255, 16],
        PixelFormat::Typed(TypedFormat::Bgr565Unorm) => [31, 11],
        PixelFormat::Typed(TypedFormat::Bgra5551Unorm) => [31, 10],
        PixelFormat::Typed(TypedFormat::Bgra4444Unorm) => [15, 8],
        _ => [0, 0],
    }
}

enum CopySurface<'a> {
    Color(super::native::Color<'a>),
    Depth(super::native_depth::Depth<'a>, bool),
    Packed(Rc<PackedSurface>),
}

impl CopySurface<'_> {
    fn packed(&self) -> &Rc<PackedSurface> {
        match self {
            Self::Color(color) => &color.packed,
            Self::Depth(depth, _) => &depth.packed,
            Self::Packed(surface) => surface,
        }
    }

    fn import(&self, renderer: &mut Renderer, encoder: &mut wgpu::CommandEncoder) {
        match self {
            Self::Color(color) => {
                color.read(&mut renderer.software.native, &renderer.device, encoder)
            }
            Self::Depth(depth, _) => depth.read(
                &mut renderer.software.native_depth,
                &renderer.device,
                encoder,
            ),
            Self::Packed(_) => {}
        }
    }

    fn export(&self, renderer: &mut Renderer, encoder: &mut wgpu::CommandEncoder) {
        match self {
            Self::Color(color) => {
                color.write(&mut renderer.software.native, &renderer.device, encoder)
            }
            Self::Depth(depth, stencil) => depth.write(
                &mut renderer.software.native_depth,
                &renderer.device,
                encoder,
                true,
                *stencil,
            ),
            Self::Packed(_) => {}
        }
    }

    fn native(&self) -> bool {
        !matches!(self, Self::Packed(_))
    }
}

impl Renderer {
    fn raster_copy_surface<'a>(
        &mut self,
        image: &'a Image,
        region: Rect,
    ) -> Result<CopySurface<'a>> {
        if image.tiled_resource().is_some() {
            Ok(CopySurface::Packed(
                self.tiled_packed_surface(image, region)?,
            ))
        } else if self.uses_packed_samples(image) {
            Ok(CopySurface::Packed(self.packed_surface(image)?))
        } else if image.format().attachment_depth() {
            Ok(CopySurface::Depth(
                self.software_native_depth(image)?,
                image.format().has_stencil(),
            ))
        } else {
            Ok(CopySurface::Color(self.software_native_color(image)?))
        }
    }

    pub(in crate::webgpu) fn copy_tiled_raster_surface(
        &mut self,
        (source, region): (&Image, Rect),
        (dest, origin): (&Image, [u32; 2]),
        predicate: Option<&Predicate>,
    ) -> Result<()> {
        let width = region.right - region.left;
        let height = region.bottom - region.top;
        let output = Rect {
            left: origin[0],
            top: origin[1],
            right: origin[0] + width,
            bottom: origin[1] + height,
        };
        let format = source.format();
        let samples = source.sample_count();
        let full = region == source.bounds() && output == dest.bounds();
        if (samples > 1 || format.attachment_depth() || dest.format().attachment_depth()) && !full {
            return Err(RenderError::InvalidCall);
        }
        let words =
            ColorLayout::select(format).map_or_else(|| depth_words(format), ColorLayout::words);
        let stride = words * samples * 4;
        self.flush()?;
        let input = self.raster_copy_surface(source, region)?;
        let target = self.raster_copy_surface(dest, output)?;
        let mut gather = AttachmentTransfers::new(region);
        gather.add(source, input.packed(), false);
        let mut scatter = AttachmentTransfers::new(output);
        scatter.add(dest, target.packed(), true);
        let mut encoder = self.device.create_command_encoder(&Default::default());
        input.import(self, &mut encoder);
        if !full || predicate.is_some() {
            target.import(self, &mut encoder);
        }
        gather.gather(self, &mut encoder)?;
        let full_rows = width == source.width() && width == dest.width();
        let mut row = 0;
        while row < height {
            let from_y = region.top + row;
            let to_y = output.top + row;
            let from = input.packed().slab_at(from_y);
            let to = target.packed().slab_at(to_y);
            let rows = if full_rows {
                (from.first_row + from.rows - from_y)
                    .min(to.first_row + to.rows - to_y)
                    .min(height - row)
            } else {
                1
            };
            let from_byte = ((from_y - from.first_row) * source.width() + region.left) * stride;
            let to_byte = ((to_y - to.first_row) * dest.width() + output.left) * stride;
            let size = rows * width * stride;
            if let Some(predicate) = predicate.filter(|_| dest.tiled_resource().is_none()) {
                self.encode_unaligned_buffer_copy(
                    &mut encoder,
                    (&from.words, from_byte),
                    (&to.words, to_byte),
                    size,
                    Some(predicate),
                )?;
            } else {
                encoder.copy_buffer_to_buffer(
                    &from.words,
                    u64::from(from_byte),
                    &to.words,
                    u64::from(to_byte),
                    u64::from(size),
                );
            }
            row += rows;
        }
        target.export(self, &mut encoder);
        scatter.scatter(self, &mut encoder, predicate)?;
        self.queue.submit([encoder.finish()]);
        scatter.publish(self);
        if target.native() {
            self.mark(dest);
        } else {
            dest.mark_gpu_write();
        }
        Ok(())
    }
}
