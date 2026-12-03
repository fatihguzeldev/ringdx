@group(0) @binding(12) var ordered_attachment_words: texture_storage_2d_array<r32uint, read_write>;

var<private> ordered_layer_base: u32;

fn ordered_attachment_texel(word: u32) -> vec3u {
    let address = ordered_layer_base + word;
    let shifts = draw_params.ordered_attachment.zw;
    return vec3u(
        address & ((1u << shifts.x) - 1u),
        (address >> shifts.x) & ((1u << shifts.y) - 1u),
        address >> (shifts.x + shifts.y),
    );
}

fn ordered_read_attachment(word: u32) -> u32 {
    let at = vec3i(ordered_attachment_texel(word));
    return textureLoad(ordered_attachment_words, at.xy, at.z).x;
}

fn ordered_write_attachment(word: u32, value: u32) {
    let at = vec3i(ordered_attachment_texel(word));
    textureStore(ordered_attachment_words, at.xy, at.z, vec4u(value, 0u, 0u, 0u));
}

fn read_color_word(word: u32) -> u32 { return ordered_read_attachment(word); }
fn write_color_word(word: u32, value: u32) { ordered_write_attachment(word, value); }
fn read_depth_word(word: u32) -> u32 { return ordered_read_attachment(word + draw_params.ordered_attachment.y); }
fn write_depth_word(word: u32, value: u32) { ordered_write_attachment(word + draw_params.ordered_attachment.y, value); }
