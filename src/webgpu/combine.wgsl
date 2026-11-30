struct CombinerInputs {
    diffuse: vec4f,
    current: vec4f,
    texture_color: vec4f,
    specular: vec4f,
    temporary: vec4f,
    constant_color: vec4f,
    texture_factor: vec4f,
}

fn argument(selector: u32, values: CombinerInputs) -> vec4f {
    var color = values.diffuse;
    switch (selector & 15u) {
        case 1u: { color = values.current; }
        case 2u: { color = values.texture_color; }
        case 3u: { color = values.texture_factor; }
        case 4u: { color = values.specular; }
        case 5u: { color = values.temporary; }
        case 6u: { color = values.constant_color; }
        default: {}
    }
    if ((selector & 16u) != 0u) { color = 1 - color; }
    if ((selector & 32u) != 0u) { color = vec4f(color.a); }
    return color;
}

fn combine(op: u32, selectors: vec3u, values: CombinerInputs) -> vec4f {
    let a = argument(selectors.y, values);
    let b = argument(selectors.z, values);
    switch op {
        case 2u, 17u: { return a; }
        case 3u: { return b; }
        case 4u: { return a * b; }
        case 5u: { return a * b * 2; }
        case 6u: { return a * b * 4; }
        case 7u: { return a + b; }
        case 8u: { return a + b - 0.5; }
        case 9u: { return (a + b - 0.5) * 2; }
        case 10u: { return a - b; }
        case 11u: { return a + b * (1 - a); }
        case 12u: { return mix(b, a, values.diffuse.a); }
        case 13u: { return mix(b, a, values.texture_color.a); }
        case 14u: { return mix(b, a, values.texture_factor.a); }
        case 15u: { return a + b * (1 - values.texture_color.a); }
        case 16u: { return mix(b, a, values.current.a); }
        case 18u: { return a + a.a * b; }
        case 19u: { return a * b + a.a; }
        case 20u: { return a + (1 - a.a) * b; }
        case 21u: { return (1 - a) * b + a.a; }
        case 24u: { return vec4f(dot(a.rgb * 2 - 1, b.rgb * 2 - 1)); }
        case 25u: { return argument(selectors.x, values) + a * b; }
        case 26u: { return mix(b, a, argument(selectors.x, values)); }
        default: { return values.current; }
    }
}
