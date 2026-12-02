use super::{Renderer, Result};
use crate::graphics::{Image, PixelFormat, RenderError, TypedFormat, WeakImage};
use std::collections::HashMap;
use wgpu::util::DeviceExt;

mod draw;
mod native;
mod native_depth;

pub(super) const SAMPLES: u32 = 8;
const RASTER: &str = include_str!("software_raster.wgsl");
const OUTPUT: &str = include_str!("software_output.wgsl");
const COLOR: &str = include_str!("software_color.wgsl");

#[derive(Default)]
pub(super) struct State {
    surfaces: HashMap<u64, Surface>,
    clear: Option<wgpu::ComputePipeline>,
    resolve: Option<wgpu::ComputePipeline>,
    sampled: [Option<wgpu::ComputePipeline>; 3],
    draw: draw::State,
    native: native::State,
    native_depth: native_depth::State,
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

pub(super) fn color_kind(format: PixelFormat) -> Option<u32> {
    Some(match format {
        PixelFormat::Abgr8888 | PixelFormat::Argb8888 => 2,
        PixelFormat::Abgr8888Srgb | PixelFormat::Argb8888Srgb => 4,
        PixelFormat::Typed(TypedFormat::Rgba8Uint) => 5,
        PixelFormat::Typed(TypedFormat::Rgba8Sint) => 6,
        _ => return None,
    })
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
    pass.dispatch_workgroups(groups[0], groups[1], 1);
}

impl State {
    pub(super) fn prune(&mut self) {
        self.surfaces
            .retain(|_, surface| surface.owner.upgrade().is_some());
    }
}

impl Renderer {
    fn software_surface(&mut self, image: &Image) -> Result<wgpu::Buffer> {
        if image.sample_count() != SAMPLES || !format_supported(image.format()) {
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
            * u64::from(depth_words(image.format()))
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
        let kind = color_kind(image.format()).ok_or(RenderError::Unsupported)?;
        let (index, format, format_name, shader_value) = match kind {
            5 => (1, wgpu::TextureFormat::Rgba8Uint, "rgba8uint", "channels"),
            6 => (
                2,
                wgpu::TextureFormat::Rgba8Sint,
                "rgba8sint",
                "bitcast<vec4<i32>>(channels << vec4<u32>(24u)) >> vec4<u32>(24u)",
            ),
            _ => (
                0,
                wgpu::TextureFormat::Rgba8Unorm,
                "rgba8unorm",
                "vec4<f32>(channels) / 255.0",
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
                depth_or_array_layers: SAMPLES,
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
            let source = include_str!("software/sample_planes.wgsl")
                .replace("SAMPLE_FORMAT", format_name)
                .replace("SAMPLE_VALUE", shader_value);
            kernel(
                &self.device,
                "Direct3D software sample planes",
                &source,
                "write_planes",
            )
        });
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

    pub(super) fn clear_software_color(&mut self, image: &Image, color: [f32; 4]) -> Result<()> {
        match color_kind(image.format()) {
            Some(5 | 6) => {
                let signed = color_kind(image.format()) == Some(6);
                let packed = color.map(|value| {
                    let integer = crate::graphics::typed_format::integer_rtv_clear(value, signed);
                    if signed {
                        (integer.clamp(-128., 127.) as i8) as u8
                    } else {
                        integer.clamp(0., 255.) as u8
                    }
                });
                return self.clear_software_words(image, &[(u32::from_le_bytes(packed), u32::MAX)]);
            }
            Some(2 | 4) => {}
            _ => return Err(RenderError::Unsupported),
        }
        let pixels = color.map(|value| f64::from(value.clamp(0., 1.)));
        let convert = |(lane, mut value): (usize, f64)| {
            if image.format().is_srgb() && lane != 3 {
                value = if value <= 0.0031308 {
                    value * 12.92
                } else {
                    1.055 * value.powf(1. / 2.4) - 0.055
                };
            }
            ((value * 255.).round_ties_even() as u32) << (8 * lane)
        };
        self.clear_software_words(
            image,
            &[(
                pixels
                    .into_iter()
                    .enumerate()
                    .map(convert)
                    .fold(0, |a, b| a | b),
                u32::MAX,
            )],
        )
    }

    pub(super) fn clear_software_depth(
        &mut self,
        image: &Image,
        depth: Option<f32>,
        stencil: Option<u8>,
    ) -> Result<()> {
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
            )
        } else {
            self.clear_software_words(
                image,
                &[(
                    depth_value | (stencil_value << 24),
                    depth_mask | (stencil_mask << 24),
                )],
            )
        }
    }

    fn clear_software_words(&mut self, image: &Image, words: &[(u32, u32)]) -> Result<()> {
        self.flush()?;
        let samples = self.software_surface(image)?;
        let groups = (samples.size() / 4).div_ceil(64) as u32;
        let x = groups.min(self.limits.max_compute_workgroups_per_dimension);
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
            [x, groups.div_ceil(x)],
        );
        self.queue.submit([encoder.finish()]);
        image.mark_gpu_write();
        Ok(())
    }

    pub(super) fn copy_software_surface(&mut self, source: &Image, dest: &Image) -> Result<()> {
        if source.sample_count() != SAMPLES
            || dest.sample_count() != SAMPLES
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
        encoder.copy_buffer_to_buffer(&from, 0, &to, 0, to.size());
        self.queue.submit([encoder.finish()]);
        dest.mark_gpu_write();
        Ok(())
    }

    pub(super) fn resolve_software_surface(&mut self, source: &Image, dest: &Image) -> Result<()> {
        if source.sample_count() != SAMPLES
            || dest.sample_count() != 1
            || source.format() != dest.format()
            || source.bounds() != dest.bounds()
            || !matches!(color_kind(source.format()), Some(2 | 4))
        {
            return Err(RenderError::InvalidCall);
        }
        self.flush()?;
        let from = self.software_surface(source)?;
        let to = self.realize(dest, true)?;
        let pitch = (dest.width() * 4).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
        let staging = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Direct3D software color resolve"),
            size: u64::from(pitch) * u64::from(dest.height()),
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        let params = uniform(
            &self.device,
            &[
                source.width(),
                source.height(),
                pitch / 4,
                u32::from(source.format().is_srgb()),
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
        encode(
            &mut encoder,
            &self.device,
            pipeline,
            &[&from, &staging, &params],
            [source.width().div_ceil(8), source.height().div_ceil(8)],
        );
        encoder.copy_buffer_to_texture(
            wgpu::TexelCopyBufferInfo {
                buffer: &staging,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(pitch),
                    rows_per_image: None,
                },
            },
            to.gpu.texture.as_image_copy(),
            to.gpu.texture.size(),
        );
        self.queue.submit([encoder.finish()]);
        self.mark(dest);
        Ok(())
    }
}
