struct PlaneFormat {
    widths: vec4<u32>,
    shape: vec4<u32>,
}

@group(0) @binding(0) var<storage, read> samples: array<u32>;
@group(0) @binding(1) var planes: texture_storage_2d_array<SAMPLE_FORMAT, write>;
@group(0) @binding(2) var<uniform> params: PlaneFormat;

fn integer_component(bits: u32, width: u32, lane: u32) -> i32 {
    if width == 0u { return i32(lane == 3u); }
    return raster_sign_extend(bits, width);
}

@compute @workgroup_size(8, 8)
fn write_planes(@builtin(global_invocation_id) id: vec3<u32>) {
    let extent = textureDimensions(planes);
    if any(id.xy >= extent) { return; }
    let count = params.shape.z;
    let base = (id.x + id.y * extent.x) * count;
    for (var i = 0u; i < count; i++) {
        let index = (base + i) * params.shape.x;
        var packed: vec4<u32>;
        for (var word = 0u; word < params.shape.x; word++) {
            packed[word] = samples[index + word];
        }
        let bits = raster_unpack_color(packed, params.widths);
        textureStore(planes, vec2<i32>(id.xy), i32(i), SAMPLE_VALUE);
    }
}
