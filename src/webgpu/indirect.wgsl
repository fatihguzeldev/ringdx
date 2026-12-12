struct Window {
    source_word: u32,
    stride_words: u32,
    count_word: u32,
    first: u32,
    records: u32,
    words: u32,
}
@group(0) @binding(0) var<storage, read> source: array<u32>;
@group(0) @binding(1) var<storage, read> counts: array<u32>;
@group(0) @binding(2) var<storage, read_write> packed_args: array<u32>;
@group(0) @binding(3) var<uniform> window: Window;

@compute @workgroup_size(64)
fn pack(@builtin(global_invocation_id) id: vec3<u32>) {
    if id.x >= window.records { return; }
    let enabled = window.first + id.x < counts[window.count_word];
    let start = window.source_word + id.x * window.stride_words;
    let output = id.x * window.words;
    for (var i = 0u; i < window.words; i += 1u) {
        packed_args[output + i] = select(0u, source[start + i], enabled);
    }
}
