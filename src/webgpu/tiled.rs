pub(super) mod directory;

use super::{Renderer, Resident, Result};
use crate::graphics::{
    GpuPredicate, Image, Rect, RenderError, compressed,
    modern::{BufferMemory, Predicate},
    tiled::{TILE_BYTES, TileAccesses, TileBufferCopy, TileImage},
};
use std::{collections::HashMap, rc::Rc};
use wgpu::util::DeviceExt;

enum Endpoint {
    Tiled(TileImage),
    Dense(Rc<Resident>),
    Blocks {
        surface: Rc<super::blocks::Surface>,
        block: u32,
    },
}

enum Row {
    Page {
        accesses: TileAccesses,
        offset: u32,
    },
    Texture {
        texture: wgpu::Texture,
        origin: wgpu::Origin3d,
    },
}

#[derive(Default)]
pub(super) struct TileGuards {
    combined: HashMap<Vec<(u64, bool)>, Predicate>,
}

pub(super) enum TileGuard {
    Skip,
    Always,
    Test(Predicate),
}

impl TileGuard {
    pub(super) fn predicate(&self) -> Option<&Predicate> {
        match self {
            Self::Test(predicate) => Some(predicate),
            Self::Skip | Self::Always => None,
        }
    }
}

impl TileGuards {
    pub(super) fn evaluate<'a>(
        &mut self,
        renderer: &mut Renderer,
        tests: impl Iterator<Item = &'a Predicate>,
    ) -> Result<TileGuard> {
        let mut first = None;
        let mut others = Vec::new();
        for test in tests {
            match test.known_passes() {
                Some(Ok(false)) => return Ok(TileGuard::Skip),
                Some(Err(error)) => return Err(error),
                Some(Ok(true)) => continue,
                None => {}
            }
            let (scope, sense) = test.gpu_scope();
            let key = (scope.id(), sense);
            if let Some(((id, expected), _)) = first {
                if id == key.0 {
                    if expected != sense {
                        return Ok(TileGuard::Skip);
                    }
                    continue;
                }
            } else {
                first = Some((key, test));
                continue;
            }
            others
                .try_reserve(1)
                .map_err(|_| RenderError::OutOfMemory)?;
            others.push((key, test));
        }
        let Some(first) = first else {
            return Ok(TileGuard::Always);
        };
        if others.is_empty() {
            return Ok(TileGuard::Test(first.1.clone()));
        }
        others
            .try_reserve(1)
            .map_err(|_| RenderError::OutOfMemory)?;
        others.push(first);
        others.sort_unstable_by_key(|&(key, _)| key);
        if others.windows(2).any(|pair| {
            let (left, right) = (pair[0].0, pair[1].0);
            left.0 == right.0 && left.1 != right.1
        }) {
            return Ok(TileGuard::Skip);
        }
        others.dedup_by_key(|(key, _)| key.0);

        let key: Vec<_> = others.iter().map(|&(key, _)| key).collect();
        if let Some(combined) = self.combined.get(&key) {
            return Ok(TileGuard::Test(combined.clone()));
        }
        let rejected = renderer.reduce_tile_predicates(others.into_iter().map(|(_, test)| test))?;
        self.combined
            .try_reserve(1)
            .map_err(|_| RenderError::OutOfMemory)?;
        let predicate = Predicate {
            scope: renderer.adopt_buffer_memory(rejected, 4)?,
            value: true,
            result: GpuPredicate::default(),
        };
        self.combined.insert(key, predicate.clone());
        Ok(TileGuard::Test(predicate))
    }
}

impl Renderer {
    fn reduce_tile_predicates<'a>(
        &mut self,
        tests: impl ExactSizeIterator<Item = &'a Predicate>,
    ) -> Result<wgpu::Buffer> {
        let count = u32::try_from(tests.len()).map_err(|_| RenderError::Unsupported)?;
        let bytes = u64::from(count) * 4;
        let groups = count.div_ceil(64);
        if bytes > self.limits.max_storage_buffer_binding_size
            || bytes > self.limits.max_buffer_size
            || groups > self.limits.max_compute_workgroups_per_dimension
        {
            return Err(RenderError::Unsupported);
        }
        self.flush()?;
        let values = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Direct3D tile predicate values"),
            size: bytes,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let rejection = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Direct3D tile predicate rejection"),
            size: 4,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        let mut expected = Vec::new();
        expected
            .try_reserve_exact(count as usize)
            .map_err(|_| RenderError::OutOfMemory)?;
        let mut encoder = self.device.create_command_encoder(&Default::default());
        for (index, test) in tests.enumerate() {
            let (scope, sense) = test.gpu_scope();
            let scope = self.realize_buffer_memory(scope)?;
            encoder.copy_buffer_to_buffer(&scope, 0, &values, index as u64 * 4, 4);
            expected.push(u32::from(sense));
        }
        let expected = self
            .device
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("Direct3D tile predicate senses"),
                contents: bytemuck::cast_slice(&expected),
                usage: wgpu::BufferUsages::STORAGE,
            });
        let pipeline = self.tile_predicate_reduce.get_or_insert_with(|| {
            let module = self
                .device
                .create_shader_module(wgpu::include_wgsl!("tiled/predicate.wgsl"));
            self.device
                .create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                    label: Some("Direct3D combined tile predicate"),
                    layout: None,
                    module: &module,
                    entry_point: Some("reject"),
                    compilation_options: Default::default(),
                    cache: None,
                })
        });
        let group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Direct3D combined tile predicate buffers"),
            layout: &pipeline.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: values.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: expected.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: rejection.as_entire_binding(),
                },
            ],
        });
        {
            let mut pass = encoder.begin_compute_pass(&Default::default());
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, &group, &[]);
            pass.dispatch_workgroups(groups, 1, 1);
        }
        self.queue.submit([encoder.finish()]);
        Ok(rejection)
    }
}

impl Endpoint {
    fn row(&self, [x, y]: [u32; 2], max_width: u32) -> Result<(Row, u32)> {
        match self {
            Self::Tiled(image) => {
                let (tile, offset, width) = image
                    .memory
                    .layout()
                    .row_span(image.subresource, [x, y, image.z])
                    .ok_or(RenderError::InvalidCall)?;
                Ok((
                    Row::Page {
                        accesses: image.memory.accesses(tile),
                        offset,
                    },
                    width.min(max_width),
                ))
            }
            Self::Dense(image) => Ok((
                Row::Texture {
                    texture: image.gpu.texture.clone(),
                    origin: wgpu::Origin3d { x, y, z: 0 },
                },
                max_width,
            )),
            Self::Blocks { surface, block } => Ok((
                Row::Texture {
                    texture: surface.raw.clone(),
                    origin: wgpu::Origin3d {
                        x: x / block,
                        y: y / block,
                        z: 0,
                    },
                },
                max_width,
            )),
        }
    }
}

impl Renderer {
    pub(super) fn copy_tiled_image(
        &mut self,
        (source, region): (&Image, Rect),
        (destination, origin): (&Image, [u32; 2]),
        predicate: Option<&Predicate>,
    ) -> Result<()> {
        let width = region
            .right
            .checked_sub(region.left)
            .ok_or(RenderError::InvalidCall)?;
        let height = region
            .bottom
            .checked_sub(region.top)
            .ok_or(RenderError::InvalidCall)?;
        let format = source.format();
        let destination_format = destination.format();
        let block = format.block_extent();
        let destination_block = destination_format.block_extent();
        let samples = source.sample_count();
        let bytes = format.block_bytes() * samples;
        if width == 0
            || height == 0
            || region.right > source.width()
            || region.bottom > source.height()
        {
            return Err(RenderError::InvalidCall);
        }
        let cast = compressed::integer_copy_pair(format, destination_format);
        let target = if cast {
            compressed::integer_copy_dest(source, region, destination, origin)
                .map_err(|_| RenderError::InvalidCall)?
        } else {
            let [left, top] = origin;
            Rect {
                left,
                top,
                right: left
                    .checked_add(width)
                    .filter(|&x| x <= destination.width())
                    .ok_or(RenderError::InvalidCall)?,
                bottom: top
                    .checked_add(height)
                    .filter(|&y| y <= destination.height())
                    .ok_or(RenderError::InvalidCall)?,
            }
        };
        if ![region.left, region.top]
            .into_iter()
            .all(|v| v.is_multiple_of(block))
            || !origin
                .into_iter()
                .all(|v| v.is_multiple_of(destination_block))
        {
            return Err(RenderError::InvalidCall);
        }
        let depth = format.attachment_depth() || destination_format.attachment_depth();
        if samples != destination.sample_count()
            || !cast
                && format != destination_format
                && !format.depth_color_compatible(destination_format)
        {
            return Err(RenderError::Unsupported);
        }
        let predicate = match predicate.and_then(Predicate::known_passes) {
            Some(Ok(false)) => return Ok(()),
            Some(Err(error)) => return Err(error),
            Some(Ok(true)) => None,
            None => predicate,
        };
        let sparse_pair =
            source.tiled_resource().is_some() && destination.tiled_resource().is_some();
        let native_projection = matches!(
            format,
            crate::graphics::PixelFormat::Abgr8888
                | crate::graphics::PixelFormat::Abgr8888Srgb
                | crate::graphics::PixelFormat::R8Unorm
                | crate::graphics::PixelFormat::Rg8Unorm
                | crate::graphics::PixelFormat::A8Unorm
        ) || matches!(format, crate::graphics::PixelFormat::Typed(typed)
            if typed.packed16_channels().is_some());
        if !sparse_pair && (samples > 1 || depth || native_projection) {
            return self.copy_tiled_raster_surface(
                (source, region),
                (destination, origin),
                predicate,
            );
        }
        if (samples > 1 || depth)
            && (region != source.bounds() || region != destination.bounds() || origin != [0, 0])
        {
            return Err(RenderError::InvalidCall);
        }
        let input = self.tiled_endpoint(source, None, bytes)?;
        let output = self.tiled_endpoint(
            destination,
            Some(predicate.is_none() && target == destination.bounds()),
            bytes,
        )?;
        self.flush()?;
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("Direct3D tiled texture transfer"),
            });
        let zero = BufferMemory::zeroed(TILE_BYTES);
        let mut written = HashMap::new();
        let mut tile_copies = Vec::new();
        let mut scratch = None;
        let mut guards = TileGuards::default();
        let columns = width.div_ceil(block);
        let rows = height.div_ceil(block);
        for row in 0..rows {
            let from_y = region.top + row * block;
            let to_y = target.top + row * destination_block;
            let mut column = 0;
            while column < columns {
                let from_x = region.left + column * block;
                let to_x = target.left + column * destination_block;
                let (from, from_width) = input.row([from_x, from_y], region.right - from_x)?;
                let (to, to_width) = output.row([to_x, to_y], target.right - to_x)?;
                let elements = from_width
                    .div_ceil(block)
                    .min(to_width.div_ceil(destination_block));
                let copy_bytes = elements * bytes;
                match (from, to) {
                    (
                        Row::Page { accesses, offset },
                        Row::Page {
                            accesses: output,
                            offset: to,
                        },
                    ) => {
                        for destination in output {
                            let Some(memory) = destination.memory else {
                                continue;
                            };
                            tile_copies
                                .try_reserve(accesses.len())
                                .map_err(|_| RenderError::OutOfMemory)?;
                            for source in accesses.iter() {
                                tile_copies.push(TileBufferCopy {
                                    source: source.memory.cloned().unwrap_or_else(|| zero.clone()),
                                    source_offset: offset,
                                    destination: memory.clone(),
                                    destination_offset: to,
                                    size: copy_bytes,
                                    predicates: source
                                        .predicates
                                        .iter()
                                        .chain(&destination.predicates)
                                        .cloned()
                                        .collect(),
                                });
                            }
                        }
                    }
                    (Row::Page { accesses, offset }, Row::Texture { texture, origin }) => {
                        let texture_extent = physical_row_extent(&texture, elements);
                        for access in accesses {
                            let guard = guards
                                .evaluate(self, predicate.into_iter().chain(&access.predicates))?;
                            if matches!(guard, TileGuard::Skip) {
                                continue;
                            }
                            let source = self.realize_buffer_memory(
                                &access.memory.unwrap_or_else(|| zero.clone()),
                            )?;
                            if let Some(predicate) = guard.predicate() {
                                let scratch =
                                    scratch.get_or_insert_with(|| self.tiled_copy_scratch());
                                encoder.copy_texture_to_buffer(
                                    texture_info(&texture, origin),
                                    buffer_info(scratch, 0),
                                    texture_extent,
                                );
                                self.encode_unaligned_buffer_copy(
                                    &mut encoder,
                                    (&source, offset),
                                    (scratch, 0),
                                    copy_bytes,
                                    Some(predicate),
                                )?;
                                encoder.copy_buffer_to_texture(
                                    buffer_info(scratch, 0),
                                    texture_info(&texture, origin),
                                    texture_extent,
                                );
                            } else {
                                encoder.copy_buffer_to_texture(
                                    buffer_info(&source, offset),
                                    texture_info(&texture, origin),
                                    texture_extent,
                                );
                            }
                        }
                    }
                    (Row::Texture { texture, origin }, Row::Page { accesses, offset }) => {
                        let texture_extent = physical_row_extent(&texture, elements);
                        for access in accesses {
                            let Some(memory) = access.memory else {
                                continue;
                            };
                            let guard = guards
                                .evaluate(self, predicate.into_iter().chain(&access.predicates))?;
                            if matches!(guard, TileGuard::Skip) {
                                continue;
                            }
                            let destination = self.realize_buffer_memory(&memory)?;
                            if let Some(predicate) = guard.predicate() {
                                let scratch =
                                    scratch.get_or_insert_with(|| self.tiled_copy_scratch());
                                encoder.copy_texture_to_buffer(
                                    texture_info(&texture, origin),
                                    buffer_info(scratch, 0),
                                    texture_extent,
                                );
                                self.encode_unaligned_buffer_copy(
                                    &mut encoder,
                                    (scratch, 0),
                                    (&destination, offset),
                                    copy_bytes,
                                    Some(predicate),
                                )?;
                            } else {
                                encoder.copy_texture_to_buffer(
                                    texture_info(&texture, origin),
                                    buffer_info(&destination, offset),
                                    texture_extent,
                                );
                            }
                            written.insert(memory.id(), memory);
                        }
                    }
                    (Row::Texture { .. }, Row::Texture { .. }) => unreachable!(),
                }
                column += elements;
            }
        }
        if let Endpoint::Blocks { surface, .. } = &output {
            self.decode_tiled_block_destination(&mut encoder, surface, target)?;
        }
        if !written.is_empty() || !matches!(output, Endpoint::Tiled(_)) {
            self.queue.submit([encoder.finish()]);
            for memory in written.values() {
                self.mark_buffer_memory_written(memory);
            }
            match output {
                Endpoint::Dense(_) => self.mark(destination),
                Endpoint::Blocks { surface, .. } => {
                    self.publish_tiled_block_destination(destination, surface)
                }
                Endpoint::Tiled(_) => {}
            }
        }
        // Match a logical memmove when both endpoints are the same subresource.
        // Each physical stripe is already copied through scratch if its page aliases.
        if source.id() == destination.id()
            && (target.top, target.left) > (region.top, region.left)
            && target.top < region.bottom
            && region.top < target.bottom
            && target.left < region.right
            && region.left < target.right
        {
            tile_copies.reverse();
        }
        self.copy_backing_page_buffers(&tile_copies, predicate)
    }

    fn tiled_endpoint(
        &mut self,
        image: &Image,
        overwrite: Option<bool>,
        bytes: u32,
    ) -> Result<Endpoint> {
        if let Some(tile) = image.tiled_resource() {
            return Ok(Endpoint::Tiled(tile.clone()));
        }
        if super::blocks::supported(image.format()) {
            return Ok(Endpoint::Blocks {
                surface: self.tiled_block_surface(image, overwrite)?,
                block: image.format().block_extent(),
            });
        }
        let resident = self.realize(image, overwrite.unwrap_or(false))?;
        let format = resident.gpu.texture.format();
        if format.block_copy_size(None) != Some(bytes)
            || format.block_dimensions()
                != (image.format().block_extent(), image.format().block_extent())
        {
            return Err(RenderError::Unsupported);
        }
        Ok(Endpoint::Dense(resident))
    }

    fn tiled_copy_scratch(&self) -> wgpu::Buffer {
        self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Direct3D predicated tile transfer scratch"),
            size: u64::from(TILE_BYTES),
            usage: wgpu::BufferUsages::COPY_DST
                | wgpu::BufferUsages::COPY_SRC
                | wgpu::BufferUsages::STORAGE,
            mapped_at_creation: false,
        })
    }
}

pub(super) fn linear_tile_span(
    rect: Rect,
    page: u32,
    block: u32,
    span: impl Fn(u32, u32) -> Result<(u32, u32, u32)>,
) -> Result<Option<(u32, Option<u32>)>> {
    let Rect {
        left,
        top,
        right,
        bottom,
    } = rect;
    let (first, offset, columns) = span(left, top)?;
    let (last, _, tail) = span(left, (bottom - 1) / block * block)?;
    if first != page || last != page || columns.min(tail) < right - left {
        return Ok(None);
    }
    let pitch = if bottom - top > block {
        span(left, top + block)?.1.checked_sub(offset)
    } else {
        None
    };
    Ok(Some((offset, pitch)))
}

pub(super) fn swaps_color_channels(format: crate::graphics::PixelFormat) -> bool {
    use crate::graphics::{PixelFormat, TypedFormat};
    matches!(
        format,
        PixelFormat::Argb8888
            | PixelFormat::Argb8888Srgb
            | PixelFormat::Xrgb8888
            | PixelFormat::Xrgb8888Srgb
            | PixelFormat::Typed(
                TypedFormat::Bgra8Unorm
                    | TypedFormat::Bgrx8Unorm
                    | TypedFormat::Bgr565Unorm
                    | TypedFormat::Bgra5551Unorm
                    | TypedFormat::Bgra4444Unorm
            )
    )
}

fn physical_row_extent(texture: &wgpu::Texture, elements: u32) -> wgpu::Extent3d {
    let (width, height) = texture.format().block_dimensions();
    super::image::extent(width * elements, height)
}

fn texture_info(texture: &wgpu::Texture, origin: wgpu::Origin3d) -> wgpu::TexelCopyTextureInfo<'_> {
    wgpu::TexelCopyTextureInfo {
        texture,
        origin,
        mip_level: 0,
        aspect: wgpu::TextureAspect::All,
    }
}

fn buffer_info(buffer: &wgpu::Buffer, offset: u32) -> wgpu::TexelCopyBufferInfo<'_> {
    wgpu::TexelCopyBufferInfo {
        buffer,
        layout: wgpu::TexelCopyBufferLayout {
            offset: u64::from(offset),
            bytes_per_row: None,
            rows_per_image: None,
        },
    }
}
