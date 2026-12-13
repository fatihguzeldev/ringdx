// A workgroup consumes one mesh group. Snapshot source indices before
// compacting in place. The expanded vertices follow the two source arrays.
struct Layout {
    vertices: u32,
    primitives: u32,
    corners: u32,
    vertex_words: u32,
    stride: u32,
    cull: u32,
}
@group(0) @binding(0) var<storage, read_write> data: array<u32>;
@group(0) @binding(1) var<storage, read_write> indices: array<u32>;
@group(0) @binding(2) var<storage, read_write> draws: array<u32>;
@group(0) @binding(3) var<uniform> shape: Layout;
@group(0) @binding(4) var<uniform> grid: vec4u;

var<workgroup> source: array<vec3u, 256>;
var<workgroup> totals: array<u32, 64>;
var<workgroup> args: vec3u;

@compute @workgroup_size(64)
fn expand(@builtin(workgroup_id) id: vec3u, @builtin(local_invocation_index) lane: u32) {
    if id.x >= grid.w { return; }
    let arg = 5u * id.x;
    if lane == 0u {
        args = vec3u(draws[arg], draws[arg+2u], draws[arg+3u]);
    }
    let packet = workgroupUniformLoad(&args);
    let n = min(packet.x / shape.corners, shape.primitives);
    if n == 0u { return; }
    let first = packet.y;
    let base = packet.z;
    let has_attributes = shape.vertex_words < shape.stride;
    let expanded = select(base, base + shape.vertices + shape.primitives, has_attributes);
    // Four adjacent primitives per lane. Scan lane totals first.
    let begin = lane * 4u;
    let stop = min(n, begin + 4u);
    var active_mask = 0u;
    for (var i = begin; i < stop; i++) {
        if shape.cull == 0u || indices[first + shape.primitives * shape.corners + i] == 0u {
            for (var j = 0u; j < shape.corners; j++) {
                source[i][j] = indices[first + i * shape.corners + j];
            }
            active_mask |= 1u << (i - begin);
        }
    }
    totals[lane] = countOneBits(active_mask);
    workgroupBarrier();
    for (var shift = 1u; shift < 64u; shift *= 2u) {
        let previous = totals[lane - min(lane, shift)];
        workgroupBarrier();
        totals[lane] += select(0u, previous, lane >= shift);
        workgroupBarrier();
    }
    storageBarrier();
    var before = totals[lane] - countOneBits(active_mask);
    for (var i = begin; i < stop; i++) {
        if (active_mask & (1u << (i - begin))) == 0u { continue; }
        for (var j = 0u; j < shape.corners; j++) {
            let v = before * shape.corners + j;
            // A cull-only group keeps the original vertex rows intact.
            if !has_attributes {
                indices[first + v] = source[i][j];
                continue;
            }
            indices[first + v] = v;
            let dst = (expanded + v) * shape.stride;
            let vertex = (base + source[i][j]) * shape.stride;
            let primitive = (base + shape.vertices + i) * shape.stride;
            for (var k = 0u; k < shape.stride; k++) {
                data[dst + k] = data[select(vertex, primitive, k >= shape.vertex_words) + k];
            }
        }
        before++;
    }
    if lane == 0u {
        draws[arg] = totals[63] * shape.corners;
        draws[arg + 3u] = expanded;
    }
}
