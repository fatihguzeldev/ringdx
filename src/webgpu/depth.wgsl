struct Vertex {
    @builtin(position) position: vec4f,
    @location(0) uv: vec2f,
    @location(1) @interpolate(flat) reference: u32,
}

@vertex fn fullscreen(@builtin(vertex_index) id: u32, @builtin(instance_index) reference: u32) -> Vertex {
    let uv = vec2f(f32((id << 1u) & 2u), f32(id & 2u));
    return Vertex(vec4f(uv * vec2f(2, -2) + vec2f(-1, 1), 0, 1), uv, reference);
}

@group(0) @binding(0) var plane: texture_2d<u32>;
@group(0) @binding(1) var depth: texture_depth_2d;
@group(0) @binding(2) var stencil: texture_2d<u32>;

@fragment fn write_depth(input: Vertex) -> @builtin(frag_depth) f32 {
    return bitcast<f32>(textureLoad(plane, vec2i(input.uv * vec2f(textureDimensions(plane))), 0).r);
}

@fragment fn write_stencil(input: Vertex) {
    if textureLoad(plane, vec2i(input.uv * vec2f(textureDimensions(plane))), 0).r != input.reference {
        discard;
    }
}

fn pack(word: u32) -> vec4f {
    return vec4f((vec4u(word) >> vec4u(0, 8, 16, 24)) & vec4u(255)) / 255.0;
}

@fragment fn read16(input: Vertex) -> @location(0) vec4f {
    return pack(u32(round(textureLoad(depth, vec2i(input.position.xy), 0) * 65535.0)));
}

@fragment fn read24(input: Vertex) -> @location(0) vec4f {
    let xy = vec2i(input.position.xy);
    let z = u32(round(textureLoad(depth, xy, 0) * 16777215.0));
    return pack((z << 8u) | textureLoad(stencil, xy, 0).r);
}

@fragment fn read32(input: Vertex) -> @location(0) vec4f {
    return pack(bitcast<u32>(textureLoad(depth, vec2i(input.position.xy), 0)));
}
