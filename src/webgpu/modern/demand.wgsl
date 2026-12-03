@group(0) @binding(0) var<storage, read> source: array<u32>;
@group(0) @binding(1) var<uniform> config: vec4u;
@group(0) @binding(2) var<storage, read_write> command: vec4u;
@group(0) @binding(3) var<storage, read_write> dimensions: vec4u;
@group(0) @binding(4) var<storage, read> mesh: array<vec4u>;

@compute @workgroup_size(1)
fn prepare_draws() {
    prepare(config.x);
}

@compute @workgroup_size(1)
fn prepare_mesh_draws() {
    prepare(mesh[0].x);
}

fn prepare(vertices_per_item: u32) {
    let first = config.y;
    let vertices = source[first];
    let instances = source[first + 1u];
    let overlap = config.w;
    let limit = 0xffffffffu;
    if vertices <= overlap || instances == 0u || vertices_per_item == 0u {
        return;
    }
    let items = (vertices - overlap) / (config.z - overlap);
    if items == 0u {
        return;
    }

    let vertex_quota = limit / vertices;
    if instances > vertex_quota
        && (instances - vertex_quota != 1u || limit % vertices != vertices - 1u) {
        return;
    }
    let quota = limit / items;
    if instances <= quota {
        command = vec4u(vertices_per_item, items * instances, 0u, 0u);
        dimensions = vec4u(vertices, vertices_per_item, 0u, 1u);
    } else {
        // Pair adjacent logical inputs to fit the full D3D11 limit in a u32 instance count.
        command = vec4u(vertices_per_item * 2u, 0x80000000u, 0u, 0u);
        dimensions = vec4u(vertices, vertices_per_item, 0u, 2u);
    }
}
