@group(0) @binding(0) var<storage, read> values: array<vec2<u32>>;
@group(0) @binding(1) var<storage, read_write> result: array<atomic<u32>>;

@compute @workgroup_size(1)
fn reduce_predicate() {
    atomicOr(&result[0], u32(any(values[0] != vec2<u32>(0u))));
}

@compute @workgroup_size(1)
fn reduce_counted() {
    let previous = atomicAdd(&result[0], values[0].x);
    atomicAdd(&result[1], values[0].y + u32(previous > 0xffffffffu - values[0].x));
}

@compute @workgroup_size(11)
fn reduce_pipeline_statistics(@builtin(local_invocation_index) index: u32) {
    let value = values[2u + index];
    let word = index * 2u;
    let previous = atomicAdd(&result[word], value.x);
    atomicAdd(&result[word + 1u], value.y + u32(previous > 0xffffffffu - value.x));
}
