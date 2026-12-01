use super::*;

impl Device {
    pub(super) fn capture_texture(
        &self,
        stage: &mut Stage,
        texture: &Surface,
        target: &Image,
        values: &Values,
        slot: usize,
    ) -> Result<()> {
        let config = &values.stages[slot];
        let levels = texture.descriptor().mip_levels;
        let first = config[20].max(texture.lod().unwrap_or(0)).min(levels - 1);
        let end = if config[18] == 1 { first + 1 } else { levels };
        stage.program.lod_bias_bits = if end - first > 1 { config[19] } else { 0 };
        stage.program.cube = texture.cube_face_kind().is_some();
        if stage.program.cube && (self.version != Version::V7 || stage.program.border_filter != 0) {
            return Err(Direct3dError::UNSUPPORTED);
        }
        let mut keyed = false;
        let mut capture = |face: &Surface| -> Result<()> {
            let range = if values.render[41] != 0 {
                self.execute_edits
                    .as_ref()
                    .and_then(|e| e.texture_keys.get(&face.id()))
                    .map_or_else(|| face.color_key(true).ok(), |keys| keys[0])
            } else {
                None
            };
            keyed |= range.is_some();
            let palette = if face.descriptor().format == PixelFormat::Index8 {
                Some(face.palette()?.image().clone())
            } else {
                None
            };
            for level in first..end {
                let image = if level == 0 {
                    face.texture_image()?
                } else {
                    face.mip_level(level)?.texture_image()?
                };
                if image.id() == target.id() {
                    return Err(Direct3dError::CONFLICTING_RENDER_STATE);
                }
                let input = TextureLevel {
                    image,
                    palette: palette.clone(),
                    range,
                };
                if stage.first.is_none() {
                    stage.first = Some(input);
                } else {
                    stage.rest.push(input);
                }
            }
            Ok(())
        };
        if stage.program.cube {
            for (kind, face) in texture.cube_faces() {
                capture(&face)?;
                stage.cube_faces |= (kind.caps() >> 10) as u8;
            }
        } else {
            capture(texture)?;
        }
        if keyed {
            if !stage.blend_key
                && (stage.sampler.linear_min
                    || stage.sampler.linear_mag
                    || stage.sampler.linear_mip)
            {
                return Err(Direct3dError::UNSUPPORTED);
            }
            stage.program.color_key = !stage.blend_key;
            stage.key = Some(texture::ColorKey::for_source(
                &mut self.color_keys.borrow_mut()[slot],
                &texture.backing_image()?,
            ));
        }
        Ok(())
    }
}
