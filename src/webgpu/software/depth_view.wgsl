@group(0) @binding(0) var<storage, read> words: array<u32>;
@group(0) @binding(1) var depth_plane: texture_storage_2d_array<r32float, write>;
@group(0) @binding(2) var stencil_plane: texture_storage_2d_array<rgba8uint, write>;
@group(0) @binding(3) var<uniform> shape: vec4<u32>;

fn sample_word(pixel: vec2<u32>, width: u32, sample: u32) -> u32 {
    return (shape.x * (pixel.x + width * pixel.y) + sample) * shape.z;
}

@compute @workgroup_size(8, 8)
fn depth_view(@builtin(global_invocation_id) id: vec3<u32>) {
    let size = textureDimensions(depth_plane);
    if any(id.xy >= size) { return; }
    for (var sample = 0u; sample < shape.x; sample++) {
        let raw = words[sample_word(id.xy, size.x, sample)];
        var depth: f32;
        switch shape.y {
            case 1u: { depth = normalized_color_ratio(raw & 0xffffu, 65535u); }
            case 2u: { depth = normalized_color_ratio(raw & 0xffffffu, 16777215u); }
            default: { depth = bitcast<f32>(raw); }
        }
        textureStore(depth_plane, vec2<i32>(id.xy), i32(sample), vec4<f32>(depth, 0.0, 0.0, 1.0));
    }
}

@compute @workgroup_size(8, 8)
fn stencil_view(@builtin(global_invocation_id) id: vec3<u32>) {
    let size = textureDimensions(stencil_plane);
    if any(id.xy >= size) { return; }
    for (var sample = 0u; sample < shape.x; sample++) {
        let index = sample_word(id.xy, size.x, sample);
        var stencil = words[index] >> 24u;
        if shape.z == 2u { stencil = words[index + 1u] & 255u; }
        textureStore(stencil_plane, vec2<i32>(id.xy), i32(sample), vec4<u32>(0u, stencil, 0u, 1u));
    }
}
