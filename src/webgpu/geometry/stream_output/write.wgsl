struct Plan {
    offsets: array<u32, 4>,
    vertices: u32,
    dispatch_x: u32,
    dispatch_y: u32,
    dispatch_z: u32,
    overflow: u32,
}

struct Layout {
    slot: u32,
    stride: u32,
    source_stride: u32,
    fields: u32,
    components: array<vec4<u32>, 128>,
}

@group(0) @binding(0) var<storage, read> geometry: array<u32>;
@group(0) @binding(1) var<storage, read> plan: Plan;
@group(0) @binding(2) var<storage, read_write> destination: array<u32>;
@group(0) @binding(3) var<storage, read_write> cursor: vec2u;
@group(0) @binding(4) var<uniform> declaration: Layout;

@compute @workgroup_size(64)
fn store(@builtin(global_invocation_id) thread: vec3<u32>) {
    let vertex = thread.x;
    let offset = plan.offsets[declaration.slot];
    if vertex == 0u {
        if plan.vertices != 0u {
            cursor.x = offset + plan.vertices * declaration.stride * 4u;
        }
        if (plan.overflow & (1u << declaration.slot)) != 0u {
            cursor.y = 1u;
        }
    }
    if vertex >= plan.vertices {
        return;
    }
    let dst = offset / 4u + vertex * declaration.stride;
    let src = vertex * declaration.source_stride;
    for (var word = 0u; word < declaration.fields; word += 1u) {
        let pair = declaration.components[word];
        destination[dst + pair.y] = geometry[src + pair.x];
    }
}
