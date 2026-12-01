use super::*;

impl Device {
    pub(super) fn texture_stages(&self, state: &Values, target: &Image) -> Result<[Stage; 2]> {
        let mut result: [Stage; 2] = Default::default();
        for (i, stage) in state.stages.iter().enumerate() {
            if stage[1] == 1 {
                break;
            }
            let rgb = stage_channel(stage[1], stage[2], stage[3])?;
            if matches!(stage[4], 18..=23) {
                return Err(Direct3dError::UNSUPPORTED);
            }
            let alpha = stage_channel(stage[4], stage[5], stage[6])?;
            let bound = state.textures[i].as_ref();
            let bump = matches!(stage[1], 22 | 23);
            if bump
                && (i != 0
                    || bound.is_none()
                    || state.stages[1][1] == 1
                    || state.textures[1].is_none())
            {
                return Err(Direct3dError::UNSUPPORTED);
            }
            let premodulated =
                i > 0 && (state.stages[i - 1][1] == 17 || state.stages[i - 1][4] == 17);
            let needs_texture = uses_texture(rgb)
                || uses_texture(alpha)
                || (premodulated && bound.is_some())
                || (i == 1 && matches!(state.stages[0][1], 22 | 23));
            if needs_texture && bound.is_none() {
                break;
            }
            if i >= result.len()
                || state.render[4] == 0
                || state.render[128 + i] != 0
                || state.render[5] != 0
                || state.render[6] != 0
                || !matches!(stage[24], 0 | 2 | 3)
                || !matches!(stage[16], 1 | 2)
                || !matches!(stage[17], 1 | 2)
                || !(1..=3).contains(&stage[18])
            {
                return Err(Direct3dError::UNSUPPORTED);
            }
            let texture = bound.filter(|_| needs_texture);
            let cube = texture.is_some_and(|t| t.cube_face_kind().is_some());
            if cube && self.version != Version::V7 {
                return Err(Direct3dError::UNSUPPORTED);
            }
            if let Some(texture) = texture {
                let format = texture.descriptor().format;
                if bump != format.is_bump()
                    || (stage[1] == 23 && format != PixelFormat::L6V5U5)
                    || (bump && (cube || state.render[41] != 0 && texture.color_key(true).is_ok()))
                {
                    return Err(Direct3dError::UNSUPPORTED);
                }
            }
            // A cube direction selects a face. Its edge taps ignore the 2D address modes.
            let requested = [address_mode(stage[13])?, address_mode(stage[14])?];
            let [address_u, address_v] = if cube {
                [AddressMode::Clamp; 2]
            } else {
                requested
            };
            let sampler = SamplerState {
                address_u,
                address_v,
                linear_min: stage[17] == 2,
                linear_mag: stage[16] == 2,
                linear_mip: stage[18] == 3,
            };
            let mut active = Stage {
                bump: bump.then(|| crate::graphics::BumpMapping {
                    matrix: [stage[7], stage[8], stage[9], stage[10]].map(f32::from_bits),
                    luminance_scale: f32::from_bits(stage[22]),
                    luminance_offset: f32::from_bits(stage[23]),
                }),
                sampler,
                border_color: if sampler.border_filter() != 0 {
                    stage[15]
                } else {
                    0
                },
                coordinates: stage[11],
                blend_key: state.render[144] != 0,
                program: StageProgram {
                    cube,
                    rgb,
                    alpha,
                    border_filter: sampler.border_filter(),
                    ..Default::default()
                },
                ..Default::default()
            };
            if let Some(texture) = texture {
                self.capture_texture(&mut active, texture, target, state, i)?;
            }
            result[i] = active;
        }
        Ok(result)
    }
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

fn stage_channel(op: u32, a: u32, b: u32) -> Result<u32> {
    if op == 1 {
        return Ok(0);
    }
    if matches!(op, 22 | 23) {
        return Ok(op);
    }
    if !matches!(op, 2..=21 | 24) || [a, b].into_iter().any(|arg| arg & 15 > 4) {
        return Err(Direct3dError::UNSUPPORTED);
    }
    Ok(op | a << 8 | b << 16)
}
fn uses_texture(program: u32) -> bool {
    let op = program & 255;
    (op != 0
        && ((op != 3 && program >> 8 & 15 == 2)
            || (!matches!(op, 2 | 17) && program >> 16 & 15 == 2)))
        || op == 13
        || matches!(op, 15 | 22 | 23)
}
fn address_mode(value: u32) -> Result<AddressMode> {
    match value {
        1 => Ok(AddressMode::Wrap),
        2 => Ok(AddressMode::Mirror),
        3 => Ok(AddressMode::Clamp),
        4 => Ok(AddressMode::Border),
        _ => Err(Direct3dError::UNSUPPORTED),
    }
}
