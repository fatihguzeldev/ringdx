fn dx_tap_NAME(tex: TYPE, raw: vec3<i32>, size: vec3<i32>, modes: vec3<u32>, layer: i32, lod: i32, border: vec4<f32>, comparison: DxSamplerComparison, reduction: u32) -> vec4<f32> {
TAP_BODY
}

fn dx_mip_NAME(tex: TYPE, uv: vec3<f32>, layer: i32, lod: i32, offset: vec3<i32>, state: u32, linear: bool, border: vec4<f32>, comparison: DxSamplerComparison) -> vec4<f32> {
    let size = DIMENSIONS_I32;
    let modes = (vec3<u32>(state) >> vec3<u32>(0u, 3u, 6u)) & CHANNEL_MASK;
    let reduced = vec3<f32>(
        dx_reduce_coordinate(uv.x, modes.x),
        dx_reduce_coordinate(uv.y, modes.y),
        dx_reduce_coordinate(uv.z, modes.z),
    );
    let texel = reduced * vec3<f32>(size) + vec3<f32>(offset);
    let position = round((texel - select(0.0, 0.5, linear)) * 256.0) / 256.0;
    let base = vec3<i32>(floor(position));
    let reduction = dx_reduction_mode(state);
    if !linear { return dx_tap_NAME(tex, POINT_TAP, size, modes, layer, lod, border, comparison, reduction); }
    let weight = fract(position);
    var result = vec4<f32>(0.0);
    var have_reduced = false;
    for (var i = 0u; i < TAPS; i += 1u) {
        let corner = (vec3<u32>(i) >> vec3<u32>(0u, 1u, 2u)) & vec3<u32>(1u);
        let factor = mix(vec3<f32>(1.0) - weight, weight, vec3<f32>(corner));
        let contribution = WEIGHT;
        if (reduction != 0u || dx_track_access) && contribution == 0.0 { continue; }
        let tap = dx_tap_NAME(tex, base + vec3<i32>(corner), size, modes, layer, lod, border, comparison, reduction);
        if reduction == 0u {
            result += tap * contribution;
        } else {
            result = select(tap, dx_reduce_pair(result, tap, reduction), have_reduced);
            have_reduced = true;
        }
    }
    return result;
}

fn dx_addressed_level_NAME(tex: TYPE, uv: vec3<f32>, layer: i32, lod: f32, minimum: f32, offset: vec3<i32>, state: vec4<u32>, border: vec4<f32>, comparison: DxSamplerComparison) -> vec4<f32> {
    let clamped = max(dx_sampler_lod(lod, state), minimum);
    let state_bits = state.y;
    let linear = (state_bits & select(512u, 1024u, clamped <= 0.0)) != 0u;
    let last = i32(textureNumLevels(tex)) - 1;
    let mip = round(clamp(clamped, 0.0, f32(last)) * 256.0) / 256.0;
    if (state_bits & 2048u) == 0u {
        return dx_mip_NAME(tex, uv, layer, i32(floor(mip + 0.5)), offset, state_bits, linear, border, comparison);
    }
    let lo = i32(floor(mip));
    let hi = min(lo + 1, last);
    let color = dx_mip_NAME(tex, uv, layer, lo, offset, state_bits, linear, border, comparison);
    if lo == hi || mip == f32(lo) { return color; }
    let next_color = dx_mip_NAME(tex, uv, layer, hi, offset, state_bits, linear, border, comparison);
    let reduction = dx_reduction_mode(state_bits);
    if reduction != 0u { return dx_reduce_pair(color, next_color, reduction); }
    return mix(color, next_color, fract(mip));
}

fn dx_addressed_grad_NAME(tex: TYPE, uv: vec3<f32>, layer: i32, dx: vec3<f32>, dy: vec3<f32>, bias: f32, minimum: f32, offset: vec3<i32>, state: vec4<u32>, border: vec4<f32>, comparison: DxSamplerComparison) -> vec4<f32> {
    let lod = 0;
    let dimensions = DIMENSIONS_F32;
    let footprint = dx_sample_footprint(dx * dimensions, dy * dimensions, ANISOTROPY);
    let sample_lod = footprint.lod + bias;
    if footprint.taps <= 1u {
        return dx_addressed_level_NAME(tex, uv, layer, sample_lod, minimum, offset, state, border, comparison);
    }

    let axis = footprint.axis / dimensions;
    var color = vec4<f32>(0.0);
    let reduction = dx_reduction_mode(state.y);
    for (var i = 0u; i < footprint.taps; i += 1u) {
        let relative = (f32(i) + 0.5) / f32(footprint.taps) - 0.5;
        let tap = dx_addressed_level_NAME(tex, uv + relative * axis, layer, sample_lod, minimum, offset, state, border, comparison);
        if reduction == 0u {
            color += tap;
        } else {
            color = select(tap, dx_reduce_pair(color, tap, reduction), i != 0u);
        }
    }
    if reduction != 0u { return color; }
    return color / f32(footprint.taps);
}
