@group(0) @binding(0) var packed: texture_2d<u32>;
@group(0) @binding(1) var expanded: texture_storage_2d<EXPANDED_FORMAT, write>;
@group(0) @binding(2) var<uniform> shape: vec4<u32>;

fn expand_lane(bits: u32) -> f32 {
    if shape.x == 0u { return normalized_color_ratio(bits, 65535u); }
    let signed = max(-32767, (bitcast<i32>(bits << 16u) >> 16u));
    let magnitude = normalized_color_ratio(u32(abs(signed)), 32767u);
    return select(magnitude, -magnitude, signed < 0);
}

@compute @workgroup_size(8, 8)
fn normalize(@builtin(global_invocation_id) id: vec3<u32>) {
    if any(id.xy >= textureDimensions(expanded)) { return; }
    let pixel = vec2<i32>(id.xy);
    let bits = textureLoad(packed, pixel, 0);
    let norm = vec4<f32>(
        expand_lane(bits.r), expand_lane(bits.g), expand_lane(bits.b), expand_lane(bits.a)
    );
    let values = select(
        vec4<f32>(0.0, 0.0, 0.0, 1.0),
        norm,
        vec4<u32>(0u, 1u, 2u, 3u) < vec4<u32>(shape.y)
    );
    textureStore(expanded, pixel, values);
}
