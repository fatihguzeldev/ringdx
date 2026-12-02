struct Params {
    draw: vec4u,
    index: vec4u,
}

@group(0) @binding(0) var<storage, read> dx_ia_indices: array<u32>;
@group(0) @binding(1) var<storage, read> draw_count: u32;
@group(0) @binding(2) var<storage, read_write> expanded: array<u32>;
@group(0) @binding(3) var<storage, read_write> pending: vec2u;
@group(0) @binding(4) var<storage, read_write> arguments: array<u32>;
@group(0) @binding(5) var<uniform> params: Params;

fn input_width() -> u32 {
    let adjacency = params.index.w & 12u;
    return select(params.draw.w, select(4u, 6u, adjacency == 8u), adjacency != 0u);
}

fn index_at(row: u32) -> u32 {
    if params.index.y == 0u { return row; }
    return dx_ia_index(params.draw.x + row,
        vec4u(params.index.x, params.index.y, params.index.z, params.index.x));
}

fn write_primitive(dst: u32, start: u32, primitive: u32, tail: bool) {
    let flags = params.index.w;
    let strip = (flags & 1u) != 0u;
    let adjacency = flags & 12u;
    let width = input_width();
    let corners = params.draw.w;
    let odd = (primitive & 1u) != 0u;
    let first = start + select(primitive * width, primitive, strip);
    if strip && adjacency == 8u {
        let base = start + primitive * 2u;
        let previous = select(base - 2u, base + 1u, primitive == 0u);
        let next = select(base + 6u, base + 5u, tail);
        var rows = array<u32, 6>(base, previous, base + 2u, next, base + 4u, base + 3u);
        if odd {
            rows = array<u32, 6>(base, base + 3u, base + 4u, next, base + 2u, previous);
        }
        for (var i = 0u; i < corners; i += 1u) {
            expanded[dst + i] = index_at(rows[select(i * 2u, i, corners == width)]);
        }
        return;
    }
    for (var i = 0u; i < corners; i += 1u) {
        var lane = i;
        if width != corners {
            lane = select(i * 2u, i + 1u, adjacency == 4u);
        } else if strip && width == 3u && odd && i > 0u {
            lane = 3u - i;
        }
        expanded[dst + i] = index_at(first + lane);
    }
}

fn write_arguments(vertices: u32, primitive_id: u32, accepted: u32) {
    arguments[0] = vertices;
    arguments[1] = 1u;
    arguments[2] = 0u;
    arguments[3] = primitive_id;
    if (params.index.w & 16u) != 0u {
        arguments[4] = accepted;
    }
}

@compute @workgroup_size(64)
fn assemble_primitives(@builtin(global_invocation_id) id: vec3u) {
    let first = params.draw.y;
    let corners = params.draw.w;
    let width = input_width();
    let flags = params.index.w;
    let strip = (flags & 1u) != 0u;
    let geometry_ids = (flags & 2u) != 0u;
    let triangle_adjacency_strip = strip && width == 6u && (flags & 8u) != 0u;
    let measure = (flags & 16u) != 0u;
    if params.index.y == 0u {
        var limit = draw_count / width;
        if strip {
            limit = draw_count - min(draw_count, width - 1u);
        }
        if triangle_adjacency_strip {
            limit = (draw_count - min(draw_count, 4u)) / 2u;
        }
        let count = min(params.draw.z, limit - min(limit, first));
        if id.x == 0u {
            var accepted = count * width;
            if measure && strip {
                accepted = count * select(1u, 2u, triangle_adjacency_strip);
                if first == 0u && count != 0u {
                    accepted += width - select(1u, 2u, triangle_adjacency_strip);
                }
            }
            write_arguments(count * corners, select(0u, first, geometry_ids), accepted);
        }
        if id.x < count {
            let primitive = first + id.x;
            write_primitive(id.x * corners, 0u, primitive, primitive + 1u == limit);
        }
        return;
    }
    if id.x != 0u {
        return;
    }

    let cut = select(65535u, 0xffffffffu, params.index.y == 4u);
    let count = min(params.draw.z, draw_count - min(draw_count, first));
    let prior = select(pending, vec2u(0u), first == 0u);
    var length = prior.x;
    var written = 0u;
    var accepted = 0u;
    for (var i = 0u; i < count; i += 1u) {
        let row = first + i;
        if index_at(row) == cut {
            if triangle_adjacency_strip && length >= width {
                write_primitive(written, row - length, (length - width) / 2u, true);
                written += corners;
            }
            length = 0u;
            continue;
        }
        if measure { accepted += 1u; }
        length += 1u;
        if triangle_adjacency_strip {
            // A triangle can reference the next interior vertex once its pair is complete.
            if length >= 8u && (length & 1u) == 0u {
                write_primitive(written, row + 1u - length, (length - 8u) / 2u, false);
                written += corners;
            }
        } else if length >= width {
            write_primitive(written, row + 1u - length, length - width, false);
            written += corners;
            if !strip {
                length = 0u;
            }
        }
    }
    if first + count >= draw_count {
        if triangle_adjacency_strip && length >= width {
            write_primitive(written, first + count - length, (length - width) / 2u, true);
            written += corners;
        }
        length = 0u;
    }
    pending = vec2u(length, prior.y + written / corners);
    write_arguments(written, select(0u, prior.y, geometry_ids), accepted);
}
