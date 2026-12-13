// Only mesh-generated indexed lists use scoped counted streams. Each
// group publishes one draw record, including groups with no primitives.
@compute @workgroup_size(64)
fn software_inline_statistics(@builtin(local_invocation_index) lane: u32) {
    inline_count_clipping = true;
    let count = min(primitive_page.arguments[0], primitive_page.arguments[1]);
    for (var record = lane; record < count; record += 64u) {
        load_record(record);
        software_add_statistic(1u, primitive_count());
        for (var row = 0u; row < software_raster_rows(); row++) {
            _ = inline_build_primitive(row, 0u);
        }
    }
}
