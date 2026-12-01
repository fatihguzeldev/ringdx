struct Vertex {
    @builtin(position) position: vec4f,
    @location(0) uv: vec2f,
    @location(1) @interpolate(flat) bit: u32,
}
@vertex fn screen(@builtin(vertex_index) i:u32, @builtin(instance_index) bit:u32) -> Vertex {
    let p=vec2f(f32((i<<1u)&2u), f32(i&2u));
    return Vertex(vec4f(p*2.-1.,0.,1.),vec2f(p.x,1.-p.y),bit);
}
@group(0) @binding(0) var plane: texture_2d<u32>;
fn source(v:Vertex)->u32 {
    return textureLoad(plane,vec2i(v.uv*vec2f(textureDimensions(plane))),0).r;
}
@fragment fn depth(v:Vertex)->@builtin(frag_depth) f32 { return bitcast<f32>(source(v)); }
@fragment fn stencil(v:Vertex) {
    if v.bit<8u && (source(v)&(1u<<v.bit))==0u { discard; }
}
