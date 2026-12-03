fn ordered_measure_input(outputs: u32) {
    let input = resident_input_primitives;
    let accepted = resident_accepted;
    let shaded = select(input * dx_geom_corners, accepted, RESIDENT_EFFECTFUL_VERTEX);
    software_add_statistic(0u, accepted);
    software_add_statistic(1u, input);
    software_add_statistic(2u, shaded);
    software_add_statistic(3u, input * dx_geom_instances);
    software_add_statistic(4u, outputs + geometry_other_primitives);
}

fn ordered_measure_output(count: u32) {}
