@group(0) @binding(6) var<storage, read> captured_arguments: array<u32>;

@group(0) @binding(0) var<storage, read> captured: array<vec4<u32>>;
const SOFTWARE_INLINE_VERTEX = false;

fn primitive_count() -> u32 {
    if draw_params.assembly.y == 0u { return draw_params.geometry.x; }
    let first = draw_params.assembly.x;
    let total = captured_arguments[0] / SOFTWARE_CORNERS;
    return min(draw_params.geometry.x, max(total, first) - first);
}

fn software_vertex(primitive: u32, corner: u32, slot: u32) -> vec4<u32> {
    let vertex = (primitive + draw_params.assembly.x) * SOFTWARE_CORNERS
        + min(corner, SOFTWARE_CORNERS - 1u);
    return captured[vertex * draw_params.geometry.y + slot];
}

fn software_raster_rows() -> u32 { return primitive_page.row_count; }
fn software_instances() -> u32 { return 1u; }
fn software_raster_shape(pixel_live: bool) -> vec2u {
    return select(vec2u(0u), vec2u(software_raster_rows(), software_instances()), pixel_live);
}
fn software_begin_workgroup(lane: u32) {}
fn software_measure_clipping() -> bool {
    return SOFTWARE_PIPELINE_STATISTICS && (draw_params.output_layer & 65535u) == 0u;
}
fn software_raster_begin(row: u32, instance: u32) -> u32 { return 1u; }
fn software_raster_primitive(item: u32, row: u32, instance: u32, subprimitive: u32) -> SoftwarePrimitive {
    return primitive_page.rows[item];
}

@compute @workgroup_size(64)
fn software_setup(@builtin(global_invocation_id) id: vec3<u32>, @builtin(num_workgroups) grid: vec3<u32>) {
    let row = id.x + id.y * grid.x * 64u;
    let rows = primitive_count();
    if row == 0u {
        primitive_page.row_count = rows;
        if software_measure_clipping() { software_count_input(rows); }
    }
    if row >= rows { return; }
    let primitive = software_build_primitive(row);
    let wireframe = software_wireframe();
    if primitive.lengths.x == 0u {
        let edges = select(1u, 3u, wireframe);
        for (var edge = 0u; edge < edges; edge++) {
            primitive_page.rows[row * edges + edge].lengths.x = 0u;
        }
    } else if wireframe {
        let edges = wireframe_edges(primitive);
        for (var edge = 0u; edge < 3u; edge++) {
            primitive_page.rows[row * 3u + edge] = edges[edge];
        }
    } else {
        primitive_page.rows[row] = primitive;
    }
}
