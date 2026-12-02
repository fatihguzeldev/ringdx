struct Transfer {
    pitches: vec4<u32>,
    region: vec4<u32>,
}
@group(0) @binding(0) var<storage, read_write> padded: array<u32>;
@group(0) @binding(1) var<storage, read_write> compact: array<u32>;
@group(0) @binding(2) var<uniform> transfer: Transfer;

fn select_channels(pixel: u32, packing: u32) -> u32 {
    if packing == 3u { return pixel >> 24u; }
    let red = (pixel >> 16u) & 255u;
    return red | select(0u, pixel & 0xff00u, packing == 2u);
}

fn expand_channels(pixel: u32, packing: u32) -> u32 {
    if packing == 3u { return (pixel & 255u) << 24u; }
    return 0xff000000u | ((pixel & 255u) << 16u) | select(0u, pixel & 0xff00u, packing == 2u);
}

@compute @workgroup_size(8, 8)
fn transfer_words(@builtin(global_invocation_id) id: vec3<u32>) {
    if id.x >= transfer.pitches.y || id.y >= transfer.region.y { return; }
    let row = id.y * transfer.pitches.x;
    let dense = transfer.region.x + id.y * transfer.pitches.y + id.x;
    let gather = transfer.region.z != 0u;
    let packing = transfer.pitches.w;
    if packing == 0u {
        let wide = row + id.x;
        if gather { compact[dense] = padded[wide]; }
        else { padded[wide] = compact[dense]; }
        return;
    }
    let lanes = select(4u, 2u, packing == 2u);
    let first = id.x * lanes;
    let width = min(lanes, transfer.pitches.z - first);
    let stride = 32u / lanes;
    if gather {
        var word = 0u;
        for (var lane = 0u; lane < width; lane++) {
            word |= select_channels(padded[row + first + lane], packing) << (lane * stride);
        }
        compact[dense] = word;
    } else {
        let word = compact[dense];
        for (var lane = 0u; lane < width; lane++) {
            padded[row + first + lane] = expand_channels(word >> (lane * stride), packing);
        }
    }
}
