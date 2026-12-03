// Each worker measures a disjoint arithmetic progression of whole patches.
// The raster pass separately counts the fragments that survive pixel tests.
@compute @workgroup_size(1)
fn software_inline_statistics(@builtin(workgroup_id) group: vec3u,
                              @builtin(num_workgroups) groups: vec3u) {
    resident_measure = true;
    software_begin_workgroup(0u);
    resident_set_workgroup(group.x);
    let shape = software_raster_shape(true);
    if SOFTWARE_INLINE_INDEXED {
        // Each worker owns an entire index scan within an instance.
        var instance = group.x;
        while instance < shape.y {
            var vertices = 0u;
            for (var row = 0u; row < shape.x; row++) {
                let count = software_raster_begin(row, instance);
                vertices += u32(resident_index_accepted);
                if workgroupUniformLoad(&resident_patch_complete) {
                    resident_measure_patch(row, instance, count);
                }
            }
            software_add_statistic(0u, vertices);
            if shape.y - instance <= groups.x { break; }
            instance += groups.x;
        }
        return;
    }

    // Nonindexed patches are directly addressable, including within one instance.
    for (var instance = 0u; instance < shape.y; instance++) {
        var row = group.x;
        while row < shape.x {
            let count = software_raster_begin(row, instance);
            software_add_statistic(0u, PATCH_CORNERS);
            resident_measure_patch(row, instance, count);
            if shape.x - row <= groups.x { break; }
            row += groups.x;
        }
    }
}

fn resident_measure_patch(row: u32, instance: u32, count: u32) {
    software_add_statistic(1u, 1u);
    software_add_statistic(2u, PATCH_CORNERS);
    software_add_statistic(8u, 1u);
    software_add_statistic(9u, resident_domain_points);
    let invocations = software_geometry_invocations_per_input();
    for (var primitive = 0u; primitive < count; primitive++) {
        let emitted = software_raster_batch(row, row, instance, primitive);
        if invocations != 0u {
            software_add_statistic(3u, invocations);
            let generated = software_geometry_primitives(emitted);
            if generated != 0u { software_add_statistic(4u, generated); }
        }
        for (var index = 0u; index < emitted; index++) {
            _ = software_raster_output(row, row, instance, primitive, index);
        }
    }
}
