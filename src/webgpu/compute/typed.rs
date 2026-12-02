use super::super::{Renderer, Result, typed};
use crate::{
    graphics::{Image, PixelFormat, RenderError, TypedFormat, modern::Dispatch},
    shaders::dxbc::{StorageTextureUse, TextureComponent, TextureDimension},
};
use wgpu::{
    StorageTextureAccess as Access, TextureFormat as W, TextureFormatFeatureFlags as Flags,
};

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
    pub(super) images: [Option<u64>; 8],
}

pub(super) struct Inputs<'a> {
    pub(super) formats: Formats,
    pub(super) images: [Option<&'a Image>; 8],
}

impl<'a> Inputs<'a> {
    pub(super) fn new(renderer: &Renderer, dispatch: &Dispatch<'a>) -> Result<Self> {
        let mut inputs = Self {
            formats: [None; 8],
            images: [None; 8],
        };
        let features = renderer.device.features();
        let mut used = 0;
        for &binding in dispatch.shader.storage_textures() {
            let slot = binding.slot as usize;
            let Some(view) = dispatch.storage_textures.get(slot).copied().flatten() else {
                continue;
            };
            let PixelFormat::Typed(format) = view.image.format() else {
                return Err(RenderError::InvalidCall);
            };
            if binding.dimension != view.dimension || view.image.sample_count() != 1 {
                return Err(RenderError::InvalidCall);
            }
            if view.image.leased() {
                return Err(RenderError::WouldBlock);
            }
            let format = Format::select(format, features).ok_or(RenderError::Unsupported)?;
            if format.component(features) != binding.component {
                return Err(RenderError::InvalidCall);
            }
            if !matches!(view.dimension, TextureDimension::D1 | TextureDimension::D2)
                || binding.read && !renderer.read_write_storage_textures
                || !format.supports(features, binding.read)
                || binding.slot >= renderer.limits.max_bindings_per_bind_group
                || renderer.limits.max_bind_groups <= crate::shaders::dxbc::STORAGE_TEXTURE_GROUP
            {
                return Err(RenderError::Unsupported);
            }
            if inputs
                .images
                .into_iter()
                .flatten()
                .any(|image| image.id() == view.image.id())
                || dispatch
                    .textures
                    .iter()
                    .flatten()
                    .flat_map(|view| view.levels.iter())
                    .any(|image| image.id() == view.image.id())
            {
                return Err(RenderError::InvalidCall);
            }
            inputs.formats[slot] = Some(format);
            inputs.images[slot] = Some(view.image);
            used += 1;
        }
        if used > renderer.limits.max_storage_textures_per_shader_stage {
            return Err(RenderError::Unsupported);
        }
        Ok(inputs)
    }

    pub(super) fn bind(&self, renderer: &Renderer, layout: &wgpu::BindGroupLayout) -> Bindings {
        let entries = self
            .images
            .into_iter()
            .enumerate()
            .filter_map(|(slot, image)| {
                let image = image?;
                Some(wgpu::BindGroupEntry {
                    binding: slot as u32,
                    resource: wgpu::BindingResource::TextureView(
                        &renderer.images[&image.id()].gpu.view,
                    ),
                })
            })
            .collect::<Vec<_>>();
        Bindings {
            group: renderer
                .device
                .create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("Direct3D compute typed unordered access textures"),
                    layout,
                    entries: &entries,
                }),
            images: self.images.map(|image| image.map(Image::id)),
        }
    }
}

pub(super) fn layout(
    device: &wgpu::Device,
    formats: &Formats,
    bindings: &[StorageTextureUse],
) -> Option<wgpu::BindGroupLayout> {
    let entries = bindings
        .iter()
        .filter_map(|binding| {
            let Format(format, _) = formats[binding.slot as usize]?;
            let access = match (binding.read, binding.write) {
                (true, true) => Access::ReadWrite,
                (true, false) => Access::ReadOnly,
                _ => Access::WriteOnly,
            };
            Some(wgpu::BindGroupLayoutEntry {
                binding: binding.slot,
                visibility: wgpu::ShaderStages::COMPUTE,
                ty: wgpu::BindingType::StorageTexture {
                    access,
                    format,
                    view_dimension: wgpu::TextureViewDimension::D2,
                },
                count: None,
            })
        })
        .collect::<Vec<_>>();
    (!entries.is_empty()).then(|| {
        device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("Direct3D compute typed unordered access layout"),
            entries: &entries,
        })
    })
}
