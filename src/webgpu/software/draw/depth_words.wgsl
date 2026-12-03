@group(0) @binding(3) var<storage, read_write> target_depth: array<u32>;
fn read_depth_word(word: u32) -> u32 { return target_depth[word]; }
fn write_depth_word(word: u32, value: u32) { target_depth[word] = value; }
