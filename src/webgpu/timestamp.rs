use super::*;

pub(super) struct State {
    query: wgpu::QuerySet,
    pipeline: wgpu::ComputePipeline,
    group: wgpu::BindGroup,
}

impl State {
    fn new(device: &wgpu::Device) -> Self {
        let label = Some("Direct3D GPU timestamp marker");
        let query = device.create_query_set(&wgpu::QuerySetDescriptor {
            label,
            ty: wgpu::QueryType::Timestamp,
            count: 1,
        });
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label,
            source: wgpu::ShaderSource::Wgsl(
                "
                @group(0) @binding(0) var<storage, read_write> sequence: u32;
                @compute @workgroup_size(1) fn marker() { sequence += 1u; }
            "
                .into(),
            ),
        });
        let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label,
            layout: None,
            module: &shader,
            entry_point: Some("marker"),
            compilation_options: Default::default(),
            cache: None,
        });
        let sequence = device.create_buffer(&wgpu::BufferDescriptor {
            label,
            size: 4,
            usage: wgpu::BufferUsages::STORAGE,
            mapped_at_creation: false,
        });
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label,
            layout: &pipeline.get_bind_group_layout(0),
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: sequence.as_entire_binding(),
            }],
        });
        Self {
            query,
            pipeline,
            group,
        }
    }
}

impl Renderer {
    pub(super) fn resolve_timestamp(&mut self) -> Result<wgpu::Buffer> {
        self.live()?;
        if !self
            .device
            .features()
            .contains(wgpu::Features::TIMESTAMP_QUERY)
        {
            return Err(RenderError::Unsupported);
        }
        self.flush()?;
        let marker_state = self.timestamps.get_or_init(|| State::new(&self.device));
        let resolved = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("timestamp result"),
            size: 8,
            usage: wgpu::BufferUsages::QUERY_RESOLVE | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        let mut encoder = self.device.create_command_encoder(&Default::default());
        {
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("timestamp marker"),
                timestamp_writes: Some(wgpu::ComputePassTimestampWrites {
                    query_set: &marker_state.query,
                    beginning_of_pass_write_index: Some(0),
                    end_of_pass_write_index: None,
                }),
            });
            // A backend can omit an empty pass and leave the query slot stale.
            pass.set_pipeline(&marker_state.pipeline);
            pass.set_bind_group(0, &marker_state.group, &[]);
            pass.dispatch_workgroups(1, 1, 1);
        }
        encoder.resolve_query_set(&marker_state.query, 0..1, &resolved, 0);
        self.queue.submit([encoder.finish()]);
        Ok(resolved)
    }

    pub(super) fn timestamp_marker(&mut self) -> Result<crate::graphics::GpuTimestamp> {
        let resolved = self.resolve_timestamp()?;
        let marker = crate::graphics::GpuTimestamp::default();
        let read = self.query_snapshot(resolved, u64::from_le_bytes);
        self.queue.on_submitted_work_done(marker.defer(read));
        Ok(marker)
    }
}
