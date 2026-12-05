@group(0) @binding(0) var<storage, read> predicate: u32;
@group(0) @binding(1) var<storage, read> edits: array<vec2<u32>>;
@group(0) @binding(2) var<uniform> params: vec4<u32>;
@group(0) @binding(3) var<storage, read_write> directory: array<u32>;

@compute @workgroup_size(64)
fn update_directory(@builtin(global_invocation_id) id: vec3<u32>) {
    let index = id.y * params.y * 64u + id.x;
    if index < arrayLength(&edits) && u32(predicate != 0u) != params.x {
        let edit = edits[index];
        directory[edit.x] = edit.y;
    }
}
