// A producer cursor is owned by one draw, independent of fragment traversal.
// Its output registers remain available until the last consumer of the primitive.
struct OrderedVertexCursor {
    ordinal: u32,
    run: u32,
    primitive: u32,
    vertices: u32,
    tail: bool,
}

fn ordered_vertex_next(
    cursor: ptr<function, OrderedVertexCursor>,
    index_count: u32,
    instance: u32,
    indexed: bool,
    strip: bool,
    corners: u32,
) -> bool {
    while (*cursor).ordinal < index_count {
        let ordinal = (*cursor).ordinal;
        (*cursor).ordinal += 1u;
        var vertex = ordinal;
        if indexed {
            vertex = inline_index(ordinal);
            if strip && vertex == inline_cut() {
                (*cursor).run = 0u;
                continue;
            }
        }
        let slot = (*cursor).run % corners;
        inline_shade(vertex, slot, instance);
        (*cursor).vertices += 1u;
        (*cursor).run += 1u;
        if (*cursor).run < corners {
            continue;
        }
        let start = (*cursor).run - corners;
        inline_set_order(start);
        if !strip {
            (*cursor).run = 0u;
        }
        inline_current_id = (*cursor).primitive;
        (*cursor).primitive += 1u;
        return true;
    }
    return false;
}
