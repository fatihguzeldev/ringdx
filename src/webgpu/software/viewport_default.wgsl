fn software_region_index(row: u32) -> u32 { return 0u; }

fn software_region(index: u32) -> SoftwareRegion {
    return SoftwareRegion(
        draw_params.viewport, draw_params.depth_range,
        vec4<u32>(draw_params.scissor.x, draw_params.row_bounds.z,
            draw_params.scissor.z, draw_params.row_bounds.w)
    );
}
const SOFTWARE_ROUTES_VIEWPORTS = false;
