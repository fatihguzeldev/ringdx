// Select in the original component domain, before the instruction's swizzle.
// Raw bits preserve NaN payloads and the sign bit of integer texture loads.
fn dx_texture_component(value: vec4<u32>, channel: u32, one: u32) -> u32 {
    if channel < 4u { return value[channel]; }
    return select(0u, one, channel == 5u);
}

fn dx_texture_components(value: vec4<u32>, mapping: u32, one: u32) -> vec4<u32> {
    if mapping == 0x1688u { return value; }
    return vec4<u32>(
        dx_texture_component(value, mapping & 7u, one),
        dx_texture_component(value, (mapping >> 3u) & 7u, one),
        dx_texture_component(value, (mapping >> 6u) & 7u, one),
        dx_texture_component(value, (mapping >> 9u) & 7u, one));
}
