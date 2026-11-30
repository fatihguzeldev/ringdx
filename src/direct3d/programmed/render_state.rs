use super::{Error, Result, Version, device::Bindings};
use std::sync::Arc;

impl Bindings {
    pub(super) fn set_render_state(
        &mut self,
        version: Version,
        state: u32,
        value: u32,
    ) -> Result<()> {
        let raster = &mut self.raster;
        match state {
            7 if value <= 1 => raster.depth_test = value == 1,
            8 if value == 3 => raster.fill_mode = value,
            14 => raster.depth_write = value != 0,
            15 => raster.alpha_test = (value != 0).then_some(self.alpha_test),
            19 if (1..=13).contains(&value)
                || version != Version::D3d8 && matches!(value, 14 | 15) =>
            {
                self.blend_source = value
            }
            20 if (1..=11).contains(&value)
                || version != Version::D3d8 && matches!(value, 14 | 15) =>
            {
                self.blend_destination = value
            }
            22 if (1..=3).contains(&value) => raster.cull_mode = value,
            23 if (1..=8).contains(&value) => raster.depth_func = value,
            24 | 25 => {
                if state == 24 {
                    self.alpha_test.reference = value as u8;
                } else if (1..=8).contains(&value) {
                    self.alpha_test.function = value;
                } else {
                    return Err(Error::INVALID_CALL);
                }
                if raster.alpha_test.is_some() {
                    raster.alpha_test = Some(self.alpha_test);
                }
            }
            26 => raster.dither = value != 0,
            27 => self.blend_enabled = value != 0,
            28 => raster.fog_enabled = value != 0,
            34 => raster.fog_color = value,
            35 | 140 => {
                if value > 3 {
                    return Err(Error::INVALID_CALL);
                }
                if state == 35 {
                    self.fog.table = value;
                } else {
                    self.fog.vertex = value;
                }
            }
            36..=38 => {
                let number = f32::from_bits(value);
                if !number.is_finite() {
                    return Err(Error::INVALID_CALL);
                }
                match state {
                    36 => self.fog.start = number,
                    37 => self.fog.end = number,
                    _ => self.fog.density = number,
                }
            }
            48 => self.fog.range = value != 0,
            29 => raster.specular_enabled = value != 0,
            52 => self.stencil_enabled = value != 0,
            53 if (1..=8).contains(&value) => self.stencil.fail = value,
            54 if (1..=8).contains(&value) => self.stencil.depth_fail = value,
            55 if (1..=8).contains(&value) => self.stencil.pass = value,
            56 if (1..=8).contains(&value) => self.stencil.function = value,
            57 => self.stencil.reference = value,
            58 => self.stencil.read_mask = value,
            59 => self.stencil.write_mask = value,
            60 => {
                raster.texture_factor = value;
                Arc::make_mut(&mut self.stages.constants).floats[0] =
                    crate::direct3d::vertices::argb(value);
            }
            136 => self.clipping = value != 0,
            152 if value < (1 << 6) => self.clip_mask = value,
            152 => return Err(Error::INVALID_CALL),
            137 | 139 | 141..=143 | 145..=148 => self.lighting.set_render(state, value)?,
            154 | 155 | 158..=160 | 166 => {
                let f = f32::from_bits(value);
                if !f.is_finite() || f < 0. {
                    return Err(Error::INVALID_CALL);
                }
                let p = &mut self.points;
                match state {
                    154 => p.size = f,
                    155 => p.min = f,
                    166 => p.max = f,
                    _ => p.attenuation[(state - 158) as usize] = f,
                }
            }
            163 if value <= 1 => self.patch_continuous = value != 0,
            164 if version == Version::D3d8 && (1.0..=64.0).contains(&f32::from_bits(value)) => {
                self.patch_segments = f32::from_bits(value)
            }
            156 => self.points.sprite = value != 0,
            157 => self.points.scale = value != 0,
            168 if value <= 15 => raster.color_write_mask = value,
            171 if (1..=5).contains(&value) => self.blend_operation = value,
            190..=192 if version != Version::D3d8 && value <= 15 => {
                self.extra_write_masks[(state - 190) as usize] = value
            }
            193 if version != Version::D3d8 => self.blend_factor = value,
            206 if version != Version::D3d8 => self.separate_alpha = value != 0,
            207 | 208 if version != Version::D3d8 && matches!(value, 1..=11 | 14 | 15) => {
                if state == 207 {
                    self.alpha_blend.source = value
                } else {
                    self.alpha_blend.destination = value
                }
            }
            209 if version != Version::D3d8 && (1..=5).contains(&value) => {
                self.alpha_blend.operation = value
            }
            194 if version != Version::D3d8 => self.srgb_write = value != 0,
            174 if version != Version::D3d8 => self.scissor_enabled = value != 0,
            _ => return Err(Error::NOT_AVAILABLE),
        }
        Ok(())
    }

    pub(super) fn render_state(&self, state: u32) -> Result<u32> {
        let raster = &self.raster;
        Ok(match state {
            7 => u32::from(raster.depth_test),
            8 => raster.fill_mode,
            14 => u32::from(raster.depth_write),
            15 => u32::from(raster.alpha_test.is_some()),
            19 => self.blend_source,
            20 => self.blend_destination,
            22 => raster.cull_mode,
            23 => raster.depth_func,
            24 => u32::from(self.alpha_test.reference),
            25 => self.alpha_test.function,
            26 => u32::from(raster.dither),
            27 => u32::from(self.blend_enabled),
            28 => u32::from(raster.fog_enabled),
            29 => u32::from(raster.specular_enabled),
            34 => raster.fog_color,
            35 => self.fog.table,
            36 => self.fog.start.to_bits(),
            37 => self.fog.end.to_bits(),
            38 => self.fog.density.to_bits(),
            48 => u32::from(self.fog.range),
            140 => self.fog.vertex,
            52 => u32::from(self.stencil_enabled),
            53 => self.stencil.fail,
            54 => self.stencil.depth_fail,
            55 => self.stencil.pass,
            56 => self.stencil.function,
            57 => self.stencil.reference,
            58 => self.stencil.read_mask,
            59 => self.stencil.write_mask,
            60 => raster.texture_factor,
            136 => u32::from(self.clipping),
            152 => self.clip_mask,
            137 | 139 | 141..=143 | 145..=148 => self.lighting.render(state),
            154 => self.points.size.to_bits(),
            155 => self.points.min.to_bits(),
            163 => u32::from(self.patch_continuous),
            164 => self.patch_segments.to_bits(),
            156 => u32::from(self.points.sprite),
            157 => u32::from(self.points.scale),
            158..=160 => self.points.attenuation[(state - 158) as usize].to_bits(),
            166 => self.points.max.to_bits(),
            168 => raster.color_write_mask,
            171 => self.blend_operation,
            174 => u32::from(self.scissor_enabled),
            190..=192 => self.extra_write_masks[(state - 190) as usize],
            193 => self.blend_factor,
            206 => u32::from(self.separate_alpha),
            207 => self.alpha_blend.source,
            208 => self.alpha_blend.destination,
            209 => self.alpha_blend.operation,
            194 => u32::from(self.srgb_write),
            _ => return Err(Error::NOT_AVAILABLE),
        })
    }
}
