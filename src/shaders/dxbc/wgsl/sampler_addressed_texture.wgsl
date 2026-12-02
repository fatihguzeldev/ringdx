fn dx_tap_NAME(tex: TYPE, raw: vec3<i32>, size: vec3<i32>, modes: vec3<u32>, layer: i32, lod: i32, border: vec4<f32>, comparison: DxSamplerComparison) -> vec4<f32> {
    let outside = any(vec3<bool>(
        modes.x == 4u && (raw.x < 0 || raw.x >= size.x),
        modes.y == 4u && (raw.y < 0 || raw.y >= size.y),
        modes.z == 4u && (raw.z < 0 || raw.z >= size.z),
    ));
    if outside { return dx_compare_sample(border, comparison); }
    let tap = vec3<i32>(
        dx_address_component(raw.x, size.x, modes.x),
        dx_address_component(raw.y, size.y, modes.y),
        dx_address_component(raw.z, size.z, modes.z),
    );
    return dx_compare_sample(textureLoad(tex, tapCOORDS, lod), comparison);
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
    if !linear { return dx_tap_NAME(tex, base, size, modes, layer, lod, border, comparison); }
    let weight = fract(position);
    var result = vec4<f32>(0.0);
    for (var i = 0u; i < TAPS; i += 1u) {
        let corner = (vec3<u32>(i) >> vec3<u32>(0u, 1u, 2u)) & vec3<u32>(1u);
        let factor = mix(vec3<f32>(1.0) - weight, weight, vec3<f32>(corner));
        result += dx_tap_NAME(tex, base + vec3<i32>(corner), size, modes, layer, lod, border, comparison) * WEIGHT;
    }
    return result;
}

fn dx_addressed_level_NAME(tex: TYPE, uv: vec3<f32>, layer: i32, lod: f32, offset: vec3<i32>, state: vec4<u32>, border: vec4<f32>, comparison: DxSamplerComparison) -> vec4<f32> {
    let clamped = dx_sampler_lod(lod, state);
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
    return mix(color, dx_mip_NAME(tex, uv, layer, hi, offset, state_bits, linear, border, comparison), fract(mip));
}

fn dx_addressed_grad_NAME(tex: TYPE, uv: vec3<f32>, layer: i32, dx: vec3<f32>, dy: vec3<f32>, bias: f32, offset: vec3<i32>, state: vec4<u32>, border: vec4<f32>, comparison: DxSamplerComparison) -> vec4<f32> {
    let lod = 0;
    let dimensions = DIMENSIONS_F32;
    let footprint = dx_sample_footprint(dx * dimensions, dy * dimensions, ANISOTROPY);
    let sample_lod = footprint.lod + bias;
    if footprint.taps <= 1u {
        return dx_addressed_level_NAME(tex, uv, layer, sample_lod, offset, state, border, comparison);
    }

    let axis = footprint.axis / dimensions;
    var color = vec4<f32>(0.0);
    for (var i = 0u; i < footprint.taps; i += 1u) {
        let relative = (f32(i) + 0.5) / f32(footprint.taps) - 0.5;
        color += dx_addressed_level_NAME(tex, uv + relative * axis, layer, sample_lod, offset, state, border, comparison);
    }
    return color / f32(footprint.taps);
}
