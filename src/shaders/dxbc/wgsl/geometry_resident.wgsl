const SOFTWARE_INLINE_VERTEX = true;
const GEOMETRY_STRIP = (dx_geom_flags & 1u) != 0u;
const GEOMETRY_ADJACENCY_TAIL = GEOMETRY_STRIP && (dx_geom_flags & 8u) != 0u;

var<private> resident_lane: u32;
var<private> resident_base: u32;
var<private> resident_run: u32;
var<private> resident_next_id: u32;
var<private> resident_measure: bool;
var<private> resident_accepted: u32;
var<private> resident_input_primitives: u32;
var<workgroup> resident_shape: vec2u;
var<workgroup> resident_count: u32;
var<workgroup> resident_triangle: SoftwarePrimitive;

fn resident_set_workgroup(group: u32) { resident_base = group * RESIDENT_WORDS; }

fn resident_indexed_primitive(start: u32, local: u32, instance: u32, tail: bool) {
    for (var corner = 0u; corner < dx_geom_corners; corner++) {
        let row = dx_ia_corner(start, local, corner, dx_geom_corners,
            dx_geom_corners, dx_geom_flags, tail);
        resident_bind_vertex(row, instance, corner);
    }
    resident_geometry(resident_next_id);
    resident_next_id++;
    resident_input_primitives++;
}

fn resident_indexed_row(row: u32, instance: u32) {
    if row == 0u {
        resident_run = 0u;
        resident_next_id = 0u;
    }
    var raw = row;
    if SOFTWARE_INLINE_INDEXED { raw = inline_index(row); }
    let cut = SOFTWARE_INLINE_INDEXED && (GEOMETRY_STRIP || !RESIDENT_EFFECTFUL_VERTEX) && raw == inline_cut();
    resident_accepted = u32(!cut);
    if resident_accepted == 0u {
        if GEOMETRY_ADJACENCY_TAIL && resident_run >= dx_geom_corners {
            resident_indexed_primitive(row - resident_run, (resident_run - dx_geom_corners) / 2u,
                instance, true);
        }
        resident_run = 0u;
        return;
    }
    resident_shade_vertex(row, raw, instance);
    resident_run++;
    let start = row + 1u - resident_run;
    if GEOMETRY_ADJACENCY_TAIL {
        if resident_run >= 8u && (resident_run & 1u) == 0u {
            resident_indexed_primitive(start, (resident_run - 8u) / 2u, instance, false);
        }
        if row + 1u == captured_arguments[0] && resident_run >= dx_geom_corners {
            resident_indexed_primitive(start, (resident_run - dx_geom_corners) / 2u, instance, true);
        }
    } else if resident_run >= dx_geom_corners {
        resident_indexed_primitive(start, resident_run - dx_geom_corners, instance, false);
        if !GEOMETRY_STRIP { resident_run = 0u; }
    }
}

fn software_begin_workgroup(lane: u32) {
    resident_lane = lane;
    if lane == 0u {
        let count = captured_arguments[0];
        resident_shape = vec2u(select(dx_geom_count(count), count, SOFTWARE_INLINE_INDEXED || RESIDENT_EFFECTFUL_VERTEX), captured_arguments[1]);
    }
}

fn primitive_count() -> u32 { return dx_geom_count(captured_arguments[0]); }
fn software_raster_rows() -> u32 { return resident_shape.x; }
fn software_instances() -> u32 { return resident_shape.y; }
fn software_raster_shape(pixel_live: bool) -> vec2u { return workgroupUniformLoad(&resident_shape); }
fn software_measure_clipping() -> bool { return resident_measure; }
fn inline_primitive_id(row: u32) -> u32 { return row; }

fn software_vertex(primitive: u32, corner: u32, slot: u32) -> vec4u {
    return geometry_raster_vertex(corner, slot);
}

fn software_raster_begin(row: u32, instance: u32) -> u32 {
    // The previous row's output is reused only after every lane has consumed it.
    storageBarrier();
    if resident_lane == 0u {
        reset_geometry_output();
        resident_input_primitives = 0u;
        if SOFTWARE_INLINE_INDEXED || RESIDENT_EFFECTFUL_VERTEX {
            resident_indexed_row(row, instance);
        } else {
            dx_geom_assemble(row, instance, primitive_count());
            resident_geometry(row);
            resident_accepted = select(dx_geom_step, dx_geom_corners, row == 0u);
            resident_input_primitives = 1u;
        }
        resident_count = geometry_primitives;
    }
    storageBarrier();
    return workgroupUniformLoad(&resident_count);
}

fn software_raster_primitive(item: u32, row: u32, instance: u32, subprimitive: u32) -> SoftwarePrimitive {
    geometry_select_primitive(subprimitive);
    if resident_lane == 0u { resident_triangle = software_build_primitive(row); }
    return workgroupUniformLoad(&resident_triangle);
}
