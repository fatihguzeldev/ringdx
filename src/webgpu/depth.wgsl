@vertex fn screen(@builtin(vertex_index) i:u32)->@builtin(position) vec4f {
    let xy=vec2f(f32((i<<1u)&2u), f32(i&2u));
    return vec4f(xy*2.0-1.0,0.0,1.0);
}
@group(0) @binding(0) var packed:texture_2d<u32>;
@fragment fn unpack(@builtin(position) p:vec4f)->@builtin(frag_depth) f32 {
    return f32(textureLoad(packed,vec2i(p.xy),0).x >> 8u) / 16777215.0;
}
@group(0) @binding(1) var depth:texture_depth_2d;
@group(0) @binding(2) var stencil:texture_2d<u32>;
@fragment fn pack(@builtin(position) p:vec4f)->@location(0) u32 {
    let xy=vec2i(p.xy);
    let z=u32(round(textureLoad(depth,xy,0)*16777215.0));
    return (z<<8u) | textureLoad(stencil,xy,0).x;
}
@fragment fn copy_depth(@builtin(position) p:vec4f)->@builtin(frag_depth) f32 {
    return textureLoad(depth,vec2i(p.xy),0);
}
