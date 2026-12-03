@group(0) @binding(2) var<storage, read_write> target_color: array<u32>;
fn read_color_word(word: u32) -> u32 { return target_color[word]; }
fn write_color_word(word: u32, value: u32) { target_color[word] = value; }
