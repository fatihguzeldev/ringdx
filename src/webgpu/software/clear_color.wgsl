struct ColorClear {
    value: vec4<u32>,
    widths: vec4<u32>,
    shape: vec4<u32>,
    region: vec4<u32>,
    extent: vec4<u32>,
}

@group(0) @binding(0) var<storage, read_write> samples: array<u32>;
@group(0) @binding(1) var<uniform> params: ColorClear;
var<workgroup> color_words: vec4<u32>;

@compute @workgroup_size(64)
fn clear_colors(@builtin(global_invocation_id) id: vec3<u32>, @builtin(local_invocation_index) lane: u32) {
    if lane == 0u {
        let channels = raster_encode_color(params.value, params.widths, params.shape.z);
        color_words = raster_pack_color(channels, params.widths);
    }
    workgroupBarrier();
    let linear = id.x + id.y * params.shape.y;
    if linear >= params.extent.x { return; }
    let pixel = linear / params.region.x;
    let destination = params.region.z + pixel / params.region.y * params.region.w + pixel % params.region.y;
    let index = destination * params.region.x + linear % params.region.x;
    if index < arrayLength(&samples) { samples[index] = color_words[index % params.shape.x]; }
}
