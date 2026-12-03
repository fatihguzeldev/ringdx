@group(0) @binding(0) var<storage, read> arguments: vec4<u32>;
@group(0) @binding(1) var<storage, read_write> counters: array<vec2<u32>, 11>;

fn multiply(count: vec2<u32>, factor: u32) -> vec2<u32> {
    let a = count.x & 65535u;
    let b = count.x >> 16u;
    let c = factor & 65535u;
    let d = factor >> 16u;
    let low = a * c;
    let bc = b * c;
    let ad = a * d;
    let carry = (low >> 16u) + (bc & 65535u) + (ad & 65535u);
    return vec2<u32>(
        (low & 65535u) | (carry << 16u),
        (carry >> 16u) + (bc >> 16u) + (ad >> 16u) + b * d + count.y * factor,
    );
}

@compute @workgroup_size(1)
fn add_compute_invocations() {
    if any(arguments.xyz > vec3u(65535u)) { return; }
    let count = multiply(multiply(multiply(vec2<u32>(arguments.x, 0u), arguments.y), arguments.z), arguments.w);
    let previous = counters[10];
    let low = previous.x + count.x;
    counters[10] = vec2<u32>(low, previous.y + count.y + u32(low < previous.x));
}
