READ_DEPTH_VIEW_SOURCE
@group(0) @binding(1) var depth_plane: texture_storage_2d_array<r32float, write>;
@group(0) @binding(2) var stencil_plane: texture_storage_2d_array<rgba8uint, write>;
struct DepthShape {
    samples: vec4<u32>,
    block: vec4<u32>,
}

@group(0) @binding(3) var<uniform> shape: DepthShape;

@compute @workgroup_size(8, 8)
fn depth_view(@builtin(global_invocation_id) id: vec3<u32>) {
    let size = textureDimensions(depth_plane);
    if id.x >= size.x || id.y >= shape.block.x { return; }
    let output_pixel = vec2<i32>(i32(id.x), i32(id.y + shape.samples.w));
    for (var sample = 0u; sample < shape.samples.x; sample++) {
        let raw = source_depth(id.xy, size.x, sample);
        var depth: f32;
        switch shape.samples.y {
            case 1u: { depth = normalized_color_ratio(raw & 0xffffu, 65535u); }
            case 2u: { depth = normalized_color_ratio(raw & 0xffffffu, 16777215u); }
            default: { depth = bitcast<f32>(raw); }
        }
        textureStore(depth_plane, output_pixel, i32(sample), vec4<f32>(depth, 0.0, 0.0, 1.0));
    }
}

@compute @workgroup_size(8, 8)
fn stencil_view(@builtin(global_invocation_id) id: vec3<u32>) {
    let size = textureDimensions(stencil_plane);
    if id.x >= size.x || id.y >= shape.block.x { return; }
    let output_pixel = vec2<i32>(i32(id.x), i32(id.y + shape.samples.w));
    for (var sample = 0u; sample < shape.samples.x; sample++) {
        let stencil = source_stencil(id.xy, size.x, sample);
        textureStore(stencil_plane, output_pixel, i32(sample), vec4<u32>(0u, stencil, 0u, 1u));
    }
}
