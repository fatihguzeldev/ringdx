use super::{
    Device, Error, Image, PixelFormat, Result, Texture2D, Texture2DDesc, TextureData,
    TextureStorage, image_error,
};
use crate::direct3d11::{RenderTargetView, ShaderResourceView};
use crate::graphics::TypedFormat::Rgb10A2XrBias;
pub(in crate::direct3d11) use crate::graphics::modern::ColorFamily;
use std::{ops::Range, rc::Rc};

impl ColorFamily {
    pub(in crate::direct3d11) fn view_format(self, id: u32) -> Result<PixelFormat> {
        self.typed_view(id).ok_or(Error::INVALID_ARGUMENT)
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
