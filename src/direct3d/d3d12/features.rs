//! D3D12 device queries use the capabilities frozen when the device was bound.
mod qualification;
use super::{Device, Error, Result};
use crate::graphics::{
    PixelFormat, TypedFormat,
    modern::{pixel_format, stages::stream_output_format, vertex_format_for_dxgi},
};
pub(super) use qualification::Capabilities;
pub use qualification::Qualification;

pub(crate) fn valid_format(format: u32) -> bool {
    matches!(format, 0..=115 | 130..=132 | 189..=191)
}

impl Device {
    pub fn format_support(&self, format: u32) -> Result<[u32; 2]> {
        self.check_live()?;
        if !valid_format(format) {
            return Err(Error::INVALID_ARGUMENT);
        }
        let mut roles = if vertex_format_for_dxgi(format).is_some() {
            3
        } else {
            0
        };
        if stream_output_format(format) {
            roles |= 9;
        }
        if matches!(format, 42 | 57) {
            roles |= 5;
        }
        let caps = self.capabilities();
        if caps.depth_views && matches!(format, 19 | 21 | 22 | 39 | 44 | 46 | 47 | 53) {
            let physical = match format {
                19 | 21 | 22 => 20,
                39 => 40,
                44 | 46 | 47 => 45,
                _ => 55,
            };
            if let Some(t) = pixel_format(physical)
                .map(|p| self.texture_support(p))
                .filter(|t| t.texture_2d && t.depth_stencil)
            {
                roles |= 0x100020;
                if t.texture_1d {
                    roles |= 0x10;
                }
                if t.mip {
                    roles |= 0x1000;
                }
                if matches!(format, 21 | 22 | 46 | 47) {
                    roles |= 0x100;
                    if t.sample_count_four || t.sample_count_eight {
                        roles |= 0x400000;
                    }
                    if matches!(format, 21 | 46) && t.shader_sample {
                        roles |= 0x200;
                    }
                    roles |= self.sampler_roles(format, roles);
                }
            }
            return Ok([roles, 0]);
        }
        let Some(pixel) = pixel_format(format)
            .filter(|p| p.block_bytes() != 0 && !matches!(p, PixelFormat::Video(_)))
        else {
            return Ok([roles, 0]);
        };
        let t = self.texture_support(pixel);
        // D3D12_FORMAT_SUPPORT1 and SUPPORT2 are separate masks. Never copy
        // CPU lock, autogen or other D3D11-only bits into them.
        if !t.texture_2d {
            return Ok([roles, 0]);
        }
        for (available, flag) in [
            (t.texture_1d, 0x10),
            (t.texture_2d, 0x20),
            (t.texture_3d && !pixel.is_depth(), 0x40),
            (t.texture_cube && !pixel.is_depth(), 0x80),
            (t.mip, 0x1000),
            (t.shader_load, 0x100),
            (t.shader_sample, 0x200),
            (t.render_target, 0x4000),
            (t.blendable, 0x8000),
            (t.depth_stencil, 0x10000),
            (t.multisample_resolve, 0x40000),
            (t.display, 0x80000),
            (t.sample_count_four || t.sample_count_eight, 0x200000),
            (t.multisample_load, 0x400000),
            (t.typed_uav_store, 0x2000000),
        ] {
            if available {
                roles |= flag;
            }
        }
        roles |= self.sampler_roles(format, roles);
        let atomic = match pixel {
            PixelFormat::Typed(TypedFormat::R32Float) if t.typed_uav_atomics => 8,
            PixelFormat::Typed(TypedFormat::R32Uint | TypedFormat::R32Sint)
                if t.typed_uav_atomics =>
            {
                0x3f
            }
            _ => 0,
        };
        let storage = atomic | u32::from(t.typed_uav_load) << 6 | u32::from(t.typed_uav_store) << 7;
        Ok([roles, storage])
    }

    fn sampler_roles(&self, format: u32, available: u32) -> u32 {
        if available & 0x120 != 0x120 {
            return 0;
        }
        let caps = self.capabilities();
        let comparison = caps.depth_views && caps.comparison && matches!(format, 21 | 41 | 46 | 56);
        let gather = caps.gather && crate::graphics::modern::gather_format(format);
        u32::from(comparison) << 10
            | u32::from(gather) << 23
            | u32::from(comparison && gather) << 26
    }
    pub fn multisample_quality_levels(&self, format: u32, samples: u32, flags: u32) -> Result<u32> {
        self.check_live()?;
        if !valid_format(format) || samples == 0 || samples > 32 || flags > 1 {
            return Err(Error::INVALID_ARGUMENT);
        }
        let Some(pixel) = pixel_format(format)
            .filter(|p| p.block_bytes() != 0 && !matches!(p, PixelFormat::Video(_)))
        else {
            return Ok(0);
        };
        let support = self.texture_support(pixel);
        let enabled = match samples {
            1 => support.texture_2d,
            4 => support.sample_count_four,
            8 => support.sample_count_eight,
            _ => false,
        };
        // Tiled support has a separate capability contract.
        Ok(u32::from(flags == 0 && support.texture_2d && enabled))
    }
}
