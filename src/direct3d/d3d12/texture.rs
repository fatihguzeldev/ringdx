use super::{
    Device, Error, ResourceState, Result,
    state::{Class, Tracking},
};
use crate::{
    dxgi,
    graphics::{Image, PixelFormat, Renderer},
};
use std::rc::Rc;

pub(super) struct Color {
    pub device: dxgi::Device,
    pub image: Image,
    pub tracking: Tracking,
}

/// Only the public resource retains DXGI's resize lease. Recorded commands keep
/// the actual fixed-index image, even across a subsequent resize.
#[derive(Clone)]
pub struct Texture {
    pub(super) color: Rc<Color>,
    lease: Option<dxgi::BackBuffer>,
}

impl Device {
    pub fn texture_from_back_buffer(&self, buffer: dxgi::BackBuffer) -> Result<Texture> {
        self.check_live()?;
        if !buffer.device().same_device(self.dxgi_device()) || !buffer.render_target() {
            return Err(Error::INVALID_ARGUMENT);
        }
        let state = buffer.d3d12_state().ok_or(Error::INVALID_ARGUMENT)?;
        Ok(Texture {
            color: Rc::new(Color {
                device: buffer.device().clone(),
                image: buffer.image().clone(),
                tracking: Tracking::back_buffer(state),
            }),
            lease: Some(buffer),
        })
    }

    pub fn create_render_target(
        &self,
        width: u32,
        height: u32,
        format: PixelFormat,
        initial: ResourceState,
    ) -> Result<Texture> {
        self.check_live()?;
        if width == 0 || height == 0 || width.max(height) > self.texture_limit() {
            return Err(Error::INVALID_ARGUMENT);
        }
        if !matches!(format, PixelFormat::Abgr8888 | PixelFormat::Argb8888) {
            return Err(Error::UNSUPPORTED);
        }
        let tracking = Tracking::new(Class::Color, initial)?;
        let bytes = u64::from(width)
            .checked_mul(u64::from(height) * 4)
            .ok_or(Error::OUT_OF_MEMORY)?;
        let charge = self.dxgi_device().adapter().charge(self.process(), bytes)?;
        let image = Image::gpu_surface(width, height, format).map_err(dxgi::Error::from)?;
        image.set_charge(Some(charge));
        Ok(Texture {
            color: Rc::new(Color {
                device: self.dxgi_device().clone(),
                image,
                tracking,
            }),
            lease: None,
        })
    }
}

impl Texture {
    pub fn state(&self) -> ResourceState {
        self.color.tracking.state()
    }

    pub fn same_object(&self, other: &Self) -> bool {
        match (&self.lease, &other.lease) {
            (Some(first), Some(second)) => first.same_object(second),
            _ => Rc::ptr_eq(&self.color, &other.color),
        }
    }

    pub fn extent(&self) -> [u32; 2] {
        [self.color.image.width(), self.color.image.height()]
    }

    pub async fn read_pixels(&self, renderer: &mut impl Renderer) -> Result<Vec<u8>> {
        self.color.device.check_renderer(renderer)?;
        let image = &self.color.image;
        renderer.synchronize_image(image).await?;
        self.color.device.check_live()?;
        image
            .try_read(<[u8]>::to_vec)
            .map_err(|e| dxgi::Error::from(e).into())
    }
}
