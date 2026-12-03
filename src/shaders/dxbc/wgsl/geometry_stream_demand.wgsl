struct CaptureLayout {
    strides: vec4u,
    capacities: vec4u,
    fields_per_target: array<vec4u, 4>,
    fields: array<vec4u, 128>,
}

struct CaptureState {
    cursors: vec4u,
    written: vec2u,
    needed: vec2u,
}

@group(0) @binding(0) var<storage, read> dx_capture_arguments: vec4u;
@group(0) @binding(1) var<storage, read_write> dx_capture_state: CaptureState;
@group(0) @binding(2) var<uniform> dx_capture_layout: CaptureLayout;
@group(0) @binding(3) var<storage, read_write> dx_capture_target0: array<u32>;
@group(0) @binding(4) var<storage, read_write> dx_capture_target1: array<u32>;
@group(0) @binding(5) var<storage, read_write> dx_capture_target2: array<u32>;
@group(0) @binding(6) var<storage, read_write> dx_capture_target3: array<u32>;

var<private> dx_capture_length: u32;
var<private> dx_capture_previous: DemandOutputs;
var<private> dx_capture_earlier: DemandOutputs;
var<private> dx_capture_result: CaptureState;

fn dx_capture_next(count: vec2u) -> vec2u {
    return vec2u(count.x + 1u, count.y + u32(count.x == 0xffffffffu));
}

fn dx_capture_word(slot: u32, address: u32, value: u32) {
    switch slot {
        case 0u: { dx_capture_target0[address] = value; }
        case 1u: { dx_capture_target1[address] = value; }
        case 2u: { dx_capture_target2[address] = value; }
        default: { dx_capture_target3[address] = value; }
    }
}

fn dx_capture_vertex(vertex: DemandOutputs, corner: u32) {
    for (var slot = 0u; slot < 4u; slot++) {
        let range = dx_capture_layout.fields_per_target[slot];
        let base = (dx_capture_result.cursors[slot] + corner * dx_capture_layout.strides[slot]) / 4u;
        for (var field = range.x; field < range.y; field++) {
            let mapping = dx_capture_layout.fields[field];
            dx_capture_word(slot, base + mapping.y, vertex[mapping.x / 4u][mapping.x % 4u]);
        }
    }
}

fn geom_finish(_invocation: u32, _count: u32) {}

fn geom_emit(
    _invocation: u32, count: u32, _stream: u32, restart: bool,
    values: ptr<function, DemandOutputs>,
) -> u32 {
    if restart { dx_capture_length = 0u; }
    dx_capture_length++;
    if dx_capture_length >= dx_geom_arity {
        dx_capture_result.needed = dx_capture_next(dx_capture_result.needed);
        let available = dx_capture_layout.capacities
            - min(dx_capture_result.cursors, dx_capture_layout.capacities);
        let bytes = dx_capture_layout.strides * dx_geom_arity;
        if all(available >= bytes) {
            if dx_geom_arity == 3u {
                dx_capture_vertex(dx_capture_earlier, 0u);
                if (dx_capture_length & 1u) == 0u {
                    dx_capture_vertex(*values, 1u);
                    dx_capture_vertex(dx_capture_previous, 2u);
                } else {
                    dx_capture_vertex(dx_capture_previous, 1u);
                    dx_capture_vertex(*values, 2u);
                }
            } else {
                if dx_geom_arity == 2u { dx_capture_vertex(dx_capture_previous, 0u); }
                dx_capture_vertex(*values, dx_geom_arity - 1u);
            }
            dx_capture_result.cursors += bytes;
            dx_capture_result.written = dx_capture_next(dx_capture_result.written);
        }
    }
    if dx_geom_arity == 3u { dx_capture_earlier = dx_capture_previous; }
    if dx_geom_arity >= 2u { dx_capture_previous = *values; }
    return count + 1u;
}

@compute @workgroup_size(1)
fn capture_stream_output() {
    let vertices = dx_capture_arguments.x;
    let instances = dx_capture_arguments.y;
    let count = dx_geom_count(vertices);
    if count == 0u || instances == 0u { return; }
    let limit = 0xffffffffu;
    let quota = limit / vertices;
    if instances > quota && (instances - quota != 1u || limit % vertices != vertices - 1u) {
        return;
    }
    dx_capture_result.cursors = dx_capture_state.cursors;
    for (var instance = 0u; instance < instances; instance++) {
        for (var primitive = 0u; primitive < count; primitive++) {
            dx_geom_assemble(primitive, instance, count);
            for (var invocation = 0u; invocation < dx_geom_instances; invocation++) {
                dx_capture_length = 0u;
                dx_demand_geometry(primitive, invocation);
            }
        }
    }
    dx_capture_state = dx_capture_result;
}
