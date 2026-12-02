use super::{Device, Error, ImmediateContext, Result, Texture2D, TextureBind};
use crate::{direct3d11::AttachmentState, graphics::Renderer};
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
                layer: 0,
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
            || depth.is_some_and(f32::is_nan)
            || stencil.is_some() && !view.1.image().format().has_stencil()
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
