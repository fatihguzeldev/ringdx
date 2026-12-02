use super::{
    Allocation, Device, Error, FeatureLevel, Result, Texture2D, Texture3D, TextureBind,
    TextureStorage,
};
use crate::graphics::{
    Image,
    modern::{TextureDimension, TextureView},
};
use std::{ops::Range, rc::Rc};

pub(in crate::direct3d11) struct ViewState {
    pub(super) resource: Rc<Allocation>,
    mips: Range<u32>,
    pub(in crate::direct3d11) levels: Rc<[Image]>,
}

impl ViewState {
    pub(in crate::direct3d11) fn texture_view(&self) -> TextureView {
        TextureView {
            levels: self.levels.clone(),
            dimension: self.resource.dimension,
            depth_or_array_layers: self.resource.layers_at(self.mips.start),
            srgb: self.levels[0].format().is_srgb(),
        }
    }

    pub(in crate::direct3d11) fn covers(&self, image: &Image) -> bool {
        self.levels.iter().any(|level| level.id() == image.id())
    }
}

#[derive(Clone)]
pub enum TextureResource {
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
            TextureResource::Texture2D(Texture2D {
                device: self.0.clone(),
                storage: TextureStorage::Owned(allocation),
            })
        }
    }

    pub fn same_object(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.1, &other.1)
    }

    pub fn dimension(&self) -> TextureDimension {
        self.1.resource.dimension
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
        self.dxgi_device().check_live()?;
        if !self.same_object(&resource.device) {
            return Err(Error::INVALID_ARGUMENT);
        }
        let TextureStorage::Owned(owned) = &resource.storage else {
            return Err(Error::INVALID_ARGUMENT);
        };
        self.create_resource_view(owned, most_detailed_mip, mip_levels)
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
        self.create_resource_view(&texture.1, most_detailed_mip, mip_levels)
    }

    fn create_resource_view(
        &self,
        owned: &Rc<Allocation>,
        most_detailed_mip: u32,
        mip_levels: u32,
    ) -> Result<ShaderResourceView> {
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
        let levels = Rc::from(&owned.levels[owned.mip_range(most_detailed_mip..end)]);
        Ok(ShaderResourceView(
            self.clone(),
            Rc::new(ViewState {
                resource: owned.clone(),
                mips: most_detailed_mip..end,
                levels,
            }),
        ))
    }
}
