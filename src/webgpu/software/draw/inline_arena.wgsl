// Raw arena metadata is [base word, byte offset, byte length, stride or index width].
fn inline_arena_attribute(
    slot: u32, row: u32, field: u32, size: u32, format: u32, components: u32, default_w: u32,
) -> vec4u {
    let bounds = inline_metadata[slot];
    let address = bounds.y + row * bounds.w + field;
    if size > bounds.z || address < bounds.y || address > bounds.z - size {
        return vec4u(0u, 0u, 0u, select(default_w, 0u, components == 4u));
    }
    var words = vec4u(0u);
    let shift = (address & 3u) * 8u;
    for (var word = 0u; word < (size + 3u) / 4u; word++) {
        let guest = address / 4u + word;
        let first = inline_word_at(bounds.x + guest);
        var second = 0u;
        if shift != 0u && guest < (bounds.z - 1u) / 4u {
            second = inline_word_at(bounds.x + guest + 1u);
        }
        words[word] = dx_ia_join_words(first, second, shift);
    }
    return inline_decode(words, format, components, default_w);
}

fn inline_arena_index(row: u32) -> u32 {
    let bounds = inline_metadata[32u];
    let address = bounds.y + row * bounds.w;
    if address < bounds.y || bounds.w > bounds.z || address > bounds.z - bounds.w {
        return 0u;
    }
    let word = inline_word_at(bounds.x + address / 4u);
    if bounds.w == 4u { return word; }
    return (word >> ((address & 2u) * 8u)) & 65535u;
}
