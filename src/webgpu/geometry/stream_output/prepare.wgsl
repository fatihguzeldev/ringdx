struct Parameters {
    strides: vec4<u32>,
    capacities: vec4<u32>,
    primitive_size: u32,
}

struct Plan {
    offsets: array<u32, 4>,
    vertices: u32,
    dispatch_x: u32,
    dispatch_y: u32,
    dispatch_z: u32,
    overflow: u32,
}

@group(0) @binding(0) var<storage, read> geometry: vec4<u32>;
@group(0) @binding(1) var<storage, read> cursor0: vec2u;
@group(0) @binding(2) var<storage, read> cursor1: vec2u;
@group(0) @binding(3) var<storage, read> cursor2: vec2u;
@group(0) @binding(4) var<storage, read> cursor3: vec2u;
@group(0) @binding(5) var<storage, read_write> plan: Plan;
@group(0) @binding(6) var<uniform> params: Parameters;

@compute @workgroup_size(1)
fn prepare() {
    let cursors = array(cursor0, cursor1, cursor2, cursor3);
    var limits = vec4u();
    var count = geometry.x;
    for (var slot = 0u; slot < 4u; slot += 1u) {
        let cursor = cursors[slot];
        plan.offsets[slot] = cursor.x;
        let stride = params.strides[slot];
        if stride != 0u {
            let available = params.capacities[slot] - min(cursor.x, params.capacities[slot]);
            limits[slot] = available / stride;
            count = min(count, select(limits[slot], 0u, cursor.y != 0u));
        }
    }
    count -= count % params.primitive_size;
    var overflow = 0u;
    if geometry.x - count >= params.primitive_size {
        for (var slot = 0u; slot < 4u; slot++) {
            if params.strides[slot] != 0u && cursors[slot].y == 0u
                && limits[slot] - count < params.primitive_size {
                overflow |= 1u << slot;
            }
        }
    }
    plan.vertices = count;
    plan.overflow = overflow;
    plan.dispatch_x = max((count + 63u) / 64u, u32(overflow != 0u));
    plan.dispatch_y = 1u;
    plan.dispatch_z = 1u;
}
