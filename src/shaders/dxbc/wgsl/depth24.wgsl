override dx_depth_bias: f32 = 0.0;
override dx_slope_bias: f32 = 0.0;
override dx_depth_bias_clamp: f32 = 0.0;
override dx_viewport_near: f32 = 0.0;
override dx_viewport_far: f32 = 1.0;

fn dx_depth_range(depth: f32) -> f32 {
    let nan = (bitcast<u32>(depth) & 0x7fffffffu) > 0x7f800000u;
    return clamp(select(depth, dx_viewport_near, nan), dx_viewport_near, dx_viewport_far);
}

fn dx_bias_position(position: vec4<f32>) -> vec4<f32> {
    let z = position.z;
    let slope = max(abs(dpdx(z)), abs(dpdy(z)));
    var bias = dx_depth_bias + dx_slope_bias * slope;
    if dx_depth_bias_clamp > 0.0 { bias = min(dx_depth_bias_clamp, bias); }
    if dx_depth_bias_clamp < 0.0 { bias = max(dx_depth_bias_clamp, bias); }
    return vec4<f32>(position.xy, z + bias, position.w);
}

fn dx_depth24(value: f32) -> f32 {
    return dx_depth24_normalized(dx_depth24_code(value));
}
