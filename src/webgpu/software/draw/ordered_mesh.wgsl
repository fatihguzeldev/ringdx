// Retire children in parent order without staging a speculative array of
// indirect commands. Only the amplification dispatch can write the payload.
var<workgroup> mesh_parents_live: u32;
var<workgroup> mesh_grid: vec3u;
var<workgroup> mesh_primitive: SoftwarePrimitive;

@compute @workgroup_size(ORDERED_RASTER_LANES)
fn software_draw(@builtin(local_invocation_index) lane: u32) {
    software_begin_ordered(lane);
    let input_stride = inline_metadata[0].y >> 2u;
    if lane == 0u {
        let live = min(mesh_parent_word(3u), captured_arguments[0]);
        mesh_parents_live = select(0u, live, captured_arguments[1] != 0u);
    }
    let parents = workgroupUniformLoad(&mesh_parents_live);
    for (var parent = 0u; parent < parents; parent++) {
        let base = parent * input_stride;
        if lane == 0u {
            mesh_grid = vec3u(mesh_parent_word(base), mesh_parent_word(base + 1u), mesh_parent_word(base + 2u));
        }
        let dims = workgroupUniformLoad(&mesh_grid);
        let groups = mesh_group_count(dims);
        for (var child = 0u; child < groups; child++) {
            let row = child / dims.x;
            mesh_child = vec4u(child % dims.x, row % dims.y, row / dims.y, base * 4u + 16u);
            if lane == 0u { mesh_arguments[0] = 0u; }
            mesh_group(lane);
            workgroupBarrier();
            let primitives = workgroupUniformLoad(&mesh_arguments[0]) / SOFTWARE_CORNERS;
            if SOFTWARE_ORDERED_STATISTICS && lane == 0u {
                software_add_statistic(10u, ORDERED_RASTER_LANES);
                software_add_statistic(1u, primitives);
            }
            for (var p = 0u; p < primitives; p++) {
                if lane == 0u {
                    inline_count_clipping = SOFTWARE_ORDERED_STATISTICS;
                    inline_current_id = p;
                    inline_set_order(0u);
                    for (var corner = 0u; corner < SOFTWARE_CORNERS; corner++) {
                        inline_shade(mesh_indices[p * SOFTWARE_CORNERS + corner], corner, 0u);
                    }
                    mesh_primitive = software_build_primitive(p);
                }
                let primitive = workgroupUniformLoad(&mesh_primitive);
                if (draw_params.raster_state.w & 4u) != 0u {
                    ordered_consume_primitive(primitive, p, lane);
                }
                workgroupBarrier();
            }
        }
    }
}
