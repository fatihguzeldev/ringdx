use super::{COLOR, OUTPUT, RASTER, color_kind, encode, kernel, uniform};
use crate::{
    graphics::{Image, PixelFormat, RenderError, TypedFormat},
    webgpu::{Renderer, Resident, Result},
};
use std::{collections::HashMap, rc::Rc};

pub(super) fn supports(format: PixelFormat) -> bool {
    matches!(
        format,
        PixelFormat::Abgr8888
            | PixelFormat::Argb8888
            | PixelFormat::Abgr8888Srgb
            | PixelFormat::Argb8888Srgb
            | PixelFormat::Typed(TypedFormat::Rgba8Uint | TypedFormat::Rgba8Sint)
    ) || matches!(format, PixelFormat::Typed(typed) if typed.packed16_channels().is_some())
}

#[derive(Default)]
pub(super) struct State {
    colors: HashMap<ColorTransferKey, ColorTransfer>,
    import: Option<wgpu::ComputePipeline>,
    export: Option<wgpu::ComputePipeline>,
}

#[derive(Clone, Copy, Hash, PartialEq, Eq)]
struct ColorTransferKey {
    format: wgpu::TextureFormat,
    samples: u32,
    packed: Option<[u32; 4]>,
}

struct ColorTransfer {
    read: wgpu::ComputePipeline,
    write: wgpu::RenderPipeline,
}

pub(super) struct Color<'a> {
    resident: Rc<Resident>,
    image: &'a Image,
    pub(super) words: wgpu::Buffer,
    size: wgpu::Buffer,
    raw: Option<RawColor>,
}

struct RawColor {
    linear: wgpu::Buffer,
    pitch: u32,
    bytes: u32,
}

impl Renderer {
    fn raw_color_transfer(&self, image: &Image) -> bool {
        let PixelFormat::Typed(format) = image.format() else {
            return false;
        };
        image.sample_count() == 1
            && super::super::typed::Layout::raw_surface(format, self.device.features()).is_some()
            && color_kind(image.format()).is_some()
    }

    pub(super) fn can_bridge_color(&self, image: &Image) -> bool {
        self.raw_color_transfer(image) || supports(image.format())
    }

    pub(super) fn software_native_color<'a>(&mut self, image: &'a Image) -> Result<Color<'a>> {
        let resident = self.realize(image, false)?;
        let words = self.packed_software_buffer(image)?;
        let raw = if self.raw_color_transfer(image) {
            let bytes = image.format().bytes_per_pixel();
            let pitch =
                (image.width() * bytes).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
            let size = u64::from(pitch) * u64::from(image.height());
            if size
                > self
                    .limits
                    .max_buffer_size
                    .min(self.limits.max_storage_buffer_binding_size)
            {
                return Err(RenderError::OutOfMemory);
            }
            let linear = self.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("D3D11 native typed color staging rows"),
                size,
                usage: wgpu::BufferUsages::COPY_SRC
                    | wgpu::BufferUsages::COPY_DST
                    | wgpu::BufferUsages::STORAGE,
                mapped_at_creation: false,
            });
            Some(RawColor {
                linear,
                pitch,
                bytes,
            })
        } else {
            None
        };
        let params = raw
            .as_ref()
            .map_or([image.sample_count(), 0], |raw| [raw.pitch / 4, raw.bytes]);
        let size = uniform(
            &self.device,
            &[image.width(), image.height(), params[0], params[1]],
        );
        Ok(Color {
            resident,
            image,
            words,
            size,
            raw,
        })
    }
}

impl Color<'_> {
    fn transfer<'a>(&self, state: &'a mut State, device: &wgpu::Device) -> &'a ColorTransfer {
        let native = self.resident.color_attachment(None);
        let format = native.view.texture().format();
        let format = if self.image.format().is_srgb() {
            format.add_srgb_suffix()
        } else {
            format
        };
        let packed = match self.image.format() {
            PixelFormat::Typed(format) => format.packed16_channels(),
            _ => None,
        };
        let key = ColorTransferKey {
            format,
            samples: self.image.sample_count(),
            packed,
        };
        state
            .colors
            .entry(key)
            .or_insert_with(|| ColorTransfer::new(device, key))
    }

    pub(super) fn read(
        &self,
        state: &mut State,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
    ) {
        if let Some(raw) = &self.raw {
            let texture = &self.resident.gpu.texture;
            encoder.copy_texture_to_buffer(
                texture.as_image_copy(),
                raw.copy_buffer(),
                texture.size(),
            );
            let pipeline = state.import.get_or_insert_with(|| {
                kernel(
                    device,
                    "D3D11 raw color import",
                    include_str!("native_color_bytes.wgsl"),
                    "import_texels",
                )
            });
            encode(
                encoder,
                device,
                pipeline,
                &[&self.words, &raw.linear, &self.size],
                [
                    self.image.width().div_ceil(8),
                    self.image.height().div_ceil(8),
                ],
                None,
            );
            return;
        }
        let transfer = self.transfer(state, device);
        // The base linear view exposes stored sRGB codes without a decode/encode round trip.
        let raw = self
            .resident
            .color_attachment(None)
            .view
            .texture()
            .create_view(&wgpu::TextureViewDescriptor {
                usage: Some(wgpu::TextureUsages::TEXTURE_BINDING),
                ..Default::default()
            });
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("D3D11 native sample read"),
            layout: &transfer.read.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: self.words.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: self.size.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::TextureView(&raw),
                },
            ],
        });
        let mut pass = encoder.begin_compute_pass(&Default::default());
        pass.set_pipeline(&transfer.read);
        pass.set_bind_group(0, &group, &[]);
        pass.dispatch_workgroups(
            self.image.width().div_ceil(8),
            self.image.height().div_ceil(8),
            1,
        );
    }

    pub(super) fn write(
        &self,
        state: &mut State,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
    ) {
        if let Some(raw) = &self.raw {
            let pipeline = state.export.get_or_insert_with(|| {
                kernel(
                    device,
                    "D3D11 raw color export",
                    include_str!("native_color_bytes.wgsl"),
                    "export_texels",
                )
            });
            encode(
                encoder,
                device,
                pipeline,
                &[&self.words, &raw.linear, &self.size],
                [
                    self.image.width().div_ceil(8 * (4 / raw.bytes).max(1)),
                    self.image.height().div_ceil(8),
                ],
                None,
            );
            let texture = &self.resident.gpu.texture;
            encoder.copy_buffer_to_texture(
                raw.copy_buffer(),
                texture.as_image_copy(),
                texture.size(),
            );
            return;
        }
        let transfer = self.transfer(state, device);
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("D3D11 native sample write"),
            layout: &transfer.write.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: self.words.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: self.size.as_entire_binding(),
                },
            ],
        });
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("D3D11 software raster color transfer"),
            color_attachments: &[Some(self.resident.color_attachment(None))],
            ..Default::default()
        });
        pass.set_pipeline(&transfer.write);
        pass.set_bind_group(0, &group, &[]);
        pass.draw(0..3, 0..1);
    }
}

impl RawColor {
    fn copy_buffer(&self) -> wgpu::TexelCopyBufferInfo<'_> {
        wgpu::TexelCopyBufferInfo {
            buffer: &self.linear,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(self.pitch),
                rows_per_image: None,
            },
        }
    }
}

impl ColorTransfer {
    fn new(device: &wgpu::Device, key: ColorTransferKey) -> Self {
        use wgpu::TextureFormat as Format;
        let ColorTransferKey {
            format,
            samples,
            packed,
        } = key;
        let widths = packed.map(|[r, g, b, a]| format!("vec4<u32>({r}u,{g}u,{b}u,{a}u)"));
        let packed_read;
        let packed_write;
        let (component, read_value, write_value) = match format {
            Format::Rgba32Float => {
                let widths = widths.as_ref().unwrap();
                packed_read = format!(
                    "raster_encode_color(bitcast<vec4<u32>>(value), {widths}, RASTER_COLOR_UNORM)"
                );
                packed_write =
                    format!("raster_decode_float_color(value, {widths}, RASTER_COLOR_UNORM)");
                ("f32", packed_read.as_str(), packed_write.as_str())
            }
            Format::Rgba8Uint => ("u32", "value", "value"),
            Format::Rgba8Sint => (
                "i32",
                "bitcast<vec4<u32>>(value) & vec4<u32>(255u)",
                "bitcast<vec4<i32>>(value << vec4<u32>(24u)) >> vec4<u32>(24u)",
            ),
            Format::Bgra8Unorm => (
                "f32",
                "vec4<u32>(round(value * 255.0))",
                "vec4<f32>(value) / 255.0",
            ),
            Format::Bgra8UnormSrgb => (
                "f32",
                "vec4<u32>(round(value * 255.0))",
                "vec4<f32>(
                    raster_srgb_decode(f32(value.r) / 255.0),
                    raster_srgb_decode(f32(value.g) / 255.0),
                    raster_srgb_decode(f32(value.b) / 255.0),
                    f32(value.a) / 255.0
                )",
            ),
            _ => unreachable!("native color transfer requires a supported packed format"),
        };
        let texture = if samples == 1 {
            "texture_2d"
        } else {
            "texture_multisampled_2d"
        };
        let load_argument = if samples == 1 { "0" } else { "i32(sample)" };
        let pack = widths.as_ref().map_or_else(
            || "rgba.r | (rgba.g << 8u) | (rgba.b << 16u) | (rgba.a << 24u)".to_owned(),
            |widths| format!("raster_pack_color(rgba, {widths}).x"),
        );
        let unpack = widths.as_ref().map_or_else(
            || "(vec4<u32>(raw) >> vec4<u32>(0u, 8u, 16u, 24u)) & vec4<u32>(255u)".to_owned(),
            |widths| format!("raster_unpack_color(vec4<u32>(raw), {widths})"),
        );
        let read_source = format!(
            "
@group(0) @binding(0) var<storage, read_write> words: array<u32>;
@group(0) @binding(1) var<uniform> size: vec4<u32>;
@group(0) @binding(2) var pixels: {texture}<{component}>;
@compute @workgroup_size(8, 8)
fn read_native(@builtin(global_invocation_id) id: vec3<u32>) {{
    if any(id.xy >= size.xy) {{ return; }}
    let base = (id.x + id.y * size.x) * size.z;
    for (var sample = 0u; sample < size.z; sample++) {{
        let value = textureLoad(pixels, vec2<i32>(id.xy), {load_argument});
        let rgba = {read_value};
        words[base + sample] = {pack};
    }}
}}
"
        );
        let sample_input = if samples == 1 {
            ""
        } else {
            ", @builtin(sample_index) sample: u32"
        };
        let sample_index = if samples == 1 { "0u" } else { "sample" };
        let source = format!(
            "
@group(0) @binding(0) var<storage, read> words: array<u32>;
@group(0) @binding(1) var<uniform> size: vec4<u32>;
@vertex
fn screen(@builtin(vertex_index) vertex: u32) -> @builtin(position) vec4<f32> {{
    let corners = array(vec2f(-1., -1.), vec2f(-1., 3.), vec2f(3., -1.));
    return vec4<f32>(corners[vertex], 0.0, 1.0);
}}
@fragment
fn write_native(@builtin(position) position: vec4<f32>{sample_input}) -> @location(0) vec4<{component}> {{
    let pixel = vec2<u32>(position.xy);
    let base = (pixel.x + pixel.y * size.x) * size.z;
    let raw = words[base + {sample_index}];
    let value = {unpack};
    return {write_value};
}}
"
        );
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("D3D11 software sample to native color"),
            source: wgpu::ShaderSource::Wgsl([RASTER, OUTPUT, COLOR, &source].join("\n").into()),
        });
        let write = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("D3D11 software sample write"),
            layout: None,
            vertex: wgpu::VertexState {
                module: &module,
                entry_point: Some("screen"),
                buffers: &[],
                compilation_options: Default::default(),
            },
            primitive: Default::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState {
                count: samples,
                ..Default::default()
            },
            fragment: Some(wgpu::FragmentState {
                module: &module,
                entry_point: Some("write_native"),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            multiview_mask: None,
            cache: None,
        });
        let read_source = if packed.is_some() {
            [RASTER, OUTPUT, COLOR, &read_source].join("\n")
        } else {
            read_source
        };
        let read = kernel(
            device,
            "D3D11 native sample read",
            &read_source,
            "read_native",
        );
        Self { read, write }
    }
}
