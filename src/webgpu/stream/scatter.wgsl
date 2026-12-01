@group(0) @binding(0) var<storage, read> patches: array<u32>;
@group(0) @binding(1) var<storage, read_write> geometry: array<u32>;

@compute @workgroup_size(64)
fn scatter(@builtin(workgroup_id) group: vec3u, @builtin(local_invocation_index) lane: u32) {
    if (patches[0] & 0x80000000u) != 0u {
        let descriptor = group.x * 4u;
        let destination = patches[descriptor] & 0x7fffffffu;
        let source = patches[descriptor + 1u];
        let low = patches[descriptor + 2u];
        let high = patches[descriptor + 3u];
        let bits = select(low, high, lane >= 32u);
        let flag = 1u << (lane & 31u);
        if (bits & flag) != 0u {
            let rank = countOneBits(bits & (flag - 1u)) + select(0u, countOneBits(low), lane >= 32u);
            geometry[destination + lane] = patches[source + rank];
        }
        return;
    }
    let descriptor = group.x * 3u;
    let destination = patches[descriptor];
    let source = patches[descriptor + 1u];
    let words = patches[descriptor + 2u];
    for (var i = lane; i < words; i += 64u) {
        geometry[destination + i] = patches[source + i];
    }
}
