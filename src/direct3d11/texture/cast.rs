use super::{
    Device, Error, Image, PixelFormat, Result, Texture2D, Texture2DDesc, TextureData,
    TextureStorage, TypedFormat, image_error,
};
use crate::direct3d11::{RenderTargetView, ShaderResourceView};
use TypedFormat::*;
use std::{ops::Range, rc::Rc};

const FAMILIES: &[(u32, &[TypedFormat])] = &[
    (1, &[Rgba32Float, Rgba32Uint, Rgba32Sint]),
    (
        9,
        &[
            Rgba16Float,
            Rgba16Unorm,
            Rgba16Uint,
            Rgba16Snorm,
            Rgba16Sint,
        ],
    ),
    (15, &[Rg32Float, Rg32Uint, Rg32Sint]),
    (23, &[Rgb10A2Unorm, Rgb10A2Uint]),
    (27, &[Rgba8Uint, Rgba8Snorm, Rgba8Sint]),
    (33, &[Rg16Float, Rg16Unorm, Rg16Uint, Rg16Snorm, Rg16Sint]),
    (39, &[R32Float, R32Uint, R32Sint]),
    (48, &[Rg8Uint, Rg8Snorm, Rg8Sint]),
    (53, &[R16Float, R16Unorm, R16Uint, R16Snorm, R16Sint]),
    (60, &[R8Uint, R8Snorm, R8Sint]),
    (90, &[]),
    (92, &[]),
];

const LEGACY_MEMBERS: &[(u32, u32, PixelFormat)] = &[
    (27, 28, PixelFormat::Abgr8888),
    (27, 29, PixelFormat::Abgr8888Srgb),
    (48, 49, PixelFormat::Rg8Unorm),
    (60, 61, PixelFormat::R8Unorm),
    (90, 87, PixelFormat::Argb8888),
    (90, 91, PixelFormat::Argb8888Srgb),
    (92, 88, PixelFormat::Xrgb8888),
    (92, 93, PixelFormat::Xrgb8888Srgb),
];

#[derive(Clone, Copy)]
pub(in crate::direct3d11) struct ColorFamily {
    pub id: u32,
    members: &'static [TypedFormat],
}

impl ColorFamily {
    pub(in crate::direct3d11) fn from_dxgi(format: u32) -> Option<Self> {
        FAMILIES
            .iter()
            .find_map(|&(id, members)| (id == format).then_some(Self { id, members }))
    }

    pub(in crate::direct3d11) fn storage_format(self) -> PixelFormat {
        LEGACY_MEMBERS
            .iter()
            .find_map(|&(family, _, format)| (family == self.id).then_some(format))
            .unwrap_or_else(|| PixelFormat::Typed(self.members[0]))
    }

    pub(in crate::direct3d11) fn view_format(self, id: u32) -> Result<PixelFormat> {
        if let Some(format) = LEGACY_MEMBERS.iter().find_map(|&(family, member, format)| {
            (family == self.id && member == id).then_some(format)
        }) {
            return Ok(format);
        }
        self.members
            .iter()
            .find(|&&member| member as u32 == id)
            .copied()
            .map(PixelFormat::Typed)
            .ok_or(Error::INVALID_ARGUMENT)
    }

    pub(in crate::direct3d11) fn view_images(
        images: &[Image],
        format: PixelFormat,
    ) -> Result<Rc<[Image]>> {
        images
            .iter()
            .map(|image| image.reinterpret(format).map_err(image_error))
            .collect()
    }
}

impl TextureStorage {
    pub(in crate::direct3d11) fn color_family(&self) -> Option<ColorFamily> {
        match self {
            Self::Owned(resource) => resource.typeless_color,
            _ => None,
        }
    }
}

impl Device {
    pub fn create_typeless_color_texture_2d(
        &self,
        mut desc: Texture2DDesc,
        family: u32,
        array_layers: u32,
        initial: Option<&[TextureData<'_>]>,
    ) -> Result<Texture2D> {
        let family = ColorFamily::from_dxgi(family).ok_or(Error::INVALID_ARGUMENT)?;
        desc.format = family.storage_format();
        let mut texture = if array_layers == 1 {
            self.create_texture_2d(desc, initial)?
        } else {
            self.create_texture_2d_array(desc, array_layers, initial)?
        };
        let TextureStorage::Owned(allocation) = &mut texture.storage else {
            unreachable!();
        };
        Rc::get_mut(allocation).unwrap().typeless_color = Some(family);
        Ok(texture)
    }

    pub fn create_color_render_target_view(
        &self,
        resource: &Texture2D,
        format: u32,
        mip: u32,
        layers: Range<u32>,
    ) -> Result<RenderTargetView> {
        let format = resource
            .storage
            .color_family()
            .ok_or(Error::INVALID_ARGUMENT)?
            .view_format(format)?;
        let mut view = self.create_render_target_view_at_layers(resource, mip, layers)?;
        view.reinterpret_color(format)?;
        Ok(view)
    }

    pub fn create_color_shader_resource_view(
        &self,
        resource: &Texture2D,
        format: u32,
        first_mip: u32,
        mip_levels: u32,
    ) -> Result<ShaderResourceView> {
        let format = resource
            .storage
            .color_family()
            .ok_or(Error::INVALID_ARGUMENT)?
            .view_format(format)?;
        let mut view = self.create_shader_resource_view(resource, first_mip, mip_levels)?;
        view.reinterpret_color(format)?;
        Ok(view)
    }
}

impl RenderTargetView {
    pub(in crate::direct3d11) fn reinterpret_color(&mut self, format: PixelFormat) -> Result<()> {
        if self.1.image().format() != format
            && self.0.2.formats.texture_roles(format)
                & crate::direct3d11::queries::FORMAT_RENDER_TARGET
                == 0
        {
            return Err(Error::UNSUPPORTED);
        }
        Rc::get_mut(&mut self.1).unwrap().reinterpret_color(format)
    }
}
