struct DepthRegion {
    source: vec4u, // x, local y, pitch in pixels, samples
    dest: vec4u,
    extent: vec4u, // width, rows, resolve mode, words per sample
    aspect: vec4u, // word, unshifted mask, shift, floating point
}

@group(0) @binding(0) var<storage, read> input_words: array<u32>;
@group(0) @binding(1) var<storage, read_write> output_words: array<u32>;
@group(0) @binding(2) var<uniform> params: DepthRegion;

fn first_word(image: vec4u, xy: vec2u) -> u32 {
    let pixel = image.xy + xy;
    return (pixel.y * image.z + pixel.x) * image.w * params.extent.w + params.aspect.x;
}

fn read_aspect(word: u32) -> u32 {
    return (input_words[word] >> params.aspect.z) & params.aspect.y;
}

fn write_aspect(word: u32, value: u32) {
    let retained = output_words[word] & ~(params.aspect.y << params.aspect.z);
    output_words[word] = retained | (value << params.aspect.z);
}

fn reduce_samples(base: u32) -> u32 {
    let count = params.source.w;
    let mode = params.extent.z;
    var value = read_aspect(base);
    for (var i = 1u; i < count; i++) {
        let next = read_aspect(base + i * params.extent.w);
        if params.aspect.w != 0u {
            let a = bitcast<f32>(value);
            let b = bitcast<f32>(next);
            if mode == 1u { value = bitcast<u32>(min(a, b)); }
            else if mode == 2u { value = bitcast<u32>(max(a, b)); }
            else { value = bitcast<u32>(a + b); }
        } else {
            if mode == 1u { value = min(value, next); }
            else if mode == 2u { value = max(value, next); }
            else { value += next; }
        }
    }
    if mode != 3u { return value; }
    if params.aspect.w != 0u { return bitcast<u32>(bitcast<f32>(value) / f32(count)); }
    // At most 16 D24 samples fit in 28 bits. Round the exact mean to even.
    let whole = value / count;
    let fraction = (value % count) * 2u;
    return whole + u32(fraction > count || (fraction == count && (whole & 1u) != 0u));
}

@compute @workgroup_size(8, 8)
fn depth_region(@builtin(global_invocation_id) id: vec3u) {
    if any(id.xy >= params.extent.xy) { return; }
    let src = first_word(params.source, id.xy);
    let dst = first_word(params.dest, id.xy);
    if params.extent.z == 0u {
        for (var i = 0u; i < params.source.w; i++) {
            let offset = i * params.extent.w;
            write_aspect(dst + offset, read_aspect(src + offset));
        }
    } else {
        write_aspect(dst, reduce_samples(src));
    }
}
