use super::super::super::{Renderer, Result, compute, image};
use crate::graphics::{RenderError, modern::StorageTexture};
use wgpu::util::DeviceExt;

pub(super) use crate::shaders::dxbc::STORAGE_TEXTURE_ATOMIC_META_BASE as META_BINDING_BASE;

pub(super) struct AtomicPlanes {
    pub(super) data: wgpu::Buffer,
    pub(super) shape: wgpu::Buffer,
    planes: Vec<wgpu::Texture>,
    extent: wgpu::Extent3d,
    pitch: u32,
}

impl AtomicPlanes {
    pub(super) fn new(renderer: &Renderer, view: StorageTexture<'_>) -> Result<Self> {
        let head = &view.images[0];
        let extent = image::extent(head.width(), head.height());
        let pitch = (extent.width * 4).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
        let layers = view.images.len() as u32;
        let size = u64::from(pitch) * u64::from(extent.height) * u64::from(layers);
        if size > renderer.limits.max_buffer_size
            || size > renderer.limits.max_storage_buffer_binding_size
        {
            return Err(RenderError::Unsupported);
        }
        let data = renderer.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Direct3D typed atomic UAV contents"),
            size,
            usage: wgpu::BufferUsages::STORAGE
                | wgpu::BufferUsages::COPY_SRC
                | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let shape = renderer
            .device
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("Direct3D typed atomic UAV bounds and stride"),
                contents: bytemuck::bytes_of(&[extent.width, extent.height, layers, pitch / 4]),
                usage: wgpu::BufferUsages::UNIFORM,
            });
        Ok(Self {
            data,
            shape,
            planes: view
                .images
                .iter()
                .map(|image| renderer.images[&image.id()].gpu.texture.clone())
                .collect(),
            extent,
            pitch,
        })
    }

    pub(super) fn scratch_bytes(&self) -> u64 {
        self.data.size() + self.shape.size()
    }

    pub(super) fn copy(&self, encoder: &mut wgpu::CommandEncoder, copy_in: bool) {
        let plane_bytes = u64::from(self.pitch) * u64::from(self.extent.height);
        for (layer, plane) in self.planes.iter().enumerate() {
            let buffer = wgpu::TexelCopyBufferInfo {
                buffer: &self.data,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: plane_bytes * layer as u64,
                    bytes_per_row: Some(self.pitch),
                    rows_per_image: None,
                },
            };
            if copy_in {
                encoder.copy_texture_to_buffer(plane.as_image_copy(), buffer, self.extent);
            } else {
                encoder.copy_buffer_to_texture(buffer, plane.as_image_copy(), self.extent);
            }
        }
    }

    pub(super) fn layout(slot: u32) -> [wgpu::BindGroupLayoutEntry; 2] {
        [
            compute::buffer_layout(
                slot,
                wgpu::BufferBindingType::Storage { read_only: false },
                4,
            ),
            compute::buffer_layout(
                META_BINDING_BASE + slot,
                wgpu::BufferBindingType::Uniform,
                16,
            ),
        ]
    }
}
