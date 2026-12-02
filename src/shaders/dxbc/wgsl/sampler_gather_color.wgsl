fn dx_gather_tap_NAME(tex: TYPE, tap: vec2<i32>, size: vec2<i32>, layer: i32, mode: vec2<u32>, channel: u32, border: vec4<f32>, comparison: DxSamplerComparison) -> SCALAR {
TAP_BODY
}

fn dx_gather_NAME(tex: TYPE, uv: vec2<f32>, layer: i32, channel: u32, offset: vec2<i32>, state: u32, border: vec4<f32>, comparison: DxSamplerComparison) -> vec4<SCALAR> {
    let size = vec2<i32>(textureDimensions(tex, 0));
    let mode = (vec2<u32>(state) >> vec2<u32>(0u, 3u)) & vec2<u32>(7u);
    let taps = dx_gather_coordinates(uv, size, mode, offset);
    var result: vec4<SCALAR>;
    for (var lane = 0u; lane < 4u; lane += 1u) {
        result[lane] = dx_gather_tap_NAME(tex, taps[lane], size, layer, mode, channel, border, comparison);
    }
    return result;
}
