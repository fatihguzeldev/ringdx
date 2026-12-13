//! Keep immutable 3D tables separate from the variable-length parameter
//! buffer. A cached view lives only as long as its table or queued GPU work.
use super::*;
use crate::graphics::overlay::{ColorLut, Filter};
use std::rc::{Rc, Weak};

#[derive(Default)]
pub(super) struct Tables {
    empty: Option<wgpu::TextureView>,
    views: HashMap<usize, (Weak<ColorLut>, wgpu::TextureView)>,
}

impl Tables {
    pub(super) fn collect(&mut self) {
        self.views.retain(|_, (owner, _)| owner.strong_count() != 0);
    }
}

fn texture(device: &wgpu::Device, [width, height, depth]: [u32; 3]) -> wgpu::TextureView {
    device
        .create_texture(&wgpu::TextureDescriptor {
            label: Some("RGB lookup table"),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: depth,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D3,
            // Preserve normalized f32 words exactly. Integer loads need neither
            // optional float filtering nor an automatically inferred sampler.
            format: wgpu::TextureFormat::Rgba32Uint,
            usage: wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        })
        .create_view(&Default::default())
}

impl Renderer {
    pub(super) fn lookup_view(&mut self, stages: &[Filter]) -> Result<wgpu::TextureView> {
        let mut tables = stages.iter().filter_map(|f| match f {
            Filter::LookupTable3D { table, .. } => Some(table),
            _ => None,
        });
        let cache = &mut self.overlay.tables;
        let Some(table) = tables.next() else {
            return Ok(cache
                .empty
                .get_or_insert_with(|| texture(&self.device, [1; 3]))
                .clone());
        };
        if tables.next().is_some() {
            return Err(RenderError::InvalidCall);
        }
        let key = Rc::as_ptr(table) as usize;
        if let Some((_, view)) = cache.views.get(&key) {
            return Ok(view.clone());
        }
        let extent = table.extents();
        if extent
            .iter()
            .any(|&n| n > self.limits.max_texture_dimension_3d)
        {
            return Err(RenderError::Unsupported);
        }
        let view = texture(&self.device, extent);
        let bytes = bytemuck::cast_slice(table.pixels());
        self.queue.write_texture(
            view.texture().as_image_copy(),
            bytes,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(extent[0] * 16),
                rows_per_image: Some(extent[1]),
            },
            view.texture().size(),
        );
        self.stats.texture_uploads += 1;
        self.stats.texture_bytes_uploaded += bytes.len() as u64;
        cache
            .views
            .insert(key, (Rc::downgrade(table), view.clone()));
        Ok(view)
    }
}
