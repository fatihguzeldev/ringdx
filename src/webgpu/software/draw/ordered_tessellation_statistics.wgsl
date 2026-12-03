fn ordered_measure_input(outputs: u32) {
    if SOFTWARE_INLINE_INDEXED || RESIDENT_EFFECTFUL_VERTEX {
        software_add_statistic(0u, u32(resident_index_accepted));
    } else {
        software_add_statistic(0u, PATCH_CORNERS);
    }
    if RESIDENT_EFFECTFUL_VERTEX { software_add_statistic(2u, 1u); }
    if !resident_patch_complete { return; }
    if !RESIDENT_EFFECTFUL_VERTEX { software_add_statistic(2u, PATCH_CORNERS); }
    software_add_statistic(1u, 1u);
    software_add_statistic(8u, 1u);
    software_add_statistic(9u, resident_domain_points);
}

fn ordered_measure_output(count: u32) {
    let invocations = software_geometry_invocations_per_input();
    if invocations != 0u {
        software_add_statistic(3u, invocations);
        software_add_statistic(4u, software_geometry_primitives(count));
    }
}
