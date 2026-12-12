fn dx_capture_indexed_primitive(start: u32, local: u32, primitive: u32, instance: u32, tail: bool) {
    for (var corner = 0u; corner < dx_geom_corners; corner++) {
        let row = dx_ia_corner(start, local, corner,
            dx_geom_corners, dx_geom_corners, dx_geom_flags, tail);
        dx_demand_vertex(dx_capture_index(row), instance, corner);
    }
    dx_capture_primitive(primitive);
}

fn dx_capture_indexed_instance(count: u32, instance: u32) {
    let cut = select(65535u, 0xffffffffu, dx_capture_layout.index.y == 4u);
    let strip = (dx_geom_flags & 1u) != 0u;
    let adjacency_strip = strip && (dx_geom_flags & 8u) != 0u;
    var length = 0u;
    var primitive = 0u;
    var accepted = 0u;
    for (var row = 0u; row < count; row++) {
        if (dx_capture_layout.index.w & 2u) == 0u && dx_capture_index(row) == cut {
            if adjacency_strip && length >= dx_geom_corners {
                dx_capture_indexed_primitive(row - length, (length - dx_geom_corners) / 2u,
                    primitive, instance, true);
                primitive++;
            }
            length = 0u;
            continue;
        }
        accepted++;
        length++;
        let start = row + 1u - length;
        if adjacency_strip {
            // Interior adjacency needs the following pair. A cut or the end supplies the tail.
            if length >= 8u && (length & 1u) == 0u {
                dx_capture_indexed_primitive(start, (length - 8u) / 2u, primitive, instance, false);
                primitive++;
            }
        } else if length >= dx_geom_corners {
            dx_capture_indexed_primitive(start, length - dx_geom_corners,
                primitive, instance, false);
            primitive++;
            if !strip { length = 0u; }
        }
    }
    if adjacency_strip && length >= dx_geom_corners {
        dx_capture_indexed_primitive(count - length, (length - dx_geom_corners) / 2u,
            primitive, instance, true);
        primitive++;
    }
    dx_capture_measure(accepted, primitive);
}

@compute @workgroup_size(1)
fn capture_stream_output() {
    dx_capture_result = dx_capture_state;
    let vertices = dx_capture_result.arguments[0];
    let instances = dx_capture_result.arguments[1];
    let count = dx_geom_count(vertices);
    if instances == 0u || vertices == 0u
        || (count == 0u && (dx_capture_layout.index.y == 0u || (dx_capture_layout.index.w & 1u) == 0u)) {
        return;
    }
    let limit = 0xffffffffu;
    let quota = limit / vertices;
    if instances > quota && (instances - quota != 1u || limit % vertices != vertices - 1u) {
        return;
    }
    for (var instance = 0u; instance < instances; instance++) {
        if dx_capture_layout.index.y != 0u {
            dx_capture_indexed_instance(vertices, instance);
        } else {
            for (var primitive = 0u; primitive < count; primitive++) {
                dx_geom_assemble(primitive, instance, count);
                dx_capture_primitive(primitive);
            }
            dx_capture_measure(count * dx_geom_step + dx_geom_overlap, count);
        }
    }
    dx_capture_state = dx_capture_result;
}
