// Keep this expectation independent of Qualification::feature_level. Inspect
// the renderer grants and query concrete DXGI usages on the device under test.
// The 12.x rows also require the actual SM6 and descriptor acceptance results.
fn expected_explicit_level(
    renderer: &Renderer,
    device: &ringdx::direct3d::d3d12::Device,
) -> Result<u32, JsValue> {
    let limits = renderer.device_limits();
    let grants = [
        limits.texture_2d >= 16_384,
        limits.texture_3d >= 2048,
        limits.texture_array_layers >= 2048,
        limits.buffer_bytes >= 128 << 20,
        limits.render_targets >= 8,
        renderer.modern_vertex_streams() >= 32,
        limits.stride >= 2048,
        renderer.supports_modern_draw(),
        renderer.supports_stream_output(),
        renderer.supports_shader_buffer_views(),
        renderer.supports_depth_shader_views(),
        renderer.supports_texture_gather(),
        renderer.supports_texture_comparison(),
        renderer.supports_d3d11_compute_limits(),
        renderer.supports_d3d11_resource_limits(),
        renderer.supports_queue_completion(),
        renderer.timestamp_frequency().is_some_and(|hz| hz > 0),
        renderer.supports_pipeline_statistics(),
        renderer.supports_counted_occlusion(),
        renderer.supports_occlusion_predicates(),
        renderer.supports_forced_sampling(),
    ];
    if grants.contains(&false) {
        return Ok(0);
    }
    let usages = [
        // BC1-7 (typed) require 2D, cube, sampling and mipmaps.
        (
            0x12a0,
            0,
            &[71, 72, 74, 75, 77, 78, 80, 81, 83, 84, 95, 96, 98, 99][..],
        ),
        (0, 0xc0, &[41, 42, 43]),
        (
            0x400000,
            0,
            &[
                2, 3, 4, 6, 7, 8, 10, 11, 12, 13, 14, 16, 17, 18, 21, 22, 24, 25, 26, 28, 29, 30,
                31, 32, 34, 35, 36, 37, 38, 41, 42, 43, 46, 47, 49, 50, 51, 52, 54, 56, 57, 58, 59,
                61, 62, 63, 64, 65, 85, 87, 88, 91, 93,
            ],
        ),
        (
            0x40000,
            0,
            &[
                2, 6, 10, 11, 13, 16, 24, 26, 28, 29, 31, 34, 35, 37, 41, 49, 51, 54, 56, 58, 61,
                63, 65, 85, 86, 87, 88, 91, 93, 115,
            ],
        ),
    ];
    for (first, second, formats) in usages {
        for &format in formats {
            let [a, b] = device.format_support(format).map_err(js)?;
            if a & first != first || b & second != second {
                return Ok(0);
            }
        }
    }
    for format in [
        2, 3, 4, 10, 11, 12, 13, 14, 16, 17, 18, 20, 24, 25, 26, 28, 29, 30, 31, 32, 34, 35, 36,
        37, 38, 40, 41, 42, 43, 45, 49, 50, 51, 52, 54, 55, 56, 57, 58, 59, 61, 62, 63, 64, 65, 85,
        87, 88, 91, 93,
    ] {
        for samples in [4, 8] {
            if samples == 8 && format <= 4 {
                continue;
            }
            if device
                .multisample_quality_levels(format, samples, 0)
                .map_err(js)?
                == 0
            {
                return Ok(0);
            }
        }
    }
    if !renderer.supports_d3d11_1_unordered_access() || !renderer.supports_output_logic() {
        return Ok(0xb000);
    }
    let raster = renderer.d3d11_3_raster_capabilities();
    let subgroups = renderer.subgroup_range().is_some_and(|[lo, hi]| {
        lo >= 4 && lo <= hi && hi <= 128 && lo.count_ones() == 1 && hi.count_ones() == 1
    });
    if !subgroups
        || !renderer.supports_pixel_waves()
        || !renderer.supports_software_pixel_waves()
        || !renderer.supports_folded_atlas_planes()
        || renderer.sampled_atlas_extent() < 16_384
        || renderer.tiled_resources_tier() < 2
        || !renderer.supports_min_max_filtering()
        || !raster.typed_uav_load_additional_formats
    {
        return Ok(0xb100);
    }
    for format in [2, 3, 4, 10, 12, 14, 28, 30, 32, 54, 57, 59, 61, 62, 64] {
        let [_, support2] = device.format_support(format).map_err(js)?;
        if support2 & 0xc0 != 0xc0 || format == 28 && support2 & 0x200 == 0 {
            return Ok(0xb100);
        }
    }
    if raster.rasterizer_ordered_views && raster.conservative_rasterization_tier >= 1 {
        Ok(0xc100)
    } else {
        Ok(0xc000)
    }
}
