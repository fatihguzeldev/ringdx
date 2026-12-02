// BC6H mode fields in stream order, from the DXGI BC6H bit layout.
// A field encodes its endpoint, channel, width, low bit, and reversed-read flag.
const bc6_fields = array<u32, 236>(
    0x0816u, 0x081au, 0x081bu, 0x00a0u, 0x00a4u, 0x00a8u, 0x0051u, 0x0817u,
    0x0046u, 0x0055u, 0x001bu, 0x0047u, 0x0059u, 0x021bu, 0x004au, 0x0052u,
    0x041bu, 0x0053u, 0x061bu, 0x0a16u, 0x0817u, 0x0a17u, 0x0070u, 0x001bu,
    0x021bu, 0x081au, 0x0074u, 0x0a1au, 0x041bu, 0x0816u, 0x0078u, 0x061bu,
    0x0a1bu, 0x081bu, 0x0061u, 0x0046u, 0x0065u, 0x0047u, 0x0069u, 0x004au,
    0x0062u, 0x0063u, 0x00a0u, 0x00a4u, 0x00a8u, 0x0051u, 0x1410u, 0x0046u,
    0x0045u, 0x1414u, 0x001bu, 0x0047u, 0x0049u, 0x1418u, 0x021bu, 0x004au,
    0x0052u, 0x041bu, 0x0053u, 0x061bu, 0x00a0u, 0x00a4u, 0x00a8u, 0x0041u,
    0x1410u, 0x0817u, 0x0046u, 0x0055u, 0x1414u, 0x0047u, 0x0049u, 0x1418u,
    0x021bu, 0x004au, 0x0042u, 0x001bu, 0x041bu, 0x0043u, 0x0816u, 0x061bu,
    0x00a0u, 0x00a4u, 0x00a8u, 0x0041u, 0x1410u, 0x081au, 0x0046u, 0x0045u,
    0x1414u, 0x001bu, 0x0047u, 0x0059u, 0x1418u, 0x004au, 0x0042u, 0x021bu,
    0x041bu, 0x0043u, 0x081bu, 0x061bu, 0x0090u, 0x081au, 0x0094u, 0x0816u,
    0x0098u, 0x081bu, 0x0051u, 0x0817u, 0x0046u, 0x0055u, 0x001bu, 0x0047u,
    0x0059u, 0x021bu, 0x004au, 0x0052u, 0x041bu, 0x0053u, 0x061bu, 0x0080u,
    0x0817u, 0x081au, 0x0084u, 0x041bu, 0x0816u, 0x0088u, 0x061bu, 0x081bu,
    0x0061u, 0x0046u, 0x0055u, 0x001bu, 0x0047u, 0x0059u, 0x021bu, 0x004au,
    0x0062u, 0x0063u, 0x0080u, 0x001bu, 0x081au, 0x0084u, 0x0a16u, 0x0816u,
    0x0088u, 0x0a17u, 0x081bu, 0x0051u, 0x0817u, 0x0046u, 0x0065u, 0x0047u,
    0x0059u, 0x021bu, 0x004au, 0x0052u, 0x041bu, 0x0053u, 0x061bu, 0x0080u,
    0x021bu, 0x081au, 0x0084u, 0x0a1au, 0x0816u, 0x0088u, 0x0a1bu, 0x081bu,
    0x0051u, 0x0817u, 0x0046u, 0x0055u, 0x001bu, 0x0047u, 0x0069u, 0x004au,
    0x0052u, 0x041bu, 0x0053u, 0x061bu, 0x0060u, 0x0817u, 0x001bu, 0x021bu,
    0x081au, 0x0064u, 0x0a16u, 0x0a1au, 0x041bu, 0x0816u, 0x0068u, 0x0a17u,
    0x061bu, 0x0a1bu, 0x081bu, 0x0061u, 0x0046u, 0x0065u, 0x0047u, 0x0069u,
    0x004au, 0x0062u, 0x0063u, 0x00a0u, 0x00a4u, 0x00a8u, 0x00a1u, 0x00a5u,
    0x00a9u, 0x00a0u, 0x00a4u, 0x00a8u, 0x0091u, 0x1410u, 0x0095u, 0x1414u,
    0x0099u, 0x1418u, 0x00a0u, 0x00a4u, 0x00a8u, 0x0081u, 0x3420u, 0x0085u,
    0x3424u, 0x0089u, 0x3428u, 0x00a0u, 0x00a4u, 0x00a8u, 0x0041u, 0x3460u,
    0x0045u, 0x3464u, 0x0049u, 0x3468u,
);

const bc6_offsets = array<u32, 15>(
    0u, 19u, 42u, 60u, 80u, 100u, 119u, 138u,
    159u, 180u, 203u, 209u, 218u, 227u, 236u,
);

const bc6_modes = array<u32, 32>(
    0u, 1u, 2u, 10u, 255u, 255u, 3u, 11u,
    255u, 255u, 4u, 12u, 255u, 255u, 5u, 13u,
    255u, 255u, 6u, 255u, 255u, 255u, 7u, 255u,
    255u, 255u, 8u, 255u, 255u, 255u, 9u, 255u,
);

const bc6_widths = array<vec4<u32>, 14>(
    vec4(10u, 5u, 5u, 5u), vec4(7u, 6u, 6u, 6u), vec4(11u, 5u, 4u, 4u), vec4(11u, 4u, 5u, 4u),
    vec4(11u, 4u, 4u, 5u), vec4(9u, 5u, 5u, 5u), vec4(8u, 6u, 5u, 5u), vec4(8u, 5u, 6u, 5u),
    vec4(8u, 5u, 5u, 6u), vec4(6u, 6u, 6u, 6u), vec4(10u, 10u, 10u, 10u), vec4(11u, 9u, 9u, 9u),
    vec4(12u, 8u, 8u, 8u), vec4(16u, 4u, 4u, 4u),
);

const bc6_partition_masks = array<u32, 32>(
    0xccccu, 0x8888u, 0xeeeeu, 0xecc8u, 0xc880u, 0xfeecu, 0xfec8u, 0xec80u,
    0xc800u, 0xffecu, 0xfe80u, 0xe800u, 0xffe8u, 0xff00u, 0xfff0u, 0xf000u,
    0xf710u, 0x008eu, 0x7100u, 0x08ceu, 0x008cu, 0x7310u, 0x3100u, 0x8cceu,
    0x088cu, 0x3110u, 0x6666u, 0x366cu, 0x17e8u, 0x0ff0u, 0x718eu, 0x399cu,
);

const bc6_anchors = array<u32, 32>(
    15u, 15u, 15u, 15u, 15u, 15u, 15u, 15u,
    15u, 15u, 15u, 15u, 15u, 15u, 15u, 15u,
    15u, 2u, 8u, 2u, 2u, 8u, 8u, 15u,
    2u, 8u, 2u, 2u, 8u, 8u, 2u, 2u,
);

fn block_bits(block: vec4<u32>, bit: u32, width: u32) -> u32 {
    let word = bit / 32u;
    let offset = bit % 32u;
    var result = block[word] >> offset;
    if offset + width > 32u {
        result |= block[word + 1u] << (32u - offset);
    }
    return result & ((1u << width) - 1u);
}

fn bc6_sign(value: vec3<i32>, width: vec3<u32>) -> vec3<i32> {
    let shift = vec3(32u) - width;
    return (value << shift) >> shift;
}

fn bc6_unquantize(value: i32, width: u32, signed: bool) -> i32 {
    if !signed {
        if width >= 15u || value == 0 { return value; }
        if value == (1i << width) - 1i { return 65535i; }
        return ((value << 16u) + 32768i) >> width;
    }
    if width >= 16u { return value; }
    let magnitude = abs(value);
    if magnitude == 0 { return 0; }
    let limit = (1i << (width - 1u)) - 1i;
    let expanded = select(((magnitude << 15u) + 16384i) >> (width - 1u), 32767i, magnitude >= limit);
    return select(expanded, -expanded, value < 0);
}

fn bc6_half_bits(value: vec3<i32>, signed: bool) -> vec3<u32> {
    if !signed {
        return vec3<u32>((value * 31i) >> vec3(6u));
    }
    let magnitude = vec3<u32>((abs(value) * 31i) >> vec3(5u));
    let sign = select(vec3(0u), vec3(32768u), value < vec3(0i));
    return select(magnitude | sign, vec3(0u), magnitude == vec3(0u));
}

const bc6_weights_3 = array(0i, 9i, 18i, 27i, 37i, 46i, 55i, 64i);
const bc6_weights_4 = array(0i, 4i, 9i, 13i, 17i, 21i, 26i, 30i, 34i, 38i, 43i, 47i, 51i, 55i, 60i, 64i);

fn bc6_write(first: vec2<u32>, pixel: u32, bits: vec3<u32>) {
    let p = first + vec2(pixel % 4u, pixel / 4u);
    if p.x < tile.region.z && p.y < tile.region.w {
        let at = p.y * tile.encoding.x + 2u * p.x;
        decoded[at] = bits.x | (bits.y << 16u);
        decoded[at + 1u] = bits.z | (0x3c00u << 16u);
    }
}

@compute @workgroup_size(8, 8)
fn decode_bc6h(@builtin(global_invocation_id) id: vec3<u32>) {
    let first = id.xy * 4u;
    if first.x >= tile.region.z || first.y >= tile.region.w {
        return;
    }
    let absolute = tile.region.xy + first;
    let block = textureLoad(source, vec2<i32>(absolute / 4u), 0);
    let low = block.x & 3u;
    let long = low >= 2u;
    let mode = bc6_modes[select(low, block.x & 31u, long)];
    if mode == 255u {
        for (var pixel = 0u; pixel < 16u; pixel += 1u) {
            bc6_write(first, pixel, vec3(0u));
        }
        return;
    }
    var bit = select(2u, 5u, long);
    var endpoints: array<vec3<i32>, 4>;
    for (var i = bc6_offsets[mode]; i < bc6_offsets[mode + 1u]; i += 1u) {
        let field = bc6_fields[i];
        let width = (field >> 4u) & 31u;
        let value = block_bits(block, bit, width);
        let ordered = select(value, reverseBits(value) >> (32u - width), (field & 8192u) != 0u);
        endpoints[field & 3u][(field >> 2u) & 3u] |= i32(ordered << ((field >> 9u) & 15u));
        bit += width;
    }
    let partitioned = mode < 10u;
    var partition_mask = 0u;
    var anchor = 16u;
    if partitioned {
        let split_id = block_bits(block, bit, 5u);
        partition_mask = bc6_partition_masks[split_id];
        anchor = bc6_anchors[split_id];
        bit += 5u;
    }
    let widths = bc6_widths[mode];
    let signed = tile.encoding.y == 9u;
    let delta = mode != 9u && mode != 10u;
    if signed {
        endpoints[0] = bc6_sign(endpoints[0], vec3(widths.x));
    }
    let count = select(2u, 4u, partitioned);
    for (var i = 1u; i < count; i += 1u) {
        var color = endpoints[i];
        if signed || delta {
            color = bc6_sign(color, widths.yzw);
        }
        if delta {
            color = (color + endpoints[0]) & vec3((1i << widths.x) - 1i);
            if signed {
                color = bc6_sign(color, vec3(widths.x));
            }
        }
        endpoints[i] = color;
    }
    for (var i = 0u; i < count; i += 1u) {
        let c = endpoints[i];
        endpoints[i] = vec3(bc6_unquantize(c.x, widths.x, signed), bc6_unquantize(c.y, widths.x, signed), bc6_unquantize(c.z, widths.x, signed));
    }
    let index_width = select(4u, 3u, partitioned);
    for (var pixel = 0u; pixel < 16u; pixel += 1u) {
        let width = index_width - u32(pixel == 0u || pixel == anchor);
        let index = block_bits(block, bit, width);
        bit += width;
        let split = ((partition_mask >> pixel) & 1u) * 2u;
        var weight: i32;
        if partitioned {
            weight = bc6_weights_3[index];
        } else {
            weight = bc6_weights_4[index];
        }
        let value = (endpoints[split] * (64i - weight) + endpoints[split + 1u] * weight + vec3(32i)) >> vec3(6u);
        bc6_write(first, pixel, bc6_half_bits(value, signed));
    }
}
