fn measure_geometry_row(row: u32, instance: u32) {
    let count = software_raster_begin(row, instance);
    let input = resident_input_primitives;
    if resident_accepted != 0u { software_add_statistic(0u, resident_accepted); }
    if input != 0u {
        software_add_statistic(1u, input);
        software_add_statistic(2u, input * dx_geom_corners);
        software_add_statistic(3u, input * dx_geom_instances);
    }
    let total = count + geometry_other_primitives;
    if total != 0u { software_add_statistic(4u, total); }
    for (var primitive = 0u; primitive < count; primitive++) {
        _ = software_raster_primitive(row, row, instance, primitive);
    }
}

@compute @workgroup_size(1)
fn software_inline_statistics(@builtin(workgroup_id) group: vec3u,
                              @builtin(num_workgroups) groups: vec3u) {
    resident_measure = true;
    software_begin_workgroup(0u);
    resident_set_workgroup(group.x);
    let shape = software_raster_shape(true);
    if SOFTWARE_INLINE_INDEXED {
        // The strip tail and restart state belong to one worker for this instance.
        var instance = group.x;
        while instance < shape.y {
            for (var row = 0u; row < shape.x; row++) {
                measure_geometry_row(row, instance);
            }
            if shape.y - instance <= groups.x { break; }
            instance += groups.x;
        }
    } else {
        for (var instance = 0u; instance < shape.y; instance++) {
            var row = group.x;
            while row < shape.x {
                measure_geometry_row(row, instance);
                if shape.x - row <= groups.x { break; }
                row += groups.x;
            }
        }
    }
}
