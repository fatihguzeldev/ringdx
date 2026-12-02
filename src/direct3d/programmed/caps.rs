use super::{
    Device, Error, Factory, Result, SdkProfile, TextureKind, Usage, Version, abi::pixel_format,
};
use crate::graphics::PixelFormat;

pub use crate::graphics::DeviceLimits;
impl DeviceLimits {
    pub(super) fn check_extent(self, kind: TextureKind, w: u32, h: u32, d: u32) -> Result<()> {
        let limit = if kind == TextureKind::Volume {
            self.texture_3d
        } else {
            self.texture_2d
        };
        if [w, h, d].contains(&0) {
            return Err(Error::INVALID_CALL);
        }
        if w.max(h).max(d) > limit {
            return Err(Error::NOT_AVAILABLE);
        }
        Ok(())
    }
}

pub(super) fn target(format: PixelFormat) -> bool {
    matches!(
        format,
        PixelFormat::Argb8888 | PixelFormat::Abgr8888 | PixelFormat::Xrgb8888
    )
}
pub(super) fn depth_target(format: PixelFormat) -> bool {
    matches!(format, PixelFormat::Z16 | PixelFormat::Z24S8)
}

fn valid_attachment(format: PixelFormat, version: Version) -> bool {
    (target(format) || depth_target(format))
        && !(version == Version::D3d8 && format == PixelFormat::Abgr8888)
}
pub(super) fn check_multisample(
    limits: DeviceLimits,
    version: Version,
    format: PixelFormat,
    samples: u32,
) -> Result<()> {
    if samples > 16 {
        return Err(Error::INVALID_CALL);
    }
    if !valid_attachment(format, version)
        || !(samples == 0 || samples == 4 && limits.multisample_four)
    {
        return Err(Error::NOT_AVAILABLE);
    }
    Ok(())
}
impl Factory {
    pub(super) fn pixel_shader_version(&self) -> u32 {
        match self.sdk_profile() {
            SdkProfile::D3d8 => 0xffff0103,
            SdkProfile::D3d81 => 0xffff0104,
            _ if self.limits().texture_2d < 4096 => 0xffff0200,
            _ => 0xffff0300,
        }
    }
    fn check_adapter(&self, adapter: u32, devtype: u32) -> Result<()> {
        if adapter >= self.adapter_count() || !(1..=4).contains(&devtype) {
            return Err(Error::INVALID_CALL);
        }
        if devtype != 1 {
            return Err(Error::NOT_AVAILABLE);
        }
        Ok(())
    }
    pub fn check_device_type(
        &self,
        adapter: u32,
        devtype: u32,
        display: PixelFormat,
        back: Option<PixelFormat>,
        windowed: bool,
    ) -> Result<()> {
        self.check_adapter(adapter, devtype)?;
        let back = back
            .or_else(|| (windowed && self.version() != Version::D3d8).then_some(display))
            .ok_or(Error::NOT_AVAILABLE)?;
        if !matches!(display, PixelFormat::Xrgb8888 | PixelFormat::Rgb565)
            || !target(back)
            || self.version() == Version::D3d8 && back == PixelFormat::Abgr8888
            || !windowed
                && display != back
                && !(display == PixelFormat::Xrgb8888 && back == PixelFormat::Argb8888)
        {
            return Err(Error::NOT_AVAILABLE);
        }
        Ok(())
    }
    pub fn check_device_format_conversion(
        &self,
        adapter: u32,
        devtype: u32,
        source_format: u32,
        target_format: u32,
    ) -> Result<()> {
        self.check_adapter(adapter, devtype)?;
        if self.version() == Version::D3d8 {
            return Err(Error::INVALID_CALL);
        }
        let source = pixel_format(source_format).ok_or(Error::NOT_AVAILABLE)?;
        let dest = pixel_format(target_format).ok_or(Error::NOT_AVAILABLE)?;
        if !(target(source) || matches!(source, PixelFormat::Rgb555 | PixelFormat::Rgb565))
            || !(target(dest)
                || matches!(
                    dest,
                    PixelFormat::Bgr24 | PixelFormat::Rgb555 | PixelFormat::Rgb565
                ))
        {
            return Err(Error::NOT_AVAILABLE);
        }
        Ok(())
    }

    pub fn check_depth_stencil_match(
        &self,
        adapter: u32,
        devtype: u32,
        display: PixelFormat,
        render: PixelFormat,
        depth: PixelFormat,
    ) -> Result<()> {
        self.check_device_type(adapter, devtype, display, Some(render), true)?;
        if !depth_target(depth) {
            return Err(Error::NOT_AVAILABLE);
        }
        Ok(())
    }
    pub fn multisample_quality(
        &self,
        adapter: u32,
        devtype: u32,
        format: PixelFormat,
        samples: u32,
    ) -> Result<u32> {
        self.check_adapter(adapter, devtype)?;
        check_multisample(self.limits(), self.version(), format, samples)?;
        Ok(1)
    }
    pub fn check_device_format(
        &self,
        adapter: u32,
        devtype: u32,
        display: PixelFormat,
        usage: Usage,
        resource: u32,
        format: u32,
    ) -> Result<()> {
        self.check_adapter(adapter, devtype)?;
        if !matches!(
            display,
            PixelFormat::Xrgb8888 | PixelFormat::Rgb565 | PixelFormat::Rgb555
        ) {
            return Err(Error::NOT_AVAILABLE);
        }
        if !(1..=7).contains(&resource) {
            return Err(Error::INVALID_CALL);
        }
        const BUMP: u32 = 0x8000;
        const SRGB_READ: u32 = 0x10000;
        const FILTER: u32 = 0x20000;
        const SRGB_WRITE: u32 = 0x40000;
        const POST_BLEND: u32 = 0x80000;
        const VERTEX_TEXTURE: u32 = 0x100000;
        const WRAP_MIP: u32 = 0x200000;
        const QUERIES: u32 =
            BUMP | SRGB_READ | FILTER | SRGB_WRITE | POST_BLEND | VERTEX_TEXTURE | WRAP_MIP;
        let query = usage.0 & QUERIES;
        let usage = Usage(usage.0 & !QUERIES);
        let eight = self.version() == Version::D3d8;
        if query != 0 && (eight || resource >= 6) {
            return Err(Error::NOT_AVAILABLE);
        }
        let dynamic = usage.contains(Usage::DYNAMIC);
        let rt = usage.contains(Usage::RENDER_TARGET);
        let ds = usage.contains(Usage::DEPTH_STENCIL);
        if resource >= 6 {
            return if (resource == 6 && format == 100
                || resource == 7 && matches!(format, 101 | 102))
                && usage.0 & !(Usage::DYNAMIC | Usage::WRITE_ONLY | 0xf0 | Usage::TEXT_API) == 0
                && (!usage.contains(Usage::TEXT_API)
                    || self.version() == Version::D3d9Ex && resource == 6)
            {
                Ok(())
            } else {
                Err(Error::NOT_AVAILABLE)
            };
        }
        if matches!(format, 70 | 82 | 84 | 85) {
            return if self.version() == Version::D3d9Ex
                && resource == 1
                && usage.0 == 0
                && query == 0
            {
                Ok(())
            } else {
                Err(Error::NOT_AVAILABLE)
            };
        }
        if format == 118 {
            // D3DFMT_A1
            return if self.version() == Version::D3d9Ex
                && self.limits().texture_2d >= 8192
                && matches!(resource, 1 | 3)
                && usage.0 & !Usage::TEXT_API == 0
                && (query == 0 || query == FILTER && resource == 3 && usage.0 == 0)
            {
                Ok(())
            } else {
                Err(Error::NOT_AVAILABLE)
            };
        }
        let format = pixel_format(format).ok_or(Error::NOT_AVAILABLE)?;
        let sampled = matches!(resource, 3..=5) && !format.is_depth();
        if query & (FILTER | WRAP_MIP | VERTEX_TEXTURE | BUMP | SRGB_READ) != 0 && !sampled
            || query & BUMP != 0 && !format.is_bump()
            || query & SRGB_READ != 0 && format.is_bump()
            || query & (SRGB_WRITE | POST_BLEND) != 0
                && (!matches!(resource, 1 | 3 | 5) || !target(format))
        {
            return Err(Error::NOT_AVAILABLE);
        }
        if usage.0 & !(Usage::DYNAMIC | Usage::RENDER_TARGET | Usage::DEPTH_STENCIL) != 0
            || format.is_depth() != ds
            || ds && (rt || dynamic || resource != 1)
            || rt && (!target(format) || !matches!(resource, 1 | 3 | 5) || dynamic)
            || eight && format == PixelFormat::Abgr8888
        {
            return Err(Error::NOT_AVAILABLE);
        }
        Ok(())
    }

    /// D3DCAPS8 is the first 53 DWORDs. D3DCAPS9 appends 23 DWORDs including VS20Caps and PS20Caps.
    pub fn get_device_caps(&self, adapter: u32, devtype: u32, out: &mut [u8]) -> Result<()> {
        self.check_adapter(adapter, devtype)?;
        let eight = self.version() == Version::D3d8;
        let bytes = if eight { 212 } else { 304 };
        let out = out.get_mut(..bytes).ok_or(Error::INVALID_CALL)?;
        let limits = self.limits();
        let mut caps = [0u32; 76];
        caps[0] = devtype;
        caps[1] = adapter;
        caps[3] = 0x20000000; // DYNAMICTEXTURES
        caps[5] = 0x8000000f; // IMMEDIATE and refresh intervals one through four
        caps[7] = 0x00010000 | 0x00200000 | 0x00400000; // HWTRANSFORMANDLIGHT and RT patches
        caps[8] = 0x02 | 0x70 | 0x80 | 0x100 | 0x200 | 0x400 | 0x800; // depth/color masks, transformed clipping, temp combiner and blending
        caps[9] = 0x10 | 0x80 | 0x100 | 0x2000 | 0x10000 | 0x20000 | 0x200000 | 0x400000;
        if !eight {
            caps[9] |= 0x01000000 | 0x02000000 | 0x04000000;
        } // scissor, slope and constant depth bias
        caps[10] = 0xff; // ZCmpCaps
        caps[11] = 0x7ff; // SrcBlendCaps
        caps[12] = 0x7ff; // DestBlendCaps
        caps[13] = 0xff; // AlphaCmpCaps
        caps[14] = 0x8 | 0x200 | 0x4000 | 0x80000; // Gouraud color, specular, alpha and fog
        caps[15] = 0x1ec45 | if eight { 0x20000 } else { 0 }; // 2D, cube, volume and their mip chains
        const FILTERS: u32 = 0x03030300;
        caps[16..19].fill(FILTERS);
        caps[16] |= 0x04000400; // anisotropic minification and magnification on 2D textures
        caps[19..21].fill(0x3f); // wrap, mirror, clamp, border, independent axes and mirror-once
        caps[21] = 0x1f; // textured, depth-tested, blended, alpha-tested and fogged lines
        caps[22] = limits.texture_2d; // MaxTextureWidth
        caps[23] = limits.texture_2d; // MaxTextureHeight
        caps[24] = limits.texture_3d; // MaxVolumeExtent
        caps[25] = limits.texture_2d.max(8192); // MaxTextureRepeat
        caps[26] = limits.texture_2d; // MaxTextureAspectRatio
        caps[27] = 16; // MaxAnisotropy
        caps[28] = 1e10f32.to_bits(); // MaxVertexW
        caps[29..33].copy_from_slice(&[-8192f32, -8192., 8192., 8192.].map(f32::to_bits)); // automatic viewport clipping in screen space
        caps[34] = 0xff; // stencil operators
        caps[35] = 8 | 0x100000; // eight texture coordinates and per-vertex point size
        caps[36] = 0x03ff_ffff; // fixed texture combiner operations
        caps[37] = 8; // MaxTextureBlendStages
        caps[38] = 8; // MaxSimultaneousTextures
        caps[39] = 0x1 | 0x2 | 0x8 | 0x10 | 0x20 | 0x40; // texgen, material sources, directional/positional lighting and local viewer
        caps[40] = 8; // MaxActiveLights
        caps[41] = 6; // MaxUserClipPlanes
        caps[42] = 4; // MaxVertexBlendMatrices
        caps[43] = 255; // MaxVertexBlendMatrixIndex
        caps[44] = 64f32.to_bits(); // MaxPointSize
        caps[45] = (limits.buffer_bytes / 4).min(u32::MAX.into()) as u32; // MaxPrimitiveCount
        caps[46] = caps[45].saturating_sub(1); // MaxVertexIndex
        caps[47] = limits.streams; // MaxStreams
        caps[48] = limits.stride; // MaxStreamStride
        caps[49] = if eight { 0xfffe0101 } else { 0xfffe0300 }; // VertexShaderVersion
        caps[50] = if eight { 96 } else { 256 }; // MaxVertexShaderConst
        caps[51] = self.pixel_shader_version();
        caps[52] = 8f32.to_bits(); // PixelShader1xMaxValue
        if !eight {
            caps[11] |= 0x2000;
            caps[12] |= 0x2000;
            caps[34] |= 0x100; // Two-sided stencil
            caps[8] |= 0x000a4000; // MRT masks/blend and separate alpha
            caps[53] = 0x10 | 0x40; // stretch from textures, arbitrary overlapping vertex elements
            caps[56] = adapter; // MasterAdapterOrdinal
            caps[58] = 1; // NumberOfAdaptersInGroup
            caps[59] = 0x3ff; // DeclTypes
            caps[60] = limits.render_targets; // NumSimultaneousRTs
            caps[61] = 0x03000300; // StretchRectFilterCaps
            caps[62..66].copy_from_slice(&[1, 24, 32, 4]);
            caps[66..71].copy_from_slice(&[0x1f, 24, 32, 4, 512]);
            caps[71] = FILTERS; // VertexTextureFilterCaps
            caps[72..74].fill(crate::shaders::MAX_EXECUTED_INSTRUCTIONS); // dynamic instruction execution
            caps[74] = 4096; // static vertex shader instruction slots
            caps[75] = if caps[51] >= 0xffff0300 { 4096 } else { 0 };
        }
        for (dst, value) in out.chunks_exact_mut(4).zip(caps) {
            dst.copy_from_slice(&value.to_le_bytes());
        }
        Ok(())
    }
}
impl Device {
    pub fn get_device_caps(&self, out: &mut [u8]) -> Result<()> {
        let creation = self.creation_parameters();
        self.factory()
            .get_device_caps(creation.adapter, creation.device_type, out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::directdraw::DisplaySession;
    #[test]
    fn four_sample_capability_follows_the_backend_for_all_programmable_versions() {
        use super::super::{PresentationParameters, SwapEffect};

        let mut params = PresentationParameters::windowed(8, 8, PixelFormat::Argb8888);
        params.auto_depth = Some(PixelFormat::Z24S8);
        params.multisample = 4;
        for profile in [SdkProfile::D3d8, SdkProfile::D3d9, SdkProfile::D3d9Ex] {
            let factory = Factory::with_limits(
                profile,
                Default::default(),
                DeviceLimits {
                    multisample_four: true,
                    ..Default::default()
                },
            );
            assert_eq!(factory.multisample_quality(0, 1, params.format, 4), Ok(1));
            assert_eq!(
                factory.multisample_quality(0, 1, PixelFormat::Z24S8, 4),
                Ok(1)
            );
            assert_eq!(
                factory.multisample_quality(0, 1, params.format, 2),
                Err(Error::NOT_AVAILABLE)
            );
            let device = factory.create_device(1, 1, params).unwrap();
            let back = device.back_buffer(0).unwrap();
            assert_eq!(back.image().sample_count(), 4);
            assert_eq!(device.depth_stencil().unwrap().image().sample_count(), 4);
            assert!(matches!(
                back.lock(None, super::super::LockFlags(0)),
                Err(Error::INVALID_CALL)
            ));
            assert!(matches!(
                factory.create_device(
                    1,
                    1,
                    PresentationParameters {
                        swap_effect: SwapEffect::Copy,
                        ..params
                    }
                ),
                Err(Error::INVALID_CALL)
            ));
            assert!(matches!(
                Factory::new(profile.version()).create_device(1, 1, params),
                Err(Error::NOT_AVAILABLE)
            ));
        }
    }

    #[test]
    fn caps_and_resource_admission_use_the_same_adapter_limits() {
        let factory = Factory::with_limits(
            SdkProfile::D3d9Ex,
            DisplaySession::default(),
            DeviceLimits {
                texture_2d: 32,
                render_targets: 2,
                ..Default::default()
            },
        );
        let query = |flags, resource, format| {
            factory.check_device_format(0, 1, PixelFormat::Xrgb8888, Usage(flags), resource, format)
        };
        assert_eq!(query(0x120000, 3, 21), Ok(()));
        assert_eq!(query(0x100000, 3, 118), Err(Error::NOT_AVAILABLE));
        assert_eq!(query(0x20000, 6, 100), Err(Error::NOT_AVAILABLE));
        assert_eq!(query(Usage::TEXT_API, 6, 100), Ok(()));
        assert_eq!(factory.check_device_format_conversion(0, 1, 21, 23), Ok(()));
        assert_eq!(
            factory.check_device_format_conversion(0, 1, 75, 21),
            Err(Error::NOT_AVAILABLE)
        );
        let mut bytes = [0xcc; 312];
        factory.get_device_caps(0, 1, &mut bytes).unwrap();
        assert_eq!(u32::from_le_bytes(bytes[88..92].try_into().unwrap()), 32);
        assert_eq!(u32::from_le_bytes(bytes[240..244].try_into().unwrap()), 2);
        assert_eq!(
            u32::from_le_bytes(bytes[204..208].try_into().unwrap()),
            0xffff0200
        );
        assert_eq!(u32::from_le_bytes(bytes[300..304].try_into().unwrap()), 0);
        assert_eq!(&bytes[304..], &[0xcc; 8]);
        assert!(
            factory
                .check_device_format(0, 1, PixelFormat::Xrgb8888, Usage(0), 3, 118)
                .is_err()
        );
        let mut d = factory
            .create_device(
                7,
                11,
                super::super::PresentationParameters::windowed(16, 16, PixelFormat::Argb8888),
            )
            .unwrap();
        let ps3 = [0xffff0300u32, 0x02000001, 0x800f0800, 0xa0e40000, 0xffff]
            .into_iter()
            .flat_map(u32::to_le_bytes)
            .collect::<Vec<_>>();
        assert_eq!(
            d.create_shader(crate::shaders::ShaderStage::Pixel, &ps3)
                .unwrap_err(),
            Error::NOT_AVAILABLE
        );
        assert_eq!(
            d.create_texture(
                TextureKind::Texture2D,
                33,
                1,
                1,
                1,
                PixelFormat::Argb8888,
                Usage(0),
                super::super::Pool::Default
            )
            .unwrap_err(),
            Error::NOT_AVAILABLE
        );
    }
}
