@group(0) @binding(0) var indices: texture_2d<u32>;
@group(0) @binding(1) var palette: texture_2d<f32>;

@vertex fn vs(@builtin(vertex_index) id:u32) -> @builtin(position) vec4f {
    let uv = vec2f(f32((id << 1u) & 2u), f32(id & 2u));
    return vec4f(uv * 2. - 1., 0., 1.);
}

@fragment fn fs(@builtin(position) pos:vec4f) -> @location(0) vec4f {
    let i = textureLoad(indices, vec2i(pos.xy), 0).r;
    return textureLoad(palette, vec2i(i32(i), 0), 0);
}
