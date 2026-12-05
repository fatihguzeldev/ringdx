@group(0) @binding(0) var<storage, read> values: array<u32>;
@group(0) @binding(1) var<storage, read> expected: array<u32>;
@group(0) @binding(2) var<storage, read_write> rejected: atomic<u32>;

@compute @workgroup_size(64)
fn reject(@builtin(global_invocation_id) id: vec3<u32>) {
    if id.x < arrayLength(&values) && (values[id.x] != 0u) == (expected[id.x] != 0u) {
        atomicStore(&rejected, 1u);
    }
}
