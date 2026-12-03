override stride_words: u32;
override ranges: u32;
@group(0) @binding(0) var<storage, read> packet: vec4u;
@group(0) @binding(1) var<storage, read_write> output: array<u32>;

// Each D3D group dimension is at most 65535. Use three base-65536 digits to
// preserve the full 48-bit product and keep arithmetic within WGSL u32.
const mask = 65535u;

fn multiply(value: vec3u, factor: u32) -> vec3u {
    let low = value.x * factor;
    let middle = value.y * factor + (low >> 16u);
    let high = value.z * factor + (middle >> 16u);
    return vec3u(low & mask, middle & mask, high);
}

// The fourth component is the remainder.
fn divide(value: vec3u, divisor: u32) -> vec4u {
    let middle = ((value.z % divisor) << 16u) | value.y;
    let low = ((middle % divisor) << 16u) | value.x;
    return vec4u(low / divisor, middle / divisor, value.z / divisor, low % divisor);
}

fn coordinate(ordinal: vec3u, dims: vec3u) -> vec3u {
    let x = divide(ordinal, dims.x);
    let y = divide(x.xyz, dims.y);
    return vec3u(x.w, y.w, y.x);
}

fn boundary(share: vec4u, index: u32, dims: vec3u) -> vec3u {
    let base = multiply(share.xyz, index);
    let low = base.x + min(index, share.w);
    let middle = base.y + (low >> 16u);
    return coordinate(vec3u(low & mask, middle & mask, base.z + (middle >> 16u)), dims);
}

@compute @workgroup_size(32)
fn prepare_ranges(@builtin(local_invocation_index) index: u32) {
    let dims = packet.xyz;
    let base = index * stride_words;
    output[base + 12u] = 0u;
    output[base + 13u] = 1u;
    output[base + 14u] = 1u;
    if any(dims == vec3u(0u)) || any(dims > vec3u(mask)) { return; }
    let total = multiply(multiply(vec3u(dims.x, 0u, 0u), dims.y), dims.z);
    let low_total = (total.y << 16u) | total.x;
    let count = select(min(ranges, (low_total - 1u) / packet.w + 1u), ranges, total.z != 0u);
    if index >= count { return; }
    let share = divide(total, count);
    let first = boundary(share, index, dims);
    let end = boundary(share, index + 1u, dims);
    for (var lane = 0u; lane < 3u; lane++) {
        output[base + lane] = dims[lane];
        output[base + 4u + lane] = first[lane];
        output[base + 8u + lane] = end[lane];
    }
    output[base + 11u] = 1u;
    output[base + 12u] = 1u;
}
