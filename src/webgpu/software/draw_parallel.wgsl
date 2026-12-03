@compute @workgroup_size(8, 8)
fn software_draw(@builtin(global_invocation_id) id: vec3<u32>, @builtin(local_invocation_index) lane_index: u32) {
    software_begin_workgroup(lane_index);
    let passed = software_pixel(id.xy);
    if draw_params.draw_state.w != 0u {
        if SOFTWARE_INLINE_VERTEX {
            if passed != 0u { software_count_samples(passed); }
            return;
        }
        if lane_index == 0u { atomicStore(&tile_count, 0u); }
        workgroupBarrier();
        if passed != 0u { atomicAdd(&tile_count, passed); }
        workgroupBarrier();
        if lane_index == 0u {
            software_count_samples(atomicLoad(&tile_count));
        }
    }
}
