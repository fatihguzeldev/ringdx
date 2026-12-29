use super::{GpuImage, Renderer, Result, attachment, image};
use crate::graphics::{Image, PixelFormat, RenderError};
use std::rc::Rc;
use wgpu::util::DeviceExt;

pub(crate) struct Layer<'a> {
    pub image: &'a Image,
    pub palette: Option<&'a Image>,
    pub source: [i32; 4],
    pub destination: [i32; 4],
    pub source_key: Option<(u32, u32)>,
    pub destination_key: Option<(u32, u32)>,
}
pub(super) struct Compositor {
    pipeline: wgpu::RenderPipeline,
    gamma: wgpu::Texture,
    gamma_view: wgpu::TextureView,
    current: Option<Rc<[[u16; 256]; 3]>>,
    unused_indices: wgpu::TextureView,
    output: Option<GpuImage>,
}
pub(super) fn layer_pipeline(
    d: &wgpu::Device,
    entry: &str,
    format: wgpu::TextureFormat,
) -> wgpu::RenderPipeline {
    layer_pipeline_with_layout(d, entry, format, None)
}

pub(super) fn display_copy_pipeline(
    d: &wgpu::Device,
    format: wgpu::TextureFormat,
) -> wgpu::RenderPipeline {
    let bindings = d.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("DXGI output copy bindings"),
        entries: &[
            wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: false },
                    view_dimension: wgpu::TextureViewDimension::D2,
                    multisampled: false,
                },
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 5,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            },
        ],
    });
    let layout = d.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("DXGI output copy layout"),
        bind_group_layouts: &[Some(&bindings)],
        immediate_size: 0,
    });
    layer_pipeline_with_layout(d, "copy_display", format, Some(&layout))
}

pub(super) fn layer_pipeline_with_layout(
    d: &wgpu::Device,
    entry: &str,
    format: wgpu::TextureFormat,
    layout: Option<&wgpu::PipelineLayout>,
) -> wgpu::RenderPipeline {
    let module = d.create_shader_module(wgpu::include_wgsl!("composite.wgsl"));
    let targets = |format| {
        Some(wgpu::ColorTargetState {
            format,
            blend: matches!(entry, "present_video" | "present_video_raw").then_some(
                wgpu::BlendState {
                    color: wgpu::BlendComponent {
                        src_factor: wgpu::BlendFactor::Constant,
                        dst_factor: wgpu::BlendFactor::OneMinusConstant,
                        operation: wgpu::BlendOperation::Add,
                    },
                    alpha: wgpu::BlendComponent::REPLACE,
                },
            ),
            write_mask: wgpu::ColorWrites::ALL,
        })
    };
    let color = [targets(format)];
    let native = [targets(format), targets(wgpu::TextureFormat::R8Uint)];
    d.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("DirectDraw display layers"),
        layout,
        vertex: wgpu::VertexState {
            module: &module,
            entry_point: Some("screen"),
            buffers: &[],
            compilation_options: Default::default(),
        },
        primitive: Default::default(),
        depth_stencil: None,
        multisample: Default::default(),
        fragment: Some(wgpu::FragmentState {
            module: &module,
            entry_point: Some(entry),
            compilation_options: Default::default(),
            targets: if entry == "native_blit_x" {
                &native
            } else {
                &color
            },
        }),
        multiview_mask: None,
        cache: None,
    })
}

impl Compositor {
    fn new(d: &wgpu::Device) -> Self {
        let pipeline = layer_pipeline(d, "compose", image::COLOR);
        let lookup = |width, format| {
            d.create_texture(&wgpu::TextureDescriptor {
                label: Some("display lookup"),
                size: image::extent(width, 1),
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            })
        };
        let gamma = lookup(256, wgpu::TextureFormat::Rgba8Uint);
        let gamma_view = gamma.create_view(&Default::default());
        Self {
            pipeline,
            gamma,
            gamma_view,
            current: None,
            unused_indices: lookup(1, wgpu::TextureFormat::R8Uint).create_view(&Default::default()),
            output: None,
        }
    }
    fn update_gamma(&mut self, q: &crate::webgpu::Queue, ramp: &Rc<[[u16; 256]; 3]>) {
        if self.current.as_ref().is_some_and(|r| Rc::ptr_eq(r, ramp)) {
            return;
        }
        let mut colors = [0u8; 1024];
        for (i, p) in colors.chunks_exact_mut(4).enumerate() {
            for c in 0..3 {
                p[c] = (ramp[c][i] >> 8) as u8;
            }
        }
        image::write(q, self.gamma.as_image_copy(), &colors, 1024, 256, 1);
        self.current = Some(ramp.clone());
    }
}
pub(super) fn kind(f: PixelFormat) -> u32 {
    match f {
        PixelFormat::Index8 => 1,
        PixelFormat::Rgb555 => 2,
        PixelFormat::Rgb565 => 3,
        PixelFormat::Argb8888 => 5,
        PixelFormat::Xrgb8888 => 6,
        _ => 4,
    }
}
impl Renderer {
    fn display_input(
        &mut self,
        layer: &Layer<'_>,
        keyed: bool,
    ) -> Result<(wgpu::TextureView, Option<wgpu::TextureView>)> {
        let index = layer.image.format() == PixelFormat::Index8;
        let img = if index {
            self.indexed_image(layer.image, layer.palette.ok_or(RenderError::InvalidCall)?)?
        } else {
            layer.image.clone()
        };
        let color = self.realize(&img, false)?;
        let raw = if index {
            Some(
                self.indexed
                    .index_view(layer.image.id())
                    .ok_or(RenderError::InvalidCall)?,
            )
        } else if keyed && matches!(img.format(), PixelFormat::Rgb555 | PixelFormat::Xrgb8888) {
            Some(
                self.unused_texture(&color, &img)?
                    .create_view(&Default::default()),
            )
        } else {
            None
        };
        Ok((color.gpu.view.clone(), raw))
    }
    /// false selects the native-byte fallback for color keys or coordinates that
    /// cannot be represented by this shader without losing bits.
    pub(crate) fn composite(
        &mut self,
        primary: &Layer<'_>,
        overlays: &[Layer<'_>],
        gamma: &Rc<[[u16; 256]; 3]>,
        color_matrix: &[[i32; 4]; 3],
    ) -> Result<bool> {
        self.live()?;
        let (w, h) = (primary.image.width(), primary.image.height());
        let layers = std::iter::once(primary).chain(overlays);
        let mut visible = Vec::new();
        for layer in layers {
            let [x, y, r, b] = layer.destination;
            let [l, t, u, v] = layer.source;
            let clip = [
                x.max(0) as u32,
                y.max(0) as u32,
                r.max(0) as u32,
                b.max(0) as u32,
            ];
            let clip = [clip[0], clip[1], clip[2].min(w), clip[3].min(h)];
            if clip[0] >= clip[2] || clip[1] >= clip[3] {
                continue;
            }
            let sw = (u - l) as u32;
            let sh = (v - t) as u32;
            let ox = (i64::from(clip[2] - 1) - i64::from(x)) as u64;
            let oy = (i64::from(clip[3] - 1) - i64::from(y)) as u64;
            if ox * u64::from(sw) > u64::from(u32::MAX) || oy * u64::from(sh) > u64::from(u32::MAX)
            {
                return Ok(false);
            }
            let (sx, sy) = layer.source_key.unwrap_or_default();
            let (dx, dy) = layer.destination_key.unwrap_or_default();
            let params = [
                l as u32,
                t as u32,
                sw,
                sh,
                x as u32,
                y as u32,
                (i64::from(r) - i64::from(x)) as u32,
                (i64::from(b) - i64::from(y)) as u32,
                sx,
                sy,
                dx,
                dy,
                kind(layer.image.format()),
                kind(primary.image.format()),
                u32::from(layer.source_key.is_some()),
                u32::from(layer.destination_key.is_some()),
            ];
            let mut uniform = [0u32; 28];
            uniform[..16].copy_from_slice(&params);
            for (word, v) in uniform[16..].iter_mut().zip(color_matrix.iter().flatten()) {
                *word = *v as u32;
            }
            visible.push((layer, clip, uniform));
        }
        let base = self.display_input(
            primary,
            primary.source_key.is_some()
                || overlays.iter().any(|layer| layer.destination_key.is_some()),
        )?;
        let mut prepared = Vec::new();
        for (layer, clip, params) in visible {
            let input = if std::ptr::eq(layer, primary) {
                base.clone()
            } else {
                self.display_input(layer, layer.source_key.is_some())?
            };
            prepared.push((input, clip, params));
        }
        self.flush()?;
        let c = self
            .compositor
            .get_or_insert_with(|| Compositor::new(&self.device));
        c.update_gamma(&self.queue, gamma);
        if c.output
            .as_ref()
            .is_none_or(|s| s.texture.width() != w || s.texture.height() != h)
        {
            c.output = Some(GpuImage::new(
                &self.device,
                &self.shaders,
                w,
                h,
                image::COLOR,
            ));
        }
        let out = c.output.as_ref().unwrap();
        let layout = c.pipeline.get_bind_group_layout(0);
        let mut encoder = self.device.create_command_encoder(&Default::default());
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("compose primary and overlays"),
                color_attachments: &[Some(attachment(&out.view, Some(wgpu::Color::BLACK)))],
                ..Default::default()
            });
            pass.set_pipeline(&c.pipeline);
            for ((color, indices), clip, params) in prepared {
                let constants = self
                    .device
                    .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                        label: Some("display layer rectangles and keys"),
                        contents: bytemuck::cast_slice(&params),
                        usage: wgpu::BufferUsages::UNIFORM,
                    });
                let views = [
                    &color,
                    &base.0,
                    indices.as_ref().unwrap_or(&c.unused_indices),
                    base.1.as_ref().unwrap_or(&c.unused_indices),
                    &c.gamma_view,
                ];
                let mut entries: Vec<_> = views
                    .into_iter()
                    .enumerate()
                    .map(|(i, v)| wgpu::BindGroupEntry {
                        binding: i as u32,
                        resource: wgpu::BindingResource::TextureView(v),
                    })
                    .collect();
                entries.push(wgpu::BindGroupEntry {
                    binding: 5,
                    resource: constants.as_entire_binding(),
                });
                let group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("display layer"),
                    layout: &layout,
                    entries: &entries,
                });
                pass.set_bind_group(0, &group, &[]);
                pass.set_scissor_rect(clip[0], clip[1], clip[2] - clip[0], clip[3] - clip[1]);
                pass.draw(0..3, 0..1);
            }
        }
        let sample = out.sampled.get().unwrap().clone();
        self.queue.submit([encoder.finish()]);
        self.show(&sample)?;
        Ok(true)
    }
}
