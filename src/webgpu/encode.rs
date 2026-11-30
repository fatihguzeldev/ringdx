use std::borrow::Cow;

use bytemuck::{Pod, Zeroable};
use wgpu::util::DeviceExt;

use crate::graphics::{
    Blit, Clear, Draw, PixelData, PixelFormat, Present, Rect, Scale, Texture, TextureDesc, Topology,
};

use super::pipeline::{ClearKey, DrawTarget, SamplerKey};
use super::{
    BrowserResult, GpuImage, ScratchPurpose, WebGpu, argb, default_colors, extent, format_code,
    gpu_error, rect_origin, rgba_lookup, write_rgba,
};

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct ScaleParams {
    source: [f32; 4],
    target: [f32; 4],
    alpha_flags: [u32; 4],
}

impl WebGpu {
    pub(super) fn scale(&mut self, encoder: &mut wgpu::CommandEncoder, scale: &Scale) {
        let source = self.image(&scale.source);
        let target = self.image(&scale.target);
        let rect = |rect: Rect| {
            [
                rect.left as f32,
                rect.top as f32,
                rect.right as f32,
                rect.bottom as f32,
            ]
        };
        let uniform = self.uniform(&ScaleParams {
            source: rect(scale.source_rect),
            target: rect(scale.target_rect),
            alpha_flags: [
                u32::from(scale.source.desc().format == PixelFormat::Xrgb8888),
                u32::from(scale.target.desc().format == PixelFormat::Xrgb8888),
                0,
                0,
            ],
        });
        let sampler = self.pipelines.sampler(
            &self.device,
            SamplerKey {
                address_u: 3,
                address_v: 3,
                address_w: 3,
                mag: 2,
                min: 2,
                mip: 1,
            },
        );
        let pipeline = self.pipelines.scale(&self.device, target.format);
        let bindings = self.bind(
            &pipeline,
            &[
                buffer_entry(0, &uniform),
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&source.view),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::Sampler(&sampler),
                },
            ],
        );
        let mut pass = color_pass(
            encoder,
            &target.view,
            wgpu::LoadOp::Load,
            "ringdx linear scale",
        );
        pass.set_pipeline(&pipeline);
        pass.set_bind_group(0, &bindings, &[]);
        pass.set_scissor_rect(
            scale.target_rect.left as u32,
            scale.target_rect.top as u32,
            scale.target_rect.width(),
            scale.target_rect.height(),
        );
        pass.draw(0..3, 0..1);
    }
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct StageParams {
    operation: [u32; 4],
    color_args: [u32; 4],
    alpha_args: [u32; 4],
    addressing: [u32; 4],
    constant_color: [f32; 4],
    border_color: [f32; 4],
    bump_matrix: [f32; 4],
    bump_luminance: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct DrawParams {
    flags: [u32; 4],
    alpha: [u32; 4],
    fog_color: [f32; 4],
    texture_factor: [f32; 4],
    stages: [StageParams; 8],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct BlitParams {
    source_rect: [i32; 4],
    target_rect: [i32; 4],
    formats_rop_flags: [u32; 4],
    keys: [u32; 4],
    fill: [u32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct PresentParams {
    flags: [u32; 4],
    transform: [[f32; 4]; 3],
}

impl WebGpu {
    pub(super) fn upload(
        &mut self,
        texture: &Texture,
        rect: Rect,
        pixels: &PixelData,
    ) -> BrowserResult<()> {
        let desc = texture.desc();
        let format = desc.format;
        if format.is_depth() || !desc.rect().contains(rect) {
            return Err(gpu_error("invalid packed upload to graphics backing"));
        }
        pixels
            .validate(rect.width(), rect.height(), format)
            .map_err(gpu_error)?;
        let image = self.image(texture);
        let (bytes, pitch) = if format.bytes_per_pixel() == 4 {
            if pixels.pitch.is_multiple_of(4) {
                (Cow::Borrowed(pixels.bytes.as_slice()), pixels.pitch)
            } else {
                let row = rect.width() * 4;
                let mut contiguous =
                    Vec::with_capacity((u64::from(row) * u64::from(rect.height())) as usize);
                for y in 0..rect.height() as usize {
                    let offset = y * pixels.pitch as usize;
                    contiguous.extend_from_slice(&pixels.bytes[offset..offset + row as usize]);
                }
                (Cow::Owned(contiguous), row)
            }
        } else {
            (
                Cow::Owned(unpack_pixels(format, rect.width(), rect.height(), pixels)),
                rect.width() * 4,
            )
        };
        self.queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                origin: rect_origin(rect),
                ..image.texture.as_image_copy()
            },
            &bytes,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(pitch),
                rows_per_image: Some(rect.height()),
            },
            extent(rect.width(), rect.height()),
        );
        Ok(())
    }

    pub(super) fn blit(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        blit: &Blit,
        composition: Option<(&GpuImage, PixelFormat)>,
    ) -> BrowserResult<()> {
        let src_format = blit.source.as_ref().map(|texture| texture.desc().format);
        let (target, dest_format) = composition
            .map(|(image, format)| (image.clone(), format))
            .unwrap_or_else(|| (self.image(&blit.target), blit.target.desc().format));
        if dest_format.is_depth() || src_format.is_some_and(PixelFormat::is_depth) {
            return Err(gpu_error("color blit cannot use a depth backing"));
        }
        let target_size = target.texture.size();
        let target_bounds = Rect::new(0, 0, target_size.width as i32, target_size.height as i32);
        let regions: Vec<_> = if blit.clips.is_empty() {
            blit.target_rect
                .intersect(target_bounds)
                .into_iter()
                .collect()
        } else {
            blit.clips
                .iter()
                .filter_map(|clip| clip.intersect(blit.target_rect)?.intersect(target_bounds))
                .collect()
        };
        if regions.is_empty() {
            return Ok(());
        }
        let mut source = match &blit.source {
            Some(texture) => {
                if !texture.desc().rect().contains(blit.source_rect) {
                    return Err(gpu_error("blit source rectangle exceeds the backing"));
                }
                Some(self.image(texture))
            }
            None => None,
        };
        if source
            .as_ref()
            .is_some_and(|source| source.texture == target.texture)
        {
            source = Some(self.snapshot(
                encoder,
                source.as_ref().expect("source aliases target"),
                ScratchPurpose::BlitSource,
            ));
        }
        if let Some(source) = &source {
            let dimensions_match = blit.source_rect.width() == blit.target_rect.width()
                && blit.source_rect.height() == blit.target_rect.height();
            if src_format == Some(dest_format)
                && source.format == target.format
                && dimensions_match
                && blit.rop == 0xcc
                && blit.source_key.is_none()
                && blit.target_key.is_none()
                && !blit.mirror_x
                && !blit.mirror_y
            {
                for region in regions {
                    let x = blit.source_rect.left + (region.left - blit.target_rect.left);
                    let y = blit.source_rect.top + (region.top - blit.target_rect.top);
                    encoder.copy_texture_to_texture(
                        wgpu::TexelCopyTextureInfo {
                            origin: wgpu::Origin3d {
                                x: x as u32,
                                y: y as u32,
                                z: 0,
                            },
                            ..source.texture.as_image_copy()
                        },
                        wgpu::TexelCopyTextureInfo {
                            origin: rect_origin(region),
                            ..target.texture.as_image_copy()
                        },
                        extent(region.width(), region.height()),
                    );
                }
                return Ok(());
            }
        }

        let needs_destination =
            blit.target_key.is_some() || ((blit.rop ^ (blit.rop >> 1)) & 0x55) != 0;
        let previous = if needs_destination {
            self.snapshot(encoder, &target, ScratchPurpose::BlitDestination)
        } else {
            self.default_texture.clone()
        };
        let palette_needed = src_format != Some(dest_format)
            && (src_format == Some(PixelFormat::Indexed8) || dest_format == PixelFormat::Indexed8);
        let palettes = if palette_needed {
            let fallback = default_colors();
            let packed = [
                *blit.source_palette.as_deref().unwrap_or(&fallback),
                *blit.target_palette.as_deref().unwrap_or(&fallback),
            ];
            self.lookup(bytemuck::cast_slice(&packed), 256, 2)
        } else {
            self.default_palette.clone()
        };
        let [src_low, src_high] = blit.source_key.unwrap_or([0; 2]);
        let [dst_low, dst_high] = blit.target_key.unwrap_or([0; 2]);
        let flags = u32::from(source.is_some())
            | (u32::from(blit.source_key.is_some()) << 1)
            | (u32::from(blit.target_key.is_some()) << 2)
            | (u32::from(blit.mirror_x) << 3)
            | (u32::from(blit.mirror_y) << 4)
            | (u32::from(needs_destination) << 5);
        let uniform = self.uniform(&BlitParams {
            source_rect: rect_words(blit.source_rect),
            target_rect: rect_words(blit.target_rect),
            formats_rop_flags: [
                format_code(src_format.unwrap_or(dest_format)),
                format_code(dest_format),
                blit.rop.into(),
                flags,
            ],
            keys: [src_low, src_high, dst_low, dst_high],
            fill: [blit.fill.unwrap_or(0), 0, 0, 0],
        });
        let pipeline = self.pipelines.blit(&self.device, target.format);
        let bind_group = self.bind(
            &pipeline,
            &[
                buffer_entry(0, &uniform),
                texture_entry(1, source.as_ref().unwrap_or(&self.default_texture)),
                texture_entry(2, &previous),
                texture_entry(3, &palettes),
            ],
        );
        let mut pass = color_pass(encoder, &target.view, wgpu::LoadOp::Load, "ringdx blit");
        pass.set_pipeline(&pipeline);
        pass.set_bind_group(0, &bind_group, &[]);
        for region in regions {
            pass.set_scissor_rect(
                region.left as u32,
                region.top as u32,
                region.width(),
                region.height(),
            );
            pass.draw(0..3, 0..1);
        }
        Ok(())
    }

    pub(super) fn clear(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        clear: &Clear,
    ) -> BrowserResult<()> {
        let color = clear.color.zip(clear.target.as_ref());
        let depth_requested = clear.depth_value.is_some() || clear.stencil_value.is_some();
        let depth = if depth_requested {
            Some(
                clear
                    .depth
                    .as_ref()
                    .ok_or_else(|| gpu_error("missing depth backing"))?,
            )
        } else {
            None
        };
        let target = match (color, depth) {
            (Some((_, color)), _) => color,
            (None, Some(depth)) => depth,
            (None, None) => return Ok(()),
        };
        let sample_count = target.sample_count();
        let bounds = target.desc().rect();
        let color = color.map(|(value, texture)| {
            (
                quantized_color(argb(value), texture.desc().format),
                self.image(texture),
            )
        });
        let depth = depth.map(|texture| self.image(texture));
        let has_stencil = depth
            .as_ref()
            .is_some_and(|image| image.format == wgpu::TextureFormat::Depth24PlusStencil8);
        if clear.stencil_value.is_some() && !has_stencil {
            return Err(gpu_error(
                "the selected depth backing has no stencil aspect",
            ));
        }
        let regions: Vec<_> = if clear.rects.is_empty() {
            vec![bounds]
        } else {
            clear
                .rects
                .iter()
                .filter_map(|rect| rect.intersect(bounds))
                .collect()
        };
        if regions.is_empty() {
            return Ok(());
        }
        self.resolve_bytes += color.as_ref().map_or(0, |(_, image)| image.resolve_bytes());
        let entire_surface = regions.contains(&bounds);
        let colors = [color.as_ref().map(|(value, image)| {
            image.color_attachment(if entire_surface {
                wgpu::LoadOp::Clear(wgpu::Color {
                    r: f64::from(value[0]),
                    g: f64::from(value[1]),
                    b: f64::from(value[2]),
                    a: f64::from(value[3]),
                })
            } else {
                wgpu::LoadOp::Load
            })
        })];
        let attachment = depth
            .as_ref()
            .map(|image| wgpu::RenderPassDepthStencilAttachment {
                view: &image.view,
                depth_ops: Some(wgpu::Operations {
                    load: match clear.depth_value.filter(|_| entire_surface) {
                        Some(value) => wgpu::LoadOp::Clear(value),
                        None => wgpu::LoadOp::Load,
                    },
                    store: wgpu::StoreOp::Store,
                }),
                stencil_ops: has_stencil.then_some(wgpu::Operations {
                    load: match clear.stencil_value.filter(|_| entire_surface) {
                        Some(value) => wgpu::LoadOp::Clear(value),
                        None => wgpu::LoadOp::Load,
                    },
                    store: wgpu::StoreOp::Store,
                }),
            });
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("ringdx clear"),
            color_attachments: if color.is_some() { &colors } else { &[] },
            depth_stencil_attachment: attachment,
            ..Default::default()
        });
        if !entire_surface {
            let values = [
                color.as_ref().map(|(value, _)| *value).unwrap_or([0.0; 4]),
                [clear.depth_value.unwrap_or(0.0), 0.0, 0.0, 0.0],
            ];
            let uniform = self.uniform(&values);
            let pipeline = self.pipelines.clear(
                &self.device,
                ClearKey {
                    sample_count,
                    color: color.as_ref().map(|(_, image)| image.format),
                    depth: depth.as_ref().map(|image| image.format),
                    write_depth: clear.depth_value.is_some(),
                    write_stencil: clear.stencil_value.is_some(),
                },
            );
            let bind_group = self.bind(&pipeline, &[buffer_entry(0, &uniform)]);
            pass.set_pipeline(&pipeline);
            pass.set_bind_group(0, &bind_group, &[]);
            if let Some(stencil) = clear.stencil_value {
                pass.set_stencil_reference(stencil);
            }
            for region in regions {
                pass.set_scissor_rect(
                    region.left as u32,
                    region.top as u32,
                    region.width(),
                    region.height(),
                );
                pass.draw(0..3, 0..1);
            }
        }
        Ok(())
    }

    pub(super) fn draw(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        draw: &Draw,
    ) -> BrowserResult<()> {
        if draw.vertices.is_empty() {
            return Ok(());
        }
        let desc = draw.target.desc();
        if desc.format.is_depth() || desc.format == PixelFormat::Indexed8 || draw.stages.len() > 8 {
            return Err(gpu_error(
                "draw target or texture state is unavailable on WebGPU",
            ));
        }
        if draw
            .indices
            .iter()
            .any(|&index| index as usize >= draw.vertices.len())
        {
            return Err(gpu_error("draw index exceeds its validated vertex range"));
        }
        let Some(scissor) = scissor(draw) else {
            return Ok(());
        };
        let target = self.image(&draw.target);
        let depth = draw.depth.as_ref().map(|texture| self.image(texture));
        let (topology, indices, cull) = raster_indices(draw);
        let mut draw_flags = u32::from(draw.state.fog_enabled)
            | (u32::from(draw.state.specular_enabled) << 1)
            | (u32::from(draw.state.dither) << 2);
        let packed_blend = restricted_channels(desc.format) && draw.state.blend.is_some();
        let mut backend_state = draw.state.clone();
        if packed_blend {
            draw_flags |= 8;
            backend_state.blend = None;
        }
        let previous = if packed_blend {
            self.scratch_image(&target, ScratchPurpose::PackedBlend)
        } else {
            self.default_texture.clone()
        };
        let blend_params = draw
            .state
            .blend
            .map(|blend| {
                let factors = match blend.source {
                    12 => [5, 6],
                    13 => [6, 5],
                    _ => [blend.source, blend.destination],
                };
                [factors[0], factors[1], blend.operation]
            })
            .unwrap_or([0; 3]);
        let mut params = DrawParams {
            flags: [
                draw.stages.len() as u32,
                format_code(desc.format),
                draw_flags,
                draw.state.alpha_test.map(|test| test.function).unwrap_or(8),
            ],
            alpha: [
                draw.state
                    .alpha_test
                    .map(|test| u32::from(test.reference))
                    .unwrap_or(0),
                blend_params[0],
                blend_params[1],
                blend_params[2],
            ],
            fog_color: argb(draw.state.fog_color),
            texture_factor: argb(draw.state.texture_factor),
            stages: [StageParams::zeroed(); 8],
        };
        let mut images: [_; 8] = std::array::from_fn(|_| self.default_texture.clone());
        let fallbacks = SamplerKey {
            address_u: 3,
            address_v: 3,
            address_w: 3,
            mag: 1,
            min: 1,
            mip: 0,
        };
        let default_sampler = self.pipelines.sampler(&self.device, fallbacks);
        let mut samplers: [_; 8] = std::array::from_fn(|_| default_sampler.clone());
        let uses_palettes = draw.stages.iter().any(|stage| {
            stage
                .texture
                .as_ref()
                .is_some_and(|texture| texture.desc().format == PixelFormat::Indexed8)
        });
        let mut palettes = uses_palettes.then(|| Box::new([default_colors(); 8]));
        let mut reused_target = None;
        for (slot, stage) in draw.stages.iter().enumerate() {
            let mut format = PixelFormat::Rgba8888;
            if let Some(texture) = &stage.texture {
                format = texture.desc().format;
                if format.is_depth() {
                    return Err(gpu_error(
                        "a fixed function color stage cannot sample depth",
                    ));
                }
                if stage.mip_filter > 1 && !stage.mipmaps.is_empty() {
                    images[slot] = self.sampled_image(encoder, texture, &stage.mipmaps)?;
                } else if texture.id() == draw.target.id() {
                    images[slot] = reused_target
                        .get_or_insert_with(|| {
                            self.snapshot(encoder, &target, ScratchPurpose::DrawFeedback)
                        })
                        .clone();
                } else {
                    images[slot] = self.image(texture);
                }
                if let (PixelFormat::Indexed8, Some(palettes), Some(palette)) =
                    (format, &mut palettes, &stage.palette)
                {
                    palettes[slot] = **palette;
                }
            }
            let sampler = SamplerKey {
                address_u: stage.address_u,
                address_v: stage.address_v,
                address_w: 3,
                mag: stage.mag_filter,
                min: stage.min_filter,
                mip: stage.mip_filter,
            };
            samplers[slot] = self.pipelines.sampler(&self.device, sampler);
            let [color0, color1, color2] = stage.color_args;
            let [alpha0, alpha1, alpha2] = stage.alpha_args;
            params.stages[slot] = StageParams {
                operation: [
                    stage.coordinate.into(),
                    stage.color_op,
                    stage.alpha_op,
                    u32::from(stage.texture.is_some())
                        | (u32::from(stage.projected) << 1)
                        | (format_code(format) << 8),
                ],
                color_args: [color0, color1, color2, stage.result_arg],
                alpha_args: [alpha0, alpha1, alpha2, stage.min_filter],
                addressing: [
                    stage.address_u,
                    stage.address_v,
                    stage.mag_filter,
                    stage.mip_filter,
                ],
                constant_color: argb(stage.constant),
                border_color: argb(stage.border_color),
                bump_matrix: stage.bump_matrix,
                bump_luminance: [stage.bump_scale, stage.bump_offset, 0.0, 0.0],
            };
        }
        let palette = match palettes {
            Some(data) => self.lookup(bytemuck::cast_slice(data.as_ref()), 256, 8),
            None => self.default_palette.clone(),
        };
        let pipeline = self.pipelines.draw(
            &self.device,
            DrawTarget {
                color: target.format,
                depth: depth.as_ref().map(|image| image.format),
                destination_alpha: matches!(
                    desc.format,
                    PixelFormat::Argb1555
                        | PixelFormat::Argb4444
                        | PixelFormat::Argb8888
                        | PixelFormat::Rgba8888
                ),
            },
            topology,
            &backend_state,
            cull,
        );
        let uniform = self.uniform(&params);
        let mut bindings = Vec::with_capacity(19);
        bindings.push(buffer_entry(0, &uniform));
        bindings.extend(
            images
                .iter()
                .enumerate()
                .map(|(slot, image)| texture_entry(slot as u32 + 1, image)),
        );
        bindings.extend(
            samplers
                .iter()
                .enumerate()
                .map(|(slot, sampler)| wgpu::BindGroupEntry {
                    binding: slot as u32 + 9,
                    resource: wgpu::BindingResource::Sampler(sampler),
                }),
        );
        bindings.push(texture_entry(17, &palette));
        bindings.push(texture_entry(18, &previous));
        let bind_group = self.bind(&pipeline, &bindings);
        let vertices = draw.vertices.as_slice();
        let vertex_buffer = self
            .device
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("ringdx legacy vertices"),
                contents: bytemuck::cast_slice(vertices),
                usage: wgpu::BufferUsages::VERTEX,
            });
        let index_buffer = indices
            .as_ref()
            .filter(|indices| !indices.is_empty())
            .map(|indices| {
                self.device
                    .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                        label: Some("ringdx legacy indices"),
                        contents: bytemuck::cast_slice(indices),
                        usage: wgpu::BufferUsages::INDEX,
                    })
            });
        if indices.as_ref().is_some_and(|indices| indices.is_empty()) {
            return Ok(());
        }
        let stencil_attachment =
            depth
                .as_ref()
                .map(|depth| wgpu::RenderPassDepthStencilAttachment {
                    view: &depth.view,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Load,
                        store: wgpu::StoreOp::Store,
                    }),
                    stencil_ops: (depth.format == wgpu::TextureFormat::Depth24PlusStencil8)
                        .then_some(wgpu::Operations {
                            load: wgpu::LoadOp::Load,
                            store: wgpu::StoreOp::Store,
                        }),
                });
        let draw_range =
            |encoder: &mut wgpu::CommandEncoder, range: std::ops::Range<u32>, region: Rect| {
                let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("ringdx legacy Direct3D"),
                    color_attachments: &[Some(color_attachment(&target.view, wgpu::LoadOp::Load))],
                    depth_stencil_attachment: stencil_attachment.clone(),
                    ..Default::default()
                });
                pass.set_pipeline(&pipeline);
                pass.set_bind_group(0, &bind_group, &[]);
                pass.set_vertex_buffer(0, vertex_buffer.slice(..));
                pass.set_scissor_rect(
                    region.left as u32,
                    region.top as u32,
                    region.width(),
                    region.height(),
                );
                if let Some(stencil) = draw.state.stencil {
                    pass.set_stencil_reference(stencil.reference);
                }
                if let Some(buffer) = &index_buffer {
                    pass.set_index_buffer(buffer.slice(..), wgpu::IndexFormat::Uint32);
                    pass.draw_indexed(range, 0, 0..1);
                } else {
                    pass.draw(range, 0..1);
                }
            };
        let count = indices
            .as_ref()
            .map_or(vertices.len(), |indices| indices.len()) as u32;
        if packed_blend {
            let primitive_size = match topology {
                Topology::PointList => 1,
                Topology::LineList => 2,
                Topology::TriangleList => 3,
            };
            for start in (0..count).step_by(primitive_size) {
                let range = start..(start + primitive_size as u32).min(count);
                let Some(region) =
                    primitive_region(draw, indices.as_deref(), range.clone(), scissor)
                else {
                    continue;
                };
                let origin = rect_origin(region);
                encoder.copy_texture_to_texture(
                    wgpu::TexelCopyTextureInfo {
                        origin,
                        ..target.texture.as_image_copy()
                    },
                    wgpu::TexelCopyTextureInfo {
                        origin,
                        ..previous.texture.as_image_copy()
                    },
                    extent(region.width(), region.height()),
                );
                draw_range(encoder, range, region);
            }
        } else {
            draw_range(encoder, 0..count, scissor);
        }
        Ok(())
    }

    pub(super) fn encode_present(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        present: &Present,
    ) -> BrowserResult<Option<wgpu::SurfaceTexture>> {
        if self.canvas.is_none() {
            return Ok(None);
        }
        let desc = present.texture.desc();
        if desc.format.is_depth() {
            return Err(gpu_error("a depth backing cannot be presented"));
        }
        let mut source = self.image(&present.texture);
        if !present.overlays.is_empty() {
            source = self.snapshot(encoder, &source, ScratchPurpose::Overlay);
            for overlay in &present.overlays {
                self.blit(encoder, overlay, Some((&source, desc.format)))?;
            }
        }

        let max = self.max_extent();
        let canvas = self.canvas.as_mut().expect("verified canvas");
        let [width, height] = canvas.canvas.size();
        if width == 0 || height == 0 {
            return Ok(None);
        }
        if width > max || height > max {
            return Err(gpu_error("canvas exceeds the device extent limit"));
        }
        if canvas.config.width != width || canvas.config.height != height {
            canvas.config.width = width;
            canvas.config.height = height;
            canvas.surface.configure(&self.device, &canvas.config);
        }
        let frame = match canvas.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(frame)
            | wgpu::CurrentSurfaceTexture::Suboptimal(frame) => frame,
            wgpu::CurrentSurfaceTexture::Timeout | wgpu::CurrentSurfaceTexture::Occluded => {
                return Ok(None);
            }
            status => return Err(gpu_error(format!("canvas presentation failed: {status:?}"))),
        };
        let format = canvas.config.format;
        if source.format == format
            && desc.format != PixelFormat::Indexed8
            && desc.width == width
            && desc.height == height
            && present.gamma.is_none()
            && present.color_transform.is_none()
            && canvas.config.usage.contains(wgpu::TextureUsages::COPY_DST)
            && canvas.config.alpha_mode == wgpu::CompositeAlphaMode::Opaque
        {
            encoder.copy_texture_to_texture(
                source.texture.as_image_copy(),
                frame.texture.as_image_copy(),
                extent(width, height),
            );
            return Ok(Some(frame));
        }
        let view = frame
            .texture
            .create_view(&wgpu::TextureViewDescriptor::default());
        let palette = match &present.palette {
            Some(palette) if desc.format == PixelFormat::Indexed8 => {
                self.lookup(bytemuck::cast_slice(palette.as_ref()), 256, 1)
            }
            _ => self.default_palette.clone(),
        };
        let gamma = match &present.gamma {
            Some(gamma) => {
                let key = std::sync::Arc::as_ptr(gamma) as usize;
                if let Some((_, lut)) = self.gamma_luts.get(&key) {
                    lut.clone()
                } else {
                    let rows: [[[u8; 4]; 256]; 2] = std::array::from_fn(|row| {
                        std::array::from_fn(|column| {
                            let [r, g, b] = gamma[column];
                            let shift = if row == 0 { 8 } else { 0 };
                            [
                                (r >> shift) as u8,
                                (g >> shift) as u8,
                                (b >> shift) as u8,
                                255,
                            ]
                        })
                    });
                    let lut = self.lookup(bytemuck::cast_slice(&rows), 256, 2);
                    self.gamma_luts
                        .insert(key, (std::sync::Arc::downgrade(gamma), lut.clone()));
                    lut
                }
            }
            None => self.default_palette.clone(),
        };
        let transform = present
            .color_transform
            .as_ref()
            .map(|transform| {
                std::array::from_fn(|row| {
                    let [a, b, c] = transform.matrix[row];
                    [a, b, c, transform.offset[row]]
                })
            })
            .unwrap_or([
                [1.0, 0.0, 0.0, 0.0],
                [0.0, 1.0, 0.0, 0.0],
                [0.0, 0.0, 1.0, 0.0],
            ]);
        let config = self.uniform(&PresentParams {
            flags: [
                format_code(desc.format),
                u32::from(present.gamma.is_some()),
                u32::from(present.color_transform.is_some()),
                0,
            ],
            transform,
        });
        let pipeline = self.pipelines.present(&self.device, format);
        let group = self.bind(
            &pipeline,
            &[
                buffer_entry(0, &config),
                texture_entry(1, &source),
                texture_entry(2, &palette),
                texture_entry(3, &gamma),
            ],
        );
        let mut pass = color_pass(
            encoder,
            &view,
            wgpu::LoadOp::Clear(wgpu::Color::BLACK),
            "ringdx canvas",
        );
        pass.set_pipeline(&pipeline);
        pass.set_bind_group(0, &group, &[]);
        pass.draw(0..3, 0..1);
        Ok(Some(frame))
    }

    fn lookup(&self, bytes: &[u8], width: u32, height: u32) -> GpuImage {
        let image = rgba_lookup(&self.device, width, height);
        write_rgba(&self.queue, &image, bytes, width, height);
        image
    }

    fn uniform(&self, data: &impl Pod) -> wgpu::Buffer {
        self.device
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("ringdx command constants"),
                contents: bytemuck::bytes_of(data),
                usage: wgpu::BufferUsages::UNIFORM,
            })
    }

    fn bind(
        &self,
        pipeline: &wgpu::RenderPipeline,
        entries: &[wgpu::BindGroupEntry<'_>],
    ) -> wgpu::BindGroup {
        self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("ringdx command bindings"),
            layout: &pipeline.get_bind_group_layout(0),
            entries,
        })
    }
}

fn color_attachment(
    view: &wgpu::TextureView,
    load: wgpu::LoadOp<wgpu::Color>,
) -> wgpu::RenderPassColorAttachment<'_> {
    wgpu::RenderPassColorAttachment {
        view,
        depth_slice: None,
        resolve_target: None,
        ops: wgpu::Operations {
            load,
            store: wgpu::StoreOp::Store,
        },
    }
}

fn color_pass<'a>(
    encoder: &'a mut wgpu::CommandEncoder,
    view: &wgpu::TextureView,
    load: wgpu::LoadOp<wgpu::Color>,
    label: &'static str,
) -> wgpu::RenderPass<'a> {
    encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some(label),
        color_attachments: &[Some(color_attachment(view, load))],
        ..Default::default()
    })
}

fn buffer_entry(binding: u32, buffer: &wgpu::Buffer) -> wgpu::BindGroupEntry<'_> {
    wgpu::BindGroupEntry {
        binding,
        resource: buffer.as_entire_binding(),
    }
}

fn texture_entry(binding: u32, texture: &GpuImage) -> wgpu::BindGroupEntry<'_> {
    wgpu::BindGroupEntry {
        binding,
        resource: wgpu::BindingResource::TextureView(&texture.view),
    }
}

fn rect_words(rect: Rect) -> [i32; 4] {
    [rect.left, rect.top, rect.right, rect.bottom]
}

fn scissor(draw: &Draw) -> Option<Rect> {
    let bounds = draw.target.desc().rect();
    draw.state.viewport.map_or(Some(bounds), |viewport| {
        let rect = Rect::new(
            viewport.x.floor() as i32,
            viewport.y.floor() as i32,
            (viewport.x + viewport.width).ceil() as i32,
            (viewport.y + viewport.height).ceil() as i32,
        );
        rect.intersect(bounds)
    })
}

fn primitive_region(
    draw: &Draw,
    indices: Option<&[u32]>,
    range: std::ops::Range<u32>,
    scissor: Rect,
) -> Option<Rect> {
    let desc = draw.target.desc();
    let mut minimum = [f32::INFINITY; 2];
    let mut maximum = [f32::NEG_INFINITY; 2];
    for ordinal in range {
        let index = indices.map_or(ordinal, |indices| indices[ordinal as usize]);
        let [x, y, _, w] = draw.vertices[index as usize].position;
        if !w.is_finite() || w <= 0.0 {
            return Some(scissor);
        }
        let projected = [
            (x / w + 1.0) * 0.5 * desc.width as f32,
            (1.0 - y / w) * 0.5 * desc.height as f32,
        ];
        if !projected.into_iter().all(f32::is_finite) {
            return Some(scissor);
        }
        for axis in 0..2 {
            minimum[axis] = minimum[axis].min(projected[axis]);
            maximum[axis] = maximum[axis].max(projected[axis]);
        }
    }
    let coverage = Rect::new(
        (minimum[0].floor() as i32).saturating_sub(2),
        (minimum[1].floor() as i32).saturating_sub(2),
        (maximum[0].ceil() as i32).saturating_add(2),
        (maximum[1].ceil() as i32).saturating_add(2),
    );
    coverage.intersect(scissor)
}

fn raster_indices(draw: &Draw) -> (Topology, Option<Cow<'_, [u32]>>, u32) {
    let ordinary = (!draw.indices.is_empty()).then_some(Cow::Borrowed(draw.indices.as_slice()));
    if draw.topology != Topology::TriangleList || draw.state.fill_mode == 3 {
        return (draw.topology, ordinary, draw.state.cull_mode);
    }
    let indices = ordinary.unwrap_or_else(|| Cow::Owned((0..draw.vertices.len() as u32).collect()));
    let wire = draw.state.fill_mode == 2;
    let mut expanded = Vec::with_capacity(indices.len() * if wire { 2 } else { 1 });
    for triangle in indices.chunks_exact(3) {
        let [a, b, c] = [triangle[0], triangle[1], triangle[2]];
        if draw.state.cull_mode != 1 {
            let [p, q, r] = [a, b, c].map(|index| draw.vertices[index as usize].position);
            if p[3] > 0.0 && q[3] > 0.0 && r[3] > 0.0 {
                let point = |v: [f32; 4]| [v[0] / v[3], v[1] / v[3]];
                let [p, q, r] = [p, q, r].map(point);
                let area = (q[0] - p[0]) * (r[1] - p[1]) - (q[1] - p[1]) * (r[0] - p[0]);
                if (draw.state.cull_mode == 2 && area <= 0.0)
                    || (draw.state.cull_mode == 3 && area >= 0.0)
                {
                    continue;
                }
            }
        }
        if wire {
            expanded.extend([a, b, b, c, c, a]);
        } else {
            expanded.extend([a, b, c]);
        }
    }
    (
        if wire {
            Topology::LineList
        } else {
            Topology::PointList
        },
        Some(Cow::Owned(expanded)),
        1,
    )
}

fn restricted_channels(format: PixelFormat) -> bool {
    matches!(
        format,
        PixelFormat::Rgb555 | PixelFormat::Rgb565 | PixelFormat::Argb1555 | PixelFormat::Argb4444
    )
}

fn masks(format: PixelFormat) -> ([u32; 4], [u32; 4]) {
    match format {
        PixelFormat::Rgb555 | PixelFormat::Argb1555 => ([10, 5, 0, 15], [31, 31, 31, 1]),
        PixelFormat::Rgb565 => ([11, 5, 0, 0], [31, 63, 31, 0]),
        PixelFormat::Argb4444 => ([8, 4, 0, 12], [15; 4]),
        _ => ([16, 8, 0, 24], [255; 4]),
    }
}

fn quantized_color(mut color: [f32; 4], format: PixelFormat) -> [f32; 4] {
    if format == PixelFormat::A1 {
        return [color[3].round(); 4];
    }
    if format == PixelFormat::Indexed8 {
        return [color[2], 0.0, 0.0, 1.0];
    }
    let (_, mask) = masks(format);
    for (channel, value) in color.iter_mut().enumerate() {
        let steps = mask[channel] as f32;
        if steps != 0.0 {
            *value = (*value * steps).round() / steps;
        }
    }
    if matches!(
        format,
        PixelFormat::Xrgb8888 | PixelFormat::Rgb555 | PixelFormat::Rgb565 | PixelFormat::Bgr24
    ) {
        color[3] = 1.0;
    }
    color
}

fn unpack_pixels(format: PixelFormat, width: u32, height: u32, pixels: &PixelData) -> Vec<u8> {
    let bpp = format.bytes_per_pixel() as usize;
    let width = width as usize;
    let mut expanded = Vec::with_capacity(width * height as usize * 4);
    let (shifts, mask) = masks(format);
    for row in 0..height as usize {
        if format == PixelFormat::A1 {
            for x in 0..width {
                expanded.extend(
                    [if pixels.bit(x as u32, row as u32) {
                        255
                    } else {
                        0
                    }; 4],
                );
            }
            continue;
        }
        let offset = row * pixels.pitch as usize;
        for pixel in pixels.bytes[offset..offset + width * bpp].chunks_exact(bpp) {
            match format {
                PixelFormat::Indexed8 => expanded.extend([pixel[0], 0, 0, 255]),
                PixelFormat::Bgr24 => expanded.extend([pixel[2], pixel[1], pixel[0], 255]),
                _ => {
                    let packed = u32::from(u16::from_le_bytes([pixel[0], pixel[1]]));
                    for (shift, mask) in shifts.into_iter().zip(mask) {
                        let channel = (((packed >> shift) & mask) * 255)
                            .checked_div(mask)
                            .unwrap_or(255);
                        expanded.push(channel as u8);
                    }
                }
            }
        }
    }
    expanded
}

pub(super) fn pack_pixels(
    desc: TextureDesc,
    storage: wgpu::TextureFormat,
    mapped: &[u8],
    rgba_pitch: u32,
) -> BrowserResult<PixelData> {
    let mut pixels = PixelData::zeroed(desc).map_err(gpu_error)?;
    let bpp = desc.format.bytes_per_pixel() as usize;
    let width = desc.width as usize;
    let (shifts, mask) = masks(desc.format);
    for y in 0..desc.height as usize {
        let source = y * rgba_pitch as usize;
        let target = y * pixels.pitch as usize;
        let rgba = &mapped[source..source + width * 4];
        if desc.format.is_depth() {
            for (pixel, bytes) in rgba
                .chunks_exact(4)
                .zip(pixels.bytes[target..target + width * bpp].chunks_exact_mut(bpp))
            {
                bytes.copy_from_slice(&pixel[..bpp]);
            }
            continue;
        }
        if desc.format == PixelFormat::A1 {
            for (x, pixel) in rgba.chunks_exact(4).enumerate() {
                pixels.set_bit(x as u32, y as u32, pixel[3] >= 128);
            }
            continue;
        }
        let packed = &mut pixels.bytes[target..target + width * bpp];
        if storage == wgpu::TextureFormat::Bgra8Unorm || desc.format == PixelFormat::Rgba8888 {
            packed.copy_from_slice(rgba);
            continue;
        }
        for (pixel, bytes) in rgba.chunks_exact(4).zip(packed.chunks_exact_mut(bpp)) {
            match desc.format {
                PixelFormat::Indexed8 => bytes[0] = pixel[0],
                PixelFormat::Bgr24 => bytes.copy_from_slice(&[pixel[2], pixel[1], pixel[0]]),
                _ => {
                    let value = pixel.iter().zip(shifts).zip(mask).fold(
                        0,
                        |acc, ((&channel, shift), mask)| {
                            acc | (((u32::from(channel) * mask + 127) / 255) << shift)
                        },
                    );
                    bytes.copy_from_slice(&(value as u16).to_le_bytes());
                }
            }
        }
    }
    Ok(pixels)
}
