use super::{Error, PixelFormat, Result, SwapChain, SwapChainDesc};
use crate::graphics::TypedFormat;

impl SwapChainDesc {
    // Canvas composition selects the same single SDR transfer per admitted format.
    pub fn color_space(&self) -> u32 {
        u32::from(self.format == PixelFormat::Typed(TypedFormat::Rgba16Float))
    }

    pub(crate) fn validate_color_space(color: u32) -> Result<()> {
        if !matches!(color, 0..=3 | 5..=25 | u32::MAX) {
            return Err(Error::INVALID_ARGUMENT);
        }
        Ok(())
    }

    pub fn check_color_space_support(&self, color: u32) -> Result<u32> {
        Self::validate_color_space(color)?;
        Ok(u32::from(color == self.color_space()))
    }
}

impl SwapChain {
    pub fn set_color_space(&mut self, color: u32) -> Result<()> {
        self.device.check_live()?;
        if self.desc.check_color_space_support(color)? == 0 {
            return Err(Error::INVALID_CALL);
        }
        Ok(())
    }

    pub fn set_hdr_metadata(&mut self, kind: u32, data: &[u8]) -> Result<()> {
        self.device.check_live()?;
        match (kind, data.len()) {
            (0, 0) => Ok(()),
            (1, 28) | (2, 72) => Err(Error::UNSUPPORTED),
            _ => Err(Error::INVALID_ARGUMENT),
        }
    }
}
