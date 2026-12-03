fn software_add_statistic(index: u32, value: u32) {
    if value == 0u { return; }
    let word = index * 2u;
    let prior = atomicAdd(&primitive_page.statistics[word], value);
    if prior > 0xffffffffu - value {
        atomicAdd(&primitive_page.statistics[word + 1u], 1u);
    }
}

fn software_count_clipping(invocations: u32, primitives: u32) {
    if (draw_params.raster_state.w & 4u) == 0u || !software_measure_clipping() { return; }
    if invocations != 0u { software_add_statistic(5u, invocations); }
    if primitives != 0u { software_add_statistic(6u, primitives); }
}

fn software_count_input(rows: u32) {
    if SOFTWARE_HAS_VERTEX_SHADER {
        let shaded = rows * SOFTWARE_CORNERS;
        var accepted = shaded;
        if draw_params.assembly.y != 0u {
            accepted = captured_arguments[4];
        }
        software_add_statistic(0u, accepted);
        software_add_statistic(1u, rows);
        software_add_statistic(2u, shaded);
    }
}

fn software_count_pixel() {
    if SOFTWARE_HAS_PIXEL_SHADER { software_add_statistic(7u, 1u); }
}
