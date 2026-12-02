use super::super::{Renderer, Result, image, typed};
use crate::{
    graphics::{
        Image, PixelFormat, RenderError, TypedFormat,
        modern::{Dispatch, StorageTexture},
    },
    shaders::dxbc::{StorageTextureUse, TextureComponent, TextureDimension},
};
use wgpu::{
    StorageTextureAccess as Access, TextureFormat as W, TextureFormatFeatureFlags as Flags,
};

mod atomic;
use atomic::{AtomicPlanes, META_BINDING_BASE};

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub(super) struct Format(W, &'static str);

impl Format {
    fn select(value: TypedFormat, features: wgpu::Features) -> Option<Self> {
        let (format, _) = typed::Layout::color_attachment(value, features)?;
        let wgsl = match format {
            W::R32Float => "r32float",
            W::R32Uint => "r32uint",
            W::R32Sint => "r32sint",
            W::Rg32Float => "rg32float",
            W::Rg32Uint => "rg32uint",
            W::Rg32Sint => "rg32sint",
            W::Rgba32Float => "rgba32float",
            W::Rgba32Uint => "rgba32uint",
            W::Rgba32Sint => "rgba32sint",
            W::Rgba16Float => "rgba16float",
            W::Rgba16Uint => "rgba16uint",
            W::Rgba16Sint => "rgba16sint",
            W::Rgba8Uint => "rgba8uint",
            W::Rgba8Sint => "rgba8sint",
            W::Rgba8Snorm => "rgba8snorm",
            _ => return None,
        };
        Some(Self(format, wgsl))
    }

    fn supports(self, features: wgpu::Features, read: bool) -> bool {
        let flags = self.0.guaranteed_format_features(features).flags;
        if read {
            matches!(self.0, W::R32Float | W::R32Uint | W::R32Sint)
                && flags.contains(Flags::STORAGE_READ_WRITE | Flags::STORAGE_READ_ONLY)
        } else {
            flags.contains(Flags::STORAGE_WRITE_ONLY)
        }
    }

    fn component(self, features: wgpu::Features) -> TextureComponent {
        match self.0.sample_type(None, Some(features)) {
            Some(wgpu::TextureSampleType::Float { .. }) => TextureComponent::Float,
            Some(wgpu::TextureSampleType::Uint) => TextureComponent::Uint,
            Some(wgpu::TextureSampleType::Sint) => TextureComponent::Sint,
            _ => unreachable!("color storage texture format"),
        }
    }

    pub(super) fn wgsl(self) -> &'static str {
        self.1
    }
}

pub(in crate::webgpu) fn support(value: TypedFormat, features: wgpu::Features, read: bool) -> bool {
    Format::select(value, features).is_some_and(|format| format.supports(features, read))
}

pub(super) type Formats = [Option<Format>; 8];

pub(super) struct Bindings {
    pub(super) group: wgpu::BindGroup,
    images: [Vec<u64>; 8],
    layers: Vec<Transfer>,
    atomics: Vec<AtomicPlanes>,
}

impl Bindings {
    pub(super) fn uses_image(&self, id: u64) -> bool {
        self.images.iter().any(|images| images.contains(&id))
    }

    pub(super) fn transfers(&self) -> bool {
        !self.layers.is_empty() || !self.atomics.is_empty()
    }

    pub(super) fn scratch_bytes(&self) -> u64 {
        self.layers
            .iter()
            .map(Transfer::scratch_bytes)
            .chain(self.atomics.iter().map(AtomicPlanes::scratch_bytes))
            .sum()
    }

    pub(super) fn copy_in(&self, encoder: &mut wgpu::CommandEncoder) {
        for transfer in &self.layers {
            transfer.copy(encoder, true);
        }
        for atomic in &self.atomics {
            atomic.copy(encoder, true);
        }
    }

    pub(super) fn copy_out(&self, encoder: &mut wgpu::CommandEncoder) {
        for transfer in &self.layers {
            if transfer.write {
                transfer.copy(encoder, false);
            }
        }
        for atomic in &self.atomics {
            atomic.copy(encoder, false);
        }
    }
}

pub(super) struct Inputs<'a> {
    pub(super) formats: Formats,
    views: [Option<StorageTexture<'a>>; 8],
}

impl<'a> Inputs<'a> {
    pub(super) fn new(renderer: &Renderer, dispatch: &Dispatch<'a>) -> Result<Self> {
        let mut inputs = Self {
            formats: [None; 8],
            views: [None; 8],
        };
        let features = renderer.device.features();
        let mut used = 0;
        let mut textures = 0;
        let mut atomic_buffers = 0;
        let mut ids = std::collections::HashSet::new();
        for &binding in dispatch.shader.storage_textures() {
            let slot = binding.slot as usize;
            let Some(view) = dispatch.storage_textures.get(slot).copied().flatten() else {
                continue;
            };
            let head = view.images.first().ok_or(RenderError::InvalidCall)?;
            let PixelFormat::Typed(format) = head.format() else {
                return Err(RenderError::InvalidCall);
            };
            if binding.dimension != view.dimension
                || view.images.is_empty()
                || matches!(view.dimension, TextureDimension::D1 | TextureDimension::D2)
                    && view.images.len() != 1
            {
                return Err(RenderError::InvalidCall);
            }
            let format = Format::select(format, features).ok_or(RenderError::Unsupported)?;
            if format.component(features) != binding.component {
                return Err(RenderError::InvalidCall);
            }
            let layered_limit = match view.dimension {
                TextureDimension::D1Array | TextureDimension::D2Array => {
                    renderer.limits.max_texture_array_layers
                }
                TextureDimension::D3 => renderer.limits.max_texture_dimension_3d,
                _ => 1,
            };
            if view.images.len() > layered_limit as usize
                || view.dimension == TextureDimension::D3
                    && head.width().max(head.height()) > layered_limit
                || binding.slot >= renderer.limits.max_bindings_per_bind_group
                || renderer.limits.max_bind_groups <= crate::shaders::dxbc::STORAGE_TEXTURE_GROUP
            {
                return Err(RenderError::Unsupported);
            }
            if binding.atomic() {
                if !matches!(format.0, W::R32Uint | W::R32Sint)
                    || META_BINDING_BASE + binding.slot
                        >= renderer.limits.max_bindings_per_bind_group
                {
                    return Err(RenderError::Unsupported);
                }
                atomic_buffers += 1;
            } else {
                if binding.read && !renderer.read_write_storage_textures
                    || !format.supports(features, binding.read)
                {
                    return Err(RenderError::Unsupported);
                }
                textures += 1;
            }
            ids.try_reserve(view.images.len())
                .map_err(|_| RenderError::OutOfMemory)?;
            for image in view.images {
                if image.sample_count() != 1
                    || image.format() != head.format()
                    || image.bounds() != head.bounds()
                    || !ids.insert(image.id())
                {
                    return Err(RenderError::InvalidCall);
                }
                if image.leased() {
                    return Err(RenderError::WouldBlock);
                }
            }
            inputs.formats[slot] = Some(format);
            inputs.views[slot] = Some(view);
            used += 1;
        }
        if used != 0
            && dispatch
                .textures
                .iter()
                .flatten()
                .flat_map(|view| view.levels.iter())
                .any(|image| ids.contains(&image.id()))
        {
            return Err(RenderError::InvalidCall);
        }
        let storage = dispatch.shader.storage_buffers().len() as u32;
        let counters = u32::from(super::uses_counters(dispatch.shader));
        let uniforms = dispatch.shader.constant_buffers().len() as u32
            + u32::from(storage != 0)
            + u32::from(dispatch.shader.uses_texture_load());
        if textures > renderer.limits.max_storage_textures_per_shader_stage
            || storage + counters + atomic_buffers
                > renderer.limits.max_storage_buffers_per_shader_stage
            || uniforms + atomic_buffers > renderer.limits.max_uniform_buffers_per_shader_stage
        {
            return Err(RenderError::Unsupported);
        }
        Ok(inputs)
    }

    pub(super) fn images(&self) -> impl Iterator<Item = &'a Image> + '_ {
        self.views
            .iter()
            .flatten()
            .flat_map(|view| view.images.iter())
    }

    pub(super) fn matches(&self, binding: &Bindings) -> bool {
        self.views
            .iter()
            .zip(&binding.images)
            .all(|(view, previous)| {
                view.as_ref().is_none_or(|view| {
                    view.images
                        .iter()
                        .map(Image::id)
                        .eq(previous.iter().copied())
                })
            })
    }

    pub(super) fn bind(
        &self,
        renderer: &Renderer,
        layout: &wgpu::BindGroupLayout,
        shader: &crate::shaders::dxbc::ComputeShader,
    ) -> Result<Bindings> {
        let mut layers = Vec::new();
        let mut atomics = Vec::new();
        let mut views = Vec::new();
        for binding in shader.storage_textures() {
            let slot = binding.slot as usize;
            let Some(view) = self.views[slot] else {
                continue;
            };
            if binding.atomic() {
                atomics.push((binding.slot, AtomicPlanes::new(renderer, view)?));
                continue;
            }
            let gpu = match view.dimension {
                TextureDimension::D1 | TextureDimension::D2 => {
                    renderer.images[&view.images[0].id()].gpu.view.clone()
                }
                _ => {
                    let format = self.formats[slot].unwrap().0;
                    let transfer = Transfer::new(renderer, view, format, binding.write)?;
                    let gpu = transfer.combined.create_view(&wgpu::TextureViewDescriptor {
                        dimension: Some(view_dimension(view.dimension)),
                        ..Default::default()
                    });
                    layers.push(transfer);
                    gpu
                }
            };
            views.push((binding.slot, gpu));
        }
        let entries = views
            .iter()
            .map(|(slot, gpu)| wgpu::BindGroupEntry {
                binding: *slot,
                resource: wgpu::BindingResource::TextureView(gpu),
            })
            .chain(atomics.iter().flat_map(|(slot, atomic)| {
                [
                    wgpu::BindGroupEntry {
                        binding: *slot,
                        resource: atomic.data.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: META_BINDING_BASE + slot,
                        resource: atomic.shape.as_entire_binding(),
                    },
                ]
            }))
            .collect::<Vec<_>>();
        let group = renderer
            .device
            .create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("Direct3D compute typed unordered access textures"),
                layout,
                entries: &entries,
            });
        Ok(Bindings {
            group,
            images: self.views.map(|view| {
                view.into_iter()
                    .flat_map(|view| view.images)
                    .map(Image::id)
                    .collect()
            }),
            layers,
            atomics: atomics.into_iter().map(|(_, atomic)| atomic).collect(),
        })
    }
}

fn view_dimension(dimension: TextureDimension) -> wgpu::TextureViewDimension {
    match dimension {
        TextureDimension::D1 | TextureDimension::D2 => wgpu::TextureViewDimension::D2,
        TextureDimension::D1Array | TextureDimension::D2Array => {
            wgpu::TextureViewDimension::D2Array
        }
        TextureDimension::D3 => wgpu::TextureViewDimension::D3,
        _ => unreachable!("valid typed UAV shape"),
    }
}

struct Transfer {
    combined: wgpu::Texture,
    planes: Vec<wgpu::Texture>,
    extent: wgpu::Extent3d,
    volume_bridge: Option<(wgpu::Buffer, u32)>,
    write: bool,
}

impl Transfer {
    fn new(renderer: &Renderer, view: StorageTexture<'_>, format: W, write: bool) -> Result<Self> {
        let size = image::extent(view.images[0].width(), view.images[0].height());
        let volume = view.dimension == TextureDimension::D3;
        let volume_bridge = if volume {
            let texel_bytes = format
                .block_copy_size(None)
                .ok_or(RenderError::Unsupported)?;
            let pitch =
                (size.width * texel_bytes).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
            let bytes = u64::from(pitch) * u64::from(size.height);
            if bytes > renderer.limits.max_buffer_size {
                return Err(RenderError::OutOfMemory);
            }
            Some((
                renderer.device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("Direct3D typed UAV volume layer transfer"),
                    size: bytes,
                    usage: wgpu::BufferUsages::COPY_SRC | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                }),
                pitch,
            ))
        } else {
            None
        };
        let combined = renderer.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("Direct3D layered typed UAV"),
            size: wgpu::Extent3d {
                depth_or_array_layers: view.images.len() as u32,
                ..size
            },
            format,
            dimension: if volume {
                wgpu::TextureDimension::D3
            } else {
                wgpu::TextureDimension::D2
            },
            mip_level_count: 1,
            sample_count: 1,
            usage: wgpu::TextureUsages::STORAGE_BINDING
                | wgpu::TextureUsages::COPY_SRC
                | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        Ok(Self {
            combined,
            planes: view
                .images
                .iter()
                .map(|image| renderer.images[&image.id()].gpu.texture.clone())
                .collect(),
            extent: size,
            volume_bridge,
            write,
        })
    }

    fn scratch_bytes(&self) -> u64 {
        let bytes = self.combined.format().block_copy_size(None).unwrap();
        u64::from(self.extent.width)
            * u64::from(self.extent.height)
            * self.planes.len() as u64
            * u64::from(bytes)
            + self
                .volume_bridge
                .as_ref()
                .map_or(0, |(buffer, _)| buffer.size())
    }

    fn copy(&self, encoder: &mut wgpu::CommandEncoder, copy_in: bool) {
        for (layer, plane) in self.planes.iter().enumerate() {
            let planar_copy = plane.as_image_copy();
            let mut array_copy = self.combined.as_image_copy();
            array_copy.origin.z = layer as u32;
            let (from, to) = if copy_in {
                (planar_copy, array_copy)
            } else {
                (array_copy, planar_copy)
            };
            if let Some((buffer, pitch)) = &self.volume_bridge {
                image::copy_layer_via_buffer(encoder, from, to, buffer, *pitch, self.extent);
            } else {
                encoder.copy_texture_to_texture(from, to, self.extent);
            }
        }
    }
}

pub(super) fn layout(
    device: &wgpu::Device,
    formats: &Formats,
    bindings: &[StorageTextureUse],
) -> Option<wgpu::BindGroupLayout> {
    let mut entries = Vec::new();
    for binding in bindings {
        let Some(Format(format, _)) = formats[binding.slot as usize] else {
            continue;
        };
        if binding.atomic() {
            entries.extend(AtomicPlanes::layout(binding.slot));
            continue;
        }
        let access = match (binding.read, binding.write) {
            (true, true) => Access::ReadWrite,
            (true, false) => Access::ReadOnly,
            _ => Access::WriteOnly,
        };
        entries.push(wgpu::BindGroupLayoutEntry {
            binding: binding.slot,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty: wgpu::BindingType::StorageTexture {
                access,
                format,
                view_dimension: view_dimension(binding.dimension),
            },
            count: None,
        });
    }
    (!entries.is_empty()).then(|| {
        device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("Direct3D compute typed unordered access layout"),
            entries: &entries,
        })
    })
}
