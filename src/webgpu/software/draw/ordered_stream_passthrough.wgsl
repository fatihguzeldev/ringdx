alias DemandOutputs = array<vec4u, 32>;
const dx_geom_corners = SOFTWARE_CORNERS;
const dx_geom_instances = 0u;
const dx_geom_arity = SOFTWARE_CORNERS;

fn ordered_stream_capture(row: u32) {
    let bytes = dx_capture_reserve_primitive(0u, SOFTWARE_CORNERS);
    if all(bytes == vec4u()) { return; }
    for (var corner = 0u; corner < SOFTWARE_CORNERS; corner++) {
        var output: DemandOutputs;
        for (var slot = 0u; slot < draw_params.geometry.y; slot++) {
            output[slot] = software_vertex(row, corner, slot);
        }
        dx_capture_vertex(output, corner, 0u);
    }
    dx_capture_commit_primitive(0u, bytes);
}
