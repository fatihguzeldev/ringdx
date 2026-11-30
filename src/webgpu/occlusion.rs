use std::num::NonZeroU64;

use crate::graphics::Occlusion;

use super::{GpuImage, begin_mapping};

pub(super) const COUNT_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::R16Float;
const BATCH_DRAWS: u64 = 256;
const GROUP_SIZE: u32 = 8;

#[derive(Default)]
pub(super) struct OcclusionRenderer {
    compute: [Option<(wgpu::ComputePipeline, wgpu::BindGroupLayout)>; 2],
    scratch: Option<([u32; 2], u32, GpuImage)>,
}

impl OcclusionRenderer {
    pub(super) fn draw(
        &mut self,
        device: &wgpu::Device,
        batch: &mut OcclusionBatch,
        extent: [u32; 2],
        samples: u32,
        tokens: Vec<Occlusion>,
    ) -> OcclusionDraw {
        let (pipeline, layout) = self.compute[usize::from(samples > 1)].get_or_insert_with(|| {
            let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("ringdx occlusion reduction"),
                source: wgpu::ShaderSource::Wgsl(include_str!("occlusion.wgsl").into()),
            });
            let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some("ringdx occlusion reduction"),
                layout: None,
                module: &shader,
                entry_point: Some(if samples > 1 {
                    "reduce_multisamples"
                } else {
                    "reduce_samples"
                }),
                compilation_options: Default::default(),
                cache: None,
            });
            let layout = pipeline.get_bind_group_layout(0);
            (pipeline, layout)
        });
        if self
            .scratch
            .as_ref()
            .is_none_or(|(size, count, _)| *size != extent || *count != samples)
        {
            let [width, height] = extent;
            self.scratch = Some((
                extent,
                samples,
                GpuImage::with_samples(
                    device,
                    wgpu::Extent3d {
                        width,
                        height,
                        depth_or_array_layers: 1,
                    },
                    COUNT_FORMAT,
                    samples,
                    wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
                    "ringdx passing samples",
                ),
            ));
        }
        let view = self.scratch.as_ref().unwrap().2.view.clone();
        let offset = batch.members.len() as u64 * batch.stride;
        batch.members.push(tokens);
        let bindings = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("ringdx occlusion result range"),
            layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: if samples > 1 { 2 } else { 0 },
                    resource: wgpu::BindingResource::TextureView(&view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                        buffer: &batch.counts,
                        offset,
                        size: NonZeroU64::new(4),
                    }),
                },
            ],
        });
        OcclusionDraw {
            view,
            pipeline: pipeline.clone(),
            bindings,
            extent,
        }
    }
}

pub(super) struct OcclusionDraw {
    view: wgpu::TextureView,
    pipeline: wgpu::ComputePipeline,
    bindings: wgpu::BindGroup,
    extent: [u32; 2],
}

impl OcclusionDraw {
    pub(super) fn view(&self) -> &wgpu::TextureView {
        &self.view
    }

    pub(super) fn reduce(&self, encoder: &mut wgpu::CommandEncoder) {
        let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("ringdx reduce passing samples"),
            timestamp_writes: None,
        });
        let [width, height] = self.extent;
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, &self.bindings, &[]);
        pass.dispatch_workgroups(width.div_ceil(GROUP_SIZE), height.div_ceil(GROUP_SIZE), 1);
    }
}

pub(super) struct OcclusionBatch {
    counts: wgpu::Buffer,
    members: Vec<Vec<Occlusion>>,
    stride: u64,
}

impl OcclusionBatch {
    pub(super) fn new(device: &wgpu::Device) -> Self {
        let stride = u64::from(device.limits().min_storage_buffer_offset_alignment).max(4);
        Self {
            counts: device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("ringdx occlusion counts"),
                size: stride * BATCH_DRAWS,
                usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
                mapped_at_creation: false,
            }),
            members: Vec::new(),
            stride,
        }
    }

    pub(super) fn full(&self) -> bool {
        self.members.len() == BATCH_DRAWS as usize
    }

    pub(super) fn encode(
        self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
    ) -> OcclusionReadback {
        let size = self.members.len() as u64 * self.stride;
        let mapped = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("ringdx occlusion results"),
            size,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        encoder.copy_buffer_to_buffer(&self.counts, 0, &mapped, 0, size);
        OcclusionReadback {
            mapped,
            members: self.members,
            stride: self.stride as usize,
        }
    }
}

pub(super) struct OcclusionReadback {
    mapped: wgpu::Buffer,
    members: Vec<Vec<Occlusion>>,
    stride: usize,
}

impl OcclusionReadback {
    pub(super) fn publish(self) {
        let pending = begin_mapping(&self.mapped);
        wasm_bindgen_futures::spawn_local(async move {
            if pending.await.is_ok() {
                let valid = match self.mapped.slice(..).get_mapped_range() {
                    Ok(view) if view.len() == self.members.len() * self.stride => {
                        for (bytes, tokens) in view.chunks_exact(self.stride).zip(&self.members) {
                            let value = u32::from_le_bytes(bytes[..4].try_into().unwrap());
                            for token in tokens {
                                token.complete_sample(Some(u64::from(value)));
                            }
                        }
                        true
                    }
                    _ => false,
                };
                self.mapped.unmap();
                if valid {
                    return;
                }
            }
            for tokens in self.members {
                for token in tokens {
                    token.complete_sample(None);
                }
            }
        });
    }
}
