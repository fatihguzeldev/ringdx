use std::collections::HashMap;
use std::ops::Range;
use std::sync::{Arc, Weak};

use wgpu::util::DeviceExt;

use crate::graphics::{
    BlendState, ConstantBank, IndexFormat, PixelFormat, ProgramDraw, ProgramTopology, Rect,
    StencilState, TextureDesc, Viewport, WeakTexture,
};
use crate::shaders::{LinkedProgram, OCCLUSION_TARGET, Stage, TextureDimension, VertexFormat};

use super::occlusion::{COUNT_FORMAT, OcclusionDraw};
use super::pipeline::{SamplerKey, blend, compare, stencil_op};
use super::{BrowserResult, GpuImage, WebGpu, gpu_error};

const STREAMS: usize = 8;
const TARGETS: usize = 4;
const VIEWPORT_BINDING: u32 = 64;
const FIXED_TRANSFORM_BINDING: u32 = 65;
const MAX_PIPELINES_PER_PROGRAM: usize = 256;
const MAX_BIND_GROUPS_PER_PROGRAM: usize = 16;
const MAX_DRAW_PARAMETER_BUFFERS: usize = 64;
const EXACT_F16_ADDITIONS: u32 = 2048;

type DrawParameters = [[u32; 4]; 16];

#[derive(Default)]
pub(super) struct Programs {
    linked: HashMap<usize, Realization>,
    uniforms: UniformCache<ConstantBank>,
    transforms: UniformCache<Matrix>,
    lights: UniformCache<crate::graphics::VertexLighting>,
    parameters: HashMap<DrawParameters, wgpu::Buffer>,
    pipeline_builds: u64,
    bind_group_builds: u64,
    render_passes: u64,
}

type UniformCache<T> = HashMap<usize, (Weak<T>, wgpu::Buffer)>;
type Matrix = [[f32; 4]; 4];

struct Realization {
    owner: Weak<LinkedProgram>,
    module: wgpu::ShaderModule,
    counted_module: Option<wgpu::ShaderModule>,
    layout: wgpu::BindGroupLayout,
    pipeline_layout: wgpu::PipelineLayout,
    pipelines: HashMap<PipelineKey, wgpu::RenderPipeline>,
    bindings: HashMap<BindingKey, Binding>,
    binding_use: u64,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
struct PipelineKey {
    samples: u32,
    streams: [Option<StreamLayout>; STREAMS],
    targets: [Option<TargetFormat>; TARGETS],
    depth: Option<wgpu::TextureFormat>,
    depth_test: bool,
    depth_write: bool,
    depth_func: u32,
    stencil: Option<StencilState>,
    blend: Option<BlendState>,
    cull: u32,
    color_mask: [u32; TARGETS],
    alpha_blend: Option<BlendState>,
    fog: bool,
    alpha_comparison: u32,
    specular: bool,
    depth_bias: i32,
    topology: ProgramTopology,
    strip_index: Option<IndexFormat>,
    opaque_samplers: [u16; 2],
    mono_mask: u16,
    mono_kernel: u8,
    counted: bool,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
struct TargetFormat {
    format: wgpu::TextureFormat,
    alpha: bool,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
struct StreamLayout {
    stride: u32,
    per_instance: bool,
}

#[derive(PartialEq, Eq, Hash)]
struct BindingKey {
    constants: [wgpu::Buffer; 2],
    parameters: wgpu::Buffer,
    lighting: Option<wgpu::Buffer>,
    fixed_transform: Option<wgpu::Buffer>,
    textures: Vec<(wgpu::TextureView, wgpu::Sampler)>,
}

struct Binding {
    group: wgpu::BindGroup,
    last_use: u64,
    uniforms: [Weak<ConstantBank>; 2],
    lighting: Option<Weak<crate::graphics::VertexLighting>>,
    fixed_transform: Option<Weak<Matrix>>,
    textures: Vec<WeakTexture>,
}

impl Binding {
    fn is_live(&self) -> bool {
        self.uniforms.iter().all(|bank| bank.strong_count() != 0)
            && self.lighting.as_ref().is_none_or(|x| x.strong_count() != 0)
            && self
                .fixed_transform
                .as_ref()
                .is_none_or(|matrix| matrix.strong_count() != 0)
            && self
                .textures
                .iter()
                .all(|texture| texture.upgrade().is_some())
    }
}

impl Programs {
    pub(super) fn builds(&self) -> (u64, u64) {
        (self.pipeline_builds, self.bind_group_builds)
    }

    pub(super) fn collect(&mut self) {
        self.linked.retain(|_, program| {
            if program.owner.strong_count() == 0 {
                return false;
            }
            program.bindings.retain(|_, binding| binding.is_live());
            true
        });
        self.uniforms
            .retain(|_, (bank, _)| bank.strong_count() != 0);
        self.lights.retain(|_, (v, _)| v.strong_count() != 0);
        self.transforms
            .retain(|_, (matrix, _)| matrix.strong_count() != 0);
    }

    fn realize(
        &mut self,
        device: &wgpu::Device,
        draw: &ProgramDraw,
        key: PipelineKey,
        viewport: [f32; 4],
        textures: Vec<(wgpu::TextureView, wgpu::Sampler)>,
    ) -> (wgpu::RenderPipeline, wgpu::BindGroup) {
        let constants = [
            cached_uniform(
                &mut self.uniforms,
                device,
                "ringdx shader constants",
                &draw.vertex_constants,
            ),
            cached_uniform(
                &mut self.uniforms,
                device,
                "ringdx shader constants",
                &draw.pixel_constants,
            ),
        ];
        let fixed_transform = draw.fixed_transform.as_ref().map(|matrix| {
            cached_uniform(
                &mut self.transforms,
                device,
                "ringdx fixed vertex transform",
                matrix,
            )
        });
        let (modes, fog_params, world_view) =
            draw.fog.map_or(([0; 4], [0; 4], [[0; 4]; 4]), |fog| {
                let p = fog.parameters;
                (
                    [
                        p.table,
                        p.vertex,
                        u32::from(p.range),
                        u32::from(fog.w_based),
                    ],
                    [p.start.to_bits(), p.end.to_bits(), p.density.to_bits(), 0],
                    fog.world_view.map(|row| row.map(f32::to_bits)),
                )
            });
        let mut world_view = world_view;
        let (point_size, point_scale) = draw.points.map_or(([0; 4], [0; 4]), |(p, world)| {
            if p.scale {
                world_view = world.map(|row| row.map(f32::to_bits));
            }
            (
                [
                    p.size,
                    p.min.min(p.max),
                    p.max.min(crate::graphics::PointParameters::MAX_SIZE),
                    f32::from(p.scale),
                ]
                .map(f32::to_bits),
                [p.attenuation[0], p.attenuation[1], p.attenuation[2], 0.].map(f32::to_bits),
            )
        });
        let parameters = [
            viewport.map(f32::to_bits),
            [
                draw.state
                    .alpha_test
                    .map_or(0, |test| u32::from(test.reference)),
                if draw.fog.is_some() {
                    draw.state.fog_color
                } else {
                    0
                },
                0,
                0,
            ],
            modes,
            fog_params,
            world_view[0],
            world_view[1],
            world_view[2],
            world_view[3],
            point_size,
            point_scale,
            draw.clip_planes[0].map(f32::to_bits),
            draw.clip_planes[1].map(f32::to_bits),
            draw.clip_planes[2].map(f32::to_bits),
            draw.clip_planes[3].map(f32::to_bits),
            draw.clip_planes[4].map(f32::to_bits),
            draw.clip_planes[5].map(f32::to_bits),
        ];
        if self.parameters.len() >= MAX_DRAW_PARAMETER_BUFFERS
            && !self.parameters.contains_key(&parameters)
        {
            self.parameters.clear();
        }
        let parameters = self
            .parameters
            .entry(parameters)
            .or_insert_with(|| {
                uniform(
                    device,
                    "ringdx draw parameters",
                    bytemuck::bytes_of(&parameters),
                )
            })
            .clone();
        let binding_key = BindingKey {
            constants,
            lighting: draw.lighting.as_ref().map(|lights| {
                cached_uniform(&mut self.lights, device, "ringdx vertex lighting", lights)
            }),
            parameters,
            fixed_transform,
            textures,
        };
        let program = self
            .linked
            .entry(Arc::as_ptr(&draw.program) as usize)
            .or_insert_with(|| Realization::new(device, &draw.program));
        if !program.pipelines.contains_key(&key)
            && program.pipelines.len() >= MAX_PIPELINES_PER_PROGRAM
        {
            program.pipelines.clear();
        }
        let pipeline_builds = &mut self.pipeline_builds;
        let module = if key.counted {
            program.counted_module.get_or_insert_with(|| {
                device.create_shader_module(wgpu::ShaderModuleDescriptor {
                    label: Some("ringdx translated Direct3D shader with sample counts"),
                    source: wgpu::ShaderSource::Wgsl(draw.program.wgsl_counted().into()),
                })
            })
        } else {
            &program.module
        };
        let pipeline = program
            .pipelines
            .entry(key)
            .or_insert_with(|| {
                *pipeline_builds += 1;
                pipeline(
                    device,
                    &draw.program,
                    module,
                    &program.pipeline_layout,
                    &key,
                )
            })
            .clone();
        program.binding_use = program.binding_use.wrapping_add(1);
        let last_use = program.binding_use;
        let bindings = if let Some(binding) = program.bindings.get_mut(&binding_key) {
            binding.last_use = last_use;
            binding.group.clone()
        } else {
            if program.bindings.len() == MAX_BIND_GROUPS_PER_PROGRAM {
                let oldest = program
                    .bindings
                    .values()
                    .map(|entry| entry.last_use)
                    .min()
                    .unwrap();
                program.bindings.retain(|_, entry| entry.last_use != oldest);
            }
            self.bind_group_builds += 1;
            let bindings = program.bind(device, &draw.program, &binding_key);
            program.bindings.insert(
                binding_key,
                Binding {
                    group: bindings.clone(),
                    last_use,
                    lighting: draw.lighting.as_ref().map(Arc::downgrade),
                    uniforms: [
                        Arc::downgrade(&draw.vertex_constants),
                        Arc::downgrade(&draw.pixel_constants),
                    ],
                    fixed_transform: draw.fixed_transform.as_ref().map(Arc::downgrade),
                    textures: draw
                        .textures
                        .iter()
                        .map(|entry| entry.texture.weak())
                        .collect(),
                },
            );
            bindings
        };
        (pipeline, bindings)
    }
}

fn cached_uniform<T: bytemuck::Pod>(
    cache: &mut UniformCache<T>,
    device: &wgpu::Device,
    label: &str,
    value: &Arc<T>,
) -> wgpu::Buffer {
    cache
        .entry(Arc::as_ptr(value) as usize)
        .or_insert_with(|| {
            (
                Arc::downgrade(value),
                uniform(device, label, bytemuck::bytes_of(&**value)),
            )
        })
        .1
        .clone()
}

fn uniform(device: &wgpu::Device, label: &str, bytes: &[u8]) -> wgpu::Buffer {
    device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some(label),
        contents: bytes,
        usage: wgpu::BufferUsages::UNIFORM,
    })
}

impl Realization {
    fn new(device: &wgpu::Device, program: &Arc<LinkedProgram>) -> Self {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("ringdx translated Direct3D shader"),
            source: wgpu::ShaderSource::Wgsl(program.wgsl().into()),
        });
        let constant = |binding, visibility, size| wgpu::BindGroupLayoutEntry {
            binding,
            visibility,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: wgpu::BufferSize::new(size),
            },
            count: None,
        };
        let bank_size = std::mem::size_of::<ConstantBank>() as u64;
        let mut entries = vec![
            constant(0, wgpu::ShaderStages::VERTEX, bank_size),
            constant(1, wgpu::ShaderStages::FRAGMENT, bank_size),
            constant(
                VIEWPORT_BINDING,
                wgpu::ShaderStages::VERTEX_FRAGMENT,
                size_of::<DrawParameters>() as u64,
            ),
        ];
        if program.uses_lighting() {
            entries.push(constant(
                66,
                wgpu::ShaderStages::VERTEX,
                std::mem::size_of::<crate::graphics::VertexLighting>() as u64,
            ));
        }
        if program.uses_fixed_transform() {
            entries.push(constant(
                FIXED_TRANSFORM_BINDING,
                wgpu::ShaderStages::VERTEX,
                std::mem::size_of::<Matrix>() as u64,
            ));
        }
        for sampler in program.samplers() {
            let visibility = match sampler.stage {
                Stage::Vertex => wgpu::ShaderStages::VERTEX,
                Stage::Pixel => wgpu::ShaderStages::FRAGMENT,
            };
            let view_dimension = match sampler.dimension {
                TextureDimension::D2 => wgpu::TextureViewDimension::D2,
                TextureDimension::Cube => wgpu::TextureViewDimension::Cube,
                TextureDimension::D3 => wgpu::TextureViewDimension::D3,
            };
            entries.extend([
                wgpu::BindGroupLayoutEntry {
                    binding: sampler.binding,
                    visibility,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: sampler.binding + 1,
                    visibility,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ]);
        }
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("ringdx programmable resources"),
            entries: &entries,
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("ringdx programmable pipeline layout"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        Self {
            owner: Arc::downgrade(program),
            module,
            counted_module: None,
            layout,
            pipeline_layout,
            pipelines: HashMap::new(),
            bindings: HashMap::new(),
            binding_use: 0,
        }
    }

    fn bind(
        &self,
        device: &wgpu::Device,
        program: &LinkedProgram,
        key: &BindingKey,
    ) -> wgpu::BindGroup {
        let mut entries = vec![
            wgpu::BindGroupEntry {
                binding: 0,
                resource: key.constants[0].as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: key.constants[1].as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: VIEWPORT_BINDING,
                resource: key.parameters.as_entire_binding(),
            },
        ];
        if let Some(lights) = &key.lighting {
            entries.push(wgpu::BindGroupEntry {
                binding: 66,
                resource: lights.as_entire_binding(),
            });
        }
        if let Some(matrix) = &key.fixed_transform {
            entries.push(wgpu::BindGroupEntry {
                binding: FIXED_TRANSFORM_BINDING,
                resource: matrix.as_entire_binding(),
            });
        }
        for (sampler, (view, binding)) in program.samplers().iter().zip(&key.textures) {
            entries.extend([
                wgpu::BindGroupEntry {
                    binding: sampler.binding,
                    resource: wgpu::BindingResource::TextureView(view),
                },
                wgpu::BindGroupEntry {
                    binding: sampler.binding + 1,
                    resource: wgpu::BindingResource::Sampler(binding),
                },
            ]);
        }
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("ringdx programmable bindings"),
            layout: &self.layout,
            entries: &entries,
        })
    }
}

pub(super) fn can_share_program_pass(a: &ProgramDraw, b: &ProgramDraw) -> bool {
    a.occlusion.is_empty()
        && b.occlusion.is_empty()
        && a.targets == b.targets
        && a.depth == b.depth
        && a.srgb_write == b.srgb_write
}

struct Attachments {
    samples: u32,
    color: Vec<Option<GpuImage>>,
    formats: [Option<TargetFormat>; TARGETS],
    depth: Option<GpuImage>,
    extent: TextureDesc,
}

impl Attachments {
    fn new(gpu: &mut WebGpu, draw: &ProgramDraw) -> BrowserResult<Self> {
        let attachment = draw
            .targets
            .first()
            .and_then(Option::as_ref)
            .or(draw.depth.as_ref())
            .ok_or_else(|| gpu_error("draw has no render target"))?;
        let samples = attachment.sample_count();
        let extent = attachment.desc();
        if draw.targets.len() > TARGETS {
            return Err(gpu_error("programmable draw has too many color targets"));
        }
        let mut formats = [None; TARGETS];
        let color = draw
            .targets
            .iter()
            .enumerate()
            .map(|(slot, texture)| {
                texture.as_ref().map(|texture| {
                    let image = gpu.image(texture);
                    let image = if draw.srgb_write {
                        image.select_srgb()
                    } else {
                        image
                    };
                    formats[slot] = Some(TargetFormat {
                        format: image.format,
                        alpha: texture.desc().format != PixelFormat::Xrgb8888,
                    });
                    image
                })
            })
            .collect();
        let depth = draw.depth.as_ref().map(|texture| gpu.image(texture));
        Ok(Self {
            samples,
            color,
            formats,
            depth,
            extent,
        })
    }

    fn begin<'a>(
        &self,
        encoder: &'a mut wgpu::CommandEncoder,
        query: Option<&OcclusionDraw>,
    ) -> wgpu::RenderPass<'a> {
        let load = wgpu::Operations {
            load: wgpu::LoadOp::Load,
            store: wgpu::StoreOp::Store,
        };
        let mut colors: [_; OCCLUSION_TARGET + 1] = std::array::from_fn(|slot| {
            self.color
                .get(slot)
                .and_then(Option::as_ref)
                .map(|image| image.color_attachment(load.load))
        });
        let color_count = if let Some(query) = query {
            colors[OCCLUSION_TARGET] = Some(wgpu::RenderPassColorAttachment {
                view: query.view(),
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                    store: wgpu::StoreOp::Store,
                },
            });
            OCCLUSION_TARGET + 1
        } else {
            self.color.len()
        };
        let depth =
            self.depth
                .as_ref()
                .map(|image| wgpu::RenderPassDepthStencilAttachment {
                    view: &image.view,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Load,
                        store: wgpu::StoreOp::Store,
                    }),
                    stencil_ops: (image.format == wgpu::TextureFormat::Depth24PlusStencil8)
                        .then_some(wgpu::Operations {
                            load: wgpu::LoadOp::Load,
                            store: wgpu::StoreOp::Store,
                        }),
                });
        encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("ringdx programmable Direct3D"),
            color_attachments: &colors[..color_count],
            depth_stencil_attachment: depth,
            ..Default::default()
        })
    }
}

struct PreparedDraw<'a> {
    draw: &'a ProgramDraw,
    pipeline: wgpu::RenderPipeline,
    bindings: wgpu::BindGroup,
    viewport: Viewport,
    scissor: Rect,
    vertex_buffers: Vec<(u32, u32, wgpu::Buffer)>,
    index: Option<(u32, wgpu::IndexFormat, wgpu::Buffer)>,
}

#[derive(Default)]
struct ActiveDraw<'a> {
    pipeline: Option<&'a wgpu::RenderPipeline>,
    bindings: Option<&'a wgpu::BindGroup>,
    viewport: Option<Viewport>,
    scissor: Option<Rect>,
    stencil: Option<u32>,
    blend_factor: Option<u32>,
    vertex_buffers: [Option<(u32, &'a wgpu::Buffer)>; STREAMS],
    index: Option<(u32, wgpu::IndexFormat, &'a wgpu::Buffer)>,
}

impl PreparedDraw<'_> {
    fn render<'a>(
        &'a self,
        pass: &mut wgpu::RenderPass<'_>,
        active: &mut ActiveDraw<'a>,
        range: Range<u32>,
        instances: Range<u32>,
    ) {
        if active.pipeline != Some(&self.pipeline) {
            pass.set_pipeline(&self.pipeline);
            active.pipeline = Some(&self.pipeline);
        }
        if active.bindings != Some(&self.bindings) {
            pass.set_bind_group(0, &self.bindings, &[]);
            active.bindings = Some(&self.bindings);
        }
        if self.draw.state.blend.is_some() && active.blend_factor != Some(self.draw.blend_factor) {
            let [a, r, g, b] = self
                .draw
                .blend_factor
                .to_be_bytes()
                .map(|c| f64::from(c) / 255.);
            pass.set_blend_constant(wgpu::Color { r, g, b, a });
            active.blend_factor = Some(self.draw.blend_factor);
        }
        if active.viewport != Some(self.viewport) {
            let viewport = self.viewport;
            pass.set_viewport(
                viewport.x,
                viewport.y,
                viewport.width,
                viewport.height,
                viewport.min_depth,
                viewport.max_depth,
            );
            active.viewport = Some(viewport);
        }
        if active.scissor != Some(self.scissor) {
            let scissor = self.scissor;
            pass.set_scissor_rect(
                scissor.left as u32,
                scissor.top as u32,
                scissor.width(),
                scissor.height(),
            );
            active.scissor = Some(scissor);
        }
        if let Some(stencil) = self.draw.state.stencil
            && active.stencil != Some(stencil.reference)
        {
            pass.set_stencil_reference(stencil.reference);
            active.stencil = Some(stencil.reference);
        }
        for &(slot, offset, ref buffer) in &self.vertex_buffers {
            let entry = &mut active.vertex_buffers[slot as usize];
            if *entry != Some((offset, buffer)) {
                pass.set_vertex_buffer(slot, buffer.slice(u64::from(offset)..));
                *entry = Some((offset, buffer));
            }
        }
        if let Some((offset, format, buffer)) = &self.index {
            if active.index != Some((*offset, *format, buffer)) {
                pass.set_index_buffer(buffer.slice(u64::from(*offset)..), *format);
                active.index = Some((*offset, *format, buffer));
            }
            pass.draw_indexed(range, self.draw.base_vertex, instances);
        } else {
            pass.draw(range, instances);
        }
    }
}

impl WebGpu {
    pub fn program_render_passes(&self) -> u64 {
        self.programs.render_passes
    }

    pub(super) fn draw_program_batch(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        draws: &[Box<ProgramDraw>],
    ) -> BrowserResult<()> {
        let Some(first) = draws.first() else {
            return Ok(());
        };
        let attachments = Attachments::new(self, first)?;
        let mut prepared = Vec::with_capacity(draws.len());
        for draw in draws {
            if !can_share_program_pass(first, draw) {
                return Err(gpu_error(
                    "incompatible draws in a programmable render pass",
                ));
            }
            if let Some(draw) = self.prepare_program(encoder, draw, &attachments, false)? {
                prepared.push(draw);
            }
        }
        if !prepared.is_empty() {
            self.programs.render_passes += 1;
            self.resolve_bytes += attachments
                .color
                .iter()
                .flatten()
                .map(GpuImage::resolve_bytes)
                .sum::<u64>();
            let mut pass = attachments.begin(encoder, None);
            let mut active = ActiveDraw::default();
            for draw in &prepared {
                draw.render(
                    &mut pass,
                    &mut active,
                    draw.draw.range.clone(),
                    0..draw.draw.instances,
                );
            }
        }
        Ok(())
    }

    pub(super) fn draw_program(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        draw: &ProgramDraw,
        query: Option<&OcclusionDraw>,
    ) -> BrowserResult<()> {
        let attachments = Attachments::new(self, draw)?;
        let Some(prepared) = self.prepare_program(encoder, draw, &attachments, query.is_some())?
        else {
            return Ok(());
        };
        let mut render = |range, instances| {
            self.programs.render_passes += 1;
            self.resolve_bytes += attachments
                .color
                .iter()
                .flatten()
                .map(GpuImage::resolve_bytes)
                .sum::<u64>();
            let mut pass = attachments.begin(encoder, query);
            prepared.render(&mut pass, &mut ActiveDraw::default(), range, instances);
            drop(pass);
            if let Some(query) = query {
                query.reduce(encoder);
            }
        };
        if query.is_some() {
            counted_chunks(draw.topology, draw.range.clone(), draw.instances, render);
        } else {
            render(draw.range.clone(), 0..draw.instances);
        }
        Ok(())
    }

    fn prepare_program<'a>(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        draw: &'a ProgramDraw,
        attachments: &Attachments,
        counted: bool,
    ) -> BrowserResult<Option<PreparedDraw<'a>>> {
        let extent = attachments.extent;
        let viewport = draw.state.viewport.unwrap_or(Viewport {
            x: 0.0,
            y: 0.0,
            width: extent.width as f32,
            height: extent.height as f32,
            min_depth: 0.0,
            max_depth: 1.0,
        });
        let scissor = draw.scissor.unwrap_or_else(|| extent.rect());
        if draw.range.is_empty() || draw.instances == 0 || scissor.is_empty() {
            return Ok(None);
        }
        if viewport.width <= 0.0 || viewport.height <= 0.0 {
            return Err(gpu_error("invalid programmable viewport"));
        }
        if draw.program.uses_fixed_transform() != draw.fixed_transform.is_some() {
            return Err(gpu_error(
                "programmable draw does not match fixed transform layout",
            ));
        }
        let mut key = PipelineKey {
            samples: attachments.samples,
            streams: [None; STREAMS],
            targets: attachments.formats,
            depth: attachments.depth.as_ref().map(|image| image.format),
            depth_test: draw.state.depth_test,
            depth_write: draw.state.depth_write,
            depth_func: draw.state.depth_func,
            stencil: draw.state.stencil.map(|state| StencilState {
                reference: 0,
                ..state
            }),
            blend: draw.state.blend,
            cull: draw.state.cull_mode,
            color_mask: [
                draw.state.color_write_mask,
                draw.extra_write_masks[0],
                draw.extra_write_masks[1],
                draw.extra_write_masks[2],
            ],
            alpha_blend: draw.alpha_blend,
            fog: draw.fog.is_some(),
            specular: draw.state.specular_enabled,
            alpha_comparison: draw.state.alpha_test.map_or(8, |test| test.function),
            depth_bias: draw.state.depth_bias,
            topology: draw.topology,
            strip_index: matches!(
                draw.topology,
                ProgramTopology::LineStrip | ProgramTopology::TriangleStrip
            )
            .then_some(draw.indices.as_ref().map(|indices| indices.format))
            .flatten(),
            opaque_samplers: [0; 2],
            mono_mask: 0,
            mono_kernel: 0x11,
            counted,
        };
        let mut vertex_buffers = Vec::new();
        for stream in &draw.streams {
            if stream.slot as usize >= STREAMS {
                return Err(gpu_error("programmable stream slot exceeds device limit"));
            }
            if !draw
                .program
                .attributes()
                .iter()
                .any(|attribute| attribute.stream == stream.slot)
            {
                continue;
            }
            key.streams[stream.slot as usize] = Some(StreamLayout {
                stride: stream.stride,
                per_instance: stream.per_instance,
            });
            vertex_buffers.push((stream.slot, stream.offset, self.buffer(&stream.buffer)));
        }
        let index = draw.indices.as_ref().map(|index| {
            (
                index.offset,
                index_format(index.format),
                self.buffer(&index.buffer),
            )
        });
        let uses = draw.program.samplers();
        if draw.textures.len() != uses.len() {
            return Err(gpu_error(
                "programmable texture count differs from sampler count",
            ));
        }
        let mut textures = Vec::with_capacity(uses.len());
        for (use_, binding) in uses.iter().zip(&draw.textures) {
            if std::iter::once(&binding.texture)
                .chain(&binding.mipmaps)
                .any(|texture| {
                    draw.targets
                        .iter()
                        .flatten()
                        .any(|target| target == texture)
                        || draw.depth.as_ref() == Some(texture)
                })
            {
                return Err(gpu_error("programmable draw samples an active attachment"));
            }
            if binding.stage != use_.stage || binding.slot != use_.slot {
                return Err(gpu_error(
                    "programmable textures do not follow sampler order",
                ));
            }
            if let Some([width, height]) = binding.mono_kernel {
                key.mono_mask |= 1 << binding.slot;
                key.mono_kernel = width | (height << 4);
            }
            if matches!(
                binding.texture.desc().format,
                PixelFormat::Xrgb8888 | PixelFormat::Rgb565
            ) {
                let stage = usize::from(binding.stage == Stage::Pixel);
                key.opaque_samplers[stage] |= 1 << binding.slot;
            }
            let texture = self.sampled_planes(
                encoder,
                &binding.texture,
                &binding.mipmaps,
                binding.layers,
                use_.dimension,
            )?;
            let sampler = self.pipelines.sampler(
                &self.device,
                SamplerKey {
                    address_u: binding.address_u,
                    address_v: binding.address_v,
                    address_w: binding.address_w,
                    mag: binding.mag_filter,
                    min: binding.min_filter,
                    mip: binding.mip_filter.saturating_add(1),
                },
            );
            let texture = if binding.srgb {
                texture.select_srgb()
            } else {
                texture
            };
            textures.push((texture.view, sampler));
        }
        let (pipeline, bindings) = self.programs.realize(
            &self.device,
            draw,
            key,
            [viewport.width, viewport.height, viewport.x, viewport.y],
            textures,
        );
        Ok(Some(PreparedDraw {
            draw,
            pipeline,
            bindings,
            viewport,
            scissor,
            vertex_buffers,
            index,
        }))
    }
}

fn counted_chunks(
    topology: ProgramTopology,
    range: Range<u32>,
    instances: u32,
    mut render: impl FnMut(Range<u32>, Range<u32>),
) {
    let (step, shared) = match topology {
        ProgramTopology::PointList => (1, 0),
        ProgramTopology::LineList => (2, 0),
        ProgramTopology::LineStrip => (1, 1),
        ProgramTopology::TriangleList => (3, 0),
        ProgramTopology::TriangleStrip => (1, 2),
    };
    let primitive_count = (range.end - range.start).saturating_sub(shared) / step;
    if primitive_count == 0 {
        return;
    }
    if primitive_count <= EXACT_F16_ADDITIONS {
        let per_chunk = EXACT_F16_ADDITIONS / primitive_count;
        for instance in (0..instances).step_by(per_chunk as usize) {
            render(
                range.clone(),
                instance..instance.saturating_add(per_chunk).min(instances),
            );
        }
        return;
    }
    // Splitting a strip on an even primitive preserves the winding of its first triangle.
    for instance in 0..instances {
        for first in (0..primitive_count).step_by(EXACT_F16_ADDITIONS as usize) {
            let end = first
                .saturating_add(EXACT_F16_ADDITIONS)
                .min(primitive_count);
            render(
                range.start + first * step..range.start + end * step + shared,
                instance..instance + 1,
            );
        }
    }
}

fn pipeline(
    device: &wgpu::Device,
    program: &LinkedProgram,
    module: &wgpu::ShaderModule,
    layout: &wgpu::PipelineLayout,
    key: &PipelineKey,
) -> wgpu::RenderPipeline {
    let mut attributes: [Vec<wgpu::VertexAttribute>; STREAMS] = Default::default();
    for attribute in program.attributes() {
        attributes[attribute.stream as usize].push(wgpu::VertexAttribute {
            format: vertex_format(attribute.format),
            offset: u64::from(attribute.offset),
            shader_location: attribute.location,
        });
    }
    let stream_count = key
        .streams
        .iter()
        .rposition(Option::is_some)
        .map_or(0, |last| last + 1);
    let buffers: Vec<_> = key.streams[..stream_count]
        .iter()
        .zip(&attributes)
        .map(|(stream, attrs)| {
            stream.map(|stream| wgpu::VertexBufferLayout {
                array_stride: u64::from(stream.stride),
                step_mode: if stream.per_instance {
                    wgpu::VertexStepMode::Instance
                } else {
                    wgpu::VertexStepMode::Vertex
                },
                attributes: attrs,
            })
        })
        .collect();
    let target_count = key
        .targets
        .iter()
        .rposition(Option::is_some)
        .map_or(0, |last| last + 1);
    let mut targets: Vec<_> = key.targets[..target_count]
        .iter()
        .enumerate()
        .map(|(index, target)| {
            target.map(|target| wgpu::ColorTargetState {
                format: target.format,
                blend: key.blend.map(|state| {
                    let mut configured = blend(state, target.alpha);
                    if let Some(alpha) = key.alpha_blend {
                        configured.alpha = blend(alpha, target.alpha).alpha;
                    }
                    configured
                }),
                write_mask: wgpu::ColorWrites::from_bits_truncate(
                    if !program.writes_color(index as u32) {
                        0
                    } else {
                        key.color_mask[index] & if target.alpha { 15 } else { 7 }
                    },
                ),
            })
        })
        .collect();
    if key.counted {
        targets.resize_with(OCCLUSION_TARGET, || None);
        let sum = wgpu::BlendComponent {
            src_factor: wgpu::BlendFactor::One,
            dst_factor: wgpu::BlendFactor::One,
            operation: wgpu::BlendOperation::Add,
        };
        targets.push(Some(wgpu::ColorTargetState {
            format: COUNT_FORMAT,
            blend: Some(wgpu::BlendState {
                color: sum,
                alpha: sum,
            }),
            write_mask: wgpu::ColorWrites::RED,
        }));
    }
    let depth_stencil = key.depth.map(|format| {
        let stencil = key
            .stencil
            .map(|state| {
                let face = wgpu::StencilFaceState {
                    compare: compare(state.function),
                    fail_op: stencil_op(state.fail),
                    depth_fail_op: stencil_op(state.depth_fail),
                    pass_op: stencil_op(state.pass),
                };
                wgpu::StencilState {
                    front: face,
                    back: face,
                    read_mask: state.read_mask,
                    write_mask: state.write_mask,
                }
            })
            .unwrap_or_default();
        wgpu::DepthStencilState {
            format,
            depth_write_enabled: Some(key.depth_test && key.depth_write),
            depth_compare: Some(if key.depth_test {
                compare(key.depth_func)
            } else {
                wgpu::CompareFunction::Always
            }),
            stencil,
            bias: wgpu::DepthBiasState {
                constant: key.depth_bias,
                ..Default::default()
            },
        }
    });
    let [vertex_opaque, pixel_opaque] = key.opaque_samplers;
    // Metal may reject an explicit override that an entry point does not use.
    // Leave default behavior in the shader and specialize only active features.
    let mut vertex_overrides = Vec::new();
    if key.fog && program.uses_fixed_transform() {
        vertex_overrides.push(("apply_fog", 1.0));
    }
    if vertex_opaque != 0 {
        vertex_overrides.push((
            Stage::Vertex.opaque_mask_override(),
            f64::from(vertex_opaque),
        ));
    }
    let mut pixel_overrides = Vec::new();
    for (name, value, default) in [
        ("apply_fog", u32::from(key.fog), 0),
        ("add_specular", u32::from(key.specular), 0),
        ("alpha_comparison", key.alpha_comparison, 8),
        ("mono_mask", u32::from(key.mono_mask), 0),
        ("mono_kernel", u32::from(key.mono_kernel), 0x11),
        (
            Stage::Pixel.opaque_mask_override(),
            u32::from(pixel_opaque),
            0,
        ),
    ] {
        if value != default {
            pixel_overrides.push((name, f64::from(value)));
        }
    }
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("ringdx programmable pipeline"),
        layout: Some(layout),
        vertex: wgpu::VertexState {
            module,
            entry_point: Some("translated_vs"),
            compilation_options: wgpu::PipelineCompilationOptions {
                constants: &vertex_overrides,
                ..Default::default()
            },
            buffers: &buffers,
        },
        primitive: wgpu::PrimitiveState {
            topology: match key.topology {
                ProgramTopology::PointList => wgpu::PrimitiveTopology::PointList,
                ProgramTopology::LineList => wgpu::PrimitiveTopology::LineList,
                ProgramTopology::LineStrip => wgpu::PrimitiveTopology::LineStrip,
                ProgramTopology::TriangleList => wgpu::PrimitiveTopology::TriangleList,
                ProgramTopology::TriangleStrip => wgpu::PrimitiveTopology::TriangleStrip,
            },
            strip_index_format: key.strip_index.map(index_format),
            front_face: wgpu::FrontFace::Ccw,
            cull_mode: match key.cull {
                2 => Some(wgpu::Face::Back),
                3 => Some(wgpu::Face::Front),
                _ => None,
            },
            ..Default::default()
        },
        depth_stencil,
        multisample: wgpu::MultisampleState {
            count: key.samples,
            ..Default::default()
        },
        fragment: Some(wgpu::FragmentState {
            module,
            entry_point: Some(
                match (key.counted, key.depth.is_none() && program.writes_depth()) {
                    (true, true) => "translated_ps_counted_no_depth",
                    (false, true) => "translated_ps_no_depth",
                    (true, false) => "translated_ps_counted",
                    (false, false) => "translated_ps",
                },
            ),
            compilation_options: wgpu::PipelineCompilationOptions {
                constants: &pixel_overrides,
                ..Default::default()
            },
            targets: &targets,
        }),
        multiview_mask: None,
        cache: None,
    })
}

fn index_format(format: IndexFormat) -> wgpu::IndexFormat {
    match format {
        IndexFormat::Uint16 => wgpu::IndexFormat::Uint16,
        IndexFormat::Uint32 => wgpu::IndexFormat::Uint32,
    }
}

fn vertex_format(format: VertexFormat) -> wgpu::VertexFormat {
    match format {
        VertexFormat::Float1 => wgpu::VertexFormat::Float32,
        VertexFormat::Float2 => wgpu::VertexFormat::Float32x2,
        VertexFormat::Float3 => wgpu::VertexFormat::Float32x3,
        VertexFormat::Float4 => wgpu::VertexFormat::Float32x4,
        VertexFormat::Color | VertexFormat::UByte4N => wgpu::VertexFormat::Unorm8x4,
        VertexFormat::UByte4 => wgpu::VertexFormat::Uint8x4,
        VertexFormat::Short2 => wgpu::VertexFormat::Sint16x2,
        VertexFormat::Short4 => wgpu::VertexFormat::Sint16x4,
        VertexFormat::Short2N => wgpu::VertexFormat::Snorm16x2,
        VertexFormat::Short4N => wgpu::VertexFormat::Snorm16x4,
        VertexFormat::UShort2N => wgpu::VertexFormat::Unorm16x2,
        VertexFormat::UShort4N => wgpu::VertexFormat::Unorm16x4,
        VertexFormat::UDec3 | VertexFormat::Dec3N => wgpu::VertexFormat::Uint32,
        VertexFormat::Float16x2 => wgpu::VertexFormat::Float16x2,
        VertexFormat::Float16x4 => wgpu::VertexFormat::Float16x4,
    }
}
