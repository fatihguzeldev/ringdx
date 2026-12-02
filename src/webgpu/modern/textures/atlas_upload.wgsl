@group(0) @binding(0) var src: texture_2d<SCALAR>;
@group(0) @binding(1) var atlas: texture_storage_2d_array<rgba32uint, write>;
@group(0) @binding(2) var<uniform> coord: vec4u;

@compute @workgroup_size(8, 8)
fn upload(@builtin(global_invocation_id) id: vec3u) {
    if any(id.xy >= textureDimensions(src, 0)) { return; }
    let pixel = bitcast<vec4u>(textureLoad(src, vec2i(id.xy), 0));
    textureStore(atlas, vec2i(coord.xy + id.xy), i32(coord.z), pixel);
}
