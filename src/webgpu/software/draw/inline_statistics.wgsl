// The pixel workers repeat geometry for their destination pixels. Count the IA,
// vertex and clip stages independently of that raster work.
@compute @workgroup_size(1)
fn software_inline_statistics() {
    inline_count_clipping = true;
    let rows = software_raster_rows();
    let instances = software_instances();
    for (var instance = 0u; instance < instances; instance++) {
        var vertices = 0u;
        var primitives = 0u;
        for (var row = 0u; row < rows; row++) {
            _ = software_raster_primitive(row, row, instance, 0u);
            if SOFTWARE_INLINE_INDEXED && inline_accepted { vertices++; }
            if inline_emitted { primitives++; }
        }
        if !SOFTWARE_INLINE_INDEXED && primitives != 0u {
            if SOFTWARE_INLINE_STRIP {
                vertices = primitives + SOFTWARE_CORNERS - 1u;
            } else {
                vertices = primitives * SOFTWARE_CORNERS;
            }
        }
        if vertices != 0u { software_add_statistic(0u, vertices); }
        if primitives != 0u {
            software_add_statistic(1u, primitives);
            let shaded = primitives * SOFTWARE_CORNERS;
            software_add_statistic(2u, shaded);
            let part = primitives >> 16u;
            let carry = ((part & 65535u) * SOFTWARE_CORNERS + (((primitives & 65535u) * SOFTWARE_CORNERS) >> 16u)) >> 16u;
            if carry != 0u { atomicAdd(&primitive_page.statistics[5u], carry); }
        }
    }
}
