struct RawIndexCuts {
    // Any cut, block count, final primitive count and trailing incomplete vertices.
    header: vec4u,
    // Primitive count and incomplete vertices at start, and next cut after the block.
    blocks: array<vec4u>,
}

@group(3) @binding(6) var<storage, read> dx_index_cuts: RawIndexCuts;

const DX_INDEX_BLOCK = 128u;

fn dx_raw_index(row: u32) -> u32 {
    let width = dx_raw_streams[32].w;
    let index = dx_raw_attribute(32u, row, 0u, width).x;
    return select(index & 65535u, index, width == 4u);
}

fn dx_next_index_cut(start: u32, rows: u32, cut: u32) -> u32 {
    if start >= rows { return rows; }
    let block = start / DX_INDEX_BLOCK;
    let end = min(rows, (block + 1u) * DX_INDEX_BLOCK);
    for (var row = start; row < end; row += 1u) {
        if dx_raw_index(row) == cut { return row; }
    }
    return dx_index_cuts.blocks[block].z;
}

fn dx_index_groups_before(end: u32, cut: u32) -> u32 {
    let block = end / DX_INDEX_BLOCK;
    let prefix = dx_index_cuts.blocks[block];
    var groups = prefix.x;
    var phase = prefix.y;
    for (var row = block * DX_INDEX_BLOCK; row < end; row += 1u) {
        if dx_raw_index(row) == cut {
            phase = 0u;
        } else {
            phase += 1u;
            if phase == DX_INDEX_ARITY {
                groups += 1u;
                phase = 0u;
            }
        }
    }
    return groups;
}

fn dx_raw_list_index(vertex: u32) -> vec2u {
    if dx_index_cuts.header.x == 0u {
        return vec2u(dx_raw_index(vertex), 1u);
    }
    let stream = dx_raw_streams[32];
    let rows = (stream.z - min(stream.y, stream.z)) / stream.w;
    let cut = select(65535u, 4294967295u, stream.w == 4u);
    let count = dx_draw_offsets.z;
    let start = dx_draw_offsets.w;
    let relative = vertex - start;
    if start > vertex || relative >= count { return vec2u(0u); }
    let corner = relative % DX_INDEX_ARITY;
    let primitive = relative / DX_INDEX_ARITY;
    let first_cut = dx_next_index_cut(start, rows, cut);
    if first_cut == rows || first_cut - start >= count {
        return vec2u(dx_raw_index(vertex), 1u);
    }
    let initial_groups = (first_cut - start) / DX_INDEX_ARITY;
    if primitive < initial_groups {
        return vec2u(dx_raw_index(vertex), 1u);
    }

    let prefix = dx_index_groups_before(first_cut, cut);
    let remainder = primitive - initial_groups;
    if remainder > 4294967295u - prefix { return vec2u(0u); }
    let desired_group = prefix + remainder;
    let groups = dx_index_cuts.header.z;
    if desired_group >= groups {
        // The logical range may continue beyond the index buffer. Those rows fetch zero.
        let tail = rows - dx_index_cuts.header.w;
        let offset = tail - start;
        let skipped_groups = desired_group - groups;
        if tail < start || offset > count || skipped_groups >= (count - offset) / DX_INDEX_ARITY {
            return vec2u(0u);
        }
        let row = tail + skipped_groups * DX_INDEX_ARITY + corner;
        return vec2u(dx_raw_index(row), 1u);
    }

    let blocks = dx_index_cuts.header.y;
    var lo = 0u;
    var hi = blocks;
    while lo < hi {
        let middle = lo + (hi - lo) / 2u;
        var after = groups;
        if middle + 1u < blocks { after = dx_index_cuts.blocks[middle + 1u].x; }
        if after > desired_group { hi = middle; } else { lo = middle + 1u; }
    }
    let block = dx_index_cuts.blocks[lo];
    var group = block.x;
    var phase = block.y;
    let end = min(rows, (lo + 1u) * DX_INDEX_BLOCK);
    for (var row = lo * DX_INDEX_BLOCK; row < end; row += 1u) {
        if dx_raw_index(row) == cut {
            phase = 0u;
        } else {
            phase += 1u;
            if phase == DX_INDEX_ARITY {
                if group == desired_group {
                    let first = row + 1u - DX_INDEX_ARITY;
                    if first < start || row - start >= count { return vec2u(0u); }
                    return vec2u(dx_raw_index(first + corner), 1u);
                }
                group += 1u;
                phase = 0u;
            }
        }
    }
    return vec2u(0u);
}
