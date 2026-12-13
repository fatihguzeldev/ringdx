const DX_SAMPLE_OFFSETS4 = array<vec2i, 4>(
    vec2i(-2, -6), vec2i(6, -2), vec2i(-6, 2), vec2i(2, 6)
);
const DX_SAMPLE_OFFSETS8 = array<vec2i, 8>(
    vec2i(1, -3), vec2i(-1, 3), vec2i(5, 1), vec2i(-3, -5),
    vec2i(-5, 5), vec2i(-7, -1), vec2i(3, 7), vec2i(7, -7)
);

const DX_SAMPLE_OFFSETS16 = array<vec2i, 16>(
    vec2i(1, 1), vec2i(-1, -3), vec2i(-3, 2), vec2i(4, -1),
    vec2i(-5, -2), vec2i(2, 5), vec2i(5, 3), vec2i(3, -5),
    vec2i(-2, 6), vec2i(0, -7), vec2i(-4, -6), vec2i(-6, 4),
    vec2i(-8, 0), vec2i(7, -4), vec2i(6, 7), vec2i(-7, -8)
);

fn dx_sample_position(count: u32, center: bool, index: u32) -> vec4f {
    if center || index >= count {
        return vec4f(0.0);
    }
    if count == 2u { return vec4f(vec2f(select(0.25, -0.25, index == 1u)), 0.0, 0.0); }
    if count == 4u { return vec4f(vec2f(DX_SAMPLE_OFFSETS4[index]) / 16.0, 0.0, 0.0); }
    if count == 8u { return vec4f(vec2f(DX_SAMPLE_OFFSETS8[index]) / 16.0, 0.0, 0.0); }
    if count == 16u { return vec4f(vec2f(DX_SAMPLE_OFFSETS16[index]) / 16.0, 0.0, 0.0); }
    return vec4f(0.0);
}
