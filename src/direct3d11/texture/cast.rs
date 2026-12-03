use super::{
    Device, Error, Image, PixelFormat, Result, Texture2D, Texture2DDesc, TextureData,
    TextureStorage, TypedFormat, image_error,
};
use crate::direct3d11::{RenderTargetView, ShaderResourceView};
use crate::graphics::CompressedFormat as Bc;
use TypedFormat::*;
use std::{ops::Range, rc::Rc};

const FAMILIES: &[(u32, &[TypedFormat])] = &[
    (1, &[Rgba32Float, Rgba32Uint, Rgba32Sint]),
    (5, &[Rgb32Float, Rgb32Uint, Rgb32Sint]),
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
    (70, &[]),
    (73, &[]),
    (76, &[]),
    (79, &[]),
    (82, &[]),
    (90, &[]),
    (92, &[]),
    (94, &[]),
    (97, &[]),
];

const NON_TYPED_MEMBERS: &[(u32, u32, PixelFormat)] = &[
    (27, 28, PixelFormat::Abgr8888),
    (27, 29, PixelFormat::Abgr8888Srgb),
    (48, 49, PixelFormat::Rg8Unorm),
    (60, 61, PixelFormat::R8Unorm),
    (70, 71, PixelFormat::Compressed(Bc::Bc1Unorm)),
    (70, 72, PixelFormat::Compressed(Bc::Bc1UnormSrgb)),
    (73, 74, PixelFormat::Compressed(Bc::Bc2Unorm)),
    (73, 75, PixelFormat::Compressed(Bc::Bc2UnormSrgb)),
    (76, 77, PixelFormat::Compressed(Bc::Bc3Unorm)),
    (76, 78, PixelFormat::Compressed(Bc::Bc3UnormSrgb)),
    (79, 80, PixelFormat::Compressed(Bc::Bc4Unorm)),
    (79, 81, PixelFormat::Compressed(Bc::Bc4Snorm)),
    (82, 83, PixelFormat::Compressed(Bc::Bc5Unorm)),
    (82, 84, PixelFormat::Compressed(Bc::Bc5Snorm)),
    (90, 87, PixelFormat::Argb8888),
    (90, 91, PixelFormat::Argb8888Srgb),
    (92, 88, PixelFormat::Xrgb8888),
    (92, 93, PixelFormat::Xrgb8888Srgb),
    (94, 95, PixelFormat::Compressed(Bc::Bc6hUf16)),
    (94, 96, PixelFormat::Compressed(Bc::Bc6hSf16)),
    (97, 98, PixelFormat::Compressed(Bc::Bc7Unorm)),
    (97, 99, PixelFormat::Compressed(Bc::Bc7UnormSrgb)),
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

    pub(in crate::direct3d11) fn for_typed_view(format: u32) -> Option<Self> {
        if format == Rgb10A2XrBias as u32 {
            return Self::from_dxgi(23);
        }
        let id = NON_TYPED_MEMBERS
            .iter()
            .find_map(|&(family, member, _)| (member == format).then_some(family))
            .or_else(|| {
                FAMILIES.iter().find_map(|&(id, members)| {
                    members
                        .iter()
                        .any(|&member| member as u32 == format)
                        .then_some(id)
                })
            })?;
        Self::from_dxgi(id)
    }

    pub(in crate::direct3d11) fn storage_format(self) -> PixelFormat {
        NON_TYPED_MEMBERS
            .iter()
            .find_map(|&(family, _, format)| (family == self.id).then_some(format))
            .unwrap_or_else(|| PixelFormat::Typed(self.members[0]))
    }

    pub(in crate::direct3d11) fn views(self) -> impl Iterator<Item = PixelFormat> {
        NON_TYPED_MEMBERS
            .iter()
            .filter_map(move |&(id, _, format)| (self.id == id).then_some(format))
            .chain(self.members.iter().copied().map(PixelFormat::Typed))
    }

    pub(in crate::direct3d11) fn view_format(self, id: u32) -> Result<PixelFormat> {
        if let Some(format) = NON_TYPED_MEMBERS
            .iter()
            .find_map(|&(family, member, format)| {
                (family == self.id && member == id).then_some(format)
            })
        {
            return Ok(format);
        }
        self.members
            .iter()
            .find(|&&member| member as u32 == id)
            .copied()
            .map(PixelFormat::Typed)
            .ok_or(Error::INVALID_ARGUMENT)
    }

    fn storage_family(format: PixelFormat) -> Option<u32> {
        if let PixelFormat::Typed(typed) = format {
            if typed == Rgb10A2XrBias {
                return Some(23);
            }
            FAMILIES
                .iter()
                .find_map(|(id, members)| members.contains(&typed).then_some(*id))
        } else {
            NON_TYPED_MEMBERS
                .iter()
                .find_map(|&(id, _, member)| (format == member).then_some(id))
        }
    }

    pub(in crate::direct3d11) fn copy_compatible(source: PixelFormat, dest: PixelFormat) -> bool {
        source == dest
            || source.depth_color_compatible(dest)
            || Self::storage_family(source).is_some_and(|id| Self::storage_family(dest) == Some(id))
    }

    pub(in crate::direct3d11) fn casts_back_buffer(self) -> bool {
        matches!(self.id, 23 | 27 | 90)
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

    pub(in crate::direct3d11) fn color_view_family(&self) -> Option<ColorFamily> {
        let format = self.image().format();
        if format == PixelFormat::Typed(Rgb10A2XrBias) {
            ColorFamily::from_dxgi(23)
        } else if matches!(self, Self::BackBuffer(_)) {
            ColorFamily::storage_family(format)
                .and_then(ColorFamily::from_dxgi)
                .filter(|family| family.casts_back_buffer())
        } else {
            self.color_family()
        }
    }
}

impl super::Allocation {
    pub(in crate::direct3d11) fn set_color_family(&mut self, family: Option<ColorFamily>) {
        #[cfg(target_arch = "wasm32")]
        if family.is_some() {
            for image in self.levels.iter().filter(|image| image.sample_count() > 1) {
                image.mark_color_typeless();
            }
        }
        self.typeless_color = family;
    }
}

impl Device {
    pub fn create_typeless_color_texture_2d(
        &self,
        mut desc: Texture2DDesc,
        family: u32,
        sample_count: u32,
        array_layers: u32,
        initial: Option<&[TextureData<'_>]>,
    ) -> Result<Texture2D> {
        let family = ColorFamily::from_dxgi(family).ok_or(Error::INVALID_ARGUMENT)?;
        desc.format = family.storage_format();
        let mut texture = match (sample_count, array_layers, initial) {
            (1, 1, initial) => self.create_texture_2d(desc, initial)?,
            (1, layers, initial) => self.create_texture_2d_array(desc, layers, initial)?,
            (count, layers, None) => {
                self.create_multisampled_texture_2d_array(desc, count, layers)?
            }
            _ => return Err(Error::INVALID_ARGUMENT),
        };
        let TextureStorage::Owned(allocation) = &mut texture.storage else {
            unreachable!();
        };
        Rc::get_mut(allocation)
            .unwrap()
            .set_color_family(Some(family));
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
            .color_view_family()
            .ok_or(Error::INVALID_ARGUMENT)?
            .view_format(format)?;
        let mut view = self.create_render_target_view_dimension(
            resource,
            mip,
            layers,
            resource.storage.attachment_dimension(),
        )?;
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
            .color_view_family()
            .ok_or(Error::INVALID_ARGUMENT)?
            .view_format(format)?;
        let mut view = self.create_plain_shader_resource_view(resource, first_mip, mip_levels)?;
        view.reinterpret_color(format)?;
        Ok(view)
    }
}

impl RenderTargetView {
    pub(in crate::direct3d11) fn reinterpret_color(&mut self, format: PixelFormat) -> Result<()> {
        let format = match self.1.texture() {
            Some(TextureStorage::Owned(allocation))
                if matches!(allocation.desc.format, PixelFormat::Video(_)) =>
            {
                allocation
                    .video_view_format(format, crate::graphics::VideoView::RenderTarget)?
                    .1
            }
            _ => format,
        };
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
