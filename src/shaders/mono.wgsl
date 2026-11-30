override mono_mask: u32 = 0u;
override mono_kernel: u32 = 0x11u;

fn mono_texel(tex: texture_2d<f32>, xy: vec2i, size: vec2i) -> f32 {
    if (any(xy < vec2i(0)) || any(xy >= size)) { return 0.0; }
    return textureLoad(tex, xy, 0).a;
}

fn sample_mono(tex: texture_2d<f32>, uv: vec2f, ordinary: vec4f, slot: u32) -> vec4f {
    if ((mono_mask & (1u << slot)) == 0u) { return ordinary; }
    let kernel = vec2i(i32(mono_kernel & 15u), i32(mono_kernel >> 4u));
    let size = vec2i(textureDimensions(tex));
    let start = uv * vec2f(size) - 0.5 * vec2f(kernel);
    let base = vec2i(floor(start));
    let subpixel = fract(start);
    var sum = 0.0;
    for (var y = 0; y < kernel.y; y++) {
        for (var x = 0; x < kernel.x; x++) {
            let p = base + vec2i(x,y);
            let top = mix(mono_texel(tex,p,size), mono_texel(tex,p+vec2i(1,0),size), subpixel.x);
            let bottom = mix(mono_texel(tex,p+vec2i(0,1),size), mono_texel(tex,p+vec2i(1,1),size), subpixel.x);
            sum += mix(top, bottom, subpixel.y);
        }
    }
    return vec4f(sum / f32(kernel.x * kernel.y));
}
