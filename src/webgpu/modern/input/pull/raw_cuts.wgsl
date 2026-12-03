struct RawCutTable {
    any_cut: atomic<u32>,
    block_count: u32,
    complete: u32,
    tail: u32,
    blocks: array<vec4u>,
}

@group(0) @binding(1) var<uniform> streams: array<vec4u, 33>;
@group(0) @binding(2) var<storage, read_write> cuts: RawCutTable;

const DX_INDEX_BLOCK = 128u;

fn index_rows() -> u32 {
    let stream = streams[32];
    return (stream.z - min(stream.y, stream.z)) / stream.w;
}

fn index_at(row: u32) -> u32 {
    let stream = streams[32];
    let address = stream.y + row * stream.w;
    let word = dx_read_index_word(stream.x + address / 4u);
    return select((word >> ((address & 2u) * 8u)) & 65535u, word, stream.w == 4u);
}

@compute @workgroup_size(64)
fn scan_blocks(@builtin(global_invocation_id) id: vec3u, @builtin(num_workgroups) grid: vec3u) {
    let block = id.x + id.y * grid.x * 64u;
    let rows = index_rows();
    let blocks = (rows + DX_INDEX_BLOCK - 1u) / DX_INDEX_BLOCK;
    if block >= blocks { return; }
    let start = block * DX_INDEX_BLOCK;
    let length = min(rows - start, DX_INDEX_BLOCK);
    let cut = select(65535u, 4294967295u, streams[32].w == 4u);
    var first = length;
    var last = 0u;
    var complete = 0u;
    var phase = 0u;
    for (var i = 0u; i < length; i += 1u) {
        if index_at(start + i) == cut {
            first = min(first, i);
            last = i + 1u;
            phase = 0u;
        } else {
            phase += 1u;
            if phase == DX_INDEX_ARITY {
                complete += 1u;
                phase = 0u;
            }
        }
    }
    cuts.blocks[block] = vec4u(first, complete, last, length);
    if last != 0u { atomicOr(&cuts.any_cut, 1u); }
}

@compute @workgroup_size(1)
fn prefix_blocks() {
    if atomicLoad(&cuts.any_cut) == 0u { return; }
    let rows = index_rows();
    let blocks = (rows + DX_INDEX_BLOCK - 1u) / DX_INDEX_BLOCK;
    var next = rows;
    var block = blocks;
    while block > 0u {
        block -= 1u;
        let local = cuts.blocks[block];
        if local.z == 0u {
            cuts.blocks[block].x = next;
        } else {
            let first_cut = block * DX_INDEX_BLOCK + local.x;
            cuts.blocks[block].x = next;
            next = first_cut;
        }
    }
    // The reverse scan overwrote the local first-cut field. Each prior block's
    // next-cut field now gives this block's first cut when it contains one.
    var complete = 0u;
    var phase = 0u;
    var first = next;
    for (var i = 0u; i < blocks; i += 1u) {
        let local = cuts.blocks[i];
        cuts.blocks[i] = vec4u(complete, phase, local.x, 0u);
        if local.z == 0u {
            let count = phase + local.w;
            complete += count / DX_INDEX_ARITY;
            phase = count % DX_INDEX_ARITY;
        } else {
            let head = first - i * DX_INDEX_BLOCK;
            complete += local.y + (head + phase) / DX_INDEX_ARITY - head / DX_INDEX_ARITY;
            phase = (local.w - local.z) % DX_INDEX_ARITY;
        }
        first = local.x;
    }
    cuts.block_count = blocks;
    cuts.complete = complete;
    cuts.tail = phase;
}
