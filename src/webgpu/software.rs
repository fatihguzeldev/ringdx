use super::{Renderer, Result};
use crate::graphics::{Image, PixelFormat, RenderError, WeakImage, modern::Predicate};
pub(super) use color_layout::{ColorLayout, Kind};
use std::{collections::HashMap, rc::Rc};
use wgpu::util::DeviceExt;

mod attachment_arena;
pub(super) use attachment_arena::supports_ordered_attachments;
pub(super) mod buffers;
mod color_layout;
mod depth_region;
mod depth_view;
mod draw;
pub(super) use draw::{
    InlineArguments, InlinePacketKind, capture_fetch_source, capture_index_source,
    fenced_preraster_texture_slots, prepare_input_arena, requires_primitive_order,
    resident_stage_buffer_inputs,
};
mod mip;
mod native;
mod native_depth;
mod region;
pub(super) use region::regions_bounds;
mod sample_planes;
mod tiled_attachment;

const RASTER: &str = concat!(
    include_str!("../graphics/texel_encoding.wgsl"),
    include_str!("software_raster.wgsl"),
);
const OUTPUT: &str = include_str!("software_output.wgsl");
const COLOR: &str = concat!(
    include_str!("../graphics/normalized_color.wgsl"),
    include_str!("software_color.wgsl"),
);

pub(super) fn with_color_encoding(source: &str) -> String {
    // Keep the shader's WGSL directives ahead of all declarations.
    [
        source,
        include_str!("../graphics/texel_encoding.wgsl"),
        COLOR,
    ]
    .join("\n")
}

#[derive(Default)]
pub(super) struct State {
    pub(super) surfaces: HashMap<u64, Surface>,
    clear: Option<wgpu::ComputePipeline>,
    clear_color: Option<wgpu::ComputePipeline>,
    depth_region: Option<wgpu::ComputePipeline>,
    mip: Option<wgpu::ComputePipeline>,
    resolve: Option<wgpu::ComputePipeline>,
    resolve_packed: Option<wgpu::ComputePipeline>,
    sampled: sample_planes::State,
    draw: draw::State,
    attachment_arena: attachment_arena::State,
    pub(super) ordered_transfers: super::compute::typed::OrderedTransfers,
    buffer_arena: Option<wgpu::Buffer>,
    pub(super) writable_scratch: Vec<Option<wgpu::Buffer>>,
    packed_counter_scratch: Option<wgpu::Buffer>,
    native: native::State,
    native_depth: native_depth::State,
    depth_view: depth_view::State,
    tiled_transfer: [Option<wgpu::ComputePipeline>; 2],
    tiled_scratch: HashMap<u64, TiledScratch>,
}

struct TiledScratch {
    owner: WeakImage,
    packed: Rc<PackedSurface>,
    rows: std::ops::Range<u32>,
}

pub(super) struct Surface {
    owner: WeakImage,
    packed: Rc<PackedSurface>,
    sampled: Option<(u64, PixelFormat, wgpu::TextureView)>,
}

pub(super) struct PackedSurface {
    first: SampleSlab,
    rest: Vec<SampleSlab>,
}

pub(super) struct SampleSlab {
    pub(super) first_row: u32,
    pub(super) rows: u32,
    pub(super) words: wgpu::Buffer,
}

impl PackedSurface {
    pub(super) fn slabs(&self) -> impl Iterator<Item = &SampleSlab> {
        std::iter::once(&self.first).chain(&self.rest)
    }

    pub(super) fn slab_at(&self, row: u32) -> &SampleSlab {
        let index = (row - self.first.first_row) / self.first.rows;
        let slab = if index == 0 {
            &self.first
        } else {
            &self.rest[index as usize - 1]
        };
        debug_assert!((slab.first_row..slab.first_row + slab.rows).contains(&row));
        slab
    }
}

struct SlabUniforms {
    first: wgpu::Buffer,
    rest: Vec<wgpu::Buffer>,
}

impl SlabUniforms {
    fn new<const N: usize>(
        device: &wgpu::Device,
        surface: &PackedSurface,
        params: impl Fn(&SampleSlab) -> [u32; N],
    ) -> Self {
        Self {
            first: uniform(device, &params(&surface.first)),
            rest: surface
                .rest
                .iter()
                .map(|slab| uniform(device, &params(slab)))
                .collect(),
        }
    }

    fn zip<'a>(
        &'a self,
        surface: &'a PackedSurface,
    ) -> impl Iterator<Item = (&'a SampleSlab, &'a wgpu::Buffer)> {
        surface
            .slabs()
            .zip(std::iter::once(&self.first).chain(&self.rest))
    }
}

pub(super) fn format_supported(format: PixelFormat) -> bool {
    color_kind(format).is_some() || depth_kind(format).is_some()
}

fn packed_row_size(image: &Image) -> u64 {
    let words = ColorLayout::select(image.format())
        .map_or_else(|| depth_words(image.format()), ColorLayout::words);
    u64::from(image.width()) * u64::from(image.sample_count()) * u64::from(words) * 4
}

fn depth_kind(format: PixelFormat) -> Option<u32> {
    Some(match format {
        PixelFormat::Z16 => 1,
        PixelFormat::Z24S8 => 2,
        PixelFormat::Z32Float | PixelFormat::Z32FloatS8 => 3,
        _ => return None,
    })
}

fn depth_words(format: PixelFormat) -> u32 {
    if format == PixelFormat::Z32FloatS8 {
        2
    } else {
        1
    }
}

pub(super) fn emulates_color(format: PixelFormat) -> bool {
    use crate::graphics::TypedFormat as F;
    matches!(
        format,
        PixelFormat::Typed(
            F::Rgb32Float
                | F::Rgb32Uint
                | F::Rgb32Sint
                | F::Bgrx8Unorm
                | F::Rgba8Snorm
                | F::Rg8Snorm
                | F::R8Snorm
                | F::Rgba16Unorm
                | F::Rgba16Snorm
                | F::Rg16Unorm
                | F::Rg16Snorm
                | F::R16Unorm
                | F::R16Snorm
        )
    )
}

pub(super) fn packed_four(
    format: crate::graphics::TypedFormat,
    flags: wgpu::TextureFormatFeatureFlags,
) -> bool {
    use wgpu::TextureFormatFeatureFlags as Flags;
    format_supported(PixelFormat::Typed(format)) && !flags.contains(Flags::MULTISAMPLE_X4)
}

pub(super) fn color_kind(format: PixelFormat) -> Option<u32> {
    ColorLayout::select(format).map(|color| color.kind as u32)
}

fn kernel(device: &wgpu::Device, label: &str, source: &str, entry: &str) -> wgpu::ComputePipeline {
    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some(label),
        source: wgpu::ShaderSource::Wgsl(source.into()),
    });
    device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
        label: Some(label),
        layout: None,
        module: &shader,
        entry_point: Some(entry),
        compilation_options: Default::default(),
        cache: None,
    })
}

fn uniform(device: &wgpu::Device, words: &[u32]) -> wgpu::Buffer {
    device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some("Direct3D software raster constants"),
        contents: bytemuck::cast_slice(words),
        usage: wgpu::BufferUsages::UNIFORM,
    })
}

fn encode(
    encoder: &mut wgpu::CommandEncoder,
    device: &wgpu::Device,
    pipeline: &wgpu::ComputePipeline,
    buffers: &[&wgpu::Buffer],
    groups: [u32; 2],
    guarded: Option<&wgpu::Buffer>,
) {
    let resources: Vec<_> = buffers
        .iter()
        .enumerate()
        .map(|(binding, buffer)| wgpu::BindGroupEntry {
            binding: binding as u32,
            resource: buffer.as_entire_binding(),
        })
        .collect();
    let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("Direct3D software raster resources"),
        layout: &pipeline.get_bind_group_layout(0),
        entries: &resources,
    });
    let mut pass = encoder.begin_compute_pass(&Default::default());
    pass.set_pipeline(pipeline);
    pass.set_bind_group(0, &group, &[]);
    if let Some(guarded) = guarded {
        pass.dispatch_workgroups_indirect(guarded, 0);
    } else {
        pass.dispatch_workgroups(groups[0], groups[1], 1);
    }
}

impl State {
    pub(super) fn prune(&mut self) {
        self.depth_view.prune();
        self.sampled.prune();
        self.surfaces
            .retain(|_, surface| surface.owner.upgrade().is_some());
        self.tiled_scratch
            .retain(|_, scratch| scratch.owner.upgrade().is_some());
    }
}

impl Renderer {
    pub(super) fn uses_packed_samples(&self, image: &Image) -> bool {
        match (image.sample_count(), image.format()) {
            (2 | 8 | 16, _) | (4, PixelFormat::Z24S8) => true,
            (4, _) if image.is_color_typeless() => true,
            (4, PixelFormat::Typed(format)) => {
                emulates_color(image.format())
                    || super::typed::Layout::color_attachment(format, self.device.features())
                        .is_some_and(|(_, flags)| packed_four(format, flags))
            }
            _ => false,
        }
    }

    pub(super) fn uses_software_resolve(&self, image: &Image) -> bool {
        if self.uses_packed_samples(image) || image.tiled_resource().is_some() {
            return true;
        }
        use wgpu::TextureFormatFeatureFlags as Flags;
        image.sample_count() == 4
            && matches!(
                image.format(),
                PixelFormat::Typed(format)
                    if !format.is_integer()
                        && super::typed::Layout::color_attachment(format, self.device.features())
                            .is_some_and(|(_, flags)| flags.contains(Flags::MULTISAMPLE_X4)
                                && !flags.contains(Flags::MULTISAMPLE_RESOLVE))
            )
    }

    pub(super) fn uses_packed_sample_copy(&self, source: &Image, dest: &Image) -> bool {
        source.sample_count() != 1
            && (self.uses_packed_samples(source)
                || self.uses_packed_samples(dest)
                || source.format() != dest.format())
    }

    fn guard_software_dispatch(
        &mut self,
        predicate: Option<&Predicate>,
        [x, y]: [u32; 2],
    ) -> Result<Option<wgpu::Buffer>> {
        use super::predication::Arguments;
        predicate
            .map(|predicate| self.guard_arguments(predicate, Arguments::Direct(&[x, y, 1])))
            .transpose()
    }

    pub(super) fn packed_surface(&mut self, image: &Image) -> Result<Rc<PackedSurface>> {
        if !self.uses_packed_samples(image) || !format_supported(image.format()) {
            return Err(RenderError::Unsupported);
        }
        if image.leased() {
            return Err(RenderError::WouldBlock);
        }
        if let Some(surface) = self.software.surfaces.get(&image.id()) {
            return Ok(surface.packed.clone());
        }
        self.software.prune();
        let surface = self.prepare_packed_surface(image)?;
        let packed = surface.packed.clone();
        self.software
            .surfaces
            .try_reserve(1)
            .map_err(|_| RenderError::OutOfMemory)?;
        self.software.surfaces.insert(image.id(), surface);
        Ok(packed)
    }

    pub(super) fn prepare_packed_surface(&self, image: &Image) -> Result<Surface> {
        if !format_supported(image.format()) {
            return Err(RenderError::Unsupported);
        }
        Ok(Surface {
            owner: image.downgrade(),
            packed: self.allocate_packed_surface(image, 0)?,
            sampled: None,
        })
    }

    fn tiled_packed_surface(
        &mut self,
        image: &Image,
        rect: crate::graphics::Rect,
    ) -> Result<Rc<PackedSurface>> {
        if !format_supported(image.format()) || rect.bottom <= rect.top {
            return Err(RenderError::Unsupported);
        }
        if image.leased() {
            return Err(RenderError::WouldBlock);
        }
        let rows = rect.top..rect.bottom;
        if let Some(scratch) = self.software.tiled_scratch.get(&image.id())
            && scratch.rows.start <= rows.start
            && scratch.rows.end >= rows.end
        {
            return Ok(scratch.packed.clone());
        }
        let packed = self.allocate_packed_rows(image, 0, rows.clone())?;
        self.software.prune();
        self.software
            .tiled_scratch
            .try_reserve(1)
            .map_err(|_| RenderError::OutOfMemory)?;
        self.software.tiled_scratch.insert(
            image.id(),
            TiledScratch {
                owner: image.downgrade(),
                packed: packed.clone(),
                rows,
            },
        );
        Ok(packed)
    }

    fn allocate_packed_surface(
        &self,
        image: &Image,
        staging_pitch: u32,
    ) -> Result<Rc<PackedSurface>> {
        self.allocate_packed_rows(image, staging_pitch, 0..image.height())
    }

    fn allocate_packed_rows(
        &self,
        image: &Image,
        staging_pitch: u32,
        rows: std::ops::Range<u32>,
    ) -> Result<Rc<PackedSurface>> {
        let row_size = packed_row_size(image);
        let count = rows.end - rows.start;
        let rows_per_slab = u64::from(count)
            .min(self.packed_storage_limit() / row_size.max(u64::from(staging_pitch)))
            as u32;
        if rows_per_slab == 0 {
            return Err(RenderError::OutOfMemory);
        }
        let allocate = |first_row: u32| {
            let rows = (rows.end - first_row).min(rows_per_slab);
            SampleSlab {
                first_row,
                rows,
                words: self.packed_buffer(row_size * u64::from(rows)),
            }
        };
        let mut rest = Vec::new();
        rest.try_reserve_exact(count.div_ceil(rows_per_slab) as usize - 1)
            .map_err(|_| RenderError::OutOfMemory)?;
        let first = allocate(rows.start);
        rest.extend(
            (rows.start + rows_per_slab..rows.end)
                .step_by(rows_per_slab as usize)
                .map(allocate),
        );
        Ok(Rc::new(PackedSurface { first, rest }))
    }

    fn packed_storage_limit(&self) -> u64 {
        self.limits
            .max_buffer_size
            .min(self.limits.max_storage_buffer_binding_size)
    }

    fn packed_buffer(&self, size: u64) -> wgpu::Buffer {
        self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Direct3D packed raster samples"),
            size,
            usage: wgpu::BufferUsages::STORAGE
                | wgpu::BufferUsages::COPY_SRC
                | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        })
    }

    fn clear_software_dispatch(
        &mut self,
        words: u32,
        predicate: Option<&Predicate>,
    ) -> Result<([u32; 2], Option<wgpu::Buffer>)> {
        let groups = words.div_ceil(64);
        let x = groups.min(self.limits.max_compute_workgroups_per_dimension);
        let groups = [x, groups.div_ceil(x)];
        Ok((groups, self.guard_software_dispatch(predicate, groups)?))
    }

    pub(super) fn clear_software_color(
        &mut self,
        image: &Image,
        color: [f32; 4],
        rects: &[crate::graphics::Rect],
        predicate: Option<&Predicate>,
    ) -> Result<()> {
        let layout = ColorLayout::select(image.format()).ok_or(RenderError::Unsupported)?;
        if !matches!(layout.kind, Kind::Uint | Kind::Sint)
            && color.into_iter().any(|value| !value.is_finite())
        {
            return Err(RenderError::InvalidCall);
        }
        use crate::graphics::typed_format::integer_rtv_clear;
        let raw = match layout.kind {
            Kind::Uint => color.map(|value| integer_rtv_clear(value, false) as u32),
            Kind::Sint => color.map(|value| integer_rtv_clear(value, true) as i32 as u32),
            _ => color.map(f32::to_bits),
        };
        self.flush()?;
        let tiled = image.tiled_resource().is_some();
        let bounds = clear_bounds(image, rects);
        if bounds.left >= bounds.right || bounds.top >= bounds.bottom {
            return Ok(());
        }
        let native = if !tiled && image.sample_count() == 1 && emulates_color(image.format()) {
            Some(self.software_native_color(image)?)
        } else {
            None
        };
        let packed = match &native {
            Some(native) => native.packed.clone(),
            None if tiled => self.tiled_packed_surface(image, bounds)?,
            None => self.packed_surface(image)?,
        };
        let mut constants = [0u32; 20];
        constants[..4].copy_from_slice(&raw);
        constants[4..8].copy_from_slice(&layout.widths);
        constants[8] = layout.words();
        constants[10] = layout.kind as u32;
        let pipeline = self
            .software
            .clear_color
            .get_or_insert_with(|| {
                let source = [
                    RASTER,
                    OUTPUT,
                    COLOR,
                    include_str!("software/clear_color.wgsl"),
                ]
                .join("\n");
                kernel(
                    &self.device,
                    "D3D11 software color clear",
                    &source,
                    "clear_colors",
                )
            })
            .clone();
        let mut encoder = self.device.create_command_encoder(&Default::default());
        let mut tile_transfers = tiled_attachment::AttachmentTransfers::new(bounds);
        tile_transfers.add(image, &packed, true);
        if rects.len() > 1 {
            // The enclosing transfer also preserves holes between clear rectangles.
            tile_transfers.gather(self, &mut encoder)?;
        }
        if let Some(native) = &native
            && (predicate.is_some() || !rects.is_empty())
        {
            native.read(&mut self.software.native, &self.device, &mut encoder);
        }
        for slab in packed.slabs() {
            let samples = &slab.words;
            for region in clear_regions(image, slab, rects, layout.words()) {
                let (groups, guarded) = self.clear_software_dispatch(region[4], predicate)?;
                constants[9] = groups[0] * 64;
                constants[12..20].copy_from_slice(&region);
                let params = uniform(&self.device, &constants);
                encode(
                    &mut encoder,
                    &self.device,
                    &pipeline,
                    &[samples, &params],
                    groups,
                    guarded.as_ref(),
                );
            }
        }
        if let Some(native) = &native {
            native.write(&mut self.software.native, &self.device, &mut encoder);
        }
        tile_transfers.scatter(self, &mut encoder, predicate)?;
        self.queue.submit([encoder.finish()]);
        tile_transfers.publish(self);
        if native.is_some() {
            self.mark(image);
        } else {
            image.mark_gpu_write();
        }
        Ok(())
    }

    pub(super) fn clear_software_depth(
        &mut self,
        image: &Image,
        depth: Option<f32>,
        stencil: Option<u8>,
        rects: &[crate::graphics::Rect],
        predicate: Option<&Predicate>,
    ) -> Result<()> {
        if depth.is_some_and(|value| !(0.0..=1.0).contains(&value))
            || stencil.is_some() && !image.format().has_stencil()
        {
            return Err(RenderError::InvalidCall);
        }
        if depth.is_none() && stencil.is_none() {
            return Ok(());
        }
        let depth_mask = match image.format() {
            PixelFormat::Z16 => 0xffff,
            PixelFormat::Z24S8 => 0xffffff,
            PixelFormat::Z32Float | PixelFormat::Z32FloatS8 => u32::MAX,
            _ => return Err(RenderError::Unsupported),
        };
        let depth_value = depth.map_or(0, |value| {
            if depth_mask == u32::MAX {
                value.to_bits()
            } else {
                (f64::from(value) * f64::from(depth_mask)).round_ties_even() as u32
            }
        });
        let depth_mask = if depth.is_some() { depth_mask } else { 0 };
        let stencil_value = u32::from(stencil.unwrap_or(0));
        let stencil_mask = if stencil.is_some() { 255 } else { 0 };
        if depth_words(image.format()) == 2 {
            self.clear_software_words(
                image,
                &[(depth_value, depth_mask), (stencil_value, stencil_mask)],
                rects,
                predicate,
            )
        } else {
            self.clear_software_words(
                image,
                &[(
                    depth_value | (stencil_value << 24),
                    depth_mask | (stencil_mask << 24),
                )],
                rects,
                predicate,
            )
        }
    }

    fn clear_software_words(
        &mut self,
        image: &Image,
        words: &[(u32, u32)],
        rects: &[crate::graphics::Rect],
        predicate: Option<&Predicate>,
    ) -> Result<()> {
        self.flush()?;
        let bounds = clear_bounds(image, rects);
        if bounds.left >= bounds.right || bounds.top >= bounds.bottom {
            return Ok(());
        }
        let packed = if image.tiled_resource().is_some() {
            self.tiled_packed_surface(image, bounds)?
        } else {
            self.packed_surface(image)?
        };
        let mut constants = [0u32; 20];
        for (lane, &(value, mask)) in words.iter().enumerate() {
            constants[lane] = value;
            constants[4 + lane] = mask;
        }
        constants[8] = words.len() as u32;
        let pipeline = self
            .software
            .clear
            .get_or_insert_with(|| {
                kernel(
                    &self.device,
                    "Direct3D software sample clear",
                    include_str!("software/surface.wgsl"),
                    "clear_samples",
                )
            })
            .clone();
        let mut encoder = self.device.create_command_encoder(&Default::default());
        let mut tile_transfers = tiled_attachment::AttachmentTransfers::new(bounds);
        tile_transfers.add(image, &packed, true);
        // Partial aspect clears and holes between rectangles preserve physical samples.
        if rects.len() > 1 || words.iter().any(|&(_, mask)| mask != u32::MAX) {
            tile_transfers.gather(self, &mut encoder)?;
        }
        for slab in packed.slabs() {
            for region in clear_regions(image, slab, rects, words.len() as u32) {
                let (groups, guarded) = self.clear_software_dispatch(region[4], predicate)?;
                constants[9] = groups[0] * 64;
                constants[12..20].copy_from_slice(&region);
                let params = uniform(&self.device, &constants);
                encode(
                    &mut encoder,
                    &self.device,
                    &pipeline,
                    &[&slab.words, &params],
                    groups,
                    guarded.as_ref(),
                );
            }
        }
        tile_transfers.scatter(self, &mut encoder, predicate)?;
        self.queue.submit([encoder.finish()]);
        tile_transfers.publish(self);
        image.mark_gpu_write();
        Ok(())
    }

    pub(super) fn copy_depth_color(
        &mut self,
        source: &Image,
        dest: &Image,
        predicate: Option<&Predicate>,
    ) -> Result<()> {
        if !source.format().depth_color_compatible(dest.format())
            || source.bounds() != dest.bounds()
            || source.sample_count() != dest.sample_count()
            || source.id() == dest.id()
        {
            return Err(RenderError::InvalidCall);
        }
        self.flush()?;
        let depth_to_color = source.format().attachment_depth();
        let (depth, color) = if depth_to_color {
            (source, dest)
        } else {
            (dest, source)
        };
        let native_color = (!self.uses_packed_samples(color))
            .then(|| self.software_native_color(color))
            .transpose()?;
        let color_words = match &native_color {
            Some(native) => native.packed.clone(),
            None => self.packed_surface(color)?,
        };
        let native_depth = (!self.uses_packed_samples(depth))
            .then(|| {
                let words = if predicate.is_some() {
                    self.allocate_packed_surface(
                        depth,
                        native_color.as_ref().map_or(0, native::Color::linear_pitch),
                    )?
                } else {
                    color_words.clone()
                };
                self.software_depth_bridge(depth, words)
            })
            .transpose()?;
        let depth_words = match &native_depth {
            Some(native) => native.packed.clone(),
            None => self.packed_surface(depth)?,
        };
        let mut encoder = self.device.create_command_encoder(&Default::default());
        if let Some(native) = &native_depth
            && (depth_to_color || predicate.is_some())
        {
            native.read(&mut self.software.native_depth, &self.device, &mut encoder);
        }
        if let Some(native) = &native_color
            && (!depth_to_color || predicate.is_some())
        {
            native.read(&mut self.software.native, &self.device, &mut encoder);
        }
        let (from, to) = if depth_to_color {
            (&depth_words, &color_words)
        } else {
            (&color_words, &depth_words)
        };
        if !Rc::ptr_eq(from, to) {
            for (from, to) in from.slabs().zip(to.slabs()) {
                if from.first_row != to.first_row
                    || from.rows != to.rows
                    || from.words.size() != to.words.size()
                {
                    return Err(RenderError::InvalidCall);
                }
                if predicate.is_some() {
                    let size =
                        u32::try_from(to.words.size()).map_err(|_| RenderError::Unsupported)?;
                    self.encode_unaligned_buffer_copy(
                        &mut encoder,
                        (&from.words, 0),
                        (&to.words, 0),
                        size,
                        predicate,
                    )?;
                } else {
                    encoder.copy_buffer_to_buffer(&from.words, 0, &to.words, 0, to.words.size());
                }
            }
        }
        let written = match (depth_to_color, native_depth, native_color) {
            (true, _, Some(color)) => {
                color.write(&mut self.software.native, &self.device, &mut encoder);
                true
            }
            (false, Some(depth), _) => {
                depth.write(
                    &mut self.software.native_depth,
                    &self.device,
                    &mut encoder,
                    true,
                    false,
                );
                true
            }
            _ => false,
        };
        self.queue.submit([encoder.finish()]);
        if written {
            self.mark(dest);
        } else {
            dest.mark_gpu_write();
        }
        Ok(())
    }

    pub(super) fn copy_software_surface(
        &mut self,
        source: &Image,
        dest: &Image,
        predicate: Option<&Predicate>,
    ) -> Result<()> {
        if !self.uses_packed_sample_copy(source, dest)
            || dest.sample_count() != source.sample_count()
            || source.format() != dest.format()
                && !ColorLayout::select(source.format())
                    .zip(ColorLayout::select(dest.format()))
                    .is_some_and(|(from, to)| from.widths == to.widths)
            || source.bounds() != dest.bounds()
            || source.id() == dest.id()
        {
            return Err(RenderError::InvalidCall);
        }
        self.flush()?;
        let native_source = (!self.uses_packed_samples(source))
            .then(|| self.software_native_color(source))
            .transpose()?;
        let native_dest = (!self.uses_packed_samples(dest))
            .then(|| self.software_native_color(dest))
            .transpose()?;
        let from = match &native_source {
            Some(color) => color.packed.clone(),
            None => self.packed_surface(source)?,
        };
        let to = match &native_dest {
            Some(color) => color.packed.clone(),
            None => self.packed_surface(dest)?,
        };
        let mut encoder = self.device.create_command_encoder(&Default::default());
        if let Some(native) = &native_source {
            native.read(&mut self.software.native, &self.device, &mut encoder);
        }
        if let Some(native) = &native_dest
            && predicate.is_some()
        {
            native.read(&mut self.software.native, &self.device, &mut encoder);
        }
        for (from, to) in from.slabs().zip(to.slabs()) {
            if predicate.is_some() {
                let size = u32::try_from(to.words.size()).map_err(|_| RenderError::Unsupported)?;
                self.encode_unaligned_buffer_copy(
                    &mut encoder,
                    (&from.words, 0),
                    (&to.words, 0),
                    size,
                    predicate,
                )?;
            } else {
                encoder.copy_buffer_to_buffer(&from.words, 0, &to.words, 0, to.words.size());
            }
        }
        if let Some(native) = &native_dest {
            native.write(&mut self.software.native, &self.device, &mut encoder);
        }
        self.queue.submit([encoder.finish()]);
        if native_dest.is_some() {
            self.mark(dest);
        } else {
            dest.mark_gpu_write();
        }
        Ok(())
    }

    pub(super) fn resolve_software_surface(
        &mut self,
        source: &Image,
        dest: &Image,
        predicate: Option<&Predicate>,
    ) -> Result<()> {
        let layout = ColorLayout::select(source.format()).ok_or(RenderError::InvalidCall)?;
        if source.sample_count() == 1
            || dest.sample_count() != 1
            || source.format() != dest.format()
            || source.bounds() != dest.bounds()
            || matches!(layout.kind, Kind::Uint | Kind::Sint)
        {
            return Err(RenderError::InvalidCall);
        }
        self.flush()?;
        let tiled_source = source.tiled_resource().is_some();
        let imported = if tiled_source || self.uses_packed_samples(source) {
            None
        } else {
            Some(self.software_native_color(source)?)
        };
        let packed = match &imported {
            Some(native) => native.packed.clone(),
            None if tiled_source => self.tiled_packed_surface(source, source.bounds())?,
            None => self.packed_surface(source)?,
        };
        if dest.tiled_resource().is_some() {
            return self.resolve_to_sparse(
                source,
                dest,
                &packed,
                imported.as_ref(),
                layout,
                predicate,
            );
        }
        let rows = packed.slab_at(0).rows;
        let to = self.realize(dest, predicate.is_none())?;
        let format = to.gpu.texture.format();
        let bytes = format
            .block_copy_size(None)
            .ok_or(RenderError::Unsupported)?;
        let pitch = (dest.width() * bytes).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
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
            source.width(),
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
                _ => u32::from(format == super::image::COLOR),
            },
            source.sample_count(),
        ];
        let pipeline = self
            .software
            .resolve
            .get_or_insert_with(|| {
                let shader =
                    [RASTER, OUTPUT, COLOR, include_str!("software/resolve.wgsl")].join("\n");
                kernel(
                    &self.device,
                    "Direct3D software color resolve",
                    &shader,
                    "resolve_samples",
                )
            })
            .clone();
        let mut encoder = self.device.create_command_encoder(&Default::default());
        let mut transfers = tiled_attachment::AttachmentTransfers::new(source.bounds());
        transfers.add(source, &packed, false);
        transfers.gather(self, &mut encoder)?;
        if let Some(native) = &imported {
            native.read(&mut self.software.native, &self.device, &mut encoder);
        }
        let linear = wgpu::TexelCopyBufferInfo {
            buffer: &staging,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(pitch),
                rows_per_image: None,
            },
        };
        for slab in packed.slabs() {
            let rows = slab.rows;
            params[1] = rows;
            let uniform = uniform(&self.device, &params);
            let groups = [
                source.width().div_ceil(8 * pixels_per_cell),
                rows.div_ceil(8),
            ];
            let guarded = self.guard_software_dispatch(predicate, groups)?;
            let mut image = to.gpu.texture.as_image_copy();
            image.origin.y = slab.first_row;
            let extent = super::image::extent(source.width(), rows);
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

    fn resolve_to_sparse(
        &mut self,
        source: &Image,
        dest: &Image,
        packed: &Rc<PackedSurface>,
        imported: Option<&native::Color<'_>>,
        layout: ColorLayout,
        predicate: Option<&Predicate>,
    ) -> Result<()> {
        let output = self.tiled_packed_surface(dest, dest.bounds())?;
        let pipeline = self
            .software
            .resolve_packed
            .get_or_insert_with(|| {
                let shader = [RASTER, OUTPUT, COLOR, include_str!("software/resolve.wgsl")].join(
                    "
",
                );
                kernel(
                    &self.device,
                    "Direct3D sparse sample resolve",
                    &shader,
                    "resolve_packed",
                )
            })
            .clone();
        let mut encoder = self.device.create_command_encoder(&Default::default());
        let mut transfers = tiled_attachment::AttachmentTransfers::new(source.bounds());
        transfers.add(source, packed, false);
        transfers.gather(self, &mut encoder)?;
        if let Some(native) = imported {
            native.read(&mut self.software.native, &self.device, &mut encoder);
        }
        let [r, g, b, a] = layout.widths;
        let mut top = 0;
        let words = layout.words();
        let width = source.width();
        while top < source.height() {
            let from = packed.slab_at(top);
            let to = output.slab_at(top);
            let bottom = (from.first_row + from.rows).min(to.first_row + to.rows);
            let rows = bottom - top;
            let config = uniform(
                &self.device,
                &[
                    width,
                    rows,
                    width * words,
                    layout.kind as u32,
                    r,
                    g,
                    b,
                    a,
                    words,
                    top - from.first_row,
                    top - to.first_row,
                    source.sample_count(),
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
            top = bottom;
        }
        transfers.add(dest, &output, true);
        transfers.scatter(self, &mut encoder, predicate)?;
        self.queue.submit([encoder.finish()]);
        transfers.publish(self);
        dest.mark_gpu_write();
        Ok(())
    }
}

fn clear_bounds(image: &Image, rects: &[crate::graphics::Rect]) -> crate::graphics::Rect {
    rects
        .iter()
        .copied()
        .reduce(|bounds, rect| crate::graphics::Rect {
            left: bounds.left.min(rect.left),
            top: bounds.top.min(rect.top),
            right: bounds.right.max(rect.right),
            bottom: bounds.bottom.max(rect.bottom),
        })
        .unwrap_or_else(|| image.bounds())
}

fn clear_regions<'a>(
    image: &'a Image,
    slab: &'a SampleSlab,
    rects: &'a [crate::graphics::Rect],
    words: u32,
) -> impl Iterator<Item = [u32; 8]> + 'a {
    rects
        .is_empty()
        .then(|| image.bounds())
        .into_iter()
        .chain(rects.iter().copied())
        .filter_map(move |rect| {
            let top = rect.top.max(slab.first_row);
            let bottom = rect.bottom.min(slab.first_row + slab.rows);
            if top >= bottom || rect.left >= rect.right {
                return None;
            }
            let per_pixel = image.sample_count() * words;
            let width = rect.right - rect.left;
            let origin = (top - slab.first_row) * image.width() + rect.left;
            let count = (bottom - top) * width * per_pixel;
            Some([per_pixel, width, origin, image.width(), count, 0, 0, 0])
        })
}
