// Each worker measures a disjoint arithmetic progression of whole patches.
// The raster pass separately counts the fragments that survive pixel tests.
@compute @workgroup_size(1)
fn software_inline_statistics(@builtin(workgroup_id) group: vec3u,
                              @builtin(num_workgroups) groups: vec3u) {
    resident_measure = true;
    software_begin_workgroup(0u);
    resident_set_workgroup(group.x);
    let shape = software_raster_shape(true);
    for (var instance = 0u; instance < shape.y; instance++) {
        var row = group.x;
        while row < shape.x {
            let count = software_raster_begin(row, instance);
            software_add_statistic(0u, PATCH_CORNERS);
            software_add_statistic(1u, 1u);
            software_add_statistic(2u, PATCH_CORNERS);
            software_add_statistic(8u, 1u);
            software_add_statistic(9u, resident_domain_points);
            for (var primitive = 0u; primitive < count; primitive++) {
                _ = software_raster_primitive(row, row, instance, primitive);
            }
            // The packet count is unsigned and can reach u32::MAX.
            if shape.x - row <= groups.x { break; }
            row += groups.x;
        }
    }
}
