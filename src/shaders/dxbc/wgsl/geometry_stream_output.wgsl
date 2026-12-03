struct CaptureLayout {
    strides: vec4u,
    capacities: vec4u,
    fields_per_target: array<vec4u, 4>,
    fields: array<vec4u, 128>,
    index: vec4u,
}

@group(0) @binding(0) var<storage, read_write> dx_capture_state: CaptureState;
@group(0) @binding(1) var<uniform> dx_capture_layout: CaptureLayout;
@group(0) @binding(2) var<storage, read_write> dx_capture_target0: array<u32>;
@group(0) @binding(3) var<storage, read_write> dx_capture_target1: array<u32>;
@group(0) @binding(4) var<storage, read_write> dx_capture_target2: array<u32>;
@group(0) @binding(5) var<storage, read_write> dx_capture_target3: array<u32>;

var<private> dx_capture_length: u32;
var<private> dx_capture_previous: DemandOutputs;
var<private> dx_capture_earlier: DemandOutputs;
var<private> dx_capture_result: CaptureState;

fn dx_capture_add(count: vec2u, delta: vec2u) -> vec2u {
    let sum = count + delta;
    return vec2u(sum.x, sum.y + u32(sum.x < count.x));
}

fn dx_capture_mul(value: u32, factor: u32) -> vec2u {
    let low = (value & 0xffffu) * factor;
    let high = (value >> 16u) * factor + (low >> 16u);
    return vec2u((high << 16u) | (low & 0xffffu), high >> 16u);
}

fn dx_capture_statistic(index: u32, count: vec2u) {
    dx_capture_result.statistics[index] = dx_capture_add(dx_capture_result.statistics[index], count);
}

fn dx_capture_measure(vertices: u32, primitives: u32) {
    if dx_capture_layout.index.w == 0u { return; }
    let counts = array<vec2u, 4>(vec2u(vertices, 0u), vec2u(primitives, 0u),
        dx_capture_mul(primitives, dx_geom_corners),
        dx_capture_mul(primitives, select(0u, dx_geom_instances, dx_capture_has_geometry)));
    for (var i = 0u; i < 4u; i++) {
        dx_capture_statistic(i, counts[i]);
    }
}

fn dx_capture_word(slot: u32, address: u32, value: u32) {
    switch slot {
        case 0u: { dx_capture_target0[address] = value; }
        case 1u: { dx_capture_target1[address] = value; }
        case 2u: { dx_capture_target2[address] = value; }
        default: { dx_capture_target3[address] = value; }
    }
}

fn dx_capture_vertex(vertex: DemandOutputs, corner: u32, stream: u32) {
    for (var slot = 0u; slot < 4u; slot++) {
        let range = dx_capture_layout.fields_per_target[slot];
        if range.z != stream { continue; }
        let base = (dx_capture_result.cursors[slot].x + corner * dx_capture_layout.strides[slot]) / 4u;
        for (var field = range.x; field < range.y; field++) {
            let mapping = dx_capture_layout.fields[field / 4u][field % 4u];
            let source = mapping & 65535u;
            dx_capture_word(slot, base + (mapping >> 16u), vertex[source / 4u][source % 4u]);
        }
    }
}

fn dx_capture_reserve_primitive(stream: u32, arity: u32) -> vec4u {
    let streams = vec4u(dx_capture_layout.fields_per_target[0].z, dx_capture_layout.fields_per_target[1].z,
        dx_capture_layout.fields_per_target[2].z, dx_capture_layout.fields_per_target[3].z);
    let bytes = select(vec4u(), dx_capture_layout.strides, streams == vec4u(stream)) * arity;
    if all(bytes == vec4u()) { return bytes; }
    dx_capture_result.needed[stream] = dx_capture_add(dx_capture_result.needed[stream], vec2u(1u, 0u));
    var blocked = false;
    for (var slot = 0u; slot < 4u; slot++) {
        if bytes[slot] == 0u { continue; }
        let cursor = dx_capture_result.cursors[slot];
        let capacity = dx_capture_layout.capacities[slot];
        let available = capacity - min(cursor.x, capacity);
        if available < bytes[slot] {
            dx_capture_result.cursors[slot].y = 1u;
            blocked = true;
        }
        blocked = blocked || cursor.y != 0u;
    }
    return select(bytes, vec4u(), blocked);
}

fn dx_capture_commit_primitive(stream: u32, bytes: vec4u) {
    for (var slot = 0u; slot < 4u; slot++) {
        dx_capture_result.cursors[slot].x += bytes[slot];
    }
    dx_capture_result.written[stream] = dx_capture_add(dx_capture_result.written[stream], vec2u(1u, 0u));
}

fn geom_finish(_invocation: u32, _count: u32) {}

fn geom_emit(
    _invocation: u32, count: u32, stream: u32, restart: bool,
    values: ptr<function, DemandOutputs>,
) -> u32 {
    if restart { dx_capture_length = 0u; }
    dx_capture_length++;
    if dx_capture_length >= dx_geom_arity {
        if dx_capture_has_geometry && dx_capture_layout.index.w != 0u {
            dx_capture_statistic(4u, vec2u(1u, 0u));
        }
        let bytes = dx_capture_reserve_primitive(stream, dx_geom_arity);
        if any(bytes != vec4u()) {
            if dx_geom_arity == 3u {
                dx_capture_vertex(dx_capture_earlier, 0u, stream);
                if (dx_capture_length & 1u) == 0u {
                    dx_capture_vertex(*values, 1u, stream);
                    dx_capture_vertex(dx_capture_previous, 2u, stream);
                } else {
                    dx_capture_vertex(dx_capture_previous, 1u, stream);
                    dx_capture_vertex(*values, 2u, stream);
                }
            } else {
                if dx_geom_arity == 2u { dx_capture_vertex(dx_capture_previous, 0u, stream); }
                dx_capture_vertex(*values, dx_geom_arity - 1u, stream);
            }
            dx_capture_commit_primitive(stream, bytes);
        }
    }
    if dx_geom_arity == 3u { dx_capture_earlier = dx_capture_previous; }
    if dx_geom_arity >= 2u { dx_capture_previous = *values; }
    return count + 1u;
}

fn dx_capture_primitive(primitive: u32) {
    for (var invocation = 0u; invocation < dx_geom_instances; invocation++) {
        dx_capture_length = 0u;
        dx_demand_geometry(primitive, invocation);
    }
}
