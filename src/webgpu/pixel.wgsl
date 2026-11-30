const a1: u32 = 9u;
const indexed8: u32 = 0u;
const rgb555: u32 = 1u;
const rgb565: u32 = 2u;
const bgr24: u32 = 3u;
const xrgb8888: u32 = 4u;
const argb8888: u32 = 5u;
const rgba8888: u32 = 6u;
const argb1555: u32 = 7u;
const argb4444: u32 = 8u;

fn fields(value: u32, shifts: vec4u, masks: vec4u) -> vec4f {
    return vec4f((vec4u(value) >> shifts) & masks) / vec4f(masks);
}

fn pack(color: vec4f, shifts: vec4u, masks: vec4u) -> u32 {
    let bits = vec4u(round(clamp(color, vec4f(0), vec4f(1)) * vec4f(masks))) << shifts;
    return bits.x | bits.y | bits.z | bits.w;
}

fn raw_to_color(value: u32, format: u32) -> vec4f {
    switch format {
        case a1: { return vec4f(f32(value & 1u)); }
        case indexed8: { return vec4f(f32(value & 255u) / 255, 0, 0, 1); }
        case rgb555, argb1555: { return fields(value, vec4u(10, 5, 0, 15), vec4u(31, 31, 31, 1)); }
        case rgb565: { return vec4f(fields(value, vec4u(11, 5, 0, 0), vec4u(31, 63, 31, 1)).rgb, 1); }
        case bgr24: { return vec4f(fields(value, vec4u(16, 8, 0, 24), vec4u(255)).rgb, 1); }
        case argb4444: { return fields(value, vec4u(8, 4, 0, 12), vec4u(15)); }
        case rgba8888: { return fields(value, vec4u(0, 8, 16, 24), vec4u(255)); }
        default: { return fields(value, vec4u(16, 8, 0, 24), vec4u(255)); }
    }
}

fn color_to_raw(color: vec4f, format: u32) -> u32 {
    switch format {
        case a1: { return u32(color.a >= 0.5); }
        case indexed8: { return u32(round(clamp(color.x, 0, 1) * 255)); }
        case rgb555, argb1555: { return pack(color, vec4u(10, 5, 0, 15), vec4u(31, 31, 31, 1)); }
        case rgb565: { return pack(color, vec4u(11, 5, 0, 0), vec4u(31, 63, 31, 0)); }
        case bgr24: { return pack(color, vec4u(16, 8, 0, 24), vec4u(255, 255, 255, 0)); }
        case argb4444: { return pack(color, vec4u(8, 4, 0, 12), vec4u(15)); }
        case rgba8888: { return pack(color, vec4u(0, 8, 16, 24), vec4u(255)); }
        default: { return pack(color, vec4u(16, 8, 0, 24), vec4u(255)); }
    }
}

fn fixed_alpha(color: vec4f, format: u32) -> vec4f {
    if (format == xrgb8888 || format == rgb555 || format == rgb565 || format == bgr24) {
        return vec4f(color.rgb, 1);
    }
    return color;
}

struct FullscreenVertex {
    @builtin(position) position: vec4f,
    @location(0) uv: vec2f,
}

@vertex fn fullscreen(@builtin(vertex_index) vertex: u32) -> FullscreenVertex {
    let uv = vec2f(f32((vertex << 1u) & 2u), f32(vertex & 2u));
    return FullscreenVertex(vec4f(uv.x * 2 - 1, 1 - uv.y * 2, 0, 1), uv);
}
