override dx_depth_bias: f32 = 0.0;
override dx_slope_bias: f32 = 0.0;

fn dx_bias_position(position: vec4<f32>) -> vec4<f32> {
    let z = position.z;
    let slope = max(abs(dpdx(z)), abs(dpdy(z)));
    let bias = dx_depth_bias + dx_slope_bias * slope;
    return vec4<f32>(position.xy, z + bias, position.w);
}

fn dx_depth24(value: f32) -> f32 {
    return dx_depth24_normalized(dx_depth24_code(value));
}
