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

// Each MinMip level uses the top-left min(grid, paired mip size)
// rectangle of its slice. One bit belongs to every region that projects
// onto that texel, even if another mip also wrote to the same word.
fn min_mip_slot(pos: vec2u, level: u32) -> u32 {
    let size = vec2u(params.bytes.z & 65535u, params.bytes.z >> 16u);
    let pixels = max(size >> vec2u(level), vec2u(1u));
    let grid = params.origin_extent.zw;
    let cell = pos * min(pixels, grid) / grid;
    return params.plane.x + cell.y * params.plane.y + cell.x;
}

fn minimum_mip(pos: vec2u) -> u32 {
    for (var level = 0u; level < params.bytes.w; level++) {
        let bits = atomicLoad(&feedback_words[min_mip_slot(pos, level)]);
        if (bits & (1u << level)) != 0u { return level; }
    }
    return 255u;
}

@compute @workgroup_size(8, 8)
fn transcode(@builtin(global_invocation_id) id: vec3u) {
    if any(id.xy >= params.origin_extent.zw) { return; }
    let pos = params.origin_extent.xy + id.xy;
    let index = pos.y * params.plane.y + pos.x;
    let min_mip = params.plane.z != 0u;
    let slot = params.plane.x + (index >> 5u);
    let bit = 1u << (index & 31u);
    let addr = params.bytes.x + id.y * params.bytes.y + id.x;
    let shift = (addr & 3u) * 8u;
    let word = addr >> 2u;
    if params.plane.w != 0u {
        let value = (atomicLoad(&decoded[word]) >> shift) & 255u;
        if min_mip {
            if value < params.bytes.w {
                atomicOr(&feedback_words[min_mip_slot(pos, value)], 1u << value);
            }
        } else if value == 0u {
            atomicAnd(&feedback_words[slot], ~bit);
        } else {
            atomicOr(&feedback_words[slot], bit);
        }
    } else {
        var value = 0u;
        if min_mip {
            value = minimum_mip(pos);
        } else if (atomicLoad(&feedback_words[slot]) & bit) != 0u {
            value = 255u;
        }
        atomicAnd(&decoded[word], ~(255u << shift));
        atomicOr(&decoded[word], value << shift);
    }
}
