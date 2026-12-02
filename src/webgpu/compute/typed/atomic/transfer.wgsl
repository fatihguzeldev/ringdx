@group(0) @binding(0) var<storage, read_write> words: array<u32>;
@group(0) @binding(1) var source: texture_2d<PIXEL_TYPE>;
@group(0) @binding(2) var destination: texture_storage_2d<PIXEL_FORMAT, write>;
// width, rows, texture row origin, first buffer word
@group(0) @binding(3) var<uniform> region: vec4<u32>;

@compute @workgroup_size(8, 8)
fn gather(@builtin(global_invocation_id) id: vec3<u32>) {
    if any(id.xy >= region.xy) { return; }
    let p = vec2<i32>(id.xy + vec2<u32>(0u, region.z));
    words[region.w + id.y * region.x + id.x] = bitcast<u32>(textureLoad(source, p, 0).x);
}

@compute @workgroup_size(8, 8)
fn scatter(@builtin(global_invocation_id) id: vec3<u32>) {
    if any(id.xy >= region.xy) { return; }
    let p = vec2<i32>(id.xy + vec2<u32>(0u, region.z));
    let value = bitcast<PIXEL_TYPE>(words[region.w + id.y * region.x + id.x]);
    textureStore(destination, p, vec4<PIXEL_TYPE>(value, 0, 0, 0));
}
