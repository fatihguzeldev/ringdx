@group(0) @binding(0) var<storage, read_write> samples: array<u32>;
@group(0) @binding(1) var<uniform> params: vec4<u32>;

@compute @workgroup_size(64)
fn clear_samples(@builtin(global_invocation_id) id: vec3<u32>) {
    let index = id.x + id.y * params.w;
    if index < arrayLength(&samples) {
        samples[index] = (samples[index] & ~params.y) | params.x;
    }
}
