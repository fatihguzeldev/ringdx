struct TileTransfer {
    bases: vec4u, // physical byte, packed word, bytes per tile row, words per packed row
    extent: vec4u, // samples per transferred row, rows, bytes per sample, words per sample
    channels: vec2u, // red/blue masks and shift for formats written in BGR order
}

@group(0) @binding(0) var<storage, read_write> page: array<atomic<u32>>;
@group(0) @binding(1) var<storage, read_write> packed: array<u32>;
@group(0) @binding(2) var<uniform> transfer: TileTransfer;

fn tile_word(value: u32) -> u32 {
    let mask = transfer.channels.x;
    let shift = transfer.channels.y;
    let swapped = ((value & mask) << shift) | ((value >> shift) & mask);
    return (value & ~(mask | (mask << shift))) | swapped;
}

@compute @workgroup_size(64)
fn gather(@builtin(global_invocation_id) id: vec3u) {
    if any(id.xy >= transfer.extent.xy) { return; }
    let bytes = transfer.extent.z;
    let words = transfer.extent.w;
    let address = transfer.bases.x + id.y * transfer.bases.z + id.x * bytes;
    let destination = transfer.bases.y + id.y * transfer.bases.w + id.x * words;
    if bytes < 4u {
        let shift = (address % 4u) * 8u;
        packed[destination] = tile_word((atomicLoad(&page[address / 4u]) >> shift)
            & ((1u << (bytes * 8u)) - 1u));
        return;
    }
    packed[destination] = tile_word(atomicLoad(&page[address / 4u]));
    for (var i = 1u; i < words; i++) {
        packed[destination + i] = atomicLoad(&page[address / 4u + i]);
    }
}

@compute @workgroup_size(64)
fn scatter(@builtin(global_invocation_id) id: vec3u) {
    if any(id.xy >= transfer.extent.xy) { return; }
    let bytes = transfer.extent.z;
    let words = transfer.extent.w;
    let address = transfer.bases.x + id.y * transfer.bases.z + id.x * bytes;
    let source = transfer.bases.y + id.y * transfer.bases.w + id.x * words;
    if bytes < 4u {
        let shift = (address % 4u) * 8u;
        let mask = ((1u << (bytes * 8u)) - 1u) << shift;
        let value = tile_word(packed[source]) << shift;
        // Adjacent subword samples occupy disjoint bits of the same atomic word.
        atomicAnd(&page[address / 4u], ~mask);
        atomicOr(&page[address / 4u], value & mask);
        return;
    }
    atomicStore(&page[address / 4u], tile_word(packed[source]));
    for (var i = 1u; i < words; i++) {
        atomicStore(&page[address / 4u + i], packed[source + i]);
    }
}
