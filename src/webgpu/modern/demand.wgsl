@group(0) @binding(0) var<storage, read> source: array<u32>;
@group(0) @binding(1) var<uniform> config: vec4u;
@group(0) @binding(2) var<storage, read_write> commands: array<vec4u, 2>;
@group(0) @binding(3) var<storage, read_write> dimensions: vec4u;
@group(0) @binding(4) var<storage, read_write> last_dimensions: vec4u;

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
    dimensions = vec4u(vertices, 0u, 0u, 0u);
    if instances <= quota {
        commands[0] = vec4u(config.x, items * instances, 0u, 0u);
    } else {
        // D3D11 permits 2^32 logical inputs, one more than a WebGPU instance count.
        commands[0] = vec4u(config.x, limit, 0u, 0u);
        commands[1] = vec4u(config.x, 1u, 0u, 0u);
        last_dimensions = vec4u(vertices, 0u, 0u, limit);
    }
}
