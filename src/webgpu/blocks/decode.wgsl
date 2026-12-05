struct DecodeTile {
    region: vec4<u32>,
    encoding: vec4<u32>,
}

@group(0) @binding(0) var source: texture_2d<u32>;
@group(0) @binding(1) var<storage, read_write> decoded: array<u32>;
@group(0) @binding(2) var<uniform> tile: DecodeTile;

fn block_bits(block: vec4<u32>, bit: u32, width: u32) -> u32 {
    let word = bit / 32u;
    let offset = bit % 32u;
    var result = block[word] >> offset;
    if offset + width > 32u {
        result |= block[word + 1u] << (32u - offset);
    }
    return result & ((1u << width) - 1u);
}

fn rgb565(bits: u32) -> vec3<u32> {
    return vec3((bits >> 11u) & 31u, (bits >> 5u) & 63u, bits & 31u);
}

fn pack_rgba8(rgb: vec3<u32>, alpha: u32) -> u32 {
    return rgb.x | (rgb.y << 8u) | (rgb.z << 16u) | (alpha << 24u);
}

fn bc_color(block: vec2<u32>, pixel: u32, opaque: bool) -> u32 {
    let indices = block.y;
    let endpoints = block.x;
    let first = endpoints & 65535u;
    let second = endpoints >> 16u;
    let a = rgb565(first);
    let b = rgb565(second);
    let index = (indices >> (2u * pixel)) & 3u;
    if index < 2u {
        let rgb = select(a, b, index != 0u);
        return pack_rgba8((rgb * vec3(527u, 259u, 527u) + vec3(23u, 33u, 23u)) >> vec3(6u), 255u);
    }
    if opaque || first > second {
        let rgb = select(2u * a + b, a + 2u * b, index == 3u);
        return pack_rgba8((rgb * vec3(351u, 2763u, 351u) + vec3(61u, 1039u, 61u)) >> vec3(7u, 11u, 7u), 255u);
    }
    if index == 3u {
        return 0u;
    }
    return pack_rgba8(((a + b) * vec3(1053u, 4145u, 1053u) + vec3(125u, 1019u, 125u)) >> vec3(8u, 11u, 8u), 255u);
}

fn channel_index(block: vec2<u32>, pixel: u32) -> u32 {
    let shift = 16u + 3u * pixel;
    if shift < 30u {
        return (block.x >> shift) & 7u;
    }
    if shift == 31u {
        return (block.x >> 31u) | ((block.y & 3u) << 1u);
    }
    return (block.y >> (shift - 32u)) & 7u;
}

fn bc_channel(block: vec2<u32>, pixel: u32, alpha: bool) -> u32 {
    let a = block.x & 255u;
    let b = (block.x >> 8u) & 255u;
    let index = channel_index(block, pixel);
    if index < 2u {
        return select(a, b, index != 0u);
    }
    let long = a > b;
    if !long && index >= 6u {
        return select(0u, 255u, index == 7u);
    }
    let weight = index - 1u;
    let denominator = select(5u, 7u, long);
    if alpha {
        return ((denominator - weight) * a + weight * b + 1u) / denominator;
    }
    let weights4 = array(13107u, 26215u, 39321u, 52429u);
    let weights6 = array(9363u, 18724u, 28086u, 37450u, 46812u, 56173u);
    if long {
        return (weights6[6u - weight] * a + weights6[weight - 1u] * b + 32768u) >> 16u;
    }
    return (weights4[4u - weight] * a + weights4[weight - 1u] * b + 32768u) >> 16u;
}

fn signed_channel(block: vec2<u32>, pixel: u32) -> f32 {
    let a_signed = max(-127, i32(block.x << 24u) >> 24u);
    let b_signed = max(-127, i32(block.x << 16u) >> 24u);
    let a = f32(a_signed) / 127.;
    let b = f32(b_signed) / 127.;
    let index = channel_index(block, pixel);
    if index < 2u {
        return select(a, b, index != 0u);
    }
    let long = a_signed > b_signed;
    if !long && index >= 6u {
        return select(-1., 1., index == 7u);
    }
    let weight = f32(index - 1u);
    let denominator = select(5., 7., long);
    return ((denominator - weight) * a + weight * b) / denominator;
}

fn texel(position: vec2<u32>, mode: u32) -> u32 {
    if mode == 10u {
        let pair = textureLoad(source, vec2<i32>(i32(position.x / 2u), i32(position.y)), 0);
        let green = select(pair.y, pair.w, (position.x & 1u) != 0u);
        return pack_rgba8(vec3(pair.x, green, pair.z), 255u);
    }
    let block = textureLoad(source, vec2<i32>(position / 4u), 0);
    let pixel = (position.y & 3u) * 4u + (position.x & 3u);
    switch mode {
        case 1u: { return bc_color(block.xy, pixel, false); }
        case 2u: {
            let alpha_word = select(block.x, block.y, pixel >= 8u);
            let alpha = ((alpha_word >> (4u * (pixel & 7u))) & 15u) * 17u;
            return (bc_color(block.zw, pixel, true) & 0xffffffu) | (alpha << 24u);
        }
        case 3u: {
            let alpha = bc_channel(block.xy, pixel, true);
            return (bc_color(block.zw, pixel, true) & 0xffffffu) | (alpha << 24u);
        }
        case 4u: { return bc_channel(block.xy, pixel, false); }
        case 5u: { return pack2x16float(vec2(signed_channel(block.xy, pixel), 0.)); }
        case 6u: { return bc_channel(block.xy, pixel, false) | (bc_channel(block.zw, pixel, false) << 8u); }
        case 7u: { return pack2x16float(vec2(signed_channel(block.xy, pixel), signed_channel(block.zw, pixel))); }
        default: { return 0u; }
    }
}

@compute @workgroup_size(8, 8)
fn decode_blocks(@builtin(global_invocation_id) id: vec3<u32>) {
    let bytes = tile.encoding.z;
    let pixels_per_word = 4u / bytes;
    let first = id.x * pixels_per_word;
    if first >= tile.region.z || id.y >= tile.region.w {
        return;
    }
    var word = 0u;
    for (var lane = 0u; lane < pixels_per_word && first + lane < tile.region.z; lane += 1u) {
        let position = tile.region.xy + vec2(first + lane, id.y);
        word |= texel(position, tile.encoding.y) << (8u * bytes * lane);
    }
    decoded[id.y * tile.encoding.x + id.x] = word;
}
