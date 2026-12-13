use super::{
    Device, Error, FeatureLevel, PixelFormat, Result, Sampling, Texture2D, Texture2DDesc,
    TextureBind, TextureData, TextureUsage,
};
use crate::graphics::modern::TextureDimension;

pub type Texture1D = Texture2D;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Texture1DDesc {
    pub width: u32,
    pub mip_levels: u32,
    pub array_size: u32,
    pub format: PixelFormat,
    pub bind: TextureBind,
    pub usage: TextureUsage,
}

impl Device {
    pub fn create_texture_1d(
        &self,
        desc: Texture1DDesc,
        initial: Option<&[TextureData<'_>]>,
    ) -> Result<Texture1D> {
        let dimension = self.validate_1d_layers(desc.format, desc.array_size)?;
        self.create_color_or_depth_2d(
            Texture2DDesc {
                width: desc.width,
                height: 1,
                mip_levels: desc.mip_levels,
                format: desc.format,
                bind: desc.bind,
                usage: desc.usage,
            },
            dimension,
            desc.array_size,
            Sampling::SINGLE,
            initial,
            None,
        )
    }

    pub(super) fn validate_1d_layers(
        &self,
        format: PixelFormat,
        layers: u32,
    ) -> Result<TextureDimension> {
        self.dxgi_device().check_live()?;
        if self
            .feature_level()
            .is_some_and(|level| level < FeatureLevel::Level10_0)
        {
            return Err(Error::UNSUPPORTED);
        }
        self.validate_texture_layers(layers)?;
        if self.2.formats.texture_roles(format) & crate::direct3d11::queries::FORMAT_TEXTURE1D == 0
        {
            return Err(Error::UNSUPPORTED);
        }
        Ok(if layers == 1 {
            TextureDimension::D1
        } else {
            TextureDimension::D1Array
        })
    }

    pub fn create_texture_2d_array(
        &self,
        desc: Texture2DDesc,
        array_size: u32,
        initial: Option<&[TextureData<'_>]>,
    ) -> Result<Texture2D> {
        self.dxgi_device().check_live()?;
        if self
            .feature_level()
            .is_some_and(|level| level < FeatureLevel::Level10_0)
        {
            return Err(Error::UNSUPPORTED);
        }
        self.validate_texture_layers(array_size)?;
        self.create_color_or_depth_2d(
            desc,
            TextureDimension::D2Array,
            array_size,
            Sampling::SINGLE,
            initial,
            None,
        )
    }

    pub fn create_cube_texture_array(
        &self,
        desc: Texture2DDesc,
        cubes: u32,
        initial: Option<&[TextureData<'_>]>,
    ) -> Result<Texture2D> {
        self.dxgi_device().check_live()?;
        if self
            .feature_level()
            .is_some_and(|level| level < FeatureLevel::Level10_1)
        {
            return Err(Error::UNSUPPORTED);
        }
        let layers = cubes.checked_mul(6).ok_or(Error::INVALID_ARGUMENT)?;
        self.validate_texture_layers(layers)?;
        self.create_color_or_depth_2d(
            desc,
            TextureDimension::CubeArray,
            layers,
            Sampling::SINGLE,
            initial,
            None,
        )
    }

    pub(super) fn validate_texture_layers(&self, layers: u32) -> Result<()> {
        if !(1..=2048).contains(&layers) {
            return Err(Error::INVALID_ARGUMENT);
        }
        let profile_limit = if self
            .feature_level()
            .is_some_and(|level| level < FeatureLevel::Level11_0)
        {
            512
        } else {
            2048
        };
        if layers
            > self
                .context_state()
                .limits
                .texture_array_layers
                .min(profile_limit)
        {
            return Err(Error::UNSUPPORTED);
        }
        Ok(())
    }
}
