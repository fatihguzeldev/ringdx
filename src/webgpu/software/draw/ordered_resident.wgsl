@compute @workgroup_size(1)
fn software_draw() {
    software_begin_serial();
    let shape = software_raster_shape(true);
    for (var instance = 0u; instance < shape.y; instance++) {
        for (var row = 0u; row < shape.x; row++) {
            let outputs = software_raster_begin(row, instance);
            for (var part = 0u; part < outputs; part++) {
                let count = software_raster_batch(row, row, instance, part);
                for (var emitted = 0u; emitted < count; emitted++) {
                    let primitive = software_raster_output(row, row, instance, part, emitted);
                    if (draw_params.raster_state.w & 4u) != 0u {
                        ordered_consume_primitive(primitive, row);
                    }
                }
            }
        }
    }
}
