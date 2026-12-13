struct Window {
    source_word: u32,
    stride_words: u32,
    count_word: u32,
    first: u32,
    records: u32,
    words: u32,
    mesh_capacity: u32,
}
@group(0) @binding(0) var<storage, read> source: array<u32>;
@group(0) @binding(1) var<storage, read> counts: array<u32>;
@group(0) @binding(2) var<storage, read_write> packed_args: array<u32>;
@group(0) @binding(3) var<uniform> window: Window;

@compute @workgroup_size(64)
fn pack(@builtin(global_invocation_id) id: vec3u, @builtin(num_workgroups) groups: vec3u) {
    let record = id.x + id.y * groups.x * 64u;
    if record >= window.records { return; }
    if window.mesh_capacity != 0u {
        // A single logical dispatch is split in retirement order. Reject
        // out-of-contract grids before multiplying the third dimension.
        let x = source[window.source_word];
        let y = source[window.source_word + 1u];
        let z = source[window.source_word + 2u];
        var total = 0u;
        if window.first < counts[window.count_word] && max(max(x, y), z) <= 65535u &&
           z != 0u && x * y <= (1u << 22u) / z {
            total = x * y * z;
        }
        let first = record * window.mesh_capacity;
        let live = min(window.mesh_capacity, total - min(total, first));
        let base = record * 8u;
        packed_args[base] = x;
        packed_args[base + 1u] = y;
        packed_args[base + 2u] = first;
        packed_args[base + 3u] = live;
        packed_args[base + 4u] = live;
        packed_args[base + 5u] = 1u;
        packed_args[base + 6u] = 1u;
        packed_args[base + 7u] = 0u;
        return;
    }
    let enabled = window.first + record < counts[window.count_word];
    let start = window.source_word + record * window.stride_words;
    let output = record * window.words;
    for (var i = 0u; i < window.words; i += 1u) {
        packed_args[output + i] = select(0u, source[start + i], enabled);
    }
}
