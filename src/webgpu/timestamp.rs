use super::begin_mapping;
use crate::graphics::Timestamp;

const CAPACITY: u32 = 256;

pub(super) fn marker_pipeline(device: &wgpu::Device) -> wgpu::ComputePipeline {
    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("ringdx timestamp marker"),
        source: wgpu::ShaderSource::Wgsl("@compute @workgroup_size(1) fn mark() {}".into()),
    });
    device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
        label: Some("ringdx timestamp marker"),
        layout: None,
        module: &shader,
        entry_point: Some("mark"),
        compilation_options: Default::default(),
        cache: None,
    })
}

pub(super) struct TimestampBatch {
    set: wgpu::QuerySet,
    pending: Vec<Timestamp>,
}

impl TimestampBatch {
    pub(super) fn new(device: &wgpu::Device) -> Self {
        Self {
            set: device.create_query_set(&wgpu::QuerySetDescriptor {
                label: Some("ringdx GPU timestamps"),
                ty: wgpu::QueryType::Timestamp,
                count: CAPACITY,
            }),
            pending: Vec::new(),
        }
    }

    pub(super) fn full(&self) -> bool {
        self.pending.len() == CAPACITY as usize
    }

    pub(super) fn record(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        pipeline: &wgpu::ComputePipeline,
        timestamp: Timestamp,
    ) {
        // Core timestamp-query permits pass-boundary writes without the native-only encoder feature.
        let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("ringdx timestamp marker"),
            timestamp_writes: Some(wgpu::ComputePassTimestampWrites {
                query_set: &self.set,
                beginning_of_pass_write_index: None,
                end_of_pass_write_index: Some(self.pending.len() as u32),
            }),
        });
        // Drivers may elide an empty pass, leaving its resolved timestamp at zero.
        pass.set_pipeline(pipeline);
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
        let resolved = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("ringdx resolved timestamps"),
            size,
            usage: wgpu::BufferUsages::QUERY_RESOLVE | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        let mapped = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("ringdx timestamp results"),
            size,
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        encoder.resolve_query_set(&self.set, 0..count, &resolved, 0);
        encoder.copy_buffer_to_buffer(&resolved, 0, &mapped, 0, size);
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
                    return;
                }
                self.mapped.unmap();
            }
            for slot in &self.pending {
                slot.complete(None);
            }
        });
    }
}
