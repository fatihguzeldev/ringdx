use super::begin_mapping;
use crate::graphics::Timestamp;

const CAPACITY: u32 = 256;

fn marker_pipeline(device: &wgpu::Device) -> (wgpu::ComputePipeline, wgpu::BindGroup) {
    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("ringdx timestamp marker"),
        source: wgpu::ShaderSource::Wgsl("@group(0) @binding(0) var<storage,read_write> serial:atomic<u32>; @compute @workgroup_size(1) fn mark() {atomicAdd(&serial,1u);}".into()),
    });
    let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
        label: Some("ringdx timestamp marker"),
        layout: None,
        module: &shader,
        entry_point: Some("mark"),
        compilation_options: Default::default(),
        cache: None,
    });
    let serial = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("ringdx timestamp ordering"),
        size: 4,
        usage: wgpu::BufferUsages::STORAGE,
        mapped_at_creation: false,
    });
    let binding = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("ringdx timestamp ordering"),
        layout: &pipeline.get_bind_group_layout(0),
        entries: &[wgpu::BindGroupEntry {
            binding: 0,
            resource: serial.as_entire_binding(),
        }],
    });
    (pipeline, binding)
}

#[derive(Clone)]
pub(super) struct TimestampArena {
    set: wgpu::QuerySet,
    resolved: wgpu::Buffer,
    pipeline: wgpu::ComputePipeline,
    binding: wgpu::BindGroup,
}

impl TimestampArena {
    pub(super) fn new(device: &wgpu::Device) -> Self {
        let (pipeline, binding) = marker_pipeline(device);
        Self {
            set: device.create_query_set(&wgpu::QuerySetDescriptor {
                label: Some("ringdx GPU timestamps"),
                ty: wgpu::QueryType::Timestamp,
                count: CAPACITY,
            }),
            resolved: device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("ringdx resolved timestamps"),
                size: u64::from(CAPACITY) * 8,
                usage: wgpu::BufferUsages::QUERY_RESOLVE | wgpu::BufferUsages::COPY_SRC,
                mapped_at_creation: false,
            }),
            pipeline,
            binding,
        }
    }
    pub(super) fn batch(&self) -> TimestampBatch {
        TimestampBatch {
            arena: self.clone(),
            pending: Vec::new(),
        }
    }
}

pub(super) struct TimestampBatch {
    arena: TimestampArena,
    pending: Vec<Timestamp>,
}

impl TimestampBatch {
    pub(super) fn full(&self) -> bool {
        self.pending.len() == CAPACITY as usize
    }

    pub(super) fn record(&mut self, encoder: &mut wgpu::CommandEncoder, timestamp: Timestamp) {
        // Core timestamp-query permits pass-boundary writes without the native-only encoder feature.
        let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("ringdx timestamp marker"),
            timestamp_writes: Some(wgpu::ComputePassTimestampWrites {
                query_set: &self.arena.set,
                beginning_of_pass_write_index: None,
                end_of_pass_write_index: Some(self.pending.len() as u32),
            }),
        });
        // Drivers may elide an empty pass, leaving its resolved timestamp at zero.
        pass.set_pipeline(&self.arena.pipeline);
        pass.set_bind_group(0, &self.arena.binding, &[]);
        pass.dispatch_workgroups(1, 1, 1);
        drop(pass);
        self.pending.push(timestamp);
    }

    pub(super) fn resolve(
        self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
    ) -> TimestampReadback {
        let count = self.pending.len() as u32;
        let size = u64::from(count) * 8;
        let mapped = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("ringdx timestamp results"),
            size,
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        // The queue orders this copy before any later marker reuses a slot, including
        // markers in a subsequent command buffer. Each batch has its own mapped result.
        encoder.resolve_query_set(&self.arena.set, 0..count, &self.arena.resolved, 0);
        encoder.copy_buffer_to_buffer(&self.arena.resolved, 0, &mapped, 0, size);
        TimestampReadback {
            mapped,
            pending: self.pending,
        }
    }
}
pub(super) struct TimestampReadback {
    mapped: wgpu::Buffer,
    pending: Vec<Timestamp>,
}
impl TimestampReadback {
    pub(super) fn publish(self) {
        let mapping = begin_mapping(&self.mapped);
        wasm_bindgen_futures::spawn_local(async move {
            if mapping.await.is_ok() {
                if let Ok(view) = self.mapped.slice(..).get_mapped_range() {
                    for (slot, bytes) in self.pending.iter().zip(view.chunks_exact(8)) {
                        slot.complete(Some(u64::from_le_bytes(
                            bytes.try_into().expect("8-byte timestamp"),
                        )));
                    }
                    drop(view);
                    self.mapped.unmap();
                    self.mapped.destroy();
                    return;
                }
                self.mapped.unmap();
            }
            self.mapped.destroy();
            for slot in &self.pending {
                slot.complete(None);
            }
        });
    }
}
