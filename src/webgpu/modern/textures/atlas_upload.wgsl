@group(0) @binding(0) var src: texture_2d<SCALAR>;
@group(0) @binding(1) var atlas: texture_storage_2d_array<rgba32uint, write>;
struct Placement { coord: vec4u, extent: vec4u }
@group(0) @binding(2) var<uniform> placement: Placement;

@compute @workgroup_size(8, 8)
fn upload(@builtin(global_invocation_id) id: vec3u) {
    if any(id.xy >= placement.extent.xy) { return; }
    var pixel = bitcast<vec4u>(textureLoad(src, vec2i(id.xy), 0));
    if placement.coord.w == 1u { pixel.w = bitcast<u32>(1.0f); }
    if placement.coord.w == 2u { pixel = vec4u(0u, 0u, 0u, pixel.x); }
    textureStore(atlas, vec2i(placement.coord.xy + id.xy), i32(placement.coord.z), pixel);
}
