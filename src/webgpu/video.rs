use super::{Renderer, attachment, composite};
use crate::graphics::{
    Renderer as _, TypedFormat, VideoFormat, VideoPresentation, VideoView, modern::TextureSupport,
};

pub(super) fn texture_support(renderer: &Renderer, format: VideoFormat) -> TextureSupport {
    let planes = (0..format.plane_count()).map(|index| {
        let plane = format.plane(index).unwrap();
        (
            renderer.modern_texture_support(plane.format),
            renderer.modern_texture_support(plane.normalized()),
        )
    });
    let render_target = format.supports_view(VideoView::RenderTarget)
        && planes
            .clone()
            .all(|(raw, view)| raw.render_target && view.render_target);
    TextureSupport {
        texture_2d: planes
            .clone()
            .all(|(raw, view)| raw.texture_2d && view.texture_2d),
        shader_load: planes
            .clone()
            .all(|(raw, view)| raw.shader_load && view.shader_load),
        shader_sample: planes.clone().all(|(_, view)| view.shader_sample),
        typed_uav_store: planes
            .clone()
            .all(|(raw, view)| raw.typed_uav_store && view.typed_uav_store),
        mip: format.supports_mips() && planes.clone().all(|(raw, view)| raw.mip && view.mip),
        mip_autogen: format == VideoFormat::Ayuv
            && planes.clone().all(|(_, view)| view.mip_autogen),
        render_target,
        blendable: render_target && planes.clone().all(|(_, view)| view.blendable),
        cpu_lockable: planes
            .clone()
            .all(|(raw, view)| raw.cpu_lockable && view.cpu_lockable),
        ..Default::default()
    }
}

pub(super) struct VideoSource {
    pub luma: wgpu::TextureView,
    pub chroma: wgpu::TextureView,
    raw_u16: bool,
    alpha: f64,
    background: wgpu::Color,
    parameters: [u32; 16],
}

impl VideoSource {
    pub(super) fn new(
        luma: wgpu::TextureView,
        chroma: wgpu::TextureView,
        raw_u16: bool,
        video: &VideoPresentation<'_>,
    ) -> Self {
        let source = video.source;
        let destination = video.target;
        Self {
            luma,
            chroma,
            raw_u16,
            alpha: 1.,
            background: wgpu::Color::BLACK,
            parameters: [
                source.left,
                source.top,
                source.right - source.left,
                source.bottom - source.top,
                destination.left as u32,
                destination.top as u32,
                destination.right.abs_diff(destination.left),
                destination.bottom.abs_diff(destination.top),
                video.extent[0],
                video.extent[1],
                video.color_flags,
                u32::from(video.ten_bit),
                video.chroma_siting[0].to_bits(),
                video.chroma_siting[1].to_bits(),
                0,
                0,
            ],
        }
    }
}

#[derive(Default)]
pub(super) struct VideoCanvas {
    normalized: Option<Pipeline>,
    raw_u16: Option<Pipeline>,
}

struct Pipeline {
    format: wgpu::TextureFormat,
    pipeline: wgpu::RenderPipeline,
    uniform: wgpu::Buffer,
    parameters: Option<[u32; 16]>,
}

impl Pipeline {
    fn new(device: &wgpu::Device, format: wgpu::TextureFormat, raw_u16: bool) -> Self {
        let (luma, chroma, entry, sample_type) = plane_bindings(raw_u16);
        let plane = |binding| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type,
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        };
        let bindings = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("DXGI video planes"),
            entries: &[
                plane(luma),
                plane(chroma),
                wgpu::BindGroupLayoutEntry {
                    binding: 7,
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
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("DXGI video display layout"),
            bind_group_layouts: &[Some(&bindings)],
            immediate_size: 0,
        });
        let pipeline = composite::layer_pipeline_with_layout(device, entry, format, Some(&layout));
        let uniform = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("DXGI video display constants"),
            size: 64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        Self {
            format,
            pipeline,
            uniform,
            parameters: None,
        }
    }
}

pub(super) fn render_video(
    device: &wgpu::Device,
    queue: &crate::webgpu::Queue,
    target: &wgpu::Texture,
    source: &VideoSource,
    cache: &mut VideoCanvas,
) {
    let slot = if source.raw_u16 {
        &mut cache.raw_u16
    } else {
        &mut cache.normalized
    };
    if slot.as_ref().is_some_and(|p| p.format != target.format()) {
        *slot = None;
    }
    let video = slot.get_or_insert_with(|| Pipeline::new(device, target.format(), source.raw_u16));
    let (luma, chroma, _, _) = plane_bindings(source.raw_u16);
    let mut parameters = source.parameters;
    parameters[14] = target.width();
    parameters[15] = target.height();
    if video.parameters != Some(parameters) {
        queue.write_buffer(&video.uniform, 0, bytemuck::bytes_of(&parameters));
        video.parameters = Some(parameters);
    }
    let bindings = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("DXGI video frame"),
        layout: &video.pipeline.get_bind_group_layout(0),
        entries: &[
            wgpu::BindGroupEntry {
                binding: luma,
                resource: wgpu::BindingResource::TextureView(&source.luma),
            },
            wgpu::BindGroupEntry {
                binding: chroma,
                resource: wgpu::BindingResource::TextureView(&source.chroma),
            },
            wgpu::BindGroupEntry {
                binding: 7,
                resource: video.uniform.as_entire_binding(),
            },
        ],
    });
    let view = target.create_view(&Default::default());
    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
        label: Some("DXGI video composite"),
    });
    {
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            color_attachments: &[Some(attachment(&view, Some(source.background)))],
            ..Default::default()
        });
        pass.set_pipeline(&video.pipeline);
        let a = source.alpha;
        pass.set_blend_constant(wgpu::Color {
            r: a,
            g: a,
            b: a,
            a,
        });
        pass.set_bind_group(0, &bindings, &[]);
        pass.draw(0..3, 0..1);
    }
    queue.submit([encoder.finish()]);
}

fn plane_bindings(raw_u16: bool) -> (u32, u32, &'static str, wgpu::TextureSampleType) {
    if raw_u16 {
        (8, 9, "present_video_raw", wgpu::TextureSampleType::Uint)
    } else {
        (
            0,
            6,
            "present_video",
            wgpu::TextureSampleType::Float { filterable: false },
        )
    }
}

pub(super) fn supports_p010(features: wgpu::Features) -> bool {
    [TypedFormat::R16Unorm, TypedFormat::Rg16Unorm]
        .iter()
        .all(|format| {
            super::typed::Layout::resident_format(*format, features).is_some_and(|format| {
                format
                    .guaranteed_format_features(features)
                    .allowed_usages
                    .contains(wgpu::TextureUsages::TEXTURE_BINDING)
            })
        })
}

impl Renderer {
    pub(super) fn process_video_frame(
        &mut self,
        op: &crate::graphics::VideoProcess,
    ) -> super::Result<()> {
        use crate::graphics::VideoField;
        self.flush()?;
        let input = self.realize(&op.luma_or_rgb, false)?;
        let chroma = op
            .chroma
            .as_ref()
            .map(|c| self.realize(c, false))
            .transpose()?;
        let target = self.realize(&op.output, true)?;
        let t = op.transform;
        let src = t.source;
        let dst = t.destination;
        let (w, h) = (op.output.width(), op.output.height());
        let ten_bit =
            op.luma_or_rgb.format() == crate::graphics::PixelFormat::Typed(TypedFormat::R16Uint);
        let flags = u32::from(t.limited)
            | (u32::from(t.bt709) << 1)
            | (u32::from(chroma.is_none()) << 3)
            | match t.field {
                VideoField::Progressive => 0,
                VideoField::Top => 16,
                VideoField::Bottom => 48,
            };
        let [r, g, b, a] = t.background.map(f64::from);
        let source = VideoSource {
            luma: input.gpu.view.clone(),
            chroma: chroma.as_ref().unwrap_or(&input).gpu.view.clone(),
            raw_u16: ten_bit,
            alpha: f64::from(t.alpha),
            background: wgpu::Color { r, g, b, a },
            parameters: [
                src.left,
                src.top,
                src.right - src.left,
                src.bottom - src.top,
                dst.left,
                dst.top,
                dst.right - dst.left,
                dst.bottom - dst.top,
                w,
                h,
                flags,
                u32::from(ten_bit),
                0,
                0.5f32.to_bits(),
                w,
                h,
            ],
        };
        render_video(
            &self.device,
            &self.queue,
            &target.gpu.texture,
            &source,
            &mut self.processor,
        );
        target.revision.set(op.output.mark_gpu_write());
        self.stats.batches += 1;
        self.stats.render_passes += 1;
        Ok(())
    }
}
