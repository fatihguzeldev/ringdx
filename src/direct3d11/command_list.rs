use super::{
    Buffer, Device, Error, ImmediateContext, RenderTargetView, Result, Texture2D, TextureData,
    texture::TextureUpdate,
};
use crate::graphics::{Rect, Renderer};
use std::rc::Rc;

enum Command {
    Clear(RenderTargetView, [f32; 4]),
    UpdateBuffer(Buffer, Rc<[u8]>),
    UpdateTexture(TextureUpdate),
}

pub struct DeferredContext {
    device: Device,
    commands: Vec<Command>,
}

struct Recording {
    device: Device,
    commands: Vec<Command>,
}

#[derive(Clone)]
pub struct CommandList(Rc<Recording>);

impl Device {
    pub fn create_deferred_context(&self) -> Result<DeferredContext> {
        self.dxgi_device().check_live()?;
        Ok(DeferredContext {
            device: self.clone(),
            commands: Vec::new(),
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
        if !self.device.same_object(&target.0) {
            return Err(Error::INVALID_ARGUMENT);
        }
        self.record(Command::Clear(target.clone(), color))
    }

    pub fn update_buffer(&mut self, buffer: &Buffer, bytes: &[u8]) -> Result<()> {
        let snapshot = buffer.capture_update(&self.device, bytes)?;
        self.record(Command::UpdateBuffer(buffer.clone(), snapshot))
    }

    pub fn update_texture_2d(
        &mut self,
        texture: &Texture2D,
        mip: u32,
        region: Option<Rect>,
        data: TextureData<'_>,
    ) -> Result<()> {
        self.update_texture_2d_at_layer(texture, mip, 0, region, data)
    }

    pub fn update_texture_2d_at_layer(
        &mut self,
        texture: &Texture2D,
        mip: u32,
        layer: u32,
        region: Option<Rect>,
        data: TextureData<'_>,
    ) -> Result<()> {
        if let Some(update) =
            TextureUpdate::capture(&self.device, texture, mip, layer, region, data)?
        {
            self.record(Command::UpdateTexture(update))?;
        }
        Ok(())
    }

    fn record(&mut self, command: Command) -> Result<()> {
        self.commands
            .try_reserve(1)
            .map_err(|_| Error::OUT_OF_MEMORY)?;
        self.commands.push(command);
        Ok(())
    }

    pub fn finish_command_list(&mut self) -> Result<CommandList> {
        self.device.dxgi_device().check_live()?;
        Ok(CommandList(Rc::new(Recording {
            device: self.device.clone(),
            commands: std::mem::take(&mut self.commands),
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
        for command in &commands.0.commands {
            match command {
                Command::Clear(view, color) => self.clear_view(renderer, view, *color)?,
                Command::UpdateBuffer(buffer, data) => self.apply_update(buffer, data.clone())?,
                Command::UpdateTexture(update) => update.execute(self, renderer)?,
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
