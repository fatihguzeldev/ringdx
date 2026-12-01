use super::*;
pub(super) struct Storage {
    query: wgpu::QuerySet,
    resolved: wgpu::Buffer,
    spare: Rc<std::cell::RefCell<Option<wgpu::Buffer>>>,
}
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
        let buffer = |usage| {
            self.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("timestamp result"),
                size: 8,
                usage,
                mapped_at_creation: false,
            })
        };
        // Every command buffer resolves and copies this slot before a subsequent marker
        // can overwrite it. Each concurrent CPU readback keeps its own mapping.
        let storage = self.timestamps.get_or_init(|| Storage {
            query: self.device.create_query_set(&wgpu::QuerySetDescriptor {
                label: Some("timestamp marker"),
                ty: wgpu::QueryType::Timestamp,
                count: 1,
            }),
            resolved: buffer(wgpu::BufferUsages::QUERY_RESOLVE | wgpu::BufferUsages::COPY_SRC),
            spare: Default::default(),
        });
        let mapped =
            storage.spare.borrow_mut().take().unwrap_or_else(|| {
                buffer(wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST)
            });
        let spare = Rc::downgrade(&storage.spare);
        let mut encoder = self.device.create_command_encoder(&Default::default());
        {
            let _pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("timestamp marker"),
                timestamp_writes: Some(wgpu::ComputePassTimestampWrites {
                    query_set: &storage.query,
                    beginning_of_pass_write_index: Some(0),
                    end_of_pass_write_index: None,
                }),
            });
        }
        encoder.resolve_query_set(&storage.query, 0..1, &storage.resolved, 0);
        encoder.copy_buffer_to_buffer(&storage.resolved, 0, &mapped, 0, 8);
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
                    data.unmap();
                    if let Some(pool) = spare.upgrade() {
                        // Keep a single idle mapping for subsequent sequential requests.
                        pool.borrow_mut().get_or_insert(data);
                    }
                }
                completion.finish(value)
            });
        Ok(marker)
    }
}
