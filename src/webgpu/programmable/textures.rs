use super::{Draw, Renderer, Result};
use crate::{
    graphics::{
        AddressMode, Image, PackedRgbFormat, PixelFormat, RenderError, SamplerState,
        programmable::Samples,
    },
    shaders::SamplerDimension,
    webgpu::image::{self, COLOR},
};
use std::collections::HashMap;
use wgpu::util::DeviceExt;

const CACHE_BYTES: u64 = 64 * 1024 * 1024;

#[derive(Clone, Copy)]
enum DirectUpload {
    Block(crate::webgpu::compressed::Layout),
    PackedRgb(PackedRgbFormat),
    Typed(crate::webgpu::typed::Layout),
}

impl DirectUpload {
    fn format(self) -> wgpu::TextureFormat {
        match self {
            Self::Block(layout) => layout.format(),
            Self::PackedRgb(_) => wgpu::TextureFormat::Rgba8Unorm,
            Self::Typed(layout) => layout.format(),
        }
    }

    fn memory_bytes(self, image: &Image) -> u64 {
        match self {
            Self::Block(layout) => layout.memory_bytes(image),
            Self::PackedRgb(_) => u64::from(image.width()) * u64::from(image.height()) * 4,
            Self::Typed(layout) => layout.memory_bytes(image),
        }
    }

    fn upload(
        self,
        queue: &crate::webgpu::Queue,
        source: &Image,
        target: wgpu::TexelCopyTextureInfo<'_>,
    ) -> Result<u64> {
        match self {
            Self::Block(layout) => layout.upload(queue, source, target),
            Self::PackedRgb(format) => upload_packed_rgb(queue, source, target, format),
            Self::Typed(layout) => layout.upload(queue, source, target),
        }
    }
}

pub(in crate::webgpu) fn upload_packed_rgb(
    queue: &crate::webgpu::Queue,
    source: &Image,
    mut target: wgpu::TexelCopyTextureInfo<'_>,
    format: PackedRgbFormat,
) -> Result<u64> {
    let pitch = source.width() * 4;
    let rows = (4 * 1024 * 1024 / pitch).max(1).min(source.height());
    let mut expanded = Vec::new();
    expanded
        .try_reserve_exact((pitch * rows) as usize)
        .map_err(|_| RenderError::OutOfMemory)?;
    let strides = source.pitch() as usize;
    let block_bytes = source.width().div_ceil(2) as usize * 4;
    source
        .try_read(|bytes| {
            for first in (0..source.height()).step_by(rows as usize) {
                let count = rows.min(source.height() - first);
                expanded.clear();
                for y in first..first + count {
                    let start = y as usize * strides;
                    let pairs = bytes[start..start + block_bytes].chunks_exact(4);
                    let row = pairs
                        .flat_map(|pair| format.rgba_pair(pair.try_into().unwrap()))
                        .take(source.width() as usize);
                    for pixel in row {
                        expanded.extend(pixel);
                    }
                }
                target.origin.y = first;
                queue.write_texture(
                    target,
                    &expanded,
                    wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(pitch),
                        rows_per_image: None,
                    },
                    image::extent(source.width(), count),
                );
            }
        })
        .map_err(|_| RenderError::WouldBlock)?;
    Ok(u64::from(pitch) * u64::from(source.height()))
}

#[derive(Hash, Eq, PartialEq)]
struct SampleKey {
    dimension: wgpu::TextureViewDimension,
    format: PixelFormat,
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
    normalized_uploads: [Option<wgpu::ComputePipeline>; 3],
    last: Option<(
        wgpu::BindGroupLayout,
        BoundSamples,
        Vec<[u32; 8]>,
        wgpu::BindGroup,
    )>,
}
impl Textures {
    pub fn contains(&self, image: &Image) -> bool {
        self.views
            .keys()
            .any(|key| key.images.contains(&(image.id(), image.revision())))
    }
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
        let view = match dimension {
            SamplerDimension::D2 => wgpu::TextureViewDimension::D2,
            SamplerDimension::Cube => wgpu::TextureViewDimension::Cube,
            SamplerDimension::Volume => wgpu::TextureViewDimension::D3,
        };
        self.sampled_planes(view, &samples.images, samples.layers, samples.srgb)
    }

    pub(in crate::webgpu) fn sampled_planes(
        &mut self,
        view_dimension: wgpu::TextureViewDimension,
        images: &[Image],
        depth: u32,
        srgb: bool,
    ) -> Result<wgpu::TextureView> {
        use wgpu::TextureViewDimension as View;
        let head = images.first().ok_or(RenderError::InvalidCall)?;
        if images.iter().any(Image::leased) {
            return Err(RenderError::WouldBlock);
        }
        let cube = head.width() == head.height();
        let layers = self.limits.max_texture_array_layers;
        let native = match view_dimension {
            View::D2 if depth == 1 => wgpu::TextureDimension::D2,
            View::D2Array if (1..=layers).contains(&depth) => wgpu::TextureDimension::D2,
            View::Cube if depth == 6 && cube => wgpu::TextureDimension::D2,
            View::CubeArray if (6..=layers).contains(&depth) && depth.is_multiple_of(6) && cube => {
                wgpu::TextureDimension::D2
            }
            View::D3
                if depth > 0
                    && depth.max(head.width()).max(head.height())
                        <= self.limits.max_texture_dimension_3d =>
            {
                wgpu::TextureDimension::D3
            }
            _ => return Err(RenderError::InvalidCall),
        };
        let features = self.device.features();
        let blocks_on_gpu = super::super::blocks::supported(head.format())
            && images.iter().any(|image| !image.cpu_is_current());
        let upload = match head.format() {
            PixelFormat::Compressed(format) if blocks_on_gpu => Some(DirectUpload::Block(
                crate::webgpu::compressed::Layout::decoded(format),
            )),
            PixelFormat::Compressed(format) => Some(DirectUpload::Block(
                crate::webgpu::compressed::Layout::select(
                    format,
                    features,
                    native,
                    head.width(),
                    head.height(),
                ),
            )),
            PixelFormat::PackedRgb(format) => Some(DirectUpload::PackedRgb(format)),
            PixelFormat::Typed(format) => Some(DirectUpload::Typed(
                crate::webgpu::typed::Layout::select(format, features)
                    .ok_or(RenderError::Unsupported)?,
            )),
            _ if image::format(head)? == COLOR => None,
            _ => return Err(RenderError::Unsupported),
        };
        if view_dimension == View::D2
            && images.len() == 1
            && let Some(DirectUpload::Typed(layout)) = upload
            && self
                .images
                .get(&head.id())
                .is_some_and(|resident| resident.gpu.texture.format() == layout.format())
        {
            return Ok(self.gpu(head)?.view);
        }
        let standalone = view_dimension == View::D2 && images.len() == 1 && upload.is_none();
        if standalone && !srgb {
            return Ok(self.gpu(head)?.view);
        }
        let key = SampleKey {
            dimension: view_dimension,
            format: head.format(),
            images: images.iter().map(|i| (i.id(), i.revision())).collect(),
            layers: depth,
            srgb,
        };
        if let Some((view, _)) = self.program.textures.views.get(&key) {
            return Ok(view.clone());
        }
        let format = upload.map_or_else(
            || if srgb { COLOR.add_srgb_suffix() } else { COLOR },
            DirectUpload::format,
        );
        let bytes = if standalone {
            0
        } else {
            images
                .iter()
                .map(|i| {
                    upload.map_or_else(
                        || u64::from(i.width()) * u64::from(i.height()) * 4,
                        |layout| layout.memory_bytes(i),
                    )
                })
                .sum()
        };
        let view = if view_dimension == View::D2
            && images.len() == 1
            && super::super::blocks::video_packed_source(head).is_some()
        {
            self.decoded_block_plane(head)?
                .create_view(&Default::default())
        } else if standalone {
            let gpu = self.gpu(head)?;
            if srgb { gpu.srgb_view() } else { gpu.view }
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
            let mut planes = Vec::with_capacity(images.len());
            while planes.len() < images.len() {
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
                    let plane = images.get(planes.len()).ok_or(RenderError::InvalidCall)?;
                    if plane.width() != extent.width
                        || plane.height() != extent.height
                        || plane.format() != head.format()
                    {
                        return Err(RenderError::InvalidCall);
                    }
                    planes.push((plane, levels, z, extent));
                }
                levels += 1;
            }
            // A source subresource may be the output of an earlier queued pass.
            if upload.is_none() || images.iter().any(|image| !image.cpu_is_current()) {
                self.flush()?;
            }
            let color_views = [COLOR.add_srgb_suffix()];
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
                format: if upload.is_some() { format } else { COLOR },
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: if upload.is_some() { &[] } else { &color_views },
            });
            self.copy_sample_planes(&texture, planes, bytes <= CACHE_BYTES, upload)?;
            texture.create_view(&wgpu::TextureViewDescriptor {
                format: Some(format),
                dimension: Some(view_dimension),
                ..Default::default()
            })
        };
        let cache = &mut self.program.textures.views;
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
    fn copy_sample_planes(
        &mut self,
        texture: &wgpu::Texture,
        planes: Vec<(&Image, u32, u32, wgpu::Extent3d)>,
        cacheable: bool,
        upload: Option<DirectUpload>,
    ) -> Result<()> {
        let volume = texture.dimension() == wgpu::TextureDimension::D3;
        let mut encoder = None;
        let mut bridge = None;
        for (plane, mip, layer, extent) in planes {
            let mut to = texture.as_image_copy();
            to.mip_level = mip;
            to.origin.z = layer;
            if let Some(upload) = upload
                && plane.cpu_is_current()
            {
                let bytes = upload.upload(&self.queue, plane, to)?;
                self.stats.texture_bytes_uploaded += bytes;
                self.stats.texture_uploads += 1;
                continue;
            }
            // Budgeted or noncacheable subresources keep their independently evictable GPU backing.
            if volume
                && cacheable
                && plane.cpu_is_current()
                && !plane.has_video_budget()
                && self
                    .images
                    .get(&plane.id())
                    .is_none_or(|r| r.revision.get() != plane.revision())
            {
                if !plane.zero_gpu_initialization() {
                    let bytes = image::upload(
                        &self.device,
                        &self.queue,
                        plane,
                        image::UploadTarget::ColorLayer(to),
                        plane.bounds(),
                    )?;
                    self.stats.texture_bytes_uploaded += bytes;
                    self.stats.texture_uploads += 1;
                }
                continue;
            }
            let block_plane;
            let gpu;
            let conversion;
            let enc = encoder
                .get_or_insert_with(|| self.device.create_command_encoder(&Default::default()));
            let input = if super::super::blocks::supported(plane.format()) {
                block_plane = self.decoded_block_plane(plane)?;
                &block_plane
            } else {
                gpu = self.gpu(plane)?;
                if gpu.texture.format() == texture.format() {
                    &gpu.texture
                } else {
                    let Some(DirectUpload::Typed(layout)) = upload else {
                        return Err(RenderError::Unsupported);
                    };
                    let signed = layout
                        .normalized16_signed()
                        .ok_or(RenderError::Unsupported)?;
                    conversion = self.expand_normalized16(enc, &gpu, layout.format(), signed)?;
                    &conversion
                }
            };
            if volume {
                // A 2D-to-3D texture copy can lose nonzero z slices on Metal.
                // Consecutive GPU copies reuse one buffer, sized for the largest remaining mip.
                let block = texture
                    .format()
                    .block_copy_size(None)
                    .ok_or(RenderError::Unsupported)?;
                let pitch =
                    (extent.width * block).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
                let size = u64::from(pitch) * u64::from(extent.height);
                if size > self.limits.max_buffer_size {
                    return Err(RenderError::OutOfMemory);
                }
                let buffer = bridge.get_or_insert_with(|| {
                    self.device.create_buffer(&wgpu::BufferDescriptor {
                        label: Some("volume slice transfer"),
                        size,
                        usage: wgpu::BufferUsages::COPY_SRC | wgpu::BufferUsages::COPY_DST,
                        mapped_at_creation: false,
                    })
                });
                image::copy_layer_via_buffer(enc, input.as_image_copy(), to, buffer, pitch, extent);
            } else {
                enc.copy_texture_to_texture(input.as_image_copy(), to, extent);
            }
        }
        if let Some(encoder) = encoder {
            self.queue.submit([encoder.finish()]);
        }
        Ok(())
    }

    fn expand_normalized16(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        src: &crate::webgpu::GpuImage,
        format: wgpu::TextureFormat,
        signed: bool,
    ) -> Result<wgpu::Texture> {
        use wgpu::TextureFormat as F;
        let (index, components, token) = match format {
            F::R32Float => (0, 1, "r32float"),
            F::Rg32Float => (1, 2, "rg32float"),
            F::Rgba32Float => (2, 4, "rgba32float"),
            _ => return Err(RenderError::Unsupported),
        };
        let expanded = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("D3D11 exact normalized texture view plane"),
            size: src.texture.size(),
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::STORAGE_BINDING | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let view = expanded.create_view(&Default::default());
        let pipeline = self.program.textures.normalized_uploads[index].get_or_insert_with(|| {
            let source = concat!(
                include_str!("../../graphics/normalized_color.wgsl"),
                include_str!("normalized16.wgsl"),
            )
            .replace("EXPANDED_FORMAT", token);
            let shader = self
                .device
                .create_shader_module(wgpu::ShaderModuleDescriptor {
                    label: Some("D3D11 normalized texel expansion"),
                    source: wgpu::ShaderSource::Wgsl(source.into()),
                });
            self.device
                .create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                    label: Some("D3D11 normalized texel expansion"),
                    layout: None,
                    module: &shader,
                    entry_point: Some("normalize"),
                    compilation_options: Default::default(),
                    cache: None,
                })
        });
        let params = self
            .device
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("D3D11 normalized texel lane layout"),
                contents: bytemuck::bytes_of(&[u32::from(signed), components, 0, 0]),
                usage: wgpu::BufferUsages::UNIFORM,
            });
        let group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("D3D11 normalized texture expansion resources"),
            layout: &pipeline.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&src.view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&view),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: params.as_entire_binding(),
                },
            ],
        });
        let mut pass = encoder.begin_compute_pass(&Default::default());
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, &group, &[]);
        pass.dispatch_workgroups(
            expanded.width().div_ceil(8),
            expanded.height().div_ceil(8),
            1,
        );
        Ok(expanded)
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
