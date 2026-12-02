use super::{COLOR, ColorLayout, Kind, OUTPUT, RASTER, kernel, uniform};
use crate::{
    graphics::{Image, PixelFormat, RenderError, modern::TextureView},
    webgpu::{Renderer, Result, image},
};
use std::rc::{Rc, Weak};
use wgpu::{
    BindGroupEntry as Entry, BindingResource, TextureFormat as Format, TextureUsages,
    TextureViewDimension,
};

#[derive(Default)]
pub(super) struct State {
    kernels: [Option<wgpu::ComputePipeline>; 6],
    arrays: Vec<Array>,
}

struct Array {
    owner: Weak<[Image]>,
    revisions: Vec<u64>,
    texture: wgpu::TextureView,
}

impl State {
    pub(super) fn prune(&mut self) {
        self.arrays.retain(|array| array.owner.strong_count() != 0);
    }
}

struct Planes {
    color: ColorLayout,
    kernel: usize,
    format: Format,
    storage_format: &'static str,
    sample_value: &'static str,
}

impl Planes {
    fn new(format: PixelFormat) -> Result<Self> {
        let color = ColorLayout::select(format).ok_or(RenderError::Unsupported)?;
        let narrow = color.widths.into_iter().all(|width| width <= 8);
        let (kernel, format, storage_format, sample_value) = match (color.kind, narrow) {
            (Kind::Uint, true) => (
                1,
                Format::Rgba8Uint,
                "rgba8uint",
                "raster_decode_uint_color(bits, params.widths)",
            ),
            (Kind::Sint, true) => (
                2,
                Format::Rgba8Sint,
                "rgba8sint",
                "raster_decode_sint_color(bits, params.widths)",
            ),
            (Kind::Uint, false) => (
                4,
                Format::Rgba32Uint,
                "rgba32uint",
                "raster_decode_uint_color(bits, params.widths)",
            ),
            (Kind::Sint, false) => (
                5,
                Format::Rgba32Sint,
                "rgba32sint",
                "raster_decode_sint_color(bits, params.widths)",
            ),
            (Kind::Unorm | Kind::Srgb, true)
                if color.widths.into_iter().all(|width| matches!(width, 0 | 8)) =>
            {
                (
                    0,
                    Format::Rgba8Unorm,
                    "rgba8unorm",
                    "raster_decode_float_color(bits, params.widths, RASTER_COLOR_UNORM)",
                )
            }
            _ => (
                3,
                Format::Rgba32Float,
                "rgba32float",
                "raster_decode_float_color(bits, params.widths, params.shape.y)",
            ),
        };
        Ok(Self {
            color,
            kernel,
            format,
            storage_format,
            sample_value,
        })
    }

    fn allocate(
        &self,
        device: &wgpu::Device,
        image: &Image,
        planes: u32,
    ) -> (wgpu::Texture, wgpu::TextureView) {
        let srgb = [self.format.add_srgb_suffix()];
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("Direct3D multisample shader planes"),
            size: wgpu::Extent3d {
                depth_or_array_layers: planes,
                ..image::extent(image.width(), image.height())
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: self.format,
            usage: TextureUsages::STORAGE_BINDING | TextureUsages::TEXTURE_BINDING,
            view_formats: if image.format().is_srgb() { &srgb } else { &[] },
        });
        let read = texture.create_view(&wgpu::TextureViewDescriptor {
            format: Some(if image.format().is_srgb() {
                srgb[0]
            } else {
                self.format
            }),
            dimension: Some(TextureViewDimension::D2Array),
            usage: Some(TextureUsages::TEXTURE_BINDING),
            ..Default::default()
        });
        (texture, read)
    }

    fn encode(
        &self,
        renderer: &mut Renderer,
        encoder: &mut wgpu::CommandEncoder,
        image: &Image,
        texture: &wgpu::Texture,
        base_array_layer: u32,
    ) -> Result<()> {
        let packed = renderer.uses_packed_samples(image);
        let slabs = packed.then(|| renderer.packed_surface(image)).transpose()?;
        let native = (!packed)
            .then(|| renderer.software_native_color(image))
            .transpose()?;
        if let Some(native) = &native {
            native.read(&mut renderer.software.native, &renderer.device, encoder);
        }
        let sources = native
            .iter()
            .map(|native| (0, image.height(), &native.words))
            .chain(slabs.iter().flat_map(|surface| {
                surface
                    .slabs()
                    .map(|slab| (slab.first_row, slab.rows, &slab.words))
            }));
        let device = &renderer.device;
        let samples = image.sample_count();
        let write = texture.create_view(&wgpu::TextureViewDescriptor {
            dimension: Some(TextureViewDimension::D2Array),
            base_array_layer,
            array_layer_count: Some(samples),
            usage: Some(TextureUsages::STORAGE_BINDING),
            ..Default::default()
        });
        let pipeline = renderer.software.sampled.kernels[self.kernel].get_or_insert_with(|| {
            let scatter = include_str!("sample_planes.wgsl")
                .replace("SAMPLE_FORMAT", self.storage_format)
                .replace("SAMPLE_VALUE", self.sample_value);
            let source = [RASTER, OUTPUT, COLOR, &scatter].join("\n");
            kernel(
                device,
                "Direct3D multisample shader planes",
                &source,
                "write_planes",
            )
        });
        let [r, g, b, a] = self.color.widths;
        for (first_row, rows, words) in sources {
            let params = uniform(
                device,
                &[
                    r,
                    g,
                    b,
                    a,
                    self.color.words(),
                    self.color.kind as u32,
                    samples,
                    first_row,
                ],
            );
            let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("Direct3D multisample shader plane copy"),
                layout: &pipeline.get_bind_group_layout(0),
                entries: &[
                    Entry {
                        binding: 0,
                        resource: words.as_entire_binding(),
                    },
                    Entry {
                        binding: 1,
                        resource: BindingResource::TextureView(&write),
                    },
                    Entry {
                        binding: 2,
                        resource: params.as_entire_binding(),
                    },
                ],
            });
            let mut pass = encoder.begin_compute_pass(&Default::default());
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, &group, &[]);
            pass.dispatch_workgroups(image.width().div_ceil(8), rows.div_ceil(8), 1);
        }
        Ok(())
    }
}

impl Renderer {
    pub(in crate::webgpu) fn software_sampled_planes(
        &mut self,
        image: &Image,
    ) -> Result<wgpu::TextureView> {
        if image.leased() {
            return Err(RenderError::WouldBlock);
        }
        if let Some((revision, view)) = self
            .software
            .surfaces
            .get(&image.id())
            .and_then(|image| image.sampled.as_ref())
            && *revision == image.revision()
        {
            return Ok(view.clone());
        }
        let planes = Planes::new(image.format())?;
        let (texture, read) = planes.allocate(&self.device, image, image.sample_count());
        let mut encoder = self.device.create_command_encoder(&Default::default());
        planes.encode(self, &mut encoder, image, &texture, 0)?;
        self.queue.submit([encoder.finish()]);
        self.software.surfaces.get_mut(&image.id()).unwrap().sampled =
            Some((image.revision(), read.clone()));
        Ok(read)
    }

    pub(in crate::webgpu) fn multisampled_color_array(
        &mut self,
        view: &TextureView,
    ) -> Result<wgpu::TextureView> {
        let source = Rc::as_ptr(&view.levels);
        if let Some(array) = self.software.sampled.arrays.iter().find(|array| {
            std::ptr::addr_eq(array.owner.as_ptr(), source)
                && array
                    .revisions
                    .iter()
                    .copied()
                    .eq(view.levels.iter().map(Image::revision))
        }) {
            return Ok(array.texture.clone());
        }
        let first = &view.levels[0];
        let samples = first.sample_count();
        let count = samples
            .checked_mul(view.depth_or_array_layers)
            .filter(|&count| count <= self.limits.max_texture_array_layers)
            .ok_or(RenderError::Unsupported)?;
        self.flush()?;
        let planes = Planes::new(first.format())?;
        let (texture, read) = planes.allocate(&self.device, first, count);
        let mut encoder = self.device.create_command_encoder(&Default::default());
        for (layer, image) in view.levels.iter().enumerate() {
            planes.encode(self, &mut encoder, image, &texture, layer as u32 * samples)?;
        }
        self.queue.submit([encoder.finish()]);
        let state = &mut self.software.sampled;
        state.prune();
        if let Some(index) = state
            .arrays
            .iter()
            .position(|old| std::ptr::addr_eq(old.owner.as_ptr(), source))
        {
            state.arrays.swap_remove(index);
        } else if state.arrays.len() == 16 {
            state.arrays.remove(0);
        }
        state.arrays.push(Array {
            owner: Rc::downgrade(&view.levels),
            revisions: view.levels.iter().map(Image::revision).collect(),
            texture: read.clone(),
        });
        Ok(read)
    }
}
