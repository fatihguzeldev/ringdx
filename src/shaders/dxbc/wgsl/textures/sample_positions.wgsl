const DX_SAMPLE_OFFSETS4 = array<vec2i, 4>(
    vec2i(-2, -6), vec2i(6, -2), vec2i(-6, 2), vec2i(2, 6)
);
const DX_SAMPLE_OFFSETS8 = array<vec2i, 8>(
    vec2i(1, -3), vec2i(-1, 3), vec2i(5, 1), vec2i(-3, -5),
    vec2i(-5, 5), vec2i(-7, -1), vec2i(3, 7), vec2i(7, -7)
);

fn dx_sample_position(count: u32, center: bool, index: u32) -> vec4f {
    if center || index >= count {
        return vec4f(0.0);
    }
    if count == 4u { return vec4f(vec2f(DX_SAMPLE_OFFSETS4[index]) / 16.0, 0.0, 0.0); }
    if count == 8u { return vec4f(vec2f(DX_SAMPLE_OFFSETS8[index]) / 16.0, 0.0, 0.0); }
    return vec4f(0.0);
}
