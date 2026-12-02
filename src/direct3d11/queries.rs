use super::{Device, Error, Result};

pub const FORMAT_IA_VERTEX_BUFFER: u32 = 0x2;
pub const FORMAT_IA_INDEX_BUFFER: u32 = 0x4;
pub const FORMAT_RENDER_TARGET: u32 = 0x4000;
pub const FORMAT_DISPLAY: u32 = 0x80000;

pub const FEATURE_THREADING: u32 = 0;
pub const FEATURE_DOUBLES: u32 = 1;
pub const FEATURE_FORMAT_SUPPORT: u32 = 2;
pub const FEATURE_FORMAT_SUPPORT2: u32 = 3;
pub const FEATURE_D3D10_X_HARDWARE_OPTIONS: u32 = 4;
pub const FEATURE_D3D11_OPTIONS: u32 = 5;
pub const FEATURE_SHADER_MIN_PRECISION_SUPPORT: u32 = 8;

fn check_format_enum(format: u32) -> Result<()> {
    // 116–129 are unassigned, as are the gaps before the newest DXGI formats.
    if matches!(format, 0..=115 | 130..=132 | 189..=191) {
        Ok(())
    } else {
        Err(Error::INVALID_ARGUMENT)
    }
}

fn format_support(format: u32) -> u32 {
    match format {
        // The R32 scalar and vector family, and R8G8B8A8_UNORM.
        2..=4 | 6..=8 | 16..=18 | 41 | 43 => FORMAT_IA_VERTEX_BUFFER,
        42 => FORMAT_IA_VERTEX_BUFFER | FORMAT_IA_INDEX_BUFFER,
        57 => FORMAT_IA_INDEX_BUFFER,
        28 => FORMAT_IA_VERTEX_BUFFER | FORMAT_RENDER_TARGET | FORMAT_DISPLAY,
        87 => FORMAT_RENDER_TARGET | FORMAT_DISPLAY,
        _ => 0,
    }
}

impl Device {
    pub fn check_format_support(&self, format: u32) -> Result<u32> {
        check_format_enum(format)?;
        self.dxgi_device().check_live()?;
        Ok(if self.2.modern_draw {
            format_support(format)
        } else {
            0
        })
    }

    pub fn check_multisample_quality_levels(&self, format: u32, sample_count: u32) -> Result<u32> {
        if !(1..=32).contains(&sample_count) {
            return Err(Error::INVALID_ARGUMENT);
        }
        let support = self.check_format_support(format)?;
        Ok(u32::from(
            sample_count == 1 && support & FORMAT_RENDER_TARGET != 0,
        ))
    }

    pub fn check_feature_support(&self, feature: u32, data: &mut [u8]) -> Result<()> {
        let size = match feature {
            FEATURE_DOUBLES | FEATURE_D3D10_X_HARDWARE_OPTIONS => 4,
            FEATURE_THREADING
            | FEATURE_FORMAT_SUPPORT
            | FEATURE_FORMAT_SUPPORT2
            | FEATURE_SHADER_MIN_PRECISION_SUPPORT => 8,
            FEATURE_D3D11_OPTIONS => 56,
            _ => return Err(Error::INVALID_ARGUMENT),
        };
        if data.len() != size {
            return Err(Error::INVALID_ARGUMENT);
        }
        self.dxgi_device().check_live()?;
        if matches!(feature, FEATURE_FORMAT_SUPPORT | FEATURE_FORMAT_SUPPORT2) {
            let format = u32::from_le_bytes(data[..4].try_into().unwrap());
            let support = self.check_format_support(format)?;
            let value = if feature == FEATURE_FORMAT_SUPPORT {
                support
            } else {
                0
            };
            data[4..].copy_from_slice(&value.to_le_bytes());
        } else {
            data.fill(0);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
