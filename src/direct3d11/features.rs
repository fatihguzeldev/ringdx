use super::{
    Error, Result,
    queries::{
        FORMAT_MULTISAMPLE_LOAD, FORMAT_MULTISAMPLE_RENDERTARGET, FORMAT_MULTISAMPLE_RESOLVE,
    },
};
use crate::{
    graphics::{DeviceLimits, Renderer},
    shaders::dxbc::DownlevelProfile,
};

mod level11_0;
mod level9_1;

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
#[repr(u32)]
pub enum FeatureLevel {
    Level9_1 = 0x9100,
    Level9_2 = 0x9200,
    Level9_3 = 0x9300,
    Level10_0 = 0xa000,
    Level10_1 = 0xa100,
    Level11_0 = 0xb000,
    Level11_1 = 0xb100,
    Level12_0 = 0xc000,
    Level12_1 = 0xc100,
}

impl TryFrom<u32> for FeatureLevel {
    type Error = Error;

    fn try_from(value: u32) -> Result<Self> {
        use FeatureLevel::*;
        Ok(match value {
            0x9100 => Level9_1,
            0x9200 => Level9_2,
            0x9300 => Level9_3,
            0xa000 => Level10_0,
            0xa100 => Level10_1,
            0xb000 => Level11_0,
            0xb100 => Level11_1,
            0xc000 => Level12_0,
            0xc100 => Level12_1,
            _ => return Err(Error::INVALID_ARGUMENT),
        })
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FeatureLimits {
    pub texture_2d: u32,
    pub texture_3d: u32,
    pub texture_cube: u32,
    pub texture_repeat: u32,
    pub anisotropy: u32,
    pub primitives: u32,
    pub vertex_index: u32,
    pub streams: u32,
    pub render_targets: u32,
}

impl FeatureLevel {
    pub fn minimum_limits(self) -> FeatureLimits {
        use FeatureLevel::*;
        let (texture_2d, texture_3d, streams, render_targets) = match self {
            Level9_1 | Level9_2 => (2048, 256, 16, 1),
            Level9_3 => (4096, 256, 16, 4),
            Level10_0 => (8192, 2048, 16, 8),
            Level10_1 => (8192, 2048, 32, 8),
            Level11_0 | Level11_1 | Level12_0 | Level12_1 => (16_384, 2048, 32, 8),
        };
        let (texture_cube, texture_repeat, anisotropy, primitives, vertex_index) = match self {
            Level9_1 => (512, 128, 2, 65_535, 65_534),
            Level9_2 => (512, 2048, 16, 1_048_575, 1_048_575),
            Level9_3 => (4096, 8192, 16, 1_048_575, 1_048_575),
            _ => (texture_2d, texture_2d, 16, u32::MAX, u32::MAX),
        };
        FeatureLimits {
            texture_2d,
            texture_3d,
            texture_cube,
            texture_repeat,
            anisotropy,
            primitives,
            vertex_index,
            streams,
            render_targets,
        }
    }

    pub(super) fn accepts_downlevel_profile(self, profile: DownlevelProfile) -> bool {
        match profile {
            DownlevelProfile::Level9_1 => true,
            DownlevelProfile::Level9_3 => self >= Self::Level9_3,
        }
    }

    pub fn accepts_standard_shader_model(self, version: (u8, u8)) -> bool {
        match version {
            (4, 0) => self >= Self::Level10_0,
            (4, 1) => self >= Self::Level10_1,
            (5, 0) => self >= Self::Level11_0,
            _ => false,
        }
    }

    fn required_paths(self) -> u32 {
        use FeatureLevel::*;
        use Path::*;
        let mut required = CoreResourcesAndFormats.bit()
            | CorePipeline.bit()
            | TextureTransfers.bit()
            | BufferMapping.bit()
            | RasterAndOutputMerger.bit()
            | TextureAddressing.bit();
        if self <= Level9_3 {
            required |= DownlevelShader.bit() | ConditionalNpot.bit();
        }
        if self >= Level9_2 {
            required |= CountedOcclusion.bit();
        }
        if self >= Level9_3 {
            required |= IndexedInstancing.bit();
        }
        if self >= Level10_0 {
            required |= ShaderModel4.bit()
                | Geometry.bit()
                | StreamOutput.bit()
                | TextureArrays.bit()
                | AlphaToCoverage.bit();
        }
        if self >= Level10_1 {
            required |= ShaderModel4_1.bit() | CubeArrays.bit() | RequiredFourSampleFormats.bit();
        }
        if self >= Level11_0 {
            required |= ShaderModel5.bit()
                | Compute.bit()
                | Tessellation.bit()
                | UnorderedAccess.bit()
                | RequiredEightSampleFormats.bit();
        }
        if self >= Level11_1 {
            required |= OutputLogic.bit()
                | ForcedSampling.bit()
                | AllStageUnorderedAccess.bit()
                | ConstantBufferRanges.bit();
        }
        if self >= Level12_0 {
            required |= TiledTier2.bit() | ExtendedUavFormats.bit() | MinMaxFilters.bit();
        }
        if self >= Level12_1 {
            required |= ConservativeRaster.bit() | RasterizerOrderedViews.bit();
        }
        required
    }
}

enum Path {
    CoreResourcesAndFormats,
    CorePipeline,
    DownlevelShader,
    ConditionalNpot,
    TextureTransfers,
    BufferMapping,
    RasterAndOutputMerger,
    TextureAddressing,
    CountedOcclusion,
    IndexedInstancing,
    ShaderModel4,
    Geometry,
    StreamOutput,
    TextureArrays,
    AlphaToCoverage,
    ShaderModel4_1,
    CubeArrays,
    RequiredFourSampleFormats,
    ShaderModel5,
    Compute,
    Tessellation,
    UnorderedAccess,
    RequiredEightSampleFormats,
    OutputLogic,
    ForcedSampling,
    AllStageUnorderedAccess,
    ConstantBufferRanges,
    TiledTier2,
    ExtendedUavFormats,
    MinMaxFilters,
    ConservativeRaster,
    RasterizerOrderedViews,
}

impl Path {
    const fn bit(self) -> u32 {
        1 << self as u32
    }
}

struct Coverage(u32);

const LEVEL_10_1_FOUR_SAMPLE_TARGETS: &[u32] = &[
    24, 25, 26, 28, 29, 30, 31, 32, 34, 35, 36, 37, 38, 40, 41, 42, 43, 45, 49, 50, 51, 52, 54, 55,
    56, 57, 58, 59, 61, 62, 63, 64, 65, 85, 87, 88, 91, 93,
];

impl Coverage {
    const RINGDX: Self = Self(
        Path::CoreResourcesAndFormats.bit()
            | Path::CorePipeline.bit()
            | Path::TextureTransfers.bit()
            | Path::BufferMapping.bit()
            | Path::RasterAndOutputMerger.bit()
            | Path::TextureAddressing.bit()
            | Path::CountedOcclusion.bit()
            | Path::IndexedInstancing.bit()
            | Path::ShaderModel4.bit()
            | Path::Geometry.bit()
            | Path::StreamOutput.bit()
            | Path::TextureArrays.bit()
            | Path::AlphaToCoverage.bit()
            | Path::ShaderModel4_1.bit()
            | Path::CubeArrays.bit()
            | Path::RequiredFourSampleFormats.bit()
            | Path::ShaderModel5.bit()
            | Path::Compute.bit()
            | Path::Tessellation.bit()
            | Path::UnorderedAccess.bit()
            | Path::RequiredEightSampleFormats.bit()
            | Path::OutputLogic.bit()
            | Path::ForcedSampling.bit()
            | Path::AllStageUnorderedAccess.bit()
            | Path::ConstantBufferRanges.bit(),
    );

    fn qualifies(&self, level: FeatureLevel, available: DeviceLimits) -> bool {
        let required = level.minimum_limits();
        available.texture_2d >= required.texture_2d
            && available.texture_3d >= required.texture_3d
            && available.streams >= required.streams
            && available.render_targets >= required.render_targets
            && (level < FeatureLevel::Level10_0
                || (available.buffer_bytes >= 128 << 20 && available.stride >= 2048))
            && (level < FeatureLevel::Level10_0
                || available.texture_array_layers
                    >= if level >= FeatureLevel::Level11_0 {
                        2048
                    } else {
                        512
                    })
            && (level < FeatureLevel::Level10_1 || available.multisample_four)
            && level.required_paths() & !self.0 == 0
    }
}

const DEFAULT_LEVELS: [FeatureLevel; 6] = [
    FeatureLevel::Level11_0,
    FeatureLevel::Level10_1,
    FeatureLevel::Level10_0,
    FeatureLevel::Level9_3,
    FeatureLevel::Level9_2,
    FeatureLevel::Level9_1,
];

pub fn qualify_feature_level(
    renderer: &impl Renderer,
    requested: Option<&[u32]>,
) -> Result<FeatureLevel> {
    qualify_with_formats(
        renderer,
        requested,
        &super::queries::FormatSupport::for_renderer(renderer),
    )
}

pub(super) fn counted_query_support(
    renderer: &impl Renderer,
    level: Option<FeatureLevel>,
) -> (bool, bool) {
    if level.is_some_and(|level| level < FeatureLevel::Level11_0)
        && renderer.supports_counted_draws_without_uavs()
    {
        (true, true)
    } else {
        (
            renderer.supports_counted_occlusion(),
            renderer.supports_pipeline_statistics(),
        )
    }
}

pub(super) fn qualify_with_formats(
    renderer: &impl Renderer,
    requested: Option<&[u32]>,
    formats: &super::queries::FormatSupport,
) -> Result<FeatureLevel> {
    qualify_with(
        renderer,
        &Coverage::RINGDX,
        requested,
        formats,
        |level, formats| {
            let (counted_occlusion, pipeline_statistics) =
                counted_query_support(renderer, Some(level));
            if level >= FeatureLevel::Level9_2 && !counted_occlusion {
                return false;
            }
            if level >= FeatureLevel::Level10_0
                && !(renderer.supports_shader_buffer_views()
                    && renderer.supports_depth_shader_views()
                    && renderer.supports_stream_output()
                    && renderer.supports_texture_comparison()
                    && renderer.supports_occlusion_predicates()
                    && pipeline_statistics
                    && renderer.timestamp_frequency().is_some_and(|hz| hz != 0))
            {
                return false;
            }
            if level >= FeatureLevel::Level11_0 {
                return renderer.supports_d3d11_resource_limits()
                    && renderer.supports_d3d11_compute_limits()
                    && level11_0::formats_qualify(formats, level)
                    && (level < FeatureLevel::Level11_1
                        || level11_1_backend_requirements(renderer, formats, level));
            }
            let supports = |format, flag| formats.supports(Some(level), format) & flag != 0;
            if level >= FeatureLevel::Level10_0
                && !(level11_0::inherited_graphics_formats_qualify(formats)
                    && level11_0::REQUIRED_MULTISAMPLE_RESOLVE
                        .iter()
                        .all(|&format| supports(format, FORMAT_MULTISAMPLE_RESOLVE)))
            {
                return false;
            }
            match level {
                FeatureLevel::Level10_0 => [91, 93]
                    .into_iter()
                    .all(|format| supports(format, FORMAT_MULTISAMPLE_LOAD)),
                FeatureLevel::Level10_1 => {
                    renderer.supports_texture_gather()
                        && formats.supports_eight_dxgi(85)
                        && LEVEL_10_1_FOUR_SAMPLE_TARGETS
                            .iter()
                            .all(|&format| supports(format, FORMAT_MULTISAMPLE_RENDERTARGET))
                        && level11_0::REQUIRED_MULTISAMPLE_LOAD
                            .iter()
                            .filter(|&&format| !matches!(format, 87 | 88))
                            .all(|&format| supports(format, FORMAT_MULTISAMPLE_LOAD))
                }
                _ => true,
            }
        },
    )
}

fn level11_1_backend_requirements(
    renderer: &impl Renderer,
    formats: &super::queries::FormatSupport,
    level: FeatureLevel,
) -> bool {
    use super::{
        creation::Profile,
        queries::{FORMAT2_OUTPUT_MERGER_LOGIC_OP, OUTPUT_LOGIC_FORMATS},
    };
    renderer.supports_d3d11_1_unordered_access()
        && required_d3d11_1_options(
            Profile::for_renderer(renderer, *formats, Some(level)).d3d11_options(Some(level)),
        )
        && OUTPUT_LOGIC_FORMATS.iter().all(|&format| {
            formats.supports2(Some(level), format) & FORMAT2_OUTPUT_MERGER_LOGIC_OP != 0
        })
}

fn required_d3d11_1_options(options: [bool; 14]) -> bool {
    // SAD4 and extended double-precision instructions are optional at FL11.1.
    options[..11].iter().all(|&supported| supported) && options[13]
}

fn qualify_with(
    renderer: &impl Renderer,
    coverage: &Coverage,
    requested: Option<&[u32]>,
    formats: &super::queries::FormatSupport,
    additional: impl Fn(FeatureLevel, &super::queries::FormatSupport) -> bool,
) -> Result<FeatureLevel> {
    let limits = DeviceLimits {
        streams: renderer.modern_vertex_streams(),
        ..renderer.device_limits()
    };
    let executable = renderer.is_fallback_adapter() == Some(false)
        && renderer.supports_modern_draw()
        && renderer.supports_queue_completion();
    select(requested, |level| {
        executable
            && coverage.qualifies(level, limits)
            && additional(level, formats)
            && (level != FeatureLevel::Level9_1
                || level9_1::formats_qualify(|format| formats.supports(Some(level), format)))
    })
}

fn select(
    requested: Option<&[u32]>,
    supported: impl Fn(FeatureLevel) -> bool,
) -> Result<FeatureLevel> {
    let selected = if let Some(levels) = requested {
        if levels.is_empty() {
            return Err(Error::INVALID_ARGUMENT);
        }
        let mut first = None;
        for &raw in levels {
            let level = FeatureLevel::try_from(raw)?;
            if first.is_none() && supported(level) {
                first = Some(level);
            }
        }
        first
    } else {
        DEFAULT_LEVELS.into_iter().find(|&level| supported(level))
    };
    selected.ok_or(Error::UNSUPPORTED)
}

#[cfg(test)]
mod tests;
