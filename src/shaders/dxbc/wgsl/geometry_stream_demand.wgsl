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
@group(0) @binding(6) var<storage, read> dx_ia_indices: array<u32>;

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

fn dx_capture_measure(vertices: u32, primitives: u32) {
    if dx_capture_layout.index.w == 0u { return; }
    let counts = array<vec2u, 4>(vec2u(vertices, 0u), vec2u(primitives, 0u),
        dx_capture_mul(primitives, dx_geom_corners),
        dx_capture_mul(primitives, select(0u, dx_geom_instances, dx_capture_has_geometry)));
    for (var i = 0u; i < 4u; i++) {
        dx_capture_result.statistics[i] = dx_capture_add(dx_capture_result.statistics[i], counts[i]);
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
        dx_capture_result.needed = dx_capture_add(dx_capture_result.needed, vec2u(1u, 0u));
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
            dx_capture_result.written = dx_capture_add(dx_capture_result.written, vec2u(1u, 0u));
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

fn dx_capture_index(row: u32) -> u32 {
    let bounds = dx_capture_layout.index;
    return dx_ia_index(dx_capture_result.arguments[2] + row, vec4u(bounds.xyz, bounds.x));
}

fn dx_capture_indexed_primitive(start: u32, local: u32, primitive: u32, instance: u32, tail: bool) {
    for (var corner = 0u; corner < dx_geom_corners; corner++) {
        let row = dx_ia_corner(start, local, corner,
            dx_geom_corners, dx_geom_corners, dx_geom_flags, tail);
        dx_demand_vertex(dx_capture_index(row), instance, corner);
    }
    dx_capture_primitive(primitive);
}

fn dx_capture_indexed_instance(count: u32, instance: u32) {
    let cut = select(65535u, 0xffffffffu, dx_capture_layout.index.y == 4u);
    let strip = (dx_geom_flags & 1u) != 0u;
    let adjacency_strip = strip && (dx_geom_flags & 8u) != 0u;
    var length = 0u;
    var primitive = 0u;
    var accepted = 0u;
    for (var row = 0u; row < count; row++) {
        if dx_capture_index(row) == cut {
            if adjacency_strip && length >= dx_geom_corners {
                dx_capture_indexed_primitive(row - length, (length - dx_geom_corners) / 2u,
                    primitive, instance, true);
                primitive++;
            }
            length = 0u;
            continue;
        }
        accepted++;
        length++;
        let start = row + 1u - length;
        if adjacency_strip {
            // Interior adjacency needs the following pair. A cut or the end supplies the tail.
            if length >= 8u && (length & 1u) == 0u {
                dx_capture_indexed_primitive(start, (length - 8u) / 2u, primitive, instance, false);
                primitive++;
            }
        } else if length >= dx_geom_corners {
            dx_capture_indexed_primitive(start, length - dx_geom_corners,
                primitive, instance, false);
            primitive++;
            if !strip { length = 0u; }
        }
    }
    if adjacency_strip && length >= dx_geom_corners {
        dx_capture_indexed_primitive(count - length, (length - dx_geom_corners) / 2u,
            primitive, instance, true);
        primitive++;
    }
    dx_capture_measure(accepted, primitive);
}

@compute @workgroup_size(1)
fn capture_stream_output() {
    dx_capture_result = dx_capture_state;
    let vertices = dx_capture_result.arguments[0];
    let instances = dx_capture_result.arguments[1];
    let count = dx_geom_count(vertices);
    if instances == 0u || vertices == 0u
        || (count == 0u && (dx_capture_layout.index.y == 0u || dx_capture_layout.index.w == 0u)) {
        return;
    }
    let limit = 0xffffffffu;
    let quota = limit / vertices;
    if instances > quota && (instances - quota != 1u || limit % vertices != vertices - 1u) {
        return;
    }
    for (var instance = 0u; instance < instances; instance++) {
        if dx_capture_layout.index.y != 0u {
            dx_capture_indexed_instance(vertices, instance);
        } else {
            for (var primitive = 0u; primitive < count; primitive++) {
                dx_geom_assemble(primitive, instance, count);
                dx_capture_primitive(primitive);
            }
            dx_capture_measure(count * dx_geom_step + dx_geom_overlap, count);
        }
    }
    dx_capture_state = dx_capture_result;
}
