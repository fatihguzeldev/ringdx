struct ScaleParams {
    source: vec4f,
    destination: vec4f,
    alpha_flags: vec4u,
}

@group(0) @binding(0) var<uniform> scale: ScaleParams;
@group(0) @binding(1) var image: texture_2d<f32>;
@group(0) @binding(2) var filtering: sampler;

@fragment fn scale_fragment(input: FullscreenVertex) -> @location(0) vec4f {
    let fraction = (input.position.xy - scale.destination.xy) / (scale.destination.zw - scale.destination.xy);
    let position = clamp(mix(scale.source.xy, scale.source.zw, fraction),
        scale.source.xy + vec2f(0.5), scale.source.zw - vec2f(0.5));
    let color = textureSampleLevel(image, filtering, position / vec2f(textureDimensions(image)), 0.0);
    let opaque = scale.alpha_flags.x != 0u || scale.alpha_flags.y != 0u;
    return vec4f(color.rgb, select(color.a, 1.0, opaque));
}
