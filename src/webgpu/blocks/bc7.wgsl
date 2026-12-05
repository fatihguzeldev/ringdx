// BC7 two- and three-subset shapes. The second word marks fix-up indices.
// Encoded from the partition tables shipped with bcdec_rs.
const bc7_partitions = array<vec2u, 128>(
    vec2u(0x50505050u, 0x8001u), vec2u(0x40404040u, 0x8001u), vec2u(0x54545454u, 0x8001u), vec2u(0x54505040u, 0x8001u),
    vec2u(0x50404000u, 0x8001u), vec2u(0x55545450u, 0x8001u), vec2u(0x55545040u, 0x8001u), vec2u(0x54504000u, 0x8001u),
    vec2u(0x50400000u, 0x8001u), vec2u(0x55555450u, 0x8001u), vec2u(0x55544000u, 0x8001u), vec2u(0x54400000u, 0x8001u),
    vec2u(0x55555440u, 0x8001u), vec2u(0x55550000u, 0x8001u), vec2u(0x55555500u, 0x8001u), vec2u(0x55000000u, 0x8001u),
    vec2u(0x55150100u, 0x8001u), vec2u(0x00004054u, 0x0005u), vec2u(0x15010000u, 0x0101u), vec2u(0x00405054u, 0x0005u),
    vec2u(0x00004050u, 0x0005u), vec2u(0x15050100u, 0x0101u), vec2u(0x05010000u, 0x0101u), vec2u(0x40505054u, 0x8001u),
    vec2u(0x00404050u, 0x0005u), vec2u(0x05010100u, 0x0101u), vec2u(0x14141414u, 0x0005u), vec2u(0x05141450u, 0x0005u),
    vec2u(0x01155440u, 0x0101u), vec2u(0x00555500u, 0x0101u), vec2u(0x15014054u, 0x0005u), vec2u(0x05414150u, 0x0005u),
    vec2u(0x44444444u, 0x8001u), vec2u(0x55005500u, 0x8001u), vec2u(0x11441144u, 0x0041u), vec2u(0x05055050u, 0x0101u),
    vec2u(0x05500550u, 0x0005u), vec2u(0x11114444u, 0x0101u), vec2u(0x41144114u, 0x8001u), vec2u(0x44111144u, 0x8001u),
    vec2u(0x15055054u, 0x0005u), vec2u(0x01055040u, 0x0101u), vec2u(0x05041050u, 0x0005u), vec2u(0x05455150u, 0x0005u),
    vec2u(0x14414114u, 0x0005u), vec2u(0x50050550u, 0x8001u), vec2u(0x41411414u, 0x8001u), vec2u(0x00141400u, 0x0041u),
    vec2u(0x00041504u, 0x0041u), vec2u(0x00105410u, 0x0005u), vec2u(0x10541000u, 0x0041u), vec2u(0x04150400u, 0x0101u),
    vec2u(0x50410514u, 0x8001u), vec2u(0x41051450u, 0x8001u), vec2u(0x05415014u, 0x0005u), vec2u(0x14054150u, 0x0005u),
    vec2u(0x41050514u, 0x8001u), vec2u(0x41505014u, 0x8001u), vec2u(0x40011554u, 0x8001u), vec2u(0x54150140u, 0x8001u),
    vec2u(0x50505500u, 0x8001u), vec2u(0x00555050u, 0x0005u), vec2u(0x15151010u, 0x0005u), vec2u(0x54540404u, 0x8001u),
    vec2u(0xaa685050u, 0x8009u), vec2u(0x6a5a5040u, 0x0109u), vec2u(0x5a5a4200u, 0x8101u), vec2u(0x5450a0a8u, 0x8009u),
    vec2u(0xa5a50000u, 0x8101u), vec2u(0xa0a05050u, 0x8009u), vec2u(0x5555a0a0u, 0x8009u), vec2u(0x5a5a5050u, 0x8101u),
    vec2u(0xaa550000u, 0x8101u), vec2u(0xaa555500u, 0x8101u), vec2u(0xaaaa5500u, 0x8041u), vec2u(0x90909090u, 0x8041u),
    vec2u(0x94949494u, 0x8041u), vec2u(0xa4a4a4a4u, 0x8021u), vec2u(0xa9a59450u, 0x8009u), vec2u(0x2a0a4250u, 0x0109u),
    vec2u(0xa5945040u, 0x8009u), vec2u(0x0a425054u, 0x0109u), vec2u(0xa5a5a500u, 0x8101u), vec2u(0x55a0a0a0u, 0x8009u),
    vec2u(0xa8a85454u, 0x8009u), vec2u(0x6a6a4040u, 0x0109u), vec2u(0xa4a45000u, 0x8041u), vec2u(0x1a1a0500u, 0x0501u),
    vec2u(0x0050a4a4u, 0x0029u), vec2u(0xaaa59090u, 0x8101u), vec2u(0x14696914u, 0x0141u), vec2u(0x69691400u, 0x0441u),
    vec2u(0xa08585a0u, 0x8101u), vec2u(0xaa821414u, 0x8021u), vec2u(0x50a4a450u, 0x8401u), vec2u(0x6a5a0200u, 0x8101u),
    vec2u(0xa9a58000u, 0x8101u), vec2u(0x5090a0a8u, 0x8009u), vec2u(0xa8a09050u, 0x8009u), vec2u(0x24242424u, 0x0421u),
    vec2u(0x00aa5500u, 0x0441u), vec2u(0x24924924u, 0x0501u), vec2u(0x24499224u, 0x0301u), vec2u(0x50a50a50u, 0x8401u),
    vec2u(0x500aa550u, 0x8041u), vec2u(0xaaaa4444u, 0x8009u), vec2u(0x66660000u, 0x8101u), vec2u(0xa5a0a5a0u, 0x8021u),
    vec2u(0x50a050a0u, 0x8009u), vec2u(0x69286928u, 0x8041u), vec2u(0x44aaaa44u, 0x8041u), vec2u(0x66666600u, 0x8101u),
    vec2u(0xaa444444u, 0x8009u), vec2u(0x54a854a8u, 0x8009u), vec2u(0x95809580u, 0x8021u), vec2u(0x96969600u, 0x8021u),
    vec2u(0xa85454a8u, 0x8021u), vec2u(0x80959580u, 0x8101u), vec2u(0xaa141414u, 0x8021u), vec2u(0x96960000u, 0x8401u),
    vec2u(0xaaaa1414u, 0x8021u), vec2u(0xa05050a0u, 0x8401u), vec2u(0xa0a5a5a0u, 0x8101u), vec2u(0x96000000u, 0xa001u),
    vec2u(0x40804080u, 0x8009u), vec2u(0xa9a8a9a8u, 0x9001u), vec2u(0xaaaaaa44u, 0x8009u), vec2u(0x2a4a5254u, 0x0109u),
);

const bc7_color_width = array(4u, 6u, 5u, 7u, 5u, 7u, 7u, 5u);
const bc7_alpha_width = array(0u, 0u, 0u, 0u, 6u, 8u, 7u, 5u);
const bc7_subsets = array(3u, 2u, 3u, 2u, 1u, 1u, 1u, 2u);
const bc7_first_width = array(3u, 3u, 2u, 2u, 2u, 2u, 4u, 2u);
const bc7_second_width = array(0u, 0u, 0u, 0u, 3u, 2u, 0u, 0u);
const bc7_weights2 = array(0u, 21u, 43u, 64u);
const bc7_weights3 = array(0u, 9u, 18u, 27u, 37u, 46u, 55u, 64u);
const bc7_weights4 = array(0u, 4u, 9u, 13u, 17u, 21u, 26u, 30u, 34u, 38u, 43u, 47u, 51u, 55u, 60u, 64u);

fn bc7_weight(index: u32, width: u32) -> u32 {
    switch width {
        case 2u: { return bc7_weights2[index]; }
        case 3u: { return bc7_weights3[index]; }
        default: { return bc7_weights4[index]; }
    }
}

fn bc7_write(first: vec2u, cell: u32, result: vec4u) {
    let point = first + vec2u(cell & 3u, cell >> 2u);
    if any(point >= tile.region.zw) { return; }
    decoded[point.y * tile.encoding.x + point.x] = pack_rgba8(result.rgb, result.a);
}

@compute @workgroup_size(8, 8)
fn decode_bc7(@builtin(global_invocation_id) id: vec3u) {
    let first = id.xy * 4u;
    if any(first >= tile.region.zw) { return; }
    let block = textureLoad(source, vec2i((tile.region.xy + first) / 4u), 0);
    let prefix = block.x & 255u;
    if prefix == 0u {
        for (var cell = 0u; cell < 16u; cell++) {
            bc7_write(first, cell, vec4u(0u));
        }
        return;
    }

    let mode = firstTrailingBit(prefix);
    let subsets = bc7_subsets[mode];
    let count = 2u * subsets;
    var bit = mode + 1u;
    var subsets_info = vec2u(0u, 1u);
    if subsets > 1u {
        let width = select(6u, 4u, mode == 0u);
        let offset = select(0u, 64u, subsets == 3u);
        subsets_info = bc7_partitions[offset + block_bits(block, bit, width)];
        bit += width;
    }
    var rotation = 0u;
    var alpha_first = false;
    if mode == 4u || mode == 5u {
        rotation = block_bits(block, bit, 2u);
        bit += 2u;
        if mode == 4u {
            alpha_first = block_bits(block, bit, 1u) != 0u;
            bit += 1u;
        }
    }

    var endpoints: array<vec4u, 6>;
    let color_width = bc7_color_width[mode];
    let alpha_width = bc7_alpha_width[mode];
    let widths = vec4u(vec3u(color_width), alpha_width);
    for (var lane = 0u; lane < select(3u, 4u, alpha_width != 0u); lane++) {
        for (var i = 0u; i < count; i++) {
            endpoints[i][lane] = block_bits(block, bit, widths[lane]);
            bit += widths[lane];
        }
    }

    let pbit = ((0xcbu >> mode) & 1u) != 0u;
    if pbit {
        let common_pbits = mode == 1u;
        for (var i = 0u; i < count; i++) {
            let index = select(i, i / 2u, common_pbits);
            endpoints[i] = (endpoints[i] << vec4u(1u)) | vec4u(block_bits(block, bit + index, 1u));
        }
        bit += select(count, subsets, common_pbits);
    }
    let widths_with_p = widths + vec4u(u32(pbit));
    for (var i = 0u; i < count; i++) {
        let expanded = endpoints[i] << (vec4u(8u) - widths_with_p);
        endpoints[i] = expanded | (expanded >> widths_with_p);
        if alpha_width == 0u { endpoints[i].a = 255u; }
    }

    let width1 = bc7_first_width[mode];
    let width2 = bc7_second_width[mode];
    var other = bit + 16u * width1 - subsets;
    for (var cell = 0u; cell < 16u; cell++) {
        let fixup = (subsets_info.y >> cell) & 1u;
        let index = block_bits(block, bit, width1 - fixup);
        bit += width1 - fixup;
        let first_weight = bc7_weight(index, width1);
        var weights = vec4u(first_weight);
        if width2 != 0u {
            let second = width2 - u32(cell == 0u);
            let alpha = bc7_weight(block_bits(block, other, second), width2);
            other += second;
            weights = select(vec4u(vec3u(first_weight), alpha), vec4u(vec3u(alpha), first_weight), alpha_first);
        }
        let edge = 2u * ((subsets_info.x >> (2u * cell)) & 3u);
        var color = (endpoints[edge] * (vec4u(64u) - weights) + endpoints[edge + 1u] * weights + vec4u(32u)) >> vec4u(6u);
        if rotation != 0u {
            let channel = rotation - 1u;
            let alpha = color.a;
            color.a = color[channel];
            color[channel] = alpha;
        }
        bc7_write(first, cell, color);
    }
}
