use super::{
    Device, Error, FeatureLevel, ImmediateContext, Result, Sampling, Texture1DDesc, Texture2D,
    Texture2DDesc, TextureBind, TextureUsage,
};
use crate::{
    direct3d11::AttachmentState,
    graphics::{
        PixelFormat, Renderer,
        modern::{DepthReadOnly, SamplePattern, TextureAspect, TextureDimension},
    },
};
use std::{ops::Range, rc::Rc};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum DepthTextureFormat {
    R32G8X24Typeless = 19,
    R32FloatX8X24Typeless = 21,
    X32TypelessG8X24Uint = 22,
    R32Typeless = 39,
    R24G8Typeless = 44,
    R24UnormX8Typeless = 46,
    X24TypelessG8Uint = 47,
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

    pub(in crate::direct3d11) fn from_staging_dxgi(format: u32) -> Option<Self> {
        match format {
            21 => Some(Self::R32FloatX8X24Typeless),
            22 => Some(Self::X32TypelessG8X24Uint),
            46 => Some(Self::R24UnormX8Typeless),
            47 => Some(Self::X24TypelessG8Uint),
            _ => Self::from_dxgi(format),
        }
    }

    pub(crate) fn from_shader_or_resource_dxgi(format: u32) -> Option<Self> {
        match format {
            21 | 22 => Some(Self::R32G8X24Typeless),
            46 | 47 => Some(Self::R24G8Typeless),
            _ => Self::from_dxgi(format),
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
            Self::R32G8X24Typeless | Self::R32FloatX8X24Typeless | Self::X32TypelessG8X24Uint => {
                PixelFormat::Z32FloatS8
            }
            Self::R32Typeless => PixelFormat::Z32Float,
            Self::R24G8Typeless | Self::R24UnormX8Typeless | Self::X24TypelessG8Uint => {
                PixelFormat::Z24S8
            }
            Self::R16Typeless => PixelFormat::Z16,
        }
    }

    pub(crate) fn depth_stencil_format(self) -> u32 {
        match self {
            Self::R32G8X24Typeless | Self::R32FloatX8X24Typeless | Self::X32TypelessG8X24Uint => 20,
            Self::R32Typeless => 40,
            Self::R24G8Typeless | Self::R24UnormX8Typeless | Self::X24TypelessG8Uint => 45,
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

// The shared native surface stores D24S8 with stencil in the low byte.
// The DXGI CPU layout puts stencil after the three depth bytes.
pub(super) fn reorder_depth_bytes(format: PixelFormat, bytes: &mut [u8], to_native: bool) {
    if format == PixelFormat::Z24S8 {
        for texel in bytes.chunks_exact_mut(4) {
            if to_native {
                texel.rotate_right(1);
            } else {
                texel.rotate_left(1);
            }
        }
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
            storage: self
                .1
                .texture()
                .expect("depth attachments are textures")
                .clone(),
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

    pub fn array_layers(&self) -> Range<u32> {
        self.1.layers.clone()
    }

    pub(in crate::direct3d11) fn validate_clear(
        &self,
        device: &Device,
        depth: Option<f32>,
        stencil: Option<u8>,
    ) -> Result<()> {
        if !device.same_object(&self.0)
            || depth.is_some_and(|value| {
                value.is_nan() || self.read_only().contains(TextureAspect::Depth)
            })
            || stencil.is_some()
                && (!self.1.image().format().has_stencil()
                    || self.read_only().contains(TextureAspect::Stencil))
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        Ok(())
    }
}

impl Device {
    pub fn create_typeless_depth_texture_2d(
        &self,
        desc: Texture2DDesc,
        samples: u32,
    ) -> Result<Texture2D> {
        self.create_typeless_depth_texture_2d_layers(desc, samples, 1, false)
    }

    pub fn create_typeless_depth_texture_2d_layers(
        &self,
        desc: Texture2DDesc,
        samples: u32,
        layers: u32,
        cube: bool,
    ) -> Result<Texture2D> {
        self.create_typeless_depth_texture_2d_with_pattern(
            desc,
            samples,
            layers,
            cube,
            SamplePattern::Default,
        )
    }

    pub fn create_typeless_depth_texture_2d_with_pattern(
        &self,
        desc: Texture2DDesc,
        samples: u32,
        layers: u32,
        cube: bool,
        pattern: SamplePattern,
    ) -> Result<Texture2D> {
        use TextureDimension as D;
        let dimension = match (samples, layers, cube) {
            (1, 1, false) => D::D2,
            (1, 6, true) => D::Cube,
            (1, layers, true) if layers.is_multiple_of(6) => D::CubeArray,
            (1, _, false) => D::D2Array,
            (_, 1, false) => D::D2Ms,
            (_, _, false) => D::D2MsArray,
            _ => return Err(Error::UNSUPPORTED),
        };
        self.create_typeless_depth_texture(
            desc,
            dimension,
            layers,
            Sampling {
                count: samples,
                pattern,
            },
        )
    }

    pub fn create_typeless_depth_texture_1d(&self, desc: Texture1DDesc) -> Result<Texture2D> {
        self.create_typeless_depth_texture(
            Texture2DDesc {
                width: desc.width,
                height: 1,
                mip_levels: desc.mip_levels,
                format: desc.format,
                usage: desc.usage,
                bind: desc.bind,
            },
            if desc.array_size == 1 {
                TextureDimension::D1
            } else {
                TextureDimension::D1Array
            },
            desc.array_size,
            Sampling::SINGLE,
        )
    }

    fn create_typeless_depth_texture(
        &self,
        desc: Texture2DDesc,
        dimension: TextureDimension,
        layers: u32,
        sampling: Sampling,
    ) -> Result<Texture2D> {
        self.dxgi_device().check_live()?;
        self.validate_texture_layers(layers)?;
        let format = self.validate_typeless_depth(desc, dimension, sampling.count)?;
        self.create_color_or_depth_2d(desc, dimension, layers, sampling, None, Some(format))
    }

    pub(super) fn validate_typeless_depth(
        &self,
        desc: Texture2DDesc,
        dimension: TextureDimension,
        samples: u32,
    ) -> Result<DepthTextureFormat> {
        let format = DepthTextureFormat::from_pixel(desc.format).ok_or(Error::INVALID_ARGUMENT)?;
        if matches!(desc.usage, TextureUsage::Staging(_)) && samples == 1 {
            return Ok(format);
        }
        let allowed = TextureBind::DEPTH_STENCIL | TextureBind::SHADER_RESOURCE;
        if !allowed.contains(desc.bind)
            || desc.bind.0 == 0
            || desc.usage != TextureUsage::Default
            || samples != 1 && desc.mip_levels != 1
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        if !self.2.formats.depth_shader_views()
            || self.feature_level().is_some_and(|level| {
                level < FeatureLevel::Level10_0
                    || dimension == TextureDimension::CubeArray && level < FeatureLevel::Level10_1
            })
            || self.check_multisample_quality_levels(format.depth_stencil_format(), samples)? == 0
        {
            return Err(Error::UNSUPPORTED);
        }
        Ok(format)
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
        let end = layer.checked_add(1).ok_or(Error::INVALID_ARGUMENT)?;
        self.create_depth_stencil_view_at_layers(resource, mip, layer..end, read_only)
    }

    pub fn create_depth_stencil_view_at_layers(
        &self,
        resource: &Texture2D,
        mip: u32,
        layers: Range<u32>,
        read_only: DepthReadOnly,
    ) -> Result<DepthStencilView> {
        self.create_depth_stencil_view_dimension(
            resource,
            mip,
            layers,
            read_only,
            resource.storage.attachment_dimension(),
        )
    }

    pub(in crate::direct3d11) fn create_depth_stencil_view_dimension(
        &self,
        resource: &Texture2D,
        mip: u32,
        layers: Range<u32>,
        read_only: DepthReadOnly,
        dimension: TextureDimension,
    ) -> Result<DepthStencilView> {
        self.dxgi_device().check_live()?;
        if !self.same_object(&resource.device)
            || !resource.desc().bind.contains(TextureBind::DEPTH_STENCIL)
            || read_only.contains(TextureAspect::Stencil) && !resource.format().has_stencil()
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        Ok(DepthStencilView(
            self.clone(),
            Rc::new(AttachmentState::new(
                &resource.storage,
                mip,
                layers,
                dimension,
                read_only,
            )?),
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
        self.clear_depth_stencil_rects(renderer, view, depth, stencil, &[])
    }

    pub(in crate::direct3d11) fn clear_depth_stencil_rects(
        &self,
        renderer: &mut impl Renderer,
        view: &DepthStencilView,
        depth: Option<f32>,
        stencil: Option<u8>,
        rects: &[crate::graphics::Rect],
    ) -> Result<()> {
        self.check_submission(renderer)?;
        view.validate_clear(&self.0, depth, stencil)?;
        if depth.is_none() && stencil.is_none() {
            return Ok(());
        }
        if let Some(texture) = view.1.texture() {
            texture.check_keyed_access(self.0.context_state(), true)?;
        }
        let depth = depth.map(|z| z.clamp(0.0, 1.0));
        let predicate = self.active_predication()?;
        for image in view.1.images() {
            let result = if let Some(predicate) = &predicate {
                renderer.mutate_texture_predicated(
                    crate::graphics::modern::TextureMutation::ClearDepthStencil(
                        image, depth, stencil, rects,
                    ),
                    predicate,
                )
            } else {
                renderer.clear_depth_stencil_rects(image, depth, stencil, rects)
            };
            result.map_err(|error| self.0.render_error(error))?;
        }
        Ok(())
    }
}
