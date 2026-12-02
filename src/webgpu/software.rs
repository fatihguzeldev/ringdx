use super::{Renderer, Result};
use crate::graphics::{Image, PixelFormat, RenderError, WeakImage, modern::Predicate};
use color_layout::{ColorLayout, Kind};
use std::collections::HashMap;
use wgpu::util::DeviceExt;

mod color_layout;
mod depth_view;
mod draw;
mod native;
mod native_depth;

const SAMPLES: u32 = 8;
const RASTER: &str = include_str!("software_raster.wgsl");
const OUTPUT: &str = include_str!("software_output.wgsl");
const COLOR: &str = concat!(
    include_str!("normalized_color.wgsl"),
    include_str!("software_color.wgsl"),
);

#[derive(Default)]
pub(super) struct State {
    surfaces: HashMap<u64, Surface>,
    clear: Option<wgpu::ComputePipeline>,
    clear_color: Option<wgpu::ComputePipeline>,
    resolve: Option<wgpu::ComputePipeline>,
    sampled: [Option<wgpu::ComputePipeline>; 6],
    draw: draw::State,
    native: native::State,
    native_depth: native_depth::State,
    depth_view: depth_view::State,
}

struct Surface {
    owner: WeakImage,
    words: wgpu::Buffer,
    sampled: Option<(u64, wgpu::TextureView)>,
}

pub(super) fn format_supported(format: PixelFormat) -> bool {
    color_kind(format).is_some() || depth_kind(format).is_some()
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
            F::Rgba8Snorm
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
        self.surfaces
            .retain(|_, surface| surface.owner.upgrade().is_some());
    }
}

impl Renderer {
    pub(super) fn uses_packed_samples(&self, image: &Image) -> bool {
        match (image.sample_count(), image.format()) {
            (SAMPLES, _) | (4, PixelFormat::Z24S8) => true,
            (4, PixelFormat::Typed(format)) => {
                emulates_color(image.format())
                    || super::typed::Layout::color_attachment(format, self.device.features())
                        .is_some_and(|(_, flags)| packed_four(format, flags))
            }
            _ => false,
        }
    }

    pub(super) fn uses_software_resolve(&self, image: &Image) -> bool {
        if self.uses_packed_samples(image) {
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

    fn software_surface(&mut self, image: &Image) -> Result<wgpu::Buffer> {
        if !self.uses_packed_samples(image) || !format_supported(image.format()) {
            return Err(RenderError::Unsupported);
        }
        if image.leased() {
            return Err(RenderError::WouldBlock);
        }
        if let Some(surface) = self.software.surfaces.get(&image.id()) {
            return Ok(surface.words.clone());
        }
        self.software.prune();
        let words = self.packed_software_buffer(image)?;
        self.software
            .surfaces
            .try_reserve(1)
            .map_err(|_| RenderError::OutOfMemory)?;
        self.software.surfaces.insert(
            image.id(),
            Surface {
                owner: image.downgrade(),
                words: words.clone(),
                sampled: None,
            },
        );
        Ok(words)
    }

    fn packed_software_buffer(&self, image: &Image) -> Result<wgpu::Buffer> {
        let size = u64::from(image.width())
            * u64::from(image.height())
            * u64::from(image.sample_count())
            * u64::from(
                ColorLayout::select(image.format())
                    .map_or_else(|| depth_words(image.format()), ColorLayout::words),
            )
            * 4;
        if size
            > self
                .limits
                .max_buffer_size
                .min(self.limits.max_storage_buffer_binding_size)
        {
            return Err(RenderError::OutOfMemory);
        }
        Ok(self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Direct3D packed raster samples"),
            size,
            usage: wgpu::BufferUsages::STORAGE
                | wgpu::BufferUsages::COPY_SRC
                | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        }))
    }

    pub(super) fn software_sampled_planes(&mut self, image: &Image) -> Result<wgpu::TextureView> {
        if image.leased() {
            return Err(RenderError::WouldBlock);
        }
        let layout = ColorLayout::select(image.format()).ok_or(RenderError::Unsupported)?;
        let narrow = layout.widths.into_iter().all(|width| width <= 8);
        let (index, format, format_name, shader_value) = match (layout.kind, narrow) {
            (Kind::Uint, true) => (
                1,
                wgpu::TextureFormat::Rgba8Uint,
                "rgba8uint",
                PlaneValue::Unsigned,
            ),
            (Kind::Sint, true) => (
                2,
                wgpu::TextureFormat::Rgba8Sint,
                "rgba8sint",
                PlaneValue::Signed,
            ),
            (Kind::Uint, false) => (
                4,
                wgpu::TextureFormat::Rgba32Uint,
                "rgba32uint",
                PlaneValue::Unsigned,
            ),
            (Kind::Sint, false) => (
                5,
                wgpu::TextureFormat::Rgba32Sint,
                "rgba32sint",
                PlaneValue::Signed,
            ),
            (Kind::Unorm | Kind::Srgb, true)
                if layout
                    .widths
                    .into_iter()
                    .all(|width| matches!(width, 0 | 8)) =>
            {
                (
                    0,
                    wgpu::TextureFormat::Rgba8Unorm,
                    "rgba8unorm",
                    PlaneValue::Normalized,
                )
            }
            _ => (
                3,
                wgpu::TextureFormat::Rgba32Float,
                "rgba32float",
                PlaneValue::Float,
            ),
        };
        if let Some((revision, view)) = self
            .software
            .surfaces
            .get(&image.id())
            .and_then(|surface| surface.sampled.as_ref())
            && *revision == image.revision()
        {
            return Ok(view.clone());
        }
        let source = self.software_surface(image)?;
        let srgb = format.add_srgb_suffix();
        let views = [srgb];
        let texture = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("Direct3D software multisample shader planes"),
            size: wgpu::Extent3d {
                depth_or_array_layers: image.sample_count(),
                ..super::image::extent(image.width(), image.height())
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::STORAGE_BINDING | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: if image.format().is_srgb() {
                &views
            } else {
                &[]
            },
        });
        let read = texture.create_view(&wgpu::TextureViewDescriptor {
            format: Some(if image.format().is_srgb() {
                srgb
            } else {
                format
            }),
            dimension: Some(wgpu::TextureViewDimension::D2Array),
            usage: Some(wgpu::TextureUsages::TEXTURE_BINDING),
            ..Default::default()
        });
        let write = texture.create_view(&wgpu::TextureViewDescriptor {
            dimension: Some(wgpu::TextureViewDimension::D2Array),
            usage: Some(wgpu::TextureUsages::STORAGE_BINDING),
            ..Default::default()
        });
        let pipeline = self.software.sampled[index].get_or_insert_with(|| {
            let scatter = include_str!("software/sample_planes.wgsl")
                .replace("SAMPLE_FORMAT", format_name)
                .replace("SAMPLE_VALUE", shader_value.source());
            let source = [RASTER, OUTPUT, COLOR, &scatter].join("\n");
            kernel(
                &self.device,
                "Direct3D software sample planes",
                &source,
                "write_planes",
            )
        });
        let [r, g, b, a] = layout.widths;
        let params = uniform(
            &self.device,
            &[
                r,
                g,
                b,
                a,
                layout.words(),
                layout.kind as u32,
                image.sample_count(),
                0,
            ],
        );
        let group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Direct3D software sample plane copy"),
            layout: &pipeline.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: source.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&write),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: params.as_entire_binding(),
                },
            ],
        });
        let mut enc = self.device.create_command_encoder(&Default::default());
        {
            let mut pass = enc.begin_compute_pass(&Default::default());
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, &group, &[]);
            pass.dispatch_workgroups(image.width().div_ceil(8), image.height().div_ceil(8), 1);
        }
        self.queue.submit([enc.finish()]);
        self.software.surfaces.get_mut(&image.id()).unwrap().sampled =
            Some((image.revision(), read.clone()));
        Ok(read)
    }

    pub(super) fn clear_software_color(
        &mut self,
        image: &Image,
        color: [f32; 4],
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
        let native = if image.sample_count() == 1 && emulates_color(image.format()) {
            Some(self.software_native_color(image)?)
        } else {
            None
        };
        let samples = match &native {
            Some(native) => native.words.clone(),
            None => self.software_surface(image)?,
        };
        let groups = (samples.size() / 4).div_ceil(64) as u32;
        let x = groups.min(self.limits.max_compute_workgroups_per_dimension);
        let groups = [x, groups.div_ceil(x)];
        let guarded = self.guard_software_dispatch(predicate, groups)?;
        let mut constants = [0u32; 12];
        constants[..4].copy_from_slice(&raw);
        constants[4..8].copy_from_slice(&layout.widths);
        constants[8..].copy_from_slice(&[layout.words(), x * 64, layout.kind as u32, 0]);
        let params = uniform(&self.device, &constants);
        let pipeline = self.software.clear_color.get_or_insert_with(|| {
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
        });
        let mut encoder = self.device.create_command_encoder(&Default::default());
        if let Some(native) = &native
            && predicate.is_some()
        {
            native.read(&mut self.software.native, &self.device, &mut encoder);
        }
        encode(
            &mut encoder,
            &self.device,
            pipeline,
            &[&samples, &params],
            groups,
            guarded.as_ref(),
        );
        if let Some(native) = &native {
            native.write(&mut self.software.native, &self.device, &mut encoder);
        }
        self.queue.submit([encoder.finish()]);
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
                predicate,
            )
        } else {
            self.clear_software_words(
                image,
                &[(
                    depth_value | (stencil_value << 24),
                    depth_mask | (stencil_mask << 24),
                )],
                predicate,
            )
        }
    }

    fn clear_software_words(
        &mut self,
        image: &Image,
        words: &[(u32, u32)],
        predicate: Option<&Predicate>,
    ) -> Result<()> {
        self.flush()?;
        let samples = self.software_surface(image)?;
        let groups = (samples.size() / 4).div_ceil(64) as u32;
        let x = groups.min(self.limits.max_compute_workgroups_per_dimension);
        let groups = [x, groups.div_ceil(x)];
        let guarded = self.guard_software_dispatch(predicate, groups)?;
        let mut constants = [0u32; 12];
        for (lane, &(value, mask)) in words.iter().enumerate() {
            constants[lane] = value;
            constants[4 + lane] = mask;
        }
        constants[8] = words.len() as u32;
        constants[9] = x * 64;
        let params = uniform(&self.device, &constants);
        let pipeline = self.software.clear.get_or_insert_with(|| {
            kernel(
                &self.device,
                "Direct3D software sample clear",
                include_str!("software/surface.wgsl"),
                "clear_samples",
            )
        });
        let mut encoder = self.device.create_command_encoder(&Default::default());
        encode(
            &mut encoder,
            &self.device,
            pipeline,
            &[&samples, &params],
            groups,
            guarded.as_ref(),
        );
        self.queue.submit([encoder.finish()]);
        image.mark_gpu_write();
        Ok(())
    }

    pub(super) fn copy_software_surface(
        &mut self,
        source: &Image,
        dest: &Image,
        predicate: Option<&Predicate>,
    ) -> Result<()> {
        if !self.uses_packed_samples(source)
            || dest.sample_count() != source.sample_count()
            || source.format() != dest.format()
            || source.bounds() != dest.bounds()
            || source.id() == dest.id()
        {
            return Err(RenderError::InvalidCall);
        }
        self.flush()?;
        let from = self.software_surface(source)?;
        let to = self.software_surface(dest)?;
        let mut encoder = self.device.create_command_encoder(&Default::default());
        if predicate.is_some() {
            let size = u32::try_from(to.size()).map_err(|_| RenderError::Unsupported)?;
            self.encode_unaligned_buffer_copy(&mut encoder, (&from, 0), (&to, 0), size, predicate)?;
        } else {
            encoder.copy_buffer_to_buffer(&from, 0, &to, 0, to.size());
        }
        self.queue.submit([encoder.finish()]);
        dest.mark_gpu_write();
        Ok(())
    }

    pub(super) fn resolve_software_surface(
        &mut self,
        source: &Image,
        dest: &Image,
        predicate: Option<&Predicate>,
    ) -> Result<()> {
        let layout = ColorLayout::select(source.format()).ok_or(RenderError::InvalidCall)?;
        if !self.uses_software_resolve(source)
            || dest.sample_count() != 1
            || source.format() != dest.format()
            || source.bounds() != dest.bounds()
            || matches!(layout.kind, Kind::Uint | Kind::Sint)
        {
            return Err(RenderError::InvalidCall);
        }
        self.flush()?;
        let imported = if self.uses_packed_samples(source) {
            None
        } else {
            Some(self.software_native_color(source)?)
        };
        let from = match &imported {
            Some(native) => native.words.clone(),
            None => self.software_surface(source)?,
        };
        let to = self.realize(dest, predicate.is_none())?;
        let format = to.gpu.texture.format();
        let bytes = format
            .block_copy_size(None)
            .ok_or(RenderError::Unsupported)?;
        let pitch = (dest.width() * bytes).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
        let size = u64::from(pitch) * u64::from(dest.height());
        if size
            > self
                .limits
                .max_buffer_size
                .min(self.limits.max_storage_buffer_binding_size)
        {
            return Err(RenderError::OutOfMemory);
        }
        let pixels_per_cell = (4 / bytes).max(1);
        let groups = [
            source.width().div_ceil(8 * pixels_per_cell),
            source.height().div_ceil(8),
        ];
        let guarded = self.guard_software_dispatch(predicate, groups)?;
        let staging = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Direct3D software color resolve"),
            size,
            usage: wgpu::BufferUsages::STORAGE
                | wgpu::BufferUsages::COPY_SRC
                | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let [r, g, b, a] = layout.widths;
        let params = uniform(
            &self.device,
            &[
                source.width(),
                source.height(),
                pitch / 4,
                layout.kind as u32,
                r,
                g,
                b,
                a,
                layout.words(),
                bytes,
                match source.format() {
                    PixelFormat::Typed(packed) if packed.packed16_channels().is_some() => 2,
                    _ => u32::from(format == super::image::COLOR),
                },
                source.sample_count(),
            ],
        );
        let pipeline = self.software.resolve.get_or_insert_with(|| {
            let shader = [RASTER, OUTPUT, COLOR, include_str!("software/resolve.wgsl")].join("\n");
            kernel(
                &self.device,
                "Direct3D software color resolve",
                &shader,
                "resolve_samples",
            )
        });
        let mut encoder = self.device.create_command_encoder(&Default::default());
        if let Some(native) = imported {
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
        let extent = to.gpu.texture.size();
        if guarded.is_some() {
            encoder.copy_texture_to_buffer(to.gpu.texture.as_image_copy(), linear, extent);
        }
        encode(
            &mut encoder,
            &self.device,
            pipeline,
            &[&from, &staging, &params],
            groups,
            guarded.as_ref(),
        );
        encoder.copy_buffer_to_texture(linear, to.gpu.texture.as_image_copy(), extent);
        self.queue.submit([encoder.finish()]);
        self.mark(dest);
        Ok(())
    }
}

enum PlaneValue {
    Unsigned,
    Signed,
    Float,
    Normalized,
}

impl PlaneValue {
    fn source(self) -> &'static str {
        match self {
            Self::Unsigned => "raster_decode_uint_color(bits, params.widths)",
            Self::Signed => "raster_decode_sint_color(bits, params.widths)",
            Self::Float => "raster_decode_float_color(bits, params.widths, params.shape.y)",
            Self::Normalized => {
                "raster_decode_float_color(bits, params.widths, RASTER_COLOR_UNORM)"
            }
        }
    }
}
