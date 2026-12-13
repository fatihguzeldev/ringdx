use super::{Device, Error, FeatureLevel, ImmediateContext, Result, Texture2D, TextureStorage};
use crate::{
    dxgi,
    graphics::{
        CompressedFormat, Image, ImageError, PixelFormat, Rect, Renderer, TypedFormat,
        modern::{SamplePattern, Sampling, TextureDimension},
    },
};
use std::{
    ops::{BitOr, Range},
    rc::Rc,
};

mod array;
pub use array::{Texture1D, Texture1DDesc};
mod cast;
pub(super) use cast::ColorFamily;
mod depth;
mod lod;
mod mapping;
pub(super) use mapping::DeferredVolumeMapping;
pub use mapping::{TextureMapping, VolumeMapping};
mod transfer;
mod video;
mod view;
mod volume;
pub use depth::{DepthStencilView, DepthTextureFormat};
pub(super) use view::ViewState;
pub use view::{ShaderResourceView, TextureResource};
pub use volume::{Texture3D, Texture3DDesc, TextureBox, VolumeData};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TextureBind(pub u32);

impl TextureBind {
    pub const SHADER_RESOURCE: Self = Self(0x8);
    pub const RENDER_TARGET: Self = Self(0x20);
    pub const DEPTH_STENCIL: Self = Self(0x40);
    pub const UNORDERED_ACCESS: Self = Self(0x80);
    pub const DECODER: Self = Self(0x200);

    pub fn contains(self, flags: Self) -> bool {
        self.0 & flags.0 == flags.0
    }
}

impl BitOr for TextureBind {
    type Output = Self;

    fn bitor(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextureUsage {
    Default,
    Immutable,
    Dynamic,
    Staging(super::CpuAccess),
}

pub(super) const GENERATE_MIPS: u32 = 1;
pub(super) const TEXTURE_CUBE: u32 = 4;
pub(super) const RESOURCE_CLAMP: u32 = 0x80;

pub(super) fn mip_options(
    flags: u32,
    bind: TextureBind,
    usage: TextureUsage,
    samples: u32,
) -> Result<(bool, bool)> {
    let generate = flags & GENERATE_MIPS != 0;
    let clamp = flags & RESOURCE_CLAMP != 0;
    if (generate || clamp) && (samples != 1 || !bind.contains(TextureBind::SHADER_RESOURCE))
        || generate
            && (usage != TextureUsage::Default || !bind.contains(TextureBind::RENDER_TARGET))
    {
        return Err(Error::INVALID_ARGUMENT);
    }
    Ok((generate, clamp))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Texture2DDesc {
    pub width: u32,
    pub height: u32,
    pub mip_levels: u32,
    pub format: PixelFormat,
    pub bind: TextureBind,
    pub usage: TextureUsage,
}

#[derive(Clone, Copy, Debug)]
pub struct TextureData<'a> {
    pub bytes: &'a [u8],
    pub row_pitch: u32,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
#[repr(u32)]
pub(super) enum TextureLayout {
    #[default]
    Undefined = 0,
    RowMajor = 1,
}

pub(super) struct Allocation {
    pub(super) on12: std::cell::OnceCell<Rc<super::on12::Wrapped>>,
    pub(super) desc: Texture2DDesc,
    pub(super) levels: Vec<Image>,
    pub(super) typeless_depth: Option<DepthTextureFormat>,
    pub(super) typeless_color: Option<ColorFamily>,
    pub(super) sample_pattern: SamplePattern,
    pub(super) guest_generate_mips: Option<bool>,
    pub(super) guest_resource_clamp: bool,
    pub(super) layout: TextureLayout,
    pub(super) default_cpu_access: Option<super::CpuAccess>,
    pub(super) gdi_compatible: bool,
    pub(super) min_lod: std::cell::Cell<f32>,
    pub(super) shared: Option<Rc<super::sharing::SharedTexture>>,
    pub(super) shared_handle: Option<crate::direct3d::programmed::SharedToken>,
    pub(super) shared_access: super::sharing::SharedResourceAccess,
    dimension: TextureDimension,
    layers: u32,
}

pub(super) fn clone_images(images: &[Image]) -> Result<Vec<Image>> {
    let mut result = Vec::new();
    result
        .try_reserve_exact(images.len())
        .map_err(|_| Error::OUT_OF_MEMORY)?;
    result.extend_from_slice(images);
    Ok(result)
}

impl Allocation {
    pub(super) fn inaccessible(&self) -> bool {
        self.on12.get().is_some_and(|lease| !lease.accessible())
    }

    pub(super) fn same_backing(&self, other: &Self) -> bool {
        std::ptr::eq(self, other)
            || self
                .on12
                .get()
                .zip(other.on12.get())
                .is_some_and(|(a, b)| Rc::ptr_eq(a, b))
            || self
                .shared
                .as_ref()
                .zip(other.shared.as_ref())
                .is_some_and(|(a, b)| Rc::ptr_eq(a, b))
    }

    fn layers_at(&self, mip: u32) -> u32 {
        if self.dimension == TextureDimension::D3 {
            (self.layers >> mip).max(1)
        } else {
            self.layers
        }
    }

    fn mip_offset(&self, mip: u32) -> usize {
        if self.dimension == TextureDimension::D3 {
            (0..mip).map(|level| self.layers_at(level) as usize).sum()
        } else {
            (mip * self.layers) as usize
        }
    }

    fn mip_range(&self, mips: Range<u32>) -> Range<usize> {
        self.mip_offset(mips.start)..self.mip_offset(mips.end)
    }

    pub(super) fn subresource(&self, mip: u32, layer: u32) -> Option<&Image> {
        if mip >= self.desc.mip_levels || layer >= self.layers_at(mip) {
            return None;
        }
        self.levels.get(self.mip_offset(mip) + layer as usize)
    }

    pub(super) fn subresources(&self, mip: u32, layers: Range<u32>) -> Option<&[Image]> {
        if mip >= self.desc.mip_levels || layers.is_empty() || layers.end > self.layers_at(mip) {
            return None;
        }
        let start = self.mip_offset(mip);
        self.levels
            .get(start + layers.start as usize..start + layers.end as usize)
    }
}

impl TextureStorage {
    pub(super) fn dimension(&self) -> TextureDimension {
        match self {
            Self::Owned(owned) => owned.dimension,
            Self::BackBuffer(buffer) if buffer.image().sample_count() != 1 => {
                TextureDimension::D2Ms
            }
            _ => TextureDimension::D2,
        }
    }

    pub(super) fn array_size(&self) -> u32 {
        match self {
            Self::Owned(owned) => owned.layers,
            _ => 1,
        }
    }
}

impl Texture2D {
    pub(super) fn is_one_dimensional(&self) -> bool {
        matches!(
            self.dimension(),
            TextureDimension::D1 | TextureDimension::D1Array
        )
    }

    pub fn dimension(&self) -> TextureDimension {
        self.storage.dimension()
    }

    pub fn typeless_depth_format(&self) -> Option<DepthTextureFormat> {
        match &self.storage {
            TextureStorage::Owned(owned) => owned.typeless_depth,
            _ => None,
        }
    }

    pub fn sample_count(&self) -> u32 {
        self.image().sample_count()
    }

    pub fn sample_pattern(&self) -> SamplePattern {
        self.storage.sample_pattern()
    }

    pub fn array_size(&self) -> u32 {
        self.storage.array_size()
    }

    pub fn desc(&self) -> Texture2DDesc {
        if let TextureStorage::Owned(owned) = &self.storage {
            return owned.desc;
        }
        let (width, height) = self.dimensions();
        let mut bind = TextureBind(0);
        if self.is_writable()
            && !matches!(&self.storage, TextureStorage::BackBuffer(buffer) if !buffer.render_target())
        {
            bind = bind | TextureBind::RENDER_TARGET;
        }
        if matches!(&self.storage, TextureStorage::BackBuffer(buffer) if buffer.shader_input()) {
            bind = bind | TextureBind::SHADER_RESOURCE;
        }
        Texture2DDesc {
            width,
            height,
            mip_levels: 1,
            format: self.format(),
            bind,
            usage: TextureUsage::Default,
        }
    }
}

impl Device {
    pub(crate) fn texture_from_capture(&self, image: Image) -> Texture2D {
        self.texture_from_image(
            image,
            TextureBind::SHADER_RESOURCE,
            TextureUsage::Default,
            super::SharedResourceAccess::READ,
        )
    }

    pub(super) fn texture_from_image(
        &self,
        image: Image,
        bind: TextureBind,
        usage: TextureUsage,
        shared_access: super::SharedResourceAccess,
    ) -> Texture2D {
        let desc = Texture2DDesc {
            width: image.width(),
            height: image.height(),
            mip_levels: 1,
            format: image.format(),
            bind,
            usage,
        };
        Texture2D {
            device: self.clone(),
            storage: TextureStorage::Owned(Rc::new(Allocation {
                on12: Default::default(),
                desc,
                levels: vec![image],
                typeless_depth: None,
                typeless_color: None,
                sample_pattern: SamplePattern::Default,
                guest_generate_mips: Some(false),
                guest_resource_clamp: false,
                layout: TextureLayout::Undefined,
                default_cpu_access: None,
                gdi_compatible: false,
                min_lod: Default::default(),
                shared: None,
                shared_handle: None,
                shared_access,
                dimension: TextureDimension::D2,
                layers: 1,
            })),
        }
    }

    pub(super) fn adopt_shared_texture(
        &self,
        shared: Rc<super::sharing::SharedTexture>,
        handle: Option<crate::direct3d::programmed::SharedToken>,
        access: super::sharing::SharedResourceAccess,
    ) -> Result<Texture2D> {
        let mut desc = shared.desc;
        if !access.writable() {
            desc.bind.0 &= TextureBind::SHADER_RESOURCE.0;
        } else if !access.readable() {
            desc.bind.0 &= !(TextureBind::SHADER_RESOURCE.0 | TextureBind::UNORDERED_ACCESS.0);
        }
        Ok(Texture2D {
            device: self.clone(),
            storage: TextureStorage::Owned(Rc::new(Allocation {
                on12: Default::default(),
                desc,
                levels: clone_images(&shared.images)?,
                typeless_depth: shared.depth,
                typeless_color: shared.family,
                sample_pattern: shared.sample_pattern,
                guest_generate_mips: shared.generate_mips,
                guest_resource_clamp: shared.resource_clamp,
                layout: shared.layout,
                default_cpu_access: None,
                gdi_compatible: shared.gdi_compatible && access.writable() && access.readable(),
                min_lod: Default::default(),
                dimension: shared.dimension,
                layers: shared.layers,
                shared: Some(shared),
                shared_handle: handle,
                shared_access: access,
            })),
        })
    }

    pub fn create_texture_2d(
        &self,
        desc: Texture2DDesc,
        initial: Option<&[TextureData<'_>]>,
    ) -> Result<Texture2D> {
        self.create_color_or_depth_2d(
            desc,
            TextureDimension::D2,
            1,
            Sampling::SINGLE,
            initial,
            None,
        )
    }

    pub fn create_texture_cube(
        &self,
        desc: Texture2DDesc,
        initial: Option<&[TextureData<'_>]>,
    ) -> Result<Texture2D> {
        self.create_color_or_depth_2d(
            desc,
            TextureDimension::Cube,
            6,
            Sampling::SINGLE,
            initial,
            None,
        )
    }

    pub fn create_multisampled_texture_2d(
        &self,
        desc: Texture2DDesc,
        sample_count: u32,
    ) -> Result<Texture2D> {
        self.create_multisampled_texture_2d_array(desc, sample_count, 1)
    }

    pub fn create_multisampled_texture_2d_array(
        &self,
        desc: Texture2DDesc,
        sample_count: u32,
        layers: u32,
    ) -> Result<Texture2D> {
        self.create_multisampled_texture_2d_with_pattern(
            desc,
            sample_count,
            layers,
            SamplePattern::Default,
        )
    }

    pub fn create_multisampled_texture_2d_with_pattern(
        &self,
        desc: Texture2DDesc,
        sample_count: u32,
        layers: u32,
        pattern: SamplePattern,
    ) -> Result<Texture2D> {
        let dimension = self.validate_2d_layers(layers, sample_count)?;
        self.validate_multisampling(desc, sample_count)?;
        self.create_color_or_depth_2d(
            desc,
            dimension,
            layers,
            Sampling {
                count: sample_count,
                pattern,
            },
            None,
            None,
        )
    }

    fn validate_2d_layers(&self, layers: u32, samples: u32) -> Result<TextureDimension> {
        self.dxgi_device().check_live()?;
        self.validate_texture_layers(layers)?;
        if layers > 1
            && self
                .feature_level()
                .is_some_and(|level| level < FeatureLevel::Level10_0)
        {
            return Err(Error::UNSUPPORTED);
        }
        Ok(match (samples == 1, layers == 1) {
            (true, true) => TextureDimension::D2,
            (true, false) => TextureDimension::D2Array,
            (false, true) => TextureDimension::D2Ms,
            (false, false) => TextureDimension::D2MsArray,
        })
    }

    fn validate_multisampling(&self, desc: Texture2DDesc, sample_count: u32) -> Result<()> {
        let roles = self.2.formats.texture_roles(desc.format);
        let wants_shader = desc.bind.contains(TextureBind::SHADER_RESOURCE);
        let color = desc.bind.contains(TextureBind::RENDER_TARGET)
            && (TextureBind::RENDER_TARGET | TextureBind::SHADER_RESOURCE).contains(desc.bind);
        if desc.mip_levels != 1
            || desc.usage != TextureUsage::Default
            || !(color || desc.bind == TextureBind::DEPTH_STENCIL)
            || !(2..=32).contains(&sample_count)
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        let available = match sample_count {
            4 => roles & super::queries::FORMAT_MULTISAMPLE_RENDERTARGET != 0,
            8 => {
                self.feature_level()
                    .is_none_or(|level| level > FeatureLevel::Level9_3)
                    && self.2.formats.supports_eight(desc.format)
            }
            _ => false,
        };
        if !available
            || wants_shader
                && (roles & super::queries::FORMAT_MULTISAMPLE_LOAD == 0
                    || self
                        .feature_level()
                        .is_some_and(|level| level <= FeatureLevel::Level9_3))
        {
            return Err(Error::UNSUPPORTED);
        }
        Ok(())
    }

    pub(crate) fn create_single_sample_texture_2d_with_pattern(
        &self,
        desc: Texture2DDesc,
        layers: u32,
        cube: bool,
        pattern: SamplePattern,
        initial: Option<&[TextureData<'_>]>,
    ) -> Result<Texture2D> {
        use TextureDimension as Shape;
        self.validate_texture_layers(layers)?;
        let dimension = match (layers, cube) {
            (1, false) => Shape::D2,
            (_, false) => Shape::D2Array,
            (6, true) => Shape::Cube,
            (layers, true) if layers.is_multiple_of(6) => Shape::CubeArray,
            _ => return Err(Error::INVALID_ARGUMENT),
        };
        self.create_color_or_depth_2d(
            desc,
            dimension,
            layers,
            Sampling { count: 1, pattern },
            initial,
            None,
        )
    }

    fn prepare_texture_2d(
        &self,
        mut desc: Texture2DDesc,
        dimension: TextureDimension,
        layers: u32,
        sampling: Sampling,
        initial: Option<&[TextureData<'_>]>,
        typeless_depth: Option<DepthTextureFormat>,
    ) -> Result<Allocation> {
        self.dxgi_device().check_live()?;
        let Sampling {
            count: samples,
            pattern,
        } = sampling;
        if pattern != SamplePattern::Default {
            if !matches!(samples, 1 | 4 | 8) {
                return Err(Error::INVALID_ARGUMENT);
            }
            use super::queries::{FORMAT_DEPTH_STENCIL, FORMAT_RENDER_TARGET};
            if self
                .feature_level()
                .is_some_and(|level| level < FeatureLevel::Level10_1)
                || samples == 1
                    && self.2.formats.texture_roles(desc.format)
                        & (FORMAT_RENDER_TARGET | FORMAT_DEPTH_STENCIL)
                        == 0
            {
                return Err(Error::UNSUPPORTED);
            }
        }
        let cube = matches!(
            dimension,
            TextureDimension::Cube | TextureDimension::CubeArray
        );
        let one_dimensional = matches!(dimension, TextureDimension::D1 | TextureDimension::D1Array);
        if desc.width == 0 || desc.height == 0 || cube && desc.width != desc.height {
            return Err(Error::INVALID_ARGUMENT);
        }
        let full_chain = u32::BITS - desc.width.max(desc.height).leading_zeros();
        if desc.mip_levels == 0 {
            desc.mip_levels = full_chain;
        }
        if desc.mip_levels > full_chain
            || initial.is_some_and(|levels| levels.len() != (desc.mip_levels * layers) as usize)
            || desc.usage == TextureUsage::Immutable
                && (initial.is_none() || desc.bind.contains(TextureBind::RENDER_TARGET))
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        let staging = matches!(desc.usage, TextureUsage::Staging(_));
        if desc.bind.contains(TextureBind::UNORDERED_ACCESS)
            && (desc.usage != TextureUsage::Default || samples != 1)
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        if staging && desc.bind.0 != 0
            || desc.usage == TextureUsage::Dynamic
                && (desc.bind != TextureBind::SHADER_RESOURCE
                    || desc.mip_levels != 1
                    || !matches!(dimension, TextureDimension::D1 | TextureDimension::D2))
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        let mut max_extent = self.context_state().limits.texture_2d;
        if let Some(level) = self.feature_level() {
            let requirements = level.minimum_limits();
            max_extent = max_extent.min(if cube {
                requirements.texture_cube
            } else {
                requirements.texture_2d
            });
            if level <= FeatureLevel::Level9_3
                && (desc.bind.0 == 0 && !staging
                    || (desc.mip_levels > 1 || cube)
                        && (!desc.width.is_power_of_two() || !desc.height.is_power_of_two()))
            {
                return Err(Error::INVALID_ARGUMENT);
            }
        }
        if desc.width > max_extent || desc.height > max_extent {
            return Err(Error::UNSUPPORTED);
        }
        let depth_shape = if cube {
            super::queries::FORMAT_TEXTURECUBE
        } else {
            0
        } | if desc.mip_levels > 1 {
            super::queries::FORMAT_MIP
        } else {
            0
        };
        match desc.format {
            PixelFormat::Video(video) => {
                self.validate_video_texture(desc, video, dimension, samples, pattern)?;
            }
            format
                if format.rgba8_target()
                    && (!cube
                        || !matches!(format, PixelFormat::A8Unorm | PixelFormat::Rg8Unorm)
                        || self
                            .feature_level()
                            .is_none_or(|level| level >= FeatureLevel::Level10_0))
                    && (TextureBind::SHADER_RESOURCE
                        | TextureBind::RENDER_TARGET
                        | TextureBind::UNORDERED_ACCESS)
                        .contains(desc.bind)
                    && (!desc.bind.contains(TextureBind::UNORDERED_ACCESS)
                        || self.supports_texture_unordered_access(format)) => {}
            PixelFormat::Typed(TypedFormat::Rgb10A2XrBias) => {
                if !matches!(dimension, TextureDimension::D2 | TextureDimension::D2Array)
                    || samples != 1
                    || desc.mip_levels != 1
                    || !self.supports_typed_2d(desc, dimension)
                {
                    return Err(Error::UNSUPPORTED);
                }
            }
            PixelFormat::Typed(_) if staging || self.supports_typed_2d(desc, dimension) => {}
            PixelFormat::Compressed(format)
                if !one_dimensional
                    && compressed_available(self.feature_level(), format)
                    && desc.width.is_multiple_of(4)
                    && desc.height.is_multiple_of(4)
                    && TextureBind::SHADER_RESOURCE.contains(desc.bind)
                    && desc.usage != TextureUsage::Dynamic => {}
            PixelFormat::PackedRgb(_)
                if self
                    .feature_level()
                    .is_none_or(|level| level >= FeatureLevel::Level10_0)
                    && self.2.formats.texture_roles(desc.format)
                        & crate::direct3d11::queries::FORMAT_TEXTURE2D
                        != 0
                    && desc.width.is_multiple_of(2)
                    && TextureBind::SHADER_RESOURCE.contains(desc.bind) => {}
            format
                if format.attachment_depth()
                    && samples == 1
                    && staging
                    && self.2.formats.texture_roles(format)
                        & super::queries::FORMAT_CPU_LOCKABLE
                        != 0 => {}
            format
                if format.attachment_depth()
                    && self.supports_depth_format(format)
                    && (typeless_depth.is_some()
                        || desc.bind == TextureBind::DEPTH_STENCIL
                            && (depth_shape == 0
                                || self.2.formats.texture_roles(format) & depth_shape
                                    == depth_shape
                                    && self
                                        .feature_level()
                                        .is_none_or(|level| level >= FeatureLevel::Level10_0)))
                    && desc.usage == TextureUsage::Default
                    && initial.is_none() => {}
            _ => return Err(Error::UNSUPPORTED),
        }

        Ok(Allocation {
            on12: Default::default(),
            desc,
            levels: Vec::new(),
            typeless_depth,
            typeless_color: None,
            sample_pattern: pattern,
            guest_generate_mips: None,
            guest_resource_clamp: false,
            layout: TextureLayout::Undefined,
            default_cpu_access: None,
            gdi_compatible: false,
            min_lod: Default::default(),
            shared: None,
            shared_handle: None,
            shared_access: super::sharing::SharedResourceAccess::READ_WRITE,
            dimension,
            layers,
        })
    }

    pub(super) fn wrap_texture(
        &self,
        desc: Texture2DDesc,
        texture: &crate::direct3d::d3d12::Texture,
        misc: u32,
        lease: Rc<super::on12::Wrapped>,
    ) -> Result<Texture2D> {
        let layers = texture.layout().layers;
        let count = texture.sample_count();
        let (generate, clamp) = mip_options(misc, desc.bind, desc.usage, count)?;
        let cube = misc & TEXTURE_CUBE != 0;
        if cube && (texture.layout().dimension != 3 || count != 1 || !layers.is_multiple_of(6)) {
            return Err(Error::INVALID_ARGUMENT);
        }
        let mut allocation = if texture.layout().dimension == 4 {
            self.prepare_texture_3d(
                Texture3DDesc {
                    width: desc.width,
                    height: desc.height,
                    depth: layers,
                    mip_levels: desc.mip_levels,
                    format: desc.format,
                    bind: desc.bind,
                    usage: desc.usage,
                },
                None,
            )?
        } else {
            let dimension = if cube {
                self.validate_texture_layers(layers)?;
                if layers == 6 {
                    TextureDimension::Cube
                } else {
                    if self
                        .feature_level()
                        .is_some_and(|level| level < FeatureLevel::Level10_1)
                    {
                        return Err(Error::UNSUPPORTED);
                    }
                    TextureDimension::CubeArray
                }
            } else if texture.layout().dimension == 2 {
                self.validate_1d_layers(desc.format, layers)?
            } else {
                self.validate_2d_layers(layers, count)?
            };
            if count != 1 {
                self.validate_multisampling(desc, count)?;
            }
            let sampling = Sampling {
                count,
                pattern: texture.sample_pattern(),
            };
            // The native image is typed for attachment access. Preserve
            // the resource family separately for depth/stencil SRVs and GetDesc.
            let family = if desc.format.attachment_depth()
                && DepthTextureFormat::from_dxgi(texture.dxgi_format()).is_some()
            {
                Some(self.validate_typeless_depth(desc, dimension, count)?)
            } else {
                None
            };
            self.prepare_texture_2d(desc, dimension, layers, sampling, None, family)?
        };
        let images = texture.interop_images();
        allocation
            .levels
            .try_reserve_exact(images.len())
            .map_err(|_| Error::OUT_OF_MEMORY)?;
        allocation.levels.extend(images.cloned());
        if !desc.format.attachment_depth() {
            allocation.set_color_family(ColorFamily::from_dxgi(texture.dxgi_format()));
        }
        allocation.guest_generate_mips = Some(generate);
        allocation.guest_resource_clamp = clamp;
        allocation.on12 = lease.into();
        Ok(Texture2D {
            device: self.clone(),
            storage: TextureStorage::Owned(Rc::new(allocation)),
        })
    }

    fn create_color_or_depth_2d(
        &self,
        desc: Texture2DDesc,
        dimension: TextureDimension,
        layers: u32,
        sampling: Sampling,
        initial: Option<&[TextureData<'_>]>,
        typeless_depth: Option<DepthTextureFormat>,
    ) -> Result<Texture2D> {
        let mut allocation =
            self.prepare_texture_2d(desc, dimension, layers, sampling, initial, typeless_depth)?;
        let desc = allocation.desc;
        let samples = sampling.count;
        let one_dimensional = matches!(dimension, TextureDimension::D1 | TextureDimension::D1Array);
        let planes = match desc.format {
            PixelFormat::Video(format) => format.plane_count(),
            _ => 1,
        };
        allocation
            .levels
            .try_reserve_exact((desc.mip_levels * layers) as usize * planes)
            .map_err(|_| Error::OUT_OF_MEMORY)?;
        if let PixelFormat::Video(format) = desc.format {
            allocation.allocate_video_planes(format, initial)?;
            self.0.charge_images(&allocation.levels)?;
            return Ok(Texture2D {
                device: self.clone(),
                storage: TextureStorage::Owned(Rc::new(allocation)),
            });
        }
        for mip in 0..desc.mip_levels {
            let width = (desc.width >> mip).max(1);
            let height = (desc.height >> mip).max(1);
            for face in 0..layers {
                let data = initial.map(|data| {
                    let mut data = data[(face * desc.mip_levels + mip) as usize];
                    if one_dimensional {
                        data.row_pitch = desc.format.row_bytes(width).unwrap_or(0);
                    }
                    data
                });
                let image = if samples == 1 {
                    allocate_image(width, height, desc.format, data)?
                } else {
                    Image::gpu_surface_with_samples(width, height, desc.format, samples)
                        .map_err(image_error)?
                };
                allocation.levels.push(image);
            }
        }
        self.0.charge_images(&allocation.levels)?;
        Ok(Texture2D {
            device: self.clone(),
            storage: TextureStorage::Owned(Rc::new(allocation)),
        })
    }

    fn supports_depth_format(&self, format: PixelFormat) -> bool {
        matches!(format, PixelFormat::Z16 | PixelFormat::Z24S8)
            || self
                .feature_level()
                .is_none_or(|level| level >= FeatureLevel::Level10_0)
                && self.2.formats.texture_roles(format) & super::queries::FORMAT_DEPTH_STENCIL != 0
    }

    fn supports_typed_2d(&self, desc: Texture2DDesc, dimension: TextureDimension) -> bool {
        use super::queries::{
            FORMAT_RENDER_TARGET, FORMAT_SHADER_LOAD, FORMAT_SHADER_SAMPLE, FORMAT_TEXTURE2D,
            FORMAT_TEXTURECUBE,
        };

        let PixelFormat::Typed(format) = desc.format else {
            return false;
        };
        let mut roles = self.2.formats.texture_roles(desc.format);
        if format == TypedFormat::Rgb10A2XrBias {
            let view_roles = self
                .2
                .formats
                .texture_roles(PixelFormat::Typed(TypedFormat::Rgb10A2Unorm));
            roles |=
                view_roles & (FORMAT_SHADER_LOAD | FORMAT_SHADER_SAMPLE | FORMAT_RENDER_TARGET);
        }
        typed_available(self.feature_level(), format)
            && (TextureBind::SHADER_RESOURCE
                | TextureBind::RENDER_TARGET
                | TextureBind::UNORDERED_ACCESS)
                .contains(desc.bind)
            && (!desc.bind.contains(TextureBind::UNORDERED_ACCESS)
                || self.supports_texture_unordered_access(desc.format))
            && roles & FORMAT_TEXTURE2D != 0
            && (!desc.bind.contains(TextureBind::SHADER_RESOURCE)
                || roles & (FORMAT_SHADER_LOAD | FORMAT_SHADER_SAMPLE) != 0)
            && (!desc.bind.contains(TextureBind::RENDER_TARGET)
                || roles & FORMAT_RENDER_TARGET != 0)
            && (!matches!(
                dimension,
                TextureDimension::Cube | TextureDimension::CubeArray
            ) || roles & FORMAT_TEXTURECUBE != 0)
    }

    fn supports_texture_unordered_access(&self, format: PixelFormat) -> bool {
        self.feature_level()
            .is_none_or(|level| level >= FeatureLevel::Level11_0)
            && self.2.formats.texture_roles(format) & super::queries::FORMAT_TYPED_UAV != 0
    }
}

pub(super) fn compressed_available(level: Option<FeatureLevel>, format: CompressedFormat) -> bool {
    let minimum = if (format as u32) <= CompressedFormat::Bc3UnormSrgb as u32 {
        FeatureLevel::Level9_1
    } else if (format as u32) <= CompressedFormat::Bc5Snorm as u32 {
        FeatureLevel::Level10_0
    } else {
        FeatureLevel::Level11_0
    };
    level.is_none_or(|level| level >= minimum)
}

pub(super) fn typed_available(level: Option<FeatureLevel>, format: TypedFormat) -> bool {
    level.is_none_or(|level| {
        level >= FeatureLevel::Level10_0
            || matches!(
                format,
                TypedFormat::Rgba8Snorm | TypedFormat::Rg8Snorm | TypedFormat::Rg16Snorm
            )
    })
}

fn allocate_image(
    width: u32,
    height: u32,
    format: PixelFormat,
    data: Option<TextureData<'_>>,
) -> Result<Image> {
    match data {
        Some(data) => Rows::new(width, height, format, data)?.image(width, height, format),
        None => Image::gpu_surface(width, height, format).map_err(image_error),
    }
}

impl ImmediateContext {
    pub fn update_texture_2d(
        &self,
        renderer: &mut impl Renderer,
        texture: &Texture2D,
        mip: u32,
        region: Option<Rect>,
        data: TextureData<'_>,
    ) -> Result<()> {
        self.update_texture_2d_at_layer(renderer, texture, mip, 0, region, data)
    }

    pub fn update_texture_2d_at_layer(
        &self,
        renderer: &mut impl Renderer,
        texture: &Texture2D,
        mip: u32,
        layer: u32,
        region: Option<Rect>,
        data: TextureData<'_>,
    ) -> Result<()> {
        self.check_submission(renderer)?;
        let updates = texture_update(&self.0, texture, mip, layer, region, data)?;
        if updates[0].is_none() {
            return Ok(());
        }
        texture.check_keyed_access(true)?;
        if updates.iter().flatten().any(|(image, _, _)| image.leased()) {
            return Err(Error::INVALID_CALL);
        }
        for (image, region, rows) in updates.into_iter().flatten() {
            self.update_image(renderer, image, region, &rows)?;
        }
        Ok(())
    }

    fn update_image(
        &self,
        renderer: &mut impl Renderer,
        image: &Image,
        region: Rect,
        rows: &Rows<'_>,
    ) -> Result<()> {
        if let Some(predicate) = self.active_predication()? {
            if image.leased() {
                return Err(Error::INVALID_CALL);
            }
            let width = region.right - region.left;
            let height = region.bottom - region.top;
            let source = rows.image(width, height, image.format())?;
            return renderer
                .mutate_texture_predicated(
                    crate::graphics::modern::TextureMutation::Copy {
                        source: &source,
                        region: source.bounds(),
                        dest: image,
                        origin: [region.left, region.top],
                    },
                    &predicate,
                )
                .map_err(|error| self.0.render_error(error));
        }
        // Resident GPU uploads and earlier shader reads must retire in command order.
        self.flush(renderer)?;
        if image.tiled_resource().is_some() || !image.cpu_is_current() {
            let width = region.right - region.left;
            let height = region.bottom - region.top;
            let source = rows.image(width, height, image.format())?;
            return renderer
                .copy_rect(&source, source.bounds(), image, region.left, region.top)
                .map_err(|error| self.0.render_error(error));
        }
        write_rows(image, region, rows)
    }
}

pub(super) struct TextureUpdate {
    first: PlaneUpdate,
    second: Option<Box<PlaneUpdate>>,
    restricted_storage: Option<TextureStorage>,
}

struct PlaneUpdate {
    image: Image,
    region: Rect,
    bytes: Vec<u8>,
    row_pitch: u32,
}

impl TextureUpdate {
    pub(super) fn capture(
        device: &Device,
        texture: &Texture2D,
        mip: u32,
        layer: u32,
        region: Option<Rect>,
        data: TextureData<'_>,
    ) -> Result<Option<Self>> {
        device.dxgi_device().check_live()?;
        let [first, second] = texture_update(device, texture, mip, layer, region, data)?;
        let Some(first) = first else {
            return Ok(None);
        };
        Ok(Some(Self {
            first: PlaneUpdate::capture(first)?,
            second: second.map(PlaneUpdate::capture).transpose()?.map(Box::new),
            restricted_storage: matches!(
                &texture.storage,
                TextureStorage::Owned(allocation)
                    if allocation.shared.is_some() || !allocation.shared_access.writable()
            )
            .then(|| texture.storage.clone()),
        }))
    }

    pub(super) fn execute(
        &self,
        context: &ImmediateContext,
        renderer: &mut impl Renderer,
    ) -> Result<()> {
        if let Some(storage) = &self.restricted_storage {
            storage.check_keyed_access(context.0.context_state(), true)?;
        }
        let planes = || std::iter::once(&self.first).chain(self.second.as_deref());
        if planes().any(|plane| plane.image.leased()) {
            return Err(Error::INVALID_CALL);
        }
        for plane in planes() {
            plane.execute(context, renderer)?;
        }
        Ok(())
    }
}

impl PlaneUpdate {
    fn capture((image, region, rows): (&Image, Rect, Rows<'_>)) -> Result<Self> {
        let len = rows
            .row_bytes
            .checked_mul(rows.height)
            .ok_or(Error::OUT_OF_MEMORY)?;
        let mut bytes = Vec::new();
        bytes
            .try_reserve_exact(len)
            .map_err(|_| Error::OUT_OF_MEMORY)?;
        bytes.resize(len, 0);
        rows.copy_into(&mut bytes, rows.row_bytes);
        Ok(Self {
            image: image.clone(),
            region,
            bytes,
            row_pitch: rows.row_bytes as u32,
        })
    }

    pub(super) fn execute(
        &self,
        context: &ImmediateContext,
        renderer: &mut impl Renderer,
    ) -> Result<()> {
        let rows = Rows::new(
            self.region.right - self.region.left,
            self.region.bottom - self.region.top,
            self.image.format(),
            TextureData {
                bytes: &self.bytes,
                row_pitch: self.row_pitch,
            },
        )?;
        context.update_image(renderer, &self.image, self.region, &rows)
    }
}

type TextureUpdates<'image, 'data> = [Option<(&'image Image, Rect, Rows<'data>)>; 2];

fn texture_update<'a, 'b>(
    device: &Device,
    texture: &'a Texture2D,
    mip: u32,
    layer: u32,
    region: Option<Rect>,
    mut data: TextureData<'b>,
) -> Result<TextureUpdates<'a, 'b>> {
    if !device.same_object(&texture.device)
        || texture.desc().usage != TextureUsage::Default
        || texture.format().is_depth()
        || texture.sample_count() != 1
    {
        return Err(Error::INVALID_ARGUMENT);
    }
    let TextureStorage::Owned(allocation) = &texture.storage else {
        return Err(Error::UNSUPPORTED);
    };
    if let PixelFormat::Video(format) = texture.format() {
        return allocation.video_texture_updates(format, mip, layer, region, data);
    }
    let image = texture
        .storage
        .subresource(mip, layer)
        .ok_or(Error::INVALID_ARGUMENT)?;
    let bounds = image.bounds();
    let region = region.unwrap_or(bounds);
    if region.left >= region.right || region.top >= region.bottom {
        return Ok([None, None]);
    }
    if region.right > bounds.right || region.bottom > bounds.bottom {
        return Err(Error::INVALID_ARGUMENT);
    }
    image.region_layout(region).map_err(image_error)?;
    let width = region.right - region.left;
    let height = region.bottom - region.top;
    if texture.is_one_dimensional() {
        data.row_pitch = image
            .format()
            .row_bytes(width)
            .ok_or(Error::INVALID_ARGUMENT)?;
    }
    Ok([
        Some((
            image,
            region,
            Rows::new(width, height, image.format(), data)?,
        )),
        None,
    ])
}

fn write_rows(image: &Image, region: Rect, rows: &Rows<'_>) -> Result<()> {
    let pitch = image.pitch() as usize;
    let offset = image.region_layout(region).map_err(image_error)?.offset;
    image
        .write_region(region, |bytes| rows.copy_into(&mut bytes[offset..], pitch))
        .map_err(image_error)
}

fn row_data_len(width: u32, height: u32, format: PixelFormat, row_pitch: u32) -> Result<usize> {
    let row_bytes = format.row_bytes(width).ok_or(Error::INVALID_ARGUMENT)?;
    if row_pitch < row_bytes {
        return Err(Error::INVALID_ARGUMENT);
    }
    (format.rows(height) as usize - 1)
        .checked_mul(row_pitch as usize)
        .and_then(|last_row| last_row.checked_add(row_bytes as usize))
        .ok_or(Error::INVALID_ARGUMENT)
}

struct Rows<'a> {
    data: TextureData<'a>,
    row_bytes: usize,
    height: usize,
}

impl<'a> Rows<'a> {
    fn new(width: u32, height: u32, format: PixelFormat, data: TextureData<'a>) -> Result<Self> {
        let required = row_data_len(width, height, format, data.row_pitch)?;
        let row_bytes = format.row_bytes(width).ok_or(Error::INVALID_ARGUMENT)? as usize;
        if data.bytes.len() < required {
            return Err(Error::INVALID_ARGUMENT);
        }
        Ok(Self {
            data,
            row_bytes,
            height: format.rows(height) as usize,
        })
    }

    fn copy_into(&self, dest: &mut [u8], pitch: usize) {
        for row in 0..self.height {
            let from = row * self.data.row_pitch as usize;
            let to = row * pitch;
            dest[to..to + self.row_bytes]
                .copy_from_slice(&self.data.bytes[from..from + self.row_bytes]);
        }
    }

    fn image(&self, width: u32, height: u32, format: PixelFormat) -> Result<Image> {
        let pitch = self
            .row_bytes
            .checked_next_multiple_of(4)
            .filter(|&value| value <= u32::MAX as usize)
            .ok_or(Error::INVALID_ARGUMENT)?;
        let len = pitch
            .checked_mul(self.height)
            .ok_or(Error::INVALID_ARGUMENT)?;
        let mut contents = Vec::new();
        contents
            .try_reserve_exact(len)
            .map_err(|_| Error::OUT_OF_MEMORY)?;
        contents.resize(len, 0);
        self.copy_into(&mut contents, pitch);
        depth::reorder_depth_bytes(format, &mut contents, true);
        Image::from_bytes(width, height, format, pitch as u32, contents).map_err(image_error)
    }
}

pub(super) fn image_error(error: ImageError) -> Error {
    match error {
        ImageError::InvalidLayout => Error::INVALID_ARGUMENT,
        other => dxgi::Error::from(other).into(),
    }
}
