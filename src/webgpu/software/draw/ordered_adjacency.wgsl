var<private> ordered_adjacent: array<array<vec4u, 32>, 9>;

fn ordered_adjacency_primitive(
    cursor: ptr<function, OrderedVertexCursor>,
    start: u32,
    primitive: u32,
    tail: bool,
) {
    inline_order = vec3u(0u, 1u, 2u);
    for (var corner = 0u; corner < SOFTWARE_CORNERS; corner++) {
        let row = dx_ia_corner(start, primitive, corner, SOFTWARE_ADJACENCY_WIDTH,
            SOFTWARE_CORNERS, SOFTWARE_ADJACENCY_FLAGS, tail);
        inline_vertices[corner] = ordered_adjacent[row % 9u];
    }
    inline_current_id = (*cursor).primitive;
    (*cursor).primitive++;
}

fn ordered_adjacency_next(cursor: ptr<function, OrderedVertexCursor>, count: u32, instance: u32) -> bool {
    let strip = (SOFTWARE_ADJACENCY_FLAGS & 1u) != 0u;
    let triangle_strip = SOFTWARE_ADJACENCY_FLAGS == 9u;
    if (*cursor).tail {
        (*cursor).tail = false;
        ordered_adjacency_primitive(cursor, count - (*cursor).run, ((*cursor).run - 6u) / 2u, true);
        return true;
    }
    while (*cursor).ordinal < count {
        let row = (*cursor).ordinal;
        (*cursor).ordinal++;
        var raw = row;
        if SOFTWARE_INLINE_INDEXED {
            raw = inline_index(row);
            if strip && raw == inline_cut() {
                let run = (*cursor).run;
                (*cursor).run = 0u;
                if triangle_strip && run >= 6u {
                    ordered_adjacency_primitive(cursor, row - run, (run - 6u) / 2u, true);
                    return true;
                }
                continue;
            }
        }
        ordered_adjacent[row % 9u] = software_inline_vertex(raw, instance);
        (*cursor).vertices++;
        (*cursor).run++;
        let run = (*cursor).run;
        let start = row + 1u - run;
        if triangle_strip {
            let last = row + 1u == count && run >= 6u;
            if run >= 8u && (run & 1u) == 0u {
                (*cursor).tail = last;
                ordered_adjacency_primitive(cursor, start, (run - 8u) / 2u, false);
                return true;
            }
            if last {
                ordered_adjacency_primitive(cursor, start, (run - 6u) / 2u, true);
                return true;
            }
        } else if run >= SOFTWARE_ADJACENCY_WIDTH {
            ordered_adjacency_primitive(cursor, start, run - SOFTWARE_ADJACENCY_WIDTH, false);
            if !strip { (*cursor).run = 0u; }
            return true;
        }
    }
    return false;
}
