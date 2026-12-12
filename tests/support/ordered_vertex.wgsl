struct VertexCase {
    control: vec4u,
    indices: array<u32, 8>,
    packet: vec2u,
    expected: vec2u,
}

struct VertexResult {
    invocations: atomic<u32>,
    digest: u32,
}

@group(0) @binding(0) var<storage, read_write> vertex_cases: array<VertexCase>;
@group(0) @binding(1) var<storage, read_write> vertex_results: array<VertexResult>;

var<private> case_index: u32;
var<private> inline_current_id: u32;
var<private> ordered_slots: vec3u;
var<private> register_values: array<u32, 3>;

fn inline_index(ordinal: u32) -> u32 {
    return vertex_cases[case_index].indices[ordinal];
}

fn inline_is_cut(raw: u32) -> bool { return raw == 0xffffffffu; }

fn inline_shade(vertex: u32, slot: u32, instance: u32) {
    let prior = atomicAdd(&vertex_results[case_index].invocations, 1u);
    register_values[slot] = (prior + 1u) + 33u * vertex + 127u * instance;
}

fn inline_set_order(first: u32) {
    ordered_slots = (vec3u(first) + vec3u(0u, 1u, 2u)) % vec3u(3u);
    if (first & 1u) != 0u { ordered_slots = ordered_slots.xzy; }
}

@compute @workgroup_size(64)
fn seed_ordered_vertex(@builtin(global_invocation_id) id: vec3u) {
    if id.x >= arrayLength(&vertex_cases) { return; }
    // An earlier GPU dispatch authors the opaque work counts.
    vertex_cases[id.x].packet = vertex_cases[id.x].control.xy;
}

@compute @workgroup_size(64)
fn ordered_vertex_oracle(@builtin(global_invocation_id) id: vec3u) {
    if id.x >= arrayLength(&vertex_cases) { return; }
    case_index = id.x;
    let packet = vertex_cases[id.x].packet;
    let indexed = vertex_cases[id.x].control.z != 0u;
    let strip = vertex_cases[id.x].control.w != 0u;
    var digest = 0u;
    for (var instance = 0u; instance < packet.y; instance++) {
        var cursor: OrderedVertexCursor;
        while ordered_vertex_next(&cursor, packet.x, instance, indexed, strip, 3u) {
            // Two consumers read the captured atomic return values in winding order.
            for (var consumer = 0u; consumer < 2u; consumer++) {
                digest += register_values[ordered_slots.x]
                    + register_values[ordered_slots.y] * 17u
                    + register_values[ordered_slots.z] * 257u
                    + inline_current_id + consumer;
            }
        }
    }
    vertex_results[id.x].digest = digest;
}
