//! The negotiated renderer bounds the explicit API. D3D11 and D3D12 use
//! different resource binding and heap contracts even on the same adapter.
use crate::graphics::{
    DeviceLimits, PixelFormat, Renderer,
    modern::{RasterCapabilities, TEXTURE_FORMATS, TextureSupport, multisample::*, pixel_format},
};

pub(in crate::direct3d::d3d12) struct Capabilities {
    pub video_processing: bool,
    pub limits: DeviceLimits,
    pub sampled_atlas_extent: u32,
    pub folded_atlas_planes: bool,
    pub raster: RasterCapabilities,
    pub vertex_streams: u32,
    pub qualification: Qualification,
    pub comparison: bool,
    pub gather: bool,
    pub depth_views: bool,
    pub color_positions: bool,
    pub pixel_waves: bool,
    pub software_pixel_waves: bool,
    pub mesh_statistics: bool,
    formats: [TextureSupport; TEXTURE_FORMATS.len()],
    tiled: [bool; TEXTURE_FORMATS.len()],
}

/// Mandatory paths for the explicit device. Only publish tiers after verifying
/// them together at their documented simultaneous limits.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Qualification {
    pub dimensions: bool,
    pub stages: bool,
    pub queries: bool,
    pub predication: bool,
    pub render_passes: bool,
    pub formats: bool,
    pub missing_multisample_format: Option<u32>,
    pub output_logic: bool,
    pub forced_sampling: bool,
    pub uav_all_stages: bool,
    pub additional_typed_loads: bool,
    pub min_max_filter: bool,
    pub rasterizer_ordered_views: bool,
    pub conservative_rasterization_tier: u32,
    pub resource_binding_tier: u32,
    pub resource_heap_tier: u32,
    pub tiled_resources_tier: u32,
    pub shader_model: u32,
    pub wave_lanes: Option<[u32; 2]>,
}

impl Qualification {
    pub fn feature_level(&self) -> Option<u32> {
        if !self.dimensions
            || !self.stages
            || !self.queries
            || !self.predication
            || !self.formats
            || self.missing_multisample_format.is_some()
            || !self.forced_sampling
            || self.shader_model < 0x51
            || self.resource_binding_tier < 1
            || self.resource_heap_tier < 1
        {
            return None;
        }
        if !self.output_logic || !self.uav_all_stages {
            return Some(0xb000);
        }
        if self.shader_model < 0x60
            || self.resource_binding_tier < 2
            || self.tiled_resources_tier < 2
            || !self.min_max_filter
            || !self.additional_typed_loads
        {
            return Some(0xb100);
        }
        if self.rasterizer_ordered_views && self.conservative_rasterization_tier >= 1 {
            Some(0xc100)
        } else {
            Some(0xc000)
        }
    }
}
impl Capabilities {
    pub fn support(&self, format: PixelFormat) -> TextureSupport {
        TEXTURE_FORMATS
            .iter()
            .position(|&(_, v)| v == format)
            .map_or_else(TextureSupport::default, |i| self.formats[i])
    }
    pub(super) fn supports_tiled(&self, format: PixelFormat, samples: u32) -> bool {
        self.qualification.tiled_resources_tier != 0
            && crate::graphics::tiled::tile_shape(format, samples, false).is_some()
            && TEXTURE_FORMATS
                .iter()
                .position(|&(_, p)| p == format)
                .is_some_and(|i| self.tiled[i] && self.formats[i].texture_2d)
    }

    pub fn query(renderer: &impl Renderer) -> Self {
        let limits = renderer.device_limits();
        let raster = renderer.d3d11_3_raster_capabilities();
        let vertex_streams = renderer.modern_vertex_streams();
        let formats = TEXTURE_FORMATS.map(|(_, format)| {
            let support = renderer.modern_texture_support(format);
            if format.block_extent() == 1 {
                return support;
            }
            // Block-compressed resources are single-sample shader inputs only.
            TextureSupport {
                texture_1d: support.texture_1d,
                texture_2d: support.texture_2d,
                texture_3d: support.texture_3d,
                texture_cube: support.texture_cube,
                shader_load: support.shader_load,
                shader_sample: support.shader_sample,
                mip: support.mip,
                ..Default::default()
            }
        });

        let comparison = renderer.supports_texture_comparison();
        let gather = renderer.supports_texture_gather();
        let depth_views = renderer.supports_depth_shader_views();
        let mut caps = Self {
            video_processing: renderer.video_support().rgb,
            limits,
            sampled_atlas_extent: renderer.sampled_atlas_extent(),
            folded_atlas_planes: renderer.supports_folded_atlas_planes(),
            raster,
            vertex_streams,
            formats,
            tiled: TEXTURE_FORMATS.map(|(_, format)| renderer.supports_tiled_format(format)),
            comparison,
            gather,
            depth_views,
            color_positions: renderer.supports_color_sample_positions(),
            pixel_waves: renderer.supports_pixel_waves(),
            software_pixel_waves: renderer.supports_software_pixel_waves(),
            mesh_statistics: renderer.supports_mesh_statistics(),
            qualification: Qualification::default(),
        };
        let modern = renderer.supports_modern_draw();
        let supported = |dxgi| {
            pixel_format(dxgi)
                .map(|format| caps.support(format))
                .unwrap_or_default()
        };
        let typed = |code| {
            let t = supported(code);
            t.typed_uav_load && t.typed_uav_store
        };
        let storage = [41, 42, 43].into_iter().all(typed);
        let shader_files = modern
            && renderer.supports_d3d11_compute_limits()
            && renderer.supports_d3d11_resource_limits()
            && renderer.supports_shader_buffer_views();
        let stages = shader_files
            && renderer.supports_stream_output()
            && depth_views
            && gather
            && comparison;
        let binding = shader_files && storage;
        let formats = storage
            && [71, 72, 74, 75, 77, 78, 80, 81, 83, 84, 95, 96, 98, 99]
                .into_iter()
                .all(|code| {
                    let t = supported(code);
                    t.texture_2d && t.texture_cube && t.shader_sample && t.mip
                });
        // Test 2D and volume grants separately. A missing volume projection
        // must not remove support for 2D null tiles and mapping feedback.
        let min_max_filter = renderer.supports_min_max_filtering();
        let tiled = binding
            && stages
            && formats
            && min_max_filter
            && renderer.tiled_resources_tier() >= 2
            && TEXTURE_FORMATS.iter().enumerate().all(|(i, &(_, fmt))| {
                !caps.formats[i].texture_2d
                    || crate::graphics::tiled::tile_shape(fmt, 1, false).is_none()
                    || caps.tiled[i]
            });
        let volumes = tiled
            && renderer.tiled_resources_tier() >= 3
            && limits.texture_3d >= 2048
            && supported(28).texture_3d
            && TEXTURE_FORMATS.iter().enumerate().all(|(i, &(_, fmt))| {
                !caps.formats[i].texture_3d
                    || crate::graphics::tiled::tile_shape(fmt, 1, true).is_none()
                    || caps.tiled[i]
            });
        let uav_all_stages = binding && renderer.supports_d3d11_1_unordered_access();
        // A full heap must remain indexable after an overlapping range has
        // been folded. A single atlas layer or a pixel-only UAV bank cannot
        // satisfy the simultaneous per-stage descriptor budget.
        let tier_two = uav_all_stages
            && stages
            && caps.folded_atlas_planes
            && caps.sampled_atlas_extent >= 16_384
            && limits.texture_array_layers >= 2048
            && limits.texture_2d >= 16_384
            && limits.buffer_bytes >= 128 << 20;
        // Native pre-raster/fragment waves, 32-lane compute exchanges and
        // four-lane software pixel groups share one externally visible range.
        let wave_lanes = renderer
            .subgroup_range()
            .filter(|&[lo, hi]| {
                binding
                    && stages
                    && caps.pixel_waves
                    && caps.software_pixel_waves
                    && lo >= 4
                    && hi <= 128
                    && lo <= hi
                    && lo.is_power_of_two()
                    && hi.is_power_of_two()
            })
            .map(|[_, hi]| [4, hi.max(32)]);
        caps.qualification = Qualification {
            dimensions: limits.texture_2d >= 16384
                && limits.texture_3d >= 2048
                && limits.texture_array_layers >= 2048
                && limits.buffer_bytes >= 128 << 20
                && limits.render_targets >= 8
                && vertex_streams >= 32
                && limits.stride >= 2048,
            stages,
            predication: modern && renderer.supports_occlusion_predicates(),
            render_passes: modern
                && renderer.supports_render_pass_emulation()
                && limits.render_targets >= 8
                && depth_views
                && supported(45).depth_stencil
                && supported(45).sample_count_four
                && supported(28).render_target
                && supported(28).multisample_resolve
                && supported(28).shader_load
                && supported(28).typed_uav_store,
            queries: renderer.supports_queue_completion()
                && renderer.supports_counted_occlusion()
                && renderer.supports_pipeline_statistics()
                && renderer.timestamp_frequency().is_some_and(|hz| hz != 0),
            formats,
            missing_multisample_format: caps.missing_multisample_format(),
            output_logic: modern && renderer.supports_output_logic(),
            forced_sampling: modern && renderer.supports_forced_sampling(),
            additional_typed_loads: raster.typed_uav_load_additional_formats
                && [2, 3, 4, 10, 12, 14, 28, 30, 32, 54, 57, 59, 61, 62, 64]
                    .into_iter()
                    .all(typed),
            min_max_filter,
            rasterizer_ordered_views: raster.rasterizer_ordered_views,
            conservative_rasterization_tier: raster.conservative_rasterization_tier,
            // Separate heap categories and per-stage descriptor files are
            // independent of the ability to implement an entire shader model.
            resource_heap_tier: u32::from(
                modern && depth_views && limits.buffer_bytes >= 128 << 20,
            ),
            resource_binding_tier: u32::from(binding) + u32::from(tier_two),
            shader_model: if wave_lanes.is_some() {
                0x60
            } else if binding && stages {
                0x51
            } else {
                0
            },
            wave_lanes,
            uav_all_stages,
            tiled_resources_tier: if volumes {
                3
            } else if tiled {
                2
            } else {
                0
            },
        };
        caps
    }
    fn missing_multisample_format(&self) -> Option<u32> {
        let supports = |code| {
            pixel_format(code)
                .map(|f| self.support(f))
                .unwrap_or_default()
        };
        REQUIRED_EIGHT_SAMPLE
            .iter()
            .copied()
            .find(|&code| {
                let t = supports(code);
                !t.sample_count_eight || !t.sample_count_four
            })
            .or_else(|| {
                EXTRA_FOUR_SAMPLE
                    .iter()
                    .copied()
                    .find(|&code| !supports(code).sample_count_four)
            })
            .or_else(|| {
                REQUIRED_MULTISAMPLE_LOAD
                    .iter()
                    .copied()
                    .find(|&code| match code {
                        21 | 22 => !self.depth_views || !supports(20).sample_count_four,
                        46 | 47 => !self.depth_views || !supports(45).sample_count_four,
                        _ => !supports(code).multisample_load,
                    })
            })
            .or_else(|| {
                REQUIRED_MULTISAMPLE_RESOLVE
                    .iter()
                    .copied()
                    .find(|&code| !supports(code).multisample_resolve)
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn each_level_requires_every_lower_contract() {
        let mut q = Qualification {
            dimensions: true,
            stages: true,
            queries: true,
            predication: true,
            formats: true,
            forced_sampling: true,
            resource_binding_tier: 1,
            resource_heap_tier: 1,
            shader_model: 0x51,
            ..Default::default()
        };
        assert_eq!(q.feature_level(), Some(0xb000));
        q.output_logic = true;
        q.uav_all_stages = true;
        assert_eq!(q.feature_level(), Some(0xb100));
        q.tiled_resources_tier = 2;
        q.resource_binding_tier = 2;
        q.min_max_filter = true;
        q.additional_typed_loads = true;
        assert_eq!(q.feature_level(), Some(0xb100));
        q.shader_model = 0x60;
        assert_eq!(q.feature_level(), Some(0xc000));
        q.rasterizer_ordered_views = true;
        q.conservative_rasterization_tier = 3;
        assert_eq!(q.feature_level(), Some(0xc100));
        macro_rules! drop_grant {
            ($field:ident, $value:expr, $level:expr) => {
                assert_eq!(
                    Qualification {
                        $field: $value,
                        ..q
                    }
                    .feature_level(),
                    $level,
                    stringify!($field)
                );
            };
        }
        drop_grant!(dimensions, false, None);
        drop_grant!(stages, false, None);
        drop_grant!(queries, false, None);
        drop_grant!(predication, false, None);
        drop_grant!(formats, false, None);
        drop_grant!(forced_sampling, false, None);
        drop_grant!(missing_multisample_format, Some(28), None);
        drop_grant!(resource_heap_tier, 0, None);
        drop_grant!(resource_binding_tier, 0, None);
        drop_grant!(shader_model, 0x50, None);
        drop_grant!(output_logic, false, Some(0xb000));
        drop_grant!(uav_all_stages, false, Some(0xb000));
        drop_grant!(shader_model, 0x51, Some(0xb100));
        drop_grant!(resource_binding_tier, 1, Some(0xb100));
        drop_grant!(tiled_resources_tier, 1, Some(0xb100));
        drop_grant!(min_max_filter, false, Some(0xb100));
        drop_grant!(additional_typed_loads, false, Some(0xb100));
        drop_grant!(rasterizer_ordered_views, false, Some(0xc000));
        drop_grant!(conservative_rasterization_tier, 0, Some(0xc000));
    }
}
