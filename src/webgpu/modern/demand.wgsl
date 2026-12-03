@group(0) @binding(0) var<storage, read> source: array<u32>;
@group(0) @binding(1) var<uniform> config: vec4u;
@group(0) @binding(2) var<storage, read_write> command: vec4u;
@group(0) @binding(3) var<storage, read_write> dimensions: vec4u;

@compute @workgroup_size(1)
fn prepare_draws() {
    let first = config.y;
    let vertices = source[first];
    let instances = source[first + 1u];
    let items = vertices / config.z;
    let limit = 0xffffffffu;
    if items == 0u || instances == 0u {
        return;
    }

    let vertex_quota = limit / vertices;
    if instances > vertex_quota
        && (instances - vertex_quota != 1u || limit % vertices != vertices - 1u) {
        return;
    }
    let quota = limit / items;
    if instances <= quota {
        command = vec4u(config.x, items * instances, 0u, 0u);
        dimensions = vec4u(vertices, config.x, 0u, 1u);
    } else {
        // Pair adjacent logical inputs to fit the full D3D11 limit in a u32 instance count.
        command = vec4u(config.x * 2u, 0x80000000u, 0u, 0u);
        dimensions = vec4u(vertices, config.x, 0u, 2u);
    }
}
