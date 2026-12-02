use super::{Device, Error, ImmediateContext, OUTPUTS, Result};
use crate::{
    direct3d11::{Texture2D, TextureBind, TextureStorage, queries},
    graphics::{Image, PixelFormat, modern::TextureDimension},
};
use std::rc::Rc;

pub(super) struct TypedView {
    texture: TextureStorage,
    pub(super) image: Image,
    pub(super) dimension: TextureDimension,
    mip: u32,
}

#[derive(Clone)]
pub struct TextureUnorderedAccessView(Device, Rc<TypedView>);

impl TextureUnorderedAccessView {
    pub(in crate::direct3d11) fn weak_native(&self) -> crate::direct3d11::WeakNative {
        crate::direct3d11::weak_native(&self.1)
    }

    pub fn device(&self) -> Device {
        self.0.clone()
    }

    pub fn same_object(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.1, &other.1)
    }

    pub fn resource(&self) -> Texture2D {
        Texture2D {
            device: self.0.clone(),
            storage: self.1.texture.clone(),
        }
    }

    pub fn mip_slice(&self) -> u32 {
        self.1.mip
    }
}

impl Device {
    pub fn create_texture_unordered_access_view(
        &self,
        texture: &Texture2D,
        mip: u32,
    ) -> Result<TextureUnorderedAccessView> {
        self.check_compute()?;
        if !self.same_object(&texture.device)
            || !texture.desc().bind.contains(TextureBind::UNORDERED_ACCESS)
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        let TextureStorage::Owned(allocation) = &texture.storage else {
            return Err(Error::INVALID_ARGUMENT);
        };
        let dimension = texture.dimension();
        let image = allocation
            .subresource(mip, 0)
            .ok_or(Error::INVALID_ARGUMENT)?;
        if !matches!(dimension, TextureDimension::D1 | TextureDimension::D2)
            || !matches!(image.format(), PixelFormat::Typed(_))
            || self.2.formats.texture_roles(image.format()) & queries::FORMAT_TYPED_UAV == 0
        {
            return Err(Error::UNSUPPORTED);
        }
        Ok(TextureUnorderedAccessView(
            self.clone(),
            Rc::new(TypedView {
                texture: texture.storage.clone(),
                image: image.clone(),
                dimension,
                mip,
            }),
        ))
    }
}

impl ImmediateContext {
    pub fn set_compute_texture_unordered_access_view(
        &self,
        slot: u32,
        view: Option<&TextureUnorderedAccessView>,
    ) -> Result<()> {
        self.0.check_compute()?;
        let slot = slot as usize;
        if slot >= OUTPUTS || view.is_some_and(|view| !self.0.same_object(&view.0)) {
            return Err(Error::INVALID_ARGUMENT);
        }
        let mut state = self.context_state().bindings.borrow_mut();
        if let Some(view) = view {
            let image = &view.1.image;
            state.unbind_for_compute_write(image);
            state.compute.unbind_texture(image);
        }
        state.compute.outputs[slot] = None;
        state.compute.texture_outputs[slot] = view.map(|view| view.1.clone());
        Ok(())
    }

    pub fn compute_texture_unordered_access_view(
        &self,
        slot: u32,
    ) -> Option<TextureUnorderedAccessView> {
        let state = self.context_state().bindings.borrow();
        let view = state.compute.texture_outputs.get(slot as usize)?.clone()?;
        Some(TextureUnorderedAccessView(self.0.clone(), view))
    }
}
