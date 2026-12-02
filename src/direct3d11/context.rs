use super::{Error, ImmediateContext, RenderTargetView, Result, TextureStorage};
use crate::graphics::DeviceLimits;
use std::{cell::RefCell, rc::Rc};

pub(super) struct ContextState {
    pub(super) bindings: RefCell<Bindings>,
    pub(super) limits: DeviceLimits,
}

#[derive(Default)]
pub(super) struct Bindings {
    // Only external child handles retain the device. The context keeps their storage alive.
    target: Option<Rc<TextureStorage>>,
}

impl ImmediateContext {
    pub fn set_render_target(&self, target: Option<&RenderTargetView>) -> Result<()> {
        self.0.dxgi_device().check_live()?;
        if target.is_some_and(|view| !self.0.same_object(&view.0)) {
            return Err(Error::INVALID_ARGUMENT);
        }
        self.0.context_state().bindings.borrow_mut().target = target.map(|view| view.1.clone());
        Ok(())
    }

    pub fn render_target(&self) -> Option<RenderTargetView> {
        let bound = self.0.context_state().bindings.borrow();
        Some(RenderTargetView(self.0.clone(), bound.target.clone()?))
    }

    pub fn clear_state(&self) -> Result<()> {
        self.0.dxgi_device().check_live()?;
        *self.0.context_state().bindings.borrow_mut() = Bindings::default();
        Ok(())
    }
}
