use super::{Renderer, Result};
use crate::graphics::{
    GpuOcclusionCount, GpuPredicate, GpuStreamOutputStatistics, RenderError,
    StreamOutputStatistics, modern::BufferMemory,
};

const RUNS: u32 = 4096;
const QUERY_SIZE: u64 = 8;
const PREDICATE_SIZE: u64 = 4;
type QueryReadback<const N: usize> = Box<dyn FnOnce(Result<[u8; N]>) + Send>;

#[derive(Default)]
pub(super) struct State {
    storage: Option<Storage>,
    runs: Vec<Vec<(u64, wgpu::Buffer)>>,
}

struct Storage {
    queries: wgpu::QuerySet,
    words: wgpu::Buffer,
    stride: u64,
    reduce: wgpu::ComputePipeline,
}

impl Storage {
    fn new(device: &wgpu::Device, limits: &wgpu::Limits) -> Self {
        let stride = wgpu::QUERY_RESOLVE_BUFFER_ALIGNMENT
            .max(u64::from(limits.min_storage_buffer_offset_alignment));
        let queries = device.create_query_set(&wgpu::QuerySetDescriptor {
            label: Some("Direct3D occlusion predicates"),
            ty: wgpu::QueryType::Occlusion,
            count: RUNS,
        });
        let words = buffer(
            device,
            wgpu::BufferUsages::QUERY_RESOLVE | wgpu::BufferUsages::STORAGE,
            u64::from(RUNS) * stride,
        );
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("Direct3D predicate reduction"),
            source: wgpu::ShaderSource::Wgsl(
                "
                @group(0) @binding(0) var<storage, read> samples: vec2u;
                @group(0) @binding(1) var<storage, read_write> predicate_result: atomic<u32>;

                @compute @workgroup_size(1) fn reduce() {
                    atomicOr(&predicate_result, u32(any(samples != vec2u(0))));
                }
                "
                .into(),
            ),
        });
        let reduce = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("Direct3D predicate reduction"),
            layout: None,
            module: &module,
            entry_point: Some("reduce"),
            compilation_options: Default::default(),
            cache: None,
        });
        Self {
            queries,
            words,
            stride,
            reduce,
        }
    }
}

impl State {
    pub(super) fn full(&self) -> bool {
        self.runs.len() == RUNS as usize
    }

    pub(super) fn query_set(&self) -> Option<&wgpu::QuerySet> {
        self.storage
            .as_ref()
            .filter(|_| !self.runs.is_empty())
            .map(|storage| &storage.queries)
    }

    pub(super) fn resolve(&mut self, device: &wgpu::Device, encoder: &mut wgpu::CommandEncoder) {
        if self.runs.is_empty() {
            return;
        }
        let storage = self.storage.as_ref().unwrap();
        for (i, _) in self.runs.iter().enumerate() {
            let i = i as u32;
            encoder.resolve_query_set(
                &storage.queries,
                i..i + 1,
                &storage.words,
                u64::from(i) * storage.stride,
            );
        }
        let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("Direct3D predicate reduction"),
            ..Default::default()
        });
        pass.set_pipeline(&storage.reduce);
        let layout = storage.reduce.get_bind_group_layout(0);
        for (i, run) in self.runs.drain(..).enumerate() {
            for (_, result) in run {
                let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("Direct3D predicate scope"),
                    layout: &layout,
                    entries: &[
                        wgpu::BindGroupEntry {
                            binding: 0,
                            resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                                buffer: &storage.words,
                                offset: i as u64 * storage.stride,
                                size: Some(wgpu::BufferSize::new(QUERY_SIZE).unwrap()),
                            }),
                        },
                        wgpu::BindGroupEntry {
                            binding: 1,
                            resource: result.as_entire_binding(),
                        },
                    ],
                });
                pass.set_bind_group(0, &group, &[]);
                pass.dispatch_workgroups(1, 1, 1);
            }
        }
    }
}

impl Renderer {
    pub(super) fn record_occlusion(&mut self, scopes: &[BufferMemory]) -> Result<Option<u32>> {
        if scopes.is_empty() {
            return Ok(None);
        }
        let state = &mut self.modern.occlusion;
        if let Some(previous) = self
            .modern
            .commands
            .last()
            .and_then(|cmd| cmd.occlusion_run)
        {
            let run = &state.runs[previous as usize];
            if run.len() == scopes.len()
                && run
                    .iter()
                    .zip(scopes)
                    .all(|((id, _), scope)| *id == scope.id())
            {
                return Ok(Some(previous));
            }
        }
        state
            .runs
            .try_reserve(1)
            .map_err(|_| RenderError::OutOfMemory)?;
        let mut run = Vec::new();
        run.try_reserve(scopes.len())
            .map_err(|_| RenderError::OutOfMemory)?;
        for scope in scopes {
            if u64::from(scope.size()) != PREDICATE_SIZE {
                return Err(RenderError::InvalidCall);
            }
            run.push((scope.id(), self.realize_buffer_memory(scope)?));
        }
        let state = &mut self.modern.occlusion;
        state
            .storage
            .get_or_insert_with(|| Storage::new(&self.device, &self.limits));
        let index = state.runs.len() as u32;
        debug_assert!(index < RUNS);
        state.runs.push(run);
        for scope in scopes {
            if scope.cpu_contents().is_some() {
                self.mark_buffer_memory_written(scope);
            }
        }
        Ok(Some(index))
    }

    pub(in crate::webgpu) fn read_occlusion(
        &mut self,
        scope: &BufferMemory,
    ) -> Result<GpuPredicate> {
        let marker = GpuPredicate::default();
        let map = self.prepare_query_map(scope)?;
        self.queue
            .on_submitted_work_done(marker.defer(move |finish| {
                map(Box::new(move |result| {
                    finish(result.map(|bytes| u32::from_le_bytes(bytes) != 0));
                }));
            }));
        Ok(marker)
    }

    pub(in crate::webgpu) fn read_counted_occlusion(
        &mut self,
        scope: &BufferMemory,
    ) -> Result<GpuOcclusionCount> {
        let marker = GpuOcclusionCount::default();
        let map = self.prepare_query_map(scope)?;
        self.queue
            .on_submitted_work_done(marker.defer(move |finish| {
                map(Box::new(move |result| {
                    finish(result.map(u64::from_le_bytes))
                }));
            }));
        Ok(marker)
    }

    pub(in crate::webgpu) fn read_stream_output_statistics(
        &mut self,
        scope: &BufferMemory,
    ) -> Result<GpuStreamOutputStatistics> {
        let marker = GpuStreamOutputStatistics::default();
        let map = self.prepare_query_map::<16>(scope)?;
        self.queue
            .on_submitted_work_done(marker.defer(move |finish| {
                map(Box::new(move |result| {
                    finish(result.map(|bytes| StreamOutputStatistics {
                        primitives_written: u64::from_le_bytes(bytes[..8].try_into().unwrap()),
                        primitives_storage_needed: u64::from_le_bytes(
                            bytes[8..].try_into().unwrap(),
                        ),
                    }));
                }));
            }));
        Ok(marker)
    }

    pub(in crate::webgpu) fn read_pipeline_statistics(
        &mut self,
        scope: &BufferMemory,
    ) -> Result<crate::graphics::GpuPipelineStatistics> {
        use crate::graphics::{GpuPipelineStatistics, PipelineStatistics};
        let marker = GpuPipelineStatistics::default();
        let map = self.prepare_query_map::<{ PipelineStatistics::SIZE }>(scope)?;
        self.queue
            .on_submitted_work_done(marker.defer(move |finish| {
                map(Box::new(move |result| {
                    finish(result.map(|bytes| {
                        let words = bytes.as_chunks::<8>().0;
                        PipelineStatistics::from_counters(std::array::from_fn(|i| {
                            u64::from_le_bytes(words[i])
                        }))
                    }));
                }));
            }));
        Ok(marker)
    }

    fn prepare_query_map<const N: usize>(
        &mut self,
        scope: &BufferMemory,
    ) -> Result<impl FnOnce(QueryReadback<N>) + use<N>> {
        let size = N as u64;
        if u64::from(scope.size()) != size {
            return Err(RenderError::InvalidCall);
        }
        self.live()?;
        self.flush()?;
        let result = self.realize_buffer_memory(scope)?;
        let device = self.device.clone();
        let queue = self.queue.clone();
        Ok(move |complete: QueryReadback<N>| {
            let staging = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("Direct3D query readback"),
                size,
                usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                mapped_at_creation: false,
            });
            let mut encoder = device.create_command_encoder(&Default::default());
            encoder.copy_buffer_to_buffer(&result, 0, &staging, 0, size);
            queue.submit([encoder.finish()]);
            let data = staging.clone();
            staging
                .slice(..)
                .map_async(wgpu::MapMode::Read, move |status| {
                    let value = status.map_err(|_| RenderError::DeviceLost).and_then(|()| {
                        let bytes = data
                            .slice(..)
                            .get_mapped_range()
                            .map_err(|_| RenderError::DeviceLost)?;
                        let mut value = [0; N];
                        value.copy_from_slice(&bytes);
                        Ok(value)
                    });
                    if value.is_ok() {
                        data.unmap();
                    }
                    complete(value);
                });
        })
    }
}

fn buffer(device: &wgpu::Device, usage: wgpu::BufferUsages, size: u64) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("Direct3D predicate"),
        size,
        usage,
        mapped_at_creation: false,
    })
}
