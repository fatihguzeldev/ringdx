struct ClearParams {
    color: vec4f,
    depth: vec4f,
}

@group(0) @binding(0) var<uniform> clear_params: ClearParams;

struct ColorDepth {
    @location(0) color: vec4f,
    @builtin(frag_depth) depth: f32,
}

@fragment fn clear_color() -> @location(0) vec4f {
    return clear_params.color;
}

@fragment fn clear_depth() -> @builtin(frag_depth) f32 {
    return clear_params.depth.x;
}

@fragment fn clear_both() -> ColorDepth {
    return ColorDepth(clear_params.color, clear_params.depth.x);
}

@fragment fn clear_stencil() -> @builtin(frag_depth) f32 {
    return clear_params.depth.x;
}
