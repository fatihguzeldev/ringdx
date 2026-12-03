// Each stream supplies its arena word, byte offset, logical byte size and byte stride.
@group(3) @binding(4) var<uniform> dx_raw_streams: array<vec4u, 33>;

fn dx_raw_instance_row(instance: u32, step: u32) -> u32 {
    let first = dx_draw_offsets.y;
    return first + (instance - first) / step;
}

fn dx_raw_attribute(slot: u32, row: u32, offset: u32, size: u32) -> vec4u {
    let stream = dx_raw_streams[slot];
    if stream.y > stream.z || offset > stream.z - stream.y {
        return vec4u(0u);
    }
    let field = stream.y + offset;
    let remaining = stream.z - field;
    if size > remaining || (stream.w != 0u && row > (remaining - size) / stream.w) {
        return vec4u(0u);
    }
    let address = field + row * stream.w;
    let shift = (address & 3u) * 8u;
    var values = vec4u(0u);
    for (var i = 0u; i * 4u < size; i += 1u) {
        let guest_word = address / 4u + i;
        let word = stream.x + guest_word;
        var high = 0u;
        if shift != 0u && guest_word + 1u <= (stream.z - 1u) / 4u {
            high = dx_raw_word(word + 1u);
        }
        values[i] = dx_ia_join_words(dx_raw_word(word), high, shift);
    }
    return values;
}
