// Each thread owns a decoded byte. The bit and byte maps share words, so
// update only the selected lane, including the edges of partial resolves.
struct Params {
    origin_extent: vec4u,
    plane: vec4u,
    bytes: vec4u,
}
@group(0) @binding(0) var<storage, read_write> feedback_words: array<atomic<u32>>;
@group(0) @binding(1) var<storage, read_write> decoded: array<atomic<u32>>;
@group(0) @binding(2) var<uniform> params: Params;

@compute @workgroup_size(8, 8)
fn transcode(@builtin(global_invocation_id) id: vec3u) {
    if any(id.xy >= params.origin_extent.zw) { return; }
    let pos = params.origin_extent.xy + id.xy;
    let index = pos.y * params.plane.y + pos.x;
    let min_mip = params.plane.z != 0u;
    let slot = params.plane.x + select(index >> 5u, index, min_mip);
    let bit = 1u << (index & 31u);
    let addr = params.bytes.x + id.y * params.bytes.y + id.x;
    let shift = (addr & 3u) * 8u;
    let word = addr >> 2u;
    if params.plane.w != 0u {
        let value = (atomicLoad(&decoded[word]) >> shift) & 255u;
        if min_mip {
            atomicStore(&feedback_words[slot], value);
        } else if value == 0u {
            atomicAnd(&feedback_words[slot], ~bit);
        } else {
            atomicOr(&feedback_words[slot], bit);
        }
    } else {
        let data = atomicLoad(&feedback_words[slot]);
        let value = select(select(0u, 255u, (data & bit) != 0u), data & 255u, min_mip);
        atomicAnd(&decoded[word], ~(255u << shift));
        atomicOr(&decoded[word], value << shift);
    }
}
