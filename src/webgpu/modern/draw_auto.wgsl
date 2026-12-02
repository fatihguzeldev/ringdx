@group(0) @binding(0) var<storage, read> filled_bytes: u32;
@group(0) @binding(1) var<storage, read_write> arguments: vec4<u32>;
@group(0) @binding(2) var<uniform> parameters: vec4<u32>;

@compute @workgroup_size(1)
fn draw_auto() {
    let readable = filled_bytes - min(filled_bytes, parameters.x);
    arguments = vec4<u32>(readable / parameters.y, 1u, 0u, 0u);
}
