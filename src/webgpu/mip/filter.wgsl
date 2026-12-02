fn filtered(src: texture_2d<SCALAR>, at: vec2f, extent: vec2u) -> vec4f {
    let size = textureDimensions(src);
    let linear = at * vec2f(size) / vec2f(extent) - 0.5;
    let base = vec2i(floor(linear));
    let weight = fract(linear);
    let a = clamp(base, vec2i(0), vec2i(size) - 1);
    let b = clamp(base + 1, vec2i(0), vec2i(size) - 1);
    let left = decode(textureLoad(src, a, 0));
    let right = decode(textureLoad(src, vec2i(b.x, a.y), 0));
    let bottom_left = decode(textureLoad(src, vec2i(a.x, b.y), 0));
    let bottom_right = decode(textureLoad(src, b, 0));
    return mix(mix(left, right, weight.x), mix(bottom_left, bottom_right, weight.x), weight.y);
}
