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
        let query = self.device.create_query_set(&wgpu::QuerySetDescriptor {
            label: Some("timestamp marker"),
            ty: wgpu::QueryType::Timestamp,
            count: 1,
        });
        let buffer = |usage| {
            self.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("timestamp result"),
                size: 8,
                usage,
                mapped_at_creation: false,
            })
        };
        let resolved = buffer(wgpu::BufferUsages::QUERY_RESOLVE | wgpu::BufferUsages::COPY_SRC);
        let mapped = buffer(wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST);
        let mut encoder = self.device.create_command_encoder(&Default::default());
        {
            let _pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("timestamp marker"),
                timestamp_writes: Some(wgpu::ComputePassTimestampWrites {
                    query_set: &query,
                    beginning_of_pass_write_index: Some(0),
                    end_of_pass_write_index: None,
                }),
                ..Default::default()
            });
        }
        encoder.resolve_query_set(&query, 0..1, &resolved, 0);
        encoder.copy_buffer_to_buffer(&resolved, 0, &mapped, 0, 8);
        self.queue.submit([encoder.finish()]);
        let marker = crate::graphics::GpuTimestamp::default();
        let completion = marker.clone();
        let data = mapped.clone();
        mapped
            .slice(..)
            .map_async(wgpu::MapMode::Read, move |status| {
                let value = status.map_err(|_| RenderError::DeviceLost).and_then(|()| {
                    let slice = data
                        .slice(..)
                        .get_mapped_range()
                        .map_err(|_| RenderError::DeviceLost)?;
                    Ok(u64::from_le_bytes(slice[..8].try_into().unwrap()))
                });
                if value.is_ok() {
                    data.unmap()
                }
                completion.finish(value)
            });
        Ok(marker)
    }
}
