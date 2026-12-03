fn ordered_consume_primitive(primitive: SoftwarePrimitive, row: u32, lane: u32) {
    if primitive.lengths.x == 0u { return; }

    // Both bounds include a one-pixel apron for all subpixel sample positions.
    let left_top = vec2u(max(primitive.bounds.xy / 256 - 1, vec2i(0)));
    let right_bottom = vec2u(max(primitive.bounds.zw / 256 + 2, vec2i(0)));
    let begin = max(draw_params.scissor.xy, left_top);
    let end = min(draw_params.scissor.zw, right_bottom);
    let size = max(begin, end) - begin;
    let count = size.x * size.y;
    storageBarrier();
    software_publish_image_writes();
    software_select_layer(row);
    var samples = 0u;
    for (var base = 0u; base < count; base += ORDERED_RASTER_LANES) {
        let index = base + lane;
        if index < count {
            let coordinates = begin + vec2u(index % size.x, index / size.x);
            var pixel = software_open_pixel(coordinates, true);
            software_shade_output(primitive, row, &pixel);
            software_record_samples(&samples, software_close_pixel(&pixel));
        }
        if ORDERED_RASTER_LANES == 1u {
            storageBarrier();
            software_publish_image_writes();
        }
    }
    if draw_params.draw_state.w != 0u && samples != 0u { software_count_samples(samples); }
    storageBarrier();
    software_publish_image_writes();
}
