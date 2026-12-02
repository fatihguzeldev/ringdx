@group(0) @binding(0) var<storage, read_write> words: array<u32>;
@group(0) @binding(1) var<uniform> params: vec4<u32>;

@compute @workgroup_size(64)
fn clear_buffer(@builtin(global_invocation_id) id: vec3<u32>) {
    let word = id.x + id.y * params.z;
    if word < params.y {
        words[params.x + word] = params.w;
    }
}
