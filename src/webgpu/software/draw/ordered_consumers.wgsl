fn ordered_consume_primitive(primitive: SoftwarePrimitive, row: u32) {
    if primitive.lengths.x == 0u { return; }

    // Both bounds include a one-pixel apron for all subpixel sample positions.
    let left_top = vec2u(max(primitive.bounds.xy / 256 - 1, vec2i(0)));
    let right_bottom = vec2u(max(primitive.bounds.zw / 256 + 2, vec2i(0)));
    let begin = max(draw_params.scissor.xy, left_top);
    let end = min(draw_params.scissor.zw, right_bottom);
    for (var y = begin.y; y < end.y; y++) {
        for (var x = begin.x; x < end.x; x++) {
            var pixel = software_open_pixel(vec2u(x, y), true);
            software_shade_output(primitive, row, &pixel);
            let passed = software_close_pixel(&pixel);
            if draw_params.draw_state.w != 0u && passed != 0u {
                software_count_samples(passed);
            }
        }
    }
}
