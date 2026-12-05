fn dx_address_component(tap: i32, count: i32, mode: u32) -> i32 {
    switch mode {
        case 1u: { return ((tap % count) + count) % count; }
        case 2u: {
            let reflected = select(tap, -tap - 1, tap < 0);
            let tile = reflected / count;
            let index = reflected % count;
            return select(index, count - 1 - index, (tile & 1) != 0);
        }
        case 5u: { return min(select(tap, -tap - 1, tap < 0), count - 1); }
        default: { return clamp(tap, 0, count - 1); }
    }
}

fn dx_reduce_coordinate(uv: f32, mode: u32) -> f32 {
    switch mode {
        case 1u: { return fract(uv); }
        case 2u: { return 2.0 * (uv * 0.5 - trunc(uv * 0.5)); }
        default: { return clamp(uv, -10.0, 10.0); }
    }
}

fn dx_sampler_lod(lod: f32, state: vec4<u32>) -> f32 {
    return max(bitcast<f32>(state.z), min(bitcast<f32>(state.w), lod));
}

struct DxSampleFootprint {
    lod: f32,
    taps: u32,
    axis: vec3<f32>,
}

fn dx_sample_footprint(dx: vec3<f32>, dy: vec3<f32>, maximum: u32) -> DxSampleFootprint {
    let xx = dot(dx, dx);
    let yy = dot(dy, dy);
    let xy = dot(dx, dy);
    let delta = sqrt(max((xx - yy) * (xx - yy) + 4.0 * xy * xy, 0.0));
    let major_squared = (xx + yy + delta) * 0.5;
    let major = sqrt(major_squared);
    if maximum <= 1u || !(major > 0.0) {
        return DxSampleFootprint(log2(major), 1u, vec3<f32>(0.0));
    }

    // Use the long axis of the footprint, with a shorter-axis width bounded by
    // MaxAnisotropy. Each tap addresses its own texels after mip and offset selection.
    let minor = length(cross(dx, dy)) / major;
    let width = max(minor, major / f32(maximum));
    let lod = log2(width);
    let taps = clamp(u32(ceil(major / max(width, 1.0))), 1u, maximum);
    var eigen = select(vec2<f32>(xy, major_squared - xx), vec2<f32>(major_squared - yy, xy), xx >= yy);
    if all(eigen == vec2<f32>(0.0)) {
        eigen = select(vec2<f32>(0.0, 1.0), vec2<f32>(1.0, 0.0), xx >= yy);
    }
    let direction = normalize(eigen);
    return DxSampleFootprint(lod, taps, dx * direction.x + dy * direction.y);
}
fn dx_reduction_mode(state: u32) -> u32 {
    return (state >> 17u) & 3u;
}

fn dx_reduce_pair(a: vec4<f32>, b: vec4<f32>, mode: u32) -> vec4<f32> {
    if mode == 1u { return min(a, b); }
    return max(a, b);
}
