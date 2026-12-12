use super::{Device, Error, FeatureLevel, ImmediateContext, Result};
use crate::graphics::TypedFormat as Typed;
use crate::graphics::{
    BlitCompletion, CompressedFormat as Bc, GpuOcclusionCount, GpuPipelineStatistics, GpuPredicate,
    GpuStreamOutputStatistics, GpuTimestamp, PackedRgbFormat, PixelFormat, Renderer, VideoFormat,
    modern::TextureSupport,
};
use std::{cell::RefCell, rc::Rc};

mod counted;
mod occlusion;
pub use counted::OcclusionQuery;
mod order;
mod pipeline;
pub use pipeline::PipelineStatisticsQuery;
mod stream_output;
pub use stream_output::StreamOutputStatisticsQuery;
mod timing;
pub use occlusion::OcclusionPredicate;
pub(super) use occlusion::Predication;
pub use timing::{TimestampDisjointData, TimestampDisjointQuery, TimestampQuery};

#[derive(Default)]
pub(super) struct QueryOrder {
    event: order::Order<BlitCompletion>,
    timestamp: order::Order<GpuTimestamp>,
    disjoint: order::Order<timing::DisjointMarkers>,
    occlusion: order::Order<GpuPredicate>,
    counted_occlusion: order::Order<GpuOcclusionCount>,
    pipeline_statistics: order::Order<GpuPipelineStatistics>,
    stream_output_statistics: order::Order<GpuStreamOutputStatistics>,
}

impl order::Marker for BlitCompletion {
    fn ready(&self) -> bool {
        self.is_complete()
    }
}

impl order::Marker for GpuTimestamp {
    fn ready(&self) -> bool {
        self.ready()
    }

    fn observe(&self) {
        self.request_read();
    }
}

impl order::Marker for GpuPredicate {
    fn ready(&self) -> bool {
        self.ready()
    }

    fn observe(&self) {
        self.request_read();
    }
}

impl order::Marker for GpuOcclusionCount {
    fn ready(&self) -> bool {
        self.ready()
    }

    fn observe(&self) {
        self.request_read();
    }
}

impl order::Marker for GpuPipelineStatistics {
    fn ready(&self) -> bool {
        self.ready()
    }

    fn observe(&self) {
        self.request_read();
    }
}

impl order::Marker for GpuStreamOutputStatistics {
    fn ready(&self) -> bool {
        self.ready()
    }

    fn observe(&self) {
        self.request_read();
    }
}

#[derive(Clone)]
pub struct EventQuery(Device, Rc<RefCell<Option<order::Issued<BlitCompletion>>>>);

impl EventQuery {
    pub(in crate::direct3d11) fn weak_native(&self) -> crate::direct3d11::WeakNative {
        crate::direct3d11::weak_native(&self.1)
    }

    pub fn device(&self) -> Device {
        self.0.clone()
    }
}

impl Device {
    pub fn create_event_query(&self) -> Result<EventQuery> {
        self.dxgi_device().check_live()?;
        if !self.2.queue_completion {
            return Err(Error::UNSUPPORTED);
        }
        Ok(EventQuery(self.clone(), Rc::new(RefCell::new(None))))
    }
}

impl ImmediateContext {
    pub fn end_event(&self, renderer: &mut impl Renderer, query: &EventQuery) -> Result<()> {
        self.check_event_query(query)?;
        self.0.dxgi_device().check_renderer(renderer)?;
        self.context_state()
            .query_order
            .borrow_mut()
            .event
            .reserve()?;
        let marker = renderer
            .blit_completion()
            .map_err(|error| self.0.render_error(error))?
            .ok_or(Error::UNSUPPORTED)?;
        let issued = self
            .context_state()
            .query_order
            .borrow_mut()
            .event
            .issue(marker);
        *query.1.borrow_mut() = Some(issued);
        Ok(())
    }

    pub fn get_event_data(&self, query: &EventQuery) -> Result<bool> {
        self.check_event_query(query)?;
        let last_marker = query.1.borrow();
        let issued = last_marker.as_ref().ok_or(Error::INVALID_CALL)?;
        Ok(self
            .context_state()
            .query_order
            .borrow_mut()
            .event
            .visible(issued)
            .is_some())
    }

    pub(super) fn check_event_query(&self, query: &EventQuery) -> Result<()> {
        self.check_query_owner(&query.0)
    }

    fn check_query_owner(&self, owner: &Device) -> Result<()> {
        self.0.dxgi_device().check_live()?;
        if !self.0.same_object(owner) {
            return Err(Error::INVALID_ARGUMENT);
        }
        Ok(())
    }
}

pub const FORMAT_BUFFER: u32 = 0x1;
pub const FORMAT_IA_VERTEX_BUFFER: u32 = 0x2;
pub const FORMAT_IA_INDEX_BUFFER: u32 = 0x4;
pub const FORMAT_SO_BUFFER: u32 = 0x8;
pub const FORMAT_TEXTURE1D: u32 = 0x10;
pub const FORMAT_TEXTURE2D: u32 = 0x20;
pub const FORMAT_TEXTURE3D: u32 = 0x40;
pub const FORMAT_TEXTURECUBE: u32 = 0x80;
pub const FORMAT_SHADER_LOAD: u32 = 0x100;
pub const FORMAT_SHADER_SAMPLE: u32 = 0x200;
pub const FORMAT_SHADER_SAMPLE_COMPARISON: u32 = 0x400;
pub const FORMAT_MIP: u32 = 0x1000;
pub const FORMAT_MIP_AUTOGEN: u32 = 0x2000;
pub const FORMAT_RENDER_TARGET: u32 = 0x4000;
pub const FORMAT_BLENDABLE: u32 = 0x8000;
pub const FORMAT_DEPTH_STENCIL: u32 = 0x10000;
pub const FORMAT_CPU_LOCKABLE: u32 = 0x20000;
pub const FORMAT_MULTISAMPLE_RESOLVE: u32 = 0x40000;
pub const FORMAT_DISPLAY: u32 = 0x80000;
pub const FORMAT_CAST_WITHIN_BIT_LAYOUT: u32 = 0x100000;
pub const FORMAT_MULTISAMPLE_RENDERTARGET: u32 = 0x200000;
pub const FORMAT_MULTISAMPLE_LOAD: u32 = 0x400000;
pub const FORMAT_SHADER_GATHER: u32 = 0x800000;
pub const FORMAT_BACK_BUFFER_CAST: u32 = 0x1000000;
pub const FORMAT_TYPED_UAV: u32 = 0x2000000;
pub const FORMAT_SHADER_GATHER_COMPARISON: u32 = 0x4000000;
pub const FORMAT2_UAV_ATOMIC_ADD: u32 = 0x1;
pub const FORMAT2_UAV_ATOMIC_BITWISE_OPS: u32 = 0x2;
pub const FORMAT2_UAV_ATOMIC_COMPARE_STORE_OR_COMPARE_EXCHANGE: u32 = 0x4;
pub const FORMAT2_UAV_ATOMIC_EXCHANGE: u32 = 0x8;
pub const FORMAT2_UAV_ATOMIC_SIGNED_MIN_OR_MAX: u32 = 0x10;
pub const FORMAT2_UAV_ATOMIC_UNSIGNED_MIN_OR_MAX: u32 = 0x20;
pub const FORMAT2_UAV_TYPED_LOAD: u32 = 0x40;
pub const FORMAT2_UAV_TYPED_STORE: u32 = 0x80;
pub const FORMAT2_OUTPUT_MERGER_LOGIC_OP: u32 = 0x100;
pub(super) const OUTPUT_LOGIC_FORMATS: &[u32] = &[3, 7, 12, 17, 25, 30, 36, 42, 50, 57, 62];

pub const FEATURE_THREADING: u32 = 0;
pub const FEATURE_DOUBLES: u32 = 1;
pub const FEATURE_FORMAT_SUPPORT: u32 = 2;
pub const FEATURE_FORMAT_SUPPORT2: u32 = 3;
pub const FEATURE_D3D10_X_HARDWARE_OPTIONS: u32 = 4;
pub const FEATURE_D3D11_OPTIONS: u32 = 5;
pub const FEATURE_D3D11_OPTIONS1: u32 = 10;
pub const FEATURE_D3D11_OPTIONS2: u32 = 14;
pub const FEATURE_D3D11_OPTIONS3: u32 = 15;
pub const FEATURE_D3D11_OPTIONS4: u32 = 17;
pub const FEATURE_SHADER_MIN_PRECISION_SUPPORT: u32 = 8;

fn check_format_enum(format: u32) -> Result<()> {
    // 116–129 are unassigned, as are the gaps before the newest DXGI formats.
    if matches!(format, 0..=115 | 130..=132 | 189..=191) {
        Ok(())
    } else {
        Err(Error::INVALID_ARGUMENT)
    }
}

const fn typed(format: Typed) -> (u32, PixelFormat) {
    (format as u32, PixelFormat::Typed(format))
}

const fn video(format: VideoFormat) -> (u32, PixelFormat) {
    (format as u32, PixelFormat::Video(format))
}

pub(super) const TEXTURE_FORMATS: [(u32, PixelFormat); 86] = [
    (20, PixelFormat::Z32FloatS8),
    (28, PixelFormat::Abgr8888),
    (40, PixelFormat::Z32Float),
    (29, PixelFormat::Abgr8888Srgb),
    (45, PixelFormat::Z24S8),
    (49, PixelFormat::Rg8Unorm),
    (55, PixelFormat::Z16),
    (61, PixelFormat::R8Unorm),
    (65, PixelFormat::A8Unorm),
    (68, PixelFormat::PackedRgb(PackedRgbFormat::R8G8B8G8Unorm)),
    (69, PixelFormat::PackedRgb(PackedRgbFormat::G8R8G8B8Unorm)),
    (87, PixelFormat::Argb8888),
    (88, PixelFormat::Xrgb8888),
    (91, PixelFormat::Argb8888Srgb),
    (93, PixelFormat::Xrgb8888Srgb),
    (Bc::Bc1Unorm as u32, PixelFormat::Compressed(Bc::Bc1Unorm)),
    (
        Bc::Bc1UnormSrgb as u32,
        PixelFormat::Compressed(Bc::Bc1UnormSrgb),
    ),
    (Bc::Bc2Unorm as u32, PixelFormat::Compressed(Bc::Bc2Unorm)),
    (
        Bc::Bc2UnormSrgb as u32,
        PixelFormat::Compressed(Bc::Bc2UnormSrgb),
    ),
    (Bc::Bc3Unorm as u32, PixelFormat::Compressed(Bc::Bc3Unorm)),
    (
        Bc::Bc3UnormSrgb as u32,
        PixelFormat::Compressed(Bc::Bc3UnormSrgb),
    ),
    (Bc::Bc4Unorm as u32, PixelFormat::Compressed(Bc::Bc4Unorm)),
    (Bc::Bc4Snorm as u32, PixelFormat::Compressed(Bc::Bc4Snorm)),
    (Bc::Bc5Unorm as u32, PixelFormat::Compressed(Bc::Bc5Unorm)),
    (Bc::Bc5Snorm as u32, PixelFormat::Compressed(Bc::Bc5Snorm)),
    (Bc::Bc6hUf16 as u32, PixelFormat::Compressed(Bc::Bc6hUf16)),
    (Bc::Bc6hSf16 as u32, PixelFormat::Compressed(Bc::Bc6hSf16)),
    (Bc::Bc7Unorm as u32, PixelFormat::Compressed(Bc::Bc7Unorm)),
    (
        Bc::Bc7UnormSrgb as u32,
        PixelFormat::Compressed(Bc::Bc7UnormSrgb),
    ),
    typed(Typed::Rgba32Float),
    typed(Typed::Rgba32Uint),
    typed(Typed::Rgba32Sint),
    typed(Typed::Rgb32Float),
    typed(Typed::Rgb32Uint),
    typed(Typed::Rgb32Sint),
    typed(Typed::Rgba16Float),
    typed(Typed::Rgba16Unorm),
    typed(Typed::Rgba16Uint),
    typed(Typed::Rgba16Snorm),
    typed(Typed::Rgba16Sint),
    typed(Typed::Rg32Float),
    typed(Typed::Rg32Uint),
    typed(Typed::Rg32Sint),
    typed(Typed::Rgb10A2Unorm),
    typed(Typed::Rgb10A2Uint),
    typed(Typed::Rgb10A2XrBias),
    typed(Typed::Rg11B10Float),
    typed(Typed::Rgba8Uint),
    typed(Typed::Rgba8Snorm),
    typed(Typed::Rgba8Sint),
    typed(Typed::Rg16Float),
    typed(Typed::Rg16Unorm),
    typed(Typed::Rg16Uint),
    typed(Typed::Rg16Snorm),
    typed(Typed::Rg16Sint),
    typed(Typed::R32Float),
    typed(Typed::R32Uint),
    typed(Typed::R32Sint),
    typed(Typed::Rg8Uint),
    typed(Typed::Rg8Snorm),
    typed(Typed::Rg8Sint),
    typed(Typed::R16Float),
    typed(Typed::R16Unorm),
    typed(Typed::R16Uint),
    typed(Typed::R16Snorm),
    typed(Typed::R16Sint),
    typed(Typed::R8Uint),
    typed(Typed::R8Snorm),
    typed(Typed::R8Sint),
    typed(Typed::Rgb9E5Float),
    typed(Typed::Bgr565Unorm),
    typed(Typed::Bgra5551Unorm),
    typed(Typed::Bgra4444Unorm),
    video(VideoFormat::Ayuv),
    video(VideoFormat::Y410),
    video(VideoFormat::Y416),
    video(VideoFormat::Nv12),
    video(VideoFormat::P010),
    video(VideoFormat::P016),
    video(VideoFormat::Yuy2),
    video(VideoFormat::Y210),
    video(VideoFormat::Y216),
    video(VideoFormat::Nv11),
    // These are the typed plane interpretations, not the legacy BGRA-backed formats.
    typed(Typed::Rgba8Unorm),
    typed(Typed::R8Unorm),
    typed(Typed::Rg8Unorm),
];

#[derive(Clone, Copy)]
pub(super) struct FormatSupport {
    modern_draw: bool,
    shader_buffer_views: bool,
    depth_shader_views: bool,
    stream_output: bool,
    comparison: bool,
    gather: bool,
    textures: [TextureCapabilities; TEXTURE_FORMATS.len()],
}

#[derive(Clone, Copy, Default)]
struct TextureCapabilities {
    roles: u32,
    eight_samples: bool,
    tiled: bool,
    support2: u32,
}

impl Default for FormatSupport {
    fn default() -> Self {
        Self {
            modern_draw: false,
            shader_buffer_views: false,
            depth_shader_views: false,
            stream_output: false,
            comparison: false,
            gather: false,
            textures: [TextureCapabilities::default(); TEXTURE_FORMATS.len()],
        }
    }
}

impl FormatSupport {
    pub(super) fn for_renderer(renderer: &impl Renderer) -> Self {
        let output_logic = renderer.supports_output_logic();
        Self {
            modern_draw: renderer.supports_modern_draw(),
            shader_buffer_views: renderer.supports_shader_buffer_views(),
            depth_shader_views: renderer.supports_depth_shader_views(),
            stream_output: renderer.supports_stream_output(),
            comparison: renderer.supports_texture_comparison(),
            gather: renderer.supports_texture_gather(),
            textures: TEXTURE_FORMATS.map(|(_, format)| {
                let support = renderer.modern_texture_support(format);
                let atomics = if support.typed_uav_atomics {
                    match format {
                        PixelFormat::Typed(Typed::R32Float) => FORMAT2_UAV_ATOMIC_EXCHANGE,
                        PixelFormat::Typed(Typed::R32Uint | Typed::R32Sint) => {
                            FORMAT2_UAV_ATOMIC_ADD
                                | FORMAT2_UAV_ATOMIC_BITWISE_OPS
                                | FORMAT2_UAV_ATOMIC_COMPARE_STORE_OR_COMPARE_EXCHANGE
                                | FORMAT2_UAV_ATOMIC_EXCHANGE
                                | FORMAT2_UAV_ATOMIC_SIGNED_MIN_OR_MAX
                                | FORMAT2_UAV_ATOMIC_UNSIGNED_MIN_OR_MAX
                        }
                        _ => 0,
                    }
                } else {
                    0
                };
                let roles = texture_roles(support);
                let logic_op = if output_logic
                    && roles & FORMAT_RENDER_TARGET != 0
                    && matches!(format, PixelFormat::Typed(format) if OUTPUT_LOGIC_FORMATS.contains(&(format as u32)))
                {
                    FORMAT2_OUTPUT_MERGER_LOGIC_OP
                } else {
                    0
                };
                TextureCapabilities {
                    roles,
                    eight_samples: support.sample_count_eight,
                    tiled: renderer.supports_tiled_format(format),
                    support2: atomics | logic_op
                        | (if support.typed_uav_load {
                            FORMAT2_UAV_TYPED_LOAD
                        } else {
                            0
                        })
                        | (if support.typed_uav_store {
                            FORMAT2_UAV_TYPED_STORE
                        } else {
                            0
                        }),
                }
            }),
        }
    }

    pub(super) fn depth_shader_views(&self) -> bool {
        self.depth_shader_views
    }

    pub(super) fn extended_resource_sharing(&self) -> bool {
        use super::sharing::EXTENDED_SHARED_TEXTURE_FORMATS;

        EXTENDED_SHARED_TEXTURE_FORMATS.iter().all(|&format| {
            let base = FORMAT_TEXTURE2D | FORMAT_CPU_LOCKABLE;
            let roles = self.supports(Some(FeatureLevel::Level11_1), format);
            if matches!(format, 100..=105 | 107..=110) {
                let mut required = base
                    | FORMAT_SHADER_LOAD
                    | FORMAT_SHADER_SAMPLE
                    | FORMAT_SHADER_GATHER
                    | FORMAT_TYPED_UAV;
                if matches!(format, 100 | 103..=105 | 110) {
                    required |= FORMAT_RENDER_TARGET | FORMAT_BLENDABLE;
                }
                if matches!(format, 100 | 102) {
                    required |= FORMAT_MIP;
                }
                if format == 100 {
                    required |= FORMAT_MIP_AUTOGEN;
                }
                roles & required == required
                    && self.supports2(Some(FeatureLevel::Level11_1), format)
                        & FORMAT2_UAV_TYPED_STORE
                        != 0
            } else {
                roles & base == base
            }
        })
    }

    pub(super) fn texture_roles(&self, format: PixelFormat) -> u32 {
        TEXTURE_FORMATS
            .iter()
            .position(|&(_, known)| known == format)
            .map_or(0, |i| self.textures[i].roles)
    }

    pub(super) fn supports_eight(&self, format: PixelFormat) -> bool {
        TEXTURE_FORMATS
            .iter()
            .zip(self.textures)
            .any(|(&(_, known), caps)| known == format && caps.eight_samples)
    }

    pub(super) fn supports_tiled(&self, format: PixelFormat) -> bool {
        TEXTURE_FORMATS
            .iter()
            .zip(self.textures)
            .any(|(&(_, known), caps)| known == format && caps.tiled)
    }

    pub(super) fn supports_eight_dxgi(&self, format: u32) -> bool {
        TEXTURE_FORMATS
            .iter()
            .zip(self.textures)
            .any(|(&(dxgi, _), caps)| dxgi == format && caps.eight_samples)
    }

    pub(super) fn supports2(&self, level: Option<FeatureLevel>, format: u32) -> u32 {
        let mask = match level {
            Some(level) if level <= FeatureLevel::Level9_3 => 0,
            Some(level) if level < FeatureLevel::Level11_0 => FORMAT2_OUTPUT_MERGER_LOGIC_OP,
            _ => u32::MAX,
        };
        TEXTURE_FORMATS
            .iter()
            .position(|&(dxgi, _)| dxgi == format)
            .map_or(0, |index| self.textures[index].support2 & mask)
    }

    pub(super) fn supports(&self, level: Option<FeatureLevel>, format: u32) -> u32 {
        use crate::graphics::modern::TextureAspect;

        use super::{DepthTextureFormat as Depth, texture::ColorFamily};
        let color_family = ColorFamily::from_dxgi(format);
        let typeless_cpu_lock = color_family
            .map(ColorFamily::storage_format)
            .filter(|&storage| {
                level.is_none_or(|level| level >= FeatureLevel::Level10_0)
                    && match storage {
                        PixelFormat::Compressed(blocks) => {
                            super::texture::compressed_available(level, blocks)
                        }
                        _ => true,
                    }
            })
            .map_or(0, |storage| {
                self.texture_roles(storage) & FORMAT_CPU_LOCKABLE
            });
        if let Some(family) = Depth::from_shader_or_resource_dxgi(format)
            && color_family.is_none()
        {
            let physical = family.pixel_format();
            let roles = self.texture_roles(physical);
            let cpu_lockable = if level.is_none_or(|level| level >= FeatureLevel::Level10_0) {
                roles & FORMAT_CPU_LOCKABLE
            } else {
                0
            } | typeless_cpu_lock;
            if !self.depth_shader_views
                || roles & FORMAT_DEPTH_STENCIL == 0
                || level.is_some_and(|level| level < FeatureLevel::Level10_0)
            {
                return cpu_lockable;
            }
            let mut support = FORMAT_TEXTURE1D
                | FORMAT_TEXTURE2D
                | FORMAT_TEXTURECUBE
                | FORMAT_MIP
                | FORMAT_CAST_WITHIN_BIT_LAYOUT;
            if format != family as u32 {
                let depth_aspect = family.view_format(TextureAspect::Depth) == Some(format);
                support |= FORMAT_SHADER_LOAD;
                if depth_aspect {
                    support |= roles & FORMAT_SHADER_SAMPLE;
                }
                if (roles & FORMAT_MULTISAMPLE_RENDERTARGET != 0 || self.supports_eight(physical))
                    && (depth_aspect || level != Some(FeatureLevel::Level10_0))
                {
                    support |= FORMAT_MULTISAMPLE_LOAD;
                }
            }
            return support | cpu_lockable | self.sampler_roles(level, format, support);
        }
        let supports_cast = |family: ColorFamily| {
            family
                .views()
                .all(|view| self.texture_roles(view) & FORMAT_TEXTURE2D != 0)
        };
        if let Some(family) = color_family {
            let storage = family.storage_format();
            let roles = self.texture_roles(storage);
            if roles & FORMAT_TEXTURE2D == 0
                || level.is_some_and(|level| level < FeatureLevel::Level10_0)
                || matches!(storage, PixelFormat::Compressed(blocks) if !super::texture::compressed_available(level, blocks))
            {
                return typeless_cpu_lock;
            }
            return (roles
                & (FORMAT_TEXTURE1D
                    | FORMAT_TEXTURE2D
                    | FORMAT_TEXTURE3D
                    | FORMAT_TEXTURECUBE
                    | FORMAT_MIP))
                | typeless_cpu_lock
                | if supports_cast(family) {
                    FORMAT_CAST_WITHIN_BIT_LAYOUT
                } else {
                    0
                };
        }
        let mut texture = TEXTURE_FORMATS
            .iter()
            .enumerate()
            .find(|(_, (id, _))| *id == format)
            .map_or(0, |(index, (_, format))| {
                let mut roles = self.textures[index].roles;
                if format.attachment_depth() {
                    roles &= !FORMAT_SHADER_SAMPLE;
                }
                if level.is_some_and(|level| level < FeatureLevel::Level11_0) {
                    roles &= !FORMAT_TYPED_UAV;
                }
                if level.is_some_and(|level| level <= FeatureLevel::Level9_3) {
                    roles &= !(FORMAT_TEXTURE1D | FORMAT_MULTISAMPLE_LOAD);
                    if format.attachment_depth() {
                        roles &= !(FORMAT_TEXTURECUBE | FORMAT_MIP);
                    }
                    if matches!(format, PixelFormat::A8Unorm | PixelFormat::Rg8Unorm) {
                        roles &= !(FORMAT_TEXTURE3D | FORMAT_TEXTURECUBE);
                    }
                }
                if matches!(format, PixelFormat::Z32Float | PixelFormat::Z32FloatS8)
                    && level.is_some_and(|level| level <= FeatureLevel::Level9_3)
                {
                    return 0;
                }
                if let PixelFormat::Typed(typed) = format
                    && !super::texture::typed_available(level, *typed)
                {
                    return roles & FORMAT_CPU_LOCKABLE;
                }
                if let PixelFormat::Compressed(format) = format {
                    if !super::texture::compressed_available(level, *format) {
                        return 0;
                    }
                    if level.is_some_and(|level| level <= FeatureLevel::Level9_3) {
                        return roles & !FORMAT_TEXTURE3D;
                    }
                }
                roles
            });
        if texture & FORMAT_TEXTURE2D != 0
            && level.is_none_or(|level| level >= FeatureLevel::Level10_0)
            && (ColorFamily::for_typed_view(format).is_some_and(supports_cast)
                || self.depth_shader_views && matches!(format, 20 | 40 | 45 | 55))
        {
            texture |= FORMAT_CAST_WITHIN_BIT_LAYOUT;
        }
        if texture & FORMAT_DISPLAY != 0
            && ColorFamily::for_typed_view(format).is_some_and(|family| {
                family.casts_back_buffer()
                    && family
                        .views()
                        .all(|view| self.texture_roles(view) & FORMAT_RENDER_TARGET != 0)
            })
        {
            texture |= FORMAT_BACK_BUFFER_CAST;
        }
        let buffer = if self.shader_buffer_views {
            match format {
                0 if level.is_none_or(|level| level >= FeatureLevel::Level11_0) => {
                    FORMAT_BUFFER | FORMAT_CPU_LOCKABLE
                }
                format
                    if level.is_none_or(|level| level >= FeatureLevel::Level10_0)
                        && super::compute::decode_typed_buffer_format(format).is_some() =>
                {
                    FORMAT_BUFFER
                }
                _ => 0,
            }
        } else {
            0
        };
        if !self.modern_draw {
            return texture | buffer;
        }
        let vertex = super::shader::vertex_format_for_dxgi(format)
            .filter(|&vertex| super::shader::vertex_format_supported(level, vertex))
            .map_or(0, |_| FORMAT_IA_VERTEX_BUFFER);
        let stream_output = if self.stream_output
            && level.is_none_or(|level| level >= FeatureLevel::Level10_0)
            && super::stream_output::format_supported(format)
        {
            FORMAT_SO_BUFFER
        } else {
            0
        };
        texture
            | buffer
            | self.sampler_roles(level, format, texture)
            | vertex
            | stream_output
            | match format {
                42 if level != Some(FeatureLevel::Level9_1) => FORMAT_IA_INDEX_BUFFER,
                57 => FORMAT_IA_INDEX_BUFFER,
                _ => 0,
            }
    }

    fn sampler_roles(&self, level: Option<FeatureLevel>, format: u32, available: u32) -> u32 {
        use FeatureLevel::*;
        let required = FORMAT_TEXTURE2D | FORMAT_SHADER_LOAD;
        if !self.modern_draw || available & required != required {
            return 0;
        }
        let level = level.unwrap_or(Level11_0);
        let comparison =
            self.comparison && level >= Level10_0 && matches!(format, 21 | 41 | 46 | 56);
        let gather = self.gather
            && match level {
                Level10_1 => {
                    matches!(format, 21 | 41 | 46 | 54 | 56 | 58 | 61 | 63 | 100..=105 | 107..=110)
                }
                Level11_0 | Level11_1 | Level12_0 | Level12_1 => matches!(
                    format,
                    2 | 10 | 11 | 13 | 16 | 21 | 24 | 26 | 28 | 29 | 31 | 34 | 35 | 37
                    | 41 | 46 | 49 | 51 | 54 | 56 | 58 | 61 | 63 | 65 | 67..=69
                    | 71 | 72 | 74 | 75 | 77 | 78 | 80 | 81 | 83..=88 | 91 | 93
                    | 95 | 96 | 98..=105 | 107..=110 | 115
                ),
                _ => false,
            };
        (if comparison {
            FORMAT_SHADER_SAMPLE_COMPARISON
        } else {
            0
        }) | (if gather { FORMAT_SHADER_GATHER } else { 0 })
            | (if comparison && gather && level >= Level11_0 {
                FORMAT_SHADER_GATHER_COMPARISON
            } else {
                0
            })
    }
}

fn texture_roles(roles: TextureSupport) -> u32 {
    [
        (roles.texture_1d, FORMAT_TEXTURE1D),
        (roles.texture_2d, FORMAT_TEXTURE2D),
        (roles.texture_3d, FORMAT_TEXTURE3D),
        (roles.texture_cube, FORMAT_TEXTURECUBE),
        (roles.shader_load, FORMAT_SHADER_LOAD),
        (roles.typed_uav_store, FORMAT_TYPED_UAV),
        (roles.shader_sample, FORMAT_SHADER_SAMPLE),
        (roles.mip, FORMAT_MIP),
        (roles.mip_autogen, FORMAT_MIP_AUTOGEN),
        (roles.render_target, FORMAT_RENDER_TARGET),
        (roles.blendable, FORMAT_BLENDABLE),
        (roles.depth_stencil, FORMAT_DEPTH_STENCIL),
        (roles.sample_count_four, FORMAT_MULTISAMPLE_RENDERTARGET),
        (roles.multisample_resolve, FORMAT_MULTISAMPLE_RESOLVE),
        (roles.multisample_load, FORMAT_MULTISAMPLE_LOAD),
        (roles.cpu_lockable, FORMAT_CPU_LOCKABLE),
        (roles.display, FORMAT_DISPLAY),
    ]
    .iter()
    .filter(|(available, _)| *available)
    .fold(0, |mask, (_, role)| mask | role)
}

impl super::creation::Profile {
    fn supports_multisample_forced_one_and_no_overwrite_srv(
        &self,
        level: Option<FeatureLevel>,
    ) -> bool {
        level.is_none_or(|level| level >= FeatureLevel::Level10_0)
            && self.forced_sampling
            && self.versioned_transfers
            && self.formats.shader_buffer_views
    }

    pub(super) fn d3d11_options(&self, level: Option<FeatureLevel>) -> [bool; 14] {
        let transfers = self.versioned_transfers;
        let logic = self.output_logic && level.is_none_or(|level| level >= FeatureLevel::Level10_0);
        let uav_only_forced_sampling =
            self.forced_sampling && level.is_some_and(|level| level >= FeatureLevel::Level11_0);
        let forced_one_and_no_overwrite_srv =
            self.supports_multisample_forced_one_and_no_overwrite_srv(level);
        [
            logic,                           // OutputMergerLogicOp
            uav_only_forced_sampling,        // UAVOnlyRenderingForcedSampleCount
            transfers,                       // DiscardAPIsSeenByDriver
            transfers,                       // FlagsForUpdateAndCopySeenByDriver
            transfers,                       // ClearView
            transfers,                       // CopyWithOverlap
            transfers,                       // ConstantBufferPartialUpdate
            transfers,                       // ConstantBufferOffsetting
            transfers,                       // MapNoOverwriteOnDynamicConstantBuffer
            forced_one_and_no_overwrite_srv, // MapNoOverwriteOnDynamicBufferSRV
            forced_one_and_no_overwrite_srv, // MultisampleRTVWithForcedSampleCountOne
            false,                           // SAD4ShaderInstructions
            false,                           // ExtendedDoublesShaderInstructions
            self.extended_resource_sharing,  // ExtendedResourceSharing
        ]
    }
}

impl Device {
    pub(super) fn supports_default_resource_mapping(&self) -> bool {
        self.2.default_resource_mapping
            && self
                .feature_level()
                .is_none_or(|level| level >= FeatureLevel::Level11_0)
    }

    pub(super) fn supports_multisample_forced_one_and_no_overwrite_srv(&self) -> bool {
        self.2
            .supports_multisample_forced_one_and_no_overwrite_srv(self.feature_level())
    }

    pub(super) fn supports_extended_resource_sharing(&self) -> bool {
        self.2.extended_resource_sharing
    }

    pub(super) fn supports_depth_only_clear_view(&self) -> bool {
        self.2.versioned_transfers
            && [PixelFormat::Z16, PixelFormat::Z32Float]
                .into_iter()
                .all(|format| self.2.formats.texture_roles(format) & FORMAT_DEPTH_STENCIL != 0)
    }

    pub fn check_format_support(&self, format: u32) -> Result<u32> {
        check_format_enum(format)?;
        self.dxgi_device().check_live()?;
        Ok(self.2.formats.supports(self.feature_level(), format))
    }

    pub fn check_multisample_quality_levels(&self, format: u32, sample_count: u32) -> Result<u32> {
        if !(1..=32).contains(&sample_count) {
            return Err(Error::INVALID_ARGUMENT);
        }
        let support = self.check_format_support(format)?;
        let (format, support) = if support != 0
            && let Some(family) = super::DepthTextureFormat::from_shader_or_resource_dxgi(format)
        {
            let dsv = family.depth_stencil_format();
            (dsv, self.2.formats.supports(self.feature_level(), dsv))
        } else {
            (format, support)
        };
        let available = match sample_count {
            1 => support & (FORMAT_RENDER_TARGET | FORMAT_DEPTH_STENCIL) != 0,
            4 => support & FORMAT_MULTISAMPLE_RENDERTARGET != 0,
            8 => {
                self.feature_level()
                    .is_none_or(|level| level > FeatureLevel::Level9_3)
                    && self.2.formats.supports_eight_dxgi(format)
            }
            _ => false,
        };
        Ok(u32::from(available))
    }

    pub fn check_feature_support(&self, feature: u32, data: &mut [u8]) -> Result<()> {
        let size = match feature {
            FEATURE_DOUBLES | FEATURE_D3D10_X_HARDWARE_OPTIONS => 4,
            FEATURE_THREADING
            | FEATURE_FORMAT_SUPPORT
            | FEATURE_FORMAT_SUPPORT2
            | FEATURE_SHADER_MIN_PRECISION_SUPPORT => 8,
            FEATURE_D3D11_OPTIONS => 56,
            FEATURE_D3D11_OPTIONS1 => 16,
            FEATURE_D3D11_OPTIONS2 => 32,
            // OPTIONS4 is one BOOL. NV12 plane sharing is not admitted by the broker.
            FEATURE_D3D11_OPTIONS3 | FEATURE_D3D11_OPTIONS4 => 4,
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
                const D3D11_FORMAT_SUPPORT2_TILED: u32 = 0x200;
                let tiled = self
                    .tiled_format_from_dxgi(format)
                    .is_some_and(|pixel| self.supports_tiled_format(pixel));
                self.2.formats.supports2(self.feature_level(), format)
                    | (u32::from(tiled) * D3D11_FORMAT_SUPPORT2_TILED)
            };
            data[4..].copy_from_slice(&value.to_le_bytes());
        } else if feature == FEATURE_D3D11_OPTIONS {
            let supported = self.2.d3d11_options(self.feature_level());
            for (bytes, value) in data.chunks_exact_mut(4).zip(supported) {
                bytes.copy_from_slice(&u32::from(value).to_le_bytes());
            }
        } else if feature == FEATURE_D3D11_OPTIONS1 {
            write_options(
                data,
                [
                    self.tiled_resources_tier(),
                    u32::from(self.supports_min_max_filtering()),
                    u32::from(self.supports_depth_only_clear_view()),
                    u32::from(self.supports_default_resource_mapping()),
                ],
            );
        } else if feature == FEATURE_D3D11_OPTIONS2 {
            let raster = self.raster_capabilities();
            write_options(
                data,
                [
                    u32::from(raster.ps_specified_stencil_ref),
                    u32::from(raster.typed_uav_load_additional_formats),
                    u32::from(raster.rasterizer_ordered_views),
                    raster.conservative_rasterization_tier,
                    self.tiled_resources_tier(),
                    u32::from(self.supports_default_resource_mapping()),
                    0,
                    0,
                ],
            );
        } else if feature == FEATURE_D3D11_OPTIONS3 {
            write_options(
                data,
                [u32::from(
                    self.raster_capabilities()
                        .vp_and_rt_array_index_from_any_shader,
                )],
            );
        } else {
            data.fill(0);
        }
        Ok(())
    }
}

fn write_options<const N: usize>(data: &mut [u8], words: [u32; N]) {
    for (bytes, word) in data.chunks_exact_mut(4).zip(words) {
        bytes.copy_from_slice(&word.to_le_bytes());
    }
}

#[cfg(test)]
mod tests;
