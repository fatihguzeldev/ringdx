use super::{Draw, Renderer, Result};
use crate::{
    graphics::{AddressMode, Image, RenderError, SamplerState, programmable::Samples},
    shaders::SamplerDimension,
    webgpu::image::{self, COLOR},
};
use std::collections::HashMap;
use wgpu::util::DeviceExt;

#[derive(Hash, Eq, PartialEq)]
struct SampleKey {
    dimension: wgpu::TextureViewDimension,
    images: Vec<(u64, u64)>,
    layers: u32,
    srgb: bool,
}
#[derive(Clone, Copy, Hash, Eq, PartialEq)]
struct SamplerKey {
    filter: SamplerState,
    w: AddressMode,
    mips: bool,
    anisotropy: u8,
    first: u8,
}
type BoundSamples = Vec<(wgpu::TextureView, wgpu::Sampler)>;
#[derive(Default)]
pub(super) struct Textures {
    views: HashMap<SampleKey, (wgpu::TextureView, u64)>,
    samplers: HashMap<SamplerKey, wgpu::Sampler>,
    last: Option<(
        wgpu::BindGroupLayout,
        BoundSamples,
        Vec<[u32; 8]>,
        wgpu::BindGroup,
    )>,
}
impl Textures {
    pub fn prune(&mut self, resident: impl Fn(&u64) -> bool) {
        self.views
            .retain(|key, _| key.images.iter().all(|(id, _)| resident(id)));
        self.last = None;
    }
}
impl Renderer {
    pub(super) fn shader_textures(
        &mut self,
        draw: &Draw,
        layout: &wgpu::BindGroupLayout,
    ) -> Result<wgpu::BindGroup> {
        let mut resources = Vec::with_capacity(draw.textures.len());
        let mut settings = Vec::with_capacity(draw.textures.len());
        for (slot, samples) in draw.shader.textures().iter().zip(draw.textures) {
            let mut s = samples.sampler;
            let o = samples.options;
            if !o.lod_bias.is_finite() || !(1..=16).contains(&o.max_anisotropy) {
                return Err(RenderError::InvalidCall);
            }
            let hardware_aniso =
                s.linear_min && s.linear_mag && (s.linear_mip || !samples.mipmapped);
            let anisotropy = if hardware_aniso { o.max_anisotropy } else { 1 };
            if slot.dimension == SamplerDimension::Cube && anisotropy < o.max_anisotropy {
                return Err(RenderError::InvalidCall);
            }
            let view = self.shader_view(slot.dimension, samples)?;
            let mut axes = [s.address_u, s.address_v, samples.address_w];
            for (mode, mirror_once) in axes.iter_mut().zip(o.mirror_once) {
                if mirror_once {
                    *mode = AddressMode::Clamp;
                }
            }
            [s.address_u, s.address_v] = [axes[0], axes[1]];
            let key = SamplerKey {
                filter: s,
                w: axes[2],
                mips: samples.mipmapped,
                anisotropy,
                first: o.first_mip.min(31),
            };
            let mode = |i: usize| {
                if o.mirror_once[i] {
                    5
                } else {
                    match axes[i] {
                        AddressMode::Wrap => 1,
                        AddressMode::Mirror => 2,
                        AddressMode::Clamp => 3,
                        AddressMode::Border => 4,
                    }
                }
            };
            let flags = u32::from(s.linear_mag)
                | u32::from(s.linear_min) << 1
                | u32::from(s.linear_mip) << 2
                | u32::from(samples.mipmapped) << 3
                | u32::from(anisotropy < o.max_anisotropy) << 4;
            settings.push([
                mode(0),
                mode(1),
                mode(2),
                flags,
                o.lod_bias.to_bits(),
                u32::from(o.first_mip),
                u32::from_le_bytes(o.border),
                u32::from(o.max_anisotropy),
            ]);

            let sampler = match self.program.textures.samplers.entry(key) {
                std::collections::hash_map::Entry::Occupied(e) => e.get().clone(),
                std::collections::hash_map::Entry::Vacant(e) => {
                    e.insert(sampler(&self.device, key)).clone()
                }
            };
            resources.push((view, sampler));
        }
        let tex = &mut self.program.textures;
        if let Some((prev, bound, last_settings, group)) = &tex.last
            && prev == layout
            && bound == &resources
            && last_settings == &settings
        {
            return Ok(group.clone());
        }
        let mut entries = Vec::with_capacity(2 * resources.len());
        for (slot, (t, s)) in draw.shader.textures().iter().zip(&resources) {
            entries.push(wgpu::BindGroupEntry {
                binding: slot.binding,
                resource: wgpu::BindingResource::TextureView(t),
            });
            entries.push(wgpu::BindGroupEntry {
                binding: slot.binding + 1,
                resource: wgpu::BindingResource::Sampler(s),
            });
        }
        let controls;
        if !settings.is_empty() {
            controls = self
                .device
                .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some("texture addressing and LOD"),
                    contents: bytemuck::cast_slice(&settings),
                    usage: wgpu::BufferUsages::UNIFORM,
                });
            entries.push(wgpu::BindGroupEntry {
                binding: 40,
                resource: controls.as_entire_binding(),
            });
        }
        let group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Direct3D sampled textures"),
            layout,
            entries: &entries,
        });
        tex.last = Some((layout.clone(), resources, settings, group.clone()));
        Ok(group)
    }
    fn shader_view(
        &mut self,
        dimension: SamplerDimension,
        samples: &Samples,
    ) -> Result<wgpu::TextureView> {
        let head = samples.images.first().ok_or(RenderError::InvalidCall)?;
        if samples.images.iter().any(Image::leased) {
            return Err(RenderError::WouldBlock);
        }
        let depth = samples.layers;
        let (native, view_dimension) = match dimension {
            SamplerDimension::D2 if depth == 1 => {
                (wgpu::TextureDimension::D2, wgpu::TextureViewDimension::D2)
            }
            SamplerDimension::Cube if depth == 6 && head.width() == head.height() => {
                (wgpu::TextureDimension::D2, wgpu::TextureViewDimension::Cube)
            }
            SamplerDimension::Volume
                if depth > 0
                    && depth.max(head.width()).max(head.height())
                        <= self.limits.max_texture_dimension_3d =>
            {
                (wgpu::TextureDimension::D3, wgpu::TextureViewDimension::D3)
            }
            _ => return Err(RenderError::InvalidCall),
        };
        let standalone = dimension == SamplerDimension::D2 && samples.images.len() == 1;
        if standalone && !samples.srgb {
            return Ok(self.gpu(head)?.view);
        }
        let key = SampleKey {
            dimension: view_dimension,
            images: samples
                .images
                .iter()
                .map(|i| (i.id(), i.revision()))
                .collect(),
            layers: depth,
            srgb: samples.srgb,
        };
        if let Some((view, _)) = self.program.textures.views.get(&key) {
            return Ok(view.clone());
        }
        let format = if samples.srgb {
            COLOR.add_srgb_suffix()
        } else {
            COLOR
        };
        let view = if standalone {
            let gpu = self.gpu(head)?;
            if samples.srgb {
                gpu.texture.create_view(&wgpu::TextureViewDescriptor {
                    format: Some(format),
                    ..Default::default()
                })
            } else {
                gpu.view
            }
        } else {
            let max_dim =
                head.width()
                    .max(head.height())
                    .max(if native == wgpu::TextureDimension::D3 {
                        depth
                    } else {
                        1
                    });
            let max_mips = u32::BITS - max_dim.leading_zeros();
            let mut levels = 0;
            let mut planes = Vec::with_capacity(samples.images.len());
            while planes.len() < samples.images.len() {
                if levels >= max_mips {
                    return Err(RenderError::InvalidCall);
                }
                let layers = if native == wgpu::TextureDimension::D3 {
                    (depth >> levels).max(1)
                } else {
                    depth
                };
                let extent = image::extent(
                    (head.width() >> levels).max(1),
                    (head.height() >> levels).max(1),
                );
                for z in 0..layers {
                    let plane = samples
                        .images
                        .get(planes.len())
                        .ok_or(RenderError::InvalidCall)?;
                    if plane.width() != extent.width
                        || plane.height() != extent.height
                        || plane.format() != head.format()
                    {
                        return Err(RenderError::InvalidCall);
                    }
                    planes.push((self.gpu(plane)?, levels, z, extent));
                }
                levels += 1;
            }
            // A source subresource may be the output of an earlier queued pass.
            self.flush()?;
            let texture = self.device.create_texture(&wgpu::TextureDescriptor {
                label: Some("Direct3D sampled subresources"),
                size: wgpu::Extent3d {
                    width: head.width(),
                    height: head.height(),
                    depth_or_array_layers: depth,
                },
                mip_level_count: levels,
                sample_count: 1,
                dimension: native,
                format: COLOR,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[COLOR.add_srgb_suffix()],
            });
            let mut encoder = self.device.create_command_encoder(&Default::default());
            for (gpu, mip, layer, extent) in planes {
                let mut to = texture.as_image_copy();
                to.mip_level = mip;
                to.origin.z = layer;
                encoder.copy_texture_to_texture(gpu.texture.as_image_copy(), to, extent);
            }
            self.queue.submit([encoder.finish()]);
            texture.create_view(&wgpu::TextureViewDescriptor {
                format: Some(format),
                dimension: Some(view_dimension),
                ..Default::default()
            })
        };
        let cache = &mut self.program.textures.views;
        let bytes = if standalone {
            0
        } else {
            samples
                .images
                .iter()
                .map(|i| u64::from(i.width()) * u64::from(i.height()) * 4)
                .sum()
        };
        const CACHE_BYTES: u64 = 64 * 1024 * 1024;
        if bytes <= CACHE_BYTES {
            if cache.len() >= 64
                || bytes + cache.values().map(|(_, bytes)| bytes).sum::<u64>() > CACHE_BYTES
            {
                cache.clear();
            }
            cache.insert(key, (view.clone(), bytes));
        }
        Ok(view)
    }
}
fn sampler(device: &wgpu::Device, key: SamplerKey) -> wgpu::Sampler {
    let SamplerKey {
        filter: s,
        w,
        mips,
        anisotropy,
        first,
    } = key;
    let address = |v| match v {
        AddressMode::Wrap => wgpu::AddressMode::Repeat,
        AddressMode::Mirror => wgpu::AddressMode::MirrorRepeat,
        AddressMode::Clamp | AddressMode::Border => wgpu::AddressMode::ClampToEdge,
    };
    let filter = |linear| {
        if linear {
            wgpu::FilterMode::Linear
        } else {
            wgpu::FilterMode::Nearest
        }
    };
    device.create_sampler(&wgpu::SamplerDescriptor {
        label: Some("Direct3D programmable sampler"),
        address_mode_u: address(s.address_u),
        address_mode_v: address(s.address_v),
        address_mode_w: address(w),
        mag_filter: filter(s.linear_mag),
        min_filter: filter(s.linear_min),
        anisotropy_clamp: u16::from(anisotropy),
        mipmap_filter: if s.linear_mip || anisotropy > 1 {
            wgpu::MipmapFilterMode::Linear
        } else {
            wgpu::MipmapFilterMode::Nearest
        },
        lod_min_clamp: f32::from(first),
        lod_max_clamp: if mips { 32. } else { f32::from(first) },
        ..Default::default()
    })
}
