struct Vertex {
    @builtin(position) position: vec4f,
    @location(0) color: vec4f,
    @location(1) uv: vec2f,
    @location(2) uv1: vec2f,
    @location(3) specular_fog: vec4f,
}
@vertex fn vs(@location(0) position: vec4f, @location(1) color: vec4f, @location(2) uv: vec2f,
        @location(3) uv1: vec2f, @location(4) specular_fog: vec4f) -> Vertex {
    return Vertex(position, color, uv, uv1, specular_fog);
}
@group(0) @binding(0) var image: texture_2d<f32>;
@group(0) @binding(1) var sample_state: sampler;
@group(1) @binding(0) var image1: texture_2d<f32>;
@group(1) @binding(1) var sample_state1: sampler;
struct Colors { factor: vec4f, fog: vec4f }
@group(2) @binding(0) var<uniform> colors: Colors;
override specular_add:u32=0u;
override alpha_compare: u32 = 7u;
override alpha_reference: u32 = 0u;
override packed_green_bits: u32 = 0u;
override stage0_rgb: u32 = 0u;
override stage0_a: u32 = 0u;
override stage1_rgb: u32 = 0u;
override stage1_a: u32 = 0u;

fn test_alpha(v: u32) -> bool {
    switch alpha_compare {
        case 0u: { return false; }
        case 1u: { return v < alpha_reference; }
        case 2u: { return v == alpha_reference; }
        case 3u: { return v <= alpha_reference; }
        case 4u: { return v > alpha_reference; }
        case 5u: { return v != alpha_reference; }
        case 6u: { return v >= alpha_reference; }
        default: { return true; }
    }
}
struct Operands { diffuse:vec4f, current:vec4f, sampled:vec4f, specular:vec4f }
fn argument(key:u32, operands:Operands)->vec4f {
    var c=operands.current;
    switch key & 15u {
        case 0u: { c=operands.diffuse; }
        case 2u: { c=operands.sampled; }
        case 3u: { c=colors.factor; }
        case 4u: { c=operands.specular; }
        default: {}
    }
    if (key & 16u)!=0u { c=vec4f(1.)-c; }
    if (key & 32u)!=0u { c=vec4f(c.a); }
    return c;
}
fn combine(program:u32, operands:Operands)->vec4f {
    let a=argument(program>>8u,operands);
    let b=argument(program>>16u,operands);
    switch program & 255u {
        case 2u:{return a;} case 3u:{return b;}
        case 4u:{return a*b;} case 5u:{return 2.*a*b;} case 6u:{return 4.*a*b;}
        case 7u:{return a+b;} case 8u:{return a+b-vec4f(0.5);} case 9u:{return 2.*(a+b-vec4f(0.5));}
        case 10u:{return a-b;} case 11u:{return a+(vec4f(1.)-a)*b;}
        case 12u:{return mix(b,a,operands.diffuse.a);} case 13u:{return mix(b,a,operands.sampled.a);}
        case 14u:{return mix(b,a,colors.factor.a);} case 15u:{return a+(1.-operands.sampled.a)*b;}
        case 16u:{return mix(b,a,operands.current.a);}
        case 18u:{return a+b*a.a;} case 19u:{return a*b+vec4f(a.a);}
        case 20u:{return a+(1.-a.a)*b;} case 21u:{return (vec4f(1.)-a)*b+vec4f(a.a);}
        case 24u:{return vec4f(dot(2.*a.rgb-vec3f(1.),2.*b.rgb-vec3f(1.)));}
        default:{return operands.current;}
    }
}
fn stage(rgb:u32, alpha:u32, input:Vertex, current:vec4f, texel:vec4f)->vec4f{
    let ops=Operands(input.color,current,texel,vec4f(input.specular_fog.rgb,0.));
    return clamp(vec4f(combine(rgb,ops).rgb,combine(alpha,ops).a),vec4f(0.),vec4f(1.));
}
@fragment fn fs(input: Vertex) -> @location(0) vec4f {
    var color = input.color;
    if stage0_rgb != 0u {
        color=stage(stage0_rgb,stage0_a,input,color,textureSample(image,sample_state,input.uv));
    }
    if stage1_rgb != 0u {
        color=stage(stage1_rgb,stage1_a,input,color,textureSample(image1,sample_state1,input.uv1));
    }
    if specular_add!=0u {color=vec4f(clamp(color.rgb+input.specular_fog.rgb,vec3f(0.),vec3f(1.)),color.a);}
    color=vec4f(mix(colors.fog.rgb,color.rgb,input.specular_fog.a),color.a);
    if !test_alpha(u32(round(clamp(color.a, 0., 1.) * 255.))) { discard; }
    if packed_green_bits != 0u {
        let levels = vec3f(31., f32((1u << packed_green_bits) - 1u), 31.);
        color = vec4f(round(clamp(color.rgb, vec3f(0.), vec3f(1.)) * levels) / levels, 1.);
    }
    return color;
}
@vertex fn screen(@builtin(vertex_index) id: u32) -> Vertex {
    let uv = vec2f(f32((id << 1u) & 2u), f32(id & 2u));
    return Vertex(vec4f(uv * vec2f(2., -2.) + vec2f(-1., 1.), 0., 1.), vec4f(1.), uv, vec2f(0.),vec4f(0.));
}
@fragment fn present(input: Vertex) -> @location(0) vec4f {
    return textureSample(image, sample_state, input.uv);
}
