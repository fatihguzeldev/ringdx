@group(0) @binding(0) var<storage, read> arguments: array<u32>;
@group(0) @binding(1) var<storage, read_write> system_offsets: vec4<u32>;
@group(0) @binding(2) var<uniform> parameters: vec4<u32>;

@compute @workgroup_size(1)
fn prepare_ids() {
    let base = parameters.x + parameters.y;
    system_offsets = vec4<u32>(arguments[base + 2u], arguments[base + 3u], 0u, 0u);
}
