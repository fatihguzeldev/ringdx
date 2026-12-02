use super::{
    Device, Error, FeatureLevel, ImmediateContext, Result, Texture2D, Texture2DDesc, TextureBind,
    TextureUsage,
};
use crate::{
    direct3d11::AttachmentState,
    graphics::{
        PixelFormat, Renderer,
        modern::{DepthReadOnly, TextureAspect, TextureDimension},
    },
};
use std::rc::Rc;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum DepthTextureFormat {
    R32G8X24Typeless = 19,
    R32Typeless = 39,
    R24G8Typeless = 44,
    R16Typeless = 53,
}

impl DepthTextureFormat {
    pub(crate) fn from_dxgi(format: u32) -> Option<Self> {
        match format {
            19 => Some(Self::R32G8X24Typeless),
            39 => Some(Self::R32Typeless),
            44 => Some(Self::R24G8Typeless),
            53 => Some(Self::R16Typeless),
            _ => None,
        }
    }

    fn from_pixel(format: PixelFormat) -> Option<Self> {
        match format {
            PixelFormat::Z32FloatS8 => Some(Self::R32G8X24Typeless),
            PixelFormat::Z32Float => Some(Self::R32Typeless),
            PixelFormat::Z24S8 => Some(Self::R24G8Typeless),
            PixelFormat::Z16 => Some(Self::R16Typeless),
            _ => None,
        }
    }

    pub(crate) fn pixel_format(self) -> PixelFormat {
        match self {
            Self::R32G8X24Typeless => PixelFormat::Z32FloatS8,
            Self::R32Typeless => PixelFormat::Z32Float,
            Self::R24G8Typeless => PixelFormat::Z24S8,
            Self::R16Typeless => PixelFormat::Z16,
        }
    }

    fn depth_stencil_format(self) -> u32 {
        match self {
            Self::R32G8X24Typeless => 20,
            Self::R32Typeless => 40,
            Self::R24G8Typeless => 45,
            Self::R16Typeless => 55,
        }
    }

    pub(crate) fn view_format(self, aspect: TextureAspect) -> Option<u32> {
        Some(match (self, aspect) {
            (Self::R32G8X24Typeless, TextureAspect::Depth) => 21,
            (Self::R32G8X24Typeless, TextureAspect::Stencil) => 22,
            (Self::R32Typeless, TextureAspect::Depth) => 41,
            (Self::R24G8Typeless, TextureAspect::Depth) => 46,
            (Self::R24G8Typeless, TextureAspect::Stencil) => 47,
            (Self::R16Typeless, TextureAspect::Depth) => 56,
            _ => return None,
        })
    }
}

#[derive(Clone)]
pub struct DepthStencilView(
    pub(in crate::direct3d11) Device,
    pub(in crate::direct3d11) Rc<AttachmentState>,
);

impl DepthStencilView {
    pub fn resource(&self) -> Texture2D {
        Texture2D {
            device: self.0.clone(),
            storage: self.1.resource.clone(),
        }
    }

    pub fn device(&self) -> Device {
        self.0.clone()
    }

    pub fn read_only(&self) -> DepthReadOnly {
        self.1.read_only
    }

    pub fn same_object(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.1, &other.1)
    }
}

impl Device {
    pub fn create_typeless_depth_texture_2d(
        &self,
        desc: Texture2DDesc,
        samples: u32,
    ) -> Result<Texture2D> {
        self.dxgi_device().check_live()?;
        let format = DepthTextureFormat::from_pixel(desc.format).ok_or(Error::INVALID_ARGUMENT)?;
        let allowed = TextureBind::DEPTH_STENCIL | TextureBind::SHADER_RESOURCE;
        if !allowed.contains(desc.bind)
            || desc.bind.0 == 0
            || desc.usage != TextureUsage::Default
            || samples != 1 && desc.mip_levels != 1
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        if !self.2.formats.depth_shader_views()
            || self
                .feature_level()
                .is_some_and(|level| level < FeatureLevel::Level10_0)
            || self.check_multisample_quality_levels(format.depth_stencil_format(), samples)? == 0
        {
            return Err(Error::UNSUPPORTED);
        }
        let dimension = if samples == 1 {
            TextureDimension::D2
        } else {
            TextureDimension::D2Ms
        };
        self.create_color_or_depth_2d(desc, dimension, 1, samples, None, Some(format))
    }

    pub fn create_depth_stencil_view(
        &self,
        resource: &Texture2D,
        mip: u32,
    ) -> Result<DepthStencilView> {
        self.create_depth_stencil_view_at_layer(resource, mip, 0, DepthReadOnly::default())
    }

    pub fn create_depth_stencil_view_at_layer(
        &self,
        resource: &Texture2D,
        mip: u32,
        layer: u32,
        read_only: DepthReadOnly,
    ) -> Result<DepthStencilView> {
        self.dxgi_device().check_live()?;
        if !self.same_object(&resource.device)
            || !resource.desc().bind.contains(TextureBind::DEPTH_STENCIL)
            || resource.storage.subresource(mip, layer).is_none()
            || read_only.contains(TextureAspect::Stencil) && !resource.format().has_stencil()
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        Ok(DepthStencilView(
            self.clone(),
            Rc::new(AttachmentState {
                resource: resource.storage.clone(),
                mip,
                layer,
                read_only,
            }),
        ))
    }
}

impl ImmediateContext {
    pub fn clear_depth_stencil_view(
        &self,
        renderer: &mut impl Renderer,
        view: &DepthStencilView,
        depth: Option<f32>,
        stencil: Option<u8>,
    ) -> Result<()> {
        self.0.dxgi_device().check_renderer(renderer)?;
        if !self.0.same_object(&view.0)
            || depth.is_some_and(|value| {
                value.is_nan() || view.read_only().contains(TextureAspect::Depth)
            })
            || stencil.is_some()
                && (!view.1.image().format().has_stencil()
                    || view.read_only().contains(TextureAspect::Stencil))
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        if depth.is_none() && stencil.is_none() {
            return Ok(());
        }
        let depth = depth.map(|z| z.clamp(0.0, 1.0));
        if let Some(predicate) = self.active_predication()? {
            return renderer
                .mutate_texture_predicated(
                    crate::graphics::modern::TextureMutation::ClearDepthStencil(
                        view.1.image(),
                        depth,
                        stencil,
                    ),
                    &predicate,
                )
                .map_err(|error| self.0.render_error(error));
        }
        renderer
            .clear_depth_stencil(view.1.image(), depth, stencil)
            .map_err(|error| self.0.render_error(error))
    }
}
