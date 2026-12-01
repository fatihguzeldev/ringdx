struct LightParams {
    position:vec4f, direction:vec4f, diffuse:vec4f, ambient:vec4f,
    specular:vec4f, attenuation:vec4f, cone:vec4f,
}
struct FixedState {
    wvp:mat4x4f, world_view:mat4x4f, normal_view:mat4x4f,
    texture_matrices:array<mat4x4f,8>, clip_planes:array<vec4f,6>, lights:array<LightParams,8>,
    material_diffuse:vec4f, material_ambient:vec4f, material_specular:vec4f, material_emissive:vec4f,
    scene_ambient:vec4f, factor:vec4f, fog_color:vec4f, fog_params:vec4f,
    modes:vec4u, sources:vec4u, raster:vec4u, mono:vec4u,
    stage_constants:array<vec4f,8>, bump_matrix:array<vec4f,8>, bump_luminance:array<vec4f,8>, depth_bias:vec4f, world:mat4x4f, clip_axes:array<vec4f,2>, point_scale:vec4f,
    view:mat4x4f, projection:mat4x4f, vertex_blend:vec4u,
}
@group(0) @binding(4) var<uniform> ff:FixedState;
fn unit_or_zero(v:vec3f)->vec3f {
    let d=length(v);
    return v/select(1.,d,d>0.);
}
fn channel(source:u32, material:vec4f, d:vec4f, s:vec4f)->vec4f {
    return select(select(material,d,source==1u),s,source==2u);
}
struct LitColor {diff:vec4f, spec:vec4f}
fn light_at(eye:vec3f, raw_normal:vec3f,diff:vec4f,spec:vec4f)->LitColor {
    if (ff.modes.y&1u)==0u {return LitColor(diff,spec);}
    let n=select(raw_normal,unit_or_zero(raw_normal),(ff.modes.y&4u)!=0u);
    let look=select(vec3f(0,0,-1),unit_or_zero(-eye),(ff.modes.y&8u)!=0u);
    let md=channel(ff.sources.x,ff.material_diffuse,diff,spec);
    let ma=channel(ff.sources.y,ff.material_ambient,diff,spec);
    let ms=channel(ff.sources.z,ff.material_specular,diff,spec);
    let me=channel(ff.sources.w,ff.material_emissive,diff,spec);
    var d=me.rgb+ma.rgb*ff.scene_ambient.rgb;
    var s=vec3f(0);
    for(var i=0u;i<min(ff.modes.x,8u);i++){
        let l=ff.lights[i];
        var dir=unit_or_zero(-l.direction.xyz);
        var scale=1.;
        if l.position.w!=3. {
            let offset=l.position.xyz-eye;
            let range=length(offset);
            if range>l.direction.w {continue;}
            dir=unit_or_zero(offset);
            scale=1./max(dot(l.attenuation.xyz,vec3f(1.,range,range*range)),1e-30);
            if l.position.w==2. {
                let rho=dot(-dir,unit_or_zero(l.direction.xyz));
                let cone=clamp((rho-l.cone.y)/max(l.cone.x-l.cone.y,1e-30),0.,1.);
                scale*=select(0.,pow(cone,l.cone.z),rho>=l.cone.y);
            }
        }
        let inc=max(dot(n,dir),0.);
        d+=scale*(ma.rgb*l.ambient.rgb+md.rgb*l.diffuse.rgb*inc);
        if inc>0. && (ff.modes.y&2u)!=0u {
            let h=unit_or_zero(dir+look);
            s+=scale*ms.rgb*l.specular.rgb*pow(max(0.,dot(n,h)),ff.fog_params.w);
        }
    }
    return LitColor(clamp(vec4f(d,md.a),vec4f(0),vec4f(1)),clamp(vec4f(s,0.),vec4f(0),vec4f(1)));
}
fn visibility(mode:u32,z:f32)->f32{
    var f=1.;
    switch mode {
        case 1u: {f=exp(-ff.fog_params.z*z);}
        case 2u: {let dz=ff.fog_params.z*z;f=exp(-dz*dz);}
        case 3u: {f=(ff.fog_params.y-z)/(ff.fog_params.y-ff.fog_params.x);}
        default:{}
    }
    return clamp(f,0.,1.);
}
struct StageColors {diffuse:vec4f,current:vec4f,texel:vec4f,spec:vec4f,tmp:vec4f,constant:vec4f}
fn operand(bits:u32, v:StageColors)->vec4f{
    var c=v.current;
    switch bits & 15u {
        case 0u:{c=v.diffuse;} case 2u:{c=v.texel;} case 3u:{c=ff.factor;}
        case 4u:{c=v.spec;} case 5u:{c=v.tmp;} case 6u:{c=v.constant;} default:{}
    }
    if (bits&16u)!=0u{c=vec4f(1)-c;}
    if (bits&32u)!=0u{c=vec4f(c.w);}
    return c;
}
fn texture_op(bits:u32,v:StageColors)->vec4f{
    let a=operand(bits>>8u,v);let b=operand(bits>>16u,v);let c=operand(bits>>24u,v);
    switch bits&255u {
        case 2u,17u: {return a;} case 3u:{return b;}
        case 4u:{return a*b;} case 5u:{return 2.*a*b;} case 6u:{return 4.*a*b;}
        case 7u:{return a+b;} case 8u:{return a+b-.5;} case 9u:{return 2.*(a+b-.5);}
        case 10u:{return a-b;} case 11u:{return a+b-a*b;}
        case 12u:{return mix(b,a,v.diffuse.a);} case 13u:{return mix(b,a,v.texel.a);}
        case 14u:{return mix(b,a,ff.factor.a);} case 15u:{return a+b*(1.-v.texel.a);}
        case 16u:{return mix(b,a,v.current.a);} case 18u:{return a+a.a*b;}
        case 19u:{return a*b+a.a;} case 20u:{return a+(1.-a.a)*b;}
        case 21u:{return (1.-a)*b+a.a;} case 24u:{return vec4f(dot(2.*a.xyz-1.,2.*b.xyz-1.));}
        case 25u:{return c+a*b;} case 26u:{return mix(b,a,c);}
        default:{return v.current;}
    }
}
fn fails_alpha(alpha:f32)->bool{
    let ref_alpha=ff.raster.z;
    let a=u32(round(clamp(alpha,0.,1.)*255.));
    switch ff.raster.y {
        case 1u: {return true;} case 2u:{return a>=ref_alpha;} case 3u:{return a!=ref_alpha;}
        case 4u:{return a>ref_alpha;} case 5u:{return a<=ref_alpha;} case 6u:{return a==ref_alpha;}
        case 7u:{return a<ref_alpha;} default:{return false;}
    }
}

fn filter_mono(raw:vec4f, tex:texture_2d<f32>, uv:vec2f, slot:u32) -> vec4f {
    if (ff.mono.x & (1u << slot)) == 0u { return raw; }
    let kernel=vec2i(ff.mono.yz);
    let dim=vec2i(textureDimensions(tex,0));
    let start=vec2i(floor(uv*vec2f(dim)))-kernel/2;
    var sum=0.;
    for(var y=0;y<kernel.y;y++){
        for(var x=0;x<kernel.x;x++){
            let p=start+vec2i(x,y);
            if all(p>=vec2i(0)) && all(p<dim) {sum+=textureLoad(tex,p,0).r;}
        }
    }
    return vec4f(sum/f32(kernel.x*kernel.y));
}
