const dx_capture_has_geometry = true;
const SOFTWARE_INLINE_INDEXED = false;
var<private> captured_arguments: array<u32, 5>;

fn inline_index(row: u32) -> u32 { return dx_capture_index(row); }
fn inline_cut() -> u32 { return select(65535u, 0xffffffffu, dx_capture_layout.index.y == 4u); }

fn tess_capture_patch(primitive: u32, first: u32, instance: u32, indexed: bool) {
    for (var corner = 0u; corner < PATCH_CORNERS; corner++) {
        let row = first + corner;
        let raw = select(row, dx_capture_index(row), indexed);
        dx_demand_vertex(raw, instance, corner);
    }
    resident_patch_id = primitive;
    dx_demand_hull(primitive);
    var mesh = Mesh(0u, 0u, 0u);
    fixed_domain(&mesh, 0u);
    let count = select(mesh.index_count, mesh.point_count, params.inside.w == 0u) / RESIDENT_DOMAIN_CORNERS;
    if dx_capture_layout.index.w != 0u {
        dx_capture_statistic(1u, vec2u(1u, 0u));
        dx_capture_statistic(2u, vec2u(PATCH_CORNERS, 0u));
        dx_capture_statistic(3u, dx_capture_mul(count, dx_geom_instances));
        dx_capture_statistic(8u, vec2u(1u, 0u));
        dx_capture_statistic(9u, vec2u(mesh.point_count, 0u));
    }
    for (var subprimitive = 0u; subprimitive < count; subprimitive++) {
        for (var corner = 0u; corner < dx_geom_corners; corner++) {
            resident_domain_vertex(subprimitive, corner);
            geometry_capture_domain(corner);
        }
        dx_capture_primitive(primitive);
    }
}

@compute @workgroup_size(1)
fn capture_stream_output() {
    dx_capture_result = dx_capture_state;
    captured_arguments = dx_capture_result.arguments;
    let vertices = captured_arguments[0];
    let instances = captured_arguments[1];
    if vertices == 0u || instances == 0u { return; }
    let limit = 0xffffffffu;
    let quota = limit / vertices;
    if instances > quota && (instances - quota != 1u || limit % vertices != vertices - 1u) { return; }
    let indexed = dx_capture_layout.index.y != 0u;
    resident_set_workgroup(0u);
    for (var instance = 0u; instance < instances; instance++) {
        var input_vertices = 0u;
        if indexed {
            var accepted = 0u;
            var primitive = 0u;
            for (var row = 0u; row < vertices; row++) {
                if dx_capture_index(row) == inline_cut() {
                    accepted = 0u;
                    continue;
                }
                input_vertices++;
                accepted++;
                if accepted == PATCH_CORNERS {
                    tess_capture_patch(primitive, row + 1u - PATCH_CORNERS, instance, true);
                    primitive++;
                    accepted = 0u;
                }
            }
        } else {
            let patches = vertices / PATCH_CORNERS;
            input_vertices = patches * PATCH_CORNERS;
            for (var primitive = 0u; primitive < patches; primitive++) {
                tess_capture_patch(primitive, primitive * PATCH_CORNERS, instance, false);
            }
        }
        if dx_capture_layout.index.w != 0u {
            dx_capture_statistic(0u, vec2u(input_vertices, 0u));
        }
    }
    dx_capture_state = dx_capture_result;
}
