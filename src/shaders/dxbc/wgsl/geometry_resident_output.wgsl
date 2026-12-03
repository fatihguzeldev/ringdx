var<private> geometry_vertices: u32;
var<private> geometry_primitives: u32;
var<private> geometry_other_primitives: u32;
var<private> geometry_strip_length: u32;
var<private> geometry_selected: vec3u;

fn geom_finish(_invocation: u32, _count: u32) {}

fn geom_emit(_invocation: u32, count: u32, stream: u32, restart: bool,
             values: ptr<function, DemandOutputs>) -> u32 {
    /* software_stream_emit */
    // A geometry shader with multiple streams can emit only points.
    if stream != GEOMETRY_RASTER_STREAM {
        geometry_other_primitives++;
        return count + 1u;
    }
    if restart { geometry_strip_length = 0u; }
    geometry_strip_length++;
    let base = geometry_storage_base();
    resident_store_vertex(base + geometry_vertices * RESIDENT_COMPONENTS, *values);
    if geometry_strip_length >= dx_geom_arity {
        let reverse = dx_geom_arity == 3u && (geometry_strip_length & 1u) == 0u;
        geometry_put(base + RESIDENT_PRIMITIVES + geometry_primitives,
            geometry_vertices | (u32(reverse) << 31u));
        geometry_primitives++;
    }
    geometry_vertices++;
    return count + 1u;
}

fn reset_geometry_output() {
    geometry_vertices = 0u;
    geometry_primitives = 0u;
    geometry_other_primitives = 0u;
}

fn resident_geometry(primitive: u32) {
    for (var invocation = 0u; invocation < dx_geom_instances; invocation++) {
        dx_demand_geometry(primitive, invocation);
    }
}

fn geometry_select_primitive(ordinal: u32) {
    let encoded = geometry_get(geometry_storage_base() + RESIDENT_PRIMITIVES + ordinal);
    let last = encoded & 0x7fffffffu;
    var order = vec3u(last);
    if dx_geom_arity == 2u { order.x = last - 1u; }
    if dx_geom_arity == 3u {
        order = vec3u(last - 2u, last - 1u, last);
        if encoded >> 31u != 0u { order = order.xzy; }
    }
    geometry_selected = order;
}

fn geometry_raster_vertex(corner: u32, slot: u32) -> vec4u {
    let vertex = geometry_selected[min(corner, dx_geom_arity - 1u)];
    return resident_load_vertex(geometry_storage_base() + vertex * RESIDENT_COMPONENTS, slot);
}
