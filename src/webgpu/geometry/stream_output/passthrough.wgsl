@group(0) @binding(0) var<storage, read> input_vertices: u32;
@group(0) @binding(1) var<storage, read_write> arguments: vec4<u32>;
// First primitive in the input, primitive capacity of the page, vertices per primitive.
@group(0) @binding(2) var<uniform> placement: vec4<u32>;

@compute @workgroup_size(1)
fn prepare() {
    let total = input_vertices / placement.z;
    let primitives = min(placement.y, max(total, placement.x) - placement.x);
    arguments = vec4<u32>(primitives * placement.z, 1u, 0u, placement.w);
}
