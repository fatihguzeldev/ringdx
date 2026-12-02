@group(0) @binding(0) var<storage, read> words: array<u32>;

fn sample_word(pixel: vec2<u32>, width: u32, sample: u32) -> u32 {
    return (shape.samples.x * (pixel.x + width * pixel.y) + sample) * shape.samples.z;
}

fn source_depth(pixel: vec2<u32>, width: u32, sample: u32) -> u32 {
    return words[sample_word(pixel, width, sample)];
}

fn source_stencil(pixel: vec2<u32>, width: u32, sample: u32) -> u32 {
    let index = sample_word(pixel, width, sample);
    if shape.samples.z == 2u { return words[index + 1u] & 255u; }
    return words[index] >> 24u;
}
