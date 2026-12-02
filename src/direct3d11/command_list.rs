use super::{Device, Error, ImmediateContext, RenderTargetView, Result};
use crate::graphics::Renderer;
use std::rc::Rc;

struct ClearCommand {
    view: RenderTargetView,
    color: [f32; 4],
}

pub struct DeferredContext {
    device: Device,
    clears: Vec<ClearCommand>,
}

struct Recording {
    device: Device,
    clears: Vec<ClearCommand>,
}

#[derive(Clone)]
pub struct CommandList(Rc<Recording>);

impl Device {
    pub fn create_deferred_context(&self) -> Result<DeferredContext> {
        self.dxgi_device().check_live()?;
        Ok(DeferredContext {
            device: self.clone(),
            clears: Vec::new(),
        })
    }
}

impl DeferredContext {
    pub fn device(&self) -> Device {
        self.device.clone()
    }

    pub fn clear_render_target_view(
        &mut self,
        target: &RenderTargetView,
        color: [f32; 4],
    ) -> Result<()> {
        self.device.dxgi_device().check_live()?;
        if !self.device.same_object(&target.0.device) {
            return Err(Error::INVALID_ARGUMENT);
        }
        self.clears
            .try_reserve(1)
            .map_err(|_| Error::OUT_OF_MEMORY)?;
        self.clears.push(ClearCommand {
            view: target.clone(),
            color,
        });
        Ok(())
    }

    pub fn finish_command_list(&mut self) -> Result<CommandList> {
        self.device.dxgi_device().check_live()?;
        Ok(CommandList(Rc::new(Recording {
            device: self.device.clone(),
            clears: std::mem::take(&mut self.clears),
        })))
    }
}

impl CommandList {
    pub fn device(&self) -> Device {
        self.0.device.clone()
    }

    pub fn same_object(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.0, &other.0)
    }
}

impl ImmediateContext {
    pub fn execute_command_list(
        &self,
        renderer: &mut impl Renderer,
        commands: &CommandList,
    ) -> Result<()> {
        self.0.dxgi_device().check_renderer(renderer)?;
        if !self.0.same_object(&commands.0.device) {
            return Err(Error::INVALID_ARGUMENT);
        }
        for clear in &commands.0.clears {
            self.clear_view(renderer, &clear.view, clear.color)?;
        }
        Ok(())
    }
}
