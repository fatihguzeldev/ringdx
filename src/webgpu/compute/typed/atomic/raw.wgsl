struct Transfer {
    pitches: vec4<u32>,
    region: vec4<u32>,
}
@group(0) @binding(0) var<storage, read_write> padded: array<u32>;
@group(0) @binding(1) var<storage, read_write> compact: array<u32>;
@group(0) @binding(2) var<uniform> transfer: Transfer;

@compute @workgroup_size(8, 8)
fn transfer_words(@builtin(global_invocation_id) id: vec3<u32>) {
    if id.x >= transfer.pitches.y || id.y >= transfer.region.y { return; }
    let wide = id.y * transfer.pitches.x + id.x;
    let dense = transfer.region.x + id.y * transfer.pitches.y + id.x;
    if transfer.region.z != 0u { compact[dense] = padded[wide]; }
    else { padded[wide] = compact[dense]; }
}
