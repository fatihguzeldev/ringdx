struct Vertex {
    @builtin(position) position: vec4f,
    @location(0) color: vec4f,
    @location(1) uv: vec2f,
    @location(2) uv1: vec2f,
    @location(3) specular_fog: vec4f,
    @location(4) coord_z: vec2f,
}
@vertex fn vs(@location(0) position: vec4f, @location(1) color: vec4f, @location(2) uv: vec2f,
        @location(3) uv1: vec2f, @location(4) specular_fog: vec4f) -> Vertex {
    return Vertex(position, color, uv, uv1, specular_fog, vec2f(0.));
}
@vertex fn vs_cube(@location(0) position:vec4f, @location(1) color:vec4f, @location(2) uv:vec2f,
        @location(3) uv1:vec2f, @location(4) specular_fog:vec4f, @location(5) z:vec2f) -> Vertex {
    return Vertex(position,color,uv,uv1,specular_fog,z);
}
// BEGIN STAGE TYPES
alias StageImage0 = texture_2d<f32>;
alias StageImage1 = texture_2d<f32>;
fn coords0(v:Vertex) -> vec2f { return v.uv; }
fn coords1(v:Vertex) -> vec2f { return v.uv1; }
fn sample0(t:StageImage0, uv:vec2f, z:f32, border:vec4f)->vec4f { return sample_flat(t,sample_state,uv,stage0_bias,stage0_border,border); }
fn sample1(t:StageImage1, uv:vec2f, z:f32, border:vec4f)->vec4f { return sample_flat(t,sample_state1,uv,stage1_bias,stage1_border,border); }
@fragment fn filtered_key_mask(input:Vertex)->@location(0) vec2f {
    let keyed=textureLoad(image,vec2i(input.position.xy),0).r<0.5;
    return vec2f(1.,select(0.,-32768.,keyed));
}
// END STAGE TYPES
@group(0) @binding(0) var image: StageImage0;
@group(0) @binding(1) var sample_state: sampler;
@group(0) @binding(2) var coverage: StageImage0;
@group(1) @binding(0) var image1: StageImage1;
@group(1) @binding(1) var sample_state1: sampler;
@group(1) @binding(2) var coverage1: StageImage1;
struct Colors { factor: vec4f, fog: vec4f, border0: vec4f, border1: vec4f, bump_matrix: vec4f, bump_luminance: vec4f }
@group(2) @binding(0) var<uniform> colors: Colors;
override specular_add:u32=0u;
override alpha_compare: u32 = 7u;
override alpha_reference: u32 = 0u;
override packed_green_bits: u32 = 0u;
override stage0_bias: f32 = 0.;
override stage1_bias: f32 = 0.;
override stage0_border:u32 = 0u;
override stage1_border:u32 = 0u;
override stage0_key: u32 = 0u;
override stage1_key: u32 = 0u;
override stage0_rgb: u32 = 0u;
override stage0_a: u32 = 0u;
override stage1_rgb: u32 = 0u;
override stage1_a: u32 = 0u;

// Clamp-to-edge gives the normalized contribution of all in-image taps. The
// outside taps supply the border color, independently at each selected mip.
fn border_level(t:texture_2d<f32>, smp:sampler, uv:vec2f, level:u32, linear:bool, mode:u32, border:vec4f)->vec4f {
    let dims=vec2f(textureDimensions(t,level));
    let p=uv*dims;
    var weight=vec2f(1.);
    var coord=uv;
    if linear {
        weight=clamp(min(p,dims-p)+0.5,vec2f(0.),vec2f(1.));
    } else {
        let cell=floor(p);
        coord=(cell+0.5)/dims;
        weight=select(vec2f(0.),vec2f(1.),(cell>=vec2f(0.)) & (cell<dims));
    }
    let w=select(1.,weight.x,(mode&1u)!=0u)*select(1.,weight.y,(mode&2u)!=0u);
    return mix(border,textureSampleLevel(t,smp,coord,f32(level)),w);
}
fn sample_flat(t:texture_2d<f32>, smp:sampler, uv:vec2f, bias:f32, mode:u32, border:vec4f)->vec4f {
    if mode==0u {return textureSampleBias(t,smp,uv,bias);}
    let dims=vec2f(textureDimensions(t));
    let dx=dpdx(uv)*dims;
    let dy=dpdy(uv)*dims;
    let lod=0.5*log2(max(1e-30,max(dot(dx,dx),dot(dy,dy))))+bias;
    let linear=select((mode&8u)!=0u,(mode&4u)!=0u,lod<=0.);
    let last=textureNumLevels(t)-1u;
    let selected=clamp(lod,0.,f32(last));
    if (mode&16u)==0u {
        return border_level(t,smp,uv,u32(floor(selected+0.5)),linear,mode,border);
    }
    let base=u32(floor(selected));
    let a=border_level(t,smp,uv,base,linear,mode,border);
    let b=border_level(t,smp,uv,min(base+1u,last),linear,mode,border);
    return mix(a,b,fract(selected));
}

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
struct Operands { diffuse:vec4f, current:vec4f, current_argument:vec4f, sampled:vec4f, specular:vec4f }
fn argument(key:u32, operands:Operands)->vec4f {
    var c=operands.current_argument;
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
        case 2u,17u:{return a;} case 3u:{return b;}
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
fn stage(rgb:u32, alpha:u32, input:Vertex, current:vec4f, current_argument:vec4f, texel:vec4f)->vec4f{
    let ops=Operands(input.color,current,current_argument,texel,vec4f(input.specular_fog.rgb,0.));
    return clamp(vec4f(combine(rgb,ops).rgb,combine(alpha,ops).a),vec4f(0.),vec4f(1.));
}
// Point masks have zero red on a match. The filtered view stores negative
// membership in green so even a small contributing key survives interpolation.
fn hard_key(mask:vec4f)->bool {return mask.r<0.5 || mask.g<0.;}
fn shade(input: Vertex) -> vec4f {
    var color = input.color;
    var environment_uv = input.uv1;
    var luminance = 1.;
    if stage0_rgb != 0u {
        let texel = sample0(image,input.uv,input.coord_z.x,colors.border0);
        if stage0_rgb == 22u || stage0_rgb == 23u {
            let delta = texel.rg * colors.bump_luminance.z - vec2f(1.);
            let m = colors.bump_matrix;
            environment_uv += vec2f(dot(delta,m.xz),dot(delta,m.yw));
            if stage0_rgb == 23u {
                luminance = clamp(texel.b * colors.bump_luminance.w * colors.bump_luminance.x + colors.bump_luminance.y,0.,1.);
            }
        } else {
            color=stage(stage0_rgb,stage0_a,input,color,color,texel);
        }
    }
    if stage1_rgb != 0u {
        let sample = sample1(image1,environment_uv,input.coord_z.y,colors.border1);
        let texel = vec4f(sample.rgb * luminance,sample.a);
        let premultiply = vec4<bool>(vec3<bool>((stage0_rgb & 255u) == 17u), (stage0_a & 255u) == 17u);
        let current_argument = select(color,color*texel,premultiply);
        color=stage(stage1_rgb,stage1_a,input,color,current_argument,texel);
    }
    let unkeyed_border=vec4f(1.,0.,0.,1.);
    let killed0 = stage0_key != 0u && hard_key(sample0(coverage,input.uv,input.coord_z.x,unkeyed_border));
    let killed1 = stage1_key != 0u && hard_key(sample1(coverage1,environment_uv,input.coord_z.y,unkeyed_border));
    if killed0 || killed1 {discard;}
    if specular_add!=0u {color=vec4f(clamp(color.rgb+input.specular_fog.rgb,vec3f(0.),vec3f(1.)),color.a);}
    color=vec4f(mix(colors.fog.rgb,color.rgb,input.specular_fog.a),color.a);
    if !test_alpha(u32(round(clamp(color.a, 0., 1.) * 255.))) { discard; }
    return color;
}
fn quantize(color:vec4f)->vec4f {
    let levels=vec3f(31., f32((1u<<packed_green_bits)-1u),31.);
    return vec4f(round(clamp(color.rgb,vec3f(0.),vec3f(1.))*levels)/levels,1.);
}
@fragment fn fs(input:Vertex)->@location(0) vec4f {
    let color=shade(input);
    if packed_green_bits != 0u {return quantize(color);}
    return color;
}
@group(3) @binding(0) var destination:texture_2d<f32>;
override src_blend:u32=2u;
override dst_blend:u32=1u;
fn blend_factor(id:u32,src:vec4f,dst:vec4f)->vec3f {
    switch id {
        case 1u:{return vec3f(0.);}
        case 2u:{return vec3f(1.);}
        case 3u:{return src.rgb;}
        case 4u:{return vec3f(1.)-src.rgb;}
        case 5u:{return vec3f(src.a);}
        case 6u:{return vec3f(1.-src.a);}
        case 7u:{return vec3f(dst.a);}
        case 8u:{return vec3f(1.-dst.a);}
        case 9u:{return dst.rgb;}
        case 10u:{return vec3f(1.)-dst.rgb;}
        default:{return vec3f(min(src.a,1.-dst.a));}
    }
}
@fragment fn fs_packed_blend(input:Vertex)->@location(0) vec4f {
    let src=shade(input);
    let dst=quantize(textureLoad(destination,vec2i(input.position.xy),0));
    return quantize(vec4f(src.rgb*blend_factor(src_blend,src,dst)+dst.rgb*blend_factor(dst_blend,src,dst),1.));
}
@vertex fn screen(@builtin(vertex_index) id: u32) -> Vertex {
    let uv = vec2f(f32((id << 1u) & 2u), f32(id & 2u));
    return Vertex(vec4f(uv * vec2f(2., -2.) + vec2f(-1., 1.), 0., 1.), vec4f(1.), uv, vec2f(0.),vec4f(0.),vec2f(0.));
}
@fragment fn present(input: Vertex) -> @location(0) vec4f {
    return textureSample(image, sample_state, coords0(input));
}

@fragment fn present_linear(input: Vertex) -> @location(0) vec4f {
    let color = textureSample(image, sample_state, coords0(input));
    let linear = abs(color.rgb);
    let encoded = select(1.055 * pow(linear, vec3f(1.0 / 2.4)) - vec3f(0.055),
                          linear * 12.92, linear <= vec3f(0.0031308));
    return vec4f(sign(color.rgb) * encoded, color.a);
}

@fragment fn present_xr(input: Vertex) -> @location(0) vec4f {
    let color = textureSample(image, sample_state, coords0(input));
    // XR codes reserve 384..894 for the ordinary sRGB display range.
    return vec4f((color.rgb * 1023.0 - vec3f(384.0)) / 510.0, color.a);
}
