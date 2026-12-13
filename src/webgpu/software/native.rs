use super::{
    COLOR, ColorLayout, Kind, OUTPUT, PackedSurface, RASTER, SlabUniforms, color_kind, encode,
    kernel,
};
use crate::{
    graphics::{Image, PixelFormat, Rect},
    webgpu::{Renderer, Resident, Result, image},
};
use std::{collections::HashMap, rc::Rc};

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
    color: ColorLayout,
}

struct ColorTransfer {
    read: wgpu::ComputePipeline,
    write: wgpu::RenderPipeline,
}

pub(super) struct Color<'a> {
    resident: Rc<Resident>,
    image: &'a Image,
    pub(super) packed: Rc<PackedSurface>,
    uniforms: SlabUniforms,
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
            && !matches!(
                format,
                crate::graphics::TypedFormat::Bgra8Unorm | crate::graphics::TypedFormat::Bgrx8Unorm
            )
            && (format.is_rgb32()
                || super::super::typed::Layout::raw_surface(format, self.device.features())
                    .is_some())
            && color_kind(image.format()).is_some()
    }

    pub(super) fn can_bridge_color(&self, image: &Image) -> bool {
        if ColorLayout::select(image.format()).is_none() {
            return false;
        }
        match image.format() {
            PixelFormat::Typed(format) => {
                self.raw_color_transfer(image)
                    || super::super::typed::Layout::color_attachment(format, self.device.features())
                        .is_some()
            }
            format => format.rgba8_target(),
        }
    }

    pub(super) fn software_native_color<'a>(&mut self, image: &'a Image) -> Result<Color<'a>> {
        self.software_native_color_region(image, image.bounds())
    }

    pub(super) fn software_native_color_region<'a>(
        &mut self,
        image: &'a Image,
        region: Rect,
    ) -> Result<Color<'a>> {
        let resident = self.realize(image, false)?;
        let raw = self.raw_color_transfer(image).then(|| {
            let bytes = resident.gpu.texture.format().block_copy_size(None).unwrap();
            let pitch = ((region.right - region.left) * bytes)
                .next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
            (bytes, pitch)
        });
        let packed =
            self.allocate_packed_region(image, raw.map_or(0, |(_, pitch)| pitch), region)?;
        let color =
            ColorLayout::select(image.format()).ok_or(crate::graphics::RenderError::Unsupported)?;
        let uniforms = SlabUniforms::new(&self.device, &packed, |slab| {
            let [lanes, row] = raw
                .map_or([image.sample_count(), slab.first_row], |(bytes, pitch)| {
                    [pitch / 4, bytes]
                });
            let alpha = if color.kind == Kind::Float {
                1.0f32.to_bits()
            } else {
                1
            };
            [
                packed.width,
                slab.rows,
                lanes,
                row,
                color.words(),
                alpha,
                packed.left,
                0,
            ]
        });
        let raw = raw.map(|(bytes, pitch)| RawColor {
            linear: self.packed_buffer(u64::from(pitch) * u64::from(packed.slab_at(0).rows)),
            pitch,
            bytes,
        });
        Ok(Color {
            resident,
            image,
            packed,
            uniforms,
            raw,
        })
    }
}

impl Color<'_> {
    pub(super) fn linear_pitch(&self) -> u32 {
        self.raw.as_ref().map_or(0, |raw| raw.pitch)
    }

    fn transfer<'a>(&self, state: &'a mut State, device: &wgpu::Device) -> &'a ColorTransfer {
        let native = self.resident.color_attachment(None);
        let format = native.view.texture().format();
        let format = if self.image.format().is_srgb() {
            format.add_srgb_suffix()
        } else {
            format
        };
        let key = ColorTransferKey {
            format,
            samples: self.image.sample_count(),
            color: ColorLayout::select(self.image.format()).unwrap(),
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
            let pipeline = state.import.get_or_insert_with(|| {
                kernel(
                    device,
                    "D3D11 raw color import",
                    include_str!("native_color_bytes.wgsl"),
                    "import_texels",
                )
            });
            for (slab, size) in self.uniforms.zip(&self.packed) {
                let mut source = texture.as_image_copy();
                source.origin.x = self.packed.left;
                source.origin.y = slab.first_row;
                encoder.copy_texture_to_buffer(
                    source,
                    raw.copy_buffer(),
                    image::extent(self.packed.width, slab.rows),
                );
                encode(
                    encoder,
                    device,
                    pipeline,
                    &[&slab.words, &raw.linear, size],
                    [self.packed.width.div_ceil(8), slab.rows.div_ceil(8)],
                    None,
                );
            }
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
        for (slab, size) in self.uniforms.zip(&self.packed) {
            let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("D3D11 native sample read"),
                layout: &transfer.read.get_bind_group_layout(0),
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: slab.words.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: size.as_entire_binding(),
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
            pass.dispatch_workgroups(self.packed.width.div_ceil(8), slab.rows.div_ceil(8), 1);
        }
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
            let texture = &self.resident.gpu.texture;
            for (slab, size) in self.uniforms.zip(&self.packed) {
                encode(
                    encoder,
                    device,
                    pipeline,
                    &[&slab.words, &raw.linear, size],
                    [
                        self.packed.width.div_ceil(8 * (4 / raw.bytes).max(1)),
                        slab.rows.div_ceil(8),
                    ],
                    None,
                );
                let mut dest = texture.as_image_copy();
                dest.origin.x = self.packed.left;
                dest.origin.y = slab.first_row;
                encoder.copy_buffer_to_texture(
                    raw.copy_buffer(),
                    dest,
                    image::extent(self.packed.width, slab.rows),
                );
            }
            return;
        }
        let transfer = self.transfer(state, device);
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("D3D11 software raster color transfer"),
            color_attachments: &[Some(self.resident.color_attachment(None))],
            ..Default::default()
        });
        pass.set_pipeline(&transfer.write);
        let layout = transfer.write.get_bind_group_layout(0);
        for (slab, size) in self.uniforms.zip(&self.packed) {
            let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("D3D11 native sample write"),
                layout: &layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: slab.words.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: size.as_entire_binding(),
                    },
                ],
            });
            if slab.rows != self.image.height() || self.packed.width != self.image.width() {
                pass.set_scissor_rect(
                    self.packed.left,
                    slab.first_row,
                    self.packed.width,
                    slab.rows,
                );
            }
            pass.set_bind_group(0, &group, &[]);
            pass.draw(0..3, 0..1);
        }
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
        let ColorTransferKey {
            format,
            samples,
            color,
        } = key;
        let [r, g, b, a] = color.widths;
        let width = format!("vec4<u32>({r}u,{g}u,{b}u,{a}u)");
        let words = color.words();
        let read_kind = if color.kind == Kind::Srgb {
            Kind::Unorm
        } else {
            color.kind
        } as u32;
        let (component, read_bits, write_value) = match color.kind {
            Kind::Uint => (
                "u32",
                "sample_value",
                format!("raster_decode_uint_color(bits, {width})"),
            ),
            Kind::Sint => (
                "i32",
                "bitcast<vec4<u32>>(sample_value)",
                format!("raster_decode_sint_color(bits, {width})"),
            ),
            _ => (
                "f32",
                "bitcast<vec4<u32>>(sample_value)",
                format!(
                    "raster_decode_float_color(bits, {width}, {}u)",
                    color.kind as u32
                ),
            ),
        };
        let texture = if samples == 1 {
            "texture_2d"
        } else {
            "texture_multisampled_2d"
        };
        let load_argument = if samples == 1 { "0" } else { "i32(sample)" };
        let read_source = format!(
            "
@group(0) @binding(0) var<storage, read_write> words: array<u32>;
@group(0) @binding(1) var<uniform> window: array<vec4<u32>, 2>;
@group(0) @binding(2) var pixels: {texture}<{component}>;
@compute @workgroup_size(8, 8)
fn read_native(@builtin(global_invocation_id) id: vec3<u32>) {{
    let size = window[0];
    if any(id.xy >= size.xy) {{ return; }}
    let base = (id.x + id.y * size.x) * size.z;
    for (var sample = 0u; sample < size.z; sample++) {{
        let sample_value = textureLoad(pixels, vec2<i32>(i32(id.x + window[1].z), i32(id.y + size.w)), {load_argument});
        let raw = raster_encode_color({read_bits}, {width}, {read_kind}u);
        let packed = raster_pack_color(raw, {width});
        let first = (base + sample) * {words}u;
        for (var word = 0u; word < {words}u; word++) {{
            words[first + word] = packed[word];
        }}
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
@group(0) @binding(1) var<uniform> window: array<vec4<u32>, 2>;
@vertex
fn screen(@builtin(vertex_index) vertex: u32) -> @builtin(position) vec4<f32> {{
    let corners = array(vec2f(-1., -1.), vec2f(-1., 3.), vec2f(3., -1.));
    return vec4<f32>(corners[vertex], 0.0, 1.0);
}}
@fragment
fn write_native(@builtin(position) position: vec4<f32>{sample_input}) -> @location(0) vec4<{component}> {{
    let size = window[0];
    let pixel = vec2<u32>(position.xy);
    let base = (pixel.x - window[1].z + (pixel.y - size.w) * size.x) * size.z;
    let first = (base + {sample_index}) * {words}u;
    var packed: vec4<u32>;
    for (var word = 0u; word < {words}u; word++) {{
        packed[word] = words[first + word];
    }}
    let bits = raster_unpack_color(packed, {width});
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
        let read_source = [RASTER, OUTPUT, COLOR, &read_source].join("\n");
        let read = kernel(
            device,
            "D3D11 native sample read",
            &read_source,
            "read_native",
        );
        Self { read, write }
    }
}
