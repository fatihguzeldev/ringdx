use super::{Device, Error, ImmediateContext, Result, Texture2D, TextureUsage, image_error};
use crate::{
    direct3d11::MapMode,
    graphics::{ImageMapping, Renderer},
};

pub struct TextureMapping {
    device: Device,
    native: ImageMapping,
    mode: MapMode,
    row_pitch: u32,
}

impl TextureMapping {
    pub fn row_pitch(&self) -> u32 {
        self.row_pitch
    }

    pub fn bytes(&self) -> Option<&[u8]> {
        matches!(self.mode, MapMode::Read | MapMode::ReadWrite).then(|| self.native.bytes())
    }

    pub fn bytes_mut(&mut self) -> Option<&mut [u8]> {
        (self.mode != MapMode::Read).then(|| self.native.bytes_mut())
    }

    pub fn unmap(self) -> Result<()> {
        self.device.dxgi_device().check_live()?;
        if self.mode == MapMode::Read {
            return Ok(());
        }
        self.native.commit().map_err(image_error)
    }
}

impl ImmediateContext {
    pub async fn map_texture_2d(
        &self,
        renderer: &mut impl Renderer,
        texture: &Texture2D,
        mip: u32,
        layer: u32,
        mode: MapMode,
    ) -> Result<TextureMapping> {
        self.map_texture_2d_with_flags(renderer, texture, mip, layer, mode, false)
            .await
    }

    pub(in crate::direct3d11) async fn map_texture_2d_with_flags(
        &self,
        renderer: &mut impl Renderer,
        texture: &Texture2D,
        mip: u32,
        layer: u32,
        mode: MapMode,
        do_not_wait: bool,
    ) -> Result<TextureMapping> {
        self.0.dxgi_device().check_renderer(renderer)?;
        let allowed = match texture.desc().usage {
            TextureUsage::Dynamic => mode == MapMode::WriteDiscard,
            TextureUsage::Staging(access) => access.permits(mode),
            _ => false,
        };
        if !allowed || !self.0.same_object(&texture.device) {
            return Err(Error::INVALID_ARGUMENT);
        }
        let image = texture
            .storage
            .subresource(mip, layer)
            .ok_or(Error::INVALID_ARGUMENT)?;
        if image.leased() {
            return Err(Error::INVALID_CALL);
        }
        let discard = mode == MapMode::WriteDiscard;
        if discard {
            self.flush(renderer)?;
        } else if !image.cpu_is_current() {
            if do_not_wait {
                return Err(Error::WAS_STILL_DRAWING);
            }
            renderer
                .synchronize_image(image)
                .await
                .map_err(|error| self.0.render_error(error))?;
            self.0.dxgi_device().check_live()?;
        }
        let native = image
            .lock_region(image.bounds(), discard)
            .map_err(image_error)?;
        self.context_state().texture_mapped(image);
        Ok(TextureMapping {
            device: self.0.clone(),
            native,
            mode,
            row_pitch: image.pitch(),
        })
    }
}
