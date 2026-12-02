struct Params {
    draw: vec4u,
    index: vec4u,
}

@group(0) @binding(0) var<storage, read> dx_ia_indices: array<u32>;
@group(0) @binding(1) var<storage, read> draw_count: u32;
@group(0) @binding(2) var<storage, read_write> expanded: array<u32>;
@group(0) @binding(3) var<storage, read_write> pending: array<u32>;
@group(0) @binding(4) var<storage, read_write> arguments: vec4u;
@group(0) @binding(5) var<uniform> params: Params;

fn strip_primitive(write_at: u32, first: u32, second: u32, third: u32, odd: bool) {
    expanded[write_at] = first;
    expanded[write_at + 1u] = select(second, third, odd);
    if params.draw.w == 3u {
        expanded[write_at + 2u] = select(third, second, odd);
    }
}

@compute @workgroup_size(64)
fn assemble_primitives(@builtin(global_invocation_id) id: vec3u) {
    let first = params.draw.y;
    let corners = params.draw.w;
    let width = params.index.y;
    let geometry_ids = (params.index.w & 2u) != 0u;
    if width == 0u {
        let count = min(params.draw.z, draw_count - min(draw_count, first + corners - 1u));
        if id.x == 0u {
            arguments = vec4u(count * corners, 1u, 0u, select(0u, first, geometry_ids));
        }
        if id.x < count {
            let index = first + id.x;
            strip_primitive(id.x * corners, index, index + 1u, index + 2u,
                corners == 3u && (index & 1u) != 0u);
        }
        return;
    }
    if id.x != 0u {
        return;
    }

    let cut = select(65535u, 0xffffffffu, width == 4u);
    let strip = (params.index.w & 1u) != 0u;
    let previous = select(pending[32], 0u, first == 0u);
    let count = min(params.draw.z, draw_count - min(draw_count, first));
    var length = select(pending[0], 0u, first == 0u);
    var vertices: array<u32, 32>;
    for (var i = 0u; i < min(length, corners - 1u); i += 1u) {
        vertices[i] = pending[i + 1u];
    }
    var written = 0u;
    for (var i = 0u; i < count; i += 1u) {
        let index = dx_ia_index(params.draw.x + first + i,
            vec4u(params.index.x, width, params.index.z, params.index.x));
        if index == cut {
            length = 0u;
            continue;
        }
        if strip && length >= corners - 1u {
            strip_primitive(written, vertices[0], select(index, vertices[1], corners == 3u),
                index, corners == 3u && (length & 1u) != 0u);
            vertices[0] = select(index, vertices[1], corners == 3u);
            vertices[1] = index;
            written += corners;
        } else {
            vertices[length] = index;
            if length + 1u == corners {
                for (var vertex = 0u; vertex < corners; vertex += 1u) {
                    expanded[written + vertex] = vertices[vertex];
                }
                written += corners;
                length = 0u;
                continue;
            }
        }
        length += 1u;
    }
    pending[0] = length;
    for (var i = 0u; i < min(length, corners - 1u); i += 1u) {
        pending[i + 1u] = vertices[i];
    }
    pending[32] = previous + written / corners;
    arguments = vec4u(written, 1u, 0u, select(0u, previous, geometry_ids));
}
