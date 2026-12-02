use crate::{
    dxgi,
    graphics::{Clear, Image, PixelFormat, RenderError, Renderer},
};
use std::rc::Rc;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Error(pub u32);
pub type Result<T> = std::result::Result<T, Error>;

impl Error {
    pub const INVALID_ARGUMENT: Self = Self(0x80070057);
    pub const OUT_OF_MEMORY: Self = Self(0x8007000e);
    pub const INVALID_CALL: Self = Self(0x887a0001);
    pub const UNSUPPORTED: Self = Self(0x887a0004);
    pub const DEVICE_REMOVED: Self = Self(0x887a0005);
    pub const WAS_STILL_DRAWING: Self = Self(0x887a000a);
}

impl From<dxgi::Error> for Error {
    fn from(error: dxgi::Error) -> Self {
        Self(error.0)
    }
}

#[derive(Clone)]
pub struct Device(dxgi::Device);

impl Device {
    pub fn new(adapter: dxgi::Adapter, renderer: &impl Renderer) -> Self {
        Self(dxgi::Device::new(adapter, renderer))
    }

    pub fn same_object(&self, other: &Self) -> bool {
        self.0.same_device(&other.0)
    }

    pub fn dxgi_device(&self) -> &dxgi::Device {
        &self.0
    }

    pub fn immediate_context(&self) -> ImmediateContext {
        ImmediateContext(self.clone())
    }

    fn render_error(&self, error: RenderError) -> Error {
        if error == RenderError::InvalidCall {
            Error::INVALID_ARGUMENT
        } else {
            self.0.render_error(error).into()
        }
    }

    pub fn texture_from_back_buffer(&self, buffer: dxgi::BackBuffer) -> Result<Texture2D> {
        self.0.check_live()?;
        if !self.0.same_device(buffer.device()) {
            return Err(Error::INVALID_ARGUMENT);
        }
        Ok(Texture2D {
            device: self.clone(),
            buffer,
        })
    }

    pub fn create_render_target_view(&self, resource: &Texture2D) -> Result<RenderTargetView> {
        self.0.check_live()?;
        if !self.same_object(&resource.device) || !resource.buffer.is_writable() {
            return Err(Error::INVALID_ARGUMENT);
        }
        Ok(RenderTargetView(Rc::new(resource.clone())))
    }
}

#[derive(Clone)]
pub struct Texture2D {
    device: Device,
    buffer: dxgi::BackBuffer,
}

impl Texture2D {
    pub fn device(&self) -> Device {
        self.device.clone()
    }

    pub fn same_object(&self, other: &Self) -> bool {
        self.buffer.same_object(&other.buffer)
    }

    pub fn dimensions(&self) -> (u32, u32) {
        (self.image().width(), self.image().height())
    }

    pub fn format(&self) -> PixelFormat {
        self.image().format()
    }

    fn image(&self) -> &Image {
        self.buffer.image()
    }
}

#[derive(Clone)]
pub struct RenderTargetView(Rc<Texture2D>);

impl RenderTargetView {
    pub fn resource(&self) -> Texture2D {
        self.0.as_ref().clone()
    }

    pub fn device(&self) -> Device {
        self.0.device()
    }

    pub fn same_object(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.0, &other.0)
    }
}

#[derive(Clone)]
pub struct ImmediateContext(Device);

impl ImmediateContext {
    pub fn device(&self) -> Device {
        self.0.clone()
    }

    pub fn same_object(&self, other: &Self) -> bool {
        self.0.same_object(&other.0)
    }

    pub fn clear_render_target_view(
        &self,
        renderer: &mut impl Renderer,
        target: &RenderTargetView,
        color: [f32; 4],
    ) -> Result<()> {
        self.0.dxgi_device().check_renderer(renderer)?;
        if !self.0.same_object(&target.0.device) {
            return Err(Error::INVALID_ARGUMENT);
        }
        renderer
            .clear(Clear {
                target: target.0.image(),
                depth: None,
                rects: &[],
                color: Some(color),
                z: None,
                stencil: None,
            })
            .map_err(|error| self.0.render_error(error))
    }

    pub fn flush(&self, renderer: &mut impl Renderer) -> Result<()> {
        self.0.dxgi_device().check_renderer(renderer)?;
        renderer
            .submit_pending()
            .map_err(|error| self.0.render_error(error))
    }
}
