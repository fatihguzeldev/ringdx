use super::{
    Allocation, Device, Error, FeatureLevel, Result, Texture1D, Texture2D, Texture3D, TextureBind,
    TextureStorage,
};
use crate::graphics::{
    Image,
    modern::{TextureAspect, TextureDimension, TextureView},
};
use std::{ops::Range, rc::Rc};

pub(in crate::direct3d11) struct ViewState {
    pub(super) resource: Rc<Allocation>,
    mips: Range<u32>,
    layers: Range<u32>,
    dimension: TextureDimension,
    aspect: TextureAspect,
    pub(in crate::direct3d11) levels: Rc<[Image]>,
}

impl ViewState {
    pub(in crate::direct3d11) fn texture_view(&self) -> TextureView {
        TextureView {
            levels: self.levels.clone(),
            aspect: self.aspect,
            dimension: self.dimension,
            depth_or_array_layers: self.array_size(),
            srgb: self.levels[0].format().is_srgb(),
            resource_min_lod: (self.resource.min_lod.get() - self.mips.start as f32).max(0.),
            sample_pattern: self.resource.sample_pattern,
        }
    }

    pub(in crate::direct3d11) fn aspect(&self) -> TextureAspect {
        self.aspect
    }

    pub(super) fn array_size(&self) -> u32 {
        self.layers.end - self.layers.start
    }

    pub(in crate::direct3d11) fn overlaps_subresources(
        &self,
        allocation: &Rc<Allocation>,
        mip: u32,
        layers: Range<u32>,
    ) -> bool {
        self.resource.same_backing(allocation)
            && self.mips.contains(&mip)
            && (self.dimension == TextureDimension::D3
                || self.layers.start < layers.end && layers.start < self.layers.end)
    }

    pub(in crate::direct3d11) fn covers(&self, image: &Image) -> bool {
        self.levels.iter().any(|level| level.id() == image.id())
    }
}

#[derive(Clone)]
pub enum TextureResource {
    Buffer(crate::direct3d11::Buffer),
    Texture1D(Texture1D),
    Texture2D(Texture2D),
    Texture3D(Texture3D),
}

#[derive(Clone)]
pub struct ShaderResourceView(
    pub(in crate::direct3d11) Device,
    pub(in crate::direct3d11) Rc<ViewState>,
);

impl ShaderResourceView {
    pub fn device(&self) -> Device {
        self.0.clone()
    }

    pub fn resource(&self) -> TextureResource {
        let allocation = self.1.resource.clone();
        if allocation.dimension == TextureDimension::D3 {
            TextureResource::Texture3D(Texture3D(self.0.clone(), allocation))
        } else {
            let resource = Texture2D {
                device: self.0.clone(),
                storage: TextureStorage::Owned(allocation),
            };
            if resource.is_one_dimensional() {
                TextureResource::Texture1D(resource)
            } else {
                TextureResource::Texture2D(resource)
            }
        }
    }

    pub(in crate::direct3d11) fn reinterpret_color(
        &mut self,
        format: crate::graphics::PixelFormat,
    ) -> Result<()> {
        if self.1.levels[0].format() != format {
            if self.0.2.formats.texture_roles(format)
                & crate::direct3d11::queries::FORMAT_SHADER_LOAD
                == 0
            {
                return Err(Error::UNSUPPORTED);
            }
            let state = Rc::get_mut(&mut self.1).unwrap();
            state.levels = super::ColorFamily::view_images(&state.levels, format)?;
        }
        Ok(())
    }

    pub fn same_object(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.1, &other.1)
    }

    pub fn dimension(&self) -> TextureDimension {
        self.1.dimension
    }
    pub fn aspect(&self) -> TextureAspect {
        self.1.aspect
    }

    pub(crate) fn depth_view_format(&self) -> Option<u32> {
        self.1.resource.typeless_depth?.view_format(self.aspect())
    }

    pub fn first_array_layer(&self) -> u32 {
        self.1.layers.start
    }

    pub fn array_size(&self) -> u32 {
        self.1.array_size()
    }

    pub fn most_detailed_mip(&self) -> u32 {
        self.1.mips.start
    }

    pub fn mip_levels(&self) -> u32 {
        self.1.mips.end - self.1.mips.start
    }
}

impl Device {
    pub fn create_shader_resource_view(
        &self,
        resource: &Texture2D,
        most_detailed_mip: u32,
        mip_levels: u32,
    ) -> Result<ShaderResourceView> {
        if resource.format()
            == crate::graphics::PixelFormat::Typed(crate::graphics::TypedFormat::Rgb10A2XrBias)
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        self.create_plain_shader_resource_view(resource, most_detailed_mip, mip_levels)
    }

    pub(super) fn create_plain_shader_resource_view(
        &self,
        resource: &Texture2D,
        most_detailed_mip: u32,
        mip_levels: u32,
    ) -> Result<ShaderResourceView> {
        self.dxgi_device().check_live()?;
        if !self.same_object(&resource.device) {
            return Err(Error::INVALID_ARGUMENT);
        }
        let TextureStorage::Owned(owned) = &resource.storage else {
            return Err(Error::INVALID_ARGUMENT);
        };
        self.create_resource_view(
            owned,
            owned.dimension,
            most_detailed_mip,
            mip_levels,
            None,
            TextureAspect::Color,
        )
    }

    pub fn create_depth_shader_resource_view(
        &self,
        resource: &Texture2D,
        aspect: TextureAspect,
        most_detailed_mip: u32,
        mip_levels: u32,
    ) -> Result<ShaderResourceView> {
        self.dxgi_device().check_live()?;
        if !self.same_object(&resource.device) || aspect == TextureAspect::Color {
            return Err(Error::INVALID_ARGUMENT);
        }
        let TextureStorage::Owned(owned) = &resource.storage else {
            return Err(Error::INVALID_ARGUMENT);
        };
        self.create_resource_view(
            owned,
            owned.dimension,
            most_detailed_mip,
            mip_levels,
            None,
            aspect,
        )
    }

    pub fn create_depth_shader_resource_view_at_layers(
        &self,
        resource: &Texture2D,
        dimension: TextureDimension,
        most_detailed_mip: u32,
        mip_levels: u32,
        layers: Range<u32>,
        aspect: TextureAspect,
    ) -> Result<ShaderResourceView> {
        self.dxgi_device().check_live()?;
        if !self.same_object(&resource.device) || aspect == TextureAspect::Color {
            return Err(Error::INVALID_ARGUMENT);
        }
        let TextureStorage::Owned(owned) = &resource.storage else {
            return Err(Error::INVALID_ARGUMENT);
        };
        self.create_resource_view(
            owned,
            dimension,
            most_detailed_mip,
            mip_levels,
            Some(layers),
            aspect,
        )
    }

    pub fn create_shader_resource_view_at_layers(
        &self,
        resource: &Texture2D,
        dimension: TextureDimension,
        most_detailed_mip: u32,
        mip_levels: u32,
        first_array_layer: u32,
        array_size: u32,
    ) -> Result<ShaderResourceView> {
        if resource.format()
            == crate::graphics::PixelFormat::Typed(crate::graphics::TypedFormat::Rgb10A2XrBias)
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        self.create_shader_resource_view_with_layers(
            resource,
            dimension,
            most_detailed_mip,
            mip_levels,
            first_array_layer,
            array_size,
        )
    }

    pub(in crate::direct3d11) fn create_shader_resource_view_with_layers(
        &self,
        resource: &Texture2D,
        dimension: TextureDimension,
        most_detailed_mip: u32,
        mip_levels: u32,
        first_array_layer: u32,
        array_size: u32,
    ) -> Result<ShaderResourceView> {
        self.dxgi_device().check_live()?;
        if !self.same_object(&resource.device) {
            return Err(Error::INVALID_ARGUMENT);
        }
        let TextureStorage::Owned(owned) = &resource.storage else {
            return Err(Error::INVALID_ARGUMENT);
        };
        let end = first_array_layer
            .checked_add(array_size)
            .ok_or(Error::INVALID_ARGUMENT)?;
        self.create_resource_view(
            owned,
            dimension,
            most_detailed_mip,
            mip_levels,
            Some(first_array_layer..end),
            TextureAspect::Color,
        )
    }

    pub fn create_volume_shader_resource_view(
        &self,
        texture: &Texture3D,
        most_detailed_mip: u32,
        mip_levels: u32,
    ) -> Result<ShaderResourceView> {
        self.dxgi_device().check_live()?;
        if !self.same_object(&texture.0) {
            return Err(Error::INVALID_ARGUMENT);
        }
        self.create_resource_view(
            &texture.1,
            TextureDimension::D3,
            most_detailed_mip,
            mip_levels,
            None,
            TextureAspect::Color,
        )
    }

    fn create_resource_view(
        &self,
        owned: &Rc<Allocation>,
        dimension: TextureDimension,
        most_detailed_mip: u32,
        mip_levels: u32,
        array_layers: Option<Range<u32>>,
        aspect: TextureAspect,
    ) -> Result<ShaderResourceView> {
        let compatible_aspect = owned
            .typeless_depth
            .map_or(aspect == TextureAspect::Color, |format| {
                format.view_format(aspect).is_some()
            });
        if !compatible_aspect {
            return Err(Error::INVALID_ARGUMENT);
        }
        let end = if mip_levels == u32::MAX {
            owned.desc.mip_levels
        } else {
            most_detailed_mip
                .checked_add(mip_levels)
                .ok_or(Error::INVALID_ARGUMENT)?
        };
        if !owned.desc.bind.contains(TextureBind::SHADER_RESOURCE)
            || most_detailed_mip >= end
            || end > owned.desc.mip_levels
            || self.feature_level().is_some_and(|level| {
                level <= FeatureLevel::Level9_3 && end != owned.desc.mip_levels
            })
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        if dimension == TextureDimension::CubeArray
            && self
                .feature_level()
                .is_some_and(|level| level < FeatureLevel::Level10_1)
        {
            return Err(Error::UNSUPPORTED);
        }
        let layers_at_base = owned.layers_at(most_detailed_mip);
        let layers = array_layers.unwrap_or(0..layers_at_base);
        let count = layers.end.saturating_sub(layers.start);
        let downlevel = self
            .feature_level()
            .is_some_and(|level| level <= FeatureLevel::Level9_3);
        if count == 0
            || layers.end > layers_at_base
            || downlevel && (layers.start != 0 || count != layers_at_base)
            || !compatible_view(owned.dimension, dimension, &layers)
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        let levels = if count == layers_at_base {
            Rc::from(&owned.levels[owned.mip_range(most_detailed_mip..end)])
        } else {
            let mut selected = Vec::new();
            selected
                .try_reserve_exact(((end - most_detailed_mip) * count) as usize)
                .map_err(|_| Error::OUT_OF_MEMORY)?;
            for level in most_detailed_mip..end {
                let offset = owned.mip_offset(level);
                selected.extend_from_slice(
                    &owned.levels[offset + layers.start as usize..offset + layers.end as usize],
                );
            }
            selected.into()
        };
        Ok(ShaderResourceView(
            self.clone(),
            Rc::new(ViewState {
                resource: owned.clone(),
                mips: most_detailed_mip..end,
                layers,
                dimension,
                aspect,
                levels,
            }),
        ))
    }
}

fn compatible_view(
    resource: TextureDimension,
    view: TextureDimension,
    layers: &Range<u32>,
) -> bool {
    use TextureDimension as D;
    match (resource, view) {
        (D::D1, D::D1 | D::D1Array)
        | (D::D1Array, D::D1Array)
        | (D::D2, D::D2 | D::D2Array)
        | (D::D2Array | D::Cube | D::CubeArray, D::D2Array)
        | (D::D3, D::D3)
        | (D::D2Ms, D::D2Ms | D::D2MsArray)
        | (D::D2MsArray, D::D2MsArray) => true,
        (D::Cube | D::CubeArray, D::Cube) => {
            layers.start.is_multiple_of(6) && layers.end - layers.start == 6
        }
        (D::Cube | D::CubeArray, D::CubeArray) => {
            layers.start.is_multiple_of(6) && layers.end.is_multiple_of(6)
        }
        _ => false,
    }
}
