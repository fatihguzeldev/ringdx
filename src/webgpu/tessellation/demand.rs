use super::{MAX_INDICES, MAX_POINTS, Renderer, Result, bind, encode, kernel};
use crate::graphics::{RenderError, modern::DemandExpansion};
use std::rc::{Rc, Weak};

// The draw consumes the header and corners. Mesh points are temporary workspace
// for the generation of the corners and share the same GPU allocation.
const TEMPLATE_BYTES: u64 = (1 + MAX_INDICES as u64 + MAX_POINTS as u64) * 16;

#[derive(Default)]
pub(super) struct Cache {
    recent: [Option<(Weak<str>, wgpu::Buffer)>; 4],
}

impl Renderer {
    pub(in crate::webgpu) fn demand_mesh(
        &mut self,
        expansion: &DemandExpansion,
    ) -> Result<wgpu::Buffer> {
        let source = expansion
            .mesh_source
            .as_ref()
            .ok_or(RenderError::InvalidCall)?;
        let recent = &mut self.tessellation.demand_meshes.recent;
        if let Some((_, mesh)) = recent.iter().flatten().find(|(owner, _)| {
            owner
                .upgrade()
                .is_some_and(|owner| Rc::ptr_eq(&owner, source))
        }) {
            return Ok(mesh.clone());
        }
        if TEMPLATE_BYTES
            > self
                .limits
                .max_buffer_size
                .min(self.limits.max_storage_buffer_binding_size)
        {
            return Err(RenderError::Unsupported);
        }
        let label = "Direct3D invariant tessellation mesh";
        let mesh = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some(label),
            size: TEMPLATE_BYTES,
            usage: wgpu::BufferUsages::STORAGE,
            mapped_at_creation: false,
        });
        let pipeline = kernel(
            &self.device,
            label,
            source,
            "prepare_tessellation_mesh",
            None,
        );
        let group = bind(&self.device, &pipeline.get_bind_group_layout(0), [&mesh]);
        let mut encoder = self.device.create_command_encoder(&Default::default());
        encode(&mut encoder, &pipeline, &group, [1, 1]);
        self.queue.submit([encoder.finish()]);

        recent.rotate_right(1);
        recent[0] = Some((Rc::downgrade(source), mesh.clone()));
        Ok(mesh)
    }
}
