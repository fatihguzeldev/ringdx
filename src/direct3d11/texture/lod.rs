use super::{
    Allocation, Device, Error, ImmediateContext, Result, TextureBind, TextureResource,
    TextureStorage,
};

impl TextureResource {
    fn allocation_and_device(&self) -> Option<(&Allocation, &Device)> {
        match self {
            Self::Buffer(_) => None,
            Self::Texture1D(texture) | Self::Texture2D(texture) => match &texture.storage {
                TextureStorage::Owned(allocation) => Some((allocation, &texture.device)),
                _ => None,
            },
            Self::Texture3D(texture) => Some((&texture.1, &texture.0)),
        }
    }

    pub(in crate::direct3d11) fn allows_guest_min_lod(&self) -> bool {
        self.allocation_and_device()
            .is_some_and(|(allocation, _)| allocation.guest_resource_clamp)
    }

    pub(in crate::direct3d11) fn same_allocation(&self, other: &Self) -> bool {
        self.allocation_and_device()
            .zip(other.allocation_and_device())
            .is_some_and(|((a, _), (b, _))| a.same_backing(b))
    }

    fn lod_allocation(&self, device: &Device) -> Result<&Allocation> {
        device.dxgi_device().check_live()?;
        let (allocation, owner) = self
            .allocation_and_device()
            .ok_or(Error::INVALID_ARGUMENT)?;
        if !owner.same_object(device)
            || allocation.levels[0].sample_count() != 1
            || !allocation.desc.bind.contains(TextureBind::SHADER_RESOURCE)
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        Ok(allocation)
    }
}

impl ImmediateContext {
    fn validated_lod_allocation<'a>(
        &self,
        texture: &'a TextureResource,
        lod: f32,
    ) -> Result<&'a Allocation> {
        let allocation = texture.lod_allocation(&self.0)?;
        if !(0. ..=allocation.desc.mip_levels as f32).contains(&lod) {
            return Err(Error::INVALID_ARGUMENT);
        }
        Ok(allocation)
    }

    pub(in crate::direct3d11) fn check_resource_min_lod(
        &self,
        texture: &TextureResource,
        lod: f32,
    ) -> Result<()> {
        self.validated_lod_allocation(texture, lod).map(|_| ())
    }

    pub(in crate::direct3d11) fn apply_resource_min_lod(
        &self,
        texture: &TextureResource,
        lod: f32,
    ) -> Result<bool> {
        let allocation = self.validated_lod_allocation(texture, lod)?;
        let changed = allocation.min_lod.replace(lod) != lod;
        if changed {
            self.context_state().update(|_| true);
        }
        Ok(changed)
    }

    pub fn set_resource_min_lod(&self, texture: &TextureResource, lod: f32) -> Result<()> {
        self.apply_resource_min_lod(texture, lod).map(|_| ())
    }

    pub fn resource_min_lod(&self, texture: &TextureResource) -> Result<f32> {
        Ok(texture.lod_allocation(&self.0)?.min_lod.get())
    }
}
