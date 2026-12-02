fn dx_gather_range(uv: f32, mode: u32) -> f32 {
    if mode == 1u || mode == 2u { return dx_reduce_coordinate(uv, mode); }
    return clamp(uv, -34.0, 34.0);
}

fn dx_gather_coordinates(uv: vec2<f32>, size: vec2<i32>, mode: vec2<u32>, offset: vec2<i32>) -> array<vec2<i32>, 4> {
    let reduced = vec2<f32>(dx_gather_range(uv.x, mode.x), dx_gather_range(uv.y, mode.y));
    let position = round((reduced * vec2<f32>(size) + vec2<f32>(offset) - vec2<f32>(0.5)) * 256.0) / 256.0;
    let base = vec2<i32>(floor(position));
    return array<vec2<i32>, 4>(base + vec2<i32>(0, 1), base + vec2<i32>(1, 1), base + vec2<i32>(1, 0), base);
}
