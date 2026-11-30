use std::sync::Arc;

use super::device::Bindings;
use super::{Error, Result, Version};
use crate::{
    direct3d::{
        Matrix,
        vertices::{IDENTITY, argb, multiply},
    },
    graphics::ConstantBank,
    shaders::CombinerStage,
};

#[derive(Clone)]
pub(super) struct Stages {
    pub(super) rules: [CombinerStage; 8],
    colors: [u32; 8],
    pub(super) constants: Arc<ConstantBank>,
}

impl Default for Stages {
    fn default() -> Self {
        let mut constants = ConstantBank::default();
        constants.floats[0] = [1.; 4];
        for slot in 0..8 {
            constants.floats[16 + slot * 4..20 + slot * 4].copy_from_slice(&IDENTITY);
        }
        Self {
            rules: std::array::from_fn(CombinerStage::native),
            colors: [0; 8],
            constants: Arc::new(constants),
        }
    }
}
impl Stages {
    pub(super) fn get_matrix(&self, state: u32) -> Matrix {
        let start = 16 + (state as usize - 16) * 4;
        self.constants.floats[start..start + 4].try_into().unwrap()
    }
    pub(super) fn set_matrix(&mut self, state: u32, matrix: Matrix, combine: bool) -> Result<()> {
        let matrix = if combine {
            multiply(matrix, self.get_matrix(state))
        } else {
            matrix
        };
        if !matrix.iter().flatten().all(|v| v.is_finite()) {
            return Err(Error::INVALID_CALL);
        }
        let start = 16 + (state as usize - 16) * 4;
        Arc::make_mut(&mut self.constants).floats[start..start + 4].copy_from_slice(&matrix);
        Ok(())
    }
}

impl Bindings {
    pub(super) fn stage_state(&self, stage: u32, state: u32, version: Version) -> Result<u32> {
        let index = stage as usize;
        let s = self.stages.rules.get(index).ok_or(Error::INVALID_CALL)?;
        let result = match state {
            1 => u32::from(s.color_op),
            2 | 3 => u32::from(s.color_args[state as usize - 1]),
            4 => u32::from(s.alpha_op),
            5 | 6 => u32::from(s.alpha_args[state as usize - 4]),
            7..=10 => self.pixel_constants.bump_stage[index][0][state as usize - 7].to_bits(),
            11 => u32::from(s.coord) | (u32::from(s.generation) << 16),
            22 | 23 => self.pixel_constants.bump_stage[index][1][state as usize - 22].to_bits(),
            24 => u32::from(s.transform),
            26 => u32::from(s.color_args[0]),
            27 => u32::from(s.alpha_args[0]),
            28 => {
                if s.temp {
                    5
                } else {
                    1
                }
            }
            32 if version != Version::D3d8 => self.stages.colors[index],
            13 if version == Version::D3d8 => self.samplers[index].address_u,
            14 if version == Version::D3d8 => self.samplers[index].address_v,
            16 if version == Version::D3d8 => self.samplers[index].mag_filter,
            17 if version == Version::D3d8 => self.samplers[index].min_filter,
            18 if version == Version::D3d8 => self.samplers[index].mip_filter,
            25 if version == Version::D3d8 => self.samplers[index].address_w,
            _ => return Err(Error::INVALID_CALL),
        };
        Ok(result)
    }

    pub(super) fn set_stage(
        &mut self,
        stage: u32,
        state: u32,
        value: u32,
        version: Version,
    ) -> Result<()> {
        if self.stage_state(stage, state, version)? == value {
            return Ok(());
        }
        let index = stage as usize;
        let s = &mut self.stages.rules[index];
        match state {
            1 | 4 if (1..=26).contains(&value) => {
                if state == 1 {
                    s.color_op = value as u8
                } else {
                    s.alpha_op = value as u8
                }
            }
            2 | 3 | 5 | 6 | 26 | 27
                if value & !0x3f == 0
                    && value & 15 <= if version == Version::D3d8 { 5 } else { 6 } =>
            {
                let (args, slot) = match state {
                    2 | 3 => (&mut s.color_args, state as usize - 1),
                    5 | 6 => (&mut s.alpha_args, state as usize - 4),
                    26 => (&mut s.color_args, 0),
                    _ => (&mut s.alpha_args, 0),
                };
                args[slot] = value as u8;
            }
            7..=10 | 22 | 23 => {
                let (row, col) = if state <= 10 {
                    (0, state as usize - 7)
                } else {
                    (1, state as usize - 22)
                };
                let float = f32::from_bits(value);
                Arc::make_mut(&mut self.pixel_constants).bump_stage[index][row][col] = float;
                Arc::make_mut(&mut self.stages.constants).bump_stage[index][row][col] = float;
            }
            11 if value & 0xffff < 8
                && value >> 16 <= if version == Version::D3d8 { 3 } else { 4 } =>
            {
                s.coord = value as u8;
                s.generation = (value >> 16) as u8;
            }
            24 if value == 0 || value & !0x107 == 0 && (1..=4).contains(&(value & 7)) => {
                s.transform = value as u16
            }
            28 if matches!(value, 1 | 5) => s.temp = value == 5,
            32 => {
                self.stages.colors[index] = value;
                Arc::make_mut(&mut self.stages.constants).floats[index + 1] = argb(value);
            }
            13 | 14 | 16..=18 | 25 if version == Version::D3d8 => {
                let mut sampler = self.samplers[index];
                match state {
                    13 => sampler.address_u = value,
                    14 => sampler.address_v = value,
                    16 => sampler.mag_filter = value,
                    17 => sampler.min_filter = value,
                    18 => sampler.mip_filter = value,
                    _ => sampler.address_w = value,
                }
                self.samplers[index] = sampler.validate()?;
            }
            _ => return Err(Error::INVALID_CALL),
        }
        Ok(())
    }
}
