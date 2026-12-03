@compute @workgroup_size(8, 8)
fn software_draw(@builtin(local_invocation_id) lane: vec3u,
                 @builtin(local_invocation_index) index: u32,
                 @builtin(workgroup_id) group: vec3u,
                 @builtin(num_workgroups) groups: vec3u) {
    software_begin_workgroup(index);
    resident_set_workgroup(group.x);
    let tiles = (draw_params.scissor.zw - draw_params.scissor.xy + vec2u(7u)) / 8u;
    let total = tiles.x * tiles.y;
    for (var tile = group.x; tile < total; tile += groups.x) {
        let start = vec2u(tile % tiles.x, tile / tiles.x) * 8u;
        let passed = software_pixel(start + lane.xy);
        if passed != 0u && draw_params.draw_state.w != 0u { software_count_samples(passed); }
    }
}
