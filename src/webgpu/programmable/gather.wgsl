// Dimensions: word count, row width, element width (zero for a repeat), fan.
@group(0) @binding(0) var<storage, read> source: array<u32>;
@group(0) @binding(1) var<storage, read_write> output_words: array<u32>;
@group(0) @binding(2) var<uniform> params: array<vec4u, 2>;

@compute @workgroup_size(64)
fn gather(@builtin(global_invocation_id) id: vec3u) {
    let dims = params[0];
    let i = id.x + id.y * dims.y;
    if (i >= dims.x) { return; }
    let p = params[1];
    if (dims.z == 0u) {
        let record = (i / p.z) / p.w;
        output_words[i] = source[p.x + p.y * record + (i % p.z)];
        return;
    }
    // As on the host path, fans start at the advancing rim (provoking vertex).
    var ordinal = i;
    if (dims.w != 0u) {
        ordinal = select(i / 3u + i % 3u + 1u, 0u, i % 3u == 2u);
    }
    let at = p.x + ordinal;
    let word = source[(at * dims.z) >> 2u];
    let index = select(word, (word >> ((at & 1u) * 16u)) & 65535u, dims.z == 2u);
    // Only the declared vertex range has been validated on the host.
    output_words[i] = select(p.y, index, index >= p.y && index < p.z) + p.w;
}
