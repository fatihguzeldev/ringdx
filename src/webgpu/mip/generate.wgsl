@group(0) @binding(0) var first: texture_2d<SCALAR>;
@group(0) @binding(1) var second: texture_2d<SCALAR>;
@group(0) @binding(2) var<uniform> params: vec4u;

@vertex fn screen(@builtin(vertex_index) index: u32) -> @builtin(position) vec4f {
    let uv = vec2f(f32((index << 1u) & 2u), f32(index & 2u));
    return vec4f(2.0 * uv - 1.0, 0.0, 1.0);
}

fn decode(word: vec4<SCALAR>) -> vec4f {
    DECODE
}

@fragment fn generate(@builtin(position) position: vec4f) -> @location(0) vec4<SCALAR> {
    var color = filtered(first, position.xy, params.xy);
    if params.z != 0u {
        color = mix(color, filtered(second, position.xy, params.xy), bitcast<f32>(params.z));
    }
    ENCODE
}
