var<workgroup> ordered_primitive: SoftwarePrimitive;
var<workgroup> ordered_produced: bool;
var<workgroup> ordered_row: u32;
var<workgroup> ordered_input: vec2u;

@compute @workgroup_size(ORDERED_RASTER_LANES)
fn software_draw(@builtin(local_invocation_index) lane: u32) {
    software_begin_ordered(lane);
    if lane == 0u {
        ordered_input = vec2u(captured_arguments[0], captured_arguments[1]);
        ordered_stream_begin();
    }
    let shape = workgroupUniformLoad(&ordered_input);
    for (var instance = 0u; instance < shape.y; instance++) {
        var cursor: OrderedVertexCursor;
        loop {
            workgroupBarrier();
            if lane == 0u {
                inline_count_clipping = SOFTWARE_ORDERED_STATISTICS;
                if SOFTWARE_ADJACENCY_WIDTH != 0u {
                    ordered_produced = ordered_adjacency_next(&cursor, shape.x, instance);
                } else {
                    ordered_produced = ordered_vertex_next(&cursor, shape.x, instance, SOFTWARE_INLINE_INDEXED, SOFTWARE_INLINE_STRIP, SOFTWARE_CORNERS);
                }
                if ordered_produced {
                    ordered_row = inline_current_id;
                    ordered_stream_capture(ordered_row);
                    if (draw_params.raster_state.w & 4u) != 0u {
                        ordered_primitive = software_build_primitive(ordered_row);
                    }
                }
            }
            if !workgroupUniformLoad(&ordered_produced) { break; }
            if (draw_params.raster_state.w & 4u) != 0u {
                let primitive = workgroupUniformLoad(&ordered_primitive);
                let row = workgroupUniformLoad(&ordered_row);
                ordered_consume_primitive(primitive, row, lane);
            }
        }
        if SOFTWARE_ORDERED_STATISTICS && lane == 0u {
            software_add_statistic(0u, cursor.vertices);
            software_add_statistic(1u, cursor.primitive);
            software_add_statistic(2u, cursor.vertices);
        }
    }
    if lane == 0u { ordered_stream_end(); }
}
