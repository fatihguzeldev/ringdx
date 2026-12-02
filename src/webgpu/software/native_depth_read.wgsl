@group(0) @binding(0) var<storage, read_write> words: array<u32>;
struct DepthBridgeShape {
    size: vec4<u32>,
    origin: vec4<u32>,
}
@group(0) @binding(1) var<uniform> shape: DepthBridgeShape;
@group(0) @binding(2) var native_depth: DEPTH_TYPE;
STENCIL_BINDING

@compute @workgroup_size(8, 8)
fn read_native(@builtin(global_invocation_id) id: vec3<u32>) {
    let size = shape.size;
    if any(id.xy >= size.xy) { return; }
    let pixel = vec2<i32>(i32(id.x), i32(id.y + shape.origin.x));
    let base = (id.x + id.y * size.x) * size.z;
    for (var sample = 0u; sample < size.z; sample++) {
        let depth = raster_store_depth(textureLoad(native_depth, pixel, SAMPLE_ARG), DEPTH_KIND);
        let index = (base + sample) * size.w;
        let stencil = STENCIL_READ;
        words[index] = depth | select(stencil << 24u, 0u, size.w == 2u);
        if size.w == 2u { words[index + 1u] = stencil; }
    }
}
