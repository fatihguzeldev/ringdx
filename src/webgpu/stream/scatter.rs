use super::{Mirror, PatchLayout, UploadContext};

#[derive(Default)]
pub(super) struct Scatter {
    bytes: Vec<u8>,
    buffers: Option<(wgpu::Buffer, wgpu::BindGroup)>,
}

impl Scatter {
    pub(super) fn invalidate_destination(&mut self) {
        self.buffers = None;
    }

    pub(super) fn encode(
        &mut self,
        mirror: &Mirror,
        layout: PatchLayout,
        dest: &wgpu::Buffer,
        upload: &mut UploadContext<'_>,
    ) -> bool {
        let size = layout.bytes;
        if self
            .bytes
            .try_reserve(size.saturating_sub(self.bytes.len()))
            .is_err()
        {
            return false;
        }
        mirror.pack_patches(layout, &mut self.bytes);
        let pipeline = upload.pipeline.get_or_init(|| make_pipeline(upload.device));
        if self
            .buffers
            .as_ref()
            .is_none_or(|(buffer, _)| buffer.size() < size as u64)
        {
            let source = upload.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("geometry patches"),
                size: (size as u64)
                    .next_power_of_two()
                    .min(upload.limits.max_storage_buffer_binding_size),
                usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::STORAGE,
                mapped_at_creation: false,
            });
            let group = upload.device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("geometry patch buffers"),
                layout: &pipeline.get_bind_group_layout(0),
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: source.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: dest.as_entire_binding(),
                    },
                ],
            });
            self.buffers = Some((source, group));
        }
        let (source, bindings) = self.buffers.as_ref().unwrap();
        upload.queue.write_buffer(source, 0, &self.bytes);
        let mut pass = upload
            .encoder
            .begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("apply geometry patches"),
                ..Default::default()
            });
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, bindings, &[]);
        pass.dispatch_workgroups(layout.workgroups, 1, 1);
        true
    }
}

fn make_pipeline(device: &wgpu::Device) -> wgpu::ComputePipeline {
    let shader = device.create_shader_module(wgpu::include_wgsl!("scatter.wgsl"));
    device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
        label: Some("apply geometry patches"),
        layout: None,
        module: &shader,
        entry_point: Some("scatter"),
        compilation_options: Default::default(),
        cache: None,
    })
}
