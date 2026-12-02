struct RasterClear {
    value: vec4<u32>,
    mask: vec4<u32>,
    shape: vec4<u32>,
}

@group(0) @binding(0) var<storage, read_write> samples: array<u32>;
@group(0) @binding(1) var<uniform> params: RasterClear;

@compute @workgroup_size(64)
fn clear_samples(@builtin(global_invocation_id) id: vec3<u32>) {
    let index = id.x + id.y * params.shape.y;
    if index < arrayLength(&samples) {
        let word = index % params.shape.x;
        samples[index] = (samples[index] & ~params.mask[word]) | params.value[word];
    }
}
