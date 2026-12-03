const SOFTWARE_INLINE_VERTEX = true;

var<private> resident_lane: u32;
var<private> resident_measure: bool;
var<private> resident_domain_points: u32;
var<private> resident_input_indices: array<u32, 32>;
var<private> resident_input_count: u32;
var<private> resident_index_accepted: bool;
var<private> resident_next_patch: u32;
var<workgroup> resident_shape: vec2u;
var<workgroup> resident_count: u32;
var<workgroup> resident_patch_id: u32;
var<workgroup> resident_patch_complete: bool;
var<workgroup> resident_vertices: array<array<vec4u, 32>, 3>;
var<workgroup> resident_raster: SoftwarePrimitive;

fn patch_word(base: u32, offset: u32) -> u32 {
    let word = base + offset;
    return hull_patch[word / 4u][word % 4u];
}

fn point(mesh: ptr<function, Mesh>, uv: vec2u) {
    resident_store_point((*mesh).point_count, uv);
    (*mesh).point_count++;
}

fn index(mesh: ptr<function, Mesh>, value: u32) {
    resident_store_index((*mesh).index_count, value);
    (*mesh).index_count++;
}

fn primitive_count() -> u32 { return captured_arguments[0] / PATCH_CORNERS; }
fn software_begin_workgroup(lane: u32) {
    resident_lane = lane;
    if lane == 0u {
        let rows = select(primitive_count(), captured_arguments[0], SOFTWARE_INLINE_INDEXED);
        resident_shape = vec2u(rows, captured_arguments[1]);
    }
}
fn software_raster_shape(pixel_live: bool) -> vec2u { return workgroupUniformLoad(&resident_shape); }
fn software_measure_clipping() -> bool { return resident_measure; }
fn inline_primitive_id(row: u32) -> u32 {
    if SOFTWARE_INLINE_INDEXED { return resident_patch_id; }
    return row;
}

fn software_vertex(primitive: u32, corner: u32, slot: u32) -> vec4u {
    return resident_vertices[min(corner, SOFTWARE_CORNERS - 1u)][slot];
}

fn resident_prepare_patch(row: u32, instance: u32) -> u32 {
    if SOFTWARE_INLINE_INDEXED {
        resident_patch_complete = false;
        if row == 0u {
            resident_input_count = 0u;
            resident_next_patch = 0u;
        }
        let raw = inline_index(row);
        resident_index_accepted = raw != inline_cut();
        if !resident_index_accepted {
            resident_input_count = 0u;
            return 0u;
        }
        resident_input_indices[resident_input_count] = raw;
        resident_input_count++;
        if resident_input_count != PATCH_CORNERS { return 0u; }
        resident_input_count = 0u;
        resident_patch_complete = true;
        resident_patch_id = resident_next_patch;
        resident_next_patch++;
    } else {
        resident_patch_id = row;
    }
    for (var input_point = 0u; input_point < PATCH_CORNERS; input_point++) {
        let raw = select(row * PATCH_CORNERS + input_point, resident_input_indices[input_point], SOFTWARE_INLINE_INDEXED);
        dx_demand_vertex(raw, instance, input_point);
    }
    dx_demand_hull(resident_patch_id);
    var mesh = Mesh(0u, 0u, 0u);
    fixed_domain(&mesh, 0u);
    resident_domain_points = mesh.point_count;
    return select(mesh.index_count, mesh.point_count, params.inside.w == 0u) / SOFTWARE_CORNERS;
}

fn software_raster_begin(row: u32, instance: u32) -> u32 {
    // All lanes must finish using the previous patch's output and ID.
    if SOFTWARE_INLINE_INDEXED { workgroupBarrier(); }
    if resident_lane == 0u { resident_count = resident_prepare_patch(row, instance); }
    return workgroupUniformLoad(&resident_count);
}

fn software_raster_primitive(item: u32, row: u32, instance: u32, subprimitive: u32) -> SoftwarePrimitive {
    // Other lanes can still be interpolating the previous primitive.
    workgroupBarrier();
    if resident_lane == 0u {
        for (var corner = 0u; corner < SOFTWARE_CORNERS; corner++) {
            let index = subprimitive * SOFTWARE_CORNERS + corner;
            let point = select(resident_load_index(index), index, params.inside.w == 0u);
            dx_demand_domain(bitcast<vec3f>(point_coords(resident_load_point(point))), resident_patch_id);
            var outputs: array<vec4u, 32>;
            for (var slot = 0u; slot < RESIDENT_DOMAIN_REGISTERS; slot++) {
                outputs[slot] = domain_output[slot];
            }
            resident_vertices[corner] = outputs;
        }
        resident_raster = software_build_primitive(resident_patch_id);
    }
    return workgroupUniformLoad(&resident_raster);
}
