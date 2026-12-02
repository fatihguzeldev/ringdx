@group(0) @binding(0) var<storage, read> values: vec2<u32>;
@group(0) @binding(1) var<storage, read_write> result: array<atomic<u32>>;

@compute @workgroup_size(1)
fn reduce_predicate() {
    atomicOr(&result[0], u32(any(values != vec2<u32>(0u))));
}

@compute @workgroup_size(1)
fn reduce_counted() {
    let previous = atomicAdd(&result[0], values.x);
    atomicAdd(&result[1], values.y + u32(previous > 0xffffffffu - values.x));
}
