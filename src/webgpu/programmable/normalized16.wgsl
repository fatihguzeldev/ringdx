@group(0) @binding(0) var packed: texture_2d<u32>;
@group(0) @binding(1) var expanded: texture_storage_2d<EXPANDED_FORMAT, write>;
@group(0) @binding(2) var<uniform> shape: vec4<u32>;

@compute @workgroup_size(8, 8)
fn normalize(@builtin(global_invocation_id) id: vec3<u32>) {
    if any(id.xy >= textureDimensions(expanded)) { return; }
    let pixel = vec2<i32>(id.xy);
    let bits = textureLoad(packed, pixel, 0);
    let signed = bitcast<vec4<i32>>(bits << vec4<u32>(16u)) >> vec4<u32>(16u);
    let norm = select(
        vec4<f32>(bits) / 65535.0,
        vec4<f32>(max(signed, vec4<i32>(-32767))) / 32767.0,
        shape.x != 0u
    );
    let values = select(
        vec4<f32>(0.0, 0.0, 0.0, 1.0),
        norm,
        vec4<u32>(0u, 1u, 2u, 3u) < vec4<u32>(shape.y)
    );
    textureStore(expanded, pixel, values);
}
