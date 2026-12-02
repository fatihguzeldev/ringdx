@group(0) @binding(0) var<storage, read> geometry: vec4u;
@group(0) @binding(1) var<storage, read> plan: array<u32>;
@group(0) @binding(2) var<storage, read_write> totals: array<u32>;
@group(0) @binding(3) var<uniform> params: vec4u;

fn add64(offset: u32, count: u32) {
    let old = totals[offset];
    let sum = old + count;
    totals[offset] = sum;
    totals[offset + 1u] += u32(sum < old);
}

@compute @workgroup_size(1)
fn count_primitives() {
    let needed = geometry.x / params.x;
    let written = plan[4] / params.x;
    if params.y != 0u {
        totals[0] |= u32(written < needed);
    } else {
        add64(0u, written);
        add64(2u, needed);
    }
}
