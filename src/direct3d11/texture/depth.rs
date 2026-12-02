use super::{Device, Error, Result, Texture2D, TextureBind};
use crate::direct3d11::AttachmentState;
use std::rc::Rc;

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

    pub fn same_object(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.1, &other.1)
    }
}

impl Device {
    pub fn create_depth_stencil_view(
        &self,
        resource: &Texture2D,
        mip: u32,
    ) -> Result<DepthStencilView> {
        self.dxgi_device().check_live()?;
        if !self.same_object(&resource.device)
            || !resource.desc().bind.contains(TextureBind::DEPTH_STENCIL)
            || mip >= resource.desc().mip_levels
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        Ok(DepthStencilView(
            self.clone(),
            Rc::new(AttachmentState {
                resource: resource.storage.clone(),
                mip,
            }),
        ))
    }
}
