use super::{Device, Error, Result, TextureBinding, TextureKind, Version, state::Member};
use crate::shaders::SamplerDimension;
impl Device {
    /// ValidateDevice estimates passes on current state. No geometry or scene is required.
    pub fn validate_device(&mut self) -> Result<u32> {
        self.live()?;
        self.check_targets()
            .map_err(|_| Error::CONFLICTING_RENDER_STATE)?;
        self.draw_raster()
            .map_err(|_| Error::CONFLICTING_RENDER_STATE)?;
        if self.state.shaders[1].is_none() {
            let stages = self.state.stages()?;
            for (slot, stage) in stages.iter().take_while(|s| s.rgb & 255 > 1).enumerate() {
                if let Some(texture) = self.state.textures[slot].as_ref() {
                    self.validate_texture_state(slot, texture, stage.texture.unwrap())?;
                }
            }
        }
        for shader in self.state.shaders.iter().flatten() {
            for (register, declared) in shader.inner.sampled_registers() {
                let slot = usize::from(register)
                    + if shader.stage() == crate::shaders::ShaderStage::Vertex {
                        16
                    } else {
                        0
                    };
                let Some(texture) = &self.state.textures[slot] else {
                    continue;
                };
                let dim = declared.unwrap_or(match texture.kind() {
                    TextureKind::Texture2D => SamplerDimension::D2,
                    TextureKind::Cube => SamplerDimension::Cube,
                    TextureKind::Volume => SamplerDimension::Volume,
                });
                self.validate_texture_state(slot, texture, dim)?;
            }
        }
        Ok(1)
    }
    fn validate_texture_state(
        &self,
        slot: usize,
        t: &TextureBinding,
        dim: SamplerDimension,
    ) -> Result<()> {
        if !matches!(
            (t.kind(), dim),
            (TextureKind::Texture2D, SamplerDimension::D2)
                | (TextureKind::Cube, SamplerDimension::Cube)
                | (TextureKind::Volume, SamplerDimension::Volume)
        ) {
            return Err(Error::WRONG_TEXTURE_FORMAT);
        }
        let min = self.state.scalar(Member::Sampler(slot, 6));
        let mag = self.state.scalar(Member::Sampler(slot, 5));
        if (min == 8) != (mag == 8) {
            return Err(Error::CONFLICTING_TEXTURE_FILTER);
        }
        self.validate_sampler(slot, t, dim)
            .map_err(|_| Error::UNSUPPORTED_TEXTURE_FILTER)
    }
    pub fn get_info8(&self, id: u32, output: &mut [u8]) -> Result<bool> {
        if self.version() != Version::D3d8 || output.is_empty() {
            return Err(Error::INVALID_CALL);
        }
        let required = match id {
            4 => 16,
            5 => 8 * 44,
            6 => 8,
            _ => return Err(Error::FAIL),
        };
        if output.len() < required {
            return Err(Error::INVALID_CALL);
        }
        Ok(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        direct3d::programmed::{Factory, Pool, PresentationParameters, Usage},
        graphics::PixelFormat,
    };
    #[test]
    fn validation_reports_the_failing_stage_without_submitting_a_draw() {
        let mut d = Factory::new(Version::D3d9)
            .create_device(
                1,
                1,
                PresentationParameters::windowed(4, 4, PixelFormat::Argb8888),
            )
            .unwrap();
        assert_eq!(d.validate_device(), Ok(1));
        let texture = d
            .create_texture(
                TextureKind::Texture2D,
                1,
                1,
                1,
                1,
                PixelFormat::Argb8888,
                Usage(0),
                Pool::Managed,
            )
            .unwrap();
        d.set_texture(0, Some(&texture)).unwrap();
        d.set_stage_state(2, 4, 99).unwrap();
        assert_eq!(d.validate_device(), Ok(1));
        d.set_stage_state(0, 4, 99).unwrap();
        assert_eq!(d.validate_device(), Err(Error::UNSUPPORTED_ALPHA_OPERATION));
        d.set_stage_state(0, 4, 2).unwrap();
        d.set_sampler_state(0, 5, 8).unwrap();
        assert_eq!(d.validate_device(), Err(Error::CONFLICTING_TEXTURE_FILTER));
        d.set_sampler_state(0, 5, 1).unwrap();
        assert_eq!(d.validate_device(), Ok(1));
    }
}
