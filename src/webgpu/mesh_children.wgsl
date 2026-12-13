// One ordered scan per parent window. Payloads stay in place until the
// last child consumes them. A wide fanout may span several child windows.
@group(0) @binding(0) var<storage, read> parents: array<vec4u>;
@group(0) @binding(1) var<uniform> parent_grid: vec4u;
@group(0) @binding(2) var<storage, read_write> children: array<vec4u>;
@group(0) @binding(3) var<storage, read_write> arguments: vec4u;
@group(0) @binding(4) var<uniform> window: vec2u; // stride in vec4s, first child
var<workgroup> ends: array<u32, 64>;

fn child_id(index: u32, dims: vec3u, address: u32) -> vec4u {
    let row = index / dims.x;
    return vec4u(index % dims.x, row % dims.y, row / dims.y, address * 16u + 16u);
}

@compute @workgroup_size(64)
fn assign(@builtin(local_invocation_index) lane: u32) {
    var cursor = 0u;
    let capacity = arrayLength(&children);
    // A single parent can fill the entire window. Share the interval across
    // the workgroup instead of serializing all of its child IDs on lane zero.
    if parent_grid.w == 1u {
        let dims = parents[0].xyz;
        let total = mesh_group_count(dims);
        let live = min(capacity, total - min(total, window.y));
        for (var i = lane; i < live; i += 64u) {
            children[i] = child_id(window.y + i, dims, 0u);
        }
        if lane == 0u { arguments = vec4u(live, 1u, 1u, live); }
        return;
    }
    for (var base = 0u; base < parent_grid.w; base += 64u) {
        let parent = base + lane;
        let address = parent * window.x;
        var dims = vec3u(0u);
        if parent < parent_grid.w {
            dims = parents[address].xyz;
        }
        let count = mesh_group_count(dims);
        ends[lane] = count;
        workgroupBarrier();
        for (var shift = 1u; shift < 64u; shift *= 2u) {
            let left = ends[lane - min(lane, shift)];
            workgroupBarrier();
            ends[lane] += select(0u, left, lane >= shift);
            workgroupBarrier();
        }
        let start = cursor + ends[lane] - count;
        cursor += ends[63];
        workgroupBarrier();
        let first = max(start, window.y);
        let stop = min(start + count, window.y + capacity);
        for (var i = first; i < stop; i++) {
            children[i - window.y] = child_id(i - start, dims, address);
        }
    }
    if lane == 0u {
        let live = min(capacity, cursor - min(cursor, window.y));
        arguments = vec4u(live, 1u, 1u, live);
    }
}
