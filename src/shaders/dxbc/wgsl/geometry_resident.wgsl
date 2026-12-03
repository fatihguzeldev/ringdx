const SOFTWARE_INLINE_VERTEX = true;
const GEOMETRY_STRIP = (dx_geom_flags & 1u) != 0u;
const GEOMETRY_ADJACENCY_TAIL = GEOMETRY_STRIP && (dx_geom_flags & 8u) != 0u;

@group(0) @binding(10) var<storage, read_write> resident_outputs: array<u32>;

var<private> resident_lane: u32;
var<private> resident_base: u32;
var<private> resident_vertices: u32;
var<private> resident_primitives: u32;
var<private> resident_strip: u32;
var<private> resident_run: u32;
var<private> resident_next_id: u32;
var<private> resident_selected: vec3u;
var<workgroup> resident_shape: vec2u;
var<workgroup> resident_count: u32;
var<workgroup> resident_triangle: SoftwarePrimitive;

fn resident_set_workgroup(group: u32) { resident_base = group * RESIDENT_WORDS; }

fn geom_finish(_invocation: u32, _count: u32) {}

fn geom_emit(_invocation: u32, count: u32, _stream: u32, restart: bool,
             values: ptr<function, DemandOutputs>) -> u32 {
    if restart { resident_strip = 0u; }
    resident_strip++;
    resident_store_vertex(resident_base + resident_vertices * RESIDENT_COMPONENTS, *values);
    if resident_strip >= dx_geom_arity {
        let reverse = dx_geom_arity == 3u && (resident_strip & 1u) == 0u;
        resident_outputs[resident_base + RESIDENT_PRIMITIVES + resident_primitives]
            = resident_vertices | (u32(reverse) << 31u);
        resident_primitives++;
    }
    resident_vertices++;
    return count + 1u;
}

fn resident_geometry(primitive: u32) {
    for (var invocation = 0u; invocation < dx_geom_instances; invocation++) {
        dx_demand_geometry(primitive, invocation);
    }
}

fn resident_indexed_primitive(start: u32, local: u32, instance: u32, tail: bool) {
    for (var corner = 0u; corner < dx_geom_corners; corner++) {
        let row = dx_ia_corner(start, local, corner, dx_geom_corners,
            dx_geom_corners, dx_geom_flags, tail);
        dx_demand_vertex(inline_index(row), instance, corner);
    }
    resident_geometry(resident_next_id);
    resident_next_id++;
}

fn resident_indexed_row(row: u32, instance: u32) {
    if row == 0u {
        resident_run = 0u;
        resident_next_id = 0u;
    }
    if inline_index(row) == inline_cut() {
        if GEOMETRY_ADJACENCY_TAIL && resident_run >= dx_geom_corners {
            resident_indexed_primitive(row - resident_run, (resident_run - dx_geom_corners) / 2u,
                instance, true);
        }
        resident_run = 0u;
        return;
    }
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
        resident_shape = vec2u(select(dx_geom_count(count), count, SOFTWARE_INLINE_INDEXED), captured_arguments[1]);
    }
}

fn primitive_count() -> u32 { return dx_geom_count(captured_arguments[0]); }
fn software_raster_rows() -> u32 { return resident_shape.x; }
fn software_instances() -> u32 { return resident_shape.y; }
fn software_raster_shape(pixel_live: bool) -> vec2u { return workgroupUniformLoad(&resident_shape); }
fn software_measure_clipping() -> bool { return false; }
fn inline_primitive_id(row: u32) -> u32 { return row; }

fn software_vertex(primitive: u32, corner: u32, slot: u32) -> vec4u {
    let vertex = resident_selected[min(corner, dx_geom_arity - 1u)];
    return resident_load_vertex(resident_base + vertex * RESIDENT_COMPONENTS, slot);
}

fn software_raster_begin(row: u32, instance: u32) -> u32 {
    // The previous row's output is reused only after every lane has consumed it.
    storageBarrier();
    if resident_lane == 0u {
        resident_vertices = 0u;
        resident_primitives = 0u;
        if SOFTWARE_INLINE_INDEXED {
            resident_indexed_row(row, instance);
        } else {
            dx_geom_assemble(row, instance, primitive_count());
            resident_geometry(row);
        }
        resident_count = resident_primitives;
    }
    storageBarrier();
    return workgroupUniformLoad(&resident_count);
}

fn software_raster_primitive(item: u32, row: u32, instance: u32, subprimitive: u32) -> SoftwarePrimitive {
    let encoded = resident_outputs[resident_base + RESIDENT_PRIMITIVES + subprimitive];
    let last = encoded & 0x7fffffffu;
    var order = vec3u(last);
    if dx_geom_arity == 2u { order.x = last - 1u; }
    if dx_geom_arity == 3u {
        order = vec3u(last - 2u, last - 1u, last);
        if encoded >> 31u != 0u { order = order.xzy; }
    }
    resident_selected = order;
    if resident_lane == 0u { resident_triangle = software_build_primitive(row); }
    return workgroupUniformLoad(&resident_triangle);
}
