//! D3D12 device queries use the capabilities frozen when the device was bound.
mod qualification;
use super::{
    Device, Error, Result,
    texture::layout::{Layout, storage_format, typeless_depth_member},
};
use crate::graphics::{
    PixelFormat, TypedFormat,
    modern::{
        ColorFamily, TextureSupport, pixel_format, stages::stream_output_format,
        vertex_format_for_dxgi,
    },
};
pub(super) use qualification::Capabilities;
pub use qualification::Qualification;

pub(crate) fn valid_format(format: u32) -> bool {
    matches!(format, 0..=115 | 130..=132 | 189..=191)
}

const CAST_WITHIN_BIT_LAYOUT: u32 = 0x10_0000;
const FORMAT_SUPPORT2_TILED: u32 = 0x200;

fn resource_roles(t: TextureSupport, depth: bool) -> u32 {
    u32::from(t.texture_1d) << 4
        | u32::from(t.texture_2d) << 5
        | u32::from(t.texture_3d && !depth) << 6
        | u32::from(t.texture_cube && !depth) << 7
        | u32::from(t.mip) << 12
}

fn tiled_flag(caps: &Capabilities, pixel: PixelFormat) -> u32 {
    u32::from(caps.supports_tiled(pixel, 1)) * FORMAT_SUPPORT2_TILED
}

fn reserved_supported(caps: &Capabilities, layout: Layout, flags: u32, samples: u32) -> bool {
    let tier = caps.qualification.tiled_resources_tier;
    match layout.dimension {
        1 => return tier != 0,
        3 if tier != 0 => {}
        4 if tier >= 3 => {}
        _ => return false,
    }
    layout.pixel(flags).is_some_and(|pixel| {
        caps.supports_tiled(pixel, samples)
            && (layout.dimension != 4 || (samples == 1 && caps.support(pixel).texture_3d))
    })
}

impl Device {
    /// Public creation must agree with the adapter's published tier. A host
    /// can also bind an unqualified device for individual capability probes.
    pub(crate) fn validate_reserved_resource(
        &self,
        layout: Layout,
        flags: u32,
        samples: u32,
    ) -> Result<()> {
        if self.feature_level().is_some()
            && !reserved_supported(self.capabilities(), layout, flags, samples)
        {
            return Err(Error::UNSUPPORTED);
        }
        Ok(())
    }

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
        // Typeless color storage can be allocated and cast. Shader, attachment
        // and UAV operations are queried on the selected typed view instead.
        // R32 and R16 also support a separate depth backing.
        let mut storage = 0;
        if let Some(family) = ColorFamily::from_dxgi(format) {
            let pixel = family.storage_format();
            let t = self.texture_support(pixel);
            if t.texture_2d {
                roles |= CAST_WITHIN_BIT_LAYOUT | resource_roles(t, false);
                storage |= tiled_flag(caps, pixel);
            }
        }
        let depth = match format {
            21 | 22 => Some(20),
            46 | 47 => Some(45),
            _ => typeless_depth_member(format),
        };
        if caps.depth_views
            && let Some(physical) = depth
        {
            let pixel = pixel_format(physical).ok_or(Error::INVALID_ARGUMENT)?;
            let t = self.texture_support(pixel);
            if t.texture_2d && t.depth_stencil {
                roles |= CAST_WITHIN_BIT_LAYOUT | resource_roles(t, true);
                if matches!(format, 21 | 22 | 46 | 47) {
                    roles |= 0x100;
                    if t.multisampled() {
                        roles |= 0x400000;
                    }
                    if matches!(format, 21 | 46) && t.shader_sample {
                        roles |= 0x200;
                    }
                    roles |= self.sampler_roles(format, roles);
                }
                storage |= tiled_flag(caps, pixel);
            }
            return Ok([roles, storage]);
        }
        let Some(pixel) = pixel_format(format)
            .filter(|p| p.block_bytes() != 0 && !matches!(p, PixelFormat::Video(_)))
        else {
            return Ok([roles, storage]);
        };
        let t = self.texture_support(pixel);
        // D3D12_FORMAT_SUPPORT1 and SUPPORT2 are separate masks. Never copy
        // CPU lock, autogen or other D3D11-only bits into them.
        if !t.texture_2d {
            return Ok([roles, 0]);
        }
        if t.render_target
            && TypedFormat::buffer_format(format).is_some_and(TypedFormat::buffer_renderable)
        {
            roles |= 1;
        }
        roles |= resource_roles(t, pixel.is_depth());
        for (available, flag) in [
            (t.shader_load, 0x100),
            (t.shader_sample, 0x200),
            (t.render_target, 0x4000),
            (t.blendable, 0x8000),
            (t.depth_stencil, 0x10000),
            (t.multisample_resolve, 0x40000),
            (t.display, 0x80000),
            (t.multisampled(), 0x200000),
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
        Ok([roles, storage | tiled_flag(caps, pixel)])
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
        let caps = self.capabilities();
        let supported = |pixel: PixelFormat| {
            let t = caps.support(pixel);
            let attachment = if pixel.is_depth() {
                t.depth_stencil
            } else {
                t.render_target
            };
            pixel.block_bytes() != 0
                && !matches!(pixel, PixelFormat::Video(_))
                && t.texture_2d
                && (samples == 1 || attachment)
                && t.supports_attachment_count(samples)
                && (flags == 0 || caps.supports_tiled(pixel, samples))
        };
        // A typeless resource can use a typed MSAA attachment. R16 and R32
        // may have different sample counts for the color and depth members.
        Ok(u32::from(
            storage_format(format).is_some_and(supported)
                || caps.depth_views
                    && typeless_depth_member(format)
                        .and_then(pixel_format)
                        .is_some_and(supported),
        ))
    }
}

#[cfg(test)]
#[test]
fn tiled_format_support_requires_a_tier_a_renderer_grant_and_a_real_tile_shape() {
    use crate::graphics::{Clear, Draw, RenderError, Renderer, modern::TextureSupport};

    struct Profile;
    impl Renderer for Profile {
        fn clear(&mut self, _: Clear<'_>) -> std::result::Result<(), RenderError> {
            unreachable!()
        }
        fn draw(&mut self, _: Draw<'_>) -> std::result::Result<(), RenderError> {
            unreachable!()
        }
        fn supports_tiled_format(&self, format: PixelFormat) -> bool {
            format != PixelFormat::R8Unorm
        }
        fn modern_texture_support(&self, _: PixelFormat) -> TextureSupport {
            TextureSupport {
                texture_2d: true,
                texture_3d: true,
                sample_count_four: true,
                sample_count_eight: true,
                ..Default::default()
            }
        }
    }
    let mut caps = Capabilities::query(&Profile);
    let layout = Layout {
        dimension: 3,
        width: 128,
        height: 128,
        layers: 1,
        mips: 1,
        format: 28,
    };
    let buffer = Layout {
        dimension: 1,
        format: 0,
        height: 1,
        ..layout
    };
    let volume = Layout {
        dimension: 4,
        ..layout
    };
    caps.qualification.tiled_resources_tier = 0;
    assert_eq!(tiled_flag(&caps, PixelFormat::Abgr8888), 0);
    assert!(!reserved_supported(&caps, buffer, 0, 1));
    assert!(!reserved_supported(&caps, layout, 0, 1));
    caps.qualification.tiled_resources_tier = 2;
    assert!(reserved_supported(&caps, buffer, 0, 1));
    for format in [27, 28] {
        assert!(reserved_supported(&caps, Layout { format, ..layout }, 0, 4));
    }
    for format in [60, 61] {
        assert!(!reserved_supported(
            &caps,
            Layout { format, ..layout },
            0,
            1
        ));
    }
    assert!(!reserved_supported(&caps, layout, 0, 8));
    assert!(!reserved_supported(&caps, volume, 0, 1));
    caps.qualification.tiled_resources_tier = 3;
    assert!(!reserved_supported(&caps, volume, 0, 4));
    assert!(reserved_supported(&caps, volume, 0, 1));
    assert_eq!(tiled_flag(&caps, PixelFormat::Abgr8888), 0x200);
    assert_eq!(tiled_flag(&caps, PixelFormat::R8Unorm), 0);
    assert_eq!(
        tiled_flag(&caps, PixelFormat::Typed(TypedFormat::Rgb32Float)),
        0
    );
    assert!(caps.supports_tiled(PixelFormat::Abgr8888, 4));
    assert!(!caps.supports_tiled(PixelFormat::Abgr8888, 8));
    let wide = PixelFormat::Typed(TypedFormat::Rgba32Float);
    assert!(caps.supports_tiled(wide, 1));
    assert!(!caps.supports_tiled(wide, 4));
}
