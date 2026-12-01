struct LayerParams {
    source:vec4u,
    destination:vec4u,
    keys:vec4u,
    formats:vec4u,
    colors:array<vec4i,3>,
}
@group(0) @binding(0) var layer:texture_2d<f32>;
@group(0) @binding(1) var primary:texture_2d<f32>;
@group(0) @binding(2) var indices:texture_2d<u32>;
@group(0) @binding(3) var primary_indices:texture_2d<u32>;
@group(0) @binding(4) var ramp:texture_2d<u32>;
@group(0) @binding(5) var<uniform> params:LayerParams;

@vertex fn screen(@builtin(vertex_index) id:u32)->@builtin(position) vec4f {
    let uv=vec2f(f32((id<<1u)&2u),f32(id&2u));
    return vec4f(2.*uv-1.,0.,1.);
}
fn native(c:vec4u, f:u32, index:u32)->u32 {
    if f==1u {return index;}
    if f==2u || f==3u {
        let green=select(31u,63u,f==3u);
        let q=(c.rgb*vec3u(31u,green,31u)+vec3u(127u))/255u;
        return (q.r<<select(10u,11u,f==3u))|(q.g<<5u)|q.b;
    }
    let rgb=(c.r<<16u)|(c.g<<8u)|c.b;
    return select(rgb,(c.a<<24u)|rgb,f==5u);
}
fn source_at(xy:vec2u)->vec2i {
    return vec2i(params.source.xy+(xy-params.destination.xy)*params.source.zw/params.destination.zw);
}
@fragment fn keyed_blit(@builtin(position) pos:vec4f)->@location(0) vec4f {
    let pixel=textureLoad(layer,source_at(vec2u(pos.xy)),0);
    let word=native(vec4u(round(pixel*255.)),5u,0u);
    if word>=params.keys.x && word<=params.keys.y { discard; }
    return pixel;
}
@fragment fn compose(@builtin(position) pos:vec4f)->@location(0) vec4f {
    let xy=vec2u(pos.xy);
    let uv=source_at(xy);
    let c=vec4u(round(textureLoad(layer,vec2i(uv),0)*255.));
    if params.formats.z!=0u {
        var index=0u;
        if params.formats.x==1u {index=textureLoad(indices,vec2i(uv),0).r;}
        let n=native(c,params.formats.x,index);
        if n>=params.keys.x && n<=params.keys.y {discard;}
    }
    if params.formats.w!=0u {
        let p=vec4u(round(textureLoad(primary,vec2i(xy),0)*255.));
        var index=0u;
        if params.formats.y==1u {index=textureLoad(primary_indices,vec2i(xy),0).r;}
        let n=native(p,params.formats.y,index);
        if n<params.keys.z || n>params.keys.w {discard;}
    }
    let rgb=vec4i(vec3i(c.rgb),1);
    let adjusted=clamp((vec3i(dot(rgb,params.colors[0]),dot(rgb,params.colors[1]),dot(rgb,params.colors[2]))+vec3i(2048))>>vec3u(12u),vec3i(0),vec3i(255));
    let r=textureLoad(ramp,vec2i(adjusted.r,0),0).r;
    let g=textureLoad(ramp,vec2i(adjusted.g,0),0).g;
    let b=textureLoad(ramp,vec2i(adjusted.b,0),0).b;
    return vec4f(vec3f(vec3u(r,g,b))/255.,1.);
}
