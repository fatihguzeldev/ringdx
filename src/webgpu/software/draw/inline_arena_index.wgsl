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
