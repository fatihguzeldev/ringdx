// The first 33 words map IA slots to one-based offsets within the current
// record. Address entries follow the prefix length and table count.
var<private> record_start: u32;
fn stream_draw(base: u32) -> u32 {
    record_start = base;
    return base + draw_records[33u];
}

// Subtract GPU virtual addresses in two words. A complete view must fit
// one live allocation, including when the low address word wraps.
fn record_view(slot: u32) -> vec4u {
    let at = record_start + draw_records[slot] - 1u;
    let lo = draw_records[at];
    let hi = draw_records[at + 1u];
    let length = draw_records[at + 2u];
    let kind = draw_records[at + 3u];
    var step = kind;
    let index = slot == 32u;
    if index {
        if kind != 42u && kind != 57u { return vec4u(0u); }
        step = select(2u, 4u, kind == 42u);
        if (lo & (step - 1u)) != 0u { return vec4u(0u); }
    } else if step > 2048u {
        return vec4u(0u);
    }
    var view = vec4u(0u);
    for (var i = 0u; i < draw_records[34u]; i++) {
        let p = 35u + i * 5u;
        let start = draw_records[p];
        let carry = u32(lo < start);
        let size = draw_records[p + 2u];
        let delta = lo - start;
        if hi < carry || hi - carry != draw_records[p + 1u] || delta > size || length > size - delta { continue; }
        if (draw_records[p + 4u] & select(1u, 2u, index)) == 0u { continue; }
        if view.x != 0u { return vec4u(0u); }
        view = vec4u(draw_records[p + 3u], delta, length, step);
    }
    return view;
}

fn record_index(row: u32) -> u32 {
    let view = record_view(32u);
    if view.w == 0u || row >= view.z / view.w { return 0u; }
    let address = view.y + row * view.w;
    let value = draw_records[view.x + address / 4u];
    if view.w == 4u { return value; }
    return (value >> ((address & 2u) * 8u)) & 65535u;
}

fn record_attribute(slot: u32, row: u32, field: u32, size: u32, format: u32, components: u32, default_w: u32) -> vec4u {
    let view = record_view(slot);
    if size > view.z || field > view.z - size || (view.w != 0u && row > (view.z - size - field) / view.w) {
        return vec4u(0u, 0u, 0u, select(default_w, 0u, components == 4u));
    }
    let address = view.y + row * view.w + field;
    let shift = (address & 3u) * 8u;
    var words = vec4u(0u);
    for (var word = 0u; word < (size + 3u) / 4u; word++) {
        let p = view.x + address / 4u + word;
        var second = 0u;
        if shift != 0u && (word + 1u) * 4u < size + (address & 3u) {
            second = draw_records[p + 1u];
        }
        words[word] = dx_ia_join_words(draw_records[p], second, shift);
    }
    return inline_decode(words, format, components, default_w);
}
