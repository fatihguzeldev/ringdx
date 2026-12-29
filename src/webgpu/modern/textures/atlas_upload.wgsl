@group(0) @binding(0) var src: texture_2d<SCALAR>;
@group(0) @binding(1) var atlas: texture_storage_2d_array<rgba32uint, write>;
struct Placement { coord: vec4u, extent: vec4u }
@group(0) @binding(2) var<uniform> placement: Placement;

@compute @workgroup_size(8, 8)
fn upload(@builtin(global_invocation_id) id: vec3u) {
    if any(id.xy >= placement.extent.xy) { return; }
    var source = id.xy;
    var dest = placement.coord.xyz + vec3u(id.xy, 0u);
    if (placement.coord.w & 0x40000000u) != 0u {
        let offset = placement.coord.x + id.y * placement.extent.x + id.x;
        let shift = placement.coord.w & 31u;
        let mask = (1u << shift) - 1u;
        dest = vec3u(offset & mask, (offset >> shift) & mask, placement.coord.z + (offset >> (2u * shift)));
    } else if (placement.coord.w & 0x80000000u) != 0u {
        let offset = id.y * placement.extent.x + id.x;
        let width = placement.extent.z;
        if offset >= width * placement.extent.w { return; }
        source = vec2u(offset % width, offset / width);
    }
    var pixel = bitcast<vec4u>(textureLoad(src, vec2i(source), 0));
    if placement.coord.w == 1u { pixel.w = bitcast<u32>(1.0f); }
    if placement.coord.w == 2u { pixel = vec4u(0u, 0u, 0u, pixel.x); }
    textureStore(atlas, vec2i(dest.xy), i32(dest.z), pixel);
}
