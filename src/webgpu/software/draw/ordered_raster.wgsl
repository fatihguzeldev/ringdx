@compute @workgroup_size(1)
fn software_draw() {
    software_begin_serial();
    let index_count = captured_arguments[0];
    let instance_count = captured_arguments[1];
    for (var instance = 0u; instance < instance_count; instance++) {
        var cursor: OrderedVertexCursor;
        while ordered_vertex_next(&cursor, index_count, instance, SOFTWARE_INLINE_INDEXED, SOFTWARE_INLINE_STRIP, SOFTWARE_CORNERS) {
            if (draw_params.raster_state.w & 4u) == 0u { continue; }
            let row = inline_current_id;
            let primitive = software_build_primitive(row);
            ordered_consume_primitive(primitive, row);
        }
    }
}
