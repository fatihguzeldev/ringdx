use super::{BrowserResult, GpuImage, MipBacking, WebGpu, extent, gpu_error, native_format};
use crate::graphics::Texture;
use crate::shaders::TextureDimension;

impl WebGpu {
    pub(super) fn sampled_image(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        base: &Texture,
        mipmaps: &[Texture],
    ) -> BrowserResult<GpuImage> {
        self.sampled_planes(encoder, base, mipmaps, 1, TextureDimension::D2)
    }

    pub(super) fn sampled_planes(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        base: &Texture,
        planes: &[Texture],
        layers: u32,
        dimension: TextureDimension,
    ) -> BrowserResult<GpuImage> {
        if planes.is_empty() && dimension == TextureDimension::D2 {
            return Ok(self.image(base));
        }
        let desc = base.desc();
        let depth = layers;
        if depth == 0
            || dimension == TextureDimension::Cube && (depth != 6 || desc.width != desc.height)
            || dimension == TextureDimension::D2 && depth != 1
            || desc.format.is_depth()
        {
            return Err(gpu_error("invalid sampling shape"));
        }
        let mut coordinates = Vec::with_capacity(planes.len() + 1);
        let mut textures = std::iter::once(base).chain(planes);
        let maximum_levels = u32::BITS
            - desc
                .width
                .max(desc.height)
                .max(if dimension == TextureDimension::D3 {
                    depth
                } else {
                    1
                })
                .leading_zeros();
        let mut level_count = 0;
        while coordinates.len() <= planes.len() {
            let level = level_count;
            if level >= maximum_levels {
                return Err(gpu_error("too many texture levels"));
            }
            let slices = if dimension == TextureDimension::D3 {
                (depth >> level).max(1)
            } else {
                layers
            };
            for z in 0..slices {
                let plane = textures
                    .next()
                    .ok_or_else(|| gpu_error("missing texture planes"))?;
                let actual = plane.desc();
                if actual.width != (desc.width >> level).max(1)
                    || actual.height != (desc.height >> level).max(1)
                    || actual.format != desc.format
                {
                    return Err(gpu_error("incompatible texture plane"));
                }
                self.image(plane);
                coordinates.push((plane, level, z));
            }
            level_count += 1;
        }

        let create = || {
            let device = &self.device;
            let format = native_format(desc.format);
            let texture = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("ringdx sampled texture"),
                size: wgpu::Extent3d {
                    depth_or_array_layers: depth,
                    ..extent(desc.width, desc.height)
                },
                mip_level_count: level_count,
                sample_count: 1,
                dimension: if dimension == TextureDimension::D3 {
                    wgpu::TextureDimension::D3
                } else {
                    wgpu::TextureDimension::D2
                },
                format,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            });
            let view = texture.create_view(&wgpu::TextureViewDescriptor {
                dimension: Some(match dimension {
                    TextureDimension::D2 => wgpu::TextureViewDimension::D2,
                    TextureDimension::Cube => wgpu::TextureViewDimension::Cube,
                    TextureDimension::D3 => wgpu::TextureViewDimension::D3,
                }),
                ..Default::default()
            });
            MipBacking {
                image: GpuImage {
                    multisampled_color: None,
                    texture,
                    view,
                    format,
                },
                levels: Vec::new(),
            }
        };
        let backing = self.mip_backings.entry(base.id()).or_insert_with(&create);
        if backing.image.texture.mip_level_count() != level_count {
            *backing = create();
        }
        for (index, (plane, level, z)) in coordinates.into_iter().enumerate() {
            let source = &self.backings[&plane.id()];
            let identity = (plane.id(), source.revision);
            if backing.levels.get(index) == Some(&identity) {
                continue;
            }
            encoder.copy_texture_to_texture(
                source.image.texture.as_image_copy(),
                wgpu::TexelCopyTextureInfo {
                    mip_level: level,
                    origin: wgpu::Origin3d { x: 0, y: 0, z },
                    ..backing.image.texture.as_image_copy()
                },
                source.image.texture.size(),
            );
            if let Some(old) = backing.levels.get_mut(index) {
                *old = identity;
            } else {
                backing.levels.push(identity);
            }
        }
        Ok(backing.image.clone())
    }
}
