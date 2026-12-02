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
}

@group(0) @binding(0) var<storage, read> geometry: vec4<u32>;
@group(0) @binding(1) var<storage, read> cursor0: u32;
@group(0) @binding(2) var<storage, read> cursor1: u32;
@group(0) @binding(3) var<storage, read> cursor2: u32;
@group(0) @binding(4) var<storage, read> cursor3: u32;
@group(0) @binding(5) var<storage, read_write> plan: Plan;
@group(0) @binding(6) var<uniform> params: Parameters;

@compute @workgroup_size(1)
fn prepare() {
    let cursors = vec4<u32>(cursor0, cursor1, cursor2, cursor3);
    var count = geometry.x;
    for (var slot = 0u; slot < 4u; slot += 1u) {
        plan.offsets[slot] = cursors[slot];
        if params.strides[slot] != 0u {
            let available = params.capacities[slot] - min(cursors[slot], params.capacities[slot]);
            count = min(count, available / params.strides[slot]);
        }
    }
    count -= count % params.primitive_size;
    plan.vertices = count;
    plan.dispatch_x = (count + 63u) / 64u;
    plan.dispatch_y = 1u;
    plan.dispatch_z = 1u;
}
