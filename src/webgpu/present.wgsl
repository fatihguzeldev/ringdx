struct PresentParams {
    flags: vec4u,
    transform: array<vec4f, 3>,
}
@group(0) @binding(0) var<uniform> presentation: PresentParams;
@group(0) @binding(1) var presented: texture_2d<f32>;
@group(0) @binding(2) var present_palette: texture_2d<f32>;
@group(0) @binding(3) var gamma_lut: texture_2d<f32>;

@fragment fn present_fragment(input: FullscreenVertex) -> @location(0) vec4f {
    let size = vec2i(textureDimensions(presented));
    let coordinate = clamp(vec2i(input.uv * vec2f(size)), vec2i(0), size - 1);
    let pixel = textureLoad(presented, coordinate, 0);
    var color = fixed_alpha(pixel, presentation.flags.x);
    if (presentation.flags.x == indexed8) {
        color = textureLoad(present_palette, vec2i(i32(round(pixel.x * 255)), 0), 0);
    }
    if (presentation.flags.z != 0u) {
        let p = vec4f(color.rgb, 1);
        color = vec4f(dot(presentation.transform[0], p),
                      dot(presentation.transform[1], p),
                      dot(presentation.transform[2], p), color.a);
    }
    if (presentation.flags.y != 0u) {
        let lookup = vec3i(round(clamp(color.rgb, vec3f(0), vec3f(1)) * 255));
        let high = vec3f(textureLoad(gamma_lut, vec2i(lookup.r, 0), 0).r,
                         textureLoad(gamma_lut, vec2i(lookup.g, 0), 0).g,
                         textureLoad(gamma_lut, vec2i(lookup.b, 0), 0).b);
        let low = vec3f(textureLoad(gamma_lut, vec2i(lookup.r, 1), 0).r,
                        textureLoad(gamma_lut, vec2i(lookup.g, 1), 0).g,
                        textureLoad(gamma_lut, vec2i(lookup.b, 1), 0).b);
        color = vec4f((high * 256 + low) / 257, color.a);
    }
    return vec4f(color.rgb, 1);
}
