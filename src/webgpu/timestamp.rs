use super::*;

impl Renderer {
    pub(super) fn timestamp_marker(&mut self) -> Result<crate::graphics::GpuTimestamp> {
        self.live()?;
        if !self
            .device
            .features()
            .contains(wgpu::Features::TIMESTAMP_QUERY)
        {
            return Err(RenderError::Unsupported);
        }
        self.flush()?;
        let query = self.timestamps.get_or_init(|| {
            self.device.create_query_set(&wgpu::QuerySetDescriptor {
                label: Some("timestamp marker"),
                ty: wgpu::QueryType::Timestamp,
                count: 1,
            })
        });
        let resolved = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("timestamp result"),
            size: 8,
            usage: wgpu::BufferUsages::QUERY_RESOLVE | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        let mut encoder = self.device.create_command_encoder(&Default::default());
        {
            let _pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("timestamp marker"),
                timestamp_writes: Some(wgpu::ComputePassTimestampWrites {
                    query_set: query,
                    beginning_of_pass_write_index: Some(0),
                    end_of_pass_write_index: None,
                }),
            });
        }
        encoder.resolve_query_set(query, 0..1, &resolved, 0);
        self.queue.submit([encoder.finish()]);
        let marker = crate::graphics::GpuTimestamp::default();
        let read = self.query_snapshot(resolved, u64::from_le_bytes);
        self.queue.on_submitted_work_done(marker.defer(read));
        Ok(marker)
    }
}
