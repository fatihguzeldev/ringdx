@group(0) @binding(0) var<storage, read> samples: array<u32>;
@group(0) @binding(1) var planes: texture_storage_2d_array<rgba8unorm, write>;

@compute @workgroup_size(8, 8)
fn write_planes(@builtin(global_invocation_id) id: vec3<u32>) {
    let extent = textureDimensions(planes);
    if any(id.xy >= extent) { return; }
    let base = 8u * (id.x + id.y * extent.x);
    for (var i = 0u; i < 8u; i++) {
        let code = samples[base + i];
        let channels = (vec4<u32>(code) >> vec4<u32>(0u, 8u, 16u, 24u)) & vec4<u32>(255u);
        textureStore(planes, vec2<i32>(id.xy), i32(i), vec4<f32>(channels) / 255.0);
    }
}
