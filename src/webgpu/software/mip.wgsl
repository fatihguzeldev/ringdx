struct MipParams {
    sampling: vec4u,
    slab: vec4u,
}
@group(0) @binding(0) var first: texture_2d<f32>;
@group(0) @binding(1) var second: texture_2d<f32>;
@group(0) @binding(2) var<uniform> params: MipParams;
@group(0) @binding(3) var<storage, read_write> pixels: array<u32>;

fn decode(word: vec4f) -> vec4f {
    return word;
}

@compute @workgroup_size(8, 8)
fn generate(@builtin(global_invocation_id) id: vec3u) {
    if id.x >= params.sampling.x || id.y >= params.slab.y {
        return;
    }
    let at = vec2f(id.xy + vec2u(0, params.slab.x)) + 0.5;
    var color = filtered(first, at, params.sampling.xy);
    if params.sampling.z != 0u {
        color = mix(color, filtered(second, at, params.sampling.xy), bitcast<f32>(params.sampling.z));
    }
    pixels[id.y * params.sampling.x + id.x] = pack4x8snorm(color);
}
