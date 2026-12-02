@group(0) @binding(0) var<storage, read> samples: array<u32>;
@group(0) @binding(1) var<storage, read_write> output: array<u32>;
@group(0) @binding(2) var<uniform> params: vec4<u32>;

fn unpack_rgba8(word: u32) -> vec4<u32> {
    return (vec4<u32>(word) >> vec4<u32>(0u, 8u, 16u, 24u)) & vec4<u32>(255u);
}

@compute @workgroup_size(8, 8)
fn resolve_samples(@builtin(global_invocation_id) id: vec3<u32>) {
    if any(id.xy >= params.xy) { return; }
    let base = 8u * (id.x + id.y * params.x);
    var color = vec4<f32>(0.0);
    for (var sample = 0u; sample < 8u; sample++) {
        var value = vec4<f32>(unpack_rgba8(samples[base + sample])) / 255.0;
        if params.w != 0u {
            value = vec4<f32>(raster_srgb_decode(value.r), raster_srgb_decode(value.g), raster_srgb_decode(value.b), value.a);
        }
        color += value;
    }
    color *= 0.125;
    let kind = select(RASTER_COLOR_UNORM, RASTER_COLOR_SRGB, params.w != 0u);
    let raw = bitcast<vec4<u32>>(color);
    let r = raster_encode_channel(raw.r, 8u, 0u, kind);
    let g = raster_encode_channel(raw.g, 8u, 1u, kind);
    let b = raster_encode_channel(raw.b, 8u, 2u, kind);
    let a = raster_encode_channel(raw.a, 8u, 3u, kind);
    output[id.x + id.y * params.z] = b | (g << 8u) | (r << 16u) | (a << 24u);
}
